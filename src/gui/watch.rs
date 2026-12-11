//! Follow what coding agents do to files, whatever tool they use: while an
//! agent (claude, codex, gemini, opencode) runs in a tab, its project folder
//! is watched. Text files are snapshotted first, so every change the agent
//! writes can be shown as a diff the user keeps or undoes.

use super::agent::{Review, diff_lines};
use super::*;
use notify::{RecursiveMode, Watcher};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules", ".venv", "venv", "__pycache__", "dist", "build", ".next", ".cache", ".opencode", ".idea", ".gradle"];
const MAX_FILE: u64 = 1024 * 1024;
const MAX_FILES: usize = 30_000;

pub struct Watch {
    pub root: PathBuf,
    pub agent: String,
    _watcher: notify::RecommendedWatcher,
    /// Last known content of every text file under root (filled in the background).
    pub snapshot: Arc<Mutex<HashMap<PathBuf, String>>>,
    /// Changed paths waiting to settle (agents may write in several steps).
    pub pending: HashSet<PathBuf>,
    pub last_event: Instant,
    /// When no agent was seen running (stop watching a little later).
    pub idle_since: Option<Instant>,
    /// Files opened only to show a change: closed again if they go away
    /// (a test run that writes files and then deletes them).
    pub opened: HashSet<PathBuf>,
}

/// Which of `paths` git ignores (caches, coverage, test output…): not shown
/// as changes. None of them outside a git repository.
fn git_ignored(root: &Path, paths: &[PathBuf]) -> HashSet<PathBuf> {
    use std::io::Write as _;
    if paths.is_empty() || !root.join(".git").exists() {
        return HashSet::new();
    }
    let Ok(mut child) = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["check-ignore", "--stdin", "-z"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return HashSet::new();
    };
    let mut input = Vec::new();
    for p in paths {
        input.extend_from_slice(p.as_os_str().as_encoded_bytes());
        input.push(0);
    }
    // Written from a thread of its own while the answer is read here: git
    // answers as it reads, and with many paths writing everything first
    // filled both pipes and hung the window for good.
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let Ok(out) = child.wait_with_output() else { return HashSet::new() };
    out.stdout.split(|&b| b == 0).filter(|b| !b.is_empty()).map(|b| PathBuf::from(String::from_utf8_lossy(b).into_owned())).collect()
}

/// Agent running in a tab, judged by its foreground program and title.
pub fn agent_of(process: Option<&str>, title: &str) -> Option<&'static str> {
    let p = process.unwrap_or("").to_lowercase();
    let t = title.to_lowercase();
    match p.as_str() {
        "claude" => Some("Claude Code"),
        // The native Claude Code is installed as ~/.local/share/claude/versions/2.1.339.
        s if is_version_name(s) => Some("Claude Code"),
        "codex" => Some("Codex"),
        "gemini" => Some("Gemini CLI"),
        "opencode" => Some("opencode"),
        "node" | "bun" if t.contains("gemini") => Some("Gemini CLI"),
        "node" | "bun" if t.contains("claude") => Some("Claude Code"),
        "node" | "bun" if t.contains("codex") => Some("Codex"),
        _ => None,
    }
}

/// A program named like a version ("2.1.339"): how the native Claude Code shows.
pub fn is_version_name(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() >= 2 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn skipped(root: &Path, p: &Path) -> bool {
    let Ok(rel) = p.strip_prefix(root) else { return true };
    let mut comps = rel.components().peekable();
    while let Some(c) = comps.next() {
        let name = c.as_os_str().to_string_lossy();
        // Directories only (the last component is the file itself).
        if comps.peek().is_some() && SKIP_DIRS.contains(&name.as_ref()) {
            return true;
        }
    }
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    name.ends_with(".wicterm-tmp") || name.ends_with('~') || name.ends_with(".swp") || name == ".DS_Store"
}

fn read_text(p: &Path) -> Option<String> {
    let meta = std::fs::metadata(p).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let bytes = std::fs::read(p).ok()?;
    if bytes.iter().take(8192).any(|&b| b == 0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn snapshot_tree(root: &Path, out: &Mutex<HashMap<PathBuf, String>>) {
    let mut stack = vec![root.to_path_buf()];
    let mut n = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push(e.path());
                }
            } else if ft.is_file() {
                let p = e.path();
                if let Some(t) = read_text(&p) {
                    // Changes seen before the walk got here win.
                    out.lock().unwrap().entry(p).or_insert(t);
                    n += 1;
                    if n >= MAX_FILES {
                        return;
                    }
                }
            }
        }
    }
}

impl App {
    /// Start/stop watching according to which tabs run an agent (called every second).
    pub(super) fn update_watch(&mut self) {
        let found = self.session.as_ref().and_then(|s| {
            s.tabs.iter().find_map(|t| {
                let agent = agent_of(t.process.as_deref(), &t.title)?;
                let cwd = t.cwd.clone()?;
                Some((agent.to_string(), cwd))
            })
        });
        // Watch the project (git root) rather than a subfolder.
        let found = found.map(|(a, cwd)| {
            let root = cwd.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf).unwrap_or(cwd);
            (a, std::fs::canonicalize(&root).unwrap_or(root))
        });
        match (&mut self.watch, found) {
            (Some(w), Some((agent, root))) if w.root == root => {
                w.agent = agent;
                w.idle_since = None;
            }
            (Some(w), None) => {
                let since = *w.idle_since.get_or_insert_with(Instant::now);
                // Agents restart, and tabs briefly show the shell: give it a while.
                if since.elapsed() > Duration::from_secs(60) {
                    self.watch = None;
                }
            }
            (_, Some((agent, root))) => {
                if root == Path::new("/") || dirs::home_dir().is_some_and(|h| h == root) {
                    return; // far too big to snapshot
                }
                self.watch = self.start_watch(agent, root);
            }
            (None, None) => {}
        }
    }

    fn start_watch(&self, agent: String, root: PathBuf) -> Option<Watch> {
        let proxy = self.proxy.clone();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                if matches!(ev.kind, notify::EventKind::Create(_) | notify::EventKind::Modify(_) | notify::EventKind::Remove(_)) {
                    for p in ev.paths {
                        let _ = proxy.send_event(UserEvent::FileChanged(p));
                    }
                }
            }
        })
        .map_err(|e| log::warn!("watch: {e}"))
        .ok()?;
        watcher.watch(&root, RecursiveMode::Recursive).map_err(|e| log::warn!("watch {}: {e}", root.display())).ok()?;
        let snapshot = Arc::new(Mutex::new(HashMap::new()));
        let (snap, r) = (snapshot.clone(), root.clone());
        std::thread::spawn(move || snapshot_tree(&r, &snap));
        log::info!("watching {} while {agent} runs", root.display());
        Some(Watch { root, agent, _watcher: watcher, snapshot, pending: HashSet::new(), last_event: Instant::now(), idle_since: None, opened: HashSet::new() })
    }

    pub(super) fn on_file_changed(&mut self, p: PathBuf) {
        let Some(w) = &mut self.watch else { return };
        let p = std::fs::canonicalize(&p).unwrap_or(p);
        if skipped(&w.root, &p) {
            return;
        }
        w.pending.insert(p);
        w.last_event = Instant::now();
    }

    /// Our own writes (saves, accepted proposals) are not agent changes.
    pub(super) fn note_written(&mut self, path: &Path, text: &str) {
        if let Some(w) = &self.watch {
            if path.starts_with(&w.root) {
                w.snapshot.lock().unwrap().insert(path.to_path_buf(), text.to_string());
            }
        }
    }

    /// Settled changes become reviews. Returns when to look again.
    pub(super) fn watch_tick(&mut self) -> Option<Instant> {
        let w = self.watch.as_mut()?;
        if w.pending.is_empty() {
            return None;
        }
        let due = w.last_event + Duration::from_millis(400);
        if Instant::now() < due {
            return Some(due);
        }
        let paths: Vec<PathBuf> = w.pending.drain().collect();
        let agent = w.agent.clone();
        let snapshot = w.snapshot.clone();
        let root = w.root.clone();
        // Gone: drop the change shown for it, and its tab if it was opened for it.
        let (gone, present): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(|p| !p.exists());
        for p in gone {
            snapshot.lock().unwrap().remove(&p);
            self.reviews.retain(|r| !(r.path == p && r.applied && r.source == super::agent::Source::Agent));
            let opened = self.watch.as_mut().is_some_and(|w| w.opened.remove(&p));
            if let Some(i) = self.files.iter().position(|f| f.path == p).filter(|&i| opened && !self.files[i].dirty) {
                self.close_file(i);
            }
        }
        let ignored = git_ignored(&root, &present);
        for p in present {
            if ignored.contains(&p) {
                continue;
            }
            let Some(new) = read_text(&p) else { continue };
            let old = snapshot.lock().unwrap().get(&p).cloned();
            if old.as_deref() == Some(new.as_str()) {
                continue;
            }
            // A change to a file with a pending review: widen that review.
            if let Some(r) = self.reviews.iter_mut().find(|r| r.path == p && r.applied) {
                let (lines, added, removed) = diff_lines(&r.old, &new);
                if lines.is_empty() {
                    let k = self.reviews.iter().position(|r| r.path == p).unwrap();
                    self.reviews.remove(k);
                    snapshot.lock().unwrap().insert(p.clone(), new);
                } else {
                    r.new = new;
                    (r.lines, r.added, r.removed) = (lines, added, removed);
                }
                continue;
            }
            let old = old.unwrap_or_default();
            self.show_change(&agent, p, old, new);
        }
        self.redraw();
        None
    }

    /// Open the file the agent changed and show what changed, keeping the
    /// keyboard where it was (the user may be typing to the agent).
    fn show_change(&mut self, agent: &str, path: PathBuf, old: String, new: String) {
        let (lines, added, removed) = diff_lines(&old, &new);
        if lines.is_empty() {
            return;
        }
        let keep_focus = self.focus_editor;
        let had_files = !self.files.is_empty();
        let was_open = self.files.iter().any(|f| f.path == path);
        if !self.open_file(&path) {
            return;
        }
        if !was_open {
            if let Some(w) = &mut self.watch {
                w.opened.insert(path.clone());
            }
        }
        self.focus_editor = keep_focus && had_files;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.toast(format!("{agent} {} {name}", if old.is_empty() { "created" } else { "changed" }));
        self.reviews.push_back(Review {
            path,
            agent: agent.to_string(),
            note: None,
            old,
            new,
            lines,
            added,
            removed,
            scroll: 0,
            created_tab: false,
            applied: true,
            source: super::agent::Source::Agent,
            reply: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gitignored_changes_are_not_shown() {
        let root = std::env::temp_dir().join(format!("wicterm-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("media/test")).unwrap();
        let ok = std::process::Command::new("git").arg("init").arg("-q").arg(&root).status().is_ok_and(|s| s.success());
        if !ok {
            return; // no git here
        }
        std::fs::write(root.join(".gitignore"), "media/\n*.log\n").unwrap();
        let (a, b, c) = (root.join("media/test/upload.txt"), root.join("run.log"), root.join("app.py"));
        for f in [&a, &b, &c] {
            std::fs::write(f, "x").unwrap();
        }
        let ignored = git_ignored(&root, &[a.clone(), b.clone(), c.clone()]);
        assert!(ignored.contains(&a) && ignored.contains(&b) && !ignored.contains(&c), "{ignored:?}");
        assert!(git_ignored(&std::env::temp_dir(), &[c]).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Many ignored paths: git answers while it reads, and its answer is more
    /// than a pipe holds. Writing them all before reading hung the window.
    #[test]
    fn many_ignored_paths_do_not_hang() {
        let root = std::env::temp_dir().join(format!("wicterm-watch-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let ok = std::process::Command::new("git").arg("init").arg("-q").arg(&root).status().is_ok_and(|s| s.success());
        if !ok {
            return; // no git here
        }
        std::fs::write(root.join(".gitignore"), "build/\n").unwrap();
        let paths: Vec<PathBuf> = (0..20_000).map(|i| root.join(format!("build/some/deep/folder/generated_file_{i:06}.o"))).collect();
        let (tx, rx) = std::sync::mpsc::channel();
        let (r, ps) = (root.clone(), paths.clone());
        std::thread::spawn(move || {
            let _ = tx.send(git_ignored(&r, &ps).len());
        });
        let n = rx.recv_timeout(std::time::Duration::from_secs(20)).expect("git_ignored hung");
        assert_eq!(n, paths.len());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn native_claude_code_is_an_agent() {
        assert_eq!(agent_of(Some("2.1.339"), "◐ Debugger estilo PyCharm"), Some("Claude Code"));
        assert_eq!(agent_of(Some("claude"), ""), Some("Claude Code"));
        assert_eq!(agent_of(Some("zsh"), "claude"), None);
        assert!(!is_version_name("python3.12"));
        assert!(!is_version_name("1"));
    }
}
