mod client;
mod config;
mod schemes;
mod daemon;
mod gui;
mod mcp;
mod agents;
mod icon;
mod update;
mod proto;
mod pty;
mod logbuf;

use proto::{ClientMsg, ServerMsg};

const USAGE: &str = "\
wicterm — GPU-accelerated terminal with persistent sessions

USAGE:
    wicterm                     open a window on the most recent session (or a new one)
    wicterm new [NAME]          open a window on a new session
    wicterm new -d [NAME]       create a session in the background (no window)
    wicterm attach NAME         open a window attached to NAME
    wicterm ls                  list sessions
    wicterm kill NAME           kill a session and all its tabs
    wicterm rename OLD NEW      rename a session
    wicterm send NAME TEXT      type TEXT into the session's active tab (\n = Enter)
    wicterm capture NAME        print the visible screen of the session's active tab
    wicterm history [N]         print the last N commands run in any session (default 50)
    wicterm daemon              run the session daemon in the foreground
    wicterm kill-server         stop the daemon (kills every session)
    wicterm agents [install|uninstall|status] [claude codex gemini opencode]
                                connect coding agents to the terminal and editor
    wicterm mcp                 MCP server the agents launch (not run by hand)
    wicterm update [--check]    install the latest release from GitHub (--check: only look)
    wicterm icon [list | NAME SIZE OUT.png]
                                list the app icons, or write one as PNG
    wicterm config [--init]     print the config path (--init writes an example)
    wicterm help                show this help
";

pub enum Target {
    Recent,
    New(Option<String>),
    Attach(String),
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // macOS passes -psn_* when launched from Finder on old systems.
    let args: Vec<String> = args.into_iter().filter(|a| !a.starts_with("-psn_")).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    let res = match cmd {
        "" => gui::run(Target::Recent),
        "new" | "n" if args.get(1).map(String::as_str) == Some("-d") => new_detached(args.get(2).cloned()),
        "new" | "n" => gui::run(Target::New(args.get(1).cloned())),
        "send" => match (args.get(1), args.get(2)) {
            (Some(n), Some(t)) => send_text(n, t),
            _ => Err(anyhow::anyhow!("usage: wicterm send NAME TEXT")),
        },
        "history" | "hist" => history(args.get(1).and_then(|n| n.parse().ok()).unwrap_or(50)),
        "capture" => match args.get(1) {
            Some(n) => capture(n),
            None => Err(anyhow::anyhow!("usage: wicterm capture NAME")),
        },
        "attach" | "a" => match args.get(1) {
            Some(n) => gui::run(Target::Attach(n.clone())),
            None => Err(anyhow::anyhow!("usage: wicterm attach NAME")),
        },
        "ls" | "list" | "sessions" => list(),
        "kill" | "kill-session" => match args.get(1) {
            Some(n) => kill(n),
            None => Err(anyhow::anyhow!("usage: wicterm kill NAME")),
        },
        "rename" => match (args.get(1), args.get(2)) {
            (Some(a), Some(b)) => rename(a, b),
            _ => Err(anyhow::anyhow!("usage: wicterm rename OLD NEW")),
        },
        "daemon" | "server" => daemon::run(true),
        "kill-server" => kill_server(),
        "mcp" => mcp::run(),
        "agents" => agents::cmd(&args[1..]),
        "icon" => icon::cli(&args[1..]),
        "update" => update::cli(&args[1..], &config::Config::load().updates.repo),
        "config" => config_cmd(args.get(1).map(String::as_str)),
        "help" | "-h" | "--help" => {
            print!("{USAGE}");
            Ok(())
        }
        "-V" | "--version" | "version" => {
            println!("wicterm {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => Err(anyhow::anyhow!("unknown command '{other}'\n\n{USAGE}")),
    };
    if let Err(e) = res {
        eprintln!("wicterm: {e:#}");
        std::process::exit(1);
    }
}

fn ago(ts: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(ts);
    let d = now.saturating_sub(ts);
    match d {
        0..=59 => format!("{d}s ago"),
        60..=3599 => format!("{}m ago", d / 60),
        3600..=86399 => format!("{}h ago", d / 3600),
        _ => format!("{}d ago", d / 86400),
    }
}

fn list() -> anyhow::Result<()> {
    let mut c = match client::connect_existing() {
        Ok(c) => c,
        Err(_) => {
            println!("no daemon running (no sessions)");
            return Ok(());
        }
    };
    let list = c.sessions()?;
    if list.is_empty() {
        println!("no sessions");
        return Ok(());
    }
    println!("{:<20} {:>4} {:>8} {:<10} ACTIVE TAB", "NAME", "TABS", "CLIENTS", "LAST USED");
    for s in list {
        let active = s
            .tabs
            .iter()
            .find(|t| Some(t.id) == s.active_tab)
            .map(|t| {
                let cwd = t.cwd.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
                format!("{} — {}", t.title, cwd)
            })
            .unwrap_or_default();
        println!(
            "{:<20} {:>4} {:>8} {:<10} {}",
            s.name,
            s.tabs.len(),
            if s.clients > 0 { format!("{} ●", s.clients) } else { "-".into() },
            ago(s.last_active),
            active
        );
    }
    Ok(())
}

fn kill(name: &str) -> anyhow::Result<()> {
    let mut c = client::connect_existing()?;
    let s = c.find(name)?;
    c.request(&ClientMsg::KillSession { session: s.id })?;
    println!("killed session '{}'", s.name);
    Ok(())
}

fn rename(old: &str, new: &str) -> anyhow::Result<()> {
    let mut c = client::connect_existing()?;
    let s = c.find(old)?;
    c.request(&ClientMsg::RenameSession { session: s.id, name: new.to_string() })?;
    println!("renamed '{}' -> '{new}'", s.name);
    Ok(())
}

fn new_detached(name: Option<String>) -> anyhow::Result<()> {
    let mut c = client::connect()?;
    let cwd = std::env::current_dir().ok();
    match c.request(&ClientMsg::CreateSession { name, cwd, attach: false })? {
        ServerMsg::Sessions(s) if !s.is_empty() => println!("created session '{}'", s[0].name),
        other => println!("unexpected reply: {other:?}"),
    }
    Ok(())
}

fn send_text(name: &str, text: &str) -> anyhow::Result<()> {
    let mut c = client::connect_existing()?;
    let s = c.find(name)?;
    let tab = s.active_tab.ok_or_else(|| anyhow::anyhow!("session has no tabs"))?;
    let data = text.replace("\\n", "\r").replace('\n', "\r").into_bytes();
    c.send(&ClientMsg::Input { tab, data })?;
    c.request(&ClientMsg::ListSessions)?; // round-trip so the input is flushed
    Ok(())
}

fn capture(name: &str) -> anyhow::Result<()> {
    let mut c = client::connect_existing()?;
    let s = c.find(name)?;
    c.send(&ClientMsg::Attach { session: s.id })?;
    loop {
        match c.recv()? {
            ServerMsg::Frame(f) => {
                for row in 0..f.rows as usize {
                    let line: String = f.cells[row * f.cols as usize..(row + 1) * f.cols as usize]
                        .iter()
                        .filter(|c| c.flags & proto::flags::WIDE_SPACER == 0)
                        .map(|c| c.c)
                        .collect();
                    println!("{}", line.trim_end());
                }
                break;
            }
            ServerMsg::Error(e) => anyhow::bail!(e),
            _ => {}
        }
    }
    c.send(&ClientMsg::Detach)?;
    Ok(())
}

fn history(n: usize) -> anyhow::Result<()> {
    let mut c = client::connect_existing()?;
    let ServerMsg::History(list) = c.request(&ClientMsg::History { limit: n })? else {
        anyhow::bail!("unexpected reply");
    };
    for e in list.iter().rev() {
        let status = match e.exit {
            Some(0) => "✓".to_string(),
            Some(code) => format!("✗{code}"),
            None => "·".into(),
        };
        let dur = e.duration_ms.map(|d| format!("{:.2}s", d as f64 / 1000.0)).unwrap_or_default();
        println!("{:<4} {:>8} {:<10} {:<12} {}", status, dur, ago(e.ts / 1000), e.session, e.command);
    }
    Ok(())
}

fn kill_server() -> anyhow::Result<()> {
    if let Ok(mut c) = client::connect_existing() {
        match c.request(&ClientMsg::Shutdown)? {
            ServerMsg::Ok => println!("daemon stopped"),
            other => println!("unexpected reply: {other:?}"),
        }
        return Ok(());
    }
    // A daemon from another wicterm version can't be asked to shut down, but it
    // still tells us its pid in the handshake: stop it with a signal.
    let Some(pid) = client::daemon_pid() else {
        anyhow::bail!("no daemon running");
    };
    let pid = pid as libc::pid_t;
    let alive = || unsafe { libc::kill(pid, 0) } == 0;
    unsafe { libc::kill(pid, libc::SIGTERM) };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while alive() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if alive() {
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    let _ = std::fs::remove_file(proto::socket_path());
    let _ = std::fs::remove_file(proto::runtime_dir().join("wicterm.pid"));
    println!("daemon stopped (older version, pid {pid})");
    Ok(())
}

fn config_cmd(arg: Option<&str>) -> anyhow::Result<()> {
    let path = config::Config::path();
    if arg == Some("--init") {
        if path.exists() {
            anyhow::bail!("{} already exists", path.display());
        }
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(&path, config::EXAMPLE)?;
        println!("wrote {}", path.display());
    } else {
        println!("{}", path.display());
        if let Err(e) = config::Config::try_load() {
            println!("error: {e:#}");
        }
    }
    Ok(())
}
