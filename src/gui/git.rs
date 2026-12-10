//! Git panel in the sidebar, in the spirit of PyCharm's Commit and Log tool
//! windows: changed files with checkboxes, a commit message, Commit / Commit
//! and Push, per-file diff and rollback, and the recent history.
//!
//! Git runs in background threads (`git` from PATH); results come back as
//! `UserEvent::Git` / `UserEvent::GitDone`.

use super::agent::{Review, Source, diff_lines};
use super::*;
use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

const REFRESH: Duration = Duration::from_secs(2);
const MAX_CHANGES: usize = 3000;

#[derive(Clone, Debug)]
pub struct Change {
    /// Path relative to the repository root.
    pub rel: String,
    /// M modified, A added, D deleted, R renamed, U conflict, ? unversioned.
    pub status: char,
    /// Old path of a rename.
    pub orig: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Commit {
    pub short: String,
    pub hash: String,
    pub subject: String,
    pub author: String,
    pub time: i64,
    pub refs: String,
}

#[derive(Debug)]
pub struct Snapshot {
    /// Folder the snapshot was taken for (the active tab's cwd).
    pub dir: PathBuf,
    pub repo: Option<PathBuf>,
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<Change>,
    pub log: Vec<Commit>,
}

#[derive(Debug)]
pub struct Done {
    pub ok: bool,
    pub text: String,
    /// A commit was made: clear the message.
    pub committed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GitHit {
    /// 0 = Commit, 1 = Log.
    Tab(u8),
    Refresh,
    Pull,
    Push,
    /// Fold a group (0 changes, 1 unversioned).
    Group(u8),
    /// Tick/untick a whole group.
    GroupCheck(u8),
    Check(String),
    File(String),
    Message,
    Commit(bool),
    Log(usize),
    LogFile(usize, String),
}

pub struct Git {
    pub tab: u8,
    pub dir: Option<PathBuf>,
    pub repo: Option<PathBuf>,
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<Change>,
    pub log: Vec<Commit>,
    /// Tracked changes the user unticked (everything else is ticked).
    pub unchecked: HashSet<String>,
    /// Unversioned files the user ticked (they start unticked).
    pub checked_unv: HashSet<String>,
    pub folded: [bool; 2],
    pub message: TextField,
    pub msg_focus: bool,
    pub scroll: usize,
    pub log_scroll: usize,
    /// Expanded commit in the log, with its files (status, path).
    pub expanded: Option<(usize, Vec<(char, String)>)>,
    pub busy: Option<&'static str>,
    pub loaded: bool,
    in_flight: bool,
    last: Option<Instant>,
    /// File the right-click menu is about.
    pub menu_target: Option<String>,
}

impl Default for Git {
    fn default() -> Self {
        Git {
            tab: 0,
            dir: None,
            repo: None,
            branch: String::new(),
            upstream: None,
            ahead: 0,
            behind: 0,
            changes: Vec::new(),
            log: Vec::new(),
            unchecked: HashSet::new(),
            checked_unv: HashSet::new(),
            folded: [false, false],
            message: TextField::new(""),
            msg_focus: false,
            scroll: 0,
            log_scroll: 0,
            expanded: None,
            busy: None,
            loaded: false,
            in_flight: false,
            last: None,
            menu_target: None,
        }
    }
}

impl Git {
    pub fn tracked(&self) -> impl Iterator<Item = &Change> {
        self.changes.iter().filter(|c| c.status != '?')
    }
    pub fn unversioned(&self) -> impl Iterator<Item = &Change> {
        self.changes.iter().filter(|c| c.status == '?')
    }
    pub fn is_checked(&self, c: &Change) -> bool {
        if c.status == '?' { self.checked_unv.contains(&c.rel) } else { !self.unchecked.contains(&c.rel) }
    }
    fn find(&self, rel: &str) -> Option<&Change> {
        self.changes.iter().find(|c| c.rel == rel)
    }
}

// ------------------------------------------------------------------ git cli

fn git_cmd(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0").stdin(std::process::Stdio::null());
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        // Never wait for a passphrase prompt nobody can see.
        c.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    c
}

pub fn run(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = git_cmd(dir).args(args).output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg = err.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("hint:")).collect::<Vec<_>>().join(" ");
        let msg = if msg.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { msg };
        Err(msg)
    }
}

fn parse_branch(line: &str, s: &mut Snapshot) {
    let l = line.trim_start_matches("## ");
    if let Some(b) = l.strip_prefix("No commits yet on ") {
        s.branch = b.to_string();
        return;
    }
    let (head, rest) = match l.find(" [") {
        Some(i) => (&l[..i], &l[i + 2..]),
        None => (l, ""),
    };
    match head.split_once("...") {
        Some((b, up)) => {
            s.branch = b.to_string();
            s.upstream = Some(up.to_string());
        }
        None => s.branch = head.to_string(),
    }
    for part in rest.trim_end_matches(']').split(", ") {
        if let Some(n) = part.strip_prefix("ahead ") {
            s.ahead = n.parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            s.behind = n.parse().unwrap_or(0);
        }
    }
}

/// `git status --porcelain=v1 -z --branch` output.
pub fn parse_status(out: &str, s: &mut Snapshot) {
    let mut it = out.split('\0');
    while let Some(e) = it.next() {
        if e.starts_with("## ") {
            parse_branch(e, s);
            continue;
        }
        if e.len() < 4 {
            continue;
        }
        let (x, y) = (e.as_bytes()[0] as char, e.as_bytes()[1] as char);
        let rel = e[3..].to_string();
        let mut orig = None;
        if x == 'R' || x == 'C' {
            orig = it.next().map(String::from);
        }
        let status = match (x, y) {
            ('?', _) => '?',
            ('!', _) => continue,
            ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D') => 'U',
            ('R', _) => 'R',
            ('A', _) => 'A',
            ('D', _) | (_, 'D') => 'D',
            _ => 'M',
        };
        if s.changes.len() < MAX_CHANGES {
            s.changes.push(Change { rel, status, orig });
        }
    }
    s.changes.sort_by(|a, b| a.rel.cmp(&b.rel));
}

pub(super) fn parse_log(out: &str) -> Vec<Commit> {
    out.split('\x1e')
        .filter_map(|rec| {
            let f: Vec<&str> = rec.trim_start_matches('\n').split('\x1f').collect();
            (f.len() >= 6).then(|| Commit {
                short: f[0].into(),
                hash: f[1].into(),
                subject: f[2].into(),
                author: f[3].into(),
                time: f[4].parse().unwrap_or(0),
                refs: f[5].trim().into(),
            })
        })
        .collect()
}

fn snapshot(dir: PathBuf) -> Snapshot {
    let mut s = Snapshot { dir: dir.clone(), repo: None, branch: String::new(), upstream: None, ahead: 0, behind: 0, changes: Vec::new(), log: Vec::new() };
    let Ok(top) = run(&dir, &["rev-parse", "--show-toplevel"]) else { return s };
    let repo = PathBuf::from(top.trim());
    if let Ok(out) = run(&repo, &["status", "--porcelain=v1", "-z", "--branch", "-uall"]) {
        parse_status(&out, &mut s);
    }
    if let Ok(out) = run(&repo, &["log", "-n", "200", "--format=%h%x1f%H%x1f%s%x1f%an%x1f%ct%x1f%D%x1e"]) {
        s.log = parse_log(&out);
    }
    s.repo = Some(repo);
    s
}

pub(super) fn ago(t: i64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let d = (now - t).max(0);
    match d {
        0..60 => "now".into(),
        60..3600 => format!("{}m", d / 60),
        3600..86400 => format!("{}h", d / 3600),
        86400..604800 => format!("{}d", d / 86400),
        604800..31536000 => format!("{}w", d / 604800),
        _ => format!("{}y", d / 31536000),
    }
}

fn status_color(st: char) -> Rgba {
    parse_color(match st {
        'A' => "#62b543",
        'D' => "#8c8c8c",
        '?' => "#d1675a",
        'U' => "#e55b5b",
        _ => "#6897bb",
    })
}

enum Row {
    Group(u8, usize),
    File(Change),
}

impl App {
    // ------------------------------------------------------------ refresh

    /// Refresh while the panel is shown (called every second and on demand).
    pub(super) fn git_tick(&mut self, force: bool) {
        if !(self.show_files && self.sidebar_visible && self.panel == SidebarPanel::Git) {
            return;
        }
        let Some(dir) = self.tree.root.clone() else { return };
        let g = &mut self.git;
        let stale = g.last.is_none_or(|t| t.elapsed() >= REFRESH) || g.dir.as_ref() != Some(&dir);
        if g.in_flight || !(force || stale) {
            return;
        }
        g.in_flight = true;
        g.last = Some(Instant::now());
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let _ = proxy.send_event(UserEvent::Git(Box::new(snapshot(dir))));
        });
    }

    pub(super) fn on_git(&mut self, s: Snapshot) {
        let g = &mut self.git;
        g.in_flight = false;
        g.loaded = true;
        if g.repo != s.repo {
            g.unchecked.clear();
            g.checked_unv.clear();
            g.expanded = None;
            g.scroll = 0;
            g.log_scroll = 0;
        }
        if g.log.first().map(|c| &c.hash) != s.log.first().map(|c| &c.hash) {
            g.expanded = None;
        }
        g.dir = Some(s.dir);
        g.repo = s.repo;
        g.branch = s.branch;
        g.upstream = s.upstream;
        g.ahead = s.ahead;
        g.behind = s.behind;
        g.changes = s.changes;
        g.log = s.log;
        self.redraw();
    }

    pub(super) fn on_git_done(&mut self, d: Done) {
        self.git.busy = None;
        if d.committed {
            self.git.message = TextField::new("");
            self.git.unchecked.clear();
            self.git.checked_unv.clear();
        }
        let first = d.text.lines().next().unwrap_or("").to_string();
        self.toast(if d.ok { first } else { format!("git: {first}") });
        self.check_files();
        self.git.last = None;
        self.git_tick(true);
        self.redraw();
    }

    /// Run git commands one after another in the background.
    fn git_background(&mut self, busy: &'static str, steps: Vec<Vec<String>>, done_msg: String, committed: bool) {
        let Some(repo) = self.git.repo.clone() else { return };
        if self.git.busy.is_some() {
            return;
        }
        self.git.busy = Some(busy);
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let mut res = Done { ok: true, text: done_msg, committed: false };
            for (n, step) in steps.iter().enumerate() {
                let args: Vec<&str> = step.iter().map(String::as_str).collect();
                if let Err(e) = run(&repo, &args) {
                    res = Done { ok: false, text: e, committed: committed && n > 1 };
                    break;
                }
                // add + commit done: the commit exists even if the push fails.
                if committed && step.get(0).is_some_and(|s| s == "commit") {
                    res.committed = true;
                }
            }
            let _ = proxy.send_event(UserEvent::GitDone(res));
        });
        self.redraw();
    }

    fn push_args(&self) -> Vec<String> {
        if self.git.upstream.is_some() {
            vec!["push".into()]
        } else {
            vec!["push".into(), "-u".into(), "origin".into(), "HEAD".into()]
        }
    }

    pub(super) fn git_commit(&mut self, push: bool) {
        let msg = self.git.message.text().trim().to_string();
        if msg.is_empty() {
            self.git.msg_focus = true;
            self.toast("write a commit message first");
            self.redraw();
            return;
        }
        let g = &self.git;
        let picked: Vec<&Change> = g.changes.iter().filter(|c| g.is_checked(c)).collect();
        if picked.is_empty() {
            self.toast("no files ticked to commit");
            return;
        }
        let mut steps = Vec::new();
        let unv: Vec<String> = picked.iter().filter(|c| c.status == '?').map(|c| c.rel.clone()).collect();
        if !unv.is_empty() {
            let mut add = vec!["add".into(), "--".into()];
            add.extend(unv);
            steps.push(add);
        } else {
            steps.push(vec!["status".into(), "--short".into()]); // keeps step numbering simple
        }
        let mut commit: Vec<String> = vec!["commit".into(), "-q".into(), "-m".into(), msg, "--only".into(), "--".into()];
        for c in &picked {
            commit.push(c.rel.clone());
            if let Some(o) = &c.orig {
                commit.push(o.clone());
            }
        }
        steps.push(commit);
        let n = picked.len();
        let mut text = format!("committed {n} file{}", if n == 1 { "" } else { "s" });
        if push {
            steps.push(self.push_args());
            text.push_str(" and pushed");
        }
        self.git.msg_focus = false;
        self.git_background(if push { "committing and pushing…" } else { "committing…" }, steps, text, true);
    }

    // ------------------------------------------------------------ actions

    pub(super) fn git_click(&mut self, h: GitHit, double: bool) {
        match h {
            GitHit::Tab(t) => self.git.tab = t,
            GitHit::Refresh => {
                self.git.last = None;
                self.git_tick(true);
                self.toast("refreshing…");
            }
            GitHit::Pull => self.git_background("pulling…", vec![vec!["pull".into(), "--ff-only".into()]], "pulled".into(), false),
            GitHit::Push => {
                let args = self.push_args();
                self.git_background("pushing…", vec![args], "pushed".into(), false)
            }
            GitHit::Group(n) => self.git.folded[n as usize] ^= true,
            GitHit::GroupCheck(n) => {
                let g = &mut self.git;
                let items: Vec<Change> = if n == 0 { g.tracked().cloned().collect() } else { g.unversioned().cloned().collect() };
                let all = items.iter().all(|c| g.is_checked(c));
                for c in items {
                    match (n, all) {
                        (0, true) => g.unchecked.insert(c.rel),
                        (0, false) => g.unchecked.remove(&c.rel),
                        (_, true) => g.checked_unv.remove(&c.rel),
                        (_, false) => g.checked_unv.insert(c.rel),
                    };
                }
            }
            GitHit::Check(rel) => {
                let g = &mut self.git;
                let unv = g.find(&rel).is_some_and(|c| c.status == '?');
                let set = if unv { &mut g.checked_unv } else { &mut g.unchecked };
                if !set.remove(&rel) {
                    set.insert(rel);
                }
            }
            GitHit::File(rel) => {
                if double {
                    if let Some(repo) = self.git.repo.clone() {
                        self.reviews.retain(|r| r.source == Source::Agent);
                        self.open_file(&repo.join(&rel));
                    }
                } else {
                    self.git_diff_working(&rel);
                }
            }
            GitHit::Message => {
                self.git.msg_focus = true;
            }
            GitHit::Commit(push) => self.git_commit(push),
            GitHit::Log(i) => {
                if self.git.expanded.as_ref().is_some_and(|(e, _)| *e == i) {
                    self.git.expanded = None;
                } else if let (Some(repo), Some(c)) = (self.git.repo.clone(), self.git.log.get(i)) {
                    let out = run(&repo, &["show", "--name-status", "--format=", "-z", &c.hash]).unwrap_or_default();
                    let mut files = Vec::new();
                    let mut it = out.split('\0').filter(|s| !s.is_empty());
                    while let Some(st) = it.next() {
                        let s = st.chars().next().unwrap_or('M');
                        if s == 'R' || s == 'C' {
                            it.next();
                        }
                        if let Some(p) = it.next() {
                            files.push((s, p.trim_start_matches('\n').to_string()));
                        }
                    }
                    self.git.expanded = Some((i, files));
                }
            }
            GitHit::LogFile(i, rel) => self.git_diff_commit(i, &rel),
        }
        self.redraw();
    }

    /// Diff of a changed file against HEAD, over the editor.
    fn git_diff_working(&mut self, rel: &str) {
        let (Some(repo), Some(c)) = (self.git.repo.clone(), self.git.find(rel).cloned()) else { return };
        let name = rel.rsplit('/').next().unwrap_or(rel).to_string();
        if c.status == 'D' {
            self.toast(format!("{name} was deleted · right-click → Rollback to restore it"));
            return;
        }
        let path = repo.join(rel);
        let old = if matches!(c.status, 'A' | '?') {
            String::new()
        } else {
            let src = c.orig.as_deref().unwrap_or(rel);
            run(&repo, &["show", &format!("HEAD:{src}")]).unwrap_or_default()
        };
        let new = std::fs::read(&path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let what = match c.status {
            '?' => "unversioned",
            'A' => "added",
            'R' => "renamed",
            'U' => "conflict",
            _ => "HEAD ↔ working tree",
        };
        self.show_git_diff(path, format!("{rel}"), Some(what.to_string()), old, new, Source::GitWorking);
    }

    /// Diff of a file in a commit (parent ↔ commit).
    fn git_diff_commit(&mut self, i: usize, rel: &str) {
        let (Some(repo), Some(c)) = (self.git.repo.clone(), self.git.log.get(i).cloned()) else { return };
        let old = run(&repo, &["show", &format!("{}^:{rel}", c.hash)]).unwrap_or_default();
        let new = run(&repo, &["show", &format!("{}:{rel}", c.hash)]).unwrap_or_default();
        let path = repo.join(rel);
        if !path.exists() {
            self.toast(format!("{rel} no longer exists in the working tree"));
            return;
        }
        self.show_git_diff(path, format!("{} {}", c.short, rel), Some(c.subject.clone()), old, new, Source::GitCommit);
    }

    fn show_git_diff(&mut self, path: PathBuf, title: String, note: Option<String>, old: String, new: String, source: Source) {
        let (lines, added, removed) = diff_lines(&old, &new);
        if lines.is_empty() {
            self.toast("no differences");
            return;
        }
        self.reviews.retain(|r| r.source == Source::Agent);
        if !self.open_file(&path) {
            return;
        }
        self.reviews.push_back(Review {
            path,
            agent: title,
            note,
            old,
            new,
            lines,
            added,
            removed,
            scroll: 0,
            created_tab: false,
            applied: false,
            source,
            reply: None,
        });
        self.redraw();
    }

    pub(super) fn confirm(&mut self, title: &str, desc: &str, ok: &str) -> bool {
        let mut d = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title(title)
            .set_description(desc)
            .set_buttons(rfd::MessageButtons::OkCancelCustom(ok.into(), "Cancel".into()));
        if let Some(w) = &self.window {
            d = d.set_parent(w.as_ref());
        }
        let r = d.show();
        self.mods = ModifiersState::empty();
        matches!(r, rfd::MessageDialogResult::Ok) || matches!(&r, rfd::MessageDialogResult::Custom(s) if s == ok)
    }

    /// Undo the local changes of a file (asks first). Returns true if done.
    pub(super) fn git_rollback(&mut self, rel: &str) -> bool {
        let (Some(repo), Some(c)) = (self.git.repo.clone(), self.git.find(rel).cloned()) else { return false };
        let res = match c.status {
            '?' => {
                if !self.confirm(&format!("Delete “{rel}”?"), "This file is not under version control; it will be deleted.", "Delete") {
                    return false;
                }
                std::fs::remove_file(repo.join(rel)).map_err(|e| e.to_string())
            }
            'A' => {
                if !self.confirm(&format!("Roll back “{rel}”?"), "The file stays on disk as an unversioned file.", "Rollback") {
                    return false;
                }
                run(&repo, &["rm", "--cached", "-q", "--", rel]).map(|_| ())
            }
            _ => {
                if !self.confirm(&format!("Roll back changes to “{rel}”?"), "Your local changes to this file will be lost.", "Rollback") {
                    return false;
                }
                let mut args = vec!["restore", "--source=HEAD", "--staged", "--worktree", "--", rel];
                if let Some(o) = c.orig.as_deref() {
                    args.push(o);
                }
                run(&repo, &args).map(|_| ())
            }
        };
        match res {
            Ok(()) => {
                self.toast(format!("rolled back {rel}"));
                self.check_files();
                self.git.last = None;
                self.git_tick(true);
                true
            }
            Err(e) => {
                self.toast(format!("rollback failed: {e}"));
                false
            }
        }
    }

    /// Rollback of the file shown in a git diff (path is absolute).
    pub(super) fn git_rollback_path(&mut self, path: &Path) -> bool {
        let Some(repo) = self.git.repo.clone() else { return false };
        let rel = path.strip_prefix(&repo).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        self.git_rollback(&rel)
    }

    /// Keys while the commit message has focus (editing keys already went to the field).
    pub(super) fn git_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        if !self.git.msg_focus {
            return false;
        }
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => self.git_commit(self.mods.shift_key() && self.mods.super_key()),
            Key::Named(NamedKey::Escape) => self.git.msg_focus = false,
            _ if self.mods.super_key() => return false,
            _ => {}
        }
        self.redraw();
        true
    }

    // ------------------------------------------------------------ drawing

    fn git_rows(&self) -> Vec<Row> {
        let g = &self.git;
        let mut rows = Vec::new();
        let tracked: Vec<&Change> = g.tracked().collect();
        let unv: Vec<&Change> = g.unversioned().collect();
        if !tracked.is_empty() {
            rows.push(Row::Group(0, tracked.len()));
            if !g.folded[0] {
                rows.extend(tracked.into_iter().cloned().map(Row::File));
            }
        }
        if !unv.is_empty() {
            rows.push(Row::Group(1, unv.len()));
            if !g.folded[1] {
                rows.extend(unv.into_iter().cloned().map(Row::File));
            }
        }
        rows
    }

    fn checkbox(&self, r: &mut Renderer, x: f32, y: f32, state: u8, scale: f32) {
        // state: 0 off, 1 on, 2 partial.
        let th = &self.theme;
        let ch = r.glyphs.cell_h;
        let s = (ch * 0.62).round();
        let by = y + ((ch - s) / 2.0).round();
        let rad = (3.0 * scale).round();
        if state == 0 {
            r.rrect(x, by, s, s, rad, mix(th.sb_bg, th.sb_fg, 0.45));
            r.rrect(x + scale, by + scale, s - 2.0 * scale, s - 2.0 * scale, rad - scale * 0.5, th.sb_bg);
        } else {
            r.rrect(x, by, s, s, rad, th.accent);
            let mark = if state == 1 { "✓" } else { "−" };
            r.text(x + (s - r.glyphs.cell_w) / 2.0, y, mark, th.sb_bg, true, 1);
        }
    }

    pub(super) fn draw_git_panel(&mut self, r: &mut Renderer, l: &Layout, sb: Rect, y: f32) {
        r.font(crate::config::FontArea::Files);
        let th = self.theme.clone();
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (sb_bg, sb_fg, sb_active, muted, accent) = (th.sb_bg, th.sb_fg, th.sb_active, th.sb_muted, th.accent);
        let x0 = sb.x + cw;
        let inner = ((sb.w - 2.0 * cw) / cw).floor().max(8.0) as usize;
        let (mx, my) = self.mouse;
        let hover_bg = mix(sb_bg, sb_active, 0.6);
        let mut hits: Vec<(Rect, Hit)> = Vec::new();

        // ---- header: Commit | Log tabs, toolbar at the right
        let mut x = x0;
        for (t, label) in [(0u8, "COMMIT"), (1, "LOG")] {
            let w = (label.len() as f32 + 1.0) * cw;
            let rect = Rect { x: x - cw * 0.5, y, w, h: ch };
            let active = self.git.tab == t;
            let c = if active { sb_fg } else if rect.contains(mx, my) { mix(sb_fg, muted, 0.4) } else { muted };
            r.text(x, y, label, c, active, label.len());
            if active {
                r.rect(x, y + ch, label.len() as f32 * cw, (1.5 * l.scale).round(), accent);
            }
            hits.push((rect, Hit::Git(GitHit::Tab(t))));
            x += w + cw;
        }
        let tools: [(&str, GitHit); 3] = [("⟳", GitHit::Refresh), ("↓", GitHit::Pull), ("↑", GitHit::Push)];
        let mut tx = x0 + inner as f32 * cw;
        for (icon, hit) in tools.into_iter().rev() {
            tx -= cw * 2.0;
            let rect = Rect { x: tx - cw * 0.5, y: y - ch * 0.15, w: cw * 2.0, h: ch * 1.3 };
            let hover = rect.contains(mx, my);
            if hover {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (4.0 * l.scale).round(), hover_bg);
            }
            r.text(tx, y, icon, if hover { sb_fg } else { muted }, false, 1);
            hits.push((rect, Hit::Git(hit)));
        }

        // ---- branch line
        let y = y + ch * 1.5;
        if self.git.repo.is_none() {
            let msg = if !self.git.loaded { "loading…" } else { "not a git repository" };
            r.text(x0, y, msg, muted, false, inner);
            self.files_rect = Rect::default();
            self.hits.extend(hits);
            return;
        }
        let mut bx = x0;
        let branch_icon = self.icons(r).panel_git();
        r.text(bx, y, branch_icon, accent, false, 1);
        bx += cw * 2.0;
        let branch = if self.git.branch.is_empty() { "(detached)".to_string() } else { self.git.branch.clone() };
        bx += (r.text(bx, y, &branch, sb_fg, true, inner.saturating_sub(12)) as f32 + 1.0) * cw;
        if self.git.ahead > 0 {
            bx += (r.text(bx, y, &format!("↑{}", self.git.ahead), th.ansi[2], false, 5) as f32 + 1.0) * cw;
        }
        if self.git.behind > 0 {
            r.text(bx, y, &format!("↓{}", self.git.behind), th.ansi[3], false, 5);
        }
        if let Some(busy) = self.git.busy {
            let n = busy.chars().count().min(inner);
            r.text(x0 + (inner - n) as f32 * cw, y, busy, accent, false, n);
        }
        let top = y + ch * 1.4;
        let bottom = sb.h - ch * 0.5;

        if self.git.tab == 1 {
            self.draw_git_log(r, l, sb, top, bottom, &mut hits);
            self.hits.extend(hits);
            return;
        }

        // ---- commit box at the bottom
        let btn_h = (ch * 1.6).round();
        let box_h = (ch * 1.7).round();
        let box_y = bottom - btn_h - ch * 0.4 - box_h;
        let list_bottom = box_y - ch * 0.4;
        let rule = mix(sb_bg, sb_fg, 0.1);
        r.rect(sb.x, box_y - ch * 0.25, sb.w, l.scale.max(1.0), rule);
        let field = Rect { x: x0 - cw * 0.3, y: box_y, w: inner as f32 * cw + cw * 0.6, h: box_h };
        let focus = self.git.msg_focus;
        let border = if focus { accent } else { mix(sb_bg, sb_fg, 0.25) };
        let rad = (5.0 * l.scale).round();
        r.rrect(field.x, field.y, field.w, field.h, rad, border);
        r.rrect(field.x + l.scale, field.y + l.scale, field.w - 2.0 * l.scale, field.h - 2.0 * l.scale, rad - l.scale, mix(sb_bg, th.bg, 0.6));
        let fy = box_y + ((box_h - ch) / 2.0).round();
        if self.git.message.text().is_empty() && !focus {
            r.text(x0, fy, "Commit message", muted, false, inner);
        } else if focus {
            self.git.message.draw(r, x0, fy, inner.saturating_sub(1), sb_fg, accent, false);
        } else {
            r.text(x0, fy, &self.git.message.text(), sb_fg, false, inner);
        }
        hits.push((field, Hit::Git(GitHit::Message)));
        let by = bottom - btn_h;
        let n_checked = self.git.changes.iter().filter(|c| self.git.is_checked(c)).count();
        let mut bxx = x0 - cw * 0.3;
        for (label, push) in [("Commit", false), ("Commit and Push", true)] {
            let w = (label.len() as f32 + 2.0) * cw;
            if bxx + w > sb.x + sb.w - cw * 0.5 {
                break;
            }
            let rect = Rect { x: bxx, y: by, w, h: btn_h };
            let hover = rect.contains(mx, my);
            let enabled = n_checked > 0 && self.git.busy.is_none();
            let bg = match (push, enabled) {
                (false, true) => with_alpha(accent, if hover { 1.0 } else { 0.85 }),
                (_, true) => if hover { mix(sb_bg, sb_fg, 0.25) } else { mix(sb_bg, sb_fg, 0.15) },
                _ => mix(sb_bg, sb_fg, 0.08),
            };
            r.rrect(rect.x, rect.y, rect.w, rect.h, rad, bg);
            let fg = match (push, enabled) {
                (false, true) => th.bg,
                (_, true) => sb_fg,
                _ => muted,
            };
            r.text(rect.x + cw, by + ((btn_h - ch) / 2.0).round(), label, fg, !push, label.len());
            hits.push((rect, Hit::Git(GitHit::Commit(push))));
            bxx += w + cw * 0.6;
        }

        // ---- changes list
        let rows = self.git_rows();
        self.files_rect = Rect { x: sb.x, y: top, w: sb.w, h: (list_bottom - top).max(0.0) };
        let visible = ((list_bottom - top) / ch).floor().max(0.0) as usize;
        self.git.scroll = self.git.scroll.min(rows.len().saturating_sub(visible));
        if rows.is_empty() {
            r.text(x0, top, "no local changes", muted, false, inner);
        }
        let ic = self.icons(r);
        let box_w = (ch * 0.62).round();
        for (i, row) in rows.iter().skip(self.git.scroll).take(visible).enumerate() {
            let ry = top + i as f32 * ch;
            let rect = Rect { x: sb.x, y: ry, w: sb.w, h: ch };
            let hovered = rect.contains(mx, my);
            match row {
                Row::Group(n, count) => {
                    let (label, items): (&str, Vec<&Change>) = if *n == 0 {
                        ("Changes", self.git.tracked().collect())
                    } else {
                        ("Unversioned Files", self.git.unversioned().collect())
                    };
                    let on = items.iter().filter(|c| self.git.is_checked(c)).count();
                    let state = if on == 0 { 0 } else if on == items.len() { 1 } else { 2 };
                    if hovered {
                        r.rect(sb.x + l.scale * 4.0, ry, sb.w - l.scale * 8.0, ch, hover_bg);
                    }
                    r.text(x0, ry, ic.chevron(!self.git.folded[*n as usize]), muted, false, 1);
                    let cbx = x0 + cw * 1.6;
                    self.checkbox(r, cbx, ry, state, l.scale);
                    let lx = cbx + box_w + cw * 0.6;
                    let used = r.text(lx, ry, label, sb_fg, true, inner.saturating_sub(8));
                    r.text(lx + (used + 1) as f32 * cw, ry, &format!("{count} file{}", if *count == 1 { "" } else { "s" }), muted, false, 10);
                    // Later hits win: the row first, then the checkbox on top.
                    hits.push((rect, Hit::Git(GitHit::Group(*n))));
                    hits.push((Rect { x: cbx - cw * 0.3, y: ry, w: box_w + cw * 0.6, h: ch }, Hit::Git(GitHit::GroupCheck(*n))));
                }
                Row::File(c) => {
                    if hovered {
                        r.rect(sb.x + l.scale * 4.0, ry, sb.w - l.scale * 8.0, ch, hover_bg);
                    }
                    let cbx = x0 + cw * 2.6;
                    self.checkbox(r, cbx, ry, self.git.is_checked(c) as u8, l.scale);
                    let (name, dir) = match c.rel.rsplit_once('/') {
                        Some((d, n)) => (n, d),
                        None => (c.rel.as_str(), ""),
                    };
                    let (glyph, icolor) = ic.file(name);
                    let mut fx = cbx + box_w + cw * 0.6;
                    r.text(fx, ry, glyph, icolor.map(parse_color).unwrap_or(muted), false, 1);
                    fx += cw * 2.0;
                    let room = ((sb.x + sb.w - cw - fx) / cw).max(1.0) as usize;
                    let used = r.text(fx, ry, name, status_color(c.status), false, room);
                    if !dir.is_empty() && used + 2 < room {
                        r.text(fx + (used + 1) as f32 * cw, ry, dir, muted, false, room - used - 1);
                    }
                    hits.push((rect, Hit::Git(GitHit::File(c.rel.clone()))));
                    hits.push((Rect { x: cbx - cw * 0.3, y: ry, w: box_w + cw * 0.6, h: ch }, Hit::Git(GitHit::Check(c.rel.clone()))));
                }
            }
        }
        self.hits.extend(hits);
    }

    fn draw_git_log(&mut self, r: &mut Renderer, l: &Layout, sb: Rect, top: f32, bottom: f32, hits: &mut Vec<(Rect, Hit)>) {
        let th = self.theme.clone();
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (mx, my) = self.mouse;
        let x0 = sb.x + cw;
        let inner = ((sb.w - 2.0 * cw) / cw).floor().max(8.0) as usize;
        let hover_bg = mix(th.sb_bg, th.sb_active, 0.6);
        // Rows: (commit index, Some(file) for an expanded commit's file).
        let mut rows: Vec<(usize, Option<(char, String)>)> = Vec::new();
        for i in 0..self.git.log.len() {
            rows.push((i, None));
            if let Some((e, files)) = &self.git.expanded {
                if *e == i {
                    rows.extend(files.iter().cloned().map(|f| (i, Some(f))));
                }
            }
        }
        self.files_rect = Rect { x: sb.x, y: top, w: sb.w, h: (bottom - top).max(0.0) };
        let visible = ((bottom - top) / ch).floor().max(0.0) as usize;
        self.git.log_scroll = self.git.log_scroll.min(rows.len().saturating_sub(visible));
        if rows.is_empty() {
            r.text(x0, top, "no commits yet", th.sb_muted, false, inner);
        }
        let ic = self.icons(r);
        // Leave a line at the bottom for the expanded commit's hash and author.
        let footer = self.git.expanded.is_some();
        let visible = if footer { visible.saturating_sub(1) } else { visible };
        for (n, (i, file)) in rows.iter().skip(self.git.log_scroll).take(visible).enumerate() {
            let ry = top + n as f32 * ch;
            let rect = Rect { x: sb.x, y: ry, w: sb.w, h: ch };
            if rect.contains(mx, my) {
                r.rect(sb.x + l.scale * 4.0, ry, sb.w - l.scale * 8.0, ch, hover_bg);
            }
            let c = &self.git.log[*i];
            match file {
                None => {
                    let open = self.git.expanded.as_ref().is_some_and(|(e, _)| e == i);
                    r.text(x0, ry, ic.chevron(open), th.sb_muted, false, 1);
                    let when = ago(c.time);
                    let wn = when.chars().count();
                    let mut x = x0 + cw * 2.0;
                    let mut room = inner.saturating_sub(wn + 3);
                    // Branch/tag labels, like the Log's ref badges.
                    for rf in c.refs.split(", ").filter(|s| !s.is_empty()).take(2) {
                        let rf = rf.trim_start_matches("HEAD -> ").trim_start_matches("tag: ");
                        if rf == "HEAD" || room < 12 {
                            continue;
                        }
                        let label: String = rf.chars().take(16).collect();
                        let w = label.chars().count();
                        let color = if rf.contains('/') { th.ansi[5] } else { th.ansi[2] };
                        r.rrect(x - cw * 0.2, ry + ch * 0.1, (w as f32 + 0.4) * cw, ch * 0.8, (3.0 * l.scale).round(), with_alpha(color, 0.2));
                        r.text(x, ry, &label, color, false, w);
                        x += (w as f32 + 1.0) * cw;
                        room = room.saturating_sub(w + 1);
                    }
                    r.text(x, ry, &c.subject, th.sb_fg, false, room);
                    r.text(x0 + (inner - wn) as f32 * cw, ry, &when, th.sb_muted, false, wn);
                    hits.push((rect, Hit::Git(GitHit::Log(*i))));
                }
                Some((st, path)) => {
                    let x = x0 + cw * 2.0;
                    r.text(x, ry, &st.to_string(), status_color(*st), true, 1);
                    let name = path.rsplit('/').next().unwrap_or(path);
                    let used = r.text(x + cw * 2.0, ry, name, status_color(*st), false, inner.saturating_sub(4));
                    if let Some((d, _)) = path.rsplit_once('/') {
                        let room = inner.saturating_sub(5 + used);
                        if room > 2 {
                            r.text(x + cw * (3 + used) as f32, ry, d, th.sb_muted, false, room);
                        }
                    }
                    hits.push((rect, Hit::Git(GitHit::LogFile(*i, path.clone()))));
                }
            }
        }
        // Who/when of the expanded commit, as a footer.
        if let Some((e, _)) = &self.git.expanded {
            if let Some(c) = self.git.log.get(*e) {
                let s = format!("{} · {}", c.short, c.author);
                r.text(x0, bottom - ch, &s, th.sb_muted, false, inner);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_parsing() {
        let mut s = Snapshot { dir: PathBuf::new(), repo: None, branch: String::new(), upstream: None, ahead: 0, behind: 0, changes: Vec::new(), log: Vec::new() };
        let out = "## main...origin/main [ahead 2, behind 1]\0 M src/a.rs\0R  new.rs\0old.rs\0?? notes.txt\0A  b.rs\0 D gone.c\0UU c.rs\0";
        parse_status(out, &mut s);
        assert_eq!((s.branch.as_str(), s.upstream.as_deref(), s.ahead, s.behind), ("main", Some("origin/main"), 2, 1));
        let got: Vec<(char, &str)> = s.changes.iter().map(|c| (c.status, c.rel.as_str())).collect();
        assert_eq!(got, vec![('A', "b.rs"), ('U', "c.rs"), ('D', "gone.c"), ('R', "new.rs"), ('?', "notes.txt"), ('M', "src/a.rs")]);
        assert_eq!(s.changes[3].orig.as_deref(), Some("old.rs"));
        let mut s2 = Snapshot { changes: Vec::new(), ..s };
        parse_status("## No commits yet on dev\0", &mut s2);
        assert_eq!(s2.branch, "dev");
    }
}
