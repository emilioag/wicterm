//! Docker view, in the spirit of Dockge and Docker Desktop: the containers
//! grouped by compose stack (with the project's compose files that are not
//! up yet), and the images, volumes and networks, with everything to start,
//! stop, restart, pause, kill, remove, pull and prune them, logs and a shell
//! in a terminal tab, a detail panel with `docker inspect` (the compose file
//! for a stack), and a command bar for any other `docker …` line.
//!
//! ⇧⌘D shows it in place of the terminal. Everything goes through the
//! `docker` CLI (in the login shell's PATH), so it works the same with
//! Docker Desktop, OrbStack, colima or a remote `DOCKER_HOST`.

use super::render::Renderer;
use super::run::{Kind, RunConfig};
use super::*;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

/// How often the lists are read while the view shows.
const POLL: Duration = Duration::from_secs(2);
/// How often `docker stats` is read.
const STATS_POLL: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Sec {
    #[default]
    Containers,
    Images,
    Volumes,
    Networks,
}

impl Sec {
    const ALL: [Sec; 4] = [Sec::Containers, Sec::Images, Sec::Volumes, Sec::Networks];

    fn label(self) -> &'static str {
        match self {
            Sec::Containers => "Containers",
            Sec::Images => "Images",
            Sec::Volumes => "Volumes",
            Sec::Networks => "Networks",
        }
    }
}

/// What can be done to a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Start,
    Stop,
    Restart,
    Pause,
    Unpause,
    Kill,
    Remove,
    Logs,
    Shell,
    Browser,
    CopyId,
    CopyName,
    /// Stacks: `compose up -d` (creates, recreates what changed, starts).
    Up,
    Down,
    Pull,
    EditCompose,
    /// Images: put `docker run … IMAGE` in the command bar.
    RunImage,
    ForceRemove,
    /// Volumes: a shell in a throwaway container with the volume mounted.
    Browse,
}

impl Act {
    fn label(self) -> &'static str {
        match self {
            Act::Start => "▶ Start",
            Act::Stop => "■ Stop",
            Act::Restart => "↻ Restart",
            Act::Pause => "❚❚ Pause",
            Act::Unpause => "▶ Resume",
            Act::Kill => "Kill",
            Act::Remove => "✕ Remove…",
            Act::Logs => "≡ Logs",
            Act::Shell => "›_ Shell",
            Act::Browser => "↗ Open in Browser",
            Act::CopyId => "Copy ID",
            Act::CopyName => "Copy Name",
            Act::Up => "▲ Up",
            Act::Down => "▼ Down…",
            Act::Pull => "⤓ Pull",
            Act::EditCompose => "✎ Edit Compose File",
            Act::RunImage => "▶ Run…",
            Act::ForceRemove => "Force Remove…",
            Act::Browse => "›_ Browse",
        }
    }

    /// The short glyph of the buttons on a row.
    fn glyph(self) -> &'static str {
        match self {
            Act::Start | Act::Unpause | Act::RunImage => "▶",
            Act::Stop => "■",
            Act::Restart => "↻",
            Act::Pause => "❚❚",
            Act::Remove | Act::ForceRemove => "✕",
            Act::Logs => "≡",
            Act::Shell | Act::Browse => "›_",
            Act::Browser => "↗",
            Act::Up => "▲",
            Act::Down => "▼",
            Act::Pull => "⤓",
            Act::EditCompose => "✎",
            Act::Kill | Act::CopyId | Act::CopyName => "·",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DockHit {
    Section(Sec),
    Filter,
    Running,
    Refresh,
    Prune,
    New,
    Close,
    /// A row (its key).
    Row(String),
    /// A stack's fold arrow.
    Fold(String),
    /// A button: do this to that row.
    Act(Act, String),
    /// The bar of the marked rows: do this to all of them (that can).
    Bulk(Act),
    /// Unmark them all.
    Unmark,
    /// The command bar.
    Cmd,
    DetailClose,
    CopyDetail,
}

// ------------------------------------------------------------------ data

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    /// running, exited, paused, restarting, created, dead.
    pub state: String,
    /// "Up 3 days (healthy)".
    pub status: String,
    pub ports: String,
    pub project: String,
    pub service: String,
    pub created: String,
    pub command: String,
    pub networks: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stack {
    pub name: String,
    /// "running(2), exited(1)"; empty: not created (a compose file of the project).
    pub status: String,
    pub files: Vec<PathBuf>,
    pub dir: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Image {
    pub id: String,
    pub repo: String,
    pub tag: String,
    pub size: String,
    pub created: String,
}

impl Image {
    fn name(&self) -> String {
        if self.repo == "<none>" { format!("<none> {}", self.id) } else { format!("{}:{}", self.repo, self.tag) }
    }

    /// How docker commands should name it: repo:tag, else its ID.
    fn reference(&self) -> String {
        if self.repo == "<none>" || self.tag == "<none>" { self.id.clone() } else { format!("{}:{}", self.repo, self.tag) }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volume {
    pub name: String,
    pub driver: String,
    pub mountpoint: String,
    pub project: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Network {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub scope: String,
    pub project: String,
    pub internal: bool,
}

impl Network {
    fn builtin(&self) -> bool {
        matches!(self.name.as_str(), "bridge" | "host" | "none")
    }
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub containers: Vec<Container>,
    pub stacks: Vec<Stack>,
    pub images: Vec<Image>,
    pub volumes: Vec<Volume>,
    pub networks: Vec<Network>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Stat {
    pub cpu: String,
    pub mem: String,
}

pub enum DockerEvent {
    Snapshot(Box<Snapshot>),
    Stats(HashMap<String, Stat>),
    /// A command started from the view finished.
    Done { key: String, what: String, ok: bool, out: String },
    /// `docker inspect` of a row.
    Inspect { key: String, text: String },
}

// --------------------------------------------------------------- reading

fn docker_cmd() -> Command {
    let mut c = Command::new("docker");
    c.env("PATH", super::lsp::login_path()).stdin(Stdio::null());
    c
}

/// Run `docker args`: its stdout, or why it failed.
fn docker_out(args: &[&str]) -> Result<String, String> {
    let out = docker_cmd().args(args).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { "docker was not found in the PATH".to_string() } else { format!("docker: {e}") }
    })?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { format!("docker {} failed", args.join(" ")) } else { err })
    }
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(x) => x.to_string(),
    }
}

/// One JSON object per line (`--format '{{json .}}'`).
fn json_lines(out: &str) -> Vec<Value> {
    out.lines().filter_map(|l| serde_json::from_str(l.trim()).ok()).collect()
}

/// A label of docker's "k=v,k2=v2" list. A value with commas (compose's
/// config_files) continues in the pieces that have no `=`.
fn label(labels: &str, key: &str) -> String {
    let mut found: Option<String> = None;
    for piece in labels.split(',') {
        match piece.split_once('=') {
            Some((k, v)) => {
                if found.is_some() {
                    break;
                }
                if k == key {
                    found = Some(v.to_string());
                }
            }
            None => {
                if let Some(f) = &mut found {
                    f.push(',');
                    f.push_str(piece);
                }
            }
        }
    }
    found.unwrap_or_default()
}

pub fn parse_containers(out: &str) -> Vec<Container> {
    let mut v: Vec<Container> = json_lines(out)
        .iter()
        .map(|j| {
            let labels = s(j, "Labels");
            Container {
                id: s(j, "ID"),
                name: s(j, "Names"),
                image: s(j, "Image"),
                state: s(j, "State"),
                status: s(j, "Status"),
                ports: s(j, "Ports"),
                project: label(&labels, "com.docker.compose.project"),
                service: label(&labels, "com.docker.compose.service"),
                created: s(j, "CreatedAt"),
                command: s(j, "Command").trim_matches('"').to_string(),
                networks: s(j, "Networks"),
            }
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

pub fn parse_images(out: &str) -> Vec<Image> {
    let mut v: Vec<Image> = json_lines(out)
        .iter()
        .map(|j| Image { id: s(j, "ID"), repo: s(j, "Repository"), tag: s(j, "Tag"), size: s(j, "Size"), created: s(j, "CreatedSince") })
        .collect();
    v.sort_by(|a, b| (a.repo == "<none>", &a.repo, &a.tag).cmp(&(b.repo == "<none>", &b.repo, &b.tag)));
    v
}

pub fn parse_volumes(out: &str) -> Vec<Volume> {
    let mut v: Vec<Volume> = json_lines(out)
        .iter()
        .map(|j| Volume {
            name: s(j, "Name"),
            driver: s(j, "Driver"),
            mountpoint: s(j, "Mountpoint"),
            project: label(&s(j, "Labels"), "com.docker.compose.project"),
        })
        .collect();
    // Named volumes first, then the anonymous ones (64 hex digits).
    let anon = |n: &str| n.len() == 64 && n.chars().all(|c| c.is_ascii_hexdigit());
    v.sort_by(|a, b| (anon(&a.name), &a.name).cmp(&(anon(&b.name), &b.name)));
    v
}

pub fn parse_networks(out: &str) -> Vec<Network> {
    let mut v: Vec<Network> = json_lines(out)
        .iter()
        .map(|j| Network {
            id: s(j, "ID"),
            name: s(j, "Name"),
            driver: s(j, "Driver"),
            scope: s(j, "Scope"),
            project: label(&s(j, "Labels"), "com.docker.compose.project"),
            internal: s(j, "Internal") == "true",
        })
        .collect();
    v.sort_by(|a, b| (!a.builtin(), &a.name).cmp(&(!b.builtin(), &b.name)));
    v
}

/// `docker compose ls -a --format json`.
pub fn parse_stacks(out: &str) -> Vec<Stack> {
    let Ok(Value::Array(a)) = serde_json::from_str::<Value>(out.trim()) else { return Vec::new() };
    a.iter()
        .map(|j| Stack {
            name: s(j, "Name"),
            status: s(j, "Status"),
            files: s(j, "ConfigFiles").split(',').filter(|f| !f.is_empty()).map(PathBuf::from).collect(),
            dir: None,
        })
        .collect()
}

/// The compose project a file starts by default: its top-level `name:`, else
/// its folder's name the way compose normalises it.
pub fn project_name(file: &Path) -> String {
    if let Ok(text) = std::fs::read_to_string(file) {
        for l in text.lines() {
            if let Some(v) = l.strip_prefix("name:") {
                let v = v.trim().trim_matches(|c| c == '"' || c == '\'');
                if !v.is_empty() && !v.contains('$') {
                    return v.to_string();
                }
            }
        }
    }
    let dir = file.parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    dir.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect()
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// Everything the view lists, read now.
fn fetch(root: Option<&Path>) -> Snapshot {
    let containers = match docker_out(&["ps", "-a", "--format", "{{json .}}"]) {
        Ok(o) => parse_containers(&o),
        Err(e) => return Snapshot { error: Some(e), ..Default::default() },
    };
    let images = docker_out(&["images", "--format", "{{json .}}"]).map(|o| parse_images(&o)).unwrap_or_default();
    let volumes = docker_out(&["volume", "ls", "--format", "{{json .}}"]).map(|o| parse_volumes(&o)).unwrap_or_default();
    let networks = docker_out(&["network", "ls", "--format", "{{json .}}"]).map(|o| parse_networks(&o)).unwrap_or_default();
    let mut stacks = docker_out(&["compose", "ls", "-a", "--format", "json"]).map(|o| parse_stacks(&o)).unwrap_or_default();
    // Projects of containers compose ls does not know (another compose version).
    for c in &containers {
        if !c.project.is_empty() && !stacks.iter().any(|s| s.name == c.project) {
            stacks.push(Stack { name: c.project.clone(), status: String::new(), files: Vec::new(), dir: None });
        }
    }
    // The project's compose files that are not up: ready for ▲ Up.
    if let Some(root) = root {
        for f in super::docker::find_files(root).0 {
            if stacks.iter().any(|s| s.files.iter().any(|x| same_file(x, &f))) {
                continue;
            }
            let name = project_name(&f);
            if let Some(s) = stacks.iter_mut().find(|s| s.name == name) {
                if s.files.is_empty() {
                    s.files.push(f);
                }
                continue;
            }
            stacks.push(Stack { name, status: String::new(), files: vec![f], dir: None });
        }
    }
    for s in &mut stacks {
        s.dir = s.files.first().and_then(|f| f.parent()).map(Path::to_path_buf);
        if s.status.is_empty() {
            let mut counts: Vec<(String, usize)> = Vec::new();
            for c in containers.iter().filter(|c| c.project == s.name) {
                match counts.iter_mut().find(|(st, _)| *st == c.state) {
                    Some((_, n)) => *n += 1,
                    None => counts.push((c.state.clone(), 1)),
                }
            }
            s.status = counts.iter().map(|(st, n)| format!("{st}({n})")).collect::<Vec<_>>().join(", ");
        }
    }
    stacks.sort_by(|a, b| a.name.cmp(&b.name));
    Snapshot { containers, stacks, images, volumes, networks, error: None }
}

fn fetch_stats() -> Option<HashMap<String, Stat>> {
    let out = docker_out(&["stats", "--no-stream", "--format", "{{json .}}"]).ok()?;
    Some(
        json_lines(&out)
            .iter()
            .map(|j| {
                let mem = s(j, "MemUsage");
                let mem = mem.split(" /").next().unwrap_or("").trim().to_string();
                (s(j, "ID"), Stat { cpu: s(j, "CPUPerc"), mem })
            })
            .collect(),
    )
}

/// Reads the lists (and the stats) while the view shows; stops when dropped.
pub(super) struct Poller {
    stop: Arc<AtomicBool>,
    kick: Arc<AtomicBool>,
}

impl Drop for Poller {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Poller {
    /// Read again now.
    fn kick(&self) {
        self.kick.store(true, Ordering::Relaxed);
    }
}

/// Wait `d`, waking early when stopped or kicked.
fn nap(d: Duration, stop: &AtomicBool, kick: Option<&AtomicBool>) {
    let until = Instant::now() + d;
    while Instant::now() < until && !stop.load(Ordering::Relaxed) {
        if kick.is_some_and(|k| k.swap(false, Ordering::Relaxed)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

fn spawn_poller(root: Option<PathBuf>, proxy: EventLoopProxy<UserEvent>) -> Poller {
    let stop = Arc::new(AtomicBool::new(false));
    let kick = Arc::new(AtomicBool::new(false));
    {
        let (stop, kick, proxy) = (stop.clone(), kick.clone(), proxy.clone());
        let _ = std::thread::Builder::new().name("docker".into()).spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let snap = fetch(root.as_deref());
                if stop.load(Ordering::Relaxed) || proxy.send_event(UserEvent::Docker(DockerEvent::Snapshot(Box::new(snap)))).is_err() {
                    break;
                }
                nap(POLL, &stop, Some(&kick));
            }
        });
    }
    {
        let stop = stop.clone();
        let _ = std::thread::Builder::new().name("docker-stats".into()).spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Some(st) = fetch_stats() {
                    if stop.load(Ordering::Relaxed) || proxy.send_event(UserEvent::Docker(DockerEvent::Stats(st))).is_err() {
                        break;
                    }
                }
                nap(STATS_POLL, &stop, None);
            }
        });
    }
    Poller { stop, kick }
}

// ------------------------------------------------------------------ rows

#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Stack(usize),
    /// A container; true: inside a stack (indented).
    Container(usize, bool),
    /// "Standalone" title above the containers of no stack.
    Standalone,
    Image(usize),
    Volume(usize),
    Network(usize),
}

/// The view's state.
#[derive(Default)]
pub struct DockerView {
    pub open: bool,
    sec: Sec,
    snap: Option<Snapshot>,
    stats: HashMap<String, Stat>,
    poller: Option<Poller>,
    /// The project the poller looks in.
    root: Option<PathBuf>,
    /// Selected row (its key).
    sel: Option<String>,
    /// Rows marked to act on together (⌘-click, ⇧-click, ⌘A), by key; and
    /// where a ⇧-click range starts.
    marked: Vec<String>,
    anchor: Option<String>,
    folded: HashSet<String>,
    running_only: bool,
    pub filter: TextField,
    pub filter_focus: bool,
    pub cmd: TextField,
    pub cmd_focus: bool,
    scroll: usize,
    /// Rows that fit in the table.
    rows: usize,
    /// The detail panel's text: (row key, lines).
    detail: Option<(String, Vec<String>)>,
    detail_scroll: usize,
    detail_rect: Rect,
    /// Rows with a command running: key → "stopping…".
    busy: HashMap<String, String>,
    /// Actions of the open right-click menu.
    menu: Vec<(Act, String)>,
}

fn lower_has(hay: &str, needle: &str) -> bool {
    needle.is_empty() || hay.to_lowercase().contains(needle)
}

impl DockerView {
    fn key(&self, row: Row) -> String {
        let Some(s) = &self.snap else { return String::new() };
        match row {
            Row::Stack(i) => format!("s:{}", s.stacks[i].name),
            Row::Container(i, _) => format!("c:{}", s.containers[i].id),
            Row::Standalone => "standalone".into(),
            Row::Image(i) => format!("i:{}", s.images[i].reference()),
            Row::Volume(i) => format!("v:{}", s.volumes[i].name),
            Row::Network(i) => format!("n:{}", s.networks[i].id),
        }
    }

    fn row_of(&self, key: &str) -> Option<Row> {
        let s = self.snap.as_ref()?;
        let (kind, id) = key.split_once(':')?;
        match kind {
            "s" => s.stacks.iter().position(|x| x.name == id).map(Row::Stack),
            "c" => s.containers.iter().position(|x| x.id == id).map(|i| Row::Container(i, !s.containers[i].project.is_empty())),
            "i" => s.images.iter().position(|x| x.reference() == id).map(Row::Image),
            "v" => s.volumes.iter().position(|x| x.name == id).map(Row::Volume),
            "n" => s.networks.iter().position(|x| x.id == id).map(Row::Network),
            _ => None,
        }
    }

    fn count(&self, sec: Sec) -> usize {
        let Some(s) = &self.snap else { return 0 };
        match sec {
            Sec::Containers => s.containers.len(),
            Sec::Images => s.images.len(),
            Sec::Volumes => s.volumes.len(),
            Sec::Networks => s.networks.len(),
        }
    }

    fn container_matches(&self, c: &Container, q: &str) -> bool {
        (!self.running_only || c.state == "running")
            && (lower_has(&c.name, q) || lower_has(&c.image, q) || lower_has(&c.ports, q) || lower_has(&c.status, q) || lower_has(&c.service, q))
    }

    /// The rows on screen, in order (filter, folds and "running only" applied).
    fn visible(&self) -> Vec<Row> {
        let Some(s) = &self.snap else { return Vec::new() };
        let q = self.filter.text().trim().to_lowercase();
        let mut out = Vec::new();
        match self.sec {
            Sec::Containers => {
                for (si, st) in s.stacks.iter().enumerate() {
                    let name_hit = !q.is_empty() && st.name.to_lowercase().contains(&q);
                    let kids: Vec<usize> = s
                        .containers
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.project == st.name)
                        .filter(|(_, c)| if name_hit { !self.running_only || c.state == "running" } else { self.container_matches(c, &q) })
                        .map(|(i, _)| i)
                        .collect();
                    let show = if self.running_only {
                        !kids.is_empty()
                    } else {
                        q.is_empty() || name_hit || !kids.is_empty()
                    };
                    if !show {
                        continue;
                    }
                    out.push(Row::Stack(si));
                    if !self.folded.contains(&st.name) {
                        out.extend(kids.into_iter().map(|i| Row::Container(i, true)));
                    }
                }
                let alone: Vec<usize> =
                    s.containers.iter().enumerate().filter(|(_, c)| c.project.is_empty() && self.container_matches(c, &q)).map(|(i, _)| i).collect();
                if !alone.is_empty() {
                    if !out.is_empty() {
                        out.push(Row::Standalone);
                    }
                    out.extend(alone.into_iter().map(|i| Row::Container(i, false)));
                }
            }
            Sec::Images => {
                for (i, im) in s.images.iter().enumerate() {
                    if lower_has(&im.name(), &q) || lower_has(&im.id, &q) {
                        out.push(Row::Image(i));
                    }
                }
            }
            Sec::Volumes => {
                for (i, v) in s.volumes.iter().enumerate() {
                    if lower_has(&v.name, &q) || lower_has(&v.project, &q) || lower_has(&v.driver, &q) {
                        out.push(Row::Volume(i));
                    }
                }
            }
            Sec::Networks => {
                for (i, n) in s.networks.iter().enumerate() {
                    if lower_has(&n.name, &q) || lower_has(&n.project, &q) || lower_has(&n.driver, &q) || lower_has(&n.id, &q) {
                        out.push(Row::Network(i));
                    }
                }
            }
        }
        out
    }

    fn stack_containers<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Container> + 'a {
        self.snap.iter().flat_map(|s| s.containers.iter()).filter(move |c| c.project == name)
    }

    /// Containers using an image.
    fn image_users(&self, im: &Image) -> usize {
        let Some(s) = &self.snap else { return 0 };
        let full = format!("{}:{}", im.repo, im.tag);
        s.containers
            .iter()
            .filter(|c| c.image == full || (im.tag == "latest" && c.image == im.repo) || (!im.id.is_empty() && c.image.starts_with(&im.id)))
            .count()
    }

    /// What can be done to a row, the most used first.
    fn actions(&self, row: Row) -> Vec<Act> {
        let Some(s) = &self.snap else { return Vec::new() };
        match row {
            Row::Container(i, _) => {
                let c = &s.containers[i];
                let mut v = match c.state.as_str() {
                    "running" | "restarting" => vec![Act::Stop, Act::Restart, Act::Logs, Act::Shell, Act::Pause, Act::Kill],
                    "paused" => vec![Act::Unpause, Act::Stop, Act::Logs, Act::Kill],
                    _ => vec![Act::Start, Act::Logs],
                };
                if c.state == "running" && first_port(&c.ports).is_some() {
                    v.push(Act::Browser);
                }
                v.extend([Act::Remove, Act::CopyId, Act::CopyName]);
                v
            }
            Row::Stack(i) => {
                let st = &s.stacks[i];
                let files = !st.files.is_empty();
                let n = self.stack_containers(&st.name).count();
                let running = self.stack_containers(&st.name).any(|c| c.state == "running");
                let mut v = Vec::new();
                if n == 0 {
                    v.extend([Act::Up, Act::Pull]);
                } else if running {
                    v.extend([Act::Stop, Act::Restart, Act::Logs]);
                    if files {
                        v.extend([Act::Up, Act::Pull]);
                    }
                    v.push(Act::Down);
                } else {
                    v.push(if files { Act::Up } else { Act::Start });
                    if files {
                        v.push(Act::Start);
                    }
                    v.extend([Act::Logs, Act::Down]);
                }
                if files {
                    v.push(Act::EditCompose);
                }
                v.push(Act::CopyName);
                v.dedup();
                v
            }
            Row::Image(_) => vec![Act::RunImage, Act::Pull, Act::Remove, Act::ForceRemove, Act::CopyId, Act::CopyName],
            Row::Volume(_) => vec![Act::Browse, Act::Remove, Act::CopyName],
            Row::Network(i) => {
                if s.networks[i].builtin() {
                    vec![Act::CopyId, Act::CopyName]
                } else {
                    vec![Act::Remove, Act::CopyId, Act::CopyName]
                }
            }
            Row::Standalone => Vec::new(),
        }
    }

    /// The buttons drawn on a row (a few of its actions).
    fn row_buttons(&self, row: Row) -> Vec<Act> {
        let keep = |a: &Act| {
            matches!(a, Act::Start | Act::Stop | Act::Unpause | Act::Restart | Act::Logs | Act::Shell | Act::Remove | Act::Up | Act::Down | Act::RunImage | Act::Browse)
        };
        let mut v: Vec<Act> = self.actions(row).into_iter().filter(keep).collect();
        if let Row::Stack(_) = row {
            let stop = v.contains(&Act::Stop);
            v.retain(|a| *a != Act::Up || !stop);
        }
        v
    }

    /// What can be done to the marked rows: each action at least one of them takes.
    fn bulk_actions(&self) -> Vec<Act> {
        BULK.into_iter().filter(|a| self.marked.iter().filter_map(|k| self.row_of(k)).any(|r| self.actions(r).contains(a))).collect()
    }

    /// The rows marked that take `act`.
    fn marked_for(&self, act: Act) -> Vec<String> {
        self.marked.iter().filter(|k| self.row_of(k).is_some_and(|r| self.actions(r).contains(&act))).cloned().collect()
    }

    /// ⌘-click: mark `key` or unmark it (the selected row joins the first time).
    fn toggle_mark(&mut self, key: &str) {
        if self.marked.is_empty() {
            if let Some(s) = self.sel.clone().filter(|s| s != key) {
                self.marked.push(s);
            }
        }
        match self.marked.iter().position(|k| k == key) {
            Some(i) => {
                self.marked.remove(i);
            }
            None => self.marked.push(key.to_string()),
        }
        self.anchor = Some(key.to_string());
    }

    /// ⇧-click: mark the rows from the anchor (or the selected one) to `key`.
    fn mark_range(&mut self, key: &str) {
        let keys: Vec<String> = self.visible().into_iter().filter(|r| *r != Row::Standalone).map(|r| self.key(r)).collect();
        let from = self.anchor.clone().or_else(|| self.sel.clone()).and_then(|a| keys.iter().position(|k| *k == a));
        let Some(to) = keys.iter().position(|k| k == key) else { return };
        let from = from.unwrap_or(to);
        let (a, b) = if from <= to { (from, to) } else { (to, from) };
        self.marked = keys[a..=b].to_vec();
        if self.anchor.is_none() {
            self.anchor = Some(keys[from].clone());
        }
    }

    /// ⌘A: mark every row shown.
    fn mark_all(&mut self) {
        self.marked = self.visible().into_iter().filter(|r| *r != Row::Standalone).map(|r| self.key(r)).collect();
    }

    fn unmark(&mut self) {
        self.marked.clear();
        self.anchor = None;
    }

    fn select(&mut self, key: Option<String>) {
        if self.sel != key {
            self.detail = None;
            self.detail_scroll = 0;
        }
        self.sel = key;
    }

    /// Move the selection `d` rows (keeping it on screen).
    fn move_sel(&mut self, d: i64) {
        let rows: Vec<Row> = self.visible().into_iter().filter(|r| *r != Row::Standalone).collect();
        if rows.is_empty() {
            return;
        }
        let keys: Vec<String> = rows.iter().map(|r| self.key(*r)).collect();
        let cur = self.sel.as_ref().and_then(|k| keys.iter().position(|x| x == k));
        let to = match cur {
            Some(c) => (c as i64 + d).clamp(0, keys.len() as i64 - 1) as usize,
            None if d < 0 => keys.len() - 1,
            None => 0,
        };
        self.select(Some(keys[to].clone()));
        // Scroll so the row shows (positions count the "Standalone" title too).
        let all = self.visible();
        if let Some(pos) = all.iter().position(|r| self.key(*r) == keys[to]) {
            if pos < self.scroll {
                self.scroll = pos;
            } else if self.rows > 0 && pos >= self.scroll + self.rows {
                self.scroll = pos + 1 - self.rows;
            }
        }
    }
}

/// What the marked rows can have done to them together, in the bar's order.
const BULK: [Act; 9] = [Act::Start, Act::Stop, Act::Restart, Act::Pause, Act::Unpause, Act::Kill, Act::Up, Act::Down, Act::Remove];

/// The first published host port: "0.0.0.0:8080->80/tcp" → 8080.
fn first_port(ports: &str) -> Option<u16> {
    ports.split(',').find_map(|p| {
        let (host, _) = p.trim().split_once("->")?;
        host.rsplit(':').next()?.split('-').next()?.parse().ok()
    })
}

/// Shell-quote for the command lines typed in tabs.
fn q(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+:@=,".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// `docker compose -p NAME -f a.yaml …` for a stack.
fn compose_prefix(st: &Stack) -> String {
    let mut s = format!("docker compose -p {}", q(&st.name));
    for f in st.files.iter().filter(|f| f.is_file()) {
        s.push_str(&format!(" -f {}", q(&f.to_string_lossy())));
    }
    s
}

/// A command line that needs a terminal: it asks for input, follows output
/// or shows progress for a while.
pub fn needs_terminal(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    let has = |w: &str| words.contains(&w);
    let interactive = words.iter().any(|w| {
        matches!(*w, "-i" | "--interactive" | "--tty") || (w.starts_with('-') && !w.starts_with("--") && w.len() <= 4 && w.contains('i') && w.contains('t'))
    });
    let follow = has("logs") && (has("-f") || has("--follow"));
    let detached = has("-d") || has("--detach");
    interactive
        || follow
        || has("exec")
        || has("attach")
        || has("build")
        || has("pull")
        || has("push")
        || (has("run") && !detached)
        || (has("up") && !detached)
        || has("stats") && !has("--no-stream")
        || has("events")
}

/// Cut `s` to `n` cells, ending with "…" if it did not fit.
fn fit(s: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// "running(2), exited(1)" → "2 running · 1 exited".
fn stack_status(s: &str) -> String {
    if s.is_empty() {
        return "not created".into();
    }
    s.split(", ")
        .map(|p| match p.split_once('(') {
            Some((st, n)) => format!("{} {st}", n.trim_end_matches(')')),
            None => p.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

// ------------------------------------------------------------------- app

impl App {
    pub(super) fn docker_visible(&self) -> bool {
        self.dock.open && self.layout().is_some_and(|l| !l.term_hidden)
    }

    pub(super) fn docker_area(&self) -> Option<Rect> {
        if !self.dock.open {
            return None;
        }
        let l = self.layout()?;
        if l.term_hidden {
            return None;
        }
        Some(Self::docker_rect(&l))
    }

    fn docker_rect(l: &Layout) -> Rect {
        let y = if l.editor.is_some() { l.grid_y } else { l.top };
        Rect { x: l.term.x, y, w: l.term.w, h: l.term.h - y }
    }

    /// ⇧⌘D: the Docker view, or the terminal again.
    pub(super) fn toggle_docker(&mut self) {
        if self.dock.open {
            self.dock.open = false;
            self.dock.filter_focus = false;
            self.dock.cmd_focus = false;
        } else {
            if self.terminal_hidden && !self.files.is_empty() {
                self.toggle_terminal();
            }
            self.dock.open = true;
            self.db.open = false;
            self.focus_editor = false;
            if let Some(p) = &self.dock.poller {
                p.kick();
            }
        }
        self.docker_tick();
        self.redraw();
    }

    /// Read docker while the view shows (and from the current project).
    pub(super) fn docker_tick(&mut self) {
        let want = self.docker_visible();
        if want && (self.dock.poller.is_none() || self.dock.root != self.project) {
            self.dock.root = self.project.clone();
            self.dock.poller = Some(spawn_poller(self.project.clone(), self.proxy.clone()));
        } else if !want {
            self.dock.poller = None;
        }
    }

    fn docker_refresh(&mut self) {
        if let Some(p) = &self.dock.poller {
            p.kick();
        }
    }

    pub(super) fn on_docker(&mut self, ev: DockerEvent) {
        match ev {
            DockerEvent::Snapshot(s) => {
                self.dock.snap = Some(*s);
                // Forget the selection of what is gone.
                if let Some(k) = self.dock.sel.clone() {
                    if self.dock.row_of(&k).is_none() {
                        self.dock.select(None);
                    }
                }
                if self.dock.sel.is_some() && self.dock.detail.is_none() {
                    self.docker_detail();
                }
                let marked: Vec<String> = self.dock.marked.iter().filter(|k| self.dock.row_of(k).is_some()).cloned().collect();
                self.dock.marked = marked;
            }
            DockerEvent::Stats(st) => self.dock.stats = st,
            DockerEvent::Done { key, what, ok, out } => {
                self.dock.busy.remove(&key);
                let last = out.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
                if ok {
                    self.toast(format!("✓ {what}"));
                } else {
                    self.toast(format!("✗ {what}: {last}"));
                }
                self.docker_refresh();
            }
            DockerEvent::Inspect { key, text } => {
                if self.dock.sel.as_deref() == Some(key.as_str()) {
                    self.dock.detail = Some((key, text.lines().map(str::to_string).collect()));
                }
            }
        }
        if self.dock.open {
            self.redraw();
        }
    }

    /// Fill the detail panel of the selected row: `docker inspect` (the
    /// compose file for a stack).
    fn docker_detail(&mut self) {
        let Some(key) = self.dock.sel.clone() else { return };
        let Some(row) = self.dock.row_of(&key) else { return };
        let Some(snap) = &self.dock.snap else { return };
        let (what, id) = match row {
            Row::Stack(i) => {
                let st = &snap.stacks[i];
                let text = match st.files.first() {
                    Some(f) => match std::fs::read_to_string(f) {
                        Ok(t) => format!("# {}\n{t}", f.display()),
                        Err(e) => format!("# {}: {e}", f.display()),
                    },
                    None => "# The compose file of this stack is not known.".into(),
                };
                self.dock.detail = Some((key, text.lines().map(str::to_string).collect()));
                return;
            }
            Row::Container(i, _) => ("container", snap.containers[i].id.clone()),
            Row::Image(i) => ("image", snap.images[i].id.clone()),
            Row::Volume(i) => ("volume", snap.volumes[i].name.clone()),
            Row::Network(i) => ("network", snap.networks[i].id.clone()),
            Row::Standalone => return,
        };
        self.dock.detail = Some((key.clone(), vec!["Loading…".into()]));
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let text = match docker_out(&[what, "inspect", &id]) {
                Ok(o) => match serde_json::from_str::<Value>(&o) {
                    Ok(Value::Array(mut a)) if !a.is_empty() => serde_json::to_string_pretty(&a.remove(0)).unwrap_or(o),
                    _ => o,
                },
                Err(e) => e,
            };
            let _ = proxy.send_event(UserEvent::Docker(DockerEvent::Inspect { key, text }));
        });
    }

    /// Run `line` in the background; `key` shows `label` while it runs.
    fn docker_bg(&mut self, key: &str, label: &str, what: String, line: String, cwd: Option<PathBuf>) {
        self.dock.busy.insert(key.to_string(), label.to_string());
        let proxy = self.proxy.clone();
        let key = key.to_string();
        std::thread::spawn(move || {
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(&line).env("PATH", super::lsp::login_path()).stdin(Stdio::null());
            if let Some(d) = cwd.filter(|d| d.is_dir()) {
                c.current_dir(d);
            }
            let (ok, out) = match c.output() {
                Ok(o) => {
                    let mut t = String::from_utf8_lossy(&o.stdout).into_owned();
                    t.push_str(&String::from_utf8_lossy(&o.stderr));
                    (o.status.success(), t)
                }
                Err(e) => (false, e.to_string()),
            };
            let _ = proxy.send_event(UserEvent::Docker(DockerEvent::Done { key, what, ok, out }));
        });
        self.redraw();
    }

    /// Run `line` in a terminal tab of its own (one per `id`), named `name`.
    fn docker_tab(&mut self, id: &str, name: &str, cwd: Option<PathBuf>, line: String) {
        let cwd = cwd.or_else(|| self.project.clone()).or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("/"));
        let c = RunConfig {
            id: format!("docker:{id}"),
            name: name.to_string(),
            command: line.clone(),
            cwd,
            env: Vec::new(),
            kind: Kind::Docker,
            python: false,
            detail: String::new(),
            environment: None,
            depends_on: Vec::new(),
            compound: Vec::new(),
            ready: None,
            env_file: Vec::new(),
        };
        self.dock.open = false;
        self.dock.filter_focus = false;
        self.dock.cmd_focus = false;
        self.run_line_now(&c, line, "Docker");
        self.docker_tick();
    }

    fn docker_copy(&mut self, text: String, what: &str) {
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            Ok(()) => self.toast(format!("copied {what}")),
            Err(e) => self.toast(format!("clipboard: {e}")),
        }
    }

    /// Put `text` in the command bar, ready to edit.
    fn docker_prefill(&mut self, text: &str) {
        self.dock.cmd = TextField::new(text);
        self.dock.cmd_focus = true;
        self.dock.filter_focus = false;
        self.redraw();
    }

    /// Do `act` to the row `key`.
    pub(super) fn docker_act(&mut self, act: Act, key: &str) {
        self.docker_act_ask(act, key, true);
    }

    /// Do `act` to the marked rows that take it: one question for all.
    fn docker_act_many(&mut self, act: Act) {
        let keys = self.dock.marked_for(act);
        if keys.is_empty() {
            return;
        }
        if keys.len() == 1 {
            self.docker_act(act, &keys[0]);
            return;
        }
        let names: Vec<String> = keys.iter().map(|k| self.docker_name(k)).collect();
        let what = |one: &str, many: &str| if keys.len() == 1 { one.to_string() } else { format!("{} {many}", keys.len()) };
        let kind = match keys[0].split(':').next().unwrap_or("") {
            "c" if keys.iter().all(|k| k.starts_with("c:")) => what("container", "containers"),
            "s" if keys.iter().all(|k| k.starts_with("s:")) => what("stack", "stacks"),
            "i" if keys.iter().all(|k| k.starts_with("i:")) => what("image", "images"),
            "v" if keys.iter().all(|k| k.starts_with("v:")) => what("volume", "volumes"),
            "n" if keys.iter().all(|k| k.starts_with("n:")) => what("network", "networks"),
            _ => what("item", "items"),
        };
        let mut list = names.iter().take(8).map(|n| format!("• {}", fit(n, 48))).collect::<Vec<_>>().join("\n");
        if names.len() > 8 {
            list.push_str(&format!("\n… and {} more", names.len() - 8));
        }
        let ask = match act {
            Act::Remove | Act::ForceRemove => Some((
                format!("Remove {kind}?"),
                match keys[0].split(':').next().unwrap_or("") {
                    "c" => "Running ones are stopped first. Their writable layers are lost; volumes are kept.",
                    "i" => "Docker refuses the ones containers use.",
                    "v" => "Their data is deleted for good.",
                    "n" => "Docker refuses the ones containers are connected to.",
                    _ => "This can't be undone.",
                },
            )),
            Act::Down => Some((format!("Take {kind} down?"), "Their containers and networks are removed. Volumes and images are kept.")),
            Act::Kill => Some((format!("Kill {kind}?"), "They get SIGKILL: no clean shutdown.")),
            _ => None,
        };
        if let Some((title, desc)) = ask {
            let verb = match act {
                Act::Down => "Down",
                Act::Kill => "Kill",
                _ => "Remove",
            };
            if !self.confirm(&title, &format!("{desc}\n\n{list}"), verb) {
                return;
            }
        }
        for k in &keys {
            self.docker_act_ask(act, k, false);
        }
    }

    /// The name a row shows (for questions).
    fn docker_name(&self, key: &str) -> String {
        let (Some(row), Some(s)) = (self.dock.row_of(key), self.dock.snap.as_ref()) else { return key.to_string() };
        match row {
            Row::Container(i, _) => s.containers[i].name.clone(),
            Row::Stack(i) => s.stacks[i].name.clone(),
            Row::Image(i) => s.images[i].name(),
            Row::Volume(i) => s.volumes[i].name.clone(),
            Row::Network(i) => s.networks[i].name.clone(),
            Row::Standalone => String::new(),
        }
    }

    /// Do `act` to the row `key`; `ask`: confirm what can't be undone.
    fn docker_act_ask(&mut self, act: Act, key: &str, ask: bool) {
        let Some(row) = self.dock.row_of(key) else { return };
        let Some(snap) = self.dock.snap.clone() else { return };
        match row {
            Row::Container(i, _) => {
                let c = &snap.containers[i];
                let (id, name) = (c.id.clone(), c.name.clone());
                let simple = |verb: &str| format!("docker {verb} {}", q(&id));
                match act {
                    Act::Start => self.docker_bg(key, "starting…", format!("started {name}"), simple("start"), None),
                    Act::Stop => self.docker_bg(key, "stopping…", format!("stopped {name}"), simple("stop"), None),
                    Act::Restart => self.docker_bg(key, "restarting…", format!("restarted {name}"), simple("restart"), None),
                    Act::Pause => self.docker_bg(key, "pausing…", format!("paused {name}"), simple("pause"), None),
                    Act::Unpause => self.docker_bg(key, "resuming…", format!("resumed {name}"), simple("unpause"), None),
                    Act::Kill => self.docker_bg(key, "killing…", format!("killed {name}"), simple("kill"), None),
                    Act::Remove | Act::ForceRemove => {
                        let running = c.state == "running" || c.state == "paused" || c.state == "restarting";
                        let desc = if running { "It is running: it will be stopped first." } else { "Its writable layer is lost; volumes are kept." };
                        if !ask || self.confirm(&format!("Remove container “{name}”?"), desc, "Remove") {
                            self.docker_bg(key, "removing…", format!("removed {name}"), format!("docker rm -f {}", q(&id)), None);
                        }
                    }
                    Act::Logs => self.docker_tab(&format!("logs:{name}"), &format!("logs: {name}"), None, format!("docker logs -f --tail 1000 {}", q(&name))),
                    Act::Shell => self.docker_tab(
                        &format!("sh:{name}"),
                        &format!("sh: {name}"),
                        None,
                        format!("docker exec -it {} sh -c 'command -v bash >/dev/null && exec bash || exec sh'", q(&name)),
                    ),
                    Act::Browser => {
                        if let Some(p) = first_port(&c.ports) {
                            let _ = Command::new("open").arg(format!("http://localhost:{p}")).spawn();
                        }
                    }
                    Act::CopyId => self.docker_copy(id, "ID"),
                    Act::CopyName => self.docker_copy(name, "name"),
                    _ => {}
                }
            }
            Row::Stack(i) => {
                let st = snap.stacks[i].clone();
                let pre = compose_prefix(&st);
                let name = st.name.clone();
                let dir = st.dir.clone();
                match act {
                    Act::Up => self.docker_tab(&format!("up:{name}"), &format!("up: {name}"), dir, format!("{pre} up -d --remove-orphans")),
                    Act::Pull => self.docker_tab(&format!("pull:{name}"), &format!("pull: {name}"), dir, format!("{pre} pull")),
                    Act::Logs => self.docker_tab(&format!("logs:{name}"), &format!("logs: {name}"), dir, format!("{pre} logs -f --tail 500")),
                    Act::Start => self.docker_bg(key, "starting…", format!("started {name}"), format!("{pre} start"), dir),
                    Act::Stop => self.docker_bg(key, "stopping…", format!("stopped {name}"), format!("{pre} stop"), dir),
                    Act::Restart => self.docker_bg(key, "restarting…", format!("restarted {name}"), format!("{pre} restart"), dir),
                    Act::Down => {
                        if !ask || self.confirm(
                            &format!("Take stack “{name}” down?"),
                            "Its containers and networks are removed. Volumes and images are kept.",
                            "Down",
                        ) {
                            self.docker_bg(key, "removing…", format!("{name} is down"), format!("{pre} down --remove-orphans"), dir);
                        }
                    }
                    Act::EditCompose => {
                        if let Some(f) = st.files.first() {
                            self.dock.open = false;
                            self.open_file(f);
                        }
                    }
                    Act::CopyName => self.docker_copy(name, "name"),
                    _ => {}
                }
            }
            Row::Image(i) => {
                let im = &snap.images[i];
                let r = im.reference();
                match act {
                    Act::RunImage => self.docker_prefill(&format!("docker run -it --rm {} ", q(&r))),
                    Act::Pull => {
                        if im.repo == "<none>" {
                            self.toast("an image without a name cannot be pulled");
                        } else {
                            self.docker_tab(&format!("pull:{r}"), &format!("pull: {r}"), None, format!("docker pull {}", q(&r)));
                        }
                    }
                    Act::Remove | Act::ForceRemove => {
                        let force = act == Act::ForceRemove;
                        let users = self.dock.image_users(im);
                        let desc = match (force, users) {
                            (true, _) => "Removed even if containers use it or it has other tags.".to_string(),
                            (false, 0) => "No container uses it.".to_string(),
                            (false, n) => format!("{n} container(s) use it: docker will refuse unless they are removed (use Force Remove)."),
                        };
                        if !ask || self.confirm(&format!("Remove image “{}”?", im.name()), &desc, "Remove") {
                            let f = if force { "-f " } else { "" };
                            self.docker_bg(key, "removing…", format!("removed {}", im.name()), format!("docker rmi {f}{}", q(&r)), None);
                        }
                    }
                    Act::CopyId => self.docker_copy(im.id.clone(), "ID"),
                    Act::CopyName => self.docker_copy(im.name(), "name"),
                    _ => {}
                }
            }
            Row::Volume(i) => {
                let name = snap.volumes[i].name.clone();
                match act {
                    Act::Browse => self.docker_tab(
                        &format!("vol:{name}"),
                        &format!("volume: {}", fit(&name, 24)),
                        None,
                        format!("docker run --rm -it -v {}:/volume -w /volume alpine sh", q(&name)),
                    ),
                    Act::Remove | Act::ForceRemove => {
                        if !ask || self.confirm(&format!("Remove volume “{}”?", fit(&name, 40)), "Its data is deleted for good.", "Remove") {
                            self.docker_bg(key, "removing…", format!("removed volume {}", fit(&name, 24)), format!("docker volume rm {}", q(&name)), None);
                        }
                    }
                    Act::CopyName => self.docker_copy(name, "name"),
                    _ => {}
                }
            }
            Row::Network(i) => {
                let n = snap.networks[i].clone();
                match act {
                    Act::Remove | Act::ForceRemove => {
                        if !ask || self.confirm(&format!("Remove network “{}”?", n.name), "Containers still connected to it make docker refuse.", "Remove") {
                            self.docker_bg(key, "removing…", format!("removed network {}", n.name), format!("docker network rm {}", q(&n.id)), None);
                        }
                    }
                    Act::CopyId => self.docker_copy(n.id, "ID"),
                    Act::CopyName => self.docker_copy(n.name, "name"),
                    _ => {}
                }
            }
            Row::Standalone => {}
        }
        self.redraw();
    }

    /// Prune what the section lists (asks first).
    fn docker_prune(&mut self) {
        let (title, desc, line) = match self.dock.sec {
            Sec::Containers => ("Remove all stopped containers?", "Running containers are kept.", "docker container prune -f"),
            Sec::Images => ("Remove dangling images?", "Untagged images no container uses are removed.", "docker image prune -f"),
            Sec::Volumes => ("Remove unused anonymous volumes?", "Volumes no container uses (named ones are kept) are deleted with their data.", "docker volume prune -f"),
            Sec::Networks => ("Remove unused networks?", "Networks no container is connected to are removed.", "docker network prune -f"),
        };
        if self.confirm(title, desc, "Prune") {
            let what = format!("pruned {}", self.dock.sec.label().to_lowercase());
            self.docker_bg("prune", "", what, line.into(), None);
        }
    }

    /// The command bar's line: in a terminal tab when it needs one, else in the background.
    fn docker_run_cmd(&mut self) {
        let text = self.dock.cmd.text();
        let mut line = text.trim().to_string();
        if line.is_empty() {
            return;
        }
        if !line.starts_with("docker") {
            line = format!("docker {line}");
        }
        self.dock.cmd = TextField::default();
        self.dock.cmd_focus = false;
        if needs_terminal(&line) {
            self.docker_tab("cmd", "docker", None, line);
        } else {
            let what = fit(&line, 48);
            self.docker_bg("cmd", "", what, line, self.project.clone());
        }
    }

    pub(super) fn docker_click(&mut self, h: DockHit) {
        let double = matches!(&self.last_click, Some((t, Hit::Docker(x))) if *x == h && t.elapsed() < Duration::from_millis(400));
        if h != DockHit::Filter {
            self.dock.filter_focus = false;
        }
        if h != DockHit::Cmd {
            self.dock.cmd_focus = false;
        }
        match h {
            DockHit::Section(s) => {
                if self.dock.sec != s {
                    self.dock.sec = s;
                    self.dock.scroll = 0;
                    self.dock.select(None);
                    self.dock.unmark();
                }
            }
            DockHit::Filter => self.dock.filter_focus = true,
            DockHit::Cmd => self.dock.cmd_focus = true,
            DockHit::Running => {
                self.dock.running_only = !self.dock.running_only;
                self.dock.scroll = 0;
            }
            DockHit::Refresh => {
                self.docker_refresh();
                self.toast("refreshing");
            }
            DockHit::Prune => self.docker_prune(),
            DockHit::New => {
                let t = match self.dock.sec {
                    Sec::Containers => "docker run -d --name NAME -p 8080:80 IMAGE",
                    Sec::Images => "docker pull ",
                    Sec::Volumes => "docker volume create ",
                    Sec::Networks => "docker network create ",
                };
                self.docker_prefill(t);
                if self.dock.sec == Sec::Containers {
                    // Select "NAME" so typing replaces it.
                    let from = t.find("NAME").unwrap_or(0);
                    self.dock.cmd.select(from, from + 4);
                }
            }
            DockHit::Close => self.toggle_docker(),
            DockHit::Row(k) if self.mods.super_key() => self.dock.toggle_mark(&k),
            DockHit::Row(k) if self.mods.shift_key() => self.dock.mark_range(&k),
            DockHit::Row(k) => {
                self.dock.unmark();
                self.dock.anchor = Some(k.clone());
                if double {
                    match self.dock.row_of(&k) {
                        Some(Row::Stack(_)) => self.docker_fold(&k),
                        Some(Row::Container(i, _)) => {
                            let running = self.dock.snap.as_ref().is_some_and(|s| s.containers[i].state == "running");
                            self.docker_act(if running { Act::Logs } else { Act::Start }, &k);
                            return;
                        }
                        _ => {}
                    }
                } else if self.dock.sel.as_deref() == Some(k.as_str()) {
                    self.dock.select(None);
                } else {
                    self.dock.select(Some(k));
                    self.docker_detail();
                }
            }
            DockHit::Fold(k) => self.docker_fold(&k),
            DockHit::Act(a, k) => {
                self.docker_act(a, &k);
                return;
            }
            DockHit::Bulk(a) => {
                self.docker_act_many(a);
                return;
            }
            DockHit::Unmark => self.dock.unmark(),
            DockHit::DetailClose => self.dock.select(None),
            DockHit::CopyDetail => {
                if let Some((_, lines)) = &self.dock.detail {
                    let t = lines.join("\n");
                    self.docker_copy(t, "details");
                }
            }
        }
        self.redraw();
    }

    fn docker_fold(&mut self, key: &str) {
        if let Some(name) = key.strip_prefix("s:") {
            if !self.dock.folded.remove(name) {
                self.dock.folded.insert(name.to_string());
            }
        }
    }

    /// Right-click on a row: its actions.
    pub(super) fn docker_menu(&mut self, key: String, x: f32, y: f32) {
        let Some(row) = self.dock.row_of(&key) else { return };
        if self.dock.marked.len() > 1 && self.dock.marked.contains(&key) {
            let acts = self.dock.bulk_actions();
            if acts.is_empty() {
                return;
            }
            // An empty key: the marked rows.
            self.dock.menu = acts.iter().map(|a| (*a, String::new())).collect();
            let items = acts
                .iter()
                .enumerate()
                .map(|(i, a)| (format!("{} ({})", a.label(), self.dock.marked_for(*a).len()), MenuAction::Docker(i as u8)))
                .collect();
            self.menu = Some(ContextMenu::new(x, y, items));
            self.redraw();
            return;
        }
        self.dock.unmark();
        if self.dock.sel.as_deref() != Some(key.as_str()) {
            self.dock.select(Some(key.clone()));
            self.docker_detail();
        }
        let acts = self.dock.actions(row);
        if acts.is_empty() {
            return;
        }
        self.dock.menu = acts.iter().map(|a| (*a, key.clone())).collect();
        let items = acts.iter().enumerate().map(|(i, a)| (a.label().to_string(), MenuAction::Docker(i as u8))).collect();
        self.menu = Some(ContextMenu::new(x, y, items));
        self.redraw();
    }

    pub(super) fn docker_menu_pick(&mut self, i: u8) {
        match self.dock.menu.get(i as usize).cloned() {
            Some((a, k)) if k.is_empty() => self.docker_act_many(a),
            Some((a, k)) => self.docker_act(a, &k),
            None => {}
        }
    }

    /// The filter changed: back to the top.
    pub(super) fn docker_query_changed(&mut self) {
        if self.dock.filter_focus {
            self.dock.scroll = 0;
        }
    }

    /// Wheel over the view. Returns false outside it.
    pub(super) fn docker_scroll(&mut self, x: f32, y: f32, n: i32) -> bool {
        if !self.docker_area().is_some_and(|a| a.contains(x, y)) {
            return false;
        }
        let v = &mut self.dock;
        if v.sel.is_some() && v.detail_rect.contains(x, y) {
            v.detail_scroll = (v.detail_scroll as i64 - n as i64).max(0) as usize;
        } else {
            let total = v.visible().len();
            let max = total.saturating_sub(v.rows.max(1));
            v.scroll = ((v.scroll as i64 - n as i64).max(0) as usize).min(max);
        }
        self.redraw();
        true
    }

    /// Keys while the view shows. Returns true if it used the key.
    pub(super) fn docker_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        if !self.docker_visible() || self.editor_focused() {
            return false;
        }
        let cmd = self.mods.super_key();
        let shift = self.mods.shift_key();
        if cmd {
            match &ev.logical_key {
                Key::Character(c) if c.as_str() == "f" => {
                    self.dock.filter_focus = true;
                    self.dock.cmd_focus = false;
                }
                Key::Character(c) if c.as_str() == "c" && !self.dock.filter_focus && !self.dock.cmd_focus && self.dock.sel.is_some() => {
                    let k = self.dock.sel.clone().unwrap_or_default();
                    let act = if k.starts_with("c:") || k.starts_with("i:") || k.starts_with("n:") { Act::CopyId } else { Act::CopyName };
                    self.docker_act(act, &k);
                }
                Key::Character(c) if c.as_str() == "r" => self.docker_refresh(),
                Key::Character(c) if c.as_str() == "a" && !self.dock.filter_focus && !self.dock.cmd_focus => self.dock.mark_all(),
                Key::Named(NamedKey::Backspace) if !self.dock.filter_focus && !self.dock.cmd_focus => {
                    if !self.dock.marked.is_empty() {
                        self.docker_act_many(Act::Remove);
                    } else if let Some(k) = self.dock.sel.clone() {
                        self.docker_act(Act::Remove, &k);
                    }
                }
                _ => return false,
            }
            self.redraw();
            return true;
        }
        let v = &mut self.dock;
        if v.filter_focus || v.cmd_focus {
            match &ev.logical_key {
                Key::Named(NamedKey::Escape) => {
                    v.filter_focus = false;
                    v.cmd_focus = false;
                }
                Key::Named(NamedKey::Enter) if v.cmd_focus => self.docker_run_cmd(),
                Key::Named(NamedKey::Enter) => {
                    v.filter_focus = false;
                    if v.sel.is_none() {
                        v.move_sel(1);
                        self.docker_detail();
                    }
                }
                Key::Named(NamedKey::ArrowDown) if v.filter_focus => {
                    v.move_sel(1);
                    self.docker_detail();
                }
                Key::Named(NamedKey::ArrowUp) if v.filter_focus => {
                    v.move_sel(-1);
                    self.docker_detail();
                }
                _ => {}
            }
            self.redraw();
            return true;
        }
        let sel = v.sel.clone();
        let page = v.rows.saturating_sub(1).max(1) as i64;
        let act = |a: Act| sel.clone().map(|k| (a, k));
        let mut todo: Option<(Act, String)> = None;
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => {
                if !v.marked.is_empty() {
                    v.unmark();
                } else if v.sel.is_some() {
                    v.select(None);
                } else {
                    self.toggle_docker();
                    return true;
                }
            }
            Key::Named(NamedKey::ArrowDown) => v.move_sel(1),
            Key::Named(NamedKey::ArrowUp) => v.move_sel(-1),
            Key::Named(NamedKey::PageDown) => v.move_sel(page),
            Key::Named(NamedKey::PageUp) => v.move_sel(-page),
            Key::Named(NamedKey::Home) => v.move_sel(-1_000_000),
            Key::Named(NamedKey::End) => v.move_sel(1_000_000),
            Key::Named(NamedKey::Tab) => {
                let i = Sec::ALL.iter().position(|s| *s == v.sec).unwrap_or(0);
                let n = Sec::ALL.len();
                let to = if shift { (i + n - 1) % n } else { (i + 1) % n };
                self.docker_click(DockHit::Section(Sec::ALL[to]));
                return true;
            }
            Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space) => {
                if let Some(k) = sel.clone() {
                    if k.starts_with("s:") {
                        self.docker_fold(&k);
                    }
                }
            }
            Key::Named(NamedKey::Backspace | NamedKey::Delete) => todo = act(Act::Remove),
            Key::Character(c) => match c.as_str() {
                "/" => v.filter_focus = true,
                ":" => v.cmd_focus = true,
                "j" => v.move_sel(1),
                "k" => v.move_sel(-1),
                "1" | "2" | "3" | "4" => {
                    let i = c.parse::<usize>().unwrap_or(1) - 1;
                    self.docker_click(DockHit::Section(Sec::ALL[i]));
                    return true;
                }
                "r" => self.docker_refresh(),
                "a" => {
                    v.running_only = !v.running_only;
                    v.scroll = 0;
                }
                "n" => {
                    self.docker_click(DockHit::New);
                    return true;
                }
                "s" => {
                    // Start / stop, whichever fits.
                    if let Some(row) = sel.as_deref().and_then(|k| v.row_of(k)) {
                        let acts = v.actions(row);
                        let a = [Act::Stop, Act::Start, Act::Up, Act::Unpause].into_iter().find(|a| acts.contains(a));
                        todo = a.and_then(act);
                    }
                }
                "R" => todo = act(Act::Restart),
                "l" => todo = act(Act::Logs),
                "e" | "x" => todo = act(Act::Shell),
                "p" => {
                    if let Some(row) = sel.as_deref().and_then(|k| v.row_of(k)) {
                        let acts = v.actions(row);
                        todo = [Act::Pause, Act::Unpause].into_iter().find(|a| acts.contains(a)).and_then(act);
                    }
                }
                "u" => todo = act(Act::Up),
                "d" => todo = act(Act::Down),
                "o" => todo = act(Act::Browser),
                _ => {}
            },
            _ => {}
        }
        // Rows marked: the key acts on them all (start or stop, pause or resume:
        // whichever some of them take).
        if !self.dock.marked.is_empty() {
            if let Some((a, _)) = &todo {
                let a = *a;
                let bulk = self.dock.bulk_actions();
                let pick = match a {
                    Act::Stop | Act::Start | Act::Up => [Act::Stop, Act::Start].into_iter().find(|x| bulk.contains(x)),
                    Act::Pause | Act::Unpause => [Act::Pause, Act::Unpause].into_iter().find(|x| bulk.contains(x)),
                    a if bulk.contains(&a) => Some(a),
                    _ => None,
                };
                if let Some(a) = pick {
                    self.docker_act_many(a);
                    self.redraw();
                    return true;
                }
            }
        }
        if let Some((a, k)) = todo {
            let row = self.dock.row_of(&k);
            if row.is_some_and(|r| self.dock.actions(r).contains(&a)) {
                self.docker_act(a, &k);
            }
        } else if self.dock.sel != sel {
            self.docker_detail();
        }
        self.redraw();
        true
    }

    // ------------------------------------------------------------ drawing

    pub(super) fn draw_docker(&mut self, r: &mut Renderer, l: &Layout) {
        let mut v = std::mem::take(&mut self.dock);
        self.draw_docker_view(r, l, &mut v);
        self.dock = v;
    }

    fn draw_docker_view(&mut self, r: &mut Renderer, l: &Layout, v: &mut DockerView) {
        let th = self.theme.clone();
        let area = Self::docker_rect(l);
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let pad = cw.round();
        let x0 = area.x + pad;
        let w = area.w - 2.0 * pad;
        let line = l.scale.round().max(1.0);
        let (mx, my) = self.mouse;
        let muted = th.sb_muted;
        let border = mix(th.bg, th.fg, 0.12);
        let panel_bg = mix(th.bg, th.fg, 0.04);
        let green = th.ansi[2];
        let red = th.ansi[1];
        let yellow = th.ansi[3];
        let mut hits: Vec<(Rect, Hit)> = Vec::new();
        let mut y = area.y + (ch * 0.5).round();
        let bh = (ch * 1.5).round();
        let ty = |y: f32| y + ((bh - ch) / 2.0).round();

        // A button with a label; returns its rect.
        let st = self.style;
        let bpad = if st.proportional { (cw * 0.9).round() } else { cw };
        let ic = self.icons(r);
        let iw = (cw * 1.5).round();
        let width = |r: &mut Renderer, label: &str| match ic.for_label(label) {
            Some((_, "")) => iw + 1.2 * bpad,
            Some((_, rest)) => iw + cw * 0.3 + r.ui_width(rest, false) + 2.0 * bpad,
            None => r.ui_width(label, false) + 2.0 * bpad,
        };
        let button = |r: &mut Renderer, hits: &mut Vec<(Rect, Hit)>, x: f32, y: f32, label: &str, on: bool, hit: DockHit, color: Rgba| -> Rect {
            let rect = Rect { x, y, w: width(r, label), h: bh };
            let hover = rect.contains(mx, my);
            let bg = if on { mix(th.bg, color, 0.22) } else if hover { mix(th.bg, th.fg, 0.10) } else { mix(th.bg, th.fg, 0.05) };
            let rad = bh * st.radius;
            if st.bordered {
                r.rrect(rect.x, rect.y, rect.w, rect.h, rad, if on { mix(th.bg, color, 0.45) } else { mix(th.bg, th.fg, 0.14) });
                r.rrect(rect.x + line, rect.y + line, rect.w - 2.0 * line, rect.h - 2.0 * line, (rad - line).max(0.0), bg);
            } else {
                r.rrect(rect.x, rect.y, rect.w, rect.h, rad, bg);
            }
            let fg = if on { color } else { th.fg };
            match ic.for_label(label) {
                Some((g, rest)) => {
                    let ix = if rest.is_empty() { rect.x + (rect.w - iw) / 2.0 } else { rect.x + bpad };
                    r.icon(ix, ty(y), iw, g, fg, 1.0);
                    if !rest.is_empty() {
                        r.ui_text(ix + iw + cw * 0.3, ty(y), rest, fg, false, rect.w);
                    }
                }
                None => {
                    r.ui_text(rect.x + bpad, ty(y), label, fg, on && !st.proportional, rect.w);
                }
            }
            hits.push((rect, Hit::Docker(hit)));
            rect
        };

        // ---- toolbar: sections on the left, buttons on the right
        let mut bx = x0;
        for sec in Sec::ALL {
            let label = format!("{} {}", sec.label(), v.count(sec));
            let rect = button(r, &mut hits, bx, y, &label, v.sec == sec, DockHit::Section(sec), th.accent);
            bx = rect.x + rect.w + cw * 0.4;
        }
        let mut rx = x0 + w;
        let key = self.shortcut_for("toggle_docker");
        let right: Vec<(String, bool, DockHit, Rgba)> = {
            let mut b = vec![(format!("Terminal {key}").trim().to_string(), false, DockHit::Close, th.accent)];
            b.push(("Prune…".into(), false, DockHit::Prune, th.accent));
            b.push(("↻".into(), false, DockHit::Refresh, th.accent));
            b.push(("+ New…".into(), false, DockHit::New, th.accent));
            if v.sec == Sec::Containers {
                b.push(("● Running only".into(), v.running_only, DockHit::Running, green));
            }
            b
        };
        let need: f32 = right.iter().map(|(t, ..)| width(r, t) + cw * 0.4).sum();
        let two_rows = rx - need - cw * 20.0 < bx;
        let mut fy = y;
        if two_rows {
            y += bh + (ch * 0.4).round();
            fy = y;
        }
        for (t, on, hit, col) in right {
            rx -= width(r, &t);
            button(r, &mut hits, rx, y, &t, on, hit, col);
            rx -= cw * 0.4;
        }
        // Filter field, between the sections and the buttons.
        let fx0 = if two_rows { x0 } else { bx + cw * 0.6 };
        let srect = Rect { x: fx0, y: fy, w: (rx - fx0 - cw * 0.4).max(cw * 10.0), h: bh };
        self.draw_docker_field(r, srect, "⌕", &v.filter, v.filter_focus, "Filter  (/)   name, image, port, stack…", line);
        hits.push((srect, Hit::Docker(DockHit::Filter)));
        y += bh + (ch * 0.5).round();
        r.rect(area.x, y, area.w, line, border);
        y += line;

        // ---- command bar at the bottom; with rows marked, what to do to them
        let cy = area.y + area.h - bh - (ch * 0.5).round();
        if v.marked.is_empty() {
            let crect = Rect { x: x0, y: cy, w, h: bh };
            self.draw_docker_field(r, crect, "$", &v.cmd, v.cmd_focus, "Run a docker command  (:)   docker run -d -p 8080:80 nginx · network create dev · system df", line);
            hits.push((crect, Hit::Docker(DockHit::Cmd)));
        } else {
            let n = v.marked.len();
            let text = format!("{n} selected");
            let tw = r.label(x0, ty(cy), &text, th.fg, true, 20);
            let mut bx = x0 + tw + cw * 1.5;
            for a in v.bulk_actions() {
                let k = v.marked_for(a).len();
                let label = if k == n { a.label().to_string() } else { format!("{} ({k})", a.label()) };
                let color = if matches!(a, Act::Remove | Act::Kill | Act::Down) { red } else { th.accent };
                if bx + width(r, &label) > x0 + w - cw * 16.0 {
                    break;
                }
                let rect = button(r, &mut hits, bx, cy, &label, false, DockHit::Bulk(a), color);
                bx = rect.x + rect.w + cw * 0.4;
            }
            let un = "Unmark  esc";
            let ux = x0 + w - width(r, un);
            button(r, &mut hits, ux, cy, un, false, DockHit::Unmark, th.accent);
        }
        let body_bottom = cy - (ch * 0.5).round();
        r.rect(area.x, body_bottom, area.w, line, border);

        // ---- error / loading
        let cols = (w / cw).max(10.0) as usize;
        let message = match &v.snap {
            None => Some(vec![("Reading docker…".to_string(), muted)]),
            Some(s) => s.error.as_ref().map(|e| {
                let mut m = vec![("Docker is not available".to_string(), red)];
                for l in e.lines().take(6) {
                    m.push((l.to_string(), th.fg));
                }
                m.push((String::new(), muted));
                m.push(("Start Docker Desktop, OrbStack or colima (or set DOCKER_HOST); the view keeps trying.".into(), muted));
                m
            }),
        };
        if let Some(m) = message {
            let mut yy = y + ch;
            for (t, c) in m {
                r.label(x0, yy, &t, c, false, cols);
                yy += ch * 1.2;
            }
            self.hits.extend(hits);
            return;
        }

        // ---- table and detail panel
        let body_h = body_bottom - y;
        let detail_w = if v.sel.is_some() {
            if cols >= 110 { (area.w * 0.42).max(cw * 46.0).round() } else { area.w }
        } else {
            0.0
        };
        let table = Rect { x: area.x, y, w: area.w - detail_w, h: body_h };
        if table.w > cw * 30.0 {
            self.draw_docker_table(r, v, table, &mut hits);
        }
        if detail_w > 0.0 {
            let d = Rect { x: area.x + area.w - detail_w, y, w: detail_w, h: body_h };
            v.detail_rect = d;
            r.rect(d.x, d.y, d.w, d.h, panel_bg);
            r.rect(d.x, d.y, line, d.h, border);
            self.draw_docker_detail(r, v, d, &mut hits);
        } else {
            v.detail_rect = Rect::default();
        }
        let _ = (yellow, button);
        self.hits.extend(hits);
    }

    /// A text field with an icon and a placeholder.
    fn draw_docker_field(&self, r: &mut Renderer, rect: Rect, icon: &str, f: &TextField, focus: bool, placeholder: &str, line: f32) {
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let rad = rect.h * 0.25;
        if focus {
            r.rrect(rect.x - line, rect.y - line, rect.w + 2.0 * line, rect.h + 2.0 * line, rad + line, with_alpha(th.accent, 0.5));
        }
        r.rrect(rect.x, rect.y, rect.w, rect.h, rad, if focus { mix(th.bg, th.fg, 0.08) } else { mix(th.bg, th.fg, 0.05) });
        let ty = rect.y + ((rect.h - ch) / 2.0).round();
        r.text(rect.x + cw * 0.7, ty, icon, th.sb_muted, false, 1);
        let fx = rect.x + cw * 2.2;
        let cells = ((rect.w - cw * 3.0) / cw).max(2.0) as usize;
        if focus {
            f.draw(r, fx, ty, cells, th.fg, th.accent, false);
        } else if f.text().is_empty() {
            // Without room for the examples, only the part before them.
            let p = if placeholder.chars().count() > cells { placeholder.split("   ").next().unwrap_or(placeholder) } else { placeholder };
            r.text(fx, ty, p, th.sb_muted, false, cells);
        } else {
            r.text(fx, ty, &f.text(), th.fg, false, cells);
        }
    }

    fn draw_docker_table(&self, r: &mut Renderer, v: &mut DockerView, t: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let ic = self.icons(r);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (mx, my) = self.mouse;
        let muted = th.sb_muted;
        let pad = cw;
        let x0 = t.x + pad;
        let cols = ((t.w - 2.0 * pad) / cw).max(10.0) as usize;
        let rh = (ch * 1.55).round();
        let off = ((rh - ch) / 2.0).round();
        let snap = v.snap.clone().unwrap_or_default();

        // Columns: (title, width); the first one takes what is left.
        let mut spec: Vec<(&str, usize)> = match v.sec {
            Sec::Containers => vec![("Name", 0), ("Image", 26), ("Status", 22), ("Ports", 24), ("CPU", 7), ("Memory", 10)],
            Sec::Images => vec![("Image", 0), ("ID", 14), ("Size", 10), ("Created", 16), ("Used", 6)],
            Sec::Volumes => vec![("Name", 0), ("Stack", 20), ("Driver", 8)],
            Sec::Networks => vec![("Name", 0), ("Driver", 9), ("Scope", 7), ("Stack", 20), ("ID", 14)],
        };
        // Narrow: drop columns from the right while the name gets under 24 cells.
        while spec.len() > 2 && cols.saturating_sub(spec.iter().skip(1).map(|c| c.1 + 1).sum::<usize>()) < 24 {
            spec.remove(if v.sec == Sec::Containers && spec.len() > 4 { 3 } else { spec.len() - 1 });
        }
        let fixed: usize = spec.iter().skip(1).map(|c| c.1 + 1).sum();
        spec[0].1 = cols.saturating_sub(fixed).max(10);
        let col_x: Vec<f32> = spec
            .iter()
            .scan(x0, |x, (_, wd)| {
                let here = *x;
                *x += (*wd as f32 + 1.0) * cw;
                Some(here)
            })
            .collect();

        // Header.
        let mut y = t.y;
        r.rect(t.x, y, t.w, rh, mix(th.bg, th.fg, 0.03));
        for (i, (title, wd)) in spec.iter().enumerate() {
            r.label(col_x[i], y + off, title, muted, true, *wd);
        }
        y += rh;

        let rows = v.visible();
        let fit_rows = ((t.y + t.h - y) / rh).floor().max(1.0) as usize;
        v.rows = fit_rows;
        v.scroll = v.scroll.min(rows.len().saturating_sub(fit_rows));
        if rows.is_empty() {
            let msg = if v.filter.text().trim().is_empty() {
                match v.sec {
                    Sec::Containers if v.running_only => "No running containers.",
                    Sec::Containers => "No containers. Run one from the command bar below, or ▲ Up a compose stack.",
                    Sec::Images => "No images.",
                    Sec::Volumes => "No volumes.",
                    Sec::Networks => "No networks.",
                }
            } else {
                "Nothing matches the filter."
            };
            r.label(x0, y + ch, msg, muted, false, cols);
            return;
        }
        let mut row_hits: Vec<(Rect, Hit)> = Vec::new();
        let mut btn_hits: Vec<(Rect, Hit)> = Vec::new();
        for row in rows.iter().skip(v.scroll).take(fit_rows) {
            let key = v.key(*row);
            let rect = Rect { x: t.x, y, w: t.w, h: rh };
            let selected = v.sel.as_deref() == Some(key.as_str());
            let marked = v.marked.contains(&key);
            let hover = rect.contains(mx, my);
            if marked {
                r.rect(rect.x, rect.y, rect.w, rect.h, with_alpha(th.accent, if selected { 0.28 } else { 0.2 }));
                r.rect(rect.x, rect.y, (3.0 * (ch / 16.0)).round().max(2.0), rect.h, th.accent);
            } else if selected {
                r.rect(rect.x, rect.y, rect.w, rect.h, with_alpha(th.accent, 0.18));
            } else if hover && *row != Row::Standalone {
                r.rect(rect.x, rect.y, rect.w, rect.h, mix(th.bg, th.fg, 0.05));
            }
            let ty = y + off;
            let busy = v.busy.get(&key).cloned();
            let mut cells: Vec<(String, Rgba)> = Vec::new();
            let dot = |state: &str, status: &str| -> Rgba {
                match state {
                    "running" if status.contains("unhealthy") => th.ansi[1],
                    "running" if status.contains("starting") => th.ansi[3],
                    "running" => th.ansi[2],
                    "paused" | "restarting" => th.ansi[3],
                    "dead" => th.ansi[1],
                    _ => muted,
                }
            };
            match *row {
                Row::Standalone => {
                    r.label(x0, ty, "Standalone containers", muted, true, cols);
                    y += rh;
                    continue;
                }
                Row::Stack(i) => {
                    let st = &snap.stacks[i];
                    let folded = v.folded.contains(&st.name);
                    let arrow = if folded { "▸" } else { "▾" };
                    let arect = Rect { x: x0 - cw * 0.3, y, w: cw * 2.0, h: rh };
                    row_hits.push((arect, Hit::Docker(DockHit::Fold(key.clone()))));
                    let kids: Vec<&Container> = snap.containers.iter().filter(|c| c.project == st.name).collect();
                    let running = kids.iter().filter(|c| c.state == "running").count();
                    let col = if kids.is_empty() {
                        muted
                    } else if running == kids.len() {
                        th.ansi[2]
                    } else if running > 0 {
                        th.ansi[3]
                    } else {
                        muted
                    };
                    let place = st
                        .files
                        .first()
                        .map(|f| match &self.project {
                            Some(p) if f.starts_with(p) => f.strip_prefix(p).map(|x| x.display().to_string()).unwrap_or_default(),
                            _ => f.display().to_string().replace(&dirs::home_dir().unwrap_or_default().display().to_string(), "~"),
                        })
                        .unwrap_or_default();
                    let name = format!("{arrow} ● {}", st.name);
                    let nw = spec[0].1;
                    r.text(x0, ty, arrow, muted, false, 1);
                    r.text(x0 + cw * 2.0, ty, "●", col, false, 1);
                    r.label(x0 + cw * 4.0, ty, &fit(&st.name, nw.saturating_sub(4)), th.fg, true, nw.saturating_sub(4));
                    let _ = name;
                    let n = kids.len();
                    cells.push((String::new(), th.fg));
                    for (title, _) in spec.iter().skip(1) {
                        cells.push(match *title {
                            "Image" => (if n == 0 { "compose stack".into() } else { format!("{n} container{}", if n == 1 { "" } else { "s" }) }, muted),
                            "Status" => (busy.clone().unwrap_or_else(|| stack_status(&st.status)), if busy.is_some() { th.ansi[3] } else { col }),
                            "Ports" => (place.clone(), muted),
                            _ => (String::new(), muted),
                        });
                    }
                }
                Row::Container(i, nested) => {
                    let c = &snap.containers[i];
                    let indent = if nested { 4.0 } else { 0.0 };
                    let nw = spec[0].1.saturating_sub(indent as usize + 2);
                    r.text(x0 + cw * indent, ty, "●", dot(&c.state, &c.status), false, 1);
                    let label = if nested && !c.service.is_empty() { c.service.clone() } else { c.name.clone() };
                    let used_px = r.label(x0 + cw * (indent + 2.0), ty, &fit(&label, nw), th.fg, false, nw);
                    let used = (used_px / cw).ceil() as usize;
                    if nested && c.service != c.name && used + 2 < nw {
                        let rest = nw - used - 1;
                        r.label(x0 + cw * (indent + 2.0) + used_px + cw, ty, &fit(&c.name, rest), muted, false, rest);
                    }
                    let st = v.stats.get(&c.id).cloned().unwrap_or_default();
                    let running = c.state == "running";
                    cells.push((String::new(), th.fg));
                    let status = busy.clone().unwrap_or_else(|| c.status.clone());
                    for (title, _) in spec.iter().skip(1) {
                        cells.push(match *title {
                            "Image" => (c.image.clone(), muted),
                            "Status" => (status.clone(), if busy.is_some() { th.ansi[3] } else if running { th.fg } else { muted }),
                            "Ports" => (short_ports(&c.ports), th.fg),
                            "CPU" => (if running { st.cpu.clone() } else { String::new() }, muted),
                            "Memory" => (if running { st.mem.clone() } else { String::new() }, muted),
                            _ => (String::new(), muted),
                        });
                    }
                }
                Row::Image(i) => {
                    let im = &snap.images[i];
                    let users = v.image_users(im);
                    let nw = spec[0].1;
                    let dangling = im.repo == "<none>";
                    r.label(x0, ty, &fit(&im.name(), nw), if dangling { muted } else { th.fg }, false, nw);
                    cells.push((String::new(), th.fg));
                    for (title, _) in spec.iter().skip(1) {
                        cells.push(match *title {
                            "ID" => (im.id.clone(), muted),
                            "Size" => (im.size.clone(), th.fg),
                            "Created" => (im.created.clone(), muted),
                            "Used" => (if users > 0 { format!("● {users}") } else { String::new() }, th.ansi[2]),
                            _ => (String::new(), muted),
                        });
                    }
                    if let Some(b) = &busy {
                        cells[1] = (b.clone(), th.ansi[3]);
                    }
                }
                Row::Volume(i) => {
                    let vol = &snap.volumes[i];
                    let nw = spec[0].1;
                    r.label(x0, ty, &fit(&vol.name, nw), th.fg, false, nw);
                    cells.push((String::new(), th.fg));
                    for (title, _) in spec.iter().skip(1) {
                        cells.push(match *title {
                            "Stack" => (busy.clone().unwrap_or_else(|| vol.project.clone()), if busy.is_some() { th.ansi[3] } else { muted }),
                            "Driver" => (vol.driver.clone(), muted),
                            _ => (String::new(), muted),
                        });
                    }
                }
                Row::Network(i) => {
                    let n = &snap.networks[i];
                    let nw = spec[0].1;
                    let label = if n.internal { format!("{} (internal)", n.name) } else { n.name.clone() };
                    r.label(x0, ty, &fit(&label, nw), if n.builtin() { muted } else { th.fg }, false, nw);
                    cells.push((String::new(), th.fg));
                    for (title, _) in spec.iter().skip(1) {
                        cells.push(match *title {
                            "Driver" => (n.driver.clone(), muted),
                            "Scope" => (n.scope.clone(), muted),
                            "Stack" => (busy.clone().unwrap_or_else(|| n.project.clone()), if busy.is_some() { th.ansi[3] } else { muted }),
                            "ID" => (n.id.clone(), muted),
                            _ => (String::new(), muted),
                        });
                    }
                }
            }
            for (ci, (text, color)) in cells.iter().enumerate().skip(1) {
                if ci < spec.len() {
                    r.label(col_x[ci], ty, &fit(text, spec[ci].1), *color, false, spec[ci].1);
                }
            }
            row_hits.push((rect, Hit::Docker(DockHit::Row(key.clone()))));

            // Buttons on the hovered / selected row, over its right end.
            if hover || selected {
                let acts = v.row_buttons(*row);
                let bw = cw * 3.2;
                let gap = cw * 0.3;
                let total = acts.len() as f32 * (bw + gap);
                let mut bx = t.x + t.w - pad - total;
                if !acts.is_empty() {
                    let base = if selected { mix(th.bg, th.accent, 0.18) } else { mix(th.bg, th.fg, 0.05) };
                    r.rect(bx - cw, y, total + cw + pad, rh, base);
                }
                for a in acts {
                    let b = Rect { x: bx, y: y + rh * 0.12, w: bw, h: rh * 0.76 };
                    let over = b.contains(mx, my);
                    let col = match a {
                        Act::Remove | Act::Down | Act::ForceRemove => th.ansi[1],
                        Act::Start | Act::Up | Act::Unpause | Act::RunImage => th.ansi[2],
                        _ => th.fg,
                    };
                    r.rrect(b.x, b.y, b.w, b.h, b.h * 0.25, if over { mix(th.bg, col, 0.25) } else { mix(th.bg, th.fg, 0.08) });
                    let g = a.glyph();
                    match ic.for_label(a.label()) {
                        Some((icon, _)) => r.icon(b.x, ty, b.w, icon, col, 1.0),
                        None => {
                            let gw = g.chars().count() as f32 * cw;
                            r.text(b.x + (b.w - gw) / 2.0, ty, g, col, false, 2);
                        }
                    }
                    btn_hits.push((b, Hit::Docker(DockHit::Act(a, key.clone()))));
                    bx += bw + gap;
                }
            }
            y += rh;
        }
        // Scroll position.
        if rows.len() > fit_rows {
            let track = t.h - rh;
            let th_h = (track * fit_rows as f32 / rows.len() as f32).max(ch);
            let ty = t.y + rh + (track - th_h) * v.scroll as f32 / (rows.len() - fit_rows) as f32;
            r.rrect(t.x + t.w - cw * 0.45, ty, cw * 0.3, th_h, cw * 0.15, with_alpha(th.fg, 0.2));
        }
        hits.extend(row_hits);
        hits.extend(btn_hits);
    }

    fn draw_docker_detail(&self, r: &mut Renderer, v: &mut DockerView, d: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let ic = self.icons(r);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (mx, my) = self.mouse;
        let muted = th.sb_muted;
        let pad = cw * 1.5;
        let x0 = d.x + pad;
        let cols = ((d.w - 2.0 * pad) / cw).max(10.0) as usize;
        let Some(key) = v.sel.clone() else { return };
        let Some(row) = v.row_of(&key) else { return };
        let Some(snap) = v.snap.clone() else { return };
        let mut y = d.y + ch * 0.6;

        // Title and ✕.
        let (title, kind) = match row {
            Row::Stack(i) => (snap.stacks[i].name.clone(), "Stack"),
            Row::Container(i, _) => (snap.containers[i].name.clone(), "Container"),
            Row::Image(i) => (snap.images[i].name(), "Image"),
            Row::Volume(i) => (snap.volumes[i].name.clone(), "Volume"),
            Row::Network(i) => (snap.networks[i].name.clone(), "Network"),
            Row::Standalone => return,
        };
        r.label(x0, y, kind, muted, false, cols);
        let close = Rect { x: d.x + d.w - pad - cw * 2.0, y: y - ch * 0.2, w: cw * 2.4, h: ch * 1.4 };
        if close.contains(mx, my) {
            r.rrect(close.x, close.y, close.w, close.h, ch * 0.3, mix(th.bg, th.fg, 0.1));
        }
        r.text(close.x + cw * 0.7, y, "✕", muted, false, 1);
        hits.push((close, Hit::Docker(DockHit::DetailClose)));
        y += ch * 1.3;
        r.label(x0, y, &fit(&title, cols), th.fg, true, cols);
        y += ch * 1.6;

        // Actions, wrapped.
        let bh = (ch * 1.4).round();
        let mut bx = x0;
        for a in v.actions(row) {
            let label = a.label();
            let icon = ic.for_label(label);
            let text = icon.map(|(_, rest)| rest).unwrap_or(label);
            let lead = if icon.is_some() { (cw * 1.8).round() } else { 0.0 };
            let bw = (r.ui_width(text, false) + 2.0 * cw + lead).round();
            if bx > x0 && bx + bw > d.x + d.w - pad {
                bx = x0;
                y += bh + ch * 0.35;
            }
            let b = Rect { x: bx, y, w: bw, h: bh };
            let over = b.contains(mx, my);
            let col = match a {
                Act::Remove | Act::Down | Act::ForceRemove | Act::Kill => th.ansi[1],
                Act::Start | Act::Up | Act::Unpause | Act::RunImage => th.ansi[2],
                _ => th.fg,
            };
            r.rrect(b.x, b.y, b.w, b.h, bh * 0.25, if over { mix(th.bg, col, 0.22) } else { mix(th.bg, th.fg, 0.07) });
            if let Some((g, _)) = icon {
                r.icon(b.x + cw * 0.6, y + ((bh - ch) / 2.0).round(), cw * 1.5, g, col, 1.0);
            }
            r.ui_text(b.x + cw + lead, y + ((bh - ch) / 2.0).round(), text, col, false, bw);
            hits.push((b, Hit::Docker(DockHit::Act(a, key.clone()))));
            bx += bw + cw * 0.5;
        }
        y += bh + ch * 0.8;

        // Summary.
        let mut kv: Vec<(&str, String)> = Vec::new();
        match row {
            Row::Container(i, _) => {
                let c = &snap.containers[i];
                kv.push(("Status", c.status.clone()));
                kv.push(("Image", c.image.clone()));
                if !c.ports.is_empty() {
                    kv.push(("Ports", c.ports.clone()));
                }
                if !c.project.is_empty() {
                    kv.push(("Stack", format!("{} · {}", c.project, c.service)));
                }
                if let Some(s) = v.stats.get(&c.id).filter(|_| c.state == "running") {
                    kv.push(("CPU / Mem", format!("{} · {}", s.cpu, s.mem)));
                }
                kv.push(("Command", c.command.clone()));
                kv.push(("Networks", c.networks.clone()));
                kv.push(("Created", c.created.clone()));
                kv.push(("ID", c.id.clone()));
            }
            Row::Stack(i) => {
                let st = &snap.stacks[i];
                kv.push(("Status", stack_status(&st.status)));
                for f in &st.files {
                    kv.push(("File", f.display().to_string()));
                }
            }
            Row::Image(i) => {
                let im = &snap.images[i];
                kv.push(("Size", im.size.clone()));
                kv.push(("Created", im.created.clone()));
                kv.push(("Used by", format!("{} container(s)", v.image_users(im))));
                kv.push(("ID", im.id.clone()));
            }
            Row::Volume(i) => {
                let vol = &snap.volumes[i];
                kv.push(("Driver", vol.driver.clone()));
                if !vol.project.is_empty() {
                    kv.push(("Stack", vol.project.clone()));
                }
                kv.push(("Mountpoint", vol.mountpoint.clone()));
            }
            Row::Network(i) => {
                let n = &snap.networks[i];
                kv.push(("Driver", n.driver.clone()));
                kv.push(("Scope", n.scope.clone()));
                if !n.project.is_empty() {
                    kv.push(("Stack", n.project.clone()));
                }
                kv.push(("ID", n.id.clone()));
            }
            Row::Standalone => {}
        }
        // Below the buttons, one scrolling list: the summary, then the
        // inspect output (the compose file for a stack).
        enum L<'a> {
            Kv(&'a str, &'a str),
            Gap,
            Head(&'a str),
            Code(&'a str),
        }
        let mut list: Vec<L> = kv.iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| L::Kv(k, v.as_str())).collect();
        list.push(L::Gap);
        let yaml = matches!(row, Row::Stack(_));
        list.push(L::Head(if yaml { "Compose file" } else { "Inspect" }));
        if let Some((_, lines)) = &v.detail {
            list.extend(lines.iter().map(|l| L::Code(l.as_str())));
        }
        let lh = ch * 1.15;
        let fit_lines = ((d.y + d.h - y) / lh).floor().max(1.0) as usize;
        v.detail_scroll = v.detail_scroll.min(list.len().saturating_sub(fit_lines));
        let kw = 11usize;
        for item in list.iter().skip(v.detail_scroll).take(fit_lines) {
            match item {
                L::Kv(k, val) => {
                    r.label(x0, y, k, muted, false, kw);
                    let n = cols.saturating_sub(kw + 1);
                    r.text(x0 + (kw as f32 + 1.0) * cw, y, &fit(val, n), th.fg, false, n);
                }
                L::Gap => {}
                L::Head(h) => {
                    r.label(x0, y, h, muted, true, cols);
                    let crect = Rect { x: d.x + d.w - pad - cw * 6.0, y: y - ch * 0.15, w: cw * 6.0, h: ch * 1.3 };
                    let over = crect.contains(mx, my);
                    if over {
                        r.rrect(crect.x, crect.y, crect.w, crect.h, ch * 0.3, mix(th.bg, th.fg, 0.1));
                    }
                    r.label(crect.x + cw, y, "Copy", if over { th.fg } else { muted }, false, 6);
                    hits.push((crect, Hit::Docker(DockHit::CopyDetail)));
                }
                L::Code(l) => {
                    // Keys in the accent colour, comments dimmed.
                    let t = l.trim_start();
                    let split = if yaml { l.find(": ").or_else(|| l.strip_suffix(':').map(|s| s.len())) } else { l.find("\": ").map(|i| i + 1) };
                    match split {
                        _ if t.starts_with('#') => {
                            r.text(x0, y, l, muted, false, cols);
                        }
                        Some(i) => {
                            let (k, rest) = l.split_at(i);
                            let n = r.text(x0, y, k, th.accent, false, cols);
                            r.text(x0 + n as f32 * cw, y, rest, th.fg, false, cols.saturating_sub(n));
                        }
                        None => {
                            r.text(x0, y, l, th.fg, false, cols);
                        }
                    }
                }
            }
            y += lh;
        }
    }
}

/// "0.0.0.0:8080->80/tcp, [::]:8080->80/tcp, 5432/tcp" → "8080→80, 5432".
fn short_ports(p: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for part in p.split(", ") {
        let part = part.trim();
        let s = match part.split_once("->") {
            Some((host, cont)) => format!("{}→{}", host.rsplit(':').next().unwrap_or(host), cont.trim_end_matches("/tcp")),
            None => part.trim_end_matches("/tcp").to_string(),
        };
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    }
    out.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_with_commas() {
        let l = "com.docker.compose.project.config_files=/a/compose.yaml,/a/override.yaml,com.docker.compose.project=app,x=1";
        assert_eq!(label(l, "com.docker.compose.project.config_files"), "/a/compose.yaml,/a/override.yaml");
        assert_eq!(label(l, "com.docker.compose.project"), "app");
        assert_eq!(label(l, "missing"), "");
    }

    #[test]
    fn containers_parse() {
        let out = r#"{"Command":"\"docker-entrypoint.s…\"","CreatedAt":"2026-12-07","ID":"1ce0391e72eb","Image":"redis:8","Labels":"com.docker.compose.project=edu,com.docker.compose.service=redis","Names":"edu-redis-1","Networks":"edu_default","Ports":"0.0.0.0:6379->6379/tcp, [::]:6379->6379/tcp","State":"running","Status":"Up 3 days (healthy)"}"#;
        let c = &parse_containers(out)[0];
        assert_eq!(c.project, "edu");
        assert_eq!(c.service, "redis");
        assert_eq!(c.command, "docker-entrypoint.s…");
        assert_eq!(first_port(&c.ports), Some(6379));
        assert_eq!(short_ports(&c.ports), "6379→6379");
    }

    #[test]
    fn stacks_parse() {
        let s = parse_stacks(r#"[{"Name":"a","Status":"running(1)","ConfigFiles":"/x/compose.yaml,/x/dev.yaml"}]"#);
        assert_eq!(s[0].files, [PathBuf::from("/x/compose.yaml"), PathBuf::from("/x/dev.yaml")]);
        assert_eq!(stack_status("running(2), exited(1)"), "2 running · 1 exited");
        assert_eq!(stack_status(""), "not created");
        let st = Stack { name: "my app".into(), files: vec![], ..Default::default() };
        assert_eq!(compose_prefix(&st), "docker compose -p 'my app'");
    }

    #[test]
    fn terminal_or_background() {
        assert!(needs_terminal("docker run -it --rm alpine sh"));
        assert!(needs_terminal("docker run nginx"));
        assert!(!needs_terminal("docker run -d -p 8080:80 nginx"));
        assert!(needs_terminal("docker logs -f api"));
        assert!(needs_terminal("docker pull nginx"));
        assert!(needs_terminal("docker compose up"));
        assert!(!needs_terminal("docker compose up -d"));
        assert!(!needs_terminal("docker network create dev"));
        assert!(!needs_terminal("docker volume rm x"));
        assert!(needs_terminal("docker exec -it api bash"));
        assert!(!needs_terminal("docker compose -f dev.yaml up -d"));
        assert!(!needs_terminal("docker rm -f api"));
        assert!(needs_terminal("docker stats"));
        assert!(!needs_terminal("docker stats --no-stream"));
    }

    #[test]
    fn project_names() {
        let dir = std::env::temp_dir().join(format!("wicterm-dv-{}", std::process::id())).join("My.App");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("compose.yaml");
        std::fs::write(&f, "services:\n  a:\n    image: x\n").unwrap();
        assert_eq!(project_name(&f), "myapp");
        std::fs::write(&f, "name: shop\nservices: {}\n").unwrap();
        assert_eq!(project_name(&f), "shop");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn marking_rows_and_what_they_take() {
        let c = |id: &str, state: &str| Container { id: id.into(), name: format!("n{id}"), state: state.into(), ..Default::default() };
        let mut v = DockerView {
            snap: Some(Snapshot { containers: vec![c("a", "running"), c("b", "exited"), c("c", "running"), c("d", "paused")], ..Default::default() }),
            ..Default::default()
        };
        // ⌘-click with a row selected: both are marked; again: unmarked.
        v.sel = Some("c:a".into());
        v.toggle_mark("c:c");
        assert_eq!(v.marked, ["c:a", "c:c"]);
        v.toggle_mark("c:c");
        assert_eq!(v.marked, ["c:a"]);
        // ⇧-click: the range from the last ⌘-clicked row, either way.
        v.unmark();
        v.toggle_mark("c:b");
        v.mark_range("c:d");
        assert_eq!(v.marked, ["c:b", "c:c", "c:d"]);
        v.mark_range("c:a");
        assert_eq!(v.marked, ["c:a", "c:b"]);
        v.mark_all();
        assert_eq!(v.marked.len(), 4);
        // Each action, on the rows that take it.
        assert_eq!(v.marked_for(Act::Stop), ["c:a", "c:c", "c:d"]);
        assert_eq!(v.marked_for(Act::Start), ["c:b"]);
        assert_eq!(v.marked_for(Act::Remove).len(), 4);
        assert_eq!(v.bulk_actions(), [Act::Start, Act::Stop, Act::Restart, Act::Pause, Act::Unpause, Act::Kill, Act::Remove]);
    }

    #[test]
    fn fitting() {
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(fit("abc", 4), "abc");
    }
}
