//! Dependencies between run configurations, PyCharm style: `depends_on =
//! ["DB"]` in a `[[run]]` of `.wicterm/run.toml` starts DB (and what DB
//! depends on) before the configuration, each in a terminal of its own
//! listed under the run's tab in the sidebar.
//!
//! - ▶ starts the dependencies not running yet, one after the other, in
//!   dependency order; one with `ready = "port:5432"` (or `"5s"`) holds the
//!   next until its port accepts connections (or that time has passed).
//!   Then the configuration runs as without dependencies.
//! - ▶ again (rerun) restarts the configuration only: running dependencies
//!   are left alone.
//! - ■ stops them all (Ctrl-C) and closes their terminals once they have
//!   exited, like the run's own. Closing the run's tab stops them too.

use super::run::{RunConfig, command_line};
use super::*;
use std::collections::VecDeque;
use std::net::{SocketAddr, TcpStream};

/// How long a dependency may take to be ready before the next starts anyway.
const READY_TIMEOUT: Duration = Duration::from_secs(120);
/// How often a port is tried while waiting.
const PORT_POLL: Duration = Duration::from_millis(400);
/// A new tab's shell gets this long to start before we type into it.
const NEW_TAB_DELAY: Duration = Duration::from_millis(300);
/// After ■, how long a dependency may take to exit before its tab is closed anyway.
const STOP_GRACE: Duration = Duration::from_secs(12);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ready {
    /// Accepts TCP connections on localhost at this port.
    Port(u16),
    /// After this long.
    After(Duration),
}

/// "port:5432", ":5432", "5s", "1.5s", "500ms", "3" (seconds).
pub fn parse_ready(s: &str) -> Option<Ready> {
    let s = s.trim();
    if let Some(p) = s.strip_prefix("port:").or_else(|| s.strip_prefix(':')) {
        return p.trim().parse().ok().filter(|&p| p > 0).map(Ready::Port);
    }
    let secs: f64 = if let Some(ms) = s.strip_suffix("ms") {
        ms.trim().parse::<f64>().ok()? / 1000.0
    } else {
        s.strip_suffix('s').unwrap_or(s).trim().parse().ok()?
    };
    (0.0..=3600.0).contains(&secs).then(|| Ready::After(Duration::from_secs_f64(secs)))
}

/// The configurations `name` depends on, directly or not, in the order to
/// start them (each after what it depends on). `configs`: (name, depends_on).
pub fn dependency_order(name: &str, configs: &[(String, Vec<String>)]) -> Result<Vec<String>, String> {
    fn visit(
        n: &str,
        configs: &[(String, Vec<String>)],
        path: &mut Vec<String>,
        out: &mut Vec<String>,
    ) -> Result<(), String> {
        if out.iter().any(|o| o == n) {
            return Ok(());
        }
        if let Some(i) = path.iter().position(|p| p == n) {
            let mut cycle = path[i..].to_vec();
            cycle.push(n.to_string());
            return Err(format!("dependency cycle: {}", cycle.join(" → ")));
        }
        let Some((_, deps)) = configs.iter().find(|(c, _)| c == n) else {
            let by = path.last().map(|p| format!(" (needed by “{p}”)")).unwrap_or_default();
            return Err(format!("no configuration named “{n}”{by}"));
        };
        path.push(n.to_string());
        for d in deps {
            visit(d, configs, path, out)?;
        }
        path.pop();
        out.push(n.to_string());
        Ok(())
    }
    let mut out = Vec::new();
    visit(name, configs, &mut Vec::new(), &mut out)?;
    out.pop(); // `name` itself
    Ok(out)
}

/// A dependency running in its own tab.
pub struct Dep {
    pub name: String,
    pub tab: TabId,
    /// The run tab it was listed under (told to the daemon).
    parent: Option<TabId>,
    /// The configuration (id) that started it: its run tab is the parent,
    /// and its ■ stops it.
    owner: String,
}

/// Containers running with this `docker ps` filter (`name=^db$`, `publish=5432`).
fn docker_ps(filter: &str) -> Vec<String> {
    let out = std::process::Command::new("docker")
        .env("PATH", super::lsp::login_path())
        .args(["ps", "--filter", filter, "--format", "{{.Names}}"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(),
        _ => Vec::new(),
    }
}

/// `--name X` of a `docker run` command.
fn container_name(cmd: &str) -> Option<String> {
    if !cmd.contains("docker run") {
        return None;
    }
    let ws: Vec<&str> = cmd.split_whitespace().collect();
    ws.iter().enumerate().find_map(|(i, w)| match w.strip_prefix("--name=") {
        Some(n) => Some(n.to_string()),
        None if *w == "--name" => ws.get(i + 1).map(|n| n.to_string()),
        None => None,
    })
}

fn port_open(p: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], p)), Duration::from_millis(150)).is_ok()
}

/// A dependency that runs already (its container, or something on its
/// port): what to type instead of starting it again, and what to tell.
/// Its container's logs are followed; ■ stops following, not the container.
fn already_running(name: &str, cmd: &str, ready: Option<Ready>) -> Option<(String, String)> {
    let port = match ready {
        Some(Ready::Port(p)) => Some(p),
        _ => None,
    };
    let named = container_name(cmd).filter(|n| docker_ps(&format!("name=^{n}$")).iter().any(|x| x == n));
    let open = port.is_some_and(port_open);
    if named.is_none() && !open {
        return None;
    }
    let container = named.or_else(|| port.and_then(|p| docker_ps(&format!("publish={p}")).into_iter().next()));
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    Some(match container {
        Some(c) => (
            format!("echo {} && docker logs -f --tail 50 {}", q(&format!("{name} is running already (container {c}): following its logs")), q(&c)),
            format!("{name} is running already ({c}): showing its logs"),
        ),
        None => {
            let p = port.unwrap_or_default();
            (
                format!("echo {}", q(&format!("{name}: port {p} is in use already; using what runs there"))),
                format!("{name}: port {p} in use already, using it"),
            )
        }
    })
}

/// Starting the dependencies of a run, then the run.
struct Chain {
    main: RunConfig,
    line: String,
    what: String,
    queue: VecDeque<String>,
    step: Step,
}

enum Step {
    /// Start the next one in the queue.
    Next,
    /// A tab was asked for; it is the one not in `known`.
    Opening { name: String, line: String, ready: Option<Ready>, known: Vec<TabId>, deadline: Instant },
    /// Type the command when the shell has had time to start.
    Typing { name: String, line: String, ready: Option<Ready>, tab: TabId, at: Instant },
    /// Wait until it is ready.
    Waiting { name: String, ready: Ready, started: Instant, next_try: Instant },
}

#[derive(Default)]
pub struct Deps {
    pub running: Vec<Dep>,
    /// Dependencies whose command has ended (it failed, or only said that
    /// it was up already): their tab stays, to be read, until ■ closes it.
    ended: Vec<Dep>,
    chain: Option<Chain>,
    /// Stopped dependency tabs to close once their command has exited (or at the deadline).
    closing: Vec<(TabId, Instant)>,
}

impl App {
    /// Something runs in `tab` (a command the shell started, or a program
    /// other than the shell in front).
    fn dep_busy(&self, tab: TabId) -> bool {
        let Some(t) = self.session.as_ref().and_then(|s| s.tabs.iter().find(|x| x.id == tab && !x.exited)) else {
            return false;
        };
        let block = self.shell_block(tab).is_some_and(|b| b.exit.is_none() && b.duration_ms.is_none());
        block || t.process.as_deref().is_some_and(|p| !icons::is_shell(p.trim_start_matches('-')))
    }

    fn tab_exists(&self, tab: TabId) -> bool {
        self.session.as_ref().is_some_and(|s| s.tabs.iter().any(|x| x.id == tab && !x.exited))
    }

    /// Run `c` (its command line `line`) after its dependencies. Returns
    /// false when it has none (the caller runs it straight away).
    pub(super) fn deps_start(&mut self, c: &RunConfig, line: &str, what: &str) -> bool {
        if c.depends_on.is_empty() && c.compound.is_empty() {
            return false;
        }
        // A compound's parts come after its dependencies, each after its own.
        let configs: Vec<(String, Vec<String>)> = self
            .run
            .configs
            .iter()
            .map(|x| (x.name.clone(), x.depends_on.iter().chain(&x.compound).cloned().collect()))
            .collect();
        let order = match dependency_order(&c.name, &configs) {
            Ok(o) => o,
            Err(msg) => {
                self.toast(format!("{}: {msg}", c.name));
                self.deps.chain = None;
                return true;
            }
        };
        // Dependencies whose command has ended are started again; their old
        // tab is closed with the rest on ■.
        let alive: Vec<bool> = self.deps.running.iter().map(|d| self.dep_busy(d.tab)).collect();
        let (up, ended): (Vec<(Dep, bool)>, Vec<(Dep, bool)>) =
            std::mem::take(&mut self.deps.running).into_iter().zip(alive).partition(|(_, a)| *a);
        self.deps.running = up.into_iter().map(|(d, _)| d).collect();
        self.deps.ended.extend(ended.into_iter().map(|(d, _)| d));
        let queue: VecDeque<String> =
            order.into_iter().filter(|n| !self.deps.running.iter().any(|d| &d.name == n)).collect();
        if !queue.is_empty() {
            let names: Vec<&str> = queue.iter().map(String::as_str).collect();
            self.toast(format!("{what}: {} (starting {} first)", c.name, names.join(", ")));
        }
        self.deps.chain = Some(Chain { main: c.clone(), line: line.to_string(), what: what.to_string(), queue, step: Step::Next });
        if self.terminal_hidden && !self.files.is_empty() {
            self.toggle_terminal();
        }
        self.deps_advance();
        true
    }

    /// ■: stop what `owner` (a configuration id; None: every one) started,
    /// and its start if it is still going.
    pub(super) fn deps_stop(&mut self, owner: Option<&str>) -> bool {
        let mine = |o: &str| owner.is_none_or(|w| w == o);
        let mut had = false;
        if self.deps.chain.as_ref().is_some_and(|c| mine(&c.main.id)) {
            self.deps.chain = None;
            had = true;
        }
        let (stop, keep): (Vec<Dep>, Vec<Dep>) = std::mem::take(&mut self.deps.running).into_iter().partition(|d| mine(&d.owner));
        self.deps.running = keep;
        let (ended, keep): (Vec<Dep>, Vec<Dep>) = std::mem::take(&mut self.deps.ended).into_iter().partition(|d| mine(&d.owner));
        self.deps.ended = keep;
        for d in ended {
            if self.tab_exists(d.tab) {
                had = true;
                self.deps.closing.push((d.tab, Instant::now()));
            }
        }
        for d in stop {
            had = true;
            if self.tab_exists(d.tab) {
                self.send(ClientMsg::Input { tab: d.tab, data: b"\x03".to_vec() });
                self.deps.closing.push((d.tab, Instant::now() + STOP_GRACE));
            }
        }
        had
    }

    /// `owner` (a configuration id) is starting, or has terminals running.
    pub(super) fn deps_active(&self, owner: &str) -> bool {
        self.deps.chain.as_ref().is_some_and(|c| c.main.id == owner) || self.deps.running.iter().any(|d| d.owner == owner)
    }

    /// A tab showed up: if a dependency asked for it, it is its tab.
    pub(super) fn deps_session_update(&mut self) {
        if let Some(Chain { step: Step::Opening { known, .. }, .. }) = &self.deps.chain {
            let new = self.session.as_ref().and_then(|s| s.tabs.iter().map(|t| t.id).find(|t| !known.contains(t)));
            if let Some(tab) = new
                && let Some(ch) = &mut self.deps.chain
                && let Step::Opening { name, line, ready, .. } = std::mem::replace(&mut ch.step, Step::Next)
            {
                ch.step = Step::Typing { name, line, ready, tab, at: Instant::now() + NEW_TAB_DELAY };
            }
        }
        // The run's tab closed: its dependencies go too.
        // Its run tab closed: what that configuration started stops too.
        let mut orphans: Vec<String> = self
            .deps
            .running
            .iter()
            .chain(&self.deps.ended)
            .filter(|d| d.parent.is_some_and(|p| !self.tab_exists(p)))
            .filter(|d| self.deps.chain.as_ref().is_none_or(|c| c.main.id != d.owner))
            .map(|d| d.owner.clone())
            .collect();
        orphans.dedup();
        for o in orphans {
            self.deps_stop(Some(&o));
        }
        self.deps.running.retain(|d| self.session.as_ref().is_some_and(|s| s.tabs.iter().any(|t| t.id == d.tab)));
        self.deps.ended.retain(|d| self.session.as_ref().is_some_and(|s| s.tabs.iter().any(|t| t.id == d.tab)));
    }

    /// Move the chain on as far as it goes now. Returns when to look again.
    fn deps_advance(&mut self) -> Option<Instant> {
        loop {
            let ch = self.deps.chain.as_mut()?;
            let now = Instant::now();
            match &mut ch.step {
                Step::Next => {
                    let Some(name) = ch.queue.pop_front() else {
                        // All up: run the configuration itself.
                        let ch = self.deps.chain.take()?;
                        self.run_line_now(&ch.main, ch.line, &ch.what);
                        return None;
                    };
                    let Some(c) = self.run.configs.iter().find(|x| x.name == name).cloned() else {
                        self.toast(format!("no configuration named “{name}”"));
                        self.deps.chain = None;
                        return None;
                    };
                    // A compound inside: its parts are in the queue already.
                    if c.command.trim().is_empty() {
                        continue;
                    }
                    let env = c.environment.as_ref().and_then(|n| self.run.envs.iter().find(|e| &e.name == n)).or(self.run_env());
                    let mut line = command_line(&c, env);
                    let ready = c.ready.as_deref().and_then(parse_ready);
                    // Up already (a container left from before, another stack):
                    // show it instead of failing with "port is already allocated".
                    if let Some((instead, msg)) = already_running(&name, &c.command, ready) {
                        line = instead;
                        self.toast(msg);
                    }
                    let known = self.session.as_ref().map(|s| s.tabs.iter().map(|t| t.id).collect()).unwrap_or_default();
                    self.send(ClientMsg::NewTab { cwd: Some(c.cwd.clone()) });
                    let ch = self.deps.chain.as_mut()?;
                    ch.step = Step::Opening { name, line, ready, known, deadline: now + Duration::from_secs(10) };
                }
                Step::Opening { name, deadline, .. } => {
                    if now < *deadline {
                        return Some(*deadline);
                    }
                    let msg = format!("{}: no terminal opened for “{name}”", ch.main.name);
                    self.deps.chain = None;
                    self.toast(msg);
                    return None;
                }
                Step::Typing { at, .. } if now < *at => return Some(*at),
                Step::Typing { .. } => {
                    let Step::Typing { name, line, ready, tab, .. } = std::mem::replace(&mut ch.step, Step::Next) else {
                        unreachable!()
                    };
                    let owner = ch.main.id.clone();
                    self.send(ClientMsg::Input { tab, data: format!("{line}\r").into_bytes() });
                    self.send(ClientMsg::SetTabName { tab, name: Some(name.clone()) });
                    let parent = self.run_tab_of(&owner);
                    if let Some(p) = parent {
                        self.send(ClientMsg::SetTabParent { tab, parent: Some(p) });
                    }
                    self.deps.running.push(Dep { name: name.clone(), tab, parent, owner });
                    if let Some(ready) = ready {
                        if let Ready::Port(p) = ready {
                            self.toast(format!("waiting for {name} (port {p})…"));
                        }
                        let ch = self.deps.chain.as_mut()?;
                        ch.step = Step::Waiting { name, ready, started: now, next_try: now };
                    }
                }
                Step::Waiting { name, ready, started, next_try } => {
                    if now < *next_try {
                        return Some(*next_try);
                    }
                    let done = match *ready {
                        Ready::After(d) => now >= *started + d,
                        Ready::Port(p) => {
                            let addr = SocketAddr::from(([127, 0, 0, 1], p));
                            TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok()
                        }
                    };
                    if done {
                        ch.step = Step::Next;
                        continue;
                    }
                    if now >= *started + READY_TIMEOUT {
                        let msg = format!("{name} not ready after {} s: starting the rest anyway", READY_TIMEOUT.as_secs());
                        ch.step = Step::Next;
                        self.toast(msg);
                        continue;
                    }
                    *next_try = match *ready {
                        Ready::After(d) => *started + d,
                        Ready::Port(_) => now + PORT_POLL,
                    };
                    return Some(*next_try);
                }
            }
        }
    }

    /// Advance the chain, list dependencies under the run tab once it is
    /// known, and close stopped ones. Returns when to look again.
    pub(super) fn deps_tick(&mut self) -> Option<Instant> {
        let mut next = self.deps_advance();
        // Started before their configuration had its run tab (a first ▶, or
        // a run tab taken over by something else): list them under it.
        let moves: Vec<(usize, TabId)> = self
            .deps
            .running
            .iter()
            .enumerate()
            .filter_map(|(i, d)| self.run_tab_of(&d.owner).filter(|&p| d.parent != Some(p)).map(|p| (i, p)))
            .collect();
        for (i, p) in moves {
            let tab = self.deps.running[i].tab;
            self.deps.running[i].parent = Some(p);
            self.send(ClientMsg::SetTabParent { tab, parent: Some(p) });
        }
        let now = Instant::now();
        let closing = std::mem::take(&mut self.deps.closing);
        for (tab, deadline) in closing {
            if !self.tab_exists(tab) {
                continue;
            }
            if self.dep_busy(tab) && now < deadline {
                self.deps.closing.push((tab, deadline));
            } else {
                self.send(ClientMsg::CloseTab { tab });
                self.redraw();
            }
        }
        if !self.deps.closing.is_empty() {
            let soon = now + Duration::from_millis(100);
            next = Some(next.map_or(soon, |n| n.min(soon)));
        }
        next
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfgs(v: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        v.iter().map(|(n, d)| (n.to_string(), d.iter().map(|x| x.to_string()).collect())).collect()
    }

    #[test]
    fn orders_dependencies() {
        let c = cfgs(&[("API", &["DB", "Cache"]), ("Cache", &[]), ("DB", &["Net"]), ("Net", &[]), ("Worker", &["DB", "API"])]);
        assert_eq!(dependency_order("API", &c).unwrap(), vec!["Net", "DB", "Cache"]);
        assert_eq!(dependency_order("Worker", &c).unwrap(), vec!["Net", "DB", "Cache", "API"]);
        assert_eq!(dependency_order("Net", &c).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn compound_parts_after_their_dependencies() {
        // deps_start lists a compound's parts with its dependencies.
        let c = cfgs(&[("All", &["Backend", "Celery", "Beat"]), ("Backend", &["DB"]), ("Celery", &["DB"]), ("Beat", &[]), ("DB", &[])]);
        assert_eq!(dependency_order("All", &c).unwrap(), vec!["DB", "Backend", "Celery", "Beat"]);
    }

    #[test]
    fn reports_cycles_and_unknown_names() {
        let c = cfgs(&[("A", &["B"]), ("B", &["C"]), ("C", &["A"]), ("D", &["Nope"])]);
        assert_eq!(dependency_order("A", &c).unwrap_err(), "dependency cycle: A → B → C → A");
        assert_eq!(dependency_order("D", &c).unwrap_err(), "no configuration named “Nope” (needed by “D”)");
    }

    #[test]
    fn container_names() {
        assert_eq!(container_name("docker run --rm --name wic-postgres -p 5432:5432 postgres:18").as_deref(), Some("wic-postgres"));
        assert_eq!(container_name("docker run --name=db redis").as_deref(), Some("db"));
        assert_eq!(container_name("docker compose up db"), None);
    }

    #[test]
    fn parses_ready() {
        assert_eq!(parse_ready("port:5432"), Some(Ready::Port(5432)));
        assert_eq!(parse_ready(":8000"), Some(Ready::Port(8000)));
        assert_eq!(parse_ready("5s"), Some(Ready::After(Duration::from_secs(5))));
        assert_eq!(parse_ready("500ms"), Some(Ready::After(Duration::from_millis(500))));
        assert_eq!(parse_ready("3"), Some(Ready::After(Duration::from_secs(3))));
        assert_eq!(parse_ready("port:x"), None);
        assert_eq!(parse_ready("soon"), None);
    }
}
