//! `wicterm agents [status|install|uninstall] [claude codex gemini opencode]`:
//! register `wicterm mcp` with coding agents.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const NAME: &str = "wicterm";
/// Environment the MCP server needs to know which tab the agent runs in.
const ENV: [&str; 3] = ["WICTERM_SESSION", "WICTERM_TAB", "WICTERM_RUNTIME_DIR"];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Agent {
    Claude,
    Codex,
    Gemini,
    Opencode,
}

const ALL: [Agent; 4] = [Agent::Claude, Agent::Codex, Agent::Gemini, Agent::Opencode];

/// Names `[ai] agent` accepts for a specific agent.
pub fn names() -> Vec<&'static str> {
    ALL.iter().map(|a| a.binary()).collect()
}

impl Agent {
    fn parse(s: &str) -> Option<Agent> {
        Some(match s.to_lowercase().as_str() {
            "claude" | "claude-code" | "claudecode" => Agent::Claude,
            "codex" => Agent::Codex,
            "gemini" | "gemini-cli" => Agent::Gemini,
            "opencode" => Agent::Opencode,
            _ => return None,
        })
    }

    fn label(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code",
            Agent::Codex => "Codex",
            Agent::Gemini => "Gemini CLI",
            Agent::Opencode => "opencode",
        }
    }

    fn binary(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Gemini => "gemini",
            Agent::Opencode => "opencode",
        }
    }

    fn config(self) -> PathBuf {
        let home = dirs::home_dir().unwrap_or_default();
        match self {
            Agent::Claude => home.join(".claude.json"),
            Agent::Codex => std::env::var("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|_| home.join(".codex")).join("config.toml"),
            Agent::Gemini => home.join(".gemini/settings.json"),
            Agent::Opencode => {
                let dir = std::env::var("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|_| home.join(".config")).join("opencode");
                let jsonc = dir.join("opencode.jsonc");
                if jsonc.exists() { jsonc } else { dir.join("opencode.json") }
            }
        }
    }

    /// Installed: its program is on PATH or it has a config already.
    fn present(self) -> bool {
        which(self.binary()).is_some() || self.config().exists()
    }
}

fn which(cmd: &str) -> Option<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::var("PATH").unwrap_or_default().split(':').map(PathBuf::from).collect();
    for extra in [".local/bin", ".opencode/bin", ".npm-global/bin", ".bun/bin", ".cargo/bin"] {
        dirs.push(home.join(extra));
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs.into_iter().map(|d| d.join(cmd)).find(|p| p.is_file())
}

fn exe() -> anyhow::Result<String> {
    let p = std::env::current_exe()?;
    Ok(std::fs::canonicalize(&p).unwrap_or(p).display().to_string())
}

pub fn cmd(args: &[String]) -> anyhow::Result<()> {
    let sub = args.first().map(String::as_str).unwrap_or("status");
    let names: Vec<Agent> = args.iter().skip(1).map(|a| Agent::parse(a).ok_or_else(|| anyhow::anyhow!("unknown agent '{a}' (claude, codex, gemini, opencode)"))).collect::<Result<_, _>>()?;
    match sub {
        "status" | "ls" | "list" => {
            for a in ALL {
                let state = if configured(a) {
                    "connected"
                } else if a.present() {
                    "installed, not connected (run `wicterm agents install`)"
                } else {
                    "not installed"
                };
                println!("{:<12} {state}", a.label());
            }
            println!("\nconfig: `wicterm mcp` ({})", exe()?);
            Ok(())
        }
        "install" | "add" => {
            let targets: Vec<Agent> = if names.is_empty() { ALL.into_iter().filter(|a| a.present()).collect() } else { names };
            if targets.is_empty() {
                println!("no supported agent found (claude, codex, gemini, opencode); name one explicitly to configure it anyway");
            }
            for a in targets {
                match install(a) {
                    Ok(how) => println!("✓ {:<12} {how}", a.label()),
                    Err(e) => println!("✗ {:<12} {e:#}", a.label()),
                }
            }
            println!("\nRestart running agents so they pick up the `wicterm` MCP server.");
            Ok(())
        }
        "uninstall" | "remove" => {
            let targets = if names.is_empty() { ALL.to_vec() } else { names };
            for a in targets {
                match uninstall(a) {
                    Ok(true) => println!("✓ {:<12} removed", a.label()),
                    Ok(false) => println!("· {:<12} was not configured", a.label()),
                    Err(e) => println!("✗ {:<12} {e:#}", a.label()),
                }
            }
            Ok(())
        }
        other => anyhow::bail!("usage: wicterm agents [status|install|uninstall] [claude codex gemini opencode] (got '{other}')"),
    }
}

fn read_json(path: &Path) -> anyhow::Result<Value> {
    match std::fs::read_to_string(path) {
        Ok(s) if s.trim().is_empty() => Ok(json!({})),
        Ok(s) => serde_json::from_str(&s).or_else(|_| serde_json::from_str(&strip_comments(&s))).map_err(|e| anyhow::anyhow!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e.into()),
    }
}

/// Remove // and /* */ comments outside strings (opencode.jsonc).
fn strip_comments(s: &str) -> String {
    let (mut out, mut chars, mut in_str) = (String::new(), s.chars().peekable(), false);
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            if c == '\\' {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_str = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut prev = ' ';
                for n in chars.by_ref() {
                    if prev == '*' && n == '/' {
                        break;
                    }
                    prev = n;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// Write a config file, keeping a backup of the previous version.
fn write_config(path: &Path, text: &str) -> anyhow::Result<()> {
    if path.exists() {
        let mut bak = path.as_os_str().to_owned();
        bak.push(".wicterm-backup");
        std::fs::copy(path, PathBuf::from(bak))?;
    } else if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("wicterm-tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn configured(a: Agent) -> bool {
    let path = a.config();
    match a {
        Agent::Codex => std::fs::read_to_string(&path).is_ok_and(|s| s.lines().any(|l| l.trim() == format!("[mcp_servers.{NAME}]"))),
        Agent::Claude => read_json(&path).is_ok_and(|v| v["mcpServers"][NAME].is_object()),
        Agent::Gemini => read_json(&path).is_ok_and(|v| v["mcpServers"][NAME].is_object()),
        Agent::Opencode => read_json(&path).is_ok_and(|v| v["mcp"][NAME].is_object()),
    }
}

fn install(a: Agent) -> anyhow::Result<String> {
    let exe = exe()?;
    let path = a.config();
    match a {
        Agent::Claude => {
            // Prefer the official CLI; it knows the file's other fields.
            if let Some(claude) = which("claude") {
                let _ = Command::new(&claude).args(["mcp", "remove", "--scope", "user", NAME]).output();
                let out = Command::new(&claude).args(["mcp", "add", "--scope", "user", NAME, "--", &exe, "mcp"]).output()?;
                if out.status.success() {
                    return Ok("added with `claude mcp add --scope user`".into());
                }
                anyhow::bail!("claude mcp add failed: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            let mut v = read_json(&path)?;
            v["mcpServers"][NAME] = json!({"type": "stdio", "command": exe, "args": ["mcp"], "env": {}});
            write_config(&path, &serde_json::to_string_pretty(&v)?)?;
            Ok(format!("added to {}", path.display()))
        }
        Agent::Codex => {
            let old = std::fs::read_to_string(&path).unwrap_or_default();
            let mut text = remove_toml_table(&old);
            if !text.is_empty() && !text.ends_with("\n\n") {
                text.push_str(if text.ends_with('\n') { "\n" } else { "\n\n" });
            }
            let env = ENV.iter().map(|e| format!("\"{e}\"")).collect::<Vec<_>>().join(", ");
            text.push_str(&format!(
                "[mcp_servers.{NAME}]\ncommand = {}\nargs = [\"mcp\"]\nenv_vars = [{env}]\n# Reviews wait for you to accept/reject in the editor.\ntool_timeout_sec = 1800\n",
                toml_str(&exe)
            ));
            write_config(&path, &text)?;
            Ok(format!("added to {}", path.display()))
        }
        Agent::Gemini => {
            let mut v = read_json(&path)?;
            v["mcpServers"][NAME] = json!({"command": exe, "args": ["mcp"], "timeout": 1_800_000});
            write_config(&path, &serde_json::to_string_pretty(&v)?)?;
            Ok(format!("added to {}", path.display()))
        }
        Agent::Opencode => {
            let mut v = read_json(&path)?;
            if v.get("$schema").is_none() && !path.exists() {
                v["$schema"] = json!("https://opencode.ai/config.json");
            }
            v["mcp"][NAME] = json!({"type": "local", "command": [exe, "mcp"], "enabled": true});
            write_config(&path, &serde_json::to_string_pretty(&v)?)?;
            Ok(format!("added to {}", path.display()))
        }
    }
}

fn uninstall(a: Agent) -> anyhow::Result<bool> {
    if !configured(a) {
        return Ok(false);
    }
    let path = a.config();
    match a {
        Agent::Claude => {
            if let Some(claude) = which("claude") {
                let out = Command::new(claude).args(["mcp", "remove", "--scope", "user", NAME]).output()?;
                return Ok(out.status.success());
            }
            let mut v = read_json(&path)?;
            v["mcpServers"].as_object_mut().map(|m| m.remove(NAME));
            write_config(&path, &serde_json::to_string_pretty(&v)?)?;
        }
        Agent::Codex => {
            let old = std::fs::read_to_string(&path)?;
            write_config(&path, &remove_toml_table(&old))?;
        }
        Agent::Gemini => {
            let mut v = read_json(&path)?;
            v["mcpServers"].as_object_mut().map(|m| m.remove(NAME));
            write_config(&path, &serde_json::to_string_pretty(&v)?)?;
        }
        Agent::Opencode => {
            let mut v = read_json(&path)?;
            v["mcp"].as_object_mut().map(|m| m.remove(NAME));
            write_config(&path, &serde_json::to_string_pretty(&v)?)?;
        }
    }
    Ok(true)
}

/// Drop `[mcp_servers.wicterm]` (and its sub-tables) from a TOML text, keeping
/// everything else exactly as written.
fn remove_toml_table(s: &str) -> String {
    let mut out = Vec::new();
    let mut skipping = false;
    for line in s.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            let name = t.trim_start_matches('[').trim_end_matches(']').trim();
            skipping = name == format!("mcp_servers.{NAME}") || name.starts_with(&format!("mcp_servers.{NAME}."));
        }
        if !skipping {
            out.push(line);
        }
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    let mut text = out.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    text
}

fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

// ------------------------------------------------------------ explainer

/// A coding agent run non-interactively to answer one prompt (the PR
/// review's "Explain" button).
#[derive(Clone, Debug)]
pub struct Explainer {
    pub label: String,
    program: PathBuf,
    args: Vec<String>,
    /// The prompt goes on stdin instead of as the last argument.
    stdin: bool,
    /// Codex: read the answer from `--output-last-message`.
    codex: bool,
}

/// The agent `[ai]` asks for, if it is installed; None turns "Explain" off.
pub fn explainer(cfg: &crate::config::AiConfig) -> Option<Explainer> {
    let custom = cfg.command.trim();
    if !custom.is_empty() {
        let label = custom.split_whitespace().next().unwrap_or("command").rsplit('/').next().unwrap_or("command").to_string();
        return Some(Explainer { label, program: "/bin/sh".into(), args: vec!["-c".into(), custom.to_string()], stdin: true, codex: false });
    }
    let want = cfg.agent.trim().to_lowercase();
    let candidates: Vec<Agent> = match want.as_str() {
        "none" | "off" | "false" | "" => return None,
        "auto" => ALL.to_vec(),
        other => vec![Agent::parse(other)?],
    };
    candidates.into_iter().find_map(|a| {
        let program = which(a.binary())?;
        let args: Vec<String> = match a {
            Agent::Claude => vec!["-p".into(), "--output-format".into(), "text".into()],
            Agent::Codex => vec!["exec".into(), "--skip-git-repo-check".into(), "--sandbox".into(), "read-only".into()],
            Agent::Gemini => vec!["-p".into()],
            Agent::Opencode => vec!["run".into()],
        };
        Some(Explainer { label: a.label().to_string(), program, args, stdin: false, codex: a == Agent::Codex })
    })
}

/// "Reply in …" for `[ai] language`.
pub fn language(cfg: &str) -> String {
    let cfg = cfg.trim();
    if !cfg.is_empty() && !cfg.eq_ignore_ascii_case("auto") {
        return cfg.to_string();
    }
    static SYS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SYS.get_or_init(|| {
        let out = Command::new("defaults").args(["read", "-g", "AppleLanguages"]).output().ok();
        let first = out
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .and_then(|s| s.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')).find(|t| t.len() >= 2).map(str::to_string))
            .or_else(|| std::env::var("LANG").ok().map(|l| l.split('.').next().unwrap_or("").to_string()))
            .filter(|s| !s.is_empty());
        match first {
            Some(code) => format!("the language with code \"{code}\""),
            None => "English".to_string(),
        }
    })
    .clone()
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if it.peek() == Some(&'[') {
                it.next();
                for d in it.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

impl Explainer {
    /// Ask `prompt` with `cwd` as the working folder. Gives up after `timeout`.
    pub fn run(&self, prompt: &str, cwd: &Path, timeout: std::time::Duration) -> Result<String, String> {
        use std::io::Write;
        use std::process::Stdio;
        let mut c = Command::new(&self.program);
        c.args(&self.args).current_dir(cwd);
        let last = std::env::temp_dir().join(format!("wicterm-explain-{}-{:x}.txt", std::process::id(), rand_id()));
        if self.codex {
            c.arg("--output-last-message").arg(&last);
        }
        if !self.stdin {
            c.arg(prompt);
        }
        // A GUI app does not get the shell's PATH; node-based CLIs need it.
        let home = dirs::home_dir().unwrap_or_default();
        let mut path = std::env::var("PATH").unwrap_or_default();
        for extra in [".local/bin", ".opencode/bin", ".npm-global/bin", ".bun/bin", ".cargo/bin", ".volta/bin"] {
            path.push(':');
            path.push_str(&home.join(extra).to_string_lossy());
        }
        path.push_str(":/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin");
        if let Some(dir) = self.program.parent() {
            path = format!("{}:{path}", dir.display());
        }
        c.env("PATH", path).env("NO_COLOR", "1").env("TERM", "dumb");
        c.stdin(if self.stdin { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| format!("{}: {e}", self.label))?;
        if self.stdin {
            // From a thread of its own: a long prompt fills the pipe while the
            // agent writes its answer, and the timeout below must still hold.
            if let Some(mut w) = child.stdin.take() {
                let prompt = prompt.to_string();
                std::thread::spawn(move || {
                    let _ = w.write_all(prompt.as_bytes());
                });
            }
        }
        let pid = child.id();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        let out = match rx.recv_timeout(timeout) {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => return Err(format!("{}: {e}", self.label)),
            Err(_) => {
                let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
                return Err(format!("{} did not answer within {}s", self.label, timeout.as_secs()));
            }
        };
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        if self.codex {
            if let Ok(t) = std::fs::read_to_string(&last) {
                if !t.trim().is_empty() {
                    text = t;
                }
            }
            let _ = std::fs::remove_file(&last);
        }
        let text = strip_ansi(&text).trim().to_string();
        if !out.status.success() || text.is_empty() {
            let err = strip_ansi(&String::from_utf8_lossy(&out.stderr));
            let err = err.lines().map(str::trim).filter(|l| !l.is_empty()).last().unwrap_or("no answer").to_string();
            return Err(format!("{}: {err}", self.label));
        }
        Ok(text)
    }
}

fn rand_id() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_table_replaced() {
        let s = "model = \"o3\"\n\n[mcp_servers.wicterm]\ncommand = \"x\"\n[mcp_servers.wicterm.env]\nA = \"1\"\n\n[mcp_servers.other]\ncommand = \"y\"\n";
        assert_eq!(remove_toml_table(s), "model = \"o3\"\n\n[mcp_servers.other]\ncommand = \"y\"\n");
    }

    #[test]
    fn jsonc_comments() {
        let v: Value = serde_json::from_str(&strip_comments("{\n // c\n \"a\": \"http://x\", /* b */ \"b\": 1\n}")).unwrap();
        assert_eq!(v["a"], "http://x");
        assert_eq!(v["b"], 1);
    }
}
