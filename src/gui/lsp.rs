//! Minimal Language Server Protocol client: one server process per
//! (language, project root), full-text sync, completion and diagnostics.
//! Server I/O runs on background threads; results reach the GUI as
//! `UserEvent::Lsp`.

use super::UserEvent;
use super::editor::language_id;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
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

#[derive(Debug)]
pub enum LspEvent {
    Completion { id: i64, path: PathBuf, items: Vec<Item>, utf8: bool },
    Diagnostics { path: PathBuf, diags: Vec<Diag>, utf8: bool },
    /// Where the symbol is defined (None: the server found nothing).
    Definition { id: i64, target: Option<(PathBuf, LspPos)>, utf8: bool },
    /// Hover text (plain), empty if the server has nothing to say.
    Hover { id: i64, text: String },
    Status(String),
}

enum Pending {
    Initialize,
    Completion { path: PathBuf },
    Definition,
    Hover,
    Ignore,
}

struct Out {
    stdin: ChildStdin,
    ready: bool,
    queue: Vec<Value>,
}

struct Shared {
    out: Mutex<Out>,
    pending: Mutex<HashMap<i64, Pending>>,
    utf8: Mutex<bool>,
    triggers: Mutex<Vec<String>>,
}

struct Server {
    name: String,
    child: Child,
    shared: Arc<Shared>,
    next_id: i64,
    open: HashSet<PathBuf>,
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
fn login_path() -> &'static str {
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
fn find_root(path: &Path) -> PathBuf {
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
}

impl Lsp {
    pub fn new(proxy: EventLoopProxy<UserEvent>, overrides: HashMap<String, Vec<String>>, enabled: bool) -> Self {
        Lsp { proxy, servers: HashMap::new(), failed: HashSet::new(), overrides, enabled }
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
        let name = cmd[0].clone();
        let shared = Arc::new(Shared {
            out: Mutex::new(Out { stdin: child.stdin.take()?, ready: false, queue: Vec::new() }),
            pending: Mutex::new(HashMap::new()),
            utf8: Mutex::new(false),
            triggers: Mutex::new(Vec::new()),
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
                "processId": std::process::id(),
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
                        "hover": {"contentFormat": ["markdown", "plaintext"]}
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

    pub fn hover(&mut self, path: &Path, pos: LspPos) -> Option<i64> {
        self.position_request("textDocument/hover", path, pos, Pending::Hover)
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
        for (_, mut s) in self.servers.drain() {
            let _ = s.request("shutdown", Value::Null, Pending::Ignore);
            s.notify("exit", Value::Null);
            let _ = s.child.kill();
        }
    }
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
                    let n = msg["params"]["items"].as_array().map(|a| a.len()).unwrap_or(0);
                    Value::Array(vec![Value::Null; n])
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
                    let target = uri.and_then(uri_to_path).map(|p| (p, pos(&range["start"])));
                    let utf8 = *sh.utf8.lock().unwrap();
                    let _ = proxy.send_event(UserEvent::Lsp(LspEvent::Definition { id, target, utf8 }));
                }
                Pending::Hover => {
                    let text = hover_text(&result["contents"]);
                    let _ = proxy.send_event(UserEvent::Lsp(LspEvent::Hover { id, text }));
                }
                Pending::Ignore => {}
            }
        }
        _ => {}
    }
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
    fn snippets_and_uris() {
        assert_eq!(strip_snippet("println!(${1:x})$0"), "println!(x)");
        assert_eq!(strip_snippet("foo($1)"), "foo()");
        let h = hover_text(&json!({"kind": "markdown", "value": "### function `f`\n```rust\nfn main()\n```\n\n---\n\nEntry \\_point"}));
        assert_eq!(h, "function f\nfn main()\n\nEntry _point");
        let p = Path::new("/tmp/a b/ñ.rs");
        assert_eq!(uri_to_path(&path_to_uri(p)).unwrap(), p);
    }
}
