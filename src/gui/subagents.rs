//! Subagents of the coding agents running in wicterm tabs, shown in the
//! sidebar under the tab that started them.
//!
//! - Claude Code: `~/.claude/sessions/<pid>.json` names the session of each
//!   running claude process; its subagents are
//!   `~/.claude/projects/*/<session>/subagents/agent-*.meta.json`
//!   (`agentType`, `description`, `finished`) with the transcript next to it.
//! - opencode: subagents are child sessions (`parent_id`) of the newest
//!   session for the process's folder in `~/.local/share/opencode/opencode.db`
//!   (read with the system sqlite3, read-only).
//!
//! A process belongs to a tab through the `WICTERM_TAB` variable it
//! inherited from the tab's shell.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use serde_json::Value;
use winit::event_loop::EventLoopProxy;

use super::UserEvent;
use crate::proto::TabId;

#[derive(Debug, Clone, PartialEq)]
pub struct Sub {
    /// Stable key ("claude:<agent id>", "opencode:<session id>").
    pub id: String,
    /// The agent that runs it ("claude", "opencode"): picks the icon.
    pub agent: &'static str,
    /// Subagent type ("Explore", "general-purpose", "web-fetch"…).
    pub kind: String,
    pub description: String,
    pub running: bool,
    /// Markdown view of what it did, kept up to date while it runs.
    pub view: PathBuf,
}

pub type Subs = HashMap<TabId, Vec<Sub>>;

/// Where the views are written.
fn views_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("wicterm/subagents")
}

/// Subagents closed by hand (kept across restarts).
fn dismissed_file() -> PathBuf {
    crate::proto::runtime_dir().join("subagents-dismissed.json")
}

pub fn load_dismissed() -> HashSet<String> {
    std::fs::read(dismissed_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save_dismissed(d: &HashSet<String>) {
    if let Ok(b) = serde_json::to_vec(d) {
        let _ = std::fs::write(dismissed_file(), b);
    }
}

/// Poll in the background; sends `UserEvent::Subagents` when the set changes.
pub fn spawn(proxy: EventLoopProxy<UserEvent>) {
    std::thread::Builder::new()
        .name("subagents".into())
        .spawn(move || {
            let mut last = Subs::new();
            let mut rendered: HashMap<String, i64> = HashMap::new();
            let _ = std::fs::create_dir_all(views_dir());
            loop {
                let now = scan(&mut rendered);
                if now != last {
                    if proxy.send_event(UserEvent::Subagents(now.clone())).is_err() {
                        return;
                    }
                    last = now;
                }
                std::thread::sleep(Duration::from_millis(1200));
            }
        })
        .ok();
}

/// `rendered`: the source version each view was last written from.
fn scan(rendered: &mut HashMap<String, i64>) -> Subs {
    let mut out = Subs::new();
    if let Some(home) = dirs::home_dir() {
        claude(&home, &mut out, rendered);
        opencode(&home, &mut out, rendered);
    }
    for v in out.values_mut() {
        v.sort_by(|a, b| a.id.cmp(&b.id));
    }
    out
}

fn alive(pid: i32) -> bool {
    pid > 0 && unsafe { libc::kill(pid, 0) } == 0
}

fn mtime_ms(p: &Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn view_path(id: &str) -> PathBuf {
    let safe: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    views_dir().join(format!("{safe}.md"))
}

fn json(p: &Path) -> Option<Value> {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

fn claude(home: &Path, out: &mut Subs, rendered: &mut HashMap<String, i64>) {
    let Ok(rd) = std::fs::read_dir(home.join(".claude/sessions")) else { return };
    let projects = home.join(".claude/projects");
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(v) = json(&p) else { continue };
        let (Some(pid), Some(sid)) = (v["pid"].as_i64(), v["sessionId"].as_str()) else { continue };
        let pid = pid as i32;
        if !alive(pid) {
            continue;
        }
        let Some(tab) = proc_env(pid, "WICTERM_TAB").and_then(|s| s.parse::<TabId>().ok()) else { continue };
        // Only the subagents this run of claude started (not those of a resumed session).
        let started = v["startedAt"].as_i64().unwrap_or(0);
        let Ok(pd) = std::fs::read_dir(&projects) else { return };
        for proj in pd.flatten() {
            let dir = proj.path().join(sid).join("subagents");
            let Ok(sd) = std::fs::read_dir(&dir) else { continue };
            for f in sd.flatten() {
                let mp = f.path();
                let name = mp.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let Some(stem) = name.strip_suffix(".meta.json") else { continue };
                let transcript = dir.join(format!("{stem}.jsonl"));
                let changed = mtime_ms(&transcript).max(mtime_ms(&mp));
                if changed < started {
                    continue;
                }
                let Some(m) = json(&mp) else { continue };
                let id = format!("claude:{}", stem.trim_start_matches("agent-"));
                let sub = Sub {
                    view: view_path(&id),
                    id,
                    agent: "claude",
                    kind: m["agentType"].as_str().unwrap_or("agent").to_string(),
                    description: m["description"].as_str().unwrap_or("").to_string(),
                    running: !m["finished"].as_bool().unwrap_or(false),
                };
                if rendered.get(&sub.id) != Some(&changed) || !sub.view.exists() {
                    let model = m["model"].as_str().unwrap_or("");
                    let steps = claude_steps(&transcript);
                    if std::fs::write(&sub.view, render(&sub, "Claude Code", model, &steps)).is_ok() {
                        rendered.insert(sub.id.clone(), changed);
                    }
                }
                out.entry(tab).or_default().push(sub);
            }
        }
    }
}

/// What a subagent did, in order.
#[derive(Debug, PartialEq)]
enum Step {
    Prompt(String),
    Text(String),
    /// Name, its main argument, and what it gave back (empty until it answers).
    Tool(String, String, Output),
}

/// What a tool call gave back.
#[derive(Default, Clone, Debug, PartialEq)]
struct Output {
    text: String,
    error: bool,
}

/// The text of a tool result: a string or a list of text blocks.
fn result_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// The output of a step as a block in a terminal's letters: its first
/// lines, and how many more there are.
fn output_block(o: &Output) -> String {
    const LINES: usize = 12;
    let text = o.text.trim_end_matches('\n');
    if text.trim().is_empty() {
        return String::new();
    }
    let all: Vec<&str> = text.lines().collect();
    let mut md = String::new();
    if o.error {
        md.push_str("\n  **Error**\n");
    }
    md.push_str("\n  ```text\n");
    for l in all.iter().take(LINES) {
        md.push_str(&format!("  {}\n", clip(l, 200).replace("```", "` ` `")));
    }
    md.push_str("  ```\n");
    if all.len() > LINES {
        md.push_str(&format!("\n  _… {} líneas más_\n", all.len() - LINES));
    }
    md.push('\n');
    md
}

/// The most telling argument of a tool call, on one line.
fn tool_summary(input: &Value) -> String {
    for k in ["command", "file_path", "filePath", "pattern", "url", "query", "path", "code", "prompt", "description"] {
        if let Some(s) = input[k].as_str() {
            let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
            return clip(&one, 140);
        }
    }
    String::new()
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

fn claude_steps(transcript: &Path) -> Vec<Step> {
    let text = std::fs::read_to_string(transcript).unwrap_or_default();
    let mut steps = Vec::new();
    // Tool call id → its step, for the result that comes back later.
    let mut ids: HashMap<String, usize> = HashMap::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let role = v["type"].as_str().unwrap_or("");
        let content = &v["message"]["content"];
        match (role, content) {
            ("user", Value::String(s)) if steps.is_empty() => steps.push(Step::Prompt(s.clone())),
            ("user", Value::Array(blocks)) if steps.is_empty() => {
                let t: Vec<&str> = blocks.iter().filter_map(|b| b["text"].as_str()).collect();
                if !t.is_empty() {
                    steps.push(Step::Prompt(t.join("\n\n")));
                }
            }
            // Tool results come back in a user message: each to its call.
            ("user", Value::Array(blocks)) => {
                for b in blocks.iter().filter(|b| b["type"] == "tool_result") {
                    let Some(&i) = b["tool_use_id"].as_str().and_then(|id| ids.get(id)) else { continue };
                    if let Some(Step::Tool(_, _, out)) = steps.get_mut(i) {
                        *out = Output { text: result_text(&b["content"]), error: b["is_error"] == true };
                    }
                }
            }
            ("assistant", Value::Array(blocks)) => {
                for b in blocks {
                    match b["type"].as_str() {
                        Some("text") => {
                            if let Some(t) = b["text"].as_str().filter(|t| !t.trim().is_empty()) {
                                steps.push(Step::Text(t.trim().to_string()));
                            }
                        }
                        // The answer handed back to the parent agent.
                        Some("tool_use") if b["name"] == "SubagentHandback" => {
                            if let Some(t) = b["input"]["message"].as_str().filter(|t| !t.trim().is_empty()) {
                                steps.push(Step::Text(t.trim().to_string()));
                            }
                        }
                        Some("tool_use") => {
                            if let Some(id) = b["id"].as_str() {
                                ids.insert(id.to_string(), steps.len());
                            }
                            steps.push(Step::Tool(b["name"].as_str().unwrap_or("tool").to_string(), tool_summary(&b["input"]), Output::default()));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    steps
}

/// The markdown view: the task, each step and, once it finished, the result.
fn render(sub: &Sub, agent: &str, model: &str, steps: &[Step]) -> String {
    let mut md = String::new();
    let title = if sub.description.is_empty() { sub.kind.clone() } else { format!("{} · {}", sub.kind, sub.description) };
    md.push_str(&format!("# {title}\n\n"));
    let tools = steps.iter().filter(|s| matches!(s, Step::Tool(..))).count();
    let mut meta = vec![if sub.running { "**Trabajando…**".to_string() } else { "**Terminado**".to_string() }, agent.to_string()];
    if !model.is_empty() {
        meta.push(format!("`{model}`"));
    }
    meta.push(format!("{tools} herramientas"));
    md.push_str(&meta.join(" · "));
    md.push_str("\n\n");
    if let Some(Step::Prompt(p)) = steps.first() {
        md.push_str("## Encargo\n\n");
        for l in p.lines() {
            md.push_str(&format!("> {l}\n"));
        }
        md.push('\n');
    }
    // The last text of a finished subagent is its answer.
    let last_text = if sub.running { None } else { steps.iter().rposition(|s| matches!(s, Step::Text(_))) };
    let body: Vec<(usize, &Step)> = steps.iter().enumerate().filter(|(i, s)| !matches!(s, Step::Prompt(_)) && Some(*i) != last_text).collect();
    if !body.is_empty() {
        md.push_str("## Pasos\n\n");
        for (_, s) in body {
            match s {
                Step::Tool(name, arg, out) => {
                    if arg.is_empty() {
                        md.push_str(&format!("- **{name}**\n"));
                    } else {
                        md.push_str(&format!("- **{name}** `{}`\n", arg.replace('`', "'")));
                    }
                    md.push_str(&output_block(out));
                }
                Step::Text(t) => md.push_str(&format!("- {}\n", clip(&t.replace('\n', " "), 400))),
                Step::Prompt(_) => {}
            }
        }
        md.push('\n');
    }
    match last_text.map(|i| &steps[i]) {
        Some(Step::Text(t)) => md.push_str(&format!("## Resultado\n\n{t}\n")),
        _ if sub.running => md.push_str("_Trabajando…_\n"),
        _ => {}
    }
    md
}

fn opencode(home: &Path, out: &mut Subs, rendered: &mut HashMap<String, i64>) {
    let db = home.join(".local/share/opencode/opencode.db");
    if !db.exists() {
        return;
    }
    for pid in pids_named("opencode") {
        let Some(tab) = proc_env(pid, "WICTERM_TAB").and_then(|s| s.parse::<TabId>().ok()) else { continue };
        let Some(cwd) = proc_cwd(pid) else { continue };
        let dir = cwd.display().to_string().replace('\'', "''");
        let started = proc_start_ms(pid);
        let sql = format!(
            "select id, coalesce(agent,'') as agent, coalesce(title,'') as title, coalesce(model,'') as model, time_updated as updated, \
             (time_busy is not null and (time_idle is null or time_idle < time_busy)) as running \
             from session_v2 where parent_id = (select id from session_v2 where parent_id is null \
             and directory = '{dir}' order by time_updated desc limit 1) and time_created >= {started}"
        );
        for row in sqlite_json(&db, &sql) {
            let Some(sid) = row["id"].as_str() else { continue };
            let id = format!("opencode:{sid}");
            let sub = Sub {
                view: view_path(&id),
                id,
                agent: "opencode",
                kind: row["agent"].as_str().filter(|s| !s.is_empty()).unwrap_or("subagent").to_string(),
                description: row["title"].as_str().unwrap_or("").to_string(),
                running: row["running"].as_i64() == Some(1),
            };
            let updated = row["updated"].as_i64().unwrap_or(0);
            if rendered.get(&sub.id) != Some(&updated) || !sub.view.exists() {
                let model = serde_json::from_str::<Value>(row["model"].as_str().unwrap_or("")).ok().and_then(|m| m["id"].as_str().map(String::from)).unwrap_or_default();
                let steps = opencode_steps(&db, sid);
                if std::fs::write(&sub.view, render(&sub, "opencode", &model, &steps)).is_ok() {
                    rendered.insert(sub.id.clone(), updated);
                }
            }
            out.entry(tab).or_default().push(sub);
        }
    }
}

fn sqlite_json(db: &Path, sql: &str) -> Vec<Value> {
    Command::new("sqlite3")
        .arg("-readonly")
        .arg("-json")
        .arg(db)
        .arg(sql)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice::<Vec<Value>>(&o.stdout).ok())
        .unwrap_or_default()
}

fn opencode_steps(db: &Path, sid: &str) -> Vec<Step> {
    let sid = sid.replace('\'', "''");
    let mut steps = Vec::new();
    if let Some(u) = sqlite_json(db, &format!("select data from session_message where session_id = '{sid}' and type = 'user' order by seq limit 1")).first() {
        if let Some(t) = serde_json::from_str::<Value>(u["data"].as_str().unwrap_or("")).ok().and_then(|d| d["text"].as_str().map(String::from)) {
            steps.push(Step::Prompt(t));
        }
    }
    for row in sqlite_json(db, &format!("select data from session_part where session_id = '{sid}' order by time_created, ordinal")) {
        let Ok(d) = serde_json::from_str::<Value>(row["data"].as_str().unwrap_or("")) else { continue };
        match d["type"].as_str() {
            Some("text") => {
                if let Some(t) = d["text"].as_str().filter(|t| !t.trim().is_empty()) {
                    steps.push(Step::Text(t.trim().to_string()));
                }
            }
            Some("tool") => {
                let st = &d["state"];
                let out = Output { text: st["output"].as_str().or(st["error"].as_str()).unwrap_or("").to_string(), error: st["status"] == "error" };
                steps.push(Step::Tool(d["name"].as_str().unwrap_or("tool").to_string(), tool_summary(&st["input"]), out));
            }
            _ => {}
        }
    }
    steps
}

fn proc_start_ms(pid: i32) -> i64 {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    let r = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size) };
    if r != size {
        return 0;
    }
    info.pbi_start_tvsec as i64 * 1000 + info.pbi_start_tvusec as i64 / 1000
}

/// One environment variable of another process of this user (KERN_PROCARGS2).
fn proc_env(pid: i32, key: &str) -> Option<String> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    unsafe {
        if libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) != 0 || size == 0 {
            return None;
        }
    }
    let mut buf = vec![0u8; size];
    unsafe {
        if libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) != 0 {
            return None;
        }
    }
    buf.truncate(size);
    env_from_procargs(&buf, key)
}

/// Layout: argc (i32), exec path, NULs, argc argument strings, then the
/// environment strings, each NUL-terminated.
fn env_from_procargs(buf: &[u8], key: &str) -> Option<String> {
    let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?) as usize;
    let mut i = 4;
    // exec path
    while i < buf.len() && buf[i] != 0 {
        i += 1;
    }
    while i < buf.len() && buf[i] == 0 {
        i += 1;
    }
    let mut strings = buf[i..].split(|&b| b == 0);
    for _ in 0..argc {
        strings.next()?;
    }
    let prefix = format!("{key}=");
    for s in strings {
        if s.is_empty() {
            break;
        }
        if let Some(v) = s.strip_prefix(prefix.as_bytes()) {
            return Some(String::from_utf8_lossy(v).into_owned());
        }
    }
    None
}

fn proc_cwd(pid: i32) -> Option<PathBuf> {
    unsafe {
        let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as i32;
        if libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&mut info as *mut libc::proc_vnodepathinfo).cast(), size) != size {
            return None;
        }
        let p = std::ffi::CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast());
        Some(PathBuf::from(p.to_string_lossy().into_owned()))
    }
}

/// Pids of this user's processes with the given name.
fn pids_named(name: &str) -> Vec<i32> {
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return Vec::new();
    }
    let mut pids = vec![0i32; n as usize + 32];
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * 4) as i32) };
    pids.truncate(n.max(0) as usize);
    let uid = unsafe { libc::getuid() };
    pids.into_iter()
        .filter(|&pid| {
            let mut buf = [0u8; 64];
            let len = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
            len > 0 && &buf[..len as usize] == name.as_bytes() && {
                let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
                let size = std::mem::size_of::<libc::proc_bsdshortinfo>() as i32;
                let r = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDT_SHORTBSDINFO, 0, (&mut info as *mut libc::proc_bsdshortinfo).cast(), size) };
                r == size && info.pbsi_uid == uid
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_env_from_procargs_layout() {
        let mut b = 2i32.to_ne_bytes().to_vec();
        b.extend_from_slice(b"/bin/claude\0\0\0claude\0--resume\0HOME=/u\0WICTERM_TAB=17\0\0");
        assert_eq!(env_from_procargs(&b, "WICTERM_TAB").as_deref(), Some("17"));
        assert_eq!(env_from_procargs(&b, "HOME").as_deref(), Some("/u"));
        assert_eq!(env_from_procargs(&b, "--resume"), None);
    }

    /// Results come back in a later user message, matched by the call's id.
    #[test]
    fn claude_steps_carry_tool_output() {
        let lines = [
            r#"{"type":"user","message":{"content":"List the files"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.rs\nb.rs"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"/x"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","is_error":true,"content":[{"type":"text","text":"no such file"}]}]}}"#,
        ];
        let p = std::env::temp_dir().join(format!("wicterm-sub-{}.jsonl", std::process::id()));
        std::fs::write(&p, lines.join("\n")).unwrap();
        let steps = claude_steps(&p);
        let _ = std::fs::remove_file(&p);
        assert_eq!(steps[1], Step::Tool("Bash".into(), "ls".into(), Output { text: "a.rs\nb.rs".into(), error: false }));
        assert_eq!(steps[2], Step::Tool("Read".into(), "/x".into(), Output { text: "no such file".into(), error: true }));
        let many = Output { text: (0..20).map(|i| format!("line {i}\n")).collect(), error: false };
        let block = output_block(&many);
        assert!(block.contains("line 11") && !block.contains("line 12") && block.contains("8 líneas más"), "{block}");
    }

    #[test]
    fn view_shows_task_steps_and_result() {
        let sub = Sub { id: "claude:x".into(), agent: "claude", kind: "Explore".into(), description: "Find TODOs".into(), running: false, view: PathBuf::new() };
        let steps = vec![
            Step::Prompt("Find all TODO comments".into()),
            Step::Tool("Grep".into(), "TODO|FIXME".into(), Output { text: "a.rs:3: // TODO\n".into(), error: false }),
            Step::Text("None found.".into()),
        ];
        let md = render(&sub, "Claude Code", "m", &steps);
        assert!(md.starts_with("# Explore · Find TODOs"));
        assert!(md.contains("> Find all TODO comments"));
        assert!(md.contains("- **Grep** `TODO|FIXME`"));
        assert!(md.contains("```text\n  a.rs:3: // TODO\n  ```"), "{md}");
        assert!(md.contains("## Resultado\n\nNone found."));
        let running = Sub { running: true, ..sub };
        assert!(render(&running, "Claude Code", "", &steps).contains("- None found."));
    }

    #[test]
    fn own_process_env_is_readable() {
        // PATH or HOME was in the environment when the test binary started.
        let pid = std::process::id() as i32;
        assert!(proc_env(pid, "PATH").is_some() || proc_env(pid, "HOME").is_some());
    }
}


