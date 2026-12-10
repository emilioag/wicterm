//! `wicterm mcp`: a Model Context Protocol server (stdio, newline-delimited
//! JSON-RPC) that coding agents launch — Claude Code, Codex, Gemini CLI,
//! opencode… It gives them the terminal (through the daemon) and the editor
//! (through the open wicterm window).

use crate::client;
use crate::proto::{self, BlockInfo, ClientMsg, ServerMsg, SessionInfo, TabId};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = 40_000;

struct Server {
    out: Mutex<std::io::Stdout>,
    /// Agent name from `initialize` (shown in the editor's review banner).
    agent: Mutex<String>,
    /// Tab this server created to run commands in (reused while idle).
    run_tab: Mutex<Option<TabId>>,
}

/// Directory where every open wicterm window listens for agent requests.
pub fn sockets_dir() -> PathBuf {
    proto::runtime_dir().join("agents")
}

pub fn run() -> anyhow::Result<()> {
    let srv = Arc::new(Server { out: Mutex::new(std::io::stdout()), agent: Mutex::new("agent".into()), run_tab: Mutex::new(None) });
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            srv.write(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}}));
            continue;
        };
        let (Some(method), Some(id)) = (msg["method"].as_str().map(String::from), msg.get("id").cloned()) else {
            continue; // notification or response: nothing to answer
        };
        match method.as_str() {
            "initialize" => {
                let client = msg["params"]["clientInfo"]["name"].as_str().unwrap_or("agent");
                *srv.agent.lock().unwrap() = agent_name(client);
                let version = msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18").to_string();
                srv.reply(&id, json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "wicterm", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS,
                }));
            }
            "ping" => srv.reply(&id, json!({})),
            "tools/list" => srv.reply(&id, json!({"tools": tools()})),
            "tools/call" => {
                // Calls can block (a review, a long command): answer on a thread.
                let srv = srv.clone();
                std::thread::spawn(move || {
                    let name = msg["params"]["name"].as_str().unwrap_or("").to_string();
                    let args = msg["params"]["arguments"].clone();
                    let (text, is_error) = match srv.call(&name, &args) {
                        Ok(t) => (t, false),
                        Err(e) => (format!("{e:#}"), true),
                    };
                    srv.reply(&id, json!({"content": [{"type": "text", "text": text}], "isError": is_error}));
                });
            }
            "resources/list" => srv.reply(&id, json!({"resources": []})),
            "prompts/list" => srv.reply(&id, json!({"prompts": []})),
            _ => srv.write(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method {method}")}})),
        }
    }
    Ok(())
}

const INSTRUCTIONS: &str = "wicterm is the terminal and editor the user is working in. \
Use the editor_* tools to see what the user has open or selected and to propose file changes for review \
(editor_propose_edit shows a diff the user accepts or rejects). Use the terminal_* tools to read other \
terminal tabs, inspect recent commands and their output, and run commands in a separate tab the user can see. \
Use the run_* tools to run the project's wicterm run configurations (.wicterm/run.toml: commands with their \
environment, Docker included, env files and dependencies) the way the user's ▶ and 🐞 buttons do, instead of \
retyping their commands.";

fn agent_name(client: &str) -> String {
    let c = client.to_lowercase();
    if c.contains("claude") {
        "Claude Code".into()
    } else if c.contains("codex") {
        "Codex".into()
    } else if c.contains("gemini") {
        "Gemini CLI".into()
    } else if c.contains("opencode") {
        "opencode".into()
    } else {
        client.to_string()
    }
}

fn tools() -> Value {
    let tab = json!({"type": "integer", "description": "Tab id from terminal_list. Default: the active tab of your session (never your own)."});
    json!([
        {
            "name": "editor_state",
            "description": "What the user has open in the wicterm editor: open files (with unsaved-changes flags), the active file, cursor position and the current selection text.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "editor_open",
            "description": "Open a file in the wicterm editor (it becomes the active tab), optionally at a 1-based line and column.",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string", "description": "Absolute path, or relative to your working directory."},
                "line": {"type": "integer"}, "column": {"type": "integer"}
            }, "required": ["path"]}
        },
        {
            "name": "editor_read",
            "description": "Contents of a file as the editor has it, including unsaved changes (falls back to the file on disk).",
            "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}
        },
        {
            "name": "editor_diagnostics",
            "description": "Errors and warnings the language server reports for files open in the editor.",
            "inputSchema": {"type": "object", "properties": {"path": {"type": "string", "description": "Only this file (default: all open files)."}}}
        },
        {
            "name": "editor_propose_edit",
            "description": "Propose a change to a file: the user sees a diff in the editor and accepts or rejects it. Waits for the decision; when accepted the file is saved. Give either new_content (whole file; also creates new files) or old_text + new_text (old_text must appear exactly once).",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string"},
                "new_content": {"type": "string"},
                "old_text": {"type": "string"},
                "new_text": {"type": "string"},
                "description": {"type": "string", "description": "One line shown to the user above the diff."}
            }, "required": ["path"]}
        },
        {
            "name": "terminal_list",
            "description": "Sessions and tabs of the user's wicterm terminal: id, title, working directory, running program. Your own tab is marked.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "terminal_read",
            "description": "The last lines of text in a terminal tab (scrollback and screen).",
            "inputSchema": {"type": "object", "properties": {"tab": tab, "lines": {"type": "integer", "description": "Default 200, max 5000."}}}
        },
        {
            "name": "terminal_commands",
            "description": "Recent commands run in a terminal tab, with block id, working directory, exit status and duration.",
            "inputSchema": {"type": "object", "properties": {"tab": tab, "limit": {"type": "integer", "description": "Default 20."}}}
        },
        {
            "name": "terminal_command_output",
            "description": "Output of a command in a terminal tab (default: the last finished command).",
            "inputSchema": {"type": "object", "properties": {"tab": tab, "block": {"type": "integer", "description": "Block id from terminal_commands."}}}
        },
        {
            "name": "terminal_run",
            "description": "Run a shell command in a wicterm tab the user can watch (a dedicated tab is created the first time) and wait for it to finish. Returns the exit status and output. Long-running commands keep running after the timeout; read them later with terminal_read.",
            "inputSchema": {"type": "object", "properties": {
                "command": {"type": "string"},
                "cwd": {"type": "string", "description": "Working directory (default: your session's)."},
                "tab": {"type": "integer", "description": "Run in this existing tab instead."},
                "timeout_secs": {"type": "integer", "description": "How long to wait. Default 120, max 1800."}
            }, "required": ["command"]}
        },
        {
            "name": "run_list",
            "description": "The project's wicterm run configurations (.wicterm/run.toml and detected ones): name, command, environment (venv, uv, Docker…), dependencies, and whether each is running and in which tab. Also the Python environments.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "run_start",
            "description": "Run a configuration by name as the user's ▶ does: in its own tab, inside its environment (Docker included), with its env files, after starting its dependencies. If it is already running it is restarted. debug: true starts it under the debugger (🐞, Python only) with the user's breakpoints. Returns at once; read the output with run_output.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string", "description": "Configuration name from run_list."},
                "debug": {"type": "boolean", "description": "Start it under the debugger. Default false."}
            }, "required": ["name"]}
        },
        {
            "name": "run_stop",
            "description": "Stop a configuration (Ctrl-C) and the dependencies it started, as the user's ■ does. Its tab closes once it has exited.",
            "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}
        },
        {
            "name": "run_tests_results",
            "description": "Results of the tests shown in wicterm's tests view for a test configuration (pytest…), also while they run: passed / failed / skipped counts, whether it has finished, and each failure with its message and file:line.",
            "inputSchema": {"type": "object", "properties": {"name": {"type": "string", "description": "Test configuration name (default: the last tests run)."}}}
        },
        {
            "name": "run_output",
            "description": "The last lines of a configuration's run tab (its output so far), and whether it is still running.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"},
                "lines": {"type": "integer", "description": "Default 200, max 5000."},
                "wait_secs": {"type": "integer", "description": "Wait up to this long for the tab to open first (right after run_start). Default 5, max 60."}
            }, "required": ["name"]}
        },
        {
            "name": "terminal_send",
            "description": "Type raw text into a terminal tab without waiting (e.g. answers to a prompt, or \"\\u0003\" for Ctrl-C). Add \"\\r\" to press Enter.",
            "inputSchema": {"type": "object", "properties": {"tab": {"type": "integer"}, "text": {"type": "string"}}, "required": ["tab", "text"]}
        }
    ])
}

impl Server {
    fn write(&self, v: Value) {
        let mut out = self.out.lock().unwrap();
        let _ = writeln!(out, "{v}");
        let _ = out.flush();
    }

    fn reply(&self, id: &Value, result: Value) {
        self.write(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn call(&self, name: &str, a: &Value) -> anyhow::Result<String> {
        match name {
            "editor_state" | "editor_open" | "editor_read" | "editor_diagnostics" | "editor_propose_edit" => {
                let mut params = a.clone();
                if let Some(p) = a["path"].as_str() {
                    params["path"] = json!(absolute(p));
                }
                params["agent"] = json!(self.agent.lock().unwrap().clone());
                let method = name.trim_start_matches("editor_");
                let r = gui_request(method, params)?;
                Ok(match r {
                    Value::String(s) => s,
                    other => serde_json::to_string_pretty(&other)?,
                })
            }
            "run_list" | "run_start" | "run_stop" | "run_tests_results" => {
                let mut params = a.clone();
                params["cwd"] = json!(cwd());
                let r = gui_request(name, params)?;
                Ok(match r {
                    Value::String(s) => s,
                    other => serde_json::to_string_pretty(&other)?,
                })
            }
            "run_output" => {
                let mut params = a.clone();
                params["cwd"] = json!(cwd());
                let wait = Duration::from_secs(a["wait_secs"].as_u64().unwrap_or(5).min(60));
                let start = Instant::now();
                let st = loop {
                    let st = gui_request("run_tab", params.clone())?;
                    if st["tab"].as_u64().is_some() || start.elapsed() >= wait {
                        break st;
                    }
                    std::thread::sleep(Duration::from_millis(300));
                };
                let Some(tab) = st["tab"].as_u64() else {
                    anyhow::bail!("it has no run tab: not started (run_start), or stopped and closed");
                };
                let lines = a["lines"].as_u64().unwrap_or(200).min(5000) as u32;
                let mut c = client::connect_existing()?;
                let text = match daemon_req(&mut c, &ClientMsg::ReadTab { tab, lines })? {
                    ServerMsg::Clipboard(t) => tail(&t),
                    other => anyhow::bail!("unexpected reply {other:?}"),
                };
                let running = if st["running"].as_bool().unwrap_or(false) { "running" } else { "not running (exited or at the prompt)" };
                Ok(format!("[tab {tab}, {running}]\n{text}"))
            }
            "terminal_list" => self.terminal_list(),
            "terminal_read" => {
                let tab = self.pick_tab(a)?;
                let lines = a["lines"].as_u64().unwrap_or(200) as u32;
                let mut c = client::connect_existing()?;
                match daemon_req(&mut c, &ClientMsg::ReadTab { tab, lines })? {
                    ServerMsg::Clipboard(t) => Ok(tail(&t)),
                    other => anyhow::bail!("unexpected reply {other:?}"),
                }
            }
            "terminal_commands" => {
                let tab = self.pick_tab(a)?;
                let limit = a["limit"].as_u64().unwrap_or(20) as usize;
                let blocks = blocks(tab)?;
                let list: Vec<Value> = blocks.iter().rev().take(limit).map(block_json).collect();
                Ok(serde_json::to_string_pretty(&json!({"tab": tab, "commands": list}))?)
            }
            "terminal_command_output" => {
                let tab = self.pick_tab(a)?;
                let mut c = client::connect_existing()?;
                match daemon_req(&mut c, &ClientMsg::BlockOutput { tab, block: a["block"].as_u64() })? {
                    ServerMsg::Clipboard(t) => Ok(tail(&t)),
                    other => anyhow::bail!("unexpected reply {other:?}"),
                }
            }
            "terminal_run" => self.terminal_run(a),
            "terminal_send" => {
                let tab = a["tab"].as_u64().ok_or_else(|| anyhow::anyhow!("tab is required"))?;
                if Some(tab) == own_tab() {
                    anyhow::bail!("that is your own tab");
                }
                let text = a["text"].as_str().unwrap_or("");
                let mut c = client::connect_existing()?;
                c.send(&ClientMsg::Input { tab, data: text.as_bytes().to_vec() })?;
                Ok(format!("sent {} bytes to tab {tab}", text.len()))
            }
            other => anyhow::bail!("unknown tool {other}"),
        }
    }

    fn terminal_list(&self) -> anyhow::Result<String> {
        let mut c = client::connect_existing()?;
        let own = own_tab();
        let sessions: Vec<Value> = c
            .sessions()?
            .iter()
            .map(|s| {
                json!({
                    "session": s.name,
                    "id": s.id,
                    "yours": own.is_some_and(|t| s.tabs.iter().any(|x| x.id == t)),
                    "tabs": s.tabs.iter().map(|t| json!({
                        "id": t.id,
                        "title": t.title,
                        "cwd": t.cwd,
                        "process": t.process,
                        "active": Some(t.id) == s.active_tab,
                        "yours": Some(t.id) == own,
                        "agent_run_tab": Some(t.id) == *self.run_tab.lock().unwrap(),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        Ok(serde_json::to_string_pretty(&sessions)?)
    }

    /// The tab a terminal tool acts on: the one given, else the active tab of
    /// our session, else any other tab of it — never the agent's own tab.
    fn pick_tab(&self, a: &Value) -> anyhow::Result<TabId> {
        if let Some(t) = a["tab"].as_u64() {
            return Ok(t);
        }
        let mut c = client::connect_existing()?;
        let s = own_session(&mut c)?;
        let own = own_tab();
        s.active_tab
            .filter(|t| Some(*t) != own)
            .or_else(|| s.tabs.iter().map(|t| t.id).find(|t| Some(*t) != own))
            .ok_or_else(|| anyhow::anyhow!("no other tab in your session; pass `tab` (see terminal_list)"))
    }

    fn terminal_run(&self, a: &Value) -> anyhow::Result<String> {
        let command = a["command"].as_str().ok_or_else(|| anyhow::anyhow!("command is required"))?.trim().to_string();
        let timeout = Duration::from_secs(a["timeout_secs"].as_u64().unwrap_or(120).clamp(1, 1800));
        let cwd = a["cwd"].as_str().map(absolute);
        let mut c = client::connect_existing()?;
        let tab = match a["tab"].as_u64() {
            Some(t) if Some(t) == own_tab() => anyhow::bail!("that is your own tab; omit `tab` to use a separate one"),
            Some(t) => t,
            None => self.run_tab(&mut c, cwd.clone())?,
        };
        let before = blocks(tab)?.last().map(|b| b.id);
        let line = match &cwd {
            Some(d) => format!("cd {} && {command}\r", quote(d)),
            None => format!("{command}\r"),
        };
        c.send(&ClientMsg::Input { tab, data: line.into_bytes() })?;
        let start = Instant::now();
        let mut seen = false;
        loop {
            std::thread::sleep(Duration::from_millis(150));
            let list = blocks(tab)?;
            let new: Vec<&BlockInfo> = list.iter().filter(|b| before.is_none_or(|p| b.id > p)).collect();
            if let Some(b) = new.iter().rev().find(|b| b.exit.is_some()).filter(|_| new.iter().all(|b| b.exit.is_some())) {
                let out = match daemon_req(&mut c, &ClientMsg::BlockOutput { tab, block: Some(b.id) }) {
                    Ok(ServerMsg::Clipboard(t)) => tail(&t),
                    _ => String::new(),
                };
                return Ok(format!(
                    "exit status {} after {:.1}s in tab {tab}\n{}",
                    b.exit.unwrap_or(0),
                    b.duration_ms.unwrap_or(0) as f64 / 1000.0,
                    if out.is_empty() { "(no output)".to_string() } else { out }
                ));
            }
            seen |= !new.is_empty();
            // Without shell integration no blocks ever appear: return the screen.
            if !seen && start.elapsed() > Duration::from_secs(4) {
                let text = match daemon_req(&mut c, &ClientMsg::ReadTab { tab, lines: 200 })? {
                    ServerMsg::Clipboard(t) => tail(&t),
                    _ => String::new(),
                };
                return Ok(format!("sent to tab {tab} (no shell integration there, can't tell when it ends). Screen:\n{text}"));
            }
            if start.elapsed() > timeout {
                return Ok(format!(
                    "still running in tab {tab} after {}s; check later with terminal_read {{\"tab\": {tab}}} or stop it with terminal_send \"\\u0003\"",
                    timeout.as_secs()
                ));
            }
        }
    }

    /// Our dedicated tab: reused while it exists and is idle, else a new one.
    fn run_tab(&self, c: &mut client::Conn, cwd: Option<String>) -> anyhow::Result<TabId> {
        let sessions = c.sessions()?;
        if let Some(t) = *self.run_tab.lock().unwrap() {
            let exists = sessions.iter().flat_map(|s| &s.tabs).any(|x| x.id == t && !x.exited);
            let idle = blocks(t).map(|b| b.last().is_none_or(|b| b.exit.is_some())).unwrap_or(false);
            if exists && idle {
                return Ok(t);
            }
        }
        let s = own_session(c)?;
        let reply = daemon_req(c, &ClientMsg::NewTabIn { session: s.id, cwd: cwd.map(PathBuf::from) })?;
        let ServerMsg::TabCreated(t) = reply else { anyhow::bail!("unexpected reply {reply:?}") };
        *self.run_tab.lock().unwrap() = Some(t);
        // Give the shell a moment to print its prompt and load the integration.
        std::thread::sleep(Duration::from_millis(600));
        Ok(t)
    }
}

/// Request to the daemon, explaining what to do if it is too old to know it.
fn daemon_req(c: &mut client::Conn, msg: &ClientMsg) -> anyhow::Result<ServerMsg> {
    c.request(msg).map_err(|e| {
        let s = format!("{e:#}");
        if s.contains("fill whole buffer") || s.contains("early eof") || s.contains("unexpected end") || s.contains("Broken pipe") || s.contains("reset") {
            anyhow::anyhow!("the running wicterm daemon is older than this tool; the user must run `wicterm kill-server` (closes all sessions) and reopen wicterm")
        } else {
            e
        }
    })
}

fn blocks(tab: TabId) -> anyhow::Result<Vec<BlockInfo>> {
    let mut c = client::connect_existing()?;
    match daemon_req(&mut c, &ClientMsg::TabBlocks { tab })? {
        ServerMsg::Blocks { blocks, .. } => Ok(blocks),
        other => anyhow::bail!("unexpected reply {other:?}"),
    }
}

fn block_json(b: &BlockInfo) -> Value {
    json!({
        "block": b.id,
        "command": b.command,
        "cwd": b.cwd,
        "exit": b.exit,
        "running": b.exit.is_none(),
        "duration_ms": b.duration_ms,
    })
}

fn own_tab() -> Option<TabId> {
    std::env::var("WICTERM_TAB").ok()?.parse().ok()
}

fn own_session(c: &mut client::Conn) -> anyhow::Result<SessionInfo> {
    let list = c.sessions()?;
    if let Some(t) = own_tab() {
        if let Some(s) = list.iter().find(|s| s.tabs.iter().any(|x| x.id == t)) {
            return Ok(s.clone());
        }
    }
    if let Ok(name) = std::env::var("WICTERM_SESSION") {
        if let Some(s) = list.iter().find(|s| s.name == name) {
            return Ok(s.clone());
        }
    }
    // Not started from wicterm: the most recently used session.
    list.into_iter().next().ok_or_else(|| anyhow::anyhow!("wicterm has no sessions"))
}

/// This server's folder: the agent's project.
fn cwd() -> String {
    std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default()
}

fn tail(s: &str) -> String {
    if s.len() <= MAX_OUTPUT {
        return s.to_string();
    }
    let mut start = s.len() - MAX_OUTPUT;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("[… {} bytes cut …]\n{}", start, &s[start..])
}

fn absolute(p: &str) -> String {
    let p = Path::new(p);
    let p = if let Some(rest) = p.to_str().and_then(|s| s.strip_prefix("~/")) {
        dirs::home_dir().unwrap_or_default().join(rest)
    } else if p.is_relative() {
        std::env::current_dir().unwrap_or_default().join(p)
    } else {
        p.to_path_buf()
    };
    p.display().to_string()
}

fn quote(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+~".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

// ------------------------------------------------------------ the window

/// Send one request to the wicterm window that best matches this agent
/// (same session first, else the one focused most recently).
fn gui_request(method: &str, params: Value) -> anyhow::Result<Value> {
    let path = pick_window()?;
    let mut s = UnixStream::connect(&path)?;
    // A review waits for the user; everything else answers at once.
    let wait = if method == "propose_edit" { 30 * 60 } else { 20 };
    s.set_read_timeout(Some(Duration::from_secs(wait)))?;
    writeln!(s, "{}", json!({"method": method, "params": params}))?;
    let mut line = String::new();
    BufReader::new(&s).read_line(&mut line)?;
    if line.is_empty() {
        anyhow::bail!("the wicterm window closed before answering");
    }
    let v: Value = serde_json::from_str(&line)?;
    if let Some(e) = v["error"].as_str() {
        anyhow::bail!("{e}");
    }
    Ok(v["result"].clone())
}

fn pick_window() -> anyhow::Result<PathBuf> {
    let session = std::env::var("WICTERM_SESSION").ok();
    let mut best: Option<(bool, u64, PathBuf)> = None;
    let entries = std::fs::read_dir(sockets_dir()).map(|rd| rd.flatten().map(|e| e.path()).collect::<Vec<_>>()).unwrap_or_default();
    for p in entries {
        if p.extension().is_none_or(|e| e != "sock") {
            continue;
        }
        let info = (|| -> anyhow::Result<Value> {
            let mut s = UnixStream::connect(&p)?;
            s.set_read_timeout(Some(Duration::from_secs(3)))?;
            writeln!(s, "{}", json!({"method": "info", "params": {}}))?;
            let mut line = String::new();
            BufReader::new(&s).read_line(&mut line)?;
            Ok(serde_json::from_str::<Value>(&line)?["result"].clone())
        })();
        let Ok(info) = info else {
            // A window that crashed left its socket behind.
            if UnixStream::connect(&p).is_err() {
                let _ = std::fs::remove_file(&p);
            }
            continue;
        };
        let same = session.as_deref().is_some_and(|n| info["session"].as_str() == Some(n));
        let age = info["focus_age_ms"].as_u64().unwrap_or(u64::MAX);
        let better = match &best {
            None => true,
            Some((bs, ba, _)) => (same, std::cmp::Reverse(age)) > (*bs, std::cmp::Reverse(*ba)),
        };
        if better {
            best = Some((same, age, p));
        }
    }
    best.map(|b| b.2).ok_or_else(|| anyhow::anyhow!("no wicterm window is open (the editor and run tools need one)"))
}
