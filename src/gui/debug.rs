//! Python debugger, PyCharm style: click the editor's gutter (or ⌘F8) for a
//! breakpoint, ⇧F9 (or the bug in the title bar) debugs the selected run
//! configuration in its terminal tab, and the Debug panel shows the frames,
//! the variables (a tree) and watches. F8 steps over, F7 into, ⇧F8 out, F9
//! resumes; the line about to run is highlighted, with the values of the
//! variables it uses at its end.
//!
//! It talks the Debug Adapter Protocol to debugpy: wicterm listens on a local
//! port and the program, started as `python -m debugpy --connect <port> …`,
//! connects to it. debugpy is installed once, on its own, in wicterm's cache
//! (it is pure Python), and reaches the program through PYTHONPATH, so the
//! project's environments are never touched. In a Docker environment that
//! folder is mounted in the container and the program connects to
//! host.docker.internal; paths are mapped between the two.

use super::run::{PyEnv, RunConfig, Setup};
use super::*;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// How long the program has to connect once started (docker builds can be slow).
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(900);
/// Where debugpy is found inside a container.
const CONTAINER_DIR: &str = "/opt/wicterm-debugpy";
/// Separator of the parts of a variable's path in the tree.
const SEP: char = '\u{1f}';
/// Frames listed before "… more frames".
const FRAMES_SHOWN: usize = 6;
/// Lines above the current one that get inline values.
const INLINE_SPAN: usize = 60;

static SESSIONS: AtomicU64 = AtomicU64::new(1);

pub enum DebugEvent {
    /// The program connected: the stream to write requests to.
    Connected { id: u64, stream: TcpStream },
    Msg { id: u64, msg: Value },
    Closed { id: u64 },
    /// debugpy was installed (or failed to be).
    Installed(Result<(), String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub id: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    /// 0-based.
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Var {
    pub name: String,
    pub value: String,
    pub ty: String,
    /// > 0: it has children.
    pub vref: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    /// Started, waiting for debugpy to connect.
    Waiting,
    Running,
    Paused,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DebugHit {
    Resume,
    Pause,
    StepOver,
    StepInto,
    StepOut,
    Stop,
    Start,
    Frame(usize),
    MoreFrames,
    /// A variable of the tree (its path): fold / unfold.
    Var(String),
    Field,
    RemoveWatch(usize),
    /// Another session (its id): show it.
    Session(u64),
}

/// What a request was for, to know what to do with its response.
enum Req {
    Initialize,
    Attach,
    ConfigDone,
    Threads,
    Stack,
    Scopes,
    /// Children of the variable at this path.
    Vars(String),
    Watch(usize),
    Ignore,
}

struct Session {
    id: u64,
    /// The run configuration it debugs (its id) and its name.
    config: String,
    name: String,
    cancel: Arc<AtomicBool>,
    out: Option<TcpStream>,
    seq: i64,
    pending: HashMap<i64, Req>,
    state: State,
    /// Thread that stopped last (or the first one seen): steps and pause act on it.
    thread: Option<i64>,
    /// Docker: (project folder here, folder in the container).
    map: Option<(PathBuf, String)>,
}

impl Session {
    /// Request `command` of this session; remembers what for.
    fn request(&mut self, command: &str, args: Value, what: Req) {
        let Some(out) = &mut self.out else { return };
        self.seq += 1;
        let msg = json!({"seq": self.seq, "type": "request", "command": command, "arguments": args});
        if write_msg(out, &msg).is_ok() {
            self.pending.insert(self.seq, what);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(s) = &self.out {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// Breakpoint line changes caused by an edit (see `Editor::line_shifts`).
#[derive(Clone, Debug, PartialEq)]
pub struct LineShift {
    /// Lines whose breakpoints go away (they were deleted).
    pub remove: std::ops::Range<usize>,
    /// Lines from here on move by `delta`.
    pub from: usize,
    pub delta: isize,
}

pub fn apply_shift(lines: &mut BTreeSet<usize>, s: &LineShift) {
    let moved: BTreeSet<usize> = lines
        .iter()
        .filter(|l| !s.remove.contains(*l))
        .map(|&l| if l >= s.from { (l as isize + s.delta).max(0) as usize } else { l })
        .collect();
    *lines = moved;
}

#[derive(Default)]
pub struct Debug {
    /// Breakpoints: file → 0-based lines.
    pub bps: HashMap<PathBuf, BTreeSet<usize>>,
    loaded: bool,
    /// The session shown (the panel, the stepping keys act on it).
    session: Option<Session>,
    /// The others running at the same time (other configurations: two
    /// projects' servers); one that stops at a breakpoint is shown.
    others: Vec<Session>,
    /// Handling a message of one of `others` (put in `session` for it):
    /// what the panel shows is left alone.
    background: bool,
    pub frames: Vec<Frame>,
    pub frame: usize,
    all_frames: bool,
    /// Why it stopped ("breakpoint", "step", "exception: ValueError…").
    reason: String,
    /// Scopes of the selected frame: (name, variablesReference).
    scopes: Vec<(String, i64)>,
    /// Children of variables, by path.
    children: HashMap<String, Vec<Var>>,
    /// Paths unfolded in the tree (kept from stop to stop).
    expanded: HashSet<String>,
    pub watches: Vec<String>,
    watch_vals: Vec<Option<Var>>,
    pub field: TextField,
    pub field_focus: bool,
    /// The line about to run in the selected frame.
    pub exec: Option<(PathBuf, usize)>,
    scroll: usize,
    /// Installing debugpy; start debugging when done.
    installing: bool,
}

fn bps_path() -> PathBuf {
    crate::proto::runtime_dir().join("breakpoints.json")
}

/// Where wicterm keeps its copy of debugpy.
fn debugpy_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("wicterm/debugpy")
}

fn debugpy_ready() -> bool {
    debugpy_dir().join("debugpy/__init__.py").is_file()
}

/// Install the pure-Python debugpy wheel in wicterm's cache (blocking).
fn install_debugpy() -> Result<(), String> {
    let dir = debugpy_dir();
    let tmp = dir.with_extension("tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    let out = std::process::Command::new("python3")
        .env("PATH", super::lsp::login_path())
        .args(["-m", "pip", "install", "--quiet", "--disable-pip-version-check", "--no-deps", "--only-binary=:all:"])
        .args(["--platform", "any", "--implementation", "py", "--python-version", "3.8", "--target"])
        .arg(&tmp)
        .arg("debugpy")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("python3: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().rev().find(|l| !l.trim().is_empty() && !l.contains("WARNING")).unwrap_or("pip failed");
        return Err(line.trim().to_string());
    }
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&tmp, &dir).map_err(|e| e.to_string())
}

/// The command that runs `cmd` under debugpy, connecting to `addr`; None if
/// it is not a Python command. Reloaders are turned off: they would run the
/// program in a child process the debugger does not follow.
pub(super) fn debug_command(cmd: &str, addr: &str) -> Option<String> {
    let cmd = cmd.trim();
    // The Python command may come after wrappers that run it (`sh env.sh`,
    // `env X=1`, `uv run`…): they are kept, the first Python word is changed.
    // A quote before it (`sh -c '…'`) is not looked into.
    let mut at = 0;
    let (start, first, base) = loop {
        let skip = cmd[at..].len() - cmd[at..].trim_start().len();
        at += skip;
        if at >= cmd.len() || cmd[at..].starts_with(['\'', '"']) {
            return None;
        }
        let word = cmd[at..].split_whitespace().next()?;
        let base = word.rsplit('/').next().unwrap_or(word);
        let python = base == "python" || base == "python3" || (base.starts_with("python3.") && !base.contains('-'));
        if python || matches!(base, "uvicorn" | "flask" | "pytest" | "hypercorn" | "django-admin") {
            break (at, word, base);
        }
        at += word.len();
    };
    let prefix = &cmd[..start];
    let rest = cmd[start + first.len()..].trim_start();
    let mut out = if base.starts_with("python") {
        format!("{prefix}{first} -m debugpy --connect {addr} {rest}")
    } else {
        let module = if base == "django-admin" { "django" } else { base };
        format!("{prefix}python -m debugpy --connect {addr} -m {module} {rest}")
    };
    let words: Vec<&str> = out.split_whitespace().collect();
    if words.contains(&"uvicorn") || words.contains(&"hypercorn") {
        out = words.iter().filter(|w| **w != "--reload").copied().collect::<Vec<_>>().join(" ");
    }
    let has = |w: &str| out.split_whitespace().any(|x| x == w);
    let flask = has("flask") && has("run") && !has("--no-reload");
    let django = has("runserver") && !has("--noreload");
    if flask {
        out.push_str(" --no-reload");
    }
    if django {
        out.push_str(" --noreload");
    }
    Some(out.trim_end().to_string())
}

/// One value on one line: no line breaks, bounded length.
fn one_line(s: &str, max: usize) -> String {
    let flat: String = s.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
    if flat.chars().count() > max {
        let mut t: String = flat.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    } else {
        flat
    }
}

fn identifiers(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = None;
    let mut in_str: Option<char> = None;
    for (i, c) in line.char_indices() {
        if let Some(q) = in_str {
            if c == q {
                in_str = None;
            }
            continue;
        }
        let ident = c.is_alphanumeric() || c == '_';
        match (start, ident) {
            (None, true) => start = Some(i),
            (Some(s), false) => {
                out.push(&line[s..i]);
                start = None;
            }
            _ => {}
        }
        if c == '#' && start.is_none() {
            break;
        }
        if (c == '"' || c == '\'') && start.is_none() {
            in_str = Some(c);
        }
    }
    if let Some(s) = start {
        out.push(&line[s..]);
    }
    out.retain(|w| !w.starts_with(|c: char| c.is_ascii_digit()));
    out
}

fn write_msg(w: &mut impl Write, v: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(v)?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

fn read_msg(r: &mut impl BufRead) -> Option<Value> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim();
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse::<usize>().ok();
            }
        }
    }
    let mut body = vec![0u8; len?];
    r.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// Listen on a local port for the program to connect; its messages come as
/// `UserEvent::Debug`. Returns the port.
fn listen(id: u64, proxy: EventLoopProxy<UserEvent>, cancel: Arc<AtomicBool>) -> std::io::Result<u16> {
    let l = TcpListener::bind(("127.0.0.1", 0))?;
    let port = l.local_addr()?.port();
    l.set_nonblocking(true)?;
    std::thread::Builder::new().name("debug-adapter".into()).spawn(move || {
        let start = Instant::now();
        let stream = loop {
            if cancel.load(Ordering::Relaxed) || start.elapsed() > ACCEPT_TIMEOUT {
                return;
            }
            match l.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
                Err(_) => return,
            }
        };
        drop(l);
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_nodelay(true);
        let Ok(w) = stream.try_clone() else { return };
        if proxy.send_event(UserEvent::Debug(DebugEvent::Connected { id, stream: w })).is_err() {
            return;
        }
        let mut r = BufReader::new(stream);
        while let Some(msg) = read_msg(&mut r) {
            if cancel.load(Ordering::Relaxed) || proxy.send_event(UserEvent::Debug(DebugEvent::Msg { id, msg })).is_err() {
                break;
            }
        }
        let _ = proxy.send_event(UserEvent::Debug(DebugEvent::Closed { id }));
    })?;
    Ok(port)
}

impl Debug {
    fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let saved: HashMap<String, Vec<usize>> =
            std::fs::read_to_string(bps_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        self.bps = saved
            .into_iter()
            .filter(|(_, l)| !l.is_empty())
            .map(|(p, l)| (PathBuf::from(p), l.into_iter().collect()))
            .collect();
    }

    fn save(&self) {
        let map: std::collections::BTreeMap<String, Vec<usize>> = self
            .bps
            .iter()
            .filter(|(_, l)| !l.is_empty())
            .map(|(p, l)| (p.display().to_string(), l.iter().copied().collect()))
            .collect();
        if let Ok(text) = serde_json::to_string_pretty(&map) {
            let _ = std::fs::create_dir_all(crate::proto::runtime_dir());
            let _ = std::fs::write(bps_path(), text);
        }
    }

    pub fn lines(&mut self, path: &Path) -> Option<&BTreeSet<usize>> {
        self.load();
        self.bps.get(path).filter(|l| !l.is_empty())
    }

    pub fn active(&self) -> bool {
        self.session.is_some()
    }

    pub fn paused(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.state == State::Paused)
    }

    /// Request `command`; remembers what for.
    fn request(&mut self, command: &str, args: Value, what: Req) {
        if let Some(s) = &mut self.session {
            s.request(command, args, what);
        }
    }

    /// Every session, the shown one first.
    fn all_mut(&mut self) -> impl Iterator<Item = &mut Session> {
        self.session.iter_mut().chain(self.others.iter_mut())
    }

    /// Whether configuration `config` is being debugged.
    pub fn debugging(&self, config: &str) -> bool {
        self.session.iter().chain(self.others.iter()).any(|s| s.config == config)
    }

    /// The selected frame's locals, by name (top level of the first scope).
    fn locals(&self) -> HashMap<&str, &Var> {
        let mut m = HashMap::new();
        if let Some((name, _)) = self.scopes.first() {
            if let Some(vars) = self.children.get(&format!("s:{name}")) {
                for v in vars {
                    m.insert(v.name.as_str(), v);
                }
            }
        }
        m
    }

    /// Values to show at the end of lines first..=last of `path` (the
    /// selected frame's file): the locals each line mentions.
    pub fn inline_values(&self, path: &Path, rope: &ropey::Rope, first: usize, last: usize) -> HashMap<usize, String> {
        let mut out = HashMap::new();
        let Some((ep, el)) = &self.exec else { return out };
        if ep != path || !self.paused() {
            return out;
        }
        let locals = self.locals();
        if locals.is_empty() {
            return out;
        }
        let from = first.max(el.saturating_sub(INLINE_SPAN));
        let to = last.min(*el).min(rope.len_lines().saturating_sub(1));
        for line in from..=to {
            if line > to {
                break;
            }
            let text = rope.line(line).to_string();
            let mut seen = Vec::new();
            let mut parts = Vec::new();
            for w in identifiers(&text) {
                if seen.contains(&w) {
                    continue;
                }
                seen.push(w);
                if let Some(v) = locals.get(w) {
                    if v.ty == "function" || v.ty == "module" || v.ty == "type" {
                        continue;
                    }
                    parts.push(format!("{w}: {}", one_line(&v.value, 40)));
                }
                if parts.len() >= 4 {
                    break;
                }
            }
            if !parts.is_empty() {
                out.insert(line, parts.join("   "));
            }
        }
        out
    }

    fn clear_pause(&mut self) {
        self.frames.clear();
        self.frame = 0;
        self.scopes.clear();
        self.children.clear();
        self.watch_vals.clear();
        self.exec = None;
        self.reason.clear();
    }
}

/// A row of the Debug panel's list.
#[derive(Debug, Clone, PartialEq)]
enum Row {
    Section(&'static str),
    Frame(usize),
    MoreFrames(usize),
    Var { path: String, depth: usize, var: Var, watch: Option<usize> },
    Note(String),
}

impl Debug {
    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        if self.paused() {
            rows.push(Row::Section("FRAMES"));
            let n = self.frames.len();
            let shown = if self.all_frames || n <= FRAMES_SHOWN + 1 { n } else { FRAMES_SHOWN };
            rows.extend((0..shown).map(Row::Frame));
            if shown < n {
                rows.push(Row::MoreFrames(n - shown));
            }
            rows.push(Row::Section("VARIABLES"));
        } else if !self.watches.is_empty() {
            rows.push(Row::Section("WATCHES"));
        }
        for (i, w) in self.watches.iter().enumerate() {
            let path = format!("w:{i}");
            let var = match self.watch_vals.get(i).cloned().flatten() {
                Some(v) => v,
                None => Var { name: w.clone(), value: if self.paused() { "…".into() } else { String::new() }, ty: String::new(), vref: 0 },
            };
            self.push_var(&mut rows, path, 0, var, Some(i));
        }
        if !self.paused() {
            return rows;
        }
        for (k, (name, vref)) in self.scopes.iter().enumerate() {
            let path = format!("s:{name}");
            if k == 0 {
                // Locals at the top level, like PyCharm.
                match self.children.get(&path) {
                    Some(vars) => {
                        for v in vars {
                            self.push_var(&mut rows, format!("{path}{SEP}{}", v.name), 0, v.clone(), None);
                        }
                    }
                    None => rows.push(Row::Note("collecting data…".into())),
                }
            } else {
                let var = Var { name: name.clone(), value: String::new(), ty: String::new(), vref: *vref };
                self.push_var(&mut rows, path, 0, var, None);
            }
        }
        rows
    }

    fn push_var(&self, rows: &mut Vec<Row>, path: String, depth: usize, var: Var, watch: Option<usize>) {
        let open = var.vref > 0 && self.expanded.contains(&path);
        rows.push(Row::Var { path: path.clone(), depth, var, watch });
        if !open || depth > 12 {
            return;
        }
        match self.children.get(&path) {
            Some(kids) => {
                for k in kids {
                    self.push_var(rows, format!("{path}{SEP}{}", k.name), depth + 1, k.clone(), None);
                }
            }
            None => rows.push(Row::Var {
                path: format!("{path}{SEP}…"),
                depth: depth + 1,
                var: Var { name: "…".into(), value: String::new(), ty: String::new(), vref: 0 },
                watch: None,
            }),
        }
    }
}

fn var_from(v: &Value) -> Var {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    Var {
        name: s("name"),
        value: s("value"),
        ty: s("type"),
        vref: v.get("variablesReference").and_then(|x| x.as_i64()).unwrap_or(0),
    }
}

// ------------------------------------------------------------------ app

impl App {
    pub(super) fn debug_active(&self) -> bool {
        self.debug.active()
    }

    /// Breakpoint on / off at `line` of `path`.
    pub(super) fn toggle_breakpoint_at(&mut self, path: &Path, line: usize) {
        if path.as_os_str().is_empty() {
            self.toast("save the file first to set breakpoints in it");
            return;
        }
        self.debug.load();
        let set = self.debug.bps.entry(path.to_path_buf()).or_default();
        if !set.remove(&line) {
            set.insert(line);
        }
        self.debug.save();
        self.debug_send_breakpoints(path);
        self.redraw();
    }

    /// ⌘F8: breakpoint at the cursor's line.
    pub(super) fn toggle_breakpoint(&mut self) {
        let Some(ed) = self.files.get(self.active_file) else { return };
        let (path, line) = (ed.path.clone(), ed.line_of(ed.cursor));
        self.toggle_breakpoint_at(&path, line);
    }

    pub(super) fn clear_breakpoints(&mut self) {
        self.debug.load();
        let files: Vec<PathBuf> = self.debug.bps.keys().cloned().collect();
        self.debug.bps.clear();
        self.debug.save();
        for f in files {
            self.debug_send_breakpoints(&f);
        }
        self.toast("all breakpoints removed");
    }

    /// Lines of the active file moved (an edit): its breakpoints move with them.
    pub(super) fn debug_shift_lines(&mut self, path: &Path, shifts: Vec<LineShift>) {
        self.debug.load();
        let Some(set) = self.debug.bps.get_mut(path) else { return };
        let before = set.clone();
        for s in &shifts {
            apply_shift(set, s);
        }
        if *set != before {
            self.debug.save();
            self.debug_send_breakpoints(path);
        }
    }

    /// The breakpoints of `path` to every session.
    fn debug_send_breakpoints(&mut self, path: &Path) {
        let args = self.debug_bp_args(path);
        for s in self.debug.all_mut() {
            s.request("setBreakpoints", args.clone(), Req::Ignore);
        }
    }

    fn debug_bp_args(&self, path: &Path) -> Value {
        let lines: Vec<Value> =
            self.debug.bps.get(path).map(|l| l.iter().map(|l| json!({"line": l + 1})).collect()).unwrap_or_default();
        json!({"source": {"path": path, "name": path.file_name().map(|n| n.to_string_lossy().into_owned())}, "breakpoints": lines})
    }

    fn show_debug_panel(&mut self) {
        if !self.sidebar_visible {
            self.sidebar_visible = true;
            self.sync_size(false);
        }
        self.show_files = true;
        self.panel = SidebarPanel::Debug;
    }

    /// ⇧F9 / the bug: debug the selected run configuration.
    pub(super) fn debug_start(&mut self) {
        self.run_refresh(true);
        let Some(c) = self.run_selected().cloned() else {
            self.toast("nothing to debug here: open a Python file or add a configuration (Run › Edit Configurations…)");
            return;
        };
        // pytest: a line per test, for the tests view.
        let pytest = c.id.starts_with("user:") && super::testview::is_pytest(&c.command);
        let mut c = c;
        if pytest {
            c.command = super::testview::pytest_verbose(&c.command, Some(&c.cwd));
        }
        if !debugpy_ready() {
            if !self.debug.installing {
                self.debug.installing = true;
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let _ = proxy.send_event(UserEvent::Debug(DebugEvent::Installed(install_debugpy())));
                });
            }
            self.toast("installing debugpy for wicterm (first time only)…");
            return;
        }
        let env = c.environment.as_ref().and_then(|n| self.run.envs.iter().find(|e| &e.name == n)).or(self.run_env()).cloned();
        let docker = match env.as_ref().map(|e| &e.setup) {
            Some(Setup::Docker(t)) if c.python => Some(t.clone()),
            _ => None,
        };
        let host = if docker.is_some() { "host.docker.internal" } else { "127.0.0.1" };
        // Check before listening that there is something to debug.
        if debug_command(&c.command, "x:0").is_none() {
            self.toast(format!("can't debug \"{}\": only Python commands (python …, uvicorn, flask, pytest)", c.name));
            return;
        }
        // Debugging this configuration again ends its session; the others
        // (another project's server) go on, behind the new one.
        self.debug_stop_config(&c.id);
        let id = SESSIONS.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let port = match listen(id, self.proxy.clone(), cancel.clone()) {
            Ok(p) => p,
            Err(e) => {
                self.toast(format!("debugger: can't listen: {e}"));
                return;
            }
        };
        let line = self.debug_line(&c, env.as_ref(), &format!("{host}:{port}"), docker.as_ref());
        let Some(line) = line else { return };
        self.debug.clear_pause();
        if let Some(prev) = self.debug.session.take() {
            self.debug.others.push(prev);
        }
        self.debug.session = Some(Session {
            id,
            config: c.id.clone(),
            name: c.name.clone(),
            cancel,
            out: None,
            seq: 0,
            pending: HashMap::new(),
            state: State::Waiting,
            thread: None,
            map: docker.as_ref().map(|t| (t.root.clone(), t.workdir.trim_end_matches('/').to_string())),
        });
        self.show_debug_panel();
        self.run_line(&c, line.clone(), "Debug");
        if pytest {
            self.tests_attach(c, line);
        }
    }

    /// The terminal line that runs `c` under debugpy.
    fn debug_line(&mut self, c: &RunConfig, env: Option<&PyEnv>, addr: &str, docker: Option<&docker::Target>) -> Option<String> {
        let cmd = debug_command(&c.command, addr)?;
        let mut dc = c.clone();
        dc.command = cmd;
        let dir = debugpy_dir();
        let pp = if docker.is_some() { CONTAINER_DIR.to_string() } else { dir.display().to_string() };
        // debugpy first in PYTHONPATH, before what the configuration (or its env_file) sets.
        let had = if dc.env_file.is_empty() { None } else { run::full_env(&dc).into_iter().find(|(k, _)| k == "PYTHONPATH") };
        match dc.env.iter_mut().find(|(k, _)| k == "PYTHONPATH") {
            Some((_, v)) => *v = format!("{pp}:{v}"),
            None => dc.env.push(("PYTHONPATH".into(), match had {
                Some((_, v)) if !v.is_empty() => format!("{pp}:{v}"),
                _ => pp,
            })),
        }
        Some(match docker {
            Some(_) => {
                let mount = format!("-v {}:{CONTAINER_DIR}:ro", shell_quote(&dir));
                run::command_line_with(&dc, env, &[mount])
            }
            None => run::command_line(&dc, env),
        })
    }

    /// End the session: `terminate` asks debugpy to stop the program.
    pub(super) fn debug_disconnect(&mut self, terminate: bool) {
        if self.debug.session.as_ref().is_some_and(|s| s.out.is_some()) {
            self.debug.request("disconnect", json!({"terminateDebuggee": terminate}), Req::Ignore);
        }
        self.debug_end();
    }

    fn debug_end(&mut self) {
        self.debug.session = self.debug.others.pop();
        self.debug_show_front();
        self.redraw();
    }

    /// Show the shown session afresh: where it is paused, if it is.
    fn debug_show_front(&mut self) {
        self.debug.clear_pause();
        let Some(s) = &self.debug.session else { return };
        if let (State::Paused, Some(tid)) = (s.state, s.thread) {
            self.debug.reason = "paused".into();
            self.debug.request("stackTrace", json!({"threadId": tid, "startFrame": 0, "levels": 200}), Req::Stack);
        }
    }

    /// Show session `id` (one of the others) in the panel.
    fn debug_focus(&mut self, id: u64) {
        let Some(i) = self.debug.others.iter().position(|s| s.id == id) else { return };
        let s = self.debug.others.remove(i);
        if let Some(prev) = self.debug.session.replace(s) {
            self.debug.others.insert(i, prev);
        }
        self.debug_show_front();
        self.redraw();
    }

    /// End the debug session of configuration `config` (it is run or
    /// stopped again): debugpy stops the program.
    pub(super) fn debug_stop_config(&mut self, config: &str) {
        for mut s in self.debug.others.extract_if(.., |s| s.config == config) {
            s.request("disconnect", json!({"terminateDebuggee": true}), Req::Ignore);
        }
        if self.debug.session.as_ref().is_some_and(|s| s.config == config) {
            self.debug_disconnect(true);
        }
    }

    /// Handle a message of session `id`, one of the others, as if it were
    /// the shown one, leaving the panel as it is.
    fn debug_in_background(&mut self, id: u64, f: impl FnOnce(&mut App)) {
        let Some(i) = self.debug.others.iter().position(|s| s.id == id) else { return };
        let bg = self.debug.others.remove(i);
        let shown = self.debug.session.replace(bg);
        self.debug.background = true;
        f(self);
        self.debug.background = false;
        let bg = std::mem::replace(&mut self.debug.session, shown);
        if let Some(bg) = bg {
            self.debug.others.insert(i.min(self.debug.others.len()), bg);
        }
    }

    pub(super) fn on_debug(&mut self, ev: DebugEvent) {
        match ev {
            DebugEvent::Installed(res) => {
                self.debug.installing = false;
                match res {
                    Ok(()) => self.debug_start(),
                    Err(e) => self.toast(format!("couldn't install debugpy: {e}")),
                }
            }
            DebugEvent::Connected { id, stream } if self.debug.others.iter().any(|s| s.id == id) => {
                self.debug_in_background(id, move |app| app.on_debug(DebugEvent::Connected { id, stream }));
            }
            DebugEvent::Connected { id, stream } => {
                let Some(s) = self.debug.session.as_mut().filter(|s| s.id == id) else { return };
                s.out = Some(stream);
                self.debug.request(
                    "initialize",
                    json!({
                        "clientID": "wicterm", "clientName": "wicterm", "adapterID": "debugpy",
                        "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path",
                        "supportsVariableType": true, "locale": "en"
                    }),
                    Req::Initialize,
                );
            }
            DebugEvent::Closed { id } => {
                if self.debug.session.as_ref().is_some_and(|s| s.id == id) {
                    let name = self.debug.session.as_ref().map(|s| s.name.clone()).unwrap_or_default();
                    self.debug_end();
                    self.toast(format!("debugging ended: {name}"));
                } else if let Some(i) = self.debug.others.iter().position(|s| s.id == id) {
                    let s = self.debug.others.remove(i);
                    self.toast(format!("debugging ended: {}", s.name));
                }
            }
            DebugEvent::Msg { id, msg } if self.debug.others.iter().any(|s| s.id == id) => {
                let event = msg.get("event").and_then(|e| e.as_str()).unwrap_or("");
                match event {
                    // Stopped at a breakpoint: show it.
                    "stopped" => {
                        self.debug_focus(id);
                        self.on_debug(DebugEvent::Msg { id, msg });
                    }
                    "terminated" | "exited" => {
                        if let Some(i) = self.debug.others.iter().position(|s| s.id == id) {
                            let mut s = self.debug.others.remove(i);
                            s.request("disconnect", json!({"terminateDebuggee": false}), Req::Ignore);
                            self.toast(format!("debugging ended: {}", s.name));
                        }
                    }
                    _ => self.debug_in_background(id, move |app| app.on_debug(DebugEvent::Msg { id, msg })),
                }
            }
            DebugEvent::Msg { id, msg } => {
                if !self.debug.session.as_ref().is_some_and(|s| s.id == id) {
                    return;
                }
                match msg.get("type").and_then(|t| t.as_str()) {
                    Some("response") => self.debug_response(msg),
                    Some("event") => self.debug_event(msg),
                    // Reverse requests (runInTerminal, startDebugging): not supported.
                    Some("request") => {
                        let seq = msg.get("seq").and_then(|s| s.as_i64()).unwrap_or(0);
                        let cmd = msg.get("command").and_then(|c| c.as_str()).unwrap_or("").to_string();
                        if let Some(out) = self.debug.session.as_mut().and_then(|s| s.out.as_mut()) {
                            let _ = write_msg(
                                out,
                                &json!({"seq": 0, "type": "response", "request_seq": seq, "command": cmd, "success": false, "message": "not supported"}),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        self.redraw();
    }

    fn debug_event(&mut self, msg: Value) {
        let body = msg.get("body").cloned().unwrap_or(Value::Null);
        let thread = body.get("threadId").and_then(|t| t.as_i64());
        match msg.get("event").and_then(|e| e.as_str()).unwrap_or("") {
            "initialized" => {
                self.debug.load();
                let files: Vec<PathBuf> = self.debug.bps.keys().cloned().collect();
                for f in files {
                    let args = self.debug_bp_args(&f);
                    self.debug.request("setBreakpoints", args, Req::Ignore);
                }
                self.debug.request("setExceptionBreakpoints", json!({"filters": ["uncaught"]}), Req::Ignore);
                self.debug.request("configurationDone", json!({}), Req::ConfigDone);
            }
            "stopped" => {
                let Some(s) = &mut self.debug.session else { return };
                s.state = State::Paused;
                if thread.is_some() {
                    s.thread = thread;
                }
                let tid = s.thread;
                let reason = body.get("reason").and_then(|r| r.as_str()).unwrap_or("paused").to_string();
                let text = body.get("text").or(body.get("description")).and_then(|t| t.as_str()).unwrap_or("");
                self.debug.reason = if reason == "exception" && !text.is_empty() { format!("exception: {text}") } else { reason };
                if let Some(tid) = tid {
                    self.debug.request("stackTrace", json!({"threadId": tid, "startFrame": 0, "levels": 200}), Req::Stack);
                }
                if let Some(w) = &self.window {
                    w.focus_window();
                }
            }
            "continued" => {
                if let Some(s) = &mut self.debug.session {
                    s.state = State::Running;
                }
                if !self.debug.background {
                    self.debug.clear_pause();
                }
            }
            "thread" => {
                if let Some(s) = &mut self.debug.session {
                    if s.thread.is_none() && body.get("reason").and_then(|r| r.as_str()) == Some("started") {
                        s.thread = thread;
                    }
                }
            }
            "terminated" | "exited" => {
                if self.debug.active() {
                    self.debug_disconnect(false);
                    self.toast("debugging ended");
                }
            }
            _ => {}
        }
    }

    fn debug_response(&mut self, msg: Value) {
        let seq = msg.get("request_seq").and_then(|s| s.as_i64()).unwrap_or(-1);
        let ok = msg.get("success").and_then(|s| s.as_bool()).unwrap_or(false);
        let body = msg.get("body").cloned().unwrap_or(Value::Null);
        let Some(what) = self.debug.session.as_mut().and_then(|s| s.pending.remove(&seq)) else { return };
        if self.debug.background && matches!(what, Req::Stack | Req::Scopes | Req::Vars(_) | Req::Watch(_)) {
            return;
        }
        match what {
            Req::Initialize => {
                let mut args = json!({
                    "name": "wicterm", "type": "python", "request": "attach",
                    "justMyCode": true, "subProcess": false, "showReturnValue": true
                });
                if let Some((local, remote)) = self.debug.session.as_ref().and_then(|s| s.map.clone()) {
                    args["pathMappings"] = json!([{"localRoot": local, "remoteRoot": remote}]);
                }
                self.debug.request("attach", args, Req::Attach);
            }
            Req::Attach => {
                if !ok {
                    let m = msg.get("message").and_then(|m| m.as_str()).unwrap_or("attach failed").to_string();
                    self.toast(format!("debugger: {m}"));
                }
            }
            Req::ConfigDone => {
                if let Some(s) = &mut self.debug.session {
                    if s.state == State::Waiting {
                        s.state = State::Running;
                    }
                }
                self.debug.request("threads", json!({}), Req::Threads);
            }
            Req::Threads => {
                let first = body.get("threads").and_then(|t| t.as_array()).and_then(|t| t.first()).and_then(|t| t.get("id")).and_then(|i| i.as_i64());
                if let Some(s) = &mut self.debug.session {
                    if s.thread.is_none() {
                        s.thread = first;
                    }
                }
            }
            Req::Stack => {
                let frames: Vec<Frame> = body
                    .get("stackFrames")
                    .and_then(|f| f.as_array())
                    .map(|a| {
                        a.iter()
                            .map(|f| Frame {
                                id: f.get("id").and_then(|i| i.as_i64()).unwrap_or(0),
                                name: f.get("name").and_then(|n| n.as_str()).unwrap_or("?").to_string(),
                                path: f
                                    .get("source")
                                    .and_then(|s| s.get("path"))
                                    .and_then(|p| p.as_str())
                                    .filter(|p| p.starts_with('/'))
                                    .map(|p| workspace::canonical(Path::new(p))),
                                line: f.get("line").and_then(|l| l.as_u64()).unwrap_or(1).saturating_sub(1) as usize,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.debug.frames = frames;
                self.debug.all_frames = false;
                // The first frame that is in a file we can show.
                let first = self.debug.frames.iter().position(|f| f.path.as_ref().is_some_and(|p| p.is_file())).unwrap_or(0);
                self.debug_select_frame(first);
            }
            Req::Scopes => {
                self.debug.scopes = body
                    .get("scopes")
                    .and_then(|s| s.as_array())
                    .map(|a| {
                        a.iter()
                            .map(|s| {
                                let name = s.get("name").and_then(|n| n.as_str()).unwrap_or("?").to_string();
                                (name, s.get("variablesReference").and_then(|v| v.as_i64()).unwrap_or(0))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let scopes = self.debug.scopes.clone();
                for (k, (name, vref)) in scopes.into_iter().enumerate() {
                    let path = format!("s:{name}");
                    if k == 0 || self.debug.expanded.contains(&path) {
                        self.debug.request("variables", json!({"variablesReference": vref}), Req::Vars(path));
                    }
                }
            }
            Req::Vars(path) => {
                let vars: Vec<Var> =
                    body.get("variables").and_then(|v| v.as_array()).map(|a| a.iter().map(var_from).collect()).unwrap_or_default();
                // Unfolded children: fetch theirs too.
                for v in &vars {
                    let p = format!("{path}{SEP}{}", v.name);
                    if v.vref > 0 && self.debug.expanded.contains(&p) {
                        self.debug.request("variables", json!({"variablesReference": v.vref}), Req::Vars(p));
                    }
                }
                self.debug.children.insert(path, vars);
            }
            Req::Watch(i) => {
                let Some(expr) = self.debug.watches.get(i).cloned() else { return };
                let var = if ok {
                    Var {
                        name: expr,
                        value: body.get("result").and_then(|r| r.as_str()).unwrap_or("").to_string(),
                        ty: body.get("type").and_then(|r| r.as_str()).unwrap_or("").to_string(),
                        vref: body.get("variablesReference").and_then(|v| v.as_i64()).unwrap_or(0),
                    }
                } else {
                    let m = msg.get("message").and_then(|m| m.as_str()).unwrap_or("error");
                    Var { name: expr, value: one_line(m, 200), ty: "error".into(), vref: 0 }
                };
                let path = format!("w:{i}");
                if var.vref > 0 && self.debug.expanded.contains(&path) {
                    self.debug.request("variables", json!({"variablesReference": var.vref}), Req::Vars(path));
                }
                if self.debug.watch_vals.len() <= i {
                    self.debug.watch_vals.resize(i + 1, None);
                }
                self.debug.watch_vals[i] = Some(var);
            }
            Req::Ignore => {}
        }
    }

    /// Show frame `i`: its line in the editor, its variables, the watches in its context.
    fn debug_select_frame(&mut self, i: usize) {
        let Some(f) = self.debug.frames.get(i).cloned() else { return };
        self.debug.frame = i;
        self.debug.scopes.clear();
        self.debug.children.retain(|p, _| p.starts_with("w:"));
        self.debug.request("scopes", json!({"frameId": f.id}), Req::Scopes);
        self.debug_eval_watches();
        self.debug.exec = f.path.clone().map(|p| (p, f.line));
        if let Some(path) = f.path.filter(|p| p.is_file()) {
            if self.open_file(&path) {
                let rows = self.editor_geom.map(|g| g.rows).unwrap_or(20);
                let ed = &mut self.files[self.active_file];
                let line = f.line.min(ed.rope.len_lines().saturating_sub(1));
                ed.single();
                let at = ed.line_start(line) + ed.leading_ws_len(line);
                ed.set_cursor(at, false);
                ed.center_cursor(rows);
            }
        }
        self.redraw();
    }

    fn debug_eval_watches(&mut self) {
        let Some(fid) = self.debug.frames.get(self.debug.frame).map(|f| f.id) else { return };
        self.debug.watch_vals = vec![None; self.debug.watches.len()];
        self.debug.children.retain(|p, _| !p.starts_with("w:"));
        for (i, w) in self.debug.watches.clone().into_iter().enumerate() {
            self.debug.request("evaluate", json!({"expression": w, "frameId": fid, "context": "watch"}), Req::Watch(i));
        }
    }

    /// Resume / step: (DAP command).
    fn debug_control(&mut self, command: &str) {
        let Some(s) = &self.debug.session else {
            self.toast("not debugging: ⇧F9 debugs the selected configuration");
            return;
        };
        let Some(tid) = s.thread else { return };
        if command == "pause" {
            if s.state == State::Running {
                self.debug.request("pause", json!({"threadId": tid}), Req::Ignore);
            }
            return;
        }
        if s.state != State::Paused {
            return;
        }
        self.debug.request(command, json!({"threadId": tid}), Req::Ignore);
        if let Some(s) = &mut self.debug.session {
            s.state = State::Running;
        }
        self.debug.clear_pause();
        self.redraw();
    }

    pub(super) fn debug_action(&mut self, name: &str) {
        match name {
            "debug" => self.debug_start(),
            "debug_resume" => self.debug_control("continue"),
            "debug_pause" => self.debug_control("pause"),
            "debug_step_over" => self.debug_control("next"),
            "debug_step_into" => self.debug_control("stepIn"),
            "debug_step_out" => self.debug_control("stepOut"),
            "debug_stop" => self.run_stop(),
            "toggle_breakpoint" => self.toggle_breakpoint(),
            "clear_breakpoints" => self.clear_breakpoints(),
            _ => {}
        }
    }

    pub(super) fn debug_click(&mut self, hit: DebugHit) {
        match hit {
            DebugHit::Resume => self.debug_control("continue"),
            DebugHit::Pause => self.debug_control("pause"),
            DebugHit::StepOver => self.debug_control("next"),
            DebugHit::StepInto => self.debug_control("stepIn"),
            DebugHit::StepOut => self.debug_control("stepOut"),
            DebugHit::Stop => match self.debug.session.as_ref().map(|s| s.config.clone()) {
                Some(config) => self.run_stop_config(&config),
                None => self.run_stop(),
            },
            DebugHit::Start => self.debug_start(),
            DebugHit::Session(id) => self.debug_focus(id),
            DebugHit::Frame(i) => self.debug_select_frame(i),
            DebugHit::MoreFrames => self.debug.all_frames = true,
            DebugHit::Var(path) => {
                if !self.debug.expanded.remove(&path) {
                    self.debug.expanded.insert(path.clone());
                    if !self.debug.children.contains_key(&path) {
                        if let Some(vref) = self.debug_vref(&path) {
                            self.debug.request("variables", json!({"variablesReference": vref}), Req::Vars(path));
                        }
                    }
                }
            }
            DebugHit::Field => self.debug.field_focus = true,
            DebugHit::RemoveWatch(i) => {
                if i < self.debug.watches.len() {
                    self.debug.watches.remove(i);
                    self.debug.expanded.retain(|p| !p.starts_with("w:"));
                    if self.debug.paused() {
                        self.debug_eval_watches();
                    } else {
                        self.debug.watch_vals.clear();
                    }
                }
            }
        }
        self.redraw();
    }

    /// variablesReference of the tree node at `path`.
    fn debug_vref(&self, path: &str) -> Option<i64> {
        let d = &self.debug;
        let (parent, name) = match path.rsplit_once(SEP) {
            Some(x) => x,
            None => {
                if let Some(i) = path.strip_prefix("w:").and_then(|i| i.parse::<usize>().ok()) {
                    return d.watch_vals.get(i).cloned().flatten().map(|v| v.vref).filter(|v| *v > 0);
                }
                let name = path.strip_prefix("s:")?;
                return d.scopes.iter().find(|s| s.0 == name).map(|s| s.1);
            }
        };
        d.children.get(parent)?.iter().find(|v| v.name == name).map(|v| v.vref).filter(|v| *v > 0)
    }

    /// Keys while the watch field has the focus.
    pub(super) fn debug_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        if !self.debug.field_focus {
            return false;
        }
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => {
                let expr = self.debug.field.text().trim().to_string();
                if !expr.is_empty() {
                    self.debug.watches.push(expr);
                    self.debug.field = TextField::default();
                    if self.debug.paused() {
                        self.debug_eval_watches();
                    }
                }
            }
            Key::Named(NamedKey::Escape) => self.debug.field_focus = false,
            _ if self.mods.super_key() => return false,
            _ => {}
        }
        self.redraw();
        true
    }

    pub(super) fn debug_scroll(&mut self, n: i32) {
        self.debug.scroll = (self.debug.scroll as i32 - n).max(0) as usize;
    }

    // ------------------------------------------------------------ drawing

    pub(super) fn draw_debug_panel(&mut self, r: &mut Renderer, l: &Layout, sb: Rect, y: f32) {
        r.font(FontArea::Files);
        self.debug.load();
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (sb_bg, sb_fg, sb_active, muted, accent) = (th.sb_bg, th.sb_fg, th.sb_active, th.sb_muted, th.accent);
        let (green, red, yellow, blue) = (th.ansi[2], th.ansi[1], th.ansi[3], th.ansi[4]);
        let x0 = sb.x + cw;
        let inner = ((sb.w - 2.0 * cw) / cw).floor().max(4.0) as usize;
        let (mx, my) = self.mouse;
        let state = self.debug.session.as_ref().map(|s| s.state);
        let detail = self.debug.session.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        self.panel_header(r, x0, y, inner, "DEBUG", &detail);
        let ic = self.icons(r);
        let nerd = ic.nerd();
        let mut hits: Vec<(Rect, Hit)> = Vec::new();

        // ---- toolbar
        let ty = y + ch * 1.4;
        let bh = (ch * 1.35).round();
        let bw = (cw * 2.8).round();
        let paused = state == Some(State::Paused);
        let running = state == Some(State::Running);
        // "nativo" draws its own; other sets Codicons with a Nerd Font, else Unicode.
        let g = |name: &str, cod: &'static str, plain: &'static str| ic.nativo(name).unwrap_or(if nerd { cod } else { plain });
        let buttons: [(&str, DebugHit, bool, Rgba); 6] = [
            if state.is_none() {
                (g("play", "\u{ead3}", "▶"), DebugHit::Start, true, green)
            } else {
                (g("continue", "\u{eacf}", "▶"), DebugHit::Resume, paused, green)
            },
            (g("pause", "\u{ead1}", "‖"), DebugHit::Pause, running, yellow),
            (g("step_over", "\u{ead6}", "↷"), DebugHit::StepOver, paused, blue),
            (g("step_into", "\u{ead4}", "↓"), DebugHit::StepInto, paused, blue),
            (g("step_out", "\u{ead5}", "↑"), DebugHit::StepOut, paused, blue),
            (g("stop", "\u{ead7}", "■"), DebugHit::Stop, state.is_some(), red),
        ];
        let mut bx = x0 - cw * 0.4;
        for (glyph, hit, enabled, color) in buttons {
            let rect = Rect { x: bx, y: ty, w: bw, h: bh };
            if enabled && rect.contains(mx, my) {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * l.scale).round(), mix(sb_bg, sb_active, 0.8));
            }
            let c = if enabled { color } else { with_alpha(muted, 0.35) };
            let scale = if ic.nativo("play").is_some() { 2.2 } else { 1.0 };
            r.icon(rect.x, ty + ((bh - ch) / 2.0).round(), rect.w, glyph, c, scale);
            if enabled {
                hits.push((rect, Hit::Debug(hit)));
            }
            bx += bw + cw * 0.2;
        }

        // ---- state line
        let sy = ty + bh + ch * 0.25;
        let (msg, mc) = match state {
            None => {
                let n: usize = self.debug.bps.values().map(|s| s.len()).sum();
                let what = self.run_selected().map(|c| c.name.clone()).unwrap_or_else(|| "the selected configuration".into());
                (format!("{} · ⇧F9 debugs {what}", if n == 1 { "1 breakpoint".to_string() } else { format!("{n} breakpoints") }), muted)
            }
            Some(State::Waiting) => ("waiting for the program to connect…".into(), yellow),
            Some(State::Running) => ("running".into(), green),
            Some(State::Paused) => (format!("paused · {}", self.debug.reason), accent),
        };
        r.text(x0, sy, &msg, mc, false, inner);

        // ---- the other sessions (another project's server): a click shows one
        let mut top = sy + ch * 1.4;
        if !self.debug.others.is_empty() {
            let others: Vec<(u64, String, State)> = self.debug.others.iter().map(|s| (s.id, s.name.clone(), s.state)).collect();
            let mut x = x0 + r.text(x0, top, "also:", muted, false, inner) as f32 * cw + cw;
            for (id, name, st) in others {
                let dot = match st {
                    State::Paused => accent,
                    State::Running => green,
                    State::Waiting => yellow,
                };
                let room = ((sb.x + sb.w - cw - x) / cw).floor().max(0.0) as usize;
                if room < 4 {
                    break;
                }
                let w = (name.chars().count().min(room - 2) + 2) as f32 * cw;
                let rect = Rect { x: x - cw * 0.3, y: top, w: w + cw * 0.6, h: ch };
                if rect.contains(mx, my) {
                    r.rrect(rect.x, rect.y, rect.w, rect.h, (4.0 * l.scale).round(), mix(sb_bg, sb_active, 0.8));
                }
                r.text(x, top, "●", dot, false, 1);
                r.text(x + 2.0 * cw, top, &name, sb_fg, false, room - 2);
                hits.push((rect, Hit::Debug(DebugHit::Session(id))));
                x += w + cw * 1.5;
            }
            top += ch * 1.3;
        }

        // ---- list
        let field_y = sb.h - ch * 1.6;
        let bottom = field_y - ch * 0.3;
        self.files_rect = Rect { x: sb.x, y: top, w: sb.w, h: (bottom - top).max(0.0) };
        let visible = ((bottom - top) / ch).floor().max(0.0) as usize;
        let rows = self.debug.rows();
        let n = rows.len();
        let max_scroll = n.saturating_sub(visible);
        let scroll = self.debug.scroll.min(max_scroll);
        if rows.is_empty() && state.is_none() {
            let lines = [
                "Click the gutter (or ⌘F8) to set",
                "a breakpoint, then ⇧F9 or the bug",
                "in the title bar to debug.",
                "",
                "F8 step over · F7 step into",
                "⇧F8 step out · F9 resume",
            ];
            for (k, t) in lines.iter().enumerate() {
                r.text(x0, top + k as f32 * ch, t, with_alpha(muted, 0.85), false, inner);
            }
        }
        let frame_sel = self.debug.frame;
        for (ri, row) in rows.iter().enumerate().skip(scroll).take(visible) {
            let ry = top + (ri - scroll) as f32 * ch;
            let rect = Rect { x: sb.x, y: ry, w: sb.w, h: ch };
            let (rx, rw) = (sb.x + l.scale * 4.0, sb.w - l.scale * 8.0);
            let hover = rect.contains(mx, my);
            match row {
                Row::Section(t) => {
                    r.text(x0, ry, t, with_alpha(muted, 0.9), true, inner);
                }
                Row::Note(t) => {
                    r.text(x0 + cw, ry, t, muted, false, inner.saturating_sub(1));
                }
                Row::Frame(i) => {
                    let f = &self.debug.frames[*i];
                    if *i == frame_sel {
                        r.rect(rx, ry, rw, ch, sb_active);
                        r.rect(rx, ry, (2.0 * l.scale).round(), ch, accent);
                    } else if hover {
                        r.rect(rx, ry, rw, ch, mix(sb_bg, sb_active, 0.6));
                    }
                    let file = f
                        .path
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .map(|n| format!("{}:{}", n.to_string_lossy(), f.line + 1))
                        .unwrap_or_default();
                    let mine = f.path.as_ref().is_some_and(|p| self.run.root.as_ref().is_some_and(|r| p.starts_with(r)));
                    let used = r.text(x0 + cw, ry, &f.name, if mine { sb_fg } else { muted }, *i == frame_sel, inner.saturating_sub(1));
                    if used + 3 < inner {
                        r.text(x0 + (used + 2) as f32 * cw, ry, &file, with_alpha(muted, 0.85), false, inner - used - 2);
                    }
                    hits.push((rect, Hit::Debug(DebugHit::Frame(*i))));
                }
                Row::MoreFrames(k) => {
                    if hover {
                        r.rect(rx, ry, rw, ch, mix(sb_bg, sb_active, 0.6));
                    }
                    r.text(x0 + cw, ry, &format!("… {k} more frames"), accent, false, inner.saturating_sub(1));
                    hits.push((rect, Hit::Debug(DebugHit::MoreFrames)));
                }
                Row::Var { path, depth, var, watch } => {
                    if hover {
                        r.rect(rx, ry, rw, ch, mix(sb_bg, sb_active, 0.6));
                    }
                    let x = x0 + (*depth * 2) as f32 * cw;
                    let open = self.debug.expanded.contains(path);
                    if var.vref > 0 {
                        r.text(x, ry, ic.chevron(open), muted, false, 1);
                    }
                    let room = inner.saturating_sub(depth * 2 + 2 + if watch.is_some() { 2 } else { 0 });
                    let tx = x + 2.0 * cw;
                    let name_c = if watch.is_some() { accent } else { sb_fg };
                    let mut used = r.text(tx, ry, &var.name, name_c, false, room);
                    if !var.value.is_empty() || !var.ty.is_empty() {
                        let rest = room.saturating_sub(used);
                        let u2 = r.text(tx + used as f32 * cw, ry, " = ", muted, false, rest);
                        used += u2;
                        if !var.ty.is_empty() && var.ty != "error" {
                            let t = format!("{{{}}} ", var.ty);
                            used += r.text(tx + used as f32 * cw, ry, &t, with_alpha(muted, 0.8), false, room.saturating_sub(used));
                        }
                        let vc = match var.ty.as_str() {
                            "error" => red,
                            "str" => green,
                            "int" | "float" | "bool" | "NoneType" | "complex" => blue,
                            _ => mix(sb_fg, muted, 0.2),
                        };
                        r.text(tx + used as f32 * cw, ry, &one_line(&var.value, 400), vc, false, room.saturating_sub(used));
                    }
                    if let Some(i) = watch {
                        if hover {
                            let xr = Rect { x: sb.x + sb.w - cw * 2.5, y: ry, w: cw * 2.0, h: ch };
                            r.text(xr.x + cw * 0.5, ry, "×", if xr.contains(mx, my) { sb_fg } else { muted }, false, 1);
                            hits.push((xr, Hit::Debug(DebugHit::RemoveWatch(*i))));
                        }
                    }
                    if var.vref > 0 {
                        hits.push((rect, Hit::Debug(DebugHit::Var(path.clone()))));
                    }
                }
            }
        }
        if max_scroll > 0 {
            let track = bottom - top;
            let thumb = (track * visible as f32 / n as f32).max(ch);
            let tyy = top + (track - thumb) * scroll as f32 / max_scroll as f32;
            let sx = match self.sidebar_pos {
                SidebarPosition::Left => sb.x + sb.w - 5.0 * l.scale,
                SidebarPosition::Right => sb.x + 2.0 * l.scale,
            };
            r.rect(sx, tyy, 3.0 * l.scale, thumb, with_alpha(muted, 0.6));
        }

        // ---- watch field
        let fr = Rect { x: x0 - cw * 0.4, y: field_y, w: sb.w - 2.0 * cw + cw * 0.8, h: (ch * 1.3).round() };
        let focus = self.debug.field_focus;
        r.rrect(fr.x, fr.y, fr.w, fr.h, (5.0 * l.scale).round(), if focus { mix(sb_bg, sb_fg, 0.08) } else { mix(sb_bg, sb_fg, 0.04) });
        if focus {
            r.rrect(fr.x, fr.y + fr.h - l.scale.max(1.0), fr.w, l.scale.max(1.0), 0.0, accent);
        }
        let fy = fr.y + ((fr.h - ch) / 2.0).round();
        r.text(x0, fy, "+", muted, false, 1);
        let room = inner.saturating_sub(3);
        if self.debug.field.text().is_empty() && !focus {
            r.text(x0 + 2.0 * cw, fy, "add a watch (expression)", with_alpha(muted, 0.7), false, room);
        } else {
            self.debug.field.draw(r, x0 + 2.0 * cw, fy, room, sb_fg, accent, focus);
        }
        hits.push((fr, Hit::Debug(DebugHit::Field)));
        self.hits.extend(hits);
        self.debug.scroll = scroll;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_commands_run_under_debugpy() {
        let a = "127.0.0.1:5678";
        assert_eq!(debug_command("python app.py --x 1", a).unwrap(), "python -m debugpy --connect 127.0.0.1:5678 app.py --x 1");
        assert_eq!(
            debug_command("python -m uvicorn app.main:app --reload", a).unwrap(),
            "python -m debugpy --connect 127.0.0.1:5678 -m uvicorn app.main:app"
        );
        assert_eq!(
            debug_command("uvicorn app:app --reload --port 8000", a).unwrap(),
            "python -m debugpy --connect 127.0.0.1:5678 -m uvicorn app:app --port 8000"
        );
        assert_eq!(
            debug_command("python -m flask --app x run --debug", a).unwrap(),
            "python -m debugpy --connect 127.0.0.1:5678 -m flask --app x run --debug --no-reload"
        );
        assert_eq!(
            debug_command("python manage.py runserver", a).unwrap(),
            "python -m debugpy --connect 127.0.0.1:5678 manage.py runserver --noreload"
        );
        assert_eq!(debug_command("pytest -k foo", a).unwrap(), "python -m debugpy --connect 127.0.0.1:5678 -m pytest -k foo");
        // Behind wrappers that run it.
        assert_eq!(
            debug_command("sh local/wicterm/env.sh python manage.py runserver", a).unwrap(),
            "sh local/wicterm/env.sh python -m debugpy --connect 127.0.0.1:5678 manage.py runserver --noreload"
        );
        assert_eq!(debug_command("uv run pytest", a).unwrap(), "uv run python -m debugpy --connect 127.0.0.1:5678 -m pytest");
        assert_eq!(debug_command("sh -c 'python app.py'", a), None);
        assert_eq!(debug_command("celery -A app worker", a), None);
        assert!(debug_command("npm run dev", a).is_none());
        assert!(debug_command("python3-config --libs", a).is_none());
    }

    #[test]
    fn breakpoints_follow_edits() {
        let mut s: BTreeSet<usize> = [2, 5, 9].into_iter().collect();
        // Two lines inserted after line 3.
        apply_shift(&mut s, &LineShift { remove: 0..0, from: 4, delta: 2 });
        assert_eq!(s.iter().copied().collect::<Vec<_>>(), vec![2, 7, 11]);
        // Lines 6..8 deleted: the breakpoint on 7 goes, 11 moves up.
        apply_shift(&mut s, &LineShift { remove: 6..8, from: 8, delta: -2 });
        assert_eq!(s.iter().copied().collect::<Vec<_>>(), vec![2, 9]);
    }

    #[test]
    fn identifiers_skip_strings_and_comments() {
        assert_eq!(identifiers("total += i  # i again"), vec!["total", "i"]);
        assert_eq!(identifiers("print(\"x y\", data['a'], 3)"), vec!["print", "data"]);
    }

    #[test]
    fn dap_framing() {
        let mut buf = Vec::new();
        write_msg(&mut buf, &json!({"a": 1})).unwrap();
        write_msg(&mut buf, &json!({"b": "é"})).unwrap();
        let mut r = BufReader::new(&buf[..]);
        assert_eq!(read_msg(&mut r).unwrap(), json!({"a": 1}));
        assert_eq!(read_msg(&mut r).unwrap(), json!({"b": "é"}));
        assert!(read_msg(&mut r).is_none());
    }
}
