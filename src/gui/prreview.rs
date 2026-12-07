//! PR review: a sidebar panel next to Git that lists what can be reviewed
//! (this branch against its base, and the repository's open pull requests
//! through `gh`), and a diff view over the main area. Every change (hunk) has
//! an "Explain" button that asks a coding agent (see `agents::explainer`)
//! what it does; "Change by change" walks through the hunks one at a time
//! with their explanations. Without an agent the button is disabled.

use super::agent::Kind;
use super::*;
use crate::agents::Explainer;
use std::path::Path;

const SOURCES_REFRESH: Duration = Duration::from_secs(120);
const EXPLAIN_TIMEOUT: Duration = Duration::from_secs(300);
/// Lines of the file's diff sent along with a hunk, for context.
const CONTEXT_LINES: usize = 400;
/// Agents run at once by "Explain all"; the rest wait their turn.
const MAX_PARALLEL: usize = 3;

#[derive(Clone, Debug)]
pub struct PrInfo {
    pub number: u32,
    pub title: String,
    pub author: String,
    pub head: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Explain {
    None,
    /// Waiting for a free slot (Explain all).
    Queued,
    Busy,
    Done(String),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Hunk {
    /// "@@ -a,b +c,d @@ context".
    pub header: String,
    pub old_start: usize,
    pub new_start: usize,
    pub lines: Vec<(Kind, String)>,
    pub explain: Explain,
}

#[derive(Clone, Debug)]
pub struct DiffFile {
    pub path: String,
    pub old_path: Option<String>,
    /// M, A, D or R.
    pub status: char,
    pub binary: bool,
    pub added: usize,
    pub removed: usize,
    pub hunks: Vec<Hunk>,
}

/// What the diff view shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Sel {
    /// This branch against its base.
    Branch,
    /// Pull request (index into `prs`).
    Pr(usize),
    /// A commit (full hash) against `against`.
    Commit(String),
}

#[derive(Debug)]
pub enum PrEvent {
    Sources {
        dir: PathBuf,
        repo: Option<PathBuf>,
        branch: String,
        base: Option<String>,
        ahead: usize,
        prs: Result<Vec<PrInfo>, String>,
        commits: Vec<git::Commit>,
        branches: Vec<String>,
    },
    Diff {
        seq: u64,
        /// Title and "why" (commit messages) worked out while loading.
        title: Option<String>,
        body: Option<String>,
        result: Result<Vec<DiffFile>, String>,
    },
    Explained {
        seq: u64,
        file: usize,
        hunk: usize,
        result: Result<String, String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum PrHit {
    Refresh,
    /// 0 = this branch, i + 1 = pull request i.
    Source(usize),
    /// Compare commit i (of `commits`) against the comparison base.
    Commit(usize),
    /// Cycle the comparison base (base branch, local branches, picked commit).
    Against,
    File(usize),
    Close,
    /// Switch between all changes and change by change.
    Mode,
    Prev,
    Next,
    /// Explain the current change.
    Explain,
    /// Explain every change that has no explanation yet.
    ExplainAll,
    /// Make this change the current one (click in the diff).
    Pick(usize, usize),
    /// The disabled Explain buttons: say why.
    NoAi,
}

#[derive(Default)]
pub struct PrReview {
    pub dir: Option<PathBuf>,
    pub repo: Option<PathBuf>,
    pub branch: String,
    pub base: Option<String>,
    pub ahead: usize,
    pub prs: Vec<PrInfo>,
    pub prs_err: Option<String>,
    pub loaded: bool,
    in_flight: bool,
    last: Option<Instant>,
    /// The agent that explains changes (None: Explain is disabled).
    pub ai: Option<Explainer>,
    /// What is shown, and what it is called.
    pub sel: Option<Sel>,
    /// Recent commits of the local branches, to compare.
    pub commits: Vec<git::Commit>,
    pub branches: Vec<String>,
    /// What commits are compared against (None: the base branch).
    pub against: Option<String>,
    /// Commit the right-click menu is about.
    pub menu_commit: Option<String>,
    pub title: String,
    pub body: String,
    pub files: Vec<DiffFile>,
    pub loading: bool,
    pub error: Option<String>,
    /// Bumped on each diff load, so late answers about an old diff are dropped.
    seq: u64,
    /// The diff view covers the main area.
    pub open: bool,
    pub step_mode: bool,
    /// Current change in step mode: (file, hunk).
    pub step: (usize, usize),
    pub scroll: usize,
    pub list_scroll: usize,
    /// Current change in the all-changes view (picked with a click or ← →).
    pub cur: Option<(usize, usize)>,
    /// Changes waiting for an agent, and how many agents are running.
    queue: std::collections::VecDeque<(usize, usize)>,
    running: usize,
}

impl PrReview {
    /// Every (file, hunk), in order.
    fn hunks(&self) -> Vec<(usize, usize)> {
        self.files.iter().enumerate().flat_map(|(f, d)| (0..d.hunks.len()).map(move |h| (f, h))).collect()
    }
    fn totals(&self) -> (usize, usize) {
        self.files.iter().fold((0, 0), |(a, r), f| (a + f.added, r + f.removed))
    }
}

// ------------------------------------------------------------------ parsing

/// Parse `git diff` / `gh pr diff` output.
pub fn parse_diff(text: &str) -> Vec<DiffFile> {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut in_header = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest.split_once(" b/").map(|(_, b)| b.to_string()).unwrap_or_else(|| rest.to_string());
            files.push(DiffFile { path, old_path: None, status: 'M', binary: false, added: 0, removed: 0, hunks: Vec::new() });
            in_header = true;
            continue;
        }
        let Some(f) = files.last_mut() else { continue };
        if line.starts_with("@@") {
            in_header = false;
            let (old_start, new_start) = hunk_starts(line);
            f.hunks.push(Hunk { header: line.to_string(), old_start, new_start, lines: Vec::new(), explain: Explain::None });
            continue;
        }
        if in_header {
            if line.starts_with("new file mode") {
                f.status = 'A';
            } else if line.starts_with("deleted file mode") {
                f.status = 'D';
            } else if let Some(p) = line.strip_prefix("rename from ") {
                f.old_path = Some(p.to_string());
                f.status = 'R';
            } else if let Some(p) = line.strip_prefix("rename to ") {
                f.path = p.to_string();
            } else if line.starts_with("Binary files") || line.starts_with("GIT binary patch") {
                f.binary = true;
            } else if let Some(p) = line.strip_prefix("+++ b/") {
                f.path = p.to_string();
            }
            continue;
        }
        let Some(h) = f.hunks.last_mut() else { continue };
        let (kind, body) = match line.chars().next() {
            Some('+') => (Kind::Add, &line[1..]),
            Some('-') => (Kind::Del, &line[1..]),
            Some(' ') => (Kind::Same, &line[1..]),
            Some('\\') => continue, // "\ No newline at end of file"
            None => (Kind::Same, ""),
            _ => continue,
        };
        match kind {
            Kind::Add => f.added += 1,
            Kind::Del => f.removed += 1,
            _ => {}
        }
        h.lines.push((kind, body.to_string()));
    }
    files
}

fn hunk_starts(header: &str) -> (usize, usize) {
    let mut old = 0;
    let mut new = 0;
    for part in header.split_whitespace().skip(1).take(2) {
        let n = part[1..].split(',').next().and_then(|n| n.parse().ok()).unwrap_or(0);
        if part.starts_with('-') {
            old = n;
        } else if part.starts_with('+') {
            new = n;
        }
    }
    (old, new)
}

fn hunk_text(h: &Hunk) -> String {
    let mut s = format!("{}\n", h.header);
    for (k, t) in &h.lines {
        let p = match k {
            Kind::Add => '+',
            Kind::Del => '-',
            _ => ' ',
        };
        s.push(p);
        s.push_str(t);
        s.push('\n');
    }
    s
}

/// Break `text` into lines of at most `width` characters, at spaces.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(10);
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split(' ') {
            let (lw, ww) = (line.chars().count(), word.chars().count());
            if lw > 0 && lw + 1 + ww > width {
                out.push(std::mem::take(&mut line));
            }
            if ww > width {
                // A very long word (a URL): cut it.
                let chars: Vec<char> = word.chars().collect();
                for chunk in chars.chunks(width) {
                    if !line.is_empty() {
                        out.push(std::mem::take(&mut line));
                    }
                    line = chunk.iter().collect();
                }
                continue;
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out
}

// ------------------------------------------------------------------ git / gh

fn which_gh() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var("PATH").unwrap_or_default().split(':').map(PathBuf::from).collect();
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs.into_iter().map(|d| d.join("gh")).find(|p| p.is_file())
}

fn gh(repo: &Path, args: &[&str]) -> Result<String, String> {
    let gh = which_gh().ok_or("GitHub CLI (gh) not found: only this branch can be reviewed")?;
    let out = std::process::Command::new(gh)
        .args(args)
        .current_dir(repo)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("gh: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("gh failed").to_string())
    }
}

/// The branch this one would be merged into.
fn find_base(repo: &Path) -> Option<String> {
    if let Ok(s) = git::run(repo, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]) {
        let s = s.trim();
        if s.contains('/') {
            return Some(s.to_string());
        }
    }
    ["origin/main", "origin/master", "main", "master"]
        .into_iter()
        .find(|b| git::run(repo, &["rev-parse", "--verify", "--quiet", b]).is_ok())
        .map(str::to_string)
}

fn load_sources(dir: PathBuf) -> PrEvent {
    let repo = git::run(&dir, &["rev-parse", "--show-toplevel"]).ok().map(|s| PathBuf::from(s.trim()));
    let Some(r) = repo.clone() else {
        return PrEvent::Sources { dir, repo: None, branch: String::new(), base: None, ahead: 0, prs: Ok(Vec::new()), commits: Vec::new(), branches: Vec::new() };
    };
    let branch = git::run(&r, &["rev-parse", "--abbrev-ref", "HEAD"]).map(|s| s.trim().to_string()).unwrap_or_default();
    let base = find_base(&r);
    let ahead = base
        .as_ref()
        .and_then(|b| git::run(&r, &["rev-list", "--count", &format!("{b}..HEAD")]).ok())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let prs = gh(&r, &["pr", "list", "--limit", "50", "--json", "number,title,author,headRefName,body"]).and_then(|out| {
        let v: serde_json::Value = serde_json::from_str(&out).map_err(|e| format!("gh: {e}"))?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|p| {
                        Some(PrInfo {
                            number: p["number"].as_u64()? as u32,
                            title: p["title"].as_str().unwrap_or("").to_string(),
                            author: p["author"]["login"].as_str().unwrap_or("").to_string(),
                            head: p["headRefName"].as_str().unwrap_or("").to_string(),
                            body: p["body"].as_str().unwrap_or("").to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    });
    let commits = git::run(&r, &["log", "--branches", "--date-order", "-n", "80", "--format=%h%x1f%H%x1f%s%x1f%an%x1f%ct%x1f%D%x1e"])
        .map(|o| git::parse_log(&o))
        .unwrap_or_default();
    let branches = git::run(&r, &["for-each-ref", "--sort=-committerdate", "--format=%(refname:short)", "refs/heads"])
        .map(|o| o.lines().map(str::to_string).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default();
    PrEvent::Sources { dir, repo, branch, base, ahead, prs, commits, branches }
}

/// Commit messages of `range` ("a..b"), newest first, for the agent's "why".
fn range_log(repo: &Path, range: &str) -> String {
    let out = git::run(repo, &["log", "-n", "60", "--format=- %h %s%n%w(0,2,2)%b", range]).unwrap_or_default();
    let n = out.lines().filter(|l| l.starts_with("- ")).count();
    if n == 0 {
        return String::new();
    }
    let text: String = out.chars().take(3500).collect();
    format!("Commit messages in this range ({n}, newest first):\n{}", text.trim_end())
}

fn short(rev: &str) -> String {
    if rev.len() == 40 && rev.chars().all(|c| c.is_ascii_hexdigit()) { rev[..8].to_string() } else { rev.to_string() }
}

// ------------------------------------------------------------------ app

/// One line of the diff view.
enum VRow {
    File(usize),
    Hunk(usize, usize),
    /// Explanation text (or its state) under a hunk header.
    Note(String, Rgba),
    Line(usize, usize, Kind, String, Option<usize>, Option<usize>),
    Blank,
}

/// One line of the sidebar panel.
enum PRow {
    Title(&'static str),
    Source(usize),
    Note(String),
    File(usize),
    Against,
    Commit(usize),
}

impl App {
    /// The rectangle the diff view covers: everything right of the sidebar.
    pub(super) fn pr_area(&self) -> Option<Rect> {
        if !self.pr.open {
            return None;
        }
        Some(Self::pr_rect(&self.layout()?))
    }

    fn pr_rect(l: &Layout) -> Rect {
        Rect { x: l.term.x, y: l.top, w: l.term.w, h: l.term.h - l.top }
    }

    pub(super) fn pr_tick(&mut self, force: bool) {
        if !(self.show_files && self.sidebar_visible && self.panel == SidebarPanel::Review) {
            return;
        }
        if self.pr.ai.is_none() || force {
            self.pr.ai = crate::agents::explainer(&self.cfg.ai);
        }
        let Some(dir) = self.tree.root.clone() else { return };
        let p = &mut self.pr;
        let stale = p.last.is_none_or(|t| t.elapsed() >= SOURCES_REFRESH) || p.dir.as_ref() != Some(&dir);
        if p.in_flight || !(force || stale) {
            return;
        }
        p.in_flight = true;
        p.last = Some(Instant::now());
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let _ = proxy.send_event(UserEvent::Pr(load_sources(dir)));
        });
    }

    pub(super) fn on_pr(&mut self, ev: PrEvent) {
        match ev {
            PrEvent::Sources { dir, repo, branch, base, ahead, prs, commits, branches } => {
                let p = &mut self.pr;
                p.in_flight = false;
                p.loaded = true;
                if p.repo != repo {
                    p.sel = None;
                    p.files.clear();
                    p.open = false;
                    p.list_scroll = 0;
                }
                p.dir = Some(dir);
                p.repo = repo;
                p.branch = branch;
                p.base = base;
                p.ahead = ahead;
                p.commits = commits;
                p.branches = branches;
                match prs {
                    Ok(v) => {
                        p.prs = v;
                        p.prs_err = None;
                    }
                    Err(e) => {
                        p.prs.clear();
                        p.prs_err = Some(e);
                    }
                }
            }
            PrEvent::Diff { seq, title, body, result } => {
                let p = &mut self.pr;
                if seq != p.seq {
                    return;
                }
                if let Some(t) = title {
                    p.title = t;
                }
                if let Some(b) = body {
                    p.body = b;
                }
                p.loading = false;
                match result {
                    Ok(files) => {
                        p.files = files;
                        p.error = None;
                    }
                    Err(e) => {
                        p.files.clear();
                        p.error = Some(e);
                    }
                }
                p.scroll = 0;
                p.step = (0, 0);
                p.cur = None;
                if p.step_mode {
                    self.pr_auto_explain();
                }
            }
            PrEvent::Explained { seq, file, hunk, result } => {
                if seq != self.pr.seq {
                    return;
                }
                self.pr.running = self.pr.running.saturating_sub(1);
                if let Some(h) = self.pr.files.get_mut(file).and_then(|f| f.hunks.get_mut(hunk)) {
                    h.explain = match result {
                        Ok(t) => Explain::Done(t),
                        Err(e) => Explain::Failed(e),
                    };
                }
                while self.pr.running < MAX_PARALLEL {
                    let Some((f, h)) = self.pr.queue.pop_front() else { break };
                    self.pr_start(f, h);
                }
            }
        }
        self.redraw();
    }

    /// The comparison base for commits.
    fn pr_against(&self) -> Option<String> {
        self.pr.against.clone().or_else(|| self.pr.base.clone())
    }

    /// Load what `sel` shows and open the diff view.
    fn pr_load(&mut self, sel: Sel) {
        let Some(repo) = self.pr.repo.clone() else { return };
        enum Job {
            Git(String),
            Gh(String),
            Commit(String, String),
        }
        let (title, body, job) = match &sel {
            Sel::Branch => {
                let Some(base) = self.pr.base.clone() else {
                    self.toast("no base branch found (main / master)");
                    return;
                };
                let br = if self.pr.branch.is_empty() { "HEAD".to_string() } else { self.pr.branch.clone() };
                (format!("{br} → {base}"), String::new(), Job::Git(base))
            }
            Sel::Pr(i) => {
                let Some(pr) = self.pr.prs.get(*i).cloned() else { return };
                let body = if pr.body.trim().is_empty() { String::new() } else { format!("Pull request description:\n{}", pr.body) };
                (format!("#{} {}", pr.number, pr.title), body, Job::Gh(pr.number.to_string()))
            }
            Sel::Commit(hash) => {
                let Some(against) = self.pr_against() else {
                    self.toast("nothing to compare against: no base branch found");
                    return;
                };
                (format!("{} ↔ {}", short(hash), short(&against)), String::new(), Job::Commit(hash.clone(), against))
            }
        };
        let p = &mut self.pr;
        p.sel = Some(sel);
        p.title = title;
        p.body = body;
        p.files.clear();
        p.error = None;
        p.loading = true;
        p.open = true;
        p.scroll = 0;
        p.step = (0, 0);
        p.cur = None;
        p.queue.clear();
        p.running = 0;
        p.seq += 1;
        let seq = p.seq;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let diff = |args: &[&str]| -> Result<Vec<DiffFile>, String> {
                let mut a = vec!["diff", "--no-color", "--no-ext-diff", "-M"];
                a.extend_from_slice(args);
                git::run(&repo, &a).map(|t| parse_diff(&t))
            };
            let (title, body, result) = match job {
                Job::Git(base) => (None, Some(range_log(&repo, &format!("{base}..HEAD"))), diff(&[&format!("{base}...HEAD")])),
                Job::Gh(n) => (None, None, gh(&repo, &["pr", "diff", &n, "--color", "never"]).map(|t| parse_diff(&t))),
                Job::Commit(commit, against) => {
                    // An older commit of the base: what changed since it. Otherwise
                    // what the commit's history adds on top of the base (like a PR).
                    let older = git::run(&repo, &["merge-base", "--is-ancestor", &commit, &against]).is_ok();
                    let (from, to, result) = if older {
                        (commit.clone(), against.clone(), diff(&[&commit, &against]))
                    } else {
                        (against.clone(), commit.clone(), diff(&[&format!("{against}...{commit}")]))
                    };
                    let title = format!("{} → {}", short(&from), short(&to));
                    (Some(title), Some(range_log(&repo, &format!("{from}..{to}"))), result)
                }
            };
            let _ = proxy.send_event(UserEvent::Pr(PrEvent::Diff { seq, title, body, result }));
        });
        self.redraw();
    }

    /// Next comparison base: base branch, local branches, then a picked commit.
    fn pr_cycle_against(&mut self) {
        let mut opts: Vec<String> = Vec::new();
        for o in self.pr.base.iter().chain(self.pr.branches.iter()) {
            if !opts.contains(o) {
                opts.push(o.clone());
            }
        }
        if let Some(a) = &self.pr.against {
            if !opts.contains(a) {
                opts.push(a.clone());
            }
        }
        if opts.is_empty() {
            return;
        }
        let cur = self.pr_against().unwrap_or_default();
        let next = opts.iter().position(|o| *o == cur).map(|i| (i + 1) % opts.len()).unwrap_or(0);
        self.pr_set_against(opts[next].clone());
    }

    pub(super) fn pr_set_against(&mut self, rev: String) {
        self.pr.against = Some(rev);
        if matches!(self.pr.sel, Some(Sel::Commit(_))) && self.pr.open {
            let sel = self.pr.sel.clone().unwrap();
            self.pr_load(sel);
        }
        self.redraw();
    }

    /// Right-click menu on a commit: 0 compare, 1 use as base, 2 copy hash.
    pub(super) fn pr_menu(&mut self, op: u8) {
        let Some(hash) = self.pr.menu_commit.take() else { return };
        match op {
            0 => self.pr_load(Sel::Commit(hash)),
            1 => {
                self.toast(format!("comparing commits against {}", short(&hash)));
                self.pr_set_against(hash);
            }
            _ => {
                let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(hash));
                self.toast("hash copied");
            }
        }
    }

    /// Explain change (fi, hi) now, or queue it if enough agents are running.
    fn pr_explain(&mut self, fi: usize, hi: usize) {
        if self.pr.ai.is_none() {
            self.pr_no_ai();
            return;
        }
        let Some(h) = self.pr.files.get_mut(fi).and_then(|f| f.hunks.get_mut(hi)) else { return };
        if matches!(h.explain, Explain::Busy | Explain::Queued) {
            return;
        }
        if self.pr.running >= MAX_PARALLEL {
            h.explain = Explain::Queued;
            self.pr.queue.push_back((fi, hi));
            self.redraw();
            return;
        }
        self.pr_start(fi, hi);
    }

    /// Explain every change without an explanation (failed ones are retried).
    fn pr_explain_all(&mut self) {
        if self.pr.ai.is_none() {
            self.pr_no_ai();
            return;
        }
        let todo: Vec<(usize, usize)> = self
            .pr
            .hunks()
            .into_iter()
            .filter(|&(f, h)| matches!(self.pr.files[f].hunks[h].explain, Explain::None | Explain::Failed(_)))
            .collect();
        if todo.is_empty() {
            self.toast("every change is already explained");
            return;
        }
        let n = todo.len();
        for (f, h) in todo {
            self.pr_explain(f, h);
        }
        self.toast(format!("explaining {n} change{} with {}…", if n == 1 { "" } else { "s" }, self.pr.ai.as_ref().map(|a| a.label.as_str()).unwrap_or("the agent")));
    }

    fn pr_start(&mut self, fi: usize, hi: usize) {
        let Some(ai) = self.pr.ai.clone() else { return };
        let (Some(repo), Some(f)) = (self.pr.repo.clone(), self.pr.files.get(fi)) else { return };
        let Some(h) = f.hunks.get(hi) else { return };
        let mut whole = String::new();
        let mut n = 0;
        'outer: for x in &f.hunks {
            for l in hunk_text(x).lines() {
                if n >= CONTEXT_LINES {
                    whole.push_str("… (truncated)\n");
                    break 'outer;
                }
                whole.push_str(l);
                whole.push('\n');
                n += 1;
            }
        }
        let what = match &self.pr.sel {
            Some(Sel::Pr(i)) => match self.pr.prs.get(*i) {
                Some(pr) if !pr.head.is_empty() => format!("the pull request {} (branch {})", self.pr.title, pr.head),
                _ => format!("the pull request {}", self.pr.title),
            },
            Some(Sel::Commit(_)) => format!("the differences between two commits ({})", self.pr.title),
            _ => format!("the branch {}", self.pr.title),
        };
        let body: String = self.pr.body.chars().take(4000).collect();
        let body = if body.trim().is_empty() {
            String::new()
        } else {
            format!("\n{body}\nUse these messages to explain why the change was made when they say so.\n")
        };
        let path = match &f.old_path {
            Some(o) => format!("{o} → {}", f.path),
            None => f.path.clone(),
        };
        let lang = crate::agents::language(&self.cfg.ai.language);
        let prompt = format!(
            "You are helping someone review {what}.\n{body}\n\
             Explain change {} of {} in the file {path}: what it does and why it matters, concretely \
             (for example: \"adds a parameter `x` to `y` so that callers can …\"). Point out risks or things worth checking, if any. \
             Use at most 5 short sentences of plain text: no headings, no lists, no code blocks. Reply in {lang}.\n\
             You may read files in the current directory for context, but do not change anything.\n\n\
             The whole diff of this file, for context:\n```diff\n{whole}```\n\n\
             The change to explain:\n```diff\n{}```\n",
            hi + 1,
            f.hunks.len(),
            hunk_text(h),
        );
        self.pr.files[fi].hunks[hi].explain = Explain::Busy;
        self.pr.running += 1;
        let seq = self.pr.seq;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = ai.run(&prompt, &repo, EXPLAIN_TIMEOUT);
            let _ = proxy.send_event(UserEvent::Pr(PrEvent::Explained { seq, file: fi, hunk: hi, result }));
        });
        self.redraw();
    }

    fn pr_no_ai(&mut self) {
        self.toast("no AI agent: install Claude Code, Codex, Gemini CLI or opencode, or set [ai] in config.toml");
    }

    /// Step mode: explain the current change if it has no explanation yet.
    fn pr_auto_explain(&mut self) {
        let (f, h) = self.pr.step;
        let none = self.pr.files.get(f).and_then(|d| d.hunks.get(h)).is_some_and(|h| h.explain == Explain::None);
        if none && self.pr.ai.is_some() {
            self.pr_explain(f, h);
        }
    }

    fn pr_move(&mut self, delta: i32) {
        let all = self.pr.hunks();
        if all.is_empty() {
            return;
        }
        let cur = all.iter().position(|x| *x == self.pr.step).unwrap_or(0) as i32;
        let next = (cur + delta).clamp(0, all.len() as i32 - 1) as usize;
        self.pr.step = all[next];
        self.pr.scroll = 0;
        self.pr_auto_explain();
        self.redraw();
    }

    pub(super) fn pr_click(&mut self, h: PrHit) {
        match h {
            PrHit::Refresh => {
                self.pr.last = None;
                self.pr_tick(true);
                if let Some(sel) = self.pr.sel.clone().filter(|_| self.pr.open) {
                    self.pr_load(sel);
                }
                self.toast("refreshing…");
            }
            PrHit::Source(0) => self.pr_load(Sel::Branch),
            PrHit::Source(i) => self.pr_load(Sel::Pr(i - 1)),
            PrHit::Commit(i) => {
                if let Some(c) = self.pr.commits.get(i) {
                    let hash = c.hash.clone();
                    self.pr_load(Sel::Commit(hash));
                }
            }
            PrHit::Against => self.pr_cycle_against(),
            PrHit::File(fi) => {
                self.pr.open = true;
                if self.pr.step_mode {
                    if self.pr.files.get(fi).is_some_and(|f| !f.hunks.is_empty()) {
                        self.pr.step = (fi, 0);
                        self.pr.scroll = 0;
                        self.pr_auto_explain();
                    }
                } else {
                    let cols = self.pr_cols();
                    self.pr.scroll = self.pr_rows(cols).iter().position(|r| matches!(r, VRow::File(f) if *f == fi)).unwrap_or(0);
                }
            }
            PrHit::Close => self.pr.open = false,
            PrHit::Mode => {
                self.pr.step_mode ^= true;
                self.pr.scroll = 0;
                if self.pr.step_mode {
                    self.pr_auto_explain();
                }
            }
            PrHit::Prev => self.pr_move(-1),
            PrHit::Next => self.pr_move(1),
            PrHit::Explain => match self.pr_current_change() {
                Some((f, h)) => self.pr_explain(f, h),
                None => self.toast("click a change to pick it first"),
            },
            PrHit::ExplainAll => self.pr_explain_all(),
            PrHit::Pick(f, h) => {
                if !self.pr.step_mode {
                    self.pr.cur = Some((f, h));
                }
            }
            PrHit::NoAi => self.pr_no_ai(),
        }
        self.redraw();
    }

    /// Keys while the diff view is open. Returns true if used.
    pub(super) fn pr_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        if !self.pr.open {
            return false;
        }
        if self.mods.super_key() {
            return false;
        }
        let page = self.pr_area().zip(self.r.as_ref()).map(|(a, r)| (a.h / r.cell(crate::config::FontArea::Editor).1) as usize).unwrap_or(20).saturating_sub(4).max(1);
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => self.pr.open = false,
            Key::Named(NamedKey::ArrowDown) => self.pr_scroll(-1),
            Key::Named(NamedKey::ArrowUp) => self.pr_scroll(1),
            Key::Named(NamedKey::PageDown | NamedKey::Space) => self.pr_scroll(-(page as i32)),
            Key::Named(NamedKey::PageUp) => self.pr_scroll(page as i32),
            Key::Named(NamedKey::ArrowRight) => self.pr_next_change(1),
            Key::Named(NamedKey::ArrowLeft) => self.pr_next_change(-1),
            Key::Character(c) => match c.as_str() {
                "n" | "j" => self.pr_next_change(1),
                "p" | "k" => self.pr_next_change(-1),
                "m" => self.pr_click(PrHit::Mode),
                "e" => self.pr_click(if self.pr.ai.is_some() { PrHit::Explain } else { PrHit::NoAi }),
                "a" => self.pr_click(if self.pr.ai.is_some() { PrHit::ExplainAll } else { PrHit::NoAi }),
                _ => {}
            },
            _ => {}
        }
        self.redraw();
        true
    }

    /// The change "Explain" is about: the step (step mode), the picked one,
    /// or the first one at the top of the view.
    fn pr_current_change(&self) -> Option<(usize, usize)> {
        let valid = |(f, h): (usize, usize)| self.pr.files.get(f).is_some_and(|d| h < d.hunks.len());
        if self.pr.step_mode {
            return Some(self.pr.step).filter(|&c| valid(c));
        }
        if let Some(c) = self.pr.cur.filter(|&c| valid(c)) {
            return Some(c);
        }
        let rows = self.pr_rows(self.pr_cols());
        let mut cur = None;
        for (i, r) in rows.iter().enumerate() {
            if let VRow::Hunk(f, h) = r {
                if i > self.pr.scroll && cur.is_some() {
                    break;
                }
                cur = Some((*f, *h));
            }
        }
        cur
    }

    /// Next / previous change: moves the step, or scrolls to the hunk.
    fn pr_next_change(&mut self, delta: i32) {
        if self.pr.step_mode {
            self.pr_move(delta);
            return;
        }
        let rows = self.pr_rows(self.pr_cols());
        let heads: Vec<usize> = rows.iter().enumerate().filter(|(_, r)| matches!(r, VRow::Hunk(..))).map(|(i, _)| i).collect();
        let s = self.pr.scroll;
        let target = if delta > 0 { heads.iter().find(|&&i| i > s + 1) } else { heads.iter().rev().find(|&&i| i + 1 < s) };
        if let Some(&t) = target {
            self.pr.scroll = t.saturating_sub(1);
            if let VRow::Hunk(f, h) = rows[t] {
                self.pr.cur = Some((f, h));
            }
        }
    }

    pub(super) fn pr_scroll(&mut self, lines: i32) {
        let rows = self.pr_rows(self.pr_cols()).len();
        self.pr.scroll = (self.pr.scroll as i32 - lines).clamp(0, rows.saturating_sub(1) as i32) as usize;
        self.redraw();
    }

    fn pr_cols(&self) -> usize {
        match (self.pr_area(), self.r.as_ref()) {
            (Some(a), Some(r)) => (a.w / r.cell(crate::config::FontArea::Editor).0) as usize,
            _ => 80,
        }
    }

    /// Lines of the diff view for a width of `cols` cells.
    fn pr_rows(&self, cols: usize) -> Vec<VRow> {
        let p = &self.pr;
        let th = &self.theme;
        let mut rows = Vec::new();
        let note_w = cols.saturating_sub(8);
        let push_hunk = |rows: &mut Vec<VRow>, fi: usize, hi: usize, h: &Hunk| {
            rows.push(VRow::Hunk(fi, hi));
            match &h.explain {
                Explain::None => {}
                Explain::Queued => rows.push(VRow::Note("✦ waiting for the agent…".into(), th.sb_muted)),
                Explain::Busy => rows.push(VRow::Note("✦ explaining…".into(), th.sb_muted)),
                Explain::Done(t) => {
                    for l in wrap(t, note_w) {
                        rows.push(VRow::Note(l, th.fg));
                    }
                }
                Explain::Failed(e) => {
                    for l in wrap(&format!("could not explain: {e}"), note_w) {
                        rows.push(VRow::Note(l, th.ansi[1]));
                    }
                }
            }
            let (mut o, mut n) = (h.old_start, h.new_start);
            for (k, t) in &h.lines {
                let (on, nn) = match k {
                    Kind::Add => {
                        n += 1;
                        (None, Some(n - 1))
                    }
                    Kind::Del => {
                        o += 1;
                        (Some(o - 1), None)
                    }
                    _ => {
                        o += 1;
                        n += 1;
                        (Some(o - 1), Some(n - 1))
                    }
                };
                rows.push(VRow::Line(fi, hi, *k, t.clone(), on, nn));
            }
        };
        if p.step_mode {
            let (fi, hi) = p.step;
            if let Some(h) = p.files.get(fi).and_then(|f| f.hunks.get(hi)) {
                rows.push(VRow::File(fi));
                push_hunk(&mut rows, fi, hi, h);
            }
            return rows;
        }
        for (fi, f) in p.files.iter().enumerate() {
            rows.push(VRow::File(fi));
            if f.binary {
                rows.push(VRow::Note("binary file".into(), th.sb_muted));
            }
            for (hi, h) in f.hunks.iter().enumerate() {
                push_hunk(&mut rows, fi, hi, h);
            }
            rows.push(VRow::Blank);
        }
        rows
    }

    /// A pill button at (x, y); returns its rect.
    fn pr_button(&self, r: &mut Renderer, x: f32, y: f32, h: f32, label: &str, color: Rgba, enabled: bool, scale: f32) -> Rect {
        let cw = r.glyphs.cell_w;
        let ch = r.glyphs.cell_h;
        let n = label.chars().count();
        let rect = Rect { x, y, w: (n as f32 + 2.0) * cw, h };
        let hover = enabled && rect.contains(self.mouse.0, self.mouse.1);
        let alpha = if !enabled { 0.08 } else if hover { 0.45 } else { 0.22 };
        r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * scale).round(), with_alpha(color, alpha));
        let fg = if enabled { self.theme.fg } else { self.theme.sb_muted };
        r.text(rect.x + cw, y + ((h - ch) / 2.0).round(), label, fg, false, n);
        rect
    }

    /// The diff view, over the editor and terminal.
    pub(super) fn draw_pr_view(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(crate::config::FontArea::Editor);
        // (self.r is taken while drawing, so self.layout() is not available here.)
        if !self.pr.open {
            return;
        }
        let area = Self::pr_rect(l);
        let th = self.theme.clone();
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let cols = (area.w / cw) as usize;
        let mut hits: Vec<(Rect, Hit)> = Vec::new();
        r.rect(area.x, area.y, area.w, area.h, th.bg);

        // ---- banner
        let bh = (ch * 2.0).round();
        r.rect(area.x, area.y, area.w, bh, mix(th.bg, th.accent, 0.12));
        r.rect(area.x, area.y + bh - l.scale, area.w, l.scale.max(1.0), mix(th.bg, th.accent, 0.35));
        let ty = area.y + ((bh - ch) / 2.0).round();
        let by = area.y + bh * 0.16;
        let bth = bh * 0.68;
        // Buttons, right to left.
        let mut bx = area.x + area.w - cw;
        let all = self.pr.hunks();
        let mut buttons: Vec<(String, PrHit, Rgba, bool)> = vec![("Close  Esc".into(), PrHit::Close, th.sb_muted, true)];
        let mode = if self.pr.step_mode { "All changes" } else { "Change by change" };
        buttons.push((mode.into(), PrHit::Mode, th.accent, !all.is_empty()));
        if self.pr.step_mode {
            let cur = all.iter().position(|x| *x == self.pr.step).unwrap_or(0);
            buttons.push(("Next ›".into(), PrHit::Next, th.accent, cur + 1 < all.len()));
            buttons.push(("‹ Prev".into(), PrHit::Prev, th.accent, cur > 0));
        }
        // Explain the current change / all of them (disabled without an agent).
        let ai = self.pr.ai.is_some();
        let current = self.pr_current_change();
        let cur_state = current.map(|(f, h)| &self.pr.files[f].hunks[h].explain);
        let (one, one_ok) = match cur_state {
            Some(Explain::Busy) => ("✦ Explaining…", false),
            Some(Explain::Queued) => ("✦ Waiting…", false),
            Some(Explain::Done(_)) => ("✦ Explain again", true),
            Some(_) => ("✦ Explain", true),
            None => ("✦ Explain", false),
        };
        let pending = all.iter().filter(|&&(f, h)| matches!(self.pr.files[f].hunks[h].explain, Explain::None | Explain::Failed(_))).count();
        buttons.push(("✦ Explain all".into(), PrHit::ExplainAll, th.accent, ai && pending > 0));
        buttons.push((one.into(), PrHit::Explain, th.accent, ai && one_ok));
        for (label, hit, color, enabled) in buttons {
            let w = (label.chars().count() as f32 + 2.0) * cw;
            bx -= w;
            let rect = self.pr_button(r, bx, by, bth, &label, color, enabled, l.scale);
            if enabled {
                hits.push((rect, Hit::Pr(hit)));
            } else if !ai && matches!(hit, PrHit::Explain | PrHit::ExplainAll) {
                hits.push((rect, Hit::Pr(PrHit::NoAi)));
            }
            bx -= cw * 0.6;
        }
        let mut x = area.x + cw;
        let room = ((bx - x) / cw).max(0.0) as usize;
        let mut used = r.text(x, ty, "◆ ", th.accent, true, 2);
        used += r.text(x + used as f32 * cw, ty, &self.pr.title, th.fg, true, room.saturating_sub(used + 16));
        x += (used + 2) as f32 * cw;
        if !self.pr.files.is_empty() {
            let (a, d) = self.pr.totals();
            let rest = ((bx - x) / cw).max(0.0) as usize;
            let mut s = format!("+{a}");
            if rest > 8 {
                x += (r.text(x, ty, &s, th.ansi[2], false, 8) as f32 + 1.0) * cw;
                s = format!("−{d}");
                x += (r.text(x, ty, &s, th.ansi[1], false, 8) as f32 + 2.0) * cw;
            }
            let info = if let Some(c) = current {
                let cur = all.iter().position(|x| *x == c).unwrap_or(0);
                format!("change {} of {}", cur + 1, all.len())
            } else {
                let n = self.pr.files.len();
                format!("{n} file{} · {} change{}", if n == 1 { "" } else { "s" }, all.len(), if all.len() == 1 { "" } else { "s" })
            };
            let rest = ((bx - x) / cw).max(0.0) as usize;
            r.text(x, ty, &info, th.sb_muted, false, rest);
        }

        // ---- body
        let y0 = area.y + bh + ch * 0.4;
        let body_rows = ((area.y + area.h - y0) / ch).floor().max(1.0) as usize;
        let msg = if self.pr.loading {
            Some(("loading the diff…".to_string(), th.sb_muted))
        } else if let Some(e) = &self.pr.error {
            Some((e.clone(), th.ansi[1]))
        } else if self.pr.files.is_empty() {
            Some(("no changes".to_string(), th.sb_muted))
        } else {
            None
        };
        if let Some((m, c)) = msg {
            for (i, line) in wrap(&m, cols.saturating_sub(4)).iter().enumerate() {
                r.text(area.x + cw * 2.0, y0 + ch * (1 + i) as f32, line, c, false, cols.saturating_sub(4));
            }
            self.hits.extend(hits);
            return;
        }
        let rows = self.pr_rows(cols);
        self.pr.scroll = self.pr.scroll.min(rows.len().saturating_sub(1));
        let green = with_alpha(th.ansi[2], 0.16);
        let red = with_alpha(th.ansi[1], 0.18);
        let ic = self.icons(r);
        let num_w = 5usize;
        for (n, row) in rows.iter().skip(self.pr.scroll).take(body_rows).enumerate() {
            let y = y0 + n as f32 * ch;
            match row {
                VRow::File(fi) => {
                    let f = &self.pr.files[*fi];
                    r.rect(area.x, y, area.w, ch, mix(th.bg, th.fg, 0.07));
                    let (glyph, icolor) = ic.file(f.path.rsplit('/').next().unwrap_or(&f.path));
                    let mut x = area.x + cw;
                    r.text(x, y, &f.status.to_string(), git_status_color(f.status, &th), true, 1);
                    x += cw * 2.0;
                    r.text(x, y, glyph, icolor.map(parse_color).unwrap_or(th.sb_muted), false, 1);
                    x += cw * 2.0;
                    let stats = format!("+{} −{}", f.added, f.removed);
                    let sw = stats.chars().count();
                    let name = match &f.old_path {
                        Some(o) => format!("{o} → {}", f.path),
                        None => f.path.clone(),
                    };
                    let room = cols.saturating_sub(6 + sw + 2);
                    r.text(x, y, &name, th.fg, true, room);
                    let sx = area.x + area.w - (sw as f32 + 1.0) * cw;
                    let plus = format!("+{}", f.added);
                    let pl = r.text(sx, y, &plus, th.ansi[2], false, sw);
                    r.text(sx + (pl + 1) as f32 * cw, y, &format!("−{}", f.removed), th.ansi[1], false, sw);
                }
                VRow::Hunk(fi, hi) => {
                    let h = &self.pr.files[*fi].hunks[*hi];
                    let picked = current == Some((*fi, *hi)) && !self.pr.step_mode;
                    r.rect(area.x, y, area.w, ch, mix(th.bg, th.accent, if picked { 0.22 } else { 0.07 }));
                    if picked {
                        r.rect(area.x, y, (3.0 * l.scale).round(), ch, th.accent);
                    }
                    let mut tag = "";
                    if !matches!(h.explain, Explain::None) {
                        tag = "✦";
                    }
                    let room = cols.saturating_sub(4);
                    let used = r.text(area.x + cw, y, &h.header, if picked { th.fg } else { th.sb_muted }, false, room);
                    if !tag.is_empty() && used + 3 < room {
                        r.text(area.x + cw * (used as f32 + 2.0), y, tag, th.accent, false, 1);
                    }
                    hits.push((Rect { x: area.x, y, w: area.w, h: ch }, Hit::Pr(PrHit::Pick(*fi, *hi))));
                }
                VRow::Note(text, color) => {
                    r.rect(area.x, y, area.w, ch, with_alpha(th.accent, 0.07));
                    r.rect(area.x + cw * 1.5, y, (2.0 * l.scale).round(), ch, th.accent);
                    r.text(area.x + cw * 3.0, y, text, *color, false, cols.saturating_sub(5));
                }
                VRow::Line(fi, hi, kind, text, on, nn) => {
                    hits.push((Rect { x: area.x, y, w: area.w, h: ch }, Hit::Pr(PrHit::Pick(*fi, *hi))));
                    let (bg, sign, sc) = match kind {
                        Kind::Add => (Some(green), "+", th.ansi[2]),
                        Kind::Del => (Some(red), "−", th.ansi[1]),
                        _ => (None, " ", th.sb_muted),
                    };
                    if let Some(bg) = bg {
                        r.rect(area.x, y, area.w, ch, bg);
                    }
                    let num = |v: &Option<usize>| v.map(|v| format!("{v:>w$}", w = num_w - 1)).unwrap_or_default();
                    let nc = mix(th.bg, th.fg, 0.35);
                    r.text(area.x + cw * 0.5, y, &num(on), nc, false, num_w);
                    r.text(area.x + cw * (0.5 + num_w as f32), y, &num(nn), nc, false, num_w);
                    let tx = area.x + cw * (1.0 + 2.0 * num_w as f32);
                    r.text(tx, y, sign, sc, true, 1);
                    let fg = if *kind == Kind::Same { th.sb_fg } else { th.fg };
                    r.text(tx + cw * 2.0, y, &text.replace('\t', "    "), fg, false, cols.saturating_sub(4 + 2 * num_w));
                }
                VRow::Blank => {}
            }
        }
        if rows.len() > body_rows {
            let info = format!("{}–{} of {} · ↑↓ scroll · ←→ changes · e explain · a all", self.pr.scroll + 1, (self.pr.scroll + body_rows).min(rows.len()), rows.len());
            let w = info.chars().count();
            let iy = area.y + area.h - ch;
            r.rect(area.x + area.w - (w as f32 + 2.0) * cw, iy, (w as f32 + 2.0) * cw, ch, th.bg);
            r.text(area.x + area.w - (w as f32 + 1.0) * cw, iy, &info, th.sb_muted, false, w);
        } else if self.pr.step_mode {
            let s = "← → previous / next change · e explain · a explain all · m all changes · Esc close";
            r.text(area.x + cw, area.y + area.h - ch * 1.2, s, th.sb_muted, false, cols.saturating_sub(2));
        }
        self.hits.extend(hits);
    }

    fn pr_panel_rows(&self, inner: usize) -> Vec<PRow> {
        let p = &self.pr;
        let mut rows = vec![PRow::Title("THIS BRANCH"), PRow::Source(0), PRow::Title("PULL REQUESTS")];
        if let Some(e) = &p.prs_err {
            rows.extend(wrap(e, inner.saturating_sub(1)).into_iter().take(4).map(PRow::Note));
        } else if p.prs.is_empty() {
            rows.push(PRow::Note(if p.loaded { "no open pull requests".into() } else { "loading…".into() }));
        }
        rows.extend((0..p.prs.len()).map(|i| PRow::Source(i + 1)));
        if p.sel.is_some() && !p.files.is_empty() {
            rows.push(PRow::Title("FILES"));
            rows.extend((0..p.files.len()).map(PRow::File));
        }
        rows.push(PRow::Title("COMPARE COMMITS"));
        rows.push(PRow::Against);
        rows.extend((0..p.commits.len()).map(PRow::Commit));
        rows
    }

    pub(super) fn draw_review_panel(&mut self, r: &mut Renderer, l: &Layout, sb: Rect, y: f32) {
        r.font(crate::config::FontArea::Files);
        let th = self.theme.clone();
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (sb_bg, sb_fg, sb_active, muted, accent) = (th.sb_bg, th.sb_fg, th.sb_active, th.sb_muted, th.accent);
        let x0 = sb.x + cw;
        let inner = ((sb.w - 2.0 * cw) / cw).floor().max(8.0) as usize;
        let (mx, my) = self.mouse;
        let hover_bg = mix(sb_bg, sb_active, 0.6);
        let mut hits: Vec<(Rect, Hit)> = Vec::new();

        // ---- header + refresh
        let repo_name = self.pr.repo.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.panel_header(r, x0, y, inner.saturating_sub(3), "REVIEW", &repo_name);
        let rx = x0 + (inner as f32 - 2.0) * cw;
        let rect = Rect { x: rx - cw * 0.5, y: y - ch * 0.15, w: cw * 2.0, h: ch * 1.3 };
        let hover = rect.contains(mx, my);
        if hover {
            r.rrect(rect.x, rect.y, rect.w, rect.h, (4.0 * l.scale).round(), hover_bg);
        }
        r.text(rx, y, "⟳", if hover { sb_fg } else { muted }, false, 1);
        hits.push((rect, Hit::Pr(PrHit::Refresh)));

        // ---- which AI explains
        let y = y + ch * 1.4;
        match &self.pr.ai {
            Some(ai) => {
                let used = r.text(x0, y, "✦ ", accent, false, 2);
                r.text(x0 + used as f32 * cw, y, &format!("Explain with {}", ai.label), sb_fg, false, inner.saturating_sub(used));
            }
            None => {
                r.text(x0, y, "✦ no AI agent · Explain is off", muted, false, inner);
            }
        }
        let top = y + ch * 1.5;
        let bottom = sb.h - ch * 0.5;
        if self.pr.repo.is_none() {
            let msg = if !self.pr.loaded { "loading…" } else { "not a git repository" };
            r.text(x0, top, msg, muted, false, inner);
            self.files_rect = Rect::default();
            self.hits.extend(hits);
            return;
        }

        // ---- list
        let rows = self.pr_panel_rows(inner);
        self.files_rect = Rect { x: sb.x, y: top, w: sb.w, h: (bottom - top).max(0.0) };
        let visible = ((bottom - top) / ch).floor().max(0.0) as usize;
        self.pr.list_scroll = self.pr.list_scroll.min(rows.len().saturating_sub(visible));
        let ic = self.icons(r);
        for (n, row) in rows.iter().skip(self.pr.list_scroll).take(visible).enumerate() {
            let ry = top + n as f32 * ch;
            let rect = Rect { x: sb.x, y: ry, w: sb.w, h: ch };
            let hovered = rect.contains(mx, my);
            match row {
                PRow::Title(t) => {
                    r.text(x0, ry + ch * 0.1, t, muted, true, inner);
                }
                PRow::Note(t) => {
                    r.text(x0 + cw, ry, t, muted, false, inner.saturating_sub(1));
                }
                PRow::Against => {
                    if hovered {
                        r.rect(sb.x + l.scale * 4.0, ry, sb.w - l.scale * 8.0, ch, hover_bg);
                    }
                    let x = x0 + cw;
                    let used = r.text(x, ry, "against ", muted, false, inner);
                    let a = self.pr_against().map(|a| short(&a)).unwrap_or_else(|| "—".into());
                    let aw = r.text(x + used as f32 * cw, ry, &a, sb_fg, true, inner.saturating_sub(used + 3));
                    r.text(x + (used + aw + 1) as f32 * cw, ry, "▾", muted, false, 1);
                    hits.push((rect, Hit::Pr(PrHit::Against)));
                }
                PRow::Commit(i) => {
                    let c = &self.pr.commits[*i];
                    let selected = self.pr.sel.as_ref() == Some(&Sel::Commit(c.hash.clone()));
                    let is_base = self.pr.against.as_deref() == Some(c.hash.as_str());
                    if selected {
                        r.rrect(sb.x + l.scale * 4.0, ry, sb.w - l.scale * 8.0, ch, (4.0 * l.scale).round(), sb_active);
                    } else if hovered {
                        r.rect(sb.x + l.scale * 4.0, ry, sb.w - l.scale * 8.0, ch, hover_bg);
                    }
                    let x = x0 + cw;
                    let when = git::ago(c.time);
                    let wn = when.chars().count();
                    let sh: String = c.short.chars().take(7).collect();
                    let hw = r.text(x, ry, &sh, if is_base { th.ansi[3] } else { accent }, is_base, 8);
                    let room = inner.saturating_sub(hw + wn + 3);
                    r.text(x + (hw + 1) as f32 * cw, ry, &c.subject, sb_fg, selected, room);
                    r.text(x0 + (inner - wn) as f32 * cw, ry, &when, muted, false, wn);
                    hits.push((rect, Hit::Pr(PrHit::Commit(*i))));
                }
                PRow::Source(i) => {
                    let selected = match &self.pr.sel {
                        Some(Sel::Branch) => *i == 0,
                        Some(Sel::Pr(k)) => *i == k + 1,
                        _ => false,
                    };
                    if selected {
                        r.rrect(sb.x + l.scale * 4.0, ry, sb.w - l.scale * 8.0, ch, (4.0 * l.scale).round(), sb_active);
                    } else if hovered {
                        r.rect(sb.x + l.scale * 4.0, ry, sb.w - l.scale * 8.0, ch, hover_bg);
                    }
                    let x = x0 + cw;
                    if *i == 0 {
                        let br = if self.pr.branch.is_empty() { "HEAD".to_string() } else { self.pr.branch.clone() };
                        let label = match &self.pr.base {
                            Some(b) => format!("{br} → {}", b.trim_start_matches("origin/")),
                            None => format!("{br} (no base branch)"),
                        };
                        let ahead = format!("↑{}", self.pr.ahead);
                        let aw = ahead.chars().count();
                        r.text(x, ry, ic.panel_git(), accent, false, 1);
                        r.text(x + cw * 2.0, ry, &label, sb_fg, selected, inner.saturating_sub(aw + 4));
                        r.text(x0 + (inner - aw) as f32 * cw, ry, &ahead, th.ansi[2], false, aw);
                    } else if let Some(pr) = self.pr.prs.get(i - 1) {
                        let num = format!("#{}", pr.number);
                        let nw = num.chars().count();
                        r.text(x, ry, &num, accent, false, nw);
                        let au = pr.author.chars().take(12).collect::<String>();
                        let auw = au.chars().count();
                        let room = inner.saturating_sub(nw + auw + 3);
                        r.text(x + (nw + 1) as f32 * cw, ry, &pr.title, sb_fg, selected, room);
                        r.text(x0 + (inner - auw) as f32 * cw, ry, &au, muted, false, auw);
                    }
                    hits.push((rect, Hit::Pr(PrHit::Source(*i))));
                }
                PRow::File(fi) => {
                    let f = &self.pr.files[*fi];
                    if hovered {
                        r.rect(sb.x + l.scale * 4.0, ry, sb.w - l.scale * 8.0, ch, hover_bg);
                    }
                    let (name, dir) = match f.path.rsplit_once('/') {
                        Some((d, n)) => (n, d),
                        None => (f.path.as_str(), ""),
                    };
                    let (glyph, icolor) = ic.file(name);
                    let mut fx = x0 + cw;
                    r.text(fx, ry, glyph, icolor.map(parse_color).unwrap_or(muted), false, 1);
                    fx += cw * 2.0;
                    let stats = format!("+{} −{}", f.added, f.removed);
                    let sw = stats.chars().count();
                    let room = ((sb.x + sb.w - cw - fx) / cw).max(1.0) as usize;
                    let room = room.saturating_sub(sw + 1);
                    let used = r.text(fx, ry, name, git_status_color(f.status, &th), false, room);
                    if !dir.is_empty() && used + 2 < room {
                        r.text(fx + (used + 1) as f32 * cw, ry, dir, muted, false, room - used - 1);
                    }
                    let sx = x0 + (inner - sw) as f32 * cw;
                    let pl = r.text(sx, ry, &format!("+{}", f.added), th.ansi[2], false, sw);
                    r.text(sx + (pl + 1) as f32 * cw, ry, &format!("−{}", f.removed), th.ansi[1], false, sw);
                    hits.push((rect, Hit::Pr(PrHit::File(*fi))));
                }
            }
        }
        self.hits.extend(hits);
    }
}

fn git_status_color(st: char, th: &Theme) -> Rgba {
    match st {
        'A' => th.ansi[2],
        'D' => th.ansi[1],
        'R' => th.ansi[5],
        _ => th.ansi[4],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unified_diff() {
        let d = "diff --git a/src/a.rs b/src/a.rs\n\
                 index 1..2 100644\n\
                 --- a/src/a.rs\n\
                 +++ b/src/a.rs\n\
                 @@ -1,3 +1,4 @@ fn main() {\n \
                 keep\n\
                 -old\n\
                 +new(x)\n\
                 +--flag\n \
                 end\n\
                 \\ No newline at end of file\n\
                 diff --git a/b.txt b/c.txt\n\
                 similarity index 90%\n\
                 rename from b.txt\n\
                 rename to c.txt\n\
                 diff --git a/new.md b/new.md\n\
                 new file mode 100644\n\
                 --- /dev/null\n\
                 +++ b/new.md\n\
                 @@ -0,0 +1 @@\n\
                 +hello\n";
        let f = parse_diff(d);
        assert_eq!(f.len(), 3);
        assert_eq!((f[0].path.as_str(), f[0].added, f[0].removed, f[0].hunks.len()), ("src/a.rs", 2, 1, 1));
        let h = &f[0].hunks[0];
        assert_eq!((h.old_start, h.new_start, h.lines.len()), (1, 1, 5));
        assert_eq!(h.lines[3], (Kind::Add, "--flag".to_string()));
        assert_eq!((f[1].status, f[1].path.as_str(), f[1].old_path.as_deref()), ('R', "c.txt", Some("b.txt")));
        assert_eq!((f[2].status, f[2].added), ('A', 1));
        assert!(hunk_text(h).starts_with("@@ -1,3 +1,4 @@"));
    }

    #[test]
    fn wraps_text() {
        let w = wrap("one two three four five six", 10);
        assert!(w.iter().all(|l| l.chars().count() <= 10));
        assert_eq!(w.join(" "), "one two three four five six");
        assert_eq!(wrap(&"x".repeat(25), 10).len(), 3);
    }
}
