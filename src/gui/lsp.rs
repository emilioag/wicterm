//! Minimal Language Server Protocol client: one server process per
//! (language, project root), full-text sync, completion and diagnostics.
//! Server I/O runs on background threads; results reach the GUI as
//! `UserEvent::Lsp`.

use super::UserEvent;
use super::docker::{self, Target};
use super::editor::language_id;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use winit::event_loop::EventLoopProxy;

/// A position as the server counts it (line, character in its encoding).
pub type LspPos = (u32, u32);

#[derive(Debug, Clone)]
pub struct Item {
    pub label: String,
    pub detail: Option<String>,
    /// LSP CompletionItemKind.
    pub kind: u32,
    pub filter: String,
    pub sort: String,
    pub insert: String,
    /// Replacement range, if the server gave one.
    pub range: Option<(LspPos, LspPos)>,
}

#[derive(Debug, Clone)]
pub struct Diag {
    pub start: LspPos,
    pub end: LspPos,
    pub severity: u8,
    pub message: String,
}

/// A symbol of a document (function, type, variable…), flattened in order.
#[derive(Debug, Clone, PartialEq)]
pub struct RawSym {
    pub name: String,
    pub detail: String,
    /// LSP SymbolKind.
    pub kind: u32,
    /// Nesting level (0 = top level).
    pub depth: usize,
    /// Where the name is (jump target).
    pub at: LspPos,
    /// Whole extent, comments and body included.
    pub start: LspPos,
    pub end: LspPos,
}

#[derive(Debug)]
pub enum LspEvent {
    Completion { id: i64, path: PathBuf, items: Vec<Item>, utf8: bool },
    Diagnostics { path: PathBuf, diags: Vec<Diag>, utf8: bool },
    /// Where the symbol is defined (None: the server found nothing).
    Definition { id: i64, target: Option<(PathBuf, LspPos)>, utf8: bool },
    /// Where the symbol is used: (file, start, end) of each reference.
    /// None: the server could not answer.
    References { id: i64, locs: Option<Vec<(PathBuf, LspPos, LspPos)>>, utf8: bool },
    /// Hover text (plain), empty if the server has nothing to say.
    Hover { id: i64, text: String },
    /// Symbols of `path` (None: the server could not answer).
    Symbols { id: i64, path: PathBuf, syms: Option<Vec<RawSym>>, utf8: bool },
    Status(String),
}

enum Pending {
    Initialize,
    Completion { path: PathBuf },
    Definition,
    References,
    Hover,
    Symbols { path: PathBuf },
    Ignore,
}

struct Out {
    stdin: Pipe,
    ready: bool,
    queue: Vec<Value>,
}

struct Shared {
    out: Mutex<Out>,
    pending: Mutex<HashMap<i64, Pending>>,
    utf8: Mutex<bool>,
    triggers: Mutex<Vec<String>>,
    /// Whether the server lists document symbols (None: not initialised yet).
    symbols: Mutex<Option<bool>>,
    /// The server's project root and the Python settings of every project.
    root: PathBuf,
    python: PySettings,
    /// The server runs in this container: library paths it reports are copied out.
    docker: Option<Target>,
}

/// Python settings per project root (interpreter, extra import paths), sent
/// to the server when it asks for the "python" configuration section.
type PySettings = Arc<Mutex<Vec<(PathBuf, Value)>>>;

/// Settings for `root`: those of the project containing it, or inside it.
fn python_for(py: &PySettings, root: &Path) -> Option<Value> {
    let list = py.lock().unwrap();
    list.iter().find(|(r, _)| root.starts_with(r) || r.starts_with(root)).map(|(_, v)| v.clone())
}

struct Server {
    name: String,
    child: Child,
    shared: Arc<Shared>,
    next_id: i64,
    open: HashSet<PathBuf>,
}

/// The server's stdin, written by a thread of its own. A blocking write on the
/// UI thread could hang the window for good: when the server is busy its
/// stdin pipe fills (a whole file in didChange is more than the pipe holds),
/// the UI waits with `out` locked, the reader waits for `out` to answer a
/// server request and stops reading stdout, and the server, blocked writing
/// its stdout, never reads stdin again.
struct Pipe {
    tx: std::sync::mpsc::Sender<Vec<u8>>,
    buf: Vec<u8>,
}

impl Pipe {
    fn spawn(mut stdin: impl Write + Send + 'static, name: &str) -> Pipe {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let _ = std::thread::Builder::new().name(format!("lsp-in {name}")).spawn(move || {
            while let Ok(msg) = rx.recv() {
                if stdin.write_all(&msg).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        Pipe { tx, buf: Vec::new() }
    }
}

impl Write for Pipe {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        self.tx.send(std::mem::take(&mut self.buf)).map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))
    }
}

fn write_msg(w: &mut impl Write, v: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(v)?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

impl Shared {
    fn send(&self, v: Value) {
        let mut out = self.out.lock().unwrap();
        let is_init = v.get("method").and_then(|m| m.as_str()) == Some("initialize");
        if out.ready || is_init {
            let _ = write_msg(&mut out.stdin, &v);
        } else {
            out.queue.push(v);
        }
    }
}

impl Server {
    fn request(&mut self, method: &str, params: Value, pending: Pending) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.shared.pending.lock().unwrap().insert(id, pending);
        self.shared.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    fn notify(&self, method: &str, params: Value) {
        self.shared.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }
}

pub fn path_to_uri(p: &Path) -> String {
    let mut s = String::from("file://");
    for b in p.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&rest[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out).into_owned()))
}

/// The user's login-shell PATH: the app started from Finder only gets /usr/bin:/bin.
pub fn login_path() -> &'static str {
    static P: OnceLock<String> = OnceLock::new();
    P.get_or_init(|| {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let from_shell = Command::new(shell)
            .args(["-l", "-c", "printf '%s' \"$PATH\""])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .filter(|s| s.contains('/'));
        let mut path = from_shell.unwrap_or_else(|| std::env::var("PATH").unwrap_or_default());
        if let Some(home) = dirs::home_dir() {
            for extra in [".cargo/bin", ".local/bin", "go/bin"] {
                path.push_str(&format!(":{}", home.join(extra).display()));
            }
        }
        path.push_str(":/opt/homebrew/bin:/usr/local/bin");
        path
    })
}

fn which(cmd: &str) -> Option<PathBuf> {
    if cmd.contains('/') {
        return Path::new(cmd).exists().then(|| PathBuf::from(cmd));
    }
    login_path().split(':').map(|d| Path::new(d).join(cmd)).find(|p| p.is_file())
}

/// Languages with a default server (keys of `[editor.servers]`).
pub const LANGUAGES: [&str; 17] = [
    "rust", "python", "javascript", "javascriptreact", "typescript", "typescriptreact", "go", "c", "cpp",
    "objective-c", "swift", "lua", "zig", "shellscript", "json", "yaml", "toml",
];

pub fn default_command(lang: &str) -> Option<Vec<&'static str>> {
    Some(match lang {
        "rust" => vec!["rust-analyzer"],
        "python" => vec!["pyright-langserver", "--stdio"],
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" => {
            vec!["typescript-language-server", "--stdio"]
        }
        "go" => vec!["gopls"],
        "c" | "cpp" | "objective-c" => vec!["clangd"],
        "swift" => vec!["sourcekit-lsp"],
        "lua" => vec!["lua-language-server"],
        "zig" => vec!["zls"],
        "shellscript" => vec!["bash-language-server", "start"],
        "json" => vec!["vscode-json-language-server", "--stdio"],
        "yaml" => vec!["yaml-language-server", "--stdio"],
        "toml" => vec!["taplo", "lsp", "stdio"],
        "markdown" => vec!["marksman", "server"],
        "html" => vec!["vscode-html-language-server", "--stdio"],
        "css" => vec!["vscode-css-language-server", "--stdio"],
        _ => return None,
    })
}

/// Project root: nearest ancestor with a VCS dir or a language manifest.
pub(super) fn find_root(path: &Path) -> PathBuf {
    let dir = path.parent().unwrap_or(Path::new("/"));
    let markers = [".git", "Cargo.toml", "package.json", "go.mod", "pyproject.toml", "compile_commands.json", "Package.swift"];
    for m in [".git"].iter().chain(markers.iter().skip(1)) {
        if let Some(d) = dir.ancestors().find(|d| d.join(m).exists()) {
            return d.to_path_buf();
        }
    }
    dir.to_path_buf()
}

pub struct Lsp {
    proxy: EventLoopProxy<UserEvent>,
    servers: HashMap<(String, PathBuf), Server>,
    /// Keys whose server could not start (don't retry on every keystroke).
    failed: HashSet<(String, PathBuf)>,
    overrides: HashMap<String, Vec<String>>,
    pub enabled: bool,
    python: PySettings,
    /// Projects whose Python language server runs in a Docker container.
    docker: Vec<(PathBuf, Target)>,
}

impl Lsp {
    pub fn new(proxy: EventLoopProxy<UserEvent>, overrides: HashMap<String, Vec<String>>, enabled: bool) -> Self {
        Lsp { proxy, servers: HashMap::new(), failed: HashSet::new(), overrides, enabled, python: Default::default(), docker: Vec::new() }
    }

    /// Python interpreter / import paths for the project at `root`; running
    /// servers of that project are told to read their configuration again.
    pub fn set_python(&mut self, root: &Path, settings: Value) {
        {
            let mut list = self.python.lock().unwrap();
            if list.iter().any(|(r, v)| r == root && *v == settings) {
                return;
            }
            list.retain(|(r, _)| r != root);
            list.push((root.to_path_buf(), settings.clone()));
        }
        for ((lang, sroot), server) in &self.servers {
            if lang == "python" && (sroot.starts_with(root) || root.starts_with(sroot)) {
                server.notify("workspace/didChangeConfiguration", json!({"settings": {"python": settings}}));
            }
        }
    }

    /// Run the Python language server of the project at `root` in this
    /// container (None: on this machine). Returns whether that changed, in
    /// which case its running servers were stopped: reopen its files.
    pub fn set_docker(&mut self, root: &Path, target: Option<Target>) -> bool {
        let now = self.docker.iter().find(|(r, _)| r == root).map(|(_, t)| t);
        if now == target.as_ref() {
            return false;
        }
        self.docker.retain(|(r, _)| r != root);
        if let Some(t) = target {
            self.docker.push((root.to_path_buf(), t));
        }
        self.restart("python", root);
        true
    }

    /// Stop the `lang` servers of the project at `root`; the next request starts them again.
    pub fn restart(&mut self, lang: &str, root: &Path) {
        let related = |k: &(String, PathBuf)| k.0 == lang && (k.1.starts_with(root) || root.starts_with(&k.1));
        self.failed.retain(|k| !related(k));
        let keys: Vec<_> = self.servers.keys().filter(|k| related(k)).cloned().collect();
        for k in keys {
            if let Some(s) = self.servers.remove(&k) {
                stop(s);
            }
        }
    }

    pub fn set_config(&mut self, overrides: HashMap<String, Vec<String>>, enabled: bool) {
        if overrides != self.overrides {
            self.failed.clear();
        }
        self.overrides = overrides;
        self.enabled = enabled;
    }

    fn key(path: &Path) -> (String, PathBuf) {
        (language_id(path).to_string(), find_root(path))
    }

    fn server(&mut self, path: &Path) -> Option<&mut Server> {
        if !self.enabled || path.as_os_str().is_empty() {
            return None;
        }
        let key = Self::key(path);
        if self.failed.contains(&key) {
            return None;
        }
        if !self.servers.contains_key(&key) {
            match self.spawn(&key.0, &key.1) {
                Some(s) => {
                    self.servers.insert(key.clone(), s);
                }
                None => {
                    self.failed.insert(key);
                    return None;
                }
            }
        }
        // A server that exited stays failed until the config changes.
        let exited = matches!(self.servers.get_mut(&key)?.child.try_wait(), Ok(Some(_)));
        if exited {
            self.servers.remove(&key);
            self.failed.insert(key);
            return None;
        }
        self.servers.get_mut(&key)
    }

    fn spawn(&self, lang: &str, root: &Path) -> Option<Server> {
        let cmd: Vec<String> = match self.overrides.get(lang) {
            Some(c) if c.is_empty() => return None, // disabled by config
            Some(c) => c.clone(),
            None => default_command(lang)?.into_iter().map(String::from).collect(),
        };
        let mut cmd = cmd;
        let mut name = cmd[0].clone();
        let docker = match lang {
            "python" if !self.overrides.contains_key(lang) => {
                self.docker.iter().find(|(r, _)| root.starts_with(r)).map(|(_, t)| t.clone())
            }
            _ => None,
        };
        if let Some(t) = &docker {
            // In the project's container, with its interpreter and libraries.
            cmd = docker::lsp_command(t, root);
            name = format!("pyright (Docker: {})", t.service);
        } else if lang == "python" && which(&cmd[0]).is_none() && !self.overrides.contains_key(lang) {
            // pyright, or basedpyright (same settings) if that is what is installed.
            if which("basedpyright-langserver").is_some() {
                cmd = vec!["basedpyright-langserver".into(), "--stdio".into()];
                name = cmd[0].clone();
            }
        }
        let exe = which(&cmd[0])?;
        let mut child = Command::new(&exe)
            .args(&cmd[1..])
            .current_dir(root)
            .env("PATH", login_path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| log::warn!("lsp {}: {e}", cmd[0]))
            .ok()?;
        let in_container = docker.is_some();
        let shared = Arc::new(Shared {
            out: Mutex::new(Out { stdin: Pipe::spawn(child.stdin.take()?, &cmd[0]), ready: false, queue: Vec::new() }),
            pending: Mutex::new(HashMap::new()),
            utf8: Mutex::new(false),
            triggers: Mutex::new(Vec::new()),
            symbols: Mutex::new(None),
            root: root.to_path_buf(),
            python: self.python.clone(),
            docker,
        });
        let last_err = Arc::new(Mutex::new(String::new()));
        // stderr: keep the last line, to explain why a server died.
        if let Some(err) = child.stderr.take() {
            let last = last_err.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    if !line.trim().is_empty() {
                        *last.lock().unwrap() = line;
                    }
                }
            });
        }
        let stdout = child.stdout.take()?;
        let (sh, proxy, nm) = (shared.clone(), self.proxy.clone(), name.clone());
        std::thread::Builder::new()
            .name(format!("lsp-{name}"))
            .spawn(move || {
                read_loop(stdout, &sh, &proxy);
                let why = last_err.lock().unwrap().clone();
                let msg = if why.is_empty() { format!("{nm} exited") } else { format!("{nm}: {why}") };
                let _ = proxy.send_event(UserEvent::Lsp(LspEvent::Status(msg)));
            })
            .ok()?;
        let mut server = Server { name, child, shared, next_id: 1, open: HashSet::new() };
        let root_uri = path_to_uri(root);
        let _ = server.request(
            "initialize",
            json!({
                "processId": if in_container { Value::Null } else { json!(std::process::id()) },
                "rootUri": root_uri,
                "workspaceFolders": [{"uri": root_uri, "name": root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()}],
                "clientInfo": {"name": "wicterm", "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {
                    "general": {"positionEncodings": ["utf-8", "utf-16"]},
                    "workspace": {"configuration": true, "workspaceFolders": true},
                    "textDocument": {
                        "synchronization": {"didSave": true},
                        "completion": {
                            "completionItem": {"snippetSupport": false, "insertReplaceSupport": false},
                            "contextSupport": true
                        },
                        "publishDiagnostics": {"relatedInformation": false},
                        "definition": {"linkSupport": true},
                        "references": {},
                        "hover": {"contentFormat": ["markdown", "plaintext"]},
                        "documentSymbol": {"hierarchicalDocumentSymbolSupport": true}
                    }
                }
            }),
            Pending::Initialize,
        );
        log::info!("lsp: started {} for {lang} in {}", server.name, root.display());
        Some(server)
    }

    pub fn did_open(&mut self, path: &Path, text: &str, version: i32) {
        let lang = language_id(path);
        let Some(s) = self.server(path) else { return };
        if !s.open.insert(path.to_path_buf()) {
            return;
        }
        s.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": path_to_uri(path), "languageId": lang, "version": version, "text": text}}),
        );
    }

    pub fn did_change(&mut self, path: &Path, text: &str, version: i32) {
        let Some(s) = self.server(path) else { return };
        if !s.open.contains(path) {
            // A restarted server: it gets the whole text anyway.
            s.open.insert(path.to_path_buf());
            let lang = language_id(path);
            s.notify(
                "textDocument/didOpen",
                json!({"textDocument": {"uri": path_to_uri(path), "languageId": lang, "version": version, "text": text}}),
            );
            return;
        }
        s.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": path_to_uri(path), "version": version}, "contentChanges": [{"text": text}]}),
        );
    }

    pub fn did_save(&mut self, path: &Path) {
        if let Some(s) = self.server(path) {
            s.notify("textDocument/didSave", json!({"textDocument": {"uri": path_to_uri(path)}}));
        }
    }

    pub fn did_close(&mut self, path: &Path) {
        let key = Self::key(path);
        if let Some(s) = self.servers.get_mut(&key) {
            if s.open.remove(path) {
                s.notify("textDocument/didClose", json!({"textDocument": {"uri": path_to_uri(path)}}));
            }
        }
    }

    /// Ask for completions; returns the request id (replies carry it).
    pub fn completion(&mut self, path: &Path, pos: LspPos, trigger: Option<char>) -> Option<i64> {
        let s = self.server(path)?;
        let context = match trigger {
            Some(c) => json!({"triggerKind": 2, "triggerCharacter": c.to_string()}),
            None => json!({"triggerKind": 1}),
        };
        Some(s.request(
            "textDocument/completion",
            json!({"textDocument": {"uri": path_to_uri(path)}, "position": {"line": pos.0, "character": pos.1}, "context": context}),
            Pending::Completion { path: path.to_path_buf() },
        ))
    }

    fn position_request(&mut self, method: &str, path: &Path, pos: LspPos, pending: Pending) -> Option<i64> {
        let s = self.server(path)?;
        Some(s.request(
            method,
            json!({"textDocument": {"uri": path_to_uri(path)}, "position": {"line": pos.0, "character": pos.1}}),
            pending,
        ))
    }

    pub fn definition(&mut self, path: &Path, pos: LspPos) -> Option<i64> {
        self.position_request("textDocument/definition", path, pos, Pending::Definition)
    }

    /// Every use of the symbol at `pos`, its declaration included.
    pub fn references(&mut self, path: &Path, pos: LspPos) -> Option<i64> {
        let s = self.server(path)?;
        Some(s.request(
            "textDocument/references",
            json!({
                "textDocument": {"uri": path_to_uri(path)},
                "position": {"line": pos.0, "character": pos.1},
                "context": {"includeDeclaration": true}
            }),
            Pending::References,
        ))
    }

    pub fn hover(&mut self, path: &Path, pos: LspPos) -> Option<i64> {
        self.position_request("textDocument/hover", path, pos, Pending::Hover)
    }

    /// Ask for the symbols of `path`; None if no server for it can list them.
    pub fn document_symbols(&mut self, path: &Path) -> Option<i64> {
        let s = self.server(path)?;
        if *s.shared.symbols.lock().unwrap() == Some(false) {
            return None;
        }
        Some(s.request(
            "textDocument/documentSymbol",
            json!({"textDocument": {"uri": path_to_uri(path)}}),
            Pending::Symbols { path: path.to_path_buf() },
        ))
    }

    /// Whether the server for `path` counts positions in UTF-8 (else UTF-16).
    pub fn utf8(&self, path: &Path) -> bool {
        self.servers.get(&Self::key(path)).is_some_and(|s| *s.shared.utf8.lock().unwrap())
    }

    pub fn is_trigger(&self, path: &Path, c: char) -> bool {
        self.servers
            .get(&Self::key(path))
            .is_some_and(|s| s.shared.triggers.lock().unwrap().iter().any(|t| t.ends_with(c)))
    }

    /// Name of the running server for `path` (None if none or it exited).
    pub fn server_name(&mut self, path: &Path) -> Option<String> {
        let s = self.servers.get_mut(&Self::key(path))?;
        matches!(s.child.try_wait(), Ok(None)).then(|| s.name.clone())
    }

    pub fn shutdown(&mut self) {
        for (_, s) in self.servers.drain() {
            stop(s);
        }
    }
}

/// Ask a server to exit, and kill it if it has not soon. A server in a
/// container gets a moment, so the container is removed rather than left behind.
fn stop(mut s: Server) {
    let _ = s.request("shutdown", Value::Null, Pending::Ignore);
    s.notify("exit", Value::Null);
    if s.shared.docker.is_some() {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(800);
        while std::time::Instant::now() < until && matches!(s.child.try_wait(), Ok(None)) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    let _ = s.child.kill();
}

fn read_loop(stdout: impl Read, sh: &Shared, proxy: &EventLoopProxy<UserEvent>) {
    let mut r = BufReader::new(stdout);
    loop {
        let mut len = 0usize;
        loop {
            let mut line = String::new();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some(v) = line.strip_prefix("Content-Length:") {
                len = v.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0u8; len];
        if r.read_exact(&mut body).is_err() {
            return;
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&body) else { continue };
        handle(msg, sh, proxy);
    }
}

fn handle(msg: Value, sh: &Shared, proxy: &EventLoopProxy<UserEvent>) {
    let method = msg.get("method").and_then(|m| m.as_str());
    let id = msg.get("id").cloned();
    match (method, id) {
        // Request from the server: answer so it doesn't wait forever.
        (Some(m), Some(id)) => {
            let result = match m {
                "workspace/configuration" => {
                    let py = python_for(&sh.python, &sh.root);
                    let items = msg["params"]["items"].as_array().cloned().unwrap_or_default();
                    Value::Array(
                        items
                            .iter()
                            .map(|it| match (it["section"].as_str(), &py) {
                                (Some("python"), Some(v)) => v.clone(),
                                (Some("python.analysis" | "basedpyright.analysis"), Some(v)) => v["analysis"].clone(),
                                _ => Value::Null,
                            })
                            .collect(),
                    )
                }
                "workspace/workspaceFolders" => Value::Array(vec![]),
                _ => Value::Null,
            };
            let mut out = sh.out.lock().unwrap();
            let _ = write_msg(&mut out.stdin, &json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
        // Notification.
        (Some(m), None) => match m {
            "textDocument/publishDiagnostics" => {
                let p = &msg["params"];
                let Some(path) = p["uri"].as_str().and_then(uri_to_path) else { return };
                let diags = p["diagnostics"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|d| Diag {
                                start: pos(&d["range"]["start"]),
                                end: pos(&d["range"]["end"]),
                                severity: d["severity"].as_u64().unwrap_or(1) as u8,
                                message: d["message"].as_str().unwrap_or("").to_string(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let utf8 = *sh.utf8.lock().unwrap();
                let _ = proxy.send_event(UserEvent::Lsp(LspEvent::Diagnostics { path, diags, utf8 }));
            }
            "window/showMessage" if msg["params"]["type"].as_u64() == Some(1) => {
                let text = msg["params"]["message"].as_str().unwrap_or("").to_string();
                let _ = proxy.send_event(UserEvent::Lsp(LspEvent::Status(text)));
            }
            _ => {}
        },
        // Response to one of our requests.
        (None, Some(id)) => {
            let Some(id) = id.as_i64() else { return };
            let Some(pending) = sh.pending.lock().unwrap().remove(&id) else { return };
            let result = &msg["result"];
            match pending {
                Pending::Initialize => {
                    let caps = &result["capabilities"];
                    *sh.utf8.lock().unwrap() = caps["positionEncoding"].as_str() == Some("utf-8");
                    let provider = &caps["documentSymbolProvider"];
                    *sh.symbols.lock().unwrap() = Some(provider.as_bool().unwrap_or(provider.is_object()));
                    if let Some(t) = caps["completionProvider"]["triggerCharacters"].as_array() {
                        *sh.triggers.lock().unwrap() = t.iter().filter_map(|v| v.as_str().map(String::from)).collect();
                    }
                    let mut out = sh.out.lock().unwrap();
                    let _ = write_msg(&mut out.stdin, &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
                    out.ready = true;
                    for v in std::mem::take(&mut out.queue) {
                        let _ = write_msg(&mut out.stdin, &v);
                    }
                }
                Pending::Completion { path } => {
                    let req = id;
                    let list = if result.is_array() { result } else { &result["items"] };
                    let items: Vec<Item> = list.as_array().map(|a| a.iter().filter_map(parse_item).collect()).unwrap_or_default();
                    let utf8 = *sh.utf8.lock().unwrap();
                    let _ = proxy.send_event(UserEvent::Lsp(LspEvent::Completion { id: req, path, items, utf8 }));
                }
                Pending::Definition => {
                    // Location | Location[] | LocationLink[] | null
                    let first = if result.is_array() { result.get(0).unwrap_or(&Value::Null) } else { result };
                    let uri = first["uri"].as_str().or_else(|| first["targetUri"].as_str());
                    let range = if first["targetSelectionRange"].is_object() { &first["targetSelectionRange"] } else { &first["range"] };
                    let mut target = uri.and_then(uri_to_path).map(|p| (p, pos(&range["start"])));
                    // A library inside the container: open a local copy.
                    if let (Some((p, _)), Some(t)) = (&mut target, &sh.docker)
                        && !p.exists()
                        && let Some(local) = docker::fetch_file(t, p)
                    {
                        *p = local;
                    }
                    let utf8 = *sh.utf8.lock().unwrap();
                    let _ = proxy.send_event(UserEvent::Lsp(LspEvent::Definition { id, target, utf8 }));
                }
                Pending::References => {
                    // Location[] | null
                    let locs = result.as_array().map(|a| {
                        let mut fetched: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
                        a.iter()
                            .filter_map(|l| {
                                let mut p = uri_to_path(l["uri"].as_str()?)?;
                                // Inside the container only: use a local copy.
                                if let Some(t) = &sh.docker
                                    && !p.exists()
                                {
                                    p = fetched.entry(p.clone()).or_insert_with(|| docker::fetch_file(t, &p)).clone()?;
                                }
                                Some((p, pos(&l["range"]["start"]), pos(&l["range"]["end"])))
                            })
                            .collect()
                    });
                    let utf8 = *sh.utf8.lock().unwrap();
                    let _ = proxy.send_event(UserEvent::Lsp(LspEvent::References { id, locs, utf8 }));
                }
                Pending::Hover => {
                    let text = hover_text(&result["contents"]);
                    let _ = proxy.send_event(UserEvent::Lsp(LspEvent::Hover { id, text }));
                }
                Pending::Symbols { path } => {
                    let syms = parse_symbols(result);
                    let utf8 = *sh.utf8.lock().unwrap();
                    let _ = proxy.send_event(UserEvent::Lsp(LspEvent::Symbols { id, path, syms, utf8 }));
                }
                Pending::Ignore => {}
            }
        }
        _ => {}
    }
}

/// DocumentSymbol[] (a tree) or SymbolInformation[] (flat, nested here by
/// range), as a list in document order with depths. None for null/garbage.
fn parse_symbols(v: &Value) -> Option<Vec<RawSym>> {
    let arr = v.as_array()?;
    let mut out = Vec::new();
    if arr.iter().any(|s| s.get("location").is_some()) {
        let mut items: Vec<(LspPos, LspPos, &Value)> = arr
            .iter()
            .map(|s| (pos(&s["location"]["range"]["start"]), pos(&s["location"]["range"]["end"]), s))
            .collect();
        items.sort_by_key(|(s, e, _)| (*s, std::cmp::Reverse(*e)));
        // Ends of the enclosing symbols.
        let mut stack: Vec<LspPos> = Vec::new();
        for (start, end, s) in items {
            while stack.last().is_some_and(|pe| *pe < end) {
                stack.pop();
            }
            out.push(RawSym {
                name: s["name"].as_str().unwrap_or("").to_string(),
                detail: String::new(),
                kind: s["kind"].as_u64().unwrap_or(0) as u32,
                depth: stack.len(),
                at: start,
                start,
                end,
            });
            stack.push(end);
        }
    } else {
        fn walk(list: &[Value], depth: usize, out: &mut Vec<RawSym>) {
            let mut list: Vec<&Value> = list.iter().collect();
            list.sort_by_key(|s| pos(&s["range"]["start"]));
            for s in list {
                let start = pos(&s["range"]["start"]);
                let at = if s["selectionRange"].is_object() { pos(&s["selectionRange"]["start"]) } else { start };
                out.push(RawSym {
                    name: s["name"].as_str().unwrap_or("").to_string(),
                    detail: s["detail"].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" "),
                    kind: s["kind"].as_u64().unwrap_or(0) as u32,
                    depth,
                    at,
                    start,
                    end: pos(&s["range"]["end"]),
                });
                if let Some(c) = s["children"].as_array() {
                    walk(c, depth + 1, out);
                }
            }
        }
        walk(arr, 0, &mut out);
    }
    Some(out)
}

fn pos(v: &Value) -> LspPos {
    (v["line"].as_u64().unwrap_or(0) as u32, v["character"].as_u64().unwrap_or(0) as u32)
}

/// Hover contents (MarkupContent | MarkedString | MarkedString[]) as plain
/// text: code fences dropped, rules turned into blank lines.
pub fn hover_text(v: &Value) -> String {
    let raw = match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(hover_text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"),
        Value::Object(o) => o.get("value").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        _ => String::new(),
    };
    let mut out: Vec<String> = Vec::new();
    let mut in_code = false;
    for line in raw.lines() {
        let t = line.trim_end();
        if t.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        let t = if t.trim() == "---" || t.trim() == "***" { "" } else { t };
        // Outside code: headings and inline-code marks are markdown noise.
        let owned;
        let t = if in_code {
            t
        } else {
            owned = t.trim_start_matches('#').trim_start().replace('`', "");
            owned.as_str()
        };
        // Markdown escapes rust-analyzer adds: \_ \* \< …
        let t = t.replace("\\_", "_").replace("\\*", "*").replace("\\<", "<").replace("\\>", ">");
        if t.is_empty() && out.last().is_none_or(|l| l.is_empty()) {
            continue;
        }
        out.push(t);
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.join("\n")
}

/// Snippet text → plain text: `${1:name}` → `name`, `$0`/`$1` → ``.
pub fn strip_snippet(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            '$' => match chars.peek() {
                Some('{') => {
                    chars.next();
                    while chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                        chars.next();
                    }
                    if chars.peek() == Some(&':') {
                        chars.next();
                    }
                    let mut depth = 1;
                    for c in chars.by_ref() {
                        match c {
                            '{' => depth += 1,
                            '}' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        if depth > 0 {
                            out.push(c);
                        }
                    }
                }
                Some(d) if d.is_ascii_digit() => {
                    while chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                        chars.next();
                    }
                }
                _ => out.push('$'),
            },
            _ => out.push(c),
        }
    }
    out
}

fn parse_item(v: &Value) -> Option<Item> {
    let label = v["label"].as_str()?.to_string();
    let snippet = v["insertTextFormat"].as_u64() == Some(2);
    let te = &v["textEdit"];
    let (new_text, range) = if te.is_object() {
        let r = if te["range"].is_object() { &te["range"] } else { &te["replace"] };
        (te["newText"].as_str().map(String::from), Some((pos(&r["start"]), pos(&r["end"]))))
    } else {
        (None, None)
    };
    let raw = new_text.or_else(|| v["insertText"].as_str().map(String::from)).unwrap_or_else(|| label.clone());
    let insert = if snippet { strip_snippet(&raw) } else { raw };
    Some(Item {
        filter: v["filterText"].as_str().unwrap_or(&label).to_string(),
        sort: v["sortText"].as_str().unwrap_or(&label).to_string(),
        detail: v["detail"].as_str().map(String::from).filter(|s| !s.is_empty()),
        kind: v["kind"].as_u64().unwrap_or(0) as u32,
        label,
        insert,
        range,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_tree_and_flat() {
        let r = |l: u32, c: u32, el: u32| json!({"start": {"line": l, "character": c}, "end": {"line": el, "character": 1}});
        let tree = json!([
            {"name": "B", "kind": 23, "range": r(10, 0, 20), "selectionRange": r(10, 7, 10), "children": [
                {"name": "f", "kind": 6, "detail": "fn(\n  x)", "range": r(12, 4, 14), "selectionRange": r(12, 7, 12)}
            ]},
            {"name": "A", "kind": 12, "range": r(1, 0, 5), "selectionRange": r(1, 3, 1)}
        ]);
        let s = parse_symbols(&tree).unwrap();
        let names: Vec<(&str, usize)> = s.iter().map(|x| (x.name.as_str(), x.depth)).collect();
        assert_eq!(names, [("A", 0), ("B", 0), ("f", 1)]);
        assert_eq!((s[2].at, s[2].detail.as_str()), ((12, 7), "fn( x)"));
        let flat = json!([
            {"name": "f", "kind": 6, "location": {"uri": "file:///a", "range": r(12, 4, 14)}},
            {"name": "B", "kind": 5, "location": {"uri": "file:///a", "range": r(10, 0, 20)}},
            {"name": "C", "kind": 5, "location": {"uri": "file:///a", "range": r(21, 0, 22)}}
        ]);
        let s = parse_symbols(&flat).unwrap();
        let names: Vec<(&str, usize)> = s.iter().map(|x| (x.name.as_str(), x.depth)).collect();
        assert_eq!(names, [("B", 0), ("f", 1), ("C", 0)]);
        assert!(parse_symbols(&Value::Null).is_none());
    }

    #[test]
    fn snippets_and_uris() {
        assert_eq!(strip_snippet("println!(${1:x})$0"), "println!(x)");
        assert_eq!(strip_snippet("foo($1)"), "foo()");
        let h = hover_text(&json!({"kind": "markdown", "value": "### function `f`\n```rust\nfn main()\n```\n\n---\n\nEntry \\_point"}));
        assert_eq!(h, "function f\nfn main()\n\nEntry _point");
        let p = Path::new("/tmp/a b/ñ.rs");
        assert_eq!(uri_to_path(&path_to_uri(p)).unwrap(), p);
    }
}
