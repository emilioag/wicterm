//! Test runner view, PyCharm style: the results of the tests run in a
//! terminal tab as a tree (file › class › test, with ✓ / ✗ / ⊘ and their
//! durations), a progress bar with "Tests failed: 2, passed: 10 of 12", and
//! the output of the selected test on the right, where `file:line` opens
//! the editor there.
//!
//! The output comes from the daemon's line buffer, the same as the logs
//! view (logs.rs), and testparse.rs reads it. ⇧⌘T shows the view of the
//! active tab; ⌃⇧R runs the tests (the one under the cursor when a test
//! file is open) in a "tests" tab of their own. Rerun, Rerun Failed and the
//! ▶ of a row type the command again, narrowed to those tests.

use super::logs::{fmt_count, one_line, spawn_fetcher, Batch, Fetcher};
use super::run::{command_line, Kind, RunConfig};
use super::testparse::{expected_actual, Run, Runner, Status, Test};
use super::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Runs kept per tab (older ones are dropped).
const MAX_RUNS: usize = 20;
/// Wait this long after Ctrl-C before typing the command again.
const RERUN_DELAY: Duration = Duration::from_millis(450);
/// A new tab's shell gets this long to start before we type into it.
const NEW_TAB_DELAY: Duration = Duration::from_millis(350);
/// Files looked at when searching for a test's source.
const MAX_SCAN: usize = 4000;

#[derive(Clone, Debug, PartialEq)]
pub enum TestHit {
    Rerun,
    RerunFailed,
    Stop,
    ShowPassed,
    ShowSkipped,
    SortDuration,
    ExpandAll,
    CollapseAll,
    PrevRun,
    NextRun,
    Terminal,
    /// A row of the tree (node key).
    Row(String),
    /// Its fold arrow.
    Fold(String),
    /// Its ▶: run that node again.
    RunNode(String),
    /// `file:line` in the output.
    Link(String, u32),
    /// Jump to the selected test's source.
    Source,
    /// Show / hide the expected vs actual diff of the selected test.
    Diff,
    CopyExpected,
    CopyActual,
}

/// Everything the tests views share.
#[derive(Default)]
pub struct Tests {
    pub views: HashMap<TabId, TestView>,
    /// The tab ⌃⇧R runs tests in.
    tab: Option<TabId>,
    /// The last configuration run from here and the line typed for it.
    last: Option<(RunConfig, String)>,
    /// A test configuration started with ▶ (by id): its run tab shows the
    /// tests view once it has one.
    attach: Option<String>,
    pending: Option<Pending>,
    /// Last redraw for the spinners.
    anim: Option<Instant>,
}

struct Pending {
    line: String,
    /// None: a new tab was asked for; it is the one not in `known`.
    tab: Option<TabId>,
    known: Vec<TabId>,
    at: Instant,
}

pub struct TestView {
    pub open: bool,
    runs: Vec<Run>,
    /// Run shown (index into `runs`); None: the latest one.
    shown: Option<usize>,
    /// Block of the run drawn last (the selection is reset when it changes).
    drawn_block: Option<Option<BlockId>>,
    /// Selected node key ("" is the root).
    sel: String,
    /// The first failure was selected for the user once.
    auto_selected: bool,
    /// Nodes folded / unfolded by hand (against their default).
    toggled: HashSet<String>,
    /// Expand All / Collapse All: the default for every node.
    expand: Option<bool>,
    show_passed: bool,
    show_skipped: bool,
    sort_duration: bool,
    scroll: usize,
    out_scroll: usize,
    out_follow: bool,
    /// The output pane shows the expected / actual diff.
    diff_open: bool,
    rows: usize,
    out_rows: usize,
    tree_rect: Rect,
    out_rect: Rect,
    /// Visible nodes of the last drawing (keys), for the arrow keys.
    visible: Vec<String>,
    error: Option<String>,
    fetcher: Option<Fetcher>,
    seen: u64,
    any_block: bool,
    tree: Option<Tree>,
}

impl TestView {
    fn new() -> Self {
        Self {
            open: true,
            runs: Vec::new(),
            shown: None,
            drawn_block: None,
            sel: String::new(),
            auto_selected: false,
            toggled: HashSet::new(),
            expand: None,
            show_passed: true,
            show_skipped: true,
            sort_duration: false,
            scroll: 0,
            out_scroll: 0,
            out_follow: true,
            diff_open: false,
            rows: 20,
            out_rows: 20,
            tree_rect: Rect::default(),
            out_rect: Rect::default(),
            visible: Vec::new(),
            error: None,
            fetcher: None,
            seen: 0,
            any_block: false,
            tree: None,
        }
    }

    /// Runs where a test runner was recognised.
    fn found(&self) -> Vec<usize> {
        (0..self.runs.len()).filter(|&i| self.runs[i].runner.is_some()).collect()
    }

    fn run_index(&self) -> Option<usize> {
        let found = self.found();
        match self.shown {
            Some(i) if found.contains(&i) => Some(i),
            _ => found.last().copied(),
        }
    }

    fn run(&self) -> Option<&Run> {
        self.run_index().map(|i| &self.runs[i])
    }

    fn add(&mut self, lines: &[proto::LogLine]) {
        self.any_block |= lines.iter().any(|l| l.block.is_some());
        for l in lines {
            if self.any_block && l.block.is_none() {
                continue;
            }
            if self.runs.last().is_none_or(|r| r.block != l.block) {
                // A new command: the last one is kept only if it ran tests.
                if self.runs.last().is_some_and(|r| r.runner.is_none()) {
                    self.runs.pop();
                    if self.shown.is_some_and(|s| s >= self.runs.len()) {
                        self.shown = None;
                    }
                }
                self.runs.push(Run::new(l.block, l.ts));
                let found = self.found().len();
                if found > MAX_RUNS {
                    if let Some(first) = self.runs.iter().position(|r| r.runner.is_some()) {
                        self.runs.remove(first);
                        self.shown = self.shown.and_then(|s| s.checked_sub(1));
                    }
                }
            }
            if let Some(r) = self.runs.last_mut() {
                r.push(&l.text, l.ts);
            }
        }
    }

    fn is_open(&self, tree: &Tree, n: usize) -> bool {
        let node = &tree.nodes[n];
        if n == 0 {
            return true;
        }
        let default = match self.expand {
            Some(b) => b,
            None => node.counts[1] > 0 || node.counts[3] > 0 || tree.nodes[0].leaves() <= 80 || node.depth <= 1 && tree.nodes[0].children.len() == 1,
        };
        default != self.toggled.contains(&node.key)
    }

    fn shows(&self, tree: &Tree, n: usize) -> bool {
        let c = tree.nodes[n].counts;
        c[1] + c[3] + if self.show_passed { c[0] } else { 0 } + if self.show_skipped { c[2] } else { 0 } > 0 || n == 0
    }

    /// Visible nodes, in order.
    fn visible_nodes(&self, tree: &Tree) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = vec![0usize];
        while let Some(n) = stack.pop() {
            if !self.shows(tree, n) {
                continue;
            }
            out.push(n);
            if self.is_open(tree, n) {
                for &c in tree.nodes[n].children.iter().rev() {
                    stack.push(c);
                }
            }
        }
        out
    }

    fn select(&mut self, key: String) {
        if self.sel != key {
            self.out_scroll = 0;
            self.diff_open = false;
            self.out_follow = key.is_empty();
        }
        self.sel = key;
        if let Some(row) = self.visible.iter().position(|k| *k == self.sel) {
            let rows = self.rows.max(1);
            if row < self.scroll {
                self.scroll = row;
            } else if row >= self.scroll + rows {
                self.scroll = row + 1 - rows;
            }
        }
    }

    fn toggle(&mut self, key: &str) {
        if !self.toggled.remove(key) {
            self.toggled.insert(key.to_string());
        }
    }
}

// ------------------------------------------------------------------ tree

struct Node {
    name: String,
    /// Path of names from the root, joined by \u{1} ("" for the root).
    key: String,
    depth: usize,
    children: Vec<usize>,
    /// The test of a leaf.
    test: Option<usize>,
    /// Group (first level) and path below it, to run the node again.
    group: Option<String>,
    path: Vec<String>,
    /// passed, failed, skipped, running.
    counts: [usize; 4],
    ms: u64,
    status: Status,
}

impl Node {
    fn leaves(&self) -> usize {
        self.counts.iter().sum()
    }
}

struct Tree {
    nodes: Vec<Node>,
    /// (run index, run version, sort by duration) it was built from.
    built: (usize, u64, bool),
    by_key: HashMap<String, usize>,
}

fn build_tree(run: &Run, built: (usize, u64, bool)) -> Tree {
    let mut nodes = vec![Node {
        name: "Test Results".into(),
        key: String::new(),
        depth: 0,
        children: Vec::new(),
        test: None,
        group: None,
        path: Vec::new(),
        counts: [0; 4],
        ms: 0,
        status: Status::Passed,
    }];
    let mut by_key: HashMap<String, usize> = HashMap::new();
    by_key.insert(String::new(), 0);
    for (ti, t) in run.tests.iter().enumerate() {
        let mut segs: Vec<(String, bool)> = Vec::new();
        if let Some(g) = &t.group {
            segs.push((g.clone(), true));
        }
        segs.extend(t.path.iter().map(|p| (p.clone(), false)));
        if segs.is_empty() {
            segs.push((t.id.clone(), false));
        }
        let mut parent = 0;
        let mut key = String::new();
        for (d, (name, _is_group)) in segs.iter().enumerate() {
            if d > 0 {
                key.push('\u{1}');
            }
            key.push_str(name);
            let n = match by_key.get(&key) {
                Some(&n) => n,
                None => {
                    let n = nodes.len();
                    let below: Vec<String> = segs[..=d].iter().filter(|(_, g)| !g).map(|(s, _)| s.clone()).collect();
                    nodes.push(Node {
                        name: name.clone(),
                        key: key.clone(),
                        depth: d + 1,
                        children: Vec::new(),
                        test: None,
                        group: t.group.clone(),
                        path: below,
                        counts: [0; 4],
                        ms: 0,
                        status: Status::Passed,
                    });
                    nodes[parent].children.push(n);
                    by_key.insert(key.clone(), n);
                    n
                }
            };
            parent = n;
        }
        // Two tests on the same path (rare): the later one wins.
        nodes[parent].test = Some(ti);
    }
    // Sums, from the leaves up (children come after their parents).
    for n in (0..nodes.len()).rev() {
        if let Some(ti) = nodes[n].test {
            let t = &run.tests[ti];
            let slot = match t.status {
                Status::Passed => 0,
                Status::Failed | Status::Error => 1,
                Status::Skipped => 2,
                Status::Running => 3,
            };
            nodes[n].counts[slot] += 1;
            nodes[n].ms += t.duration().unwrap_or(0);
            nodes[n].status = t.status;
        }
        let (mut counts, mut ms) = ([0usize; 4], 0u64);
        for &c in &nodes[n].children {
            for (k, v) in nodes[c].counts.iter().enumerate() {
                counts[k] += v;
            }
            ms += nodes[c].ms;
        }
        if !nodes[n].children.is_empty() {
            for (k, v) in counts.iter().enumerate() {
                nodes[n].counts[k] += v;
            }
            nodes[n].ms += ms;
            let c = nodes[n].counts;
            nodes[n].status = if c[1] > 0 {
                Status::Failed
            } else if c[3] > 0 {
                Status::Running
            } else if c[0] > 0 {
                Status::Passed
            } else {
                Status::Skipped
            };
        }
    }
    if built.2 {
        for n in 0..nodes.len() {
            let mut ch = std::mem::take(&mut nodes[n].children);
            ch.sort_by_key(|&c| std::cmp::Reverse(nodes[c].ms));
            nodes[n].children = ch;
        }
    }
    Tree { nodes, built, by_key }
}

// ------------------------------------------------------------------ commands

/// What to run again: a node of the tree.
struct Target {
    group: Option<String>,
    path: Vec<String>,
    /// The tests under it.
    leaves: Vec<Test>,
    leaf: bool,
}

fn targets_of(tree: &Tree, run: &Run, keys: &[String]) -> Vec<Target> {
    let mut out = Vec::new();
    for k in keys {
        let Some(&n) = tree.by_key.get(k) else { continue };
        let mut leaves = Vec::new();
        let mut stack = vec![n];
        while let Some(m) = stack.pop() {
            if let Some(t) = tree.nodes[m].test {
                leaves.push(run.tests[t].clone());
            }
            stack.extend(tree.nodes[m].children.iter().copied());
        }
        let node = &tree.nodes[n];
        out.push(Target { group: node.group.clone(), path: node.path.clone(), leaves, leaf: node.test.is_some() && node.children.is_empty() });
    }
    out
}

/// Arguments a runner takes to run just these targets.
#[derive(Default, Debug, PartialEq)]
struct Plan {
    /// Flags put right after the runner (cargo: before `--`).
    flags: Vec<String>,
    /// Positional arguments (node ids, packages, files).
    args: Vec<String>,
    /// cargo: libtest's arguments, after `--`.
    after: Vec<String>,
}

fn quote(v: &str) -> String {
    if !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+:@,=".contains(c)) {
        v.to_string()
    } else {
        format!("'{}'", v.replace('\'', "'\\''"))
    }
}

fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// pytest node id of a node: `::` between levels, parameters glued on.
fn pytest_id(path: &[String]) -> String {
    let mut s = String::new();
    for (i, p) in path.iter().enumerate() {
        if i > 0 && !p.starts_with('[') {
            s.push_str("::");
        }
        s.push_str(p);
    }
    s
}

fn plan_for(runner: Runner, targets: &[Target]) -> Plan {
    let mut p = Plan::default();
    match runner {
        Runner::Pytest => {
            for t in targets {
                p.args.push(if t.leaf { t.leaves[0].id.clone() } else { pytest_id(&t.path) });
            }
        }
        Runner::Unittest => {
            for t in targets {
                p.args.push(if t.leaf { t.leaves[0].id.clone() } else { t.path.join(".") });
            }
        }
        Runner::Cargo => {
            let groups: HashSet<Option<&String>> = targets.iter().flat_map(|t| t.leaves.iter().map(|l| l.group.as_ref())).collect();
            if groups.len() == 1 {
                if let Some(Some(g)) = groups.into_iter().next() {
                    if g == "src/lib.rs" {
                        p.flags.push("--lib".into());
                    } else if let Some(name) = g.strip_prefix("tests/").and_then(|n| n.strip_suffix(".rs")) {
                        p.flags.push("--test".into());
                        p.flags.push(name.to_string());
                    } else if g.starts_with("doc-tests") {
                        p.flags.push("--doc".into());
                    } else if g.starts_with("src/") {
                        p.flags.push("--bins".into());
                    }
                }
            }
            let whole_group = targets.iter().any(|t| t.path.is_empty());
            if targets.len() == 1 && !targets[0].leaf && !whole_group {
                // A module: its path is a filter on its own.
                p.after.push(targets[0].path.join("::"));
            } else if !whole_group {
                p.after.push("--exact".into());
                for t in targets {
                    for l in &t.leaves {
                        if !p.after.contains(&l.id) {
                            p.after.push(l.id.clone());
                        }
                    }
                }
            }
        }
        Runner::Go => {
            let mut pkgs: Vec<String> = Vec::new();
            for t in targets {
                for l in &t.leaves {
                    if let Some(g) = &l.group {
                        if !pkgs.contains(g) {
                            pkgs.push(g.clone());
                        }
                    }
                }
            }
            if !targets.iter().any(|t| t.path.is_empty()) {
                let tops: Vec<&String> = {
                    let mut v: Vec<&String> = Vec::new();
                    for t in targets {
                        if let Some(top) = t.path.first() {
                            if !v.contains(&top) {
                                v.push(top);
                            }
                        }
                    }
                    v
                };
                let re = if tops.len() == 1 && targets.iter().all(|t| t.path.len() >= 2) {
                    let subs: Vec<String> = targets.iter().map(|t| regex_escape(&t.path[1])).collect();
                    format!("^{}$/^({})$", regex_escape(tops[0]), subs.join("|"))
                } else if tops.len() == 1 {
                    format!("^{}$", regex_escape(tops[0]))
                } else {
                    format!("^({})$", tops.iter().map(|t| regex_escape(t)).collect::<Vec<_>>().join("|"))
                };
                p.flags.push("-run".into());
                p.flags.push(re);
            }
            p.args = pkgs;
        }
        Runner::Jest | Runner::Vitest => {
            let mut files: Vec<String> = Vec::new();
            for t in targets {
                if let Some(g) = &t.group {
                    if !files.contains(g) {
                        files.push(g.clone());
                    }
                }
            }
            if !targets.iter().any(|t| t.path.is_empty()) {
                let pats: Vec<String> = targets
                    .iter()
                    .map(|t| {
                        let title = regex_escape(&t.path.join(" "));
                        if t.leaf { format!("^{title}$") } else { format!("^{title}( |$)") }
                    })
                    .collect();
                p.flags.push("-t".into());
                p.flags.push(pats.join("|"));
            }
            p.args = files;
        }
    }
    p
}

/// Split a command line into words, keeping each word as written.
fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut esc = false;
    for c in s.chars() {
        if esc {
            cur.push(c);
            esc = false;
            continue;
        }
        match (c, quote) {
            ('\\', q) if q != Some('\'') => {
                cur.push(c);
                esc = true;
            }
            ('\'' | '"', None) => {
                quote = Some(c);
                cur.push(c);
            }
            (c, Some(q)) if c == q => {
                quote = None;
                cur.push(c);
            }
            (' ' | '\t', None) => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn unquoted(w: &str) -> String {
    w.trim_matches(|c| c == '\'' || c == '"').to_string()
}

/// A run configuration whose command runs pytest: its run tab shows the tests view.
/// Not inside quotes (`sh -c '… pytest'`): `-v` and the narrowed tests
/// couldn't be put after it.
pub(super) fn is_pytest(cmd: &str) -> bool {
    cmd.split(" && ").any(|p| {
        let ws = words(p);
        runner_at(&ws, Runner::Pytest).is_some_and(|i| !ws[i].starts_with(['\'', '"']))
    })
}

/// How quiet the project's pytest `addopts` make it (each -q, --quiet less
/// each -v), from pytest.ini, pyproject.toml, setup.cfg or tox.ini in `dir`.
fn addopts_quiet(dir: &Path) -> i32 {
    for f in ["pytest.ini", "pyproject.toml", "setup.cfg", "tox.ini"] {
        let Ok(text) = std::fs::read_to_string(dir.join(f)) else { continue };
        let mut lines = text.lines().skip_while(|l| !l.trim_start().starts_with("addopts"));
        let Some(first) = lines.next() else { continue };
        // The value: this line, and the ones that continue it (indented, or
        // inside a TOML array), up to the next key or section.
        let mut value = first.split_once('=').map(|(_, v)| v.to_string()).unwrap_or_default();
        let mut open = value.contains('[') && !value.contains(']');
        for l in lines {
            let t = l.trim();
            let continues = open || (l.starts_with([' ', '\t']) && !t.is_empty());
            if !continues || t.starts_with('[') && !open {
                break;
            }
            value.push(' ');
            value.push_str(t);
            if t.contains(']') {
                open = false;
            }
        }
        let mut q = 0;
        for w in value.split(|c: char| c.is_whitespace() || c == ',' || c == '"' || c == '\'' || c == '[' || c == ']') {
            match w {
                "--quiet" => q += 1,
                "--verbose" => q -= 1,
                w if w.len() > 1 && w.starts_with('-') && !w.starts_with("--") && w[1..].chars().all(|c| c == 'q') => q += w.len() as i32 - 1,
                w if w.len() > 1 && w.starts_with('-') && !w.starts_with("--") && w[1..].chars().all(|c| c == 'v') => q -= w.len() as i32 - 1,
                _ => {}
            }
        }
        return q;
    }
    0
}

/// `cmd` with `-v` after pytest (the view needs a line per test), unless it
/// asks for verbosity already, and without pytest-sugar. A `-q` in the
/// project's addopts (in `dir`) takes one back: `-vv` then.
pub(super) fn pytest_verbose(cmd: &str, dir: Option<&Path>) -> String {
    let quiet = dir.map(addopts_quiet).unwrap_or(0).max(0) as usize;
    let parts: Vec<&str> = cmd.split(" && ").collect();
    let Some(pi) = parts.iter().rposition(|p| runner_at(&words(p), Runner::Pytest).is_some()) else { return cmd.to_string() };
    let ws = words(parts[pi]);
    let Some(i) = runner_at(&ws, Runner::Pytest) else { return cmd.to_string() };
    let verbose = ws.iter().any(|w| w == "--verbose" || (w.starts_with("-v") && w[1..].chars().all(|c| c == 'v')));
    let sugar = ws.iter().any(|w| w.contains("no:sugar"));
    if verbose && sugar {
        return cmd.to_string();
    }
    let mut out: Vec<String> = ws[..=i].to_vec();
    if !verbose {
        out.push(format!("-{}", "v".repeat(1 + quiet)));
    }
    // pytest-sugar prints its own lines ("path::Class.test ✓ 10% ▉"), which
    // the view doesn't read; blocking it is harmless where it isn't installed.
    if !sugar {
        out.push("-p no:sugar".into());
    }
    out.extend(ws[i + 1..].iter().cloned());
    let mut all: Vec<String> = parts.iter().map(|p| p.to_string()).collect();
    all[pi] = out.join(" ");
    all.join(" && ")
}

/// Where the runner is in the words of a command.
fn runner_at(ws: &[String], runner: Runner) -> Option<usize> {
    let u: Vec<String> = ws.iter().map(|w| unquoted(w)).collect();
    let base = |w: &str| w.rsplit('/').next().unwrap_or(w).to_string();
    (0..u.len()).find(|&i| {
        let w = base(&u[i]);
        let prev = if i > 0 { base(&u[i - 1]) } else { String::new() };
        match runner {
            Runner::Pytest => w == "pytest" || w == "py.test",
            Runner::Unittest => w == "unittest" || (w == "test" && prev == "manage.py"),
            Runner::Cargo => w == "test" && (prev == "cargo" || prev.starts_with('+')),
            Runner::Go => w == "test" && prev == "go",
            Runner::Jest => w == "jest",
            Runner::Vitest => w == "vitest",
        }
    })
}

/// `cmd` narrowed by `plan`: the tests it named are dropped and the plan's
/// put in their place. Only the last `&&` part that runs the tests changes.
fn narrow(cmd: &str, runner: Runner, plan: &Plan, cwd: Option<&Path>) -> String {
    let parts: Vec<&str> = cmd.split(" && ").collect();
    let pi = parts.iter().rposition(|p| runner_at(&words(p), runner).is_some()).unwrap_or(parts.len() - 1);
    let ws = words(parts[pi]);
    let mut out: Vec<String> = Vec::new();
    match runner_at(&ws, runner) {
        None => {
            // `npm test`, `make test`…: pass them on.
            out.extend(ws.iter().cloned());
            let npm = ws.first().is_some_and(|w| ["npm", "yarn", "pnpm", "bun"].contains(&w.as_str()));
            if npm && !ws.iter().any(|w| w == "--") {
                out.push("--".into());
            }
            out.extend(plan.flags.iter().map(|f| quote(f)));
            out.extend(plan.args.iter().map(|a| quote(a)));
        }
        Some(k) => {
            let mut k = k;
            // `vitest run`: keep the subcommand next to it.
            if runner == Runner::Vitest && ws.get(k + 1).is_some_and(|w| w == "run") {
                k += 1;
            }
            out.extend(ws[..=k].iter().cloned());
            out.extend(plan.flags.iter().map(|f| quote(f)));
            let path_like = |w: &str| {
                let u = unquoted(w);
                u.contains('/') || u.contains("::") || u.ends_with(".py") || u.starts_with('.') || cwd.is_some_and(|c| !u.starts_with('-') && c.join(&u).exists())
            };
            // Flags (with their value) the plan replaces.
            let drop_with_value: &[&str] = match runner {
                Runner::Pytest => &["-k", "--deselect"],
                Runner::Unittest => &["-k", "-s", "-p", "-t"],
                Runner::Go => &["-run"],
                Runner::Jest | Runner::Vitest => &["-t", "--testNamePattern"],
                Runner::Cargo => &["--test", "--bin", "--example", "--bench"],
            };
            let drop_alone: &[&str] = match runner {
                Runner::Pytest => &["--lf", "--last-failed", "--ff", "--failed-first"],
                Runner::Unittest => &["discover"],
                Runner::Cargo => &["--lib", "--bins", "--doc", "--tests"],
                _ => &[],
            };
            let cargo_values: &[&str] = &["-p", "--package", "--features", "-F", "--target", "-j", "--jobs", "--manifest-path", "--profile", "--color", "--message-format", "-Z", "--config", "--target-dir"];
            let js_values: &[&str] = &["--config", "-c", "--reporter", "--testTimeout", "--project", "--dir", "--root", "--environment", "--mode"];
            let mut rest = ws[k + 1..].iter().peekable();
            let mut after_dd = false;
            let mut after: Vec<String> = Vec::new();
            let mut prev_flag: Option<String> = None;
            while let Some(w) = rest.next() {
                let u = unquoted(w);
                if runner == Runner::Cargo && u == "--" && !after_dd {
                    after_dd = true;
                    prev_flag = None;
                    continue;
                }
                if after_dd {
                    // libtest: drop filters and --exact, keep its flags.
                    if u.starts_with('-') && u != "--exact" {
                        after.push(w.clone());
                    }
                    continue;
                }
                let flag_name = u.split('=').next().unwrap_or(&u).to_string();
                if drop_with_value.contains(&flag_name.as_str()) {
                    if !u.contains('=') {
                        rest.next();
                    }
                    prev_flag = None;
                    continue;
                }
                if drop_alone.contains(&u.as_str()) {
                    continue;
                }
                if u.starts_with('-') {
                    out.push(w.clone());
                    prev_flag = (!u.contains('=')).then_some(u);
                    continue;
                }
                // A positional word: a test path the plan replaces, or a flag's value.
                let value_of_flag = prev_flag.take().is_some_and(|f| match runner {
                    Runner::Cargo => cargo_values.contains(&f.as_str()),
                    Runner::Jest | Runner::Vitest => js_values.contains(&f.as_str()),
                    _ => !path_like(w),
                });
                let positional = match runner {
                    Runner::Cargo => !value_of_flag,
                    Runner::Unittest => !value_of_flag && (u.contains('.') || u.contains('/')),
                    Runner::Jest | Runner::Vitest => !value_of_flag && (u.contains('/') || u.contains('.')),
                    Runner::Go => !value_of_flag && (u.contains('/') || u.starts_with('.')),
                    Runner::Pytest => !value_of_flag && path_like(w),
                };
                if !positional {
                    out.push(w.clone());
                }
            }
            out.extend(plan.args.iter().map(|a| quote(a)));
            if runner == Runner::Cargo && (!plan.after.is_empty() || !after.is_empty()) {
                out.push("--".into());
                out.extend(after);
                out.extend(plan.after.iter().map(|a| quote(a)));
            }
        }
    }
    let mut parts: Vec<String> = parts.iter().map(|p| p.to_string()).collect();
    parts[pi] = out.join(" ");
    parts.join(" && ")
}

// ------------------------------------------------------------------ project

/// How to run a project's tests: runner, command, Python or not, folder.
fn project_tests(root: &Path, prefer: Option<&str>) -> Option<(Runner, String, bool, PathBuf)> {
    let has = |f: &str| root.join(f).exists();
    let read = |f: &str| std::fs::read_to_string(root.join(f)).unwrap_or_default();
    let python = || -> Option<(Runner, String, bool, PathBuf)> {
        let pytest = has("pytest.ini")
            || has("conftest.py")
            || has("tests/conftest.py")
            || read("pyproject.toml").contains("pytest")
            || read("setup.cfg").contains("pytest")
            || read("tox.ini").contains("pytest")
            || std::fs::read_dir(root).into_iter().flatten().flatten().any(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.starts_with("requirements") && std::fs::read_to_string(e.path()).unwrap_or_default().contains("pytest")
            });
        // pytest installed in the project's virtualenv, or tests written for it
        // (plain `def test_` functions, `import pytest`).
        let in_venv = [".venv", "venv", "env"].iter().any(|v| {
            std::fs::read_dir(root.join(v).join("lib")).into_iter().flatten().flatten().any(|py| py.path().join("site-packages/pytest").exists())
        });
        let written_for_it = || {
            let mut files = Vec::new();
            walk(root, &[".py"], &mut files);
            files.iter().filter(|f| is_test_file(f)).take(50).any(|f| {
                let text = std::fs::read_to_string(f).unwrap_or_default();
                text.contains("import pytest") || text.contains("from pytest") || (text.contains("\ndef test") && !text.contains("unittest"))
            })
        };
        if pytest || in_venv || written_for_it() {
            return Some((Runner::Pytest, "python -m pytest -v".into(), true, root.to_path_buf()));
        }
        if has("manage.py") {
            return Some((Runner::Unittest, "python manage.py test -v 2".into(), true, root.to_path_buf()));
        }
        if has("pyproject.toml") || has("setup.py") || has("tests") {
            return Some((Runner::Unittest, "python -m unittest -v".into(), true, root.to_path_buf()));
        }
        None
    };
    let node = || -> Option<(Runner, String, bool, PathBuf)> {
        let pkg = read("package.json");
        if pkg.is_empty() {
            return None;
        }
        if pkg.contains("\"vitest\"") || has("vitest.config.ts") || has("vitest.config.js") {
            return Some((Runner::Vitest, "npx vitest run --reporter=verbose".into(), false, root.to_path_buf()));
        }
        if pkg.contains("\"jest\"") || has("jest.config.js") || has("jest.config.ts") {
            return Some((Runner::Jest, "npx jest --verbose".into(), false, root.to_path_buf()));
        }
        None
    };
    let rust = || has("Cargo.toml").then(|| (Runner::Cargo, "cargo test".to_string(), false, root.to_path_buf()));
    let go = || has("go.mod").then(|| (Runner::Go, "go test -v ./...".to_string(), false, root.to_path_buf()));
    match prefer {
        Some("py") => python(),
        Some("rs") => rust(),
        Some("go") => go(),
        Some("js" | "ts" | "jsx" | "tsx" | "mjs" | "cjs" | "mts") => node(),
        _ => None,
    }
    .or_else(rust)
    .or_else(go)
    .or_else(node)
    .or_else(python)
}

fn is_test_file(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let in_tests = path.components().any(|c| matches!(c.as_os_str().to_str(), Some("tests" | "test" | "__tests__")));
    name.starts_with("test_")
        || name.ends_with("_test.py")
        || name.ends_with("_test.go")
        || name.contains(".test.")
        || name.contains(".spec.")
        || (in_tests && (name.ends_with(".py") || name.ends_with(".rs") || name.ends_with(".js") || name.ends_with(".ts")))
}

/// The test (or class / module) around line `at` of a file: the plan that runs it.
fn context_plan(runner: Runner, root: &Path, path: &Path, text: &str, at: usize) -> Option<(Plan, String)> {
    let rel = path.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
    let lines: Vec<&str> = text.lines().collect();
    let at = at.min(lines.len().saturating_sub(1));
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut p = Plan::default();
    match runner {
        Runner::Pytest | Runner::Unittest => {
            // The enclosing def test… and its class.
            let mut func: Option<(String, usize)> = None;
            let mut class: Option<String> = None;
            let mut limit = usize::MAX;
            for l in lines[..=at].iter().rev() {
                let t = l.trim_start();
                let ind = indent(l);
                if ind >= limit || t.is_empty() {
                    continue;
                }
                let name = |kw: &str| t.strip_prefix(kw).map(|r| r.split(|c: char| c == '(' || c == ':').next().unwrap_or("").trim().to_string());
                if func.is_none() && class.is_none() {
                    if let Some(n) = name("def ").or_else(|| name("async def ")) {
                        if n.starts_with("test") {
                            func = Some((n, ind));
                            limit = ind;
                            continue;
                        }
                    }
                }
                if let Some(n) = name("class ") {
                    class = Some(n);
                    limit = ind;
                    if ind == 0 {
                        break;
                    }
                    continue;
                }
                if ind == 0 && !t.starts_with('@') && !t.starts_with('#') {
                    break;
                }
                limit = limit.min(ind.max(1));
            }
            let mut segs: Vec<String> = Vec::new();
            if let Some(c) = &class {
                segs.push(c.clone());
            }
            if let Some((f, _)) = &func {
                segs.push(f.clone());
            }
            if runner == Runner::Pytest {
                let mut id = rel.clone();
                for s in &segs {
                    id.push_str("::");
                    id.push_str(s);
                }
                p.args.push(id);
            } else {
                let module = rel.trim_end_matches(".py").replace('/', ".");
                let mut id = module;
                for s in &segs {
                    id.push('.');
                    id.push_str(s);
                }
                p.args.push(id);
            }
            Some((p, segs.last().cloned().unwrap_or_else(|| file_name(path))))
        }
        Runner::Cargo => {
            let mut name = None;
            for (i, l) in lines[..=at].iter().enumerate().rev() {
                let t = l.trim_start();
                if let Some(rest) = t.strip_prefix("fn ").or_else(|| t.strip_prefix("async fn ")).or_else(|| t.strip_prefix("pub fn ")) {
                    let is_test = lines[i.saturating_sub(3)..i].iter().any(|a| a.trim_start().starts_with("#[") && a.contains("test"));
                    if is_test {
                        name = Some(rest.split(['(', '<']).next().unwrap_or("").trim().to_string());
                    }
                    break;
                }
            }
            match name {
                Some(n) => {
                    p.after.push(n.clone());
                    Some((p, n))
                }
                None => {
                    // The file's module: src/gui/logs.rs → gui::logs.
                    let m = rel.trim_start_matches("src/").trim_end_matches(".rs").trim_end_matches("/mod").replace('/', "::");
                    if let Some(t) = rel.strip_prefix("tests/").and_then(|r| r.strip_suffix(".rs")) {
                        p.flags.push("--test".into());
                        p.flags.push(t.to_string());
                    } else if m != "main" && m != "lib" {
                        p.after.push(format!("{m}::"));
                    }
                    Some((p, file_name(path)))
                }
            }
        }
        Runner::Go => {
            let dir = path.parent()?.strip_prefix(root).ok()?.to_string_lossy().to_string();
            let pkg = if dir.is_empty() { ".".to_string() } else { format!("./{dir}") };
            let func = lines[..=at].iter().rev().find_map(|l| l.strip_prefix("func Test").map(|r| format!("Test{}", r.split('(').next().unwrap_or(""))));
            let label = func.clone().unwrap_or_else(|| file_name(path));
            if let Some(f) = func {
                p.flags.push("-run".into());
                p.flags.push(format!("^{}$", regex_escape(&f)));
            }
            p.args.push(pkg);
            Some((p, label))
        }
        Runner::Jest | Runner::Vitest => {
            let title = lines[..=at].iter().rev().find_map(|l| {
                let t = l.trim_start();
                let rest = ["it(", "test(", "it.only(", "test.only(", "describe("].iter().find_map(|k| t.strip_prefix(k))?;
                let q = rest.chars().next()?;
                if !"'\"`".contains(q) {
                    return None;
                }
                Some(rest[1..].split(q).next()?.to_string())
            });
            if let Some(t) = &title {
                p.flags.push("-t".into());
                p.flags.push(regex_escape(t));
            }
            p.args.push(rel);
            Some((p, title.unwrap_or_else(|| file_name(path))))
        }
    }
}

fn on_path(cmd: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

/// Files under `root` with one of `exts`, skipping build and vendor folders.
fn walk(root: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    // The project index has the list already.
    if let Some(ix) = super::index::lookup(root) {
        out.extend(ix.files_with_suffix(root, exts).into_iter().take(MAX_SCAN.saturating_sub(out.len())));
        return;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            if out.len() >= MAX_SCAN {
                return;
            }
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if !name.starts_with('.') && !["target", "node_modules", "venv", "__pycache__", "dist", "build", "vendor"].contains(&name.as_str()) {
                    stack.push(p);
                }
            } else if exts.iter().any(|x| name.ends_with(x)) {
                out.push(p);
            }
        }
    }
}

/// First line (0-based) of `text` that `pred` likes.
fn find_line(text: &str, pred: impl Fn(&str) -> bool) -> Option<u32> {
    text.lines().position(|l| pred(l)).map(|n| n as u32)
}

/// Where a test is defined.
fn find_source(runner: Runner, t: &Test, base: &Path) -> Option<(PathBuf, u32)> {
    let read = |p: &Path| std::fs::read_to_string(p).ok();
    let name = t.path.iter().rev().find(|p| !p.starts_with('[')).cloned().unwrap_or_else(|| t.id.clone());
    let found = match runner {
        Runner::Pytest => {
            let file = base.join(t.id.split("::").next()?);
            let text = read(&file)?;
            let class = t.path.iter().skip(1).find(|p| t.path.len() > 2 && !p.starts_with('[') && **p != name).cloned();
            let start = class.as_ref().and_then(|c| find_line(&text, |l| l.trim_start().starts_with(&format!("class {c}")))).unwrap_or(0) as usize;
            let def = text.lines().skip(start).position(|l| {
                let t = l.trim_start();
                t.starts_with(&format!("def {name}(")) || t.starts_with(&format!("async def {name}("))
            });
            Some((file, def.map(|d| (d + start) as u32).unwrap_or(0)))
        }
        Runner::Unittest => {
            let parts: Vec<&str> = t.id.split('.').collect();
            (1..parts.len()).rev().find_map(|n| {
                let file = base.join(format!("{}.py", parts[..n].join("/")));
                let text = read(&file)?;
                let line = find_line(&text, |l| l.trim_start().starts_with(&format!("def {name}(")))?;
                Some((file, line))
            })
        }
        Runner::Cargo => {
            let mut files = Vec::new();
            walk(base, &[".rs"], &mut files);
            let mods: Vec<&String> = t.path.iter().rev().skip(1).filter(|m| *m != "tests").collect();
            files.sort_by_key(|f| std::cmp::Reverse(mods.iter().filter(|m| f.to_string_lossy().contains(m.as_str())).count()));
            files.iter().find_map(|f| {
                let text = read(f)?;
                let line = find_line(&text, |l| {
                    let t = l.trim_start();
                    t.starts_with(&format!("fn {name}(")) || t.starts_with(&format!("async fn {name}(")) || t.starts_with(&format!("pub fn {name}("))
                })?;
                Some((f.clone(), line))
            })
        }
        Runner::Go => {
            let top = t.path.first()?.clone();
            let mut files = Vec::new();
            walk(base, &["_test.go"], &mut files);
            files.iter().find_map(|f| {
                let text = read(f)?;
                let line = find_line(&text, |l| l.starts_with(&format!("func {top}(")))?;
                Some((f.clone(), line))
            })
        }
        Runner::Jest | Runner::Vitest => {
            let file = base.join(t.group.as_ref()?);
            let text = read(&file)?;
            let q = |c: char| format!("{c}{name}{c}");
            let line = find_line(&text, |l| l.contains(&q('\'')) || l.contains(&q('"')) || l.contains(&q('`'))).unwrap_or(0);
            Some((file, line))
        }
    };
    found.or_else(|| t.loc.as_ref().and_then(|(f, l)| resolve(base, f).map(|p| (p, l.saturating_sub(1)))))
}

/// A file as a runner printed it: absolute, relative to `base`, or a bare
/// name somewhere below it (go prints `x_test.go`).
fn resolve(base: &Path, f: &str) -> Option<PathBuf> {
    let p = Path::new(f);
    if p.is_absolute() {
        if p.exists() {
            return Some(p.to_path_buf());
        }
        // A path in a container (/app/apps/x.py): the same file under base.
        let parts: Vec<_> = p.components().skip(1).collect();
        return (1..parts.len()).map(|i| base.join(parts[i..].iter().collect::<PathBuf>())).find(|c| c.is_file());
    }
    let j = base.join(p);
    if j.exists() {
        return Some(j);
    }
    let ext = p.extension()?.to_string_lossy().to_string();
    let mut files = Vec::new();
    walk(base, &[&format!(".{ext}")], &mut files);
    files.into_iter().find(|c| c.ends_with(p))
}

/// The first `file:line` of an output line: (start char, end char, file, line).
fn find_link(line: &str) -> Option<(usize, usize, String, u32)> {
    // Python: File "x.py", line 12
    if let Some(p) = line.find("File \"") {
        let rest = &line[p + 6..];
        if let Some(q) = rest.find('"') {
            let file = &rest[..q];
            let after = &rest[q..];
            if let Some(n) = after.strip_prefix("\", line ").and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse::<u32>().ok()) {
                let start = line[..p + 6].chars().count();
                return Some((start, start + file.chars().count(), file.to_string(), n));
            }
        }
    }
    const EXTS: [&str; 10] = ["py", "rs", "go", "js", "ts", "jsx", "tsx", "mjs", "cjs", "mts"];
    let mut start = 0usize;
    let chars: Vec<char> = line.chars().collect();
    let sep = |c: char| c.is_whitespace() || "()\"'<>,;[]".contains(c);
    while start < chars.len() {
        while start < chars.len() && sep(chars[start]) {
            start += 1;
        }
        let mut end = start;
        while end < chars.len() && !sep(chars[end]) {
            end += 1;
        }
        let tok: String = chars[start..end].iter().collect();
        let mut it = tok.split(':');
        if let (Some(file), Some(n)) = (it.next(), it.next()) {
            let ext = file.rsplit('.').next().unwrap_or("");
            if file.contains('.') && EXTS.contains(&ext) {
                if let Ok(n) = n.parse::<u32>() {
                    let file = file.trim_start_matches("file://");
                    let len = tok.trim_end_matches(':').chars().count();
                    return Some((start, start + len, file.to_string(), n));
                }
            }
        }
        start = end;
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DKind {
    Same,
    /// Different on both sides.
    Changed,
    /// Only in expected.
    Removed,
    /// Only in actual.
    Added,
}

/// A row of the side-by-side diff: expected on the left, actual on the right.
#[derive(Debug)]
struct DiffRow {
    kind: DKind,
    left: Option<String>,
    right: Option<String>,
    lnum: Option<usize>,
    rnum: Option<usize>,
    /// Char ranges that differ inside a changed line.
    lhl: Vec<(usize, usize)>,
    rhl: Vec<(usize, usize)>,
}

fn diff_rows(exp: &str, act: &str) -> Vec<DiffRow> {
    use similar::{DiffTag, TextDiff};
    let el: Vec<&str> = exp.split('\n').collect();
    let al: Vec<&str> = act.split('\n').collect();
    let d = TextDiff::from_lines(exp, act);
    let mut out = Vec::new();
    let row = |kind, l: Option<usize>, r: Option<usize>| DiffRow {
        kind,
        left: l.map(|i| el.get(i).unwrap_or(&"").to_string()),
        right: r.map(|i| al.get(i).unwrap_or(&"").to_string()),
        lnum: l,
        rnum: r,
        lhl: Vec::new(),
        rhl: Vec::new(),
    };
    for op in d.ops() {
        let (tag, o, n) = op.as_tag_tuple();
        match tag {
            DiffTag::Equal => {
                for (a, b) in o.zip(n) {
                    out.push(row(DKind::Same, Some(a), Some(b)));
                }
            }
            DiffTag::Delete => out.extend(o.map(|a| row(DKind::Removed, Some(a), None))),
            DiffTag::Insert => out.extend(n.map(|b| row(DKind::Added, None, Some(b)))),
            DiffTag::Replace => {
                let (ol, nl) = (o.len(), n.len());
                for k in 0..ol.max(nl) {
                    let (a, b) = (o.clone().nth(k), n.clone().nth(k));
                    let kind = match (a, b) {
                        (Some(_), Some(_)) => DKind::Changed,
                        (Some(_), None) => DKind::Removed,
                        _ => DKind::Added,
                    };
                    let mut r = row(kind, a, b);
                    if let (Some(l), Some(rr)) = (&r.left, &r.right) {
                        let (lh, rh) = inline_changes(l, rr);
                        r.lhl = lh;
                        r.rhl = rh;
                    }
                    out.push(r);
                }
            }
        }
    }
    out
}

/// Char ranges that differ between two versions of a line (none when
/// nearly all of it changed: the line's tint says enough).
fn inline_changes(a: &str, b: &str) -> (Vec<(usize, usize)>, Vec<(usize, usize)>) {
    use similar::{DiffTag, TextDiff};
    let d = TextDiff::from_chars(a, b);
    let (mut l, mut r) = (Vec::new(), Vec::new());
    for op in d.ops() {
        let (tag, o, n) = op.as_tag_tuple();
        match tag {
            DiffTag::Equal => {}
            DiffTag::Delete => l.push((o.start, o.end)),
            DiffTag::Insert => r.push((n.start, n.end)),
            DiffTag::Replace => {
                l.push((o.start, o.end));
                r.push((n.start, n.end));
            }
        }
    }
    let total = |v: &[(usize, usize)]| v.iter().map(|(a, b)| b - a).sum::<usize>();
    let (la, lb) = (a.chars().count().max(1), b.chars().count().max(1));
    if total(&l) * 10 > la * 7 || total(&r) * 10 > lb * 7 {
        return (Vec::new(), Vec::new());
    }
    (l, r)
}

fn fmt_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        let s = ms / 1000;
        let r = ms % 1000;
        if r == 0 { format!("{s} s") } else { format!("{s} s {r} ms") }
    } else {
        format!("{} m {} s", ms / 60_000, (ms % 60_000) / 1000)
    }
}

/// Short form for the tree.
fn fmt_ms_short(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else {
        format!("{} m {} s", ms / 60_000, (ms % 60_000) / 1000)
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ------------------------------------------------------------------ App

impl App {
    fn status_color(&self, s: Status, running: bool) -> Rgba {
        let a = &self.theme.ansi;
        match s {
            Status::Passed => a[10],
            Status::Failed | Status::Error => a[9],
            Status::Skipped => self.theme.sb_muted,
            Status::Running if running => self.theme.accent,
            Status::Running => self.theme.sb_muted,
        }
    }

    fn status_icon(&self, s: Status, running: bool) -> &'static str {
        match s {
            Status::Passed => "✓",
            Status::Failed => "✗",
            Status::Error => "!",
            Status::Skipped => "⊘",
            Status::Running if running => ["◐", "◓", "◑", "◒"][(now_ms() / 150 % 4) as usize],
            Status::Running => "○",
        }
    }

    pub(super) fn tests_visible(&self) -> bool {
        self.active_tab().and_then(|t| self.tests.views.get(&t)).is_some_and(|v| v.open)
    }

    fn active_tests(&mut self) -> Option<&mut TestView> {
        let t = self.active_tab()?;
        self.tests.views.get_mut(&t).filter(|v| v.open)
    }

    /// Open the view of `tab` (its logs view gives way).
    fn tests_open(&mut self, tab: TabId) {
        let v = self.tests.views.entry(tab).or_insert_with(TestView::new);
        v.open = true;
        v.error = None;
        if let Some(l) = self.logs.get_mut(&tab) {
            l.open = false;
        }
        self.focus_editor = false;
        self.logs_tick();
        self.tests_tick();
    }

    /// ⇧⌘T: the active tab's tests, or its terminal again.
    pub(super) fn toggle_tests(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        if self.tests.views.get(&tab).is_some_and(|v| v.open && v.error.is_none()) {
            if let Some(v) = self.tests.views.get_mut(&tab) {
                v.open = false;
            }
        } else {
            if self.terminal_hidden && !self.files.is_empty() {
                self.toggle_terminal();
            }
            self.tests_open(tab);
        }
        self.tests_tick();
        self.redraw();
    }

    /// Start fetching for the view on screen, stop the others.
    pub(super) fn tests_tick(&mut self) {
        // A test configuration's run tab has appeared: show its tests.
        if let Some(id) = self.tests.attach.clone() {
            if let Some(tab) = self.run_tab_of(&id) {
                self.tests.attach = None;
                self.tests.tab = Some(tab);
                self.tests_open(tab);
                return;
            }
        }
        // The tests tab asked for has appeared.
        if let (Some(p), Some(s)) = (&mut self.tests.pending, &self.session) {
            if p.tab.is_none() {
                if let Some(t) = s.tabs.iter().map(|t| t.id).find(|t| !p.known.contains(t)) {
                    p.tab = Some(t);
                    p.at = Instant::now() + NEW_TAB_DELAY;
                    self.tests.tab = Some(t);
                }
            }
        }
        let active = self.active_tab();
        let tabs: HashSet<TabId> = self.session.as_ref().map(|s| s.tabs.iter().map(|t| t.id).collect()).unwrap_or_default();
        self.tests.views.retain(|t, _| tabs.contains(t));
        if self.tests.tab.is_some_and(|t| !tabs.contains(&t)) {
            self.tests.tab = None;
        }
        let proxy = self.proxy.clone();
        for (tab, v) in self.tests.views.iter_mut() {
            let want = v.open && Some(*tab) == active && v.error.is_none();
            if want && v.fetcher.is_none() {
                let since = if v.seen == 0 { 0 } else { v.seen + 1 };
                v.fetcher = Some(spawn_fetcher(*tab, since, proxy.clone(), UserEvent::Tests));
            } else if !want {
                v.fetcher = None;
            }
        }
    }

    pub(super) fn on_tests(&mut self, b: Batch) {
        let Some(v) = self.tests.views.get_mut(&b.tab) else { return };
        if let Some(e) = b.error {
            v.error = Some(e);
            v.fetcher = None;
        } else {
            v.seen = b.lines.last().map(|l| l.seq).unwrap_or(v.seen).max(v.seen);
            v.add(&b.lines);
        }
        if self.active_tab() == Some(b.tab) {
            self.redraw();
        }
    }

    /// Type the waiting command when its time comes; keep spinners turning.
    pub(super) fn tests_timer(&mut self) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        if let Some(p) = &self.tests.pending {
            if p.tab.is_some() && Instant::now() >= p.at {
                let p = self.tests.pending.take()?;
                let tab = p.tab?;
                self.send(ClientMsg::Input { tab, data: format!("{}\r", p.line).into_bytes() });
                self.redraw();
            } else {
                next = Some(p.at.min(Instant::now() + Duration::from_millis(200)));
            }
        }
        if self.tests_visible() && self.tests_running() {
            let due = self.tests.anim.is_none_or(|t| t.elapsed() >= Duration::from_millis(150));
            if due {
                self.tests.anim = Some(Instant::now());
                self.redraw();
            }
            let at = Instant::now() + Duration::from_millis(150);
            next = Some(next.map_or(at, |n| n.min(at)));
        }
        next
    }

    /// The command that printed the shown run is still going.
    fn tests_running(&self) -> bool {
        let Some(tab) = self.active_tab() else { return false };
        let Some(v) = self.tests.views.get(&tab) else { return false };
        match v.run() {
            Some(r) => !self.run_finished(tab, r),
            None => self.shell_block(tab).is_some_and(|b| b.exit.is_none() && b.duration_ms.is_none()),
        }
    }

    fn run_finished(&self, tab: TabId, r: &Run) -> bool {
        if r.done {
            return true;
        }
        match r.block {
            Some(id) => self.blocks.get(&tab).and_then(|bs| bs.iter().find(|b| b.id == id)).is_none_or(|b| b.exit.is_some() || b.duration_ms.is_some()),
            None => now_ms().saturating_sub(r.last_ts) > 3000,
        }
    }

    // ------------------------------------------------------------- running

    /// Type `line` in the tests tab (stopping what runs there), or a new one.
    fn tests_type(&mut self, cwd: &Path, line: String) {
        if self.terminal_hidden && !self.files.is_empty() {
            self.toggle_terminal();
        }
        let alive = self.tests.tab.filter(|t| self.session.as_ref().is_some_and(|s| s.tabs.iter().any(|x| x.id == *t && !x.exited)));
        match alive {
            Some(tab) => {
                self.send(ClientMsg::SelectTab { tab });
                self.send(ClientMsg::ScrollToBottom { tab });
                self.tests_type_in(tab, line);
                self.tests_open(tab);
            }
            None => {
                let known = self.session.as_ref().map(|s| s.tabs.iter().map(|t| t.id).collect()).unwrap_or_default();
                self.tests.tab = None;
                self.tests.pending = Some(Pending { line, tab: None, known, at: Instant::now() + Duration::from_secs(10) });
                self.send(ClientMsg::NewTab { cwd: Some(cwd.to_path_buf()) });
            }
        }
    }

    /// Type `line` in `tab`, after Ctrl-C if something runs there.
    fn tests_type_in(&mut self, tab: TabId, line: String) {
        let busy = self.shell_block(tab).is_some_and(|b| b.exit.is_none() && b.duration_ms.is_none());
        if busy {
            self.send(ClientMsg::Input { tab, data: b"\x03".to_vec() });
            self.tests.pending = Some(Pending { line, tab: Some(tab), known: Vec::new(), at: Instant::now() + RERUN_DELAY });
        } else {
            self.send(ClientMsg::Input { tab, data: format!("{line}\r").into_bytes() });
        }
        if let Some(v) = self.tests.views.get_mut(&tab) {
            v.shown = None;
        }
    }

    /// Run a configuration's command (in its Python environment) in the tests tab.
    fn tests_launch(&mut self, cfg: RunConfig) {
        let env = if cfg.python { self.config_env(&cfg) } else { None };
        let line = command_line(&cfg, env.as_ref());
        self.toast(format!("Test: {}", cfg.name));
        self.tests.last = Some((cfg.clone(), line.clone()));
        self.tests_type(&cfg.cwd, line);
    }

    /// The tests view of `tab` (default: the last tests tab) for agents:
    /// counts, and the failures with their message and place.
    pub(super) fn agent_tests(&self, tab: Option<TabId>) -> Result<serde_json::Value, String> {
        use serde_json::json;
        let tab = tab.or(self.tests.tab).ok_or("no tests have run yet (run_start a test configuration)")?;
        let Some(v) = self.tests.views.get(&tab) else {
            return Err(format!("tab {tab} has no tests view yet"));
        };
        let Some(r) = v.run() else {
            return Ok(json!({"tab": tab, "runner": null, "note": "no test run recognised in this tab yet", "lines_seen": v.runs.last().map(|r| r.lines.len()).unwrap_or(0)}));
        };
        let count = |st: Status| r.tests.iter().filter(|t| t.status == st).count();
        let failed: Vec<serde_json::Value> = r
            .tests
            .iter()
            .filter(|t| matches!(t.status, Status::Failed | Status::Error))
            .take(50)
            .map(|t| {
                json!({
                    "id": t.id,
                    "status": if t.status == Status::Error { "error" } else { "failed" },
                    "message": t.message,
                    "at": t.loc.as_ref().map(|(f, l)| format!("{f}:{l}")),
                })
            })
            .collect();
        Ok(json!({
            "tab": tab,
            "runner": r.runner.map(|x| x.name()),
            "finished": self.run_finished(tab, r),
            "total": r.total,
            "passed": count(Status::Passed),
            "failed": count(Status::Failed),
            "errors": count(Status::Error),
            "skipped": count(Status::Skipped),
            "running": count(Status::Running),
            "summary": r.summary,
            "failures": failed,
        }))
    }

    /// ▶ on a test configuration: `line` runs `cfg` in its run tab; show it
    /// in the tests view, and let Rerun narrow `cfg` (its environment applies).
    pub(super) fn tests_attach(&mut self, cfg: RunConfig, line: String) {
        self.tests.attach = Some(cfg.id.clone());
        self.tests.last = Some((cfg, line));
        self.tests_tick();
    }

    /// The project's own pytest configuration (run.toml), the selected one first.
    fn test_config(&self) -> Option<RunConfig> {
        let ok = |c: &&RunConfig| c.id.starts_with("user:") && is_pytest(&c.command);
        self.run_selected().filter(ok).or_else(|| self.run.configs.iter().find(ok)).cloned()
    }

    /// Run a test configuration (maybe narrowed) as ▶ does: in its run tab,
    /// after its dependencies, shown in the tests view.
    pub(super) fn tests_run_config(&mut self, mut cfg: RunConfig) {
        cfg.command = pytest_verbose(&cfg.command, Some(&cfg.cwd));
        let env = if cfg.python { self.config_env(&cfg) } else { None };
        let line = command_line(&cfg, env.as_ref());
        if self.debug_active() && self.run_tab_of(&cfg.id).is_some() {
            self.debug_disconnect(true);
        }
        self.run_line(&cfg, line.clone(), "Test");
        self.tests_attach(cfg, line);
    }

    /// ⌃⇧R: run the tests: the one under the cursor in a test file, else all.
    pub(super) fn run_tests(&mut self) {
        // A pytest configuration in run.toml: with its environment, env
        // files and dependencies.
        self.run_refresh(false);
        if let Some(mut cfg) = self.test_config() {
            let file = self.files.get(self.active_file).filter(|f| f.untitled == 0).map(|f| (f.path.clone(), f.text(), f.line_of(f.cursor)));
            let editor_focused = self.editor_focused();
            if let Some((path, text, line)) = file.filter(|f| editor_focused && f.0.starts_with(&cfg.cwd) && is_test_file(&f.0)) {
                if let Some((plan, _)) = context_plan(Runner::Pytest, &cfg.cwd, &path, &text, line) {
                    cfg.command = narrow(&cfg.command, Runner::Pytest, &plan, Some(&cfg.cwd));
                }
            }
            self.tests_run_config(cfg);
            return;
        }
        let file = self.files.get(self.active_file).filter(|f| f.untitled == 0).map(|f| (f.path.clone(), f.text(), f.line_of(f.cursor)));
        let root = self
            .project
            .clone()
            .or_else(|| file.as_ref().and_then(|f| f.0.parent().map(Path::to_path_buf)))
            .or_else(|| self.active_tab().and_then(|t| self.session.as_ref()?.tabs.iter().find(|x| x.id == t)?.cwd.clone()));
        let Some(root) = root else {
            self.toast("no project to run tests in");
            return;
        };
        let ext = file.as_ref().and_then(|f| f.0.extension().map(|e| e.to_string_lossy().to_string()));
        let Some((runner, base, python, cwd)) = project_tests(&root, ext.as_deref()) else {
            self.toast("no tests found here (pytest, unittest, cargo, go, jest or vitest)");
            return;
        };
        let kind = match runner {
            Runner::Pytest | Runner::Unittest => Kind::Python,
            Runner::Cargo => Kind::Rust,
            Runner::Go => Kind::Go,
            Runner::Jest | Runner::Vitest => Kind::Node,
        };
        // Outside a project with a chosen environment: its virtualenv, or python3.
        let mut base = base;
        if python && self.run_env().is_none() {
            let venv = [".venv", "venv", "env"].iter().map(|v| cwd.join(v).join("bin/python")).find(|p| p.exists());
            let py = match venv {
                Some(p) => p.strip_prefix(&cwd).map(|r| r.display().to_string()).unwrap_or_else(|_| p.display().to_string()),
                None if !on_path("python") => "python3".into(),
                None => "python".into(),
            };
            if let Some(rest) = base.strip_prefix("python ") {
                base = format!("{py} {rest}");
            }
        }
        let mut cfg = RunConfig {
            id: "tests".into(),
            name: format!("{} (all)", runner.name()),
            command: base.clone(),
            cwd: cwd.clone(),
            env: Vec::new(),
            kind,
            python,
            detail: "Tests".into(),
            environment: None,
            depends_on: Vec::new(),
            compound: Vec::new(),
            ready: None,
            env_file: Vec::new(),
        };
        let editor_focused = self.editor_focused();
        if let Some((path, text, line)) = file.filter(|f| editor_focused && f.0.starts_with(&cwd) && is_test_file(&f.0)) {
            if let Some((plan, label)) = context_plan(runner, &cwd, &path, &text, line) {
                cfg.command = narrow(&base, runner, &plan, Some(&cwd));
                cfg.name = label;
            }
        }
        if self.debug_active() && self.tests.tab.is_some_and(|t| self.is_run_tab(t)) {
            self.debug_disconnect(true);
        }
        self.tests_launch(cfg);
    }

    /// Rerun the shown run: all of it, its failures, or some nodes.
    fn tests_rerun(&mut self, keys: Option<Vec<String>>) {
        let Some(tab) = self.active_tab() else { return };
        let Some(v) = self.tests.views.get_mut(&tab) else { return };
        let Some(ri) = v.run_index() else {
            self.toast("no test run to repeat");
            return;
        };
        let built = (ri, v.runs[ri].version, v.sort_duration);
        if v.tree.as_ref().is_none_or(|t| t.built != built) {
            v.tree = Some(build_tree(&v.runs[ri], built));
        }
        let Some(v) = self.tests.views.get(&tab) else { return };
        let run = &v.runs[ri];
        let tree = v.tree.as_ref().expect("tree");
        let Some(runner) = run.runner else { return };
        let block = run.block.and_then(|id| self.blocks.get(&tab)?.iter().find(|b| b.id == id).cloned());
        let targets = keys.as_ref().map(|k| targets_of(tree, run, k));
        if targets.as_ref().is_some_and(|t| t.is_empty() || t.iter().all(|t| t.leaves.is_empty())) {
            self.toast("no tests to run");
            return;
        }
        let plan = targets.as_ref().map(|t| plan_for(runner, t));
        let what = match &keys {
            None => "all".to_string(),
            Some(k) if k.len() == 1 => k[0].rsplit('\u{1}').next().unwrap_or("").to_string(),
            Some(k) => format!("{} tests", k.len()),
        };
        // Started from here: narrow its configuration, so its environment applies.
        if let Some((cfg, line)) = self.tests.last.clone() {
            // The tab it ran in (a narrowed rerun typed another line there).
            let same = self.tests.tab == Some(tab) || block.as_ref().is_some_and(|b| b.command.trim() == line.trim());
            if same {
                let mut c = cfg.clone();
                if let Some(p) = &plan {
                    c.command = narrow(&cfg.command, runner, p, Some(&cfg.cwd));
                }
                // A test configuration's run tab: as ▶ does, keeping its name.
                if self.run_tab_of(&cfg.id) == Some(tab) {
                    let env = if c.python { self.config_env(&c) } else { None };
                    let l = command_line(&c, env.as_ref());
                    self.run_line_now(&c, l, "Test");
                    if let Some(v) = self.tests.views.get_mut(&tab) {
                        v.shown = None;
                    }
                    return;
                }
                c.name = what;
                let env = if c.python { self.config_env(&c) } else { None };
                let l = command_line(&c, env.as_ref());
                self.toast(format!("Test: {}", c.name));
                self.tests.tab = Some(tab);
                self.tests_type_in(tab, l);
                return;
            }
        }
        let Some(b) = block else {
            self.toast("can't tell which command ran these tests (it needs the shell integration)");
            return;
        };
        let line = match &plan {
            Some(p) => narrow(&b.command, runner, p, b.cwd.as_deref()),
            None => b.command.clone(),
        };
        self.toast(format!("Test: {what}"));
        self.tests_type_in(tab, line);
    }

    fn tests_base_dir(&self, tab: TabId) -> PathBuf {
        let v = self.tests.views.get(&tab);
        let block_cwd = v.and_then(|v| v.run()).and_then(|r| r.block).and_then(|id| self.blocks.get(&tab)?.iter().find(|b| b.id == id)?.cwd.clone());
        block_cwd
            .or_else(|| self.tests.last.as_ref().filter(|_| self.tests.tab == Some(tab)).map(|(c, _)| c.cwd.clone()))
            .or_else(|| self.session.as_ref()?.tabs.iter().find(|x| x.id == tab)?.cwd.clone())
            .or_else(|| self.project.clone())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn tests_open_file(&mut self, path: &Path, line0: u32) {
        if self.terminal_hidden {
            self.toggle_terminal();
        }
        self.jump_to(path, (line0, 0), false);
    }

    /// Open the selected test's definition.
    fn tests_goto_source(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        let base = self.tests_base_dir(tab);
        let Some(v) = self.tests.views.get(&tab) else { return };
        let (Some(run), Some(tree)) = (v.run(), v.tree.as_ref()) else { return };
        let Some(&n) = tree.by_key.get(&v.sel) else { return };
        // A suite: its first test.
        let mut m = n;
        while tree.nodes[m].test.is_none() {
            match tree.nodes[m].children.first() {
                Some(&c) => m = c,
                None => return,
            }
        }
        let Some(ti) = tree.nodes[m].test else { return };
        let t = run.tests[ti].clone();
        let Some(runner) = run.runner else { return };
        let name = tree.nodes[n].name.clone();
        let depth = tree.nodes[n].path.len();
        match find_source(runner, &t, &base) {
            Some((p, l)) => {
                let l = if n != m && runner == Runner::Pytest {
                    // A file or class node: its line, not its first test's.
                    let text = std::fs::read_to_string(&p).unwrap_or_default();
                    find_line(&text, |x| x.trim_start().starts_with(&format!("class {name}"))).unwrap_or(if depth <= 1 { 0 } else { l })
                } else {
                    l
                };
                self.tests_open_file(&p, l);
            }
            None => self.toast(format!("can't find the source of {}", t.name())),
        }
    }

    // ------------------------------------------------------------- input

    pub(super) fn tests_area(&self) -> Option<Rect> {
        if !self.tests_visible() {
            return None;
        }
        let l = self.layout()?;
        if l.term_hidden {
            return None;
        }
        Some(Self::tests_rect(&l))
    }

    fn tests_rect(l: &Layout) -> Rect {
        let y = if l.editor.is_some() { l.grid_y } else { l.top };
        Rect { x: l.term.x, y, w: l.term.w, h: l.term.h - y }
    }

    pub(super) fn tests_click(&mut self, h: TestHit, double: bool) {
        let Some(tab) = self.active_tab() else { return };
        match h {
            TestHit::Rerun => return self.tests_rerun(None),
            TestHit::RerunFailed => {
                let keys = self.tests_failed_keys(tab);
                if keys.is_empty() {
                    self.toast("no failed tests");
                } else {
                    self.tests_rerun(Some(keys));
                }
                return;
            }
            TestHit::RunNode(k) => {
                let keys = if k.is_empty() { None } else { Some(vec![k]) };
                return self.tests_rerun(keys);
            }
            TestHit::Stop => {
                self.send(ClientMsg::Input { tab, data: b"\x03".to_vec() });
                self.tests.pending = None;
                return;
            }
            TestHit::Terminal => return self.toggle_tests(),
            TestHit::Link(f, line) => {
                let base = self.tests_base_dir(tab);
                match resolve(&base, &f) {
                    Some(p) => self.tests_open_file(&p, line.saturating_sub(1)),
                    None => self.toast(format!("{f}: not found")),
                }
                return;
            }
            TestHit::Source => return self.tests_goto_source(),
            TestHit::CopyExpected | TestHit::CopyActual => {
                if let Some((e, a)) = self.tests_selected_diff() {
                    let (text, what) = if h == TestHit::CopyExpected { (e, "expected") } else { (a, "actual") };
                    match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
                        Ok(()) => self.toast(format!("copied {what}")),
                        Err(e) => self.toast(format!("clipboard: {e}")),
                    }
                }
                return;
            }
            _ => {}
        }
        let mut source = false;
        if let Some(v) = self.tests.views.get_mut(&tab) {
            match h {
                TestHit::ShowPassed => v.show_passed = !v.show_passed,
                TestHit::ShowSkipped => v.show_skipped = !v.show_skipped,
                TestHit::SortDuration => v.sort_duration = !v.sort_duration,
                TestHit::ExpandAll => {
                    v.expand = Some(true);
                    v.toggled.clear();
                }
                TestHit::CollapseAll => {
                    v.expand = Some(false);
                    v.toggled.clear();
                    v.scroll = 0;
                }
                TestHit::PrevRun | TestHit::NextRun => {
                    let found = v.found();
                    let cur = v.run_index().and_then(|i| found.iter().position(|&x| x == i)).unwrap_or(0);
                    let to = if h == TestHit::PrevRun { cur.saturating_sub(1) } else { (cur + 1).min(found.len().saturating_sub(1)) };
                    v.shown = if to + 1 == found.len() { None } else { found.get(to).copied() };
                }
                TestHit::Row(k) => {
                    let leaf = v.tree.as_ref().and_then(|t| t.by_key.get(&k).map(|&n| t.nodes[n].children.is_empty())).unwrap_or(false);
                    if double && v.sel == k {
                        if leaf {
                            source = true;
                        } else {
                            v.toggle(&k);
                        }
                    }
                    v.select(k);
                }
                TestHit::Fold(k) => v.toggle(&k),
                TestHit::Diff => {
                    v.diff_open = !v.diff_open;
                    v.out_scroll = 0;
                }
                _ => {}
            }
        }
        if source {
            self.tests_goto_source();
        }
        self.redraw();
    }

    /// Expected / actual of the selected test, when it failed comparing them.
    fn tests_selected_diff(&self) -> Option<(String, String)> {
        let v = self.tests.views.get(&self.active_tab()?)?;
        let (run, tree) = (v.run()?, v.tree.as_ref()?);
        let n = *tree.by_key.get(&v.sel)?;
        let t = &run.tests[tree.nodes[n].test.filter(|_| tree.nodes[n].children.is_empty())?];
        expected_actual(run.runner?, t)
    }

    fn tests_failed_keys(&mut self, tab: TabId) -> Vec<String> {
        let Some(v) = self.tests.views.get(&tab) else { return Vec::new() };
        let Some(tree) = v.tree.as_ref() else { return Vec::new() };
        tree.nodes.iter().filter(|n| n.test.is_some() && n.status.is_bad()).map(|n| n.key.clone()).collect()
    }

    /// Wheel over the view. Returns false outside it.
    pub(super) fn tests_scroll(&mut self, x: f32, y: f32, n: i32) -> bool {
        if !self.tests_area().is_some_and(|a| a.contains(x, y)) {
            return false;
        }
        if let Some(v) = self.active_tests() {
            if v.out_rect.contains(x, y) {
                v.out_scroll = (v.out_scroll as i64 - n as i64).max(0) as usize;
                v.out_follow = false;
            } else {
                let max = v.visible.len().saturating_sub(v.rows.max(1));
                v.scroll = (v.scroll as i64 - n as i64).clamp(0, max as i64) as usize;
            }
        }
        self.redraw();
        true
    }

    /// Keys while the view shows. Returns true if it used the key.
    pub(super) fn tests_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        if !self.tests_visible() || self.editor_focused() {
            return false;
        }
        let ctrl = self.mods.control_key();
        let cmd = self.mods.super_key();
        let tab = self.active_tab();
        if ctrl && !cmd && !self.mods.shift_key() {
            if let Key::Character(c) = &ev.logical_key {
                let b = match c.to_lowercase().as_str() {
                    "c" => Some(3u8),
                    "d" => Some(4),
                    "z" => Some(26),
                    _ => None,
                };
                if let (Some(b), Some(tab)) = (b, tab) {
                    self.send(ClientMsg::Input { tab, data: vec![b] });
                    return true;
                }
            }
        }
        if cmd || ctrl {
            return false;
        }
        let Some(v) = self.active_tests() else { return false };
        let cur = v.visible.iter().position(|k| *k == v.sel);
        let n = v.visible.len();
        let tree_info = |v: &TestView, k: &str| v.tree.as_ref().and_then(|t| t.by_key.get(k).map(|&i| (!t.nodes[i].children.is_empty(), v.is_open(t, i), t.nodes[i].key.rsplit_once('\u{1}').map(|(p, _)| p.to_string()).unwrap_or_default())));
        let mut source = false;
        match &ev.logical_key {
            Key::Named(NamedKey::ArrowDown) => {
                if n > 0 {
                    let to = cur.map_or(0, |c| (c + 1).min(n - 1));
                    v.select(v.visible[to].clone());
                }
            }
            Key::Named(NamedKey::ArrowUp) => {
                if n > 0 {
                    let to = cur.map_or(0, |c| c.saturating_sub(1));
                    v.select(v.visible[to].clone());
                }
            }
            Key::Named(NamedKey::ArrowRight) => {
                let k = v.sel.clone();
                if let Some((true, false, _)) = tree_info(v, &k) {
                    v.toggle(&k);
                } else if let Some(c) = cur.filter(|c| c + 1 < n) {
                    v.select(v.visible[c + 1].clone());
                }
            }
            Key::Named(NamedKey::ArrowLeft) => {
                let k = v.sel.clone();
                match tree_info(v, &k) {
                    Some((true, true, _)) if !k.is_empty() => v.toggle(&k),
                    Some((_, _, parent)) if !k.is_empty() => {
                        let parent = if k.contains('\u{1}') { parent } else { String::new() };
                        v.select(parent);
                    }
                    _ => {}
                }
            }
            Key::Named(NamedKey::Home) => v.select(String::new()),
            Key::Named(NamedKey::End) => {
                if let Some(k) = v.visible.last().cloned() {
                    v.select(k);
                }
            }
            Key::Named(NamedKey::PageDown) => v.out_scroll += v.out_rows.saturating_sub(2).max(1),
            Key::Named(NamedKey::PageUp) => v.out_scroll = v.out_scroll.saturating_sub(v.out_rows.saturating_sub(2).max(1)),
            Key::Named(NamedKey::Enter) => {
                let k = v.sel.clone();
                match tree_info(v, &k) {
                    Some((false, _, _)) => source = true,
                    Some((true, _, _)) => v.toggle(&k),
                    None => {}
                }
            }
            Key::Named(NamedKey::F4) => source = true,
            Key::Character(c) if c.as_str() == "d" => {
                v.diff_open = !v.diff_open;
                v.out_scroll = 0;
            }
            Key::Named(NamedKey::Escape) => return false,
            _ => return true, // never type into the program by accident
        }
        if source {
            self.tests_goto_source();
        }
        self.redraw();
        true
    }

    // ------------------------------------------------------------- drawing

    pub(super) fn draw_tests(&mut self, r: &mut Renderer, l: &Layout) {
        let Some(tab) = self.active_tab() else { return };
        let Some(mut v) = self.tests.views.remove(&tab) else { return };
        self.draw_tests_view(r, l, tab, &mut v);
        self.tests.views.insert(tab, v);
    }

    fn draw_tests_view(&mut self, r: &mut Renderer, l: &Layout, tab: TabId, v: &mut TestView) {
        let th = self.theme.clone();
        let area = Self::tests_rect(l);
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let pad = cw.round();
        let x0 = area.x + pad;
        let w = area.w - 2.0 * pad;
        let line = l.scale.round().max(1.0);
        let (mx, my) = self.mouse;
        let muted = th.sb_muted;
        let border = mix(th.bg, th.fg, 0.12);
        let mut hits: Vec<(Rect, Hit)> = Vec::new();
        let mut y = area.y + (ch * 0.5).round();

        // The run, its tree and whether it goes on.
        let ri = v.run_index();
        let running = match ri {
            Some(i) => !self.run_finished(tab, &v.runs[i]),
            None => false,
        };
        // A newer command is starting (its runner not recognised yet).
        let starting = self
            .shell_block(tab)
            .filter(|b| b.exit.is_none() && b.duration_ms.is_none())
            .filter(|b| ri.is_none_or(|i| v.runs[i].block != Some(b.id)))
            .map(|b| b.command.clone());
        if let Some(i) = ri {
            let built = (i, v.runs[i].version, v.sort_duration);
            if v.tree.as_ref().is_none_or(|t| t.built != built) {
                v.tree = Some(build_tree(&v.runs[i], built));
            }
            let block = Some(v.runs[i].block);
            if v.drawn_block != block {
                v.drawn_block = block;
                v.sel = String::new();
                v.auto_selected = false;
                v.toggled.clear();
                v.expand = None;
                v.scroll = 0;
                v.out_scroll = 0;
                v.out_follow = true;
            }
            // When it ends, show the first failure (as PyCharm does).
            if !running && !v.auto_selected {
                v.auto_selected = true;
                if v.sel.is_empty() {
                    let found = v.tree.as_ref().and_then(|t| {
                        let n = t.nodes.iter().find(|n| n.test.is_some() && n.children.is_empty() && n.status.is_bad())?;
                        Some((n.key.clone(), v.visible_nodes(t).into_iter().map(|n| t.nodes[n].key.clone()).collect::<Vec<_>>()))
                    });
                    if let Some((k, vis)) = found {
                        v.visible = vis;
                        v.select(k);
                    }
                }
            }
        } else {
            v.tree = None;
        }

        // ---- toolbar
        let bh = (ch * 1.5).round();
        let ty = y + ((bh - ch) / 2.0).round();
        let has_run = ri.is_some();
        let failed_any = v.tree.as_ref().is_some_and(|t| t.nodes[0].counts[1] > 0);
        let mut bx = x0;
        let button = |r: &mut Renderer, hits: &mut Vec<(Rect, Hit)>, bx: &mut f32, icon: &str, label: &str, on: bool, enabled: bool, hit: TestHit, color: Rgba| {
            let text = if label.is_empty() { icon.to_string() } else if icon.is_empty() { label.to_string() } else { format!("{icon} {label}") };
            let n = text.chars().count() as f32;
            let bw = (n + 2.0) * cw;
            let rect = Rect { x: *bx, y, w: bw, h: bh };
            let hover = enabled && rect.contains(mx, my);
            let bg = if on { mix(th.bg, color, 0.22) } else if hover { mix(th.bg, th.fg, 0.10) } else { mix(th.bg, th.fg, 0.05) };
            r.rrect(rect.x, rect.y, rect.w, rect.h, bh * 0.25, bg);
            let icol = if !enabled { mix(muted, th.bg, 0.4) } else if on { color } else { color };
            let tcol = if !enabled { mix(muted, th.bg, 0.4) } else if on { color } else { th.fg };
            if !icon.is_empty() {
                r.text(rect.x + cw, ty, icon, icol, false, 2);
                if !label.is_empty() {
                    let ic = icon.chars().count() + 1;
                    r.text(rect.x + cw + ic as f32 * cw, ty, label, tcol, on, label.chars().count());
                }
            } else {
                r.text(rect.x + cw, ty, label, tcol, on, n as usize);
            }
            if enabled {
                hits.push((rect, Hit::Test(hit)));
            }
            *bx += bw + cw * 0.5;
        };
        let green = th.ansi[10];
        let red = th.ansi[9];
        button(r, &mut hits, &mut bx, "▶", "Rerun", false, has_run, TestHit::Rerun, green);
        button(r, &mut hits, &mut bx, "⟳", "Rerun Failed", false, has_run && failed_any, TestHit::RerunFailed, red);
        button(r, &mut hits, &mut bx, "■", "", false, running || starting.is_some(), TestHit::Stop, red);
        bx += cw * 0.6;
        button(r, &mut hits, &mut bx, "✓", "", v.show_passed, true, TestHit::ShowPassed, green);
        button(r, &mut hits, &mut bx, "⊘", "", v.show_skipped, true, TestHit::ShowSkipped, muted);
        button(r, &mut hits, &mut bx, "⏱", "", v.sort_duration, true, TestHit::SortDuration, th.accent);
        button(r, &mut hits, &mut bx, "", "Expand", false, has_run, TestHit::ExpandAll, th.accent);
        button(r, &mut hits, &mut bx, "", "Collapse", false, has_run, TestHit::CollapseAll, th.accent);
        // Right side: runs and back to the terminal.
        let key = self.shortcut_for("toggle_tests");
        let term_label = format!("Terminal {key}").trim().to_string();
        let tn = term_label.chars().count() as f32;
        let mut rx = x0 + w - (tn + 2.0) * cw;
        {
            let rect = Rect { x: rx, y, w: (tn + 2.0) * cw, h: bh };
            let hover = rect.contains(mx, my);
            r.rrect(rect.x, rect.y, rect.w, rect.h, bh * 0.25, if hover { mix(th.bg, th.fg, 0.10) } else { mix(th.bg, th.fg, 0.05) });
            r.text(rect.x + cw, ty, &term_label, th.fg, false, tn as usize);
            hits.push((rect, Hit::Test(TestHit::Terminal)));
        }
        let found = v.found();
        if found.len() > 1 {
            let pos = ri.and_then(|i| found.iter().position(|&x| x == i)).unwrap_or(0);
            let label = format!("Run {} of {}", pos + 1, found.len());
            let n = label.chars().count() as f32;
            let total = (n + 6.0) * cw;
            rx -= total + cw * 0.6;
            if rx > bx {
                let prev = Rect { x: rx, y, w: cw * 2.0, h: bh };
                let next = Rect { x: rx + total - cw * 2.0, y, w: cw * 2.0, h: bh };
                r.rrect(rx, y, total, bh, bh * 0.25, mix(th.bg, th.fg, 0.05));
                for (rect, s, hit, en) in [(prev, "‹", TestHit::PrevRun, pos > 0), (next, "›", TestHit::NextRun, pos + 1 < found.len())] {
                    if en && rect.contains(mx, my) {
                        r.rrect(rect.x, rect.y, rect.w, rect.h, bh * 0.25, mix(th.bg, th.fg, 0.12));
                    }
                    r.text(rect.x + cw * 0.5, ty, s, if en { th.fg } else { mix(muted, th.bg, 0.4) }, false, 1);
                    if en {
                        hits.push((rect, Hit::Test(hit)));
                    }
                }
                r.text(rx + cw * 3.0, ty, &label, muted, false, n as usize);
            }
        }
        y += bh + (ch * 0.5).round();

        // ---- progress bar and status
        let run = ri.map(|i| &v.runs[i]);
        let counts = run.map(|r| r.counts()).unwrap_or([0; 4]);
        let finished_n = counts[0] + counts[1] + counts[2];
        let total = run.map(|r| r.total.unwrap_or(0).max(r.tests.len())).unwrap_or(0);
        let bar_h = (3.0 * line).max(3.0);
        r.rrect(x0, y, w, bar_h, bar_h / 2.0, mix(th.bg, th.fg, 0.08));
        let frac = if total == 0 { if running { 0.0 } else { 1.0 } } else if running { finished_n as f32 / total as f32 } else { 1.0 };
        let bar_col = if counts[1] > 0 { red } else if run.is_some_and(|r| r.tests.is_empty() && !running) { muted } else { green };
        if run.is_some() && frac > 0.0 {
            r.rrect(x0, y, (w * frac.min(1.0)).max(bar_h), bar_h, bar_h / 2.0, bar_col);
        }
        y += bar_h + (ch * 0.4).round();
        let elapsed = run.map(|r| if running { now_ms().saturating_sub(r.started) } else { r.last_ts.saturating_sub(r.started) }).unwrap_or(0);
        let (icon, icon_col, status) = match run {
            None if starting.is_some() => (self.status_icon(Status::Running, true), th.accent, format!("Starting: {}", one_line(starting.as_deref().unwrap_or(""), 80))),
            None => ("", muted, String::new()),
            Some(_) if starting.is_some() => (self.status_icon(Status::Running, true), th.accent, format!("Starting: {}", one_line(starting.as_deref().unwrap_or(""), 80))),
            Some(r) if running => {
                let of = if total > 0 { format!("{} of {}", finished_n, total) } else { finished_n.to_string() };
                let failed = if counts[1] > 0 { format!(", {} failed", counts[1]) } else { String::new() };
                (self.status_icon(Status::Running, true), th.accent, format!("Running {}: {of} tests{failed} – {}", r.runner.map(|x| x.name()).unwrap_or(""), fmt_ms(elapsed)))
            }
            Some(r) if r.tests.is_empty() => (
                "!",
                if r.summary.is_some() { red } else { muted },
                r.summary.clone().map(|s| format!("No tests ran: {s}")).unwrap_or_else(|| "No tests were found".into()),
            ),
            Some(r) => {
                let stopped = counts[3] > 0 && !r.done;
                let mut parts = Vec::new();
                if counts[1] > 0 {
                    parts.push(format!("Tests failed: {}", counts[1]));
                    parts.push(format!("passed: {}", counts[0]));
                } else {
                    parts.push(format!("Tests passed: {}", counts[0]));
                }
                if counts[2] > 0 {
                    parts.push(format!("ignored: {}", counts[2]));
                }
                let lead = if stopped { "Stopped. " } else { "" };
                let s = format!("{lead}{} of {} tests – {}", parts.join(", "), fmt_count(total), fmt_ms(elapsed));
                if counts[1] > 0 {
                    ("✗", red, s)
                } else if stopped {
                    ("■", muted, s)
                } else {
                    ("✓", green, s)
                }
            }
        };
        if !icon.is_empty() {
            r.text(x0, y, icon, icon_col, true, 2);
        }
        r.text(x0 + cw * 2.0, y, &status, if icon_col == muted { muted } else { th.fg }, false, (w / cw) as usize - 2);
        y += ch + (ch * 0.5).round();
        r.rect(area.x, y, area.w, line, border);
        y += line;

        if let Some(e) = &v.error {
            let cols = (w / cw) as usize;
            for (i, s) in super::logs::wrap(e, cols).iter().enumerate() {
                r.text(x0, y + ch + i as f32 * ch, s, red, false, cols);
            }
            self.hits.extend(hits);
            return;
        }
        let Some(i) = ri else {
            let cols = (w / cw) as usize;
            let key = self.shortcut_for("run_tests");
            let msg = if starting.is_some() {
                "Waiting for the test runner's output…".to_string()
            } else {
                format!(
                    "No test runs in this tab yet. Run tests here (pytest -v, python -m unittest -v, cargo test, go test -v, jest --verbose, vitest --reporter=verbose) or press {} to run the project's tests.",
                    if key.is_empty() { "Tests: Run".into() } else { key }
                )
            };
            for (k, s) in super::logs::wrap(&msg, cols).iter().enumerate() {
                r.text(x0, y + ch + k as f32 * ch, s, muted, false, cols);
            }
            self.hits.extend(hits);
            return;
        };

        // ---- tree | output
        let body_h = area.y + area.h - y;
        let tree_w = (area.w * 0.4).max(cw * 34.0).min(area.w * 0.6).round();
        let tree_r = Rect { x: area.x, y, w: tree_w, h: body_h };
        let out_r = Rect { x: area.x + tree_w + line, y, w: area.w - tree_w - line, h: body_h };
        v.tree_rect = tree_r;
        v.out_rect = out_r;
        r.rect(area.x + tree_w, y, line, body_h, border);
        let tree = v.tree.take().expect("tree");
        let run = std::mem::replace(&mut v.runs[i], Run::new(None, 0));
        self.draw_test_tree(r, v, &tree, &run, running, tree_r, &mut hits);
        self.draw_test_output(r, v, &tree, &run, running, out_r, &mut hits);
        v.runs[i] = run;
        v.tree = Some(tree);
        self.hits.extend(hits);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_test_tree(&self, r: &mut Renderer, v: &mut TestView, tree: &Tree, run: &Run, running: bool, t: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let rh = (ch * 1.3).round();
        let (mx, my) = self.mouse;
        let x0 = t.x + cw;
        let cols = ((t.w - 2.0 * cw) / cw).max(10.0) as usize;
        let vis = v.visible_nodes(tree);
        v.visible = vis.iter().map(|&n| tree.nodes[n].key.clone()).collect();
        let y0 = t.y + (ch * 0.3).round();
        let rows = ((t.y + t.h - y0) / rh).floor().max(1.0) as usize;
        v.rows = rows;
        v.scroll = v.scroll.min(vis.len().saturating_sub(rows));
        let root_ms = if running { now_ms().saturating_sub(run.started) } else { run.last_ts.saturating_sub(run.started) };
        for (k, &n) in vis.iter().enumerate().skip(v.scroll).take(rows) {
            let node = &tree.nodes[n];
            let ry = y0 + (k - v.scroll) as f32 * rh;
            let rect = Rect { x: t.x, y: ry, w: t.w, h: rh };
            let sel = v.sel == node.key;
            let hover = rect.contains(mx, my);
            if sel {
                r.rect(rect.x, rect.y, rect.w, rect.h, th.selection);
            } else if hover {
                r.rect(rect.x, rect.y, rect.w, rect.h, mix(th.bg, th.fg, 0.06));
            }
            let ty = ry + ((rh - ch) / 2.0).round();
            let ix = x0 + (node.depth as f32 * 2.0) * cw;
            let suite = !node.children.is_empty();
            if suite && n != 0 {
                let open = v.is_open(tree, n);
                r.text(ix - cw * 1.5, ty, if open { "▾" } else { "▸" }, th.sb_muted, false, 1);
                hits.push((Rect { x: ix - cw * 2.0, y: ry, w: cw * 2.0, h: rh }, Hit::Test(TestHit::Fold(node.key.clone()))));
            }
            let status = if n == 0 && run.tests.is_empty() { if running { Status::Running } else { Status::Skipped } } else { node.status };
            r.text(ix, ty, self.status_icon(status, running), self.status_color(status, running), true, 2);
            // Duration on the right (the ▶ to run it on hover).
            let ms = if n == 0 { root_ms } else { node.ms };
            let dur = if node.counts[3] > 0 && running && n != 0 && !suite { String::new() } else if ms > 0 || n == 0 { fmt_ms_short(ms) } else { String::new() };
            let dn = dur.chars().count();
            let right = x0 + cols as f32 * cw;
            let mut name_room = ((right - (ix + cw * 2.0)) / cw) as usize;
            if hover && !running {
                let b = Rect { x: right - cw * 2.0, y: ry, w: cw * 2.5, h: rh };
                let bh = b.contains(mx, my);
                if bh {
                    r.rrect(b.x, b.y + 1.0, b.w, b.h - 2.0, 3.0, mix(th.bg, th.fg, 0.14));
                }
                r.text(b.x + cw * 0.6, ty, "▶", th.ansi[10], false, 1);
                hits.push((b, Hit::Test(TestHit::RunNode(node.key.clone()))));
                name_room = name_room.saturating_sub(3);
                if dn > 0 && name_room > dn + 4 {
                    r.text(b.x - (dn as f32 + 1.0) * cw, ty, &dur, th.sb_muted, false, dn);
                    name_room = name_room.saturating_sub(dn + 1);
                }
            } else if dn > 0 && name_room > dn + 4 {
                r.text(right - dn as f32 * cw, ty, &dur, th.sb_muted, false, dn);
                name_room = name_room.saturating_sub(dn + 1);
            }
            let name_col = if node.status == Status::Skipped && n != 0 { th.sb_muted } else { th.fg };
            let mut used = r.text(ix + cw * 2.0, ty, &node.name, name_col, n == 0, name_room);
            // Suites: their counts, muted.
            if suite {
                let c = node.counts;
                let mut info = format!(" {}", c[0] + c[1] + c[2] + c[3]);
                if c[1] > 0 {
                    info = format!(" {} failed", c[1]);
                }
                if used + info.chars().count() < name_room {
                    used += r.text(ix + cw * 2.0 + used as f32 * cw, ty, &info, if c[1] > 0 { mix(th.ansi[9], th.bg, 0.2) } else { mix(th.sb_muted, th.bg, 0.3) }, false, name_room - used);
                }
            }
            let _ = used;
            hits.push((rect, Hit::Test(TestHit::Row(node.key.clone()))));
        }
        // Scroll bar.
        let n = vis.len();
        if n > rows {
            let track = t.h - (y0 - t.y);
            let hh = (track * rows as f32 / n as f32).max(ch);
            let yy = y0 + (track - hh) * v.scroll as f32 / (n - rows) as f32;
            r.rrect(t.x + t.w - cw * 0.5, yy, cw * 0.3, hh, cw * 0.15, mix(th.bg, th.fg, 0.25));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_test_output(&self, r: &mut Renderer, v: &mut TestView, tree: &Tree, run: &Run, running: bool, o: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (mx, my) = self.mouse;
        let pad = cw * 1.5;
        let x0 = o.x + pad;
        let cols = ((o.w - 2.0 * pad) / cw).max(10.0) as usize;
        let red = th.ansi[9];
        let mut y = o.y + (ch * 0.5).round();
        let Some(&n) = tree.by_key.get(&v.sel).or(Some(&0)) else { return };
        let node = &tree.nodes[n];

        // ---- header: the node, its duration, why it failed, where.
        let status = if n == 0 && run.tests.is_empty() { if running { Status::Running } else { Status::Skipped } } else { node.status };
        r.text(x0, y, self.status_icon(status, running), self.status_color(status, running), true, 2);
        let title = if n == 0 { format!("{} — {}", node.name, run.runner.map(|x| x.name()).unwrap_or("")) } else { node.name.clone() };
        let used = r.text(x0 + cw * 2.0, y, &title, th.fg, true, cols.saturating_sub(2));
        let dur = if n == 0 {
            fmt_ms(if running { now_ms().saturating_sub(run.started) } else { run.last_ts.saturating_sub(run.started) })
        } else if node.ms > 0 {
            fmt_ms(node.ms)
        } else {
            String::new()
        };
        if !dur.is_empty() && used + 4 + dur.len() < cols {
            r.text(x0 + (used + 4) as f32 * cw, y, &dur, th.sb_muted, false, dur.len());
        }
        y += ch * 1.2;
        let test = node.test.filter(|_| node.children.is_empty()).map(|t| &run.tests[t]);
        let diff = test.and_then(|t| expected_actual(run.runner?, t));
        if diff.is_none() {
            v.diff_open = false;
        }
        if let Some(t) = test {
            if let Some(m) = &t.message {
                let col = if t.status.is_bad() { red } else { th.sb_muted };
                for s in super::logs::wrap(m, cols).iter().take(4) {
                    r.text(x0, y, s, col, false, cols);
                    y += ch;
                }
            }
            // Buttons: go to the test, its failure, run it again.
            let mut bx = x0;
            let mut btn = |r: &mut Renderer, hits: &mut Vec<(Rect, Hit)>, label: &str, hit: TestHit| {
                let nn = label.chars().count() as f32;
                let rect = Rect { x: bx, y: y + ch * 0.1, w: (nn + 2.0) * cw, h: ch * 1.2 };
                if rect.x + rect.w > o.x + o.w - pad {
                    return;
                }
                let hover = rect.contains(mx, my);
                r.rrect(rect.x, rect.y, rect.w, rect.h, 3.0, mix(th.bg, th.fg, if hover { 0.14 } else { 0.07 }));
                r.text(bx + cw, y + ch * 0.2, label, th.fg, false, nn as usize);
                hits.push((rect, Hit::Test(hit)));
                bx += rect.w + cw * 0.5;
            };
            if diff.is_some() {
                btn(r, hits, if v.diff_open { "⇄ Hide Difference  D" } else { "⇄ Show Difference  D" }, TestHit::Diff);
            }
            btn(r, hits, "Go to test  ⏎", TestHit::Source);
            if let Some((f, l)) = &t.loc {
                let short = f.rsplit('/').next().unwrap_or(f);
                btn(r, hits, &format!("{short}:{l}"), TestHit::Link(f.clone(), *l));
            }
            if !running {
                btn(r, hits, "▶ Run", TestHit::RunNode(v.sel.clone()));
            }
            y += ch * 1.6;
        } else if n != 0 {
            let c = node.counts;
            let mut parts = vec![format!("{} tests", c.iter().sum::<usize>())];
            for (k, label) in [(0, "passed"), (1, "failed"), (2, "ignored"), (3, "not finished")] {
                if c[k] > 0 {
                    parts.push(format!("{} {label}", c[k]));
                }
            }
            r.text(x0, y, &parts.join(" · "), th.sb_muted, false, cols);
            y += ch * 1.2;
        } else if let Some(s) = &run.summary {
            r.text(x0, y, s, th.sb_muted, false, cols);
            y += ch * 1.2;
        }
        r.rect(o.x, y, o.w, 1.0, mix(th.bg, th.fg, 0.08));
        y += (ch * 0.4).round();

        if let (true, Some((e, a))) = (v.diff_open, &diff) {
            self.draw_test_diff(r, v, e, a, Rect { x: o.x, y, w: o.w, h: o.y + o.h - y }, hits);
            return;
        }

        // ---- the output
        let lines: Vec<&str> = if n == 0 {
            run.lines.iter().map(String::as_str).collect()
        } else if let Some(t) = test {
            t.output.iter().map(String::as_str).collect()
        } else {
            // A suite: the output of its tests, each under its name.
            let mut out: Vec<&str> = Vec::new();
            let mut stack = vec![n];
            let mut leaves = Vec::new();
            while let Some(m) = stack.pop() {
                if let Some(t) = tree.nodes[m].test {
                    leaves.push(t);
                }
                for &c in tree.nodes[m].children.iter().rev() {
                    stack.push(c);
                }
            }
            for t in leaves {
                let t = &run.tests[t];
                if !t.output.is_empty() {
                    out.push(t.id.as_str());
                    out.extend(t.output.iter().map(String::as_str));
                    out.push("");
                }
            }
            out
        };
        let rows = ((o.y + o.h - y) / ch).floor().max(1.0) as usize;
        v.out_rows = rows;
        let max = lines.len().saturating_sub(rows);
        if v.out_follow && (n == 0 && running) {
            v.out_scroll = max;
        }
        v.out_scroll = v.out_scroll.min(max);
        if lines.is_empty() {
            let msg = match test.map(|t| t.status) {
                Some(Status::Running) if running => "Running…",
                Some(Status::Passed) => "Test passed. It printed nothing (pytest shows a passing test's output with -rP, cargo with --nocapture).",
                Some(_) => "No output.",
                None => "No output.",
            };
            for (k, s) in super::logs::wrap(msg, cols).iter().enumerate() {
                r.text(x0, y + k as f32 * ch, s, th.sb_muted, false, cols);
            }
            return;
        }
        for (k, s) in lines.iter().enumerate().skip(v.out_scroll).take(rows) {
            let ly = y + (k - v.out_scroll) as f32 * ch;
            let tt = s.trim_start();
            let col = if s.starts_with("E ") || tt.starts_with("FAILED") || tt.starts_with("ERROR") || tt.contains("panicked at") || tt.starts_with("--- FAIL") || tt.starts_with("✕") || tt.starts_with("×") || tt.starts_with("AssertionError") || tt.starts_with("Error:") {
                red
            } else if tt.starts_with("PASSED") || tt.starts_with("--- PASS") || tt.ends_with(" ok") || tt.starts_with("✓") {
                th.ansi[10]
            } else if tt.starts_with("SKIPPED") || tt.starts_with("--- SKIP") || tt.starts_with("note:") {
                th.sb_muted
            } else {
                th.fg
            };
            let bold = s.starts_with("> ") || s.starts_with(">   ");
            r.text(x0, ly, s, col, bold, cols);
            if let Some((a, b, file, line_no)) = find_link(s) {
                if a < cols {
                    let b = b.min(cols);
                    let lr = Rect { x: x0 + a as f32 * cw, y: ly, w: (b - a) as f32 * cw, h: ch };
                    let hover = lr.contains(mx, my);
                    let piece: String = s.chars().skip(a).take(b - a).collect();
                    r.rect(lr.x, lr.y, lr.w, lr.h, th.bg);
                    r.text(lr.x, ly, &piece, th.accent, hover, b - a);
                    r.rect(lr.x, ly + ch - 1.0, lr.w, 1.0, if hover { th.accent } else { with_alpha(th.accent, 0.45) });
                    hits.push((lr, Hit::Test(TestHit::Link(file, line_no))));
                }
            }
        }
        // Scroll bar.
        if lines.len() > rows {
            let track = o.y + o.h - y;
            let hh = (track * rows as f32 / lines.len() as f32).max(ch);
            let yy = y + (track - hh) * v.out_scroll as f32 / max.max(1) as f32;
            r.rrect(o.x + o.w - cw * 0.5, yy, cw * 0.3, hh, cw * 0.15, mix(th.bg, th.fg, 0.25));
        }
    }

    /// Expected | Actual side by side, as PyCharm's comparison window.
    fn draw_test_diff(&self, r: &mut Renderer, v: &mut TestView, exp: &str, act: &str, o: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (mx, my) = self.mouse;
        let (red, green) = (th.ansi[9], th.ansi[10]);
        let rows_all = diff_rows(exp, act);
        let changes = rows_all.iter().filter(|r| r.kind != DKind::Same).count();
        let half = (o.w / 2.0).floor();
        let gut = 4.0 * cw;
        let mut y = o.y + (ch * 0.2).round();
        // Column titles, each with its copy button.
        for (k, (title, col, hit)) in [("Expected", red, TestHit::CopyExpected), ("Actual", green, TestHit::CopyActual)].into_iter().enumerate() {
            let x = o.x + k as f32 * half + cw;
            r.text(x, y, title, col, true, 10);
            let label = "Copy";
            let b = Rect { x: o.x + (k + 1) as f32 * half - cw * 7.0, y: y - ch * 0.1, w: cw * 6.0, h: ch * 1.2 };
            let hover = b.contains(mx, my);
            r.rrect(b.x, b.y, b.w, b.h, 3.0, mix(th.bg, th.fg, if hover { 0.14 } else { 0.07 }));
            r.text(b.x + cw, y, label, th.fg, false, 4);
            hits.push((b, Hit::Test(hit)));
        }
        let info = if changes == 1 { "1 difference".to_string() } else { format!("{changes} differences") };
        let n = info.chars().count();
        r.text(o.x + half - (n as f32 + 9.0) * cw, y, &info, th.sb_muted, false, n);
        y += ch * 1.3;
        r.rect(o.x, y, o.w, 1.0, mix(th.bg, th.fg, 0.08));
        y += 1.0;
        let rows = ((o.y + o.h - y) / ch).floor().max(1.0) as usize;
        v.out_rows = rows;
        let max = rows_all.len().saturating_sub(rows);
        v.out_scroll = v.out_scroll.min(max);
        let cells = ((half - gut - cw * 1.5) / cw).max(4.0) as usize;
        for (k, row) in rows_all.iter().enumerate().skip(v.out_scroll).take(rows) {
            let ly = y + (k - v.out_scroll) as f32 * ch;
            for side in 0..2 {
                let (text, num, hl, tint) = if side == 0 { (&row.left, row.lnum, &row.lhl, red) } else { (&row.right, row.rnum, &row.rhl, green) };
                let x = o.x + side as f32 * half;
                let tx = x + gut;
                match text {
                    None => r.rect(x, ly, half, ch, mix(th.bg, th.fg, 0.03)),
                    Some(t) => {
                        if row.kind != DKind::Same {
                            r.rect(x, ly, half, ch, mix(th.bg, tint, 0.13));
                            for &(a, b) in hl {
                                if a >= cells {
                                    continue;
                                }
                                let b = b.min(cells).max(a + 1);
                                r.rect(tx + a as f32 * cw, ly, (b - a) as f32 * cw, ch, mix(th.bg, tint, 0.38));
                            }
                        }
                        if let Some(nu) = num {
                            let s = (nu + 1).to_string();
                            r.text(tx - (s.len() as f32 + 1.0) * cw, ly, &s, mix(th.sb_muted, th.bg, 0.3), false, s.len());
                        }
                        r.text(tx, ly, &t.replace('\t', "    "), th.fg, false, cells);
                    }
                }
            }
        }
        r.rect(o.x + half, y, 1.0, o.y + o.h - y, mix(th.bg, th.fg, 0.12));
        if rows_all.len() > rows {
            let track = o.y + o.h - y;
            let hh = (track * rows as f32 / rows_all.len() as f32).max(ch);
            let yy = y + (track - hh) * v.out_scroll as f32 / max.max(1) as f32;
            r.rrect(o.x + o.w - cw * 0.5, yy, cw * 0.3, hh, cw * 0.15, mix(th.bg, th.fg, 0.25));
        }
    }

    /// "✓ Tests ⇧⌘T" over the terminal when its last command ran tests.
    pub(super) fn draw_tests_pill(&mut self, r: &mut Renderer, l: &Layout) {
        let Some(tab) = self.active_tab() else { return };
        let Some(b) = self.shell_block(tab) else { return };
        let cmd = format!(" {} ", b.command);
        let tests = [" pytest", "py.test", "unittest", "manage.py test", "cargo test", "go test", " jest", "vitest", "npm test", "yarn test", "pnpm test", "npm run test"].iter().any(|k| cmd.contains(k));
        let alt = self.frame.as_ref().is_some_and(|f| f.mode & mode::ALT_SCREEN != 0);
        let (mx, my) = self.mouse;
        let over = l.term.contains(mx, my) && my >= l.grid_y;
        if !tests || alt || !over || l.term_hidden {
            return;
        }
        let running = b.exit.is_none() && b.duration_ms.is_none();
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        // Left of the logs pill when that one shows.
        let mut right = l.term.x + l.term.w - cw * 1.5;
        if running {
            let logs = format!("≡ Logs {}", self.shortcut_for("toggle_logs"));
            right -= (logs.chars().count() as f32 + 2.0) * cw + cw * 0.6;
        }
        let failed = b.exit.is_some_and(|e| e != 0);
        let key = self.shortcut_for("toggle_tests");
        let icon = if running { "◐" } else if failed { "✗" } else { "✓" };
        let label = format!("{icon} Tests {key}");
        let n = label.chars().count() as f32;
        let w = (n + 2.0) * cw;
        let rect = Rect { x: right - w, y: l.grid_y + ch * 0.3, w, h: ch * 1.4 };
        let hover = rect.contains(mx, my);
        let th = &self.theme;
        let layer = r.layer;
        r.layer = Layer::Overlay;
        r.rrect(rect.x, rect.y, rect.w, rect.h, rect.h / 2.0, if hover { th.accent } else { mix(th.bg, th.fg, 0.12) });
        let col = if hover { th.bg } else if failed { th.ansi[9] } else if running { th.accent } else { th.ansi[10] };
        r.text(rect.x + cw, rect.y + ch * 0.2, icon, col, false, 1);
        r.text(rect.x + cw * 2.0, rect.y + ch * 0.2, &label[icon.len()..], if hover { th.bg } else { th.fg }, false, n as usize);
        r.layer = layer;
        self.hits.push((rect, Hit::Action("toggle_tests")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::testparse::pytest_path;

    fn test(id: &str, group: Option<&str>, path: &[&str]) -> Test {
        Test::new(id, group.map(str::to_string), path.iter().map(|s| s.to_string()).collect())
    }

    fn leaf(id: &str, group: Option<&str>, path: &[&str]) -> Target {
        Target { group: group.map(str::to_string), path: path.iter().map(|s| s.to_string()).collect(), leaves: vec![test(id, group, path)], leaf: true }
    }

    #[test]
    fn pytest_configurations() {
        assert!(is_pytest("pytest --reuse-db"));
        assert!(is_pytest("python -m pytest -x"));
        assert!(is_pytest("uv run pytest"));
        assert!(!is_pytest("python manage.py runserver"));
        assert!(!is_pytest("sh -c 'pytest'"));
        assert_eq!(pytest_verbose("pytest --reuse-db -n auto", None), "pytest -v -p no:sugar --reuse-db -n auto");
        assert_eq!(pytest_verbose("python -m pytest -vv", None), "python -m pytest -p no:sugar -vv");
        assert_eq!(pytest_verbose("pytest -v -p no:sugar", None), "pytest -v -p no:sugar");
        assert_eq!(pytest_verbose("rm -f x && pytest tests/a.py", None), "rm -f x && pytest -v -p no:sugar tests/a.py");
        // Narrowed to one test it keeps its options.
        let t = [leaf("tests/a.py::test_x", None, &["tests/a.py", "test_x"])];
        let n = narrow(&pytest_verbose("pytest --reuse-db", None), Runner::Pytest, &plan_for(Runner::Pytest, &t), None);
        assert!(n.starts_with("pytest -v -p no:sugar --reuse-db") && n.contains("tests/a.py::test_x"), "{n}");
    }

    #[test]
    fn quiet_addopts_get_more_v() {
        let d = std::env::temp_dir().join(format!("wicterm-addopts-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("pyproject.toml"), "[tool.pytest.ini_options]\naddopts = [\n  \"-q\",\n  \"--reuse-db\",\n]\ntestpaths = [\"tests\"]\n").unwrap();
        assert_eq!(pytest_verbose("pytest", Some(&d)), "pytest -vv -p no:sugar");
        std::fs::remove_file(d.join("pyproject.toml")).unwrap();
        std::fs::write(d.join("pytest.ini"), "[pytest]\naddopts = --ds=config.settings.test\n    -p no:warnings -qq\npython_files = tests.py\n").unwrap();
        assert_eq!(addopts_quiet(&d), 2);
        std::fs::write(d.join("pytest.ini"), "[pytest]\naddopts = --reuse-db\n").unwrap();
        assert_eq!(pytest_verbose("pytest", Some(&d)), "pytest -v -p no:sugar");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn container_paths_resolve() {
        let root = std::env::temp_dir().join(format!("wicterm-tv-{}", std::process::id()));
        std::fs::create_dir_all(root.join("apps/api")).unwrap();
        std::fs::write(root.join("apps/api/x.py"), "").unwrap();
        assert_eq!(resolve(&root, "/app/apps/api/x.py"), Some(root.join("apps/api/x.py")));
        assert_eq!(resolve(&root, "/app/nope.py"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn narrowing() {
        let t = [leaf("tests/a.py::test_x", None, &["tests/a.py", "test_x"]), leaf("tests/a.py::T::test_y[1]", None, &["tests/a.py", "T", "test_y", "[1]"])];
        let p = plan_for(Runner::Pytest, &t);
        assert_eq!(narrow("cd /p && python -m pytest -v -k slow tests/ -n 4", Runner::Pytest, &p, None), "cd /p && python -m pytest -v -n 4 tests/a.py::test_x 'tests/a.py::T::test_y[1]'");
        assert_eq!(pytest_id(&["tests/a.py".into(), "test_y".into(), "[1]".into()]), "tests/a.py::test_y[1]");
        assert_eq!(pytest_path("a.py::t[x]"), vec!["a.py", "t", "[x]"]);

        let c = [leaf("gui::a::t1", Some("src/main.rs"), &["gui", "a", "t1"]), leaf("gui::b::t2", Some("src/main.rs"), &["gui", "b", "t2"])];
        let p = plan_for(Runner::Cargo, &c);
        assert_eq!(narrow("cargo test -p foo old_filter -- --nocapture", Runner::Cargo, &p, None), "cargo test --bins -p foo -- --nocapture --exact gui::a::t1 gui::b::t2");
        let m = Target { group: Some("src/lib.rs".into()), path: vec!["gui".into(), "logs".into()], leaves: vec![test("gui::logs::t", Some("src/lib.rs"), &["gui", "logs", "t"])], leaf: false };
        assert_eq!(narrow("cargo test", Runner::Cargo, &plan_for(Runner::Cargo, &[m]), None), "cargo test --lib -- gui::logs");

        let g = [leaf("TestA/neg", Some("ex.com/m/math"), &["TestA", "neg"]), leaf("TestA/zero", Some("ex.com/m/math"), &["TestA", "zero"])];
        let p = plan_for(Runner::Go, &g);
        assert_eq!(narrow("go test -v -count=1 ./...", Runner::Go, &p, None), "go test -run '^TestA$/^(neg|zero)$' -v -count=1 ex.com/m/math");

        let j = [leaf("math adds", Some("src/a.test.js"), &["math", "adds"])];
        assert_eq!(narrow("npx jest --verbose", Runner::Jest, &plan_for(Runner::Jest, &j), None), "npx jest -t '^math adds$' --verbose src/a.test.js");
        assert_eq!(narrow("npm test", Runner::Jest, &plan_for(Runner::Jest, &j), None), "npm test -- -t '^math adds$' src/a.test.js");
        assert_eq!(narrow("npx vitest run --reporter=verbose", Runner::Vitest, &plan_for(Runner::Vitest, &j), None), "npx vitest run -t '^math adds$' --reporter=verbose src/a.test.js");

        let u = [leaf("tests.test_m.T.test_a", None, &["tests.test_m", "T", "test_a"])];
        assert_eq!(narrow("python manage.py test -v 2 app.tests", Runner::Unittest, &plan_for(Runner::Unittest, &u), None), "python manage.py test -v 2 tests.test_m.T.test_a");
        assert_eq!(narrow("python -m unittest discover -v -s tests", Runner::Unittest, &plan_for(Runner::Unittest, &u), None), "python -m unittest -v tests.test_m.T.test_a");
    }

    #[test]
    fn context() {
        let root = Path::new("/p");
        let py = "import x\n\nclass TestA:\n    def helper(self):\n        pass\n\n    def test_one(self):\n        assert 1\n\n\ndef test_two():\n    assert 2\n";
        let (p, label) = context_plan(Runner::Pytest, root, Path::new("/p/tests/test_a.py"), py, 7).unwrap();
        assert_eq!((p.args, label.as_str()), (vec!["tests/test_a.py::TestA::test_one".to_string()], "test_one"));
        let (p, _) = context_plan(Runner::Pytest, root, Path::new("/p/tests/test_a.py"), py, 11).unwrap();
        assert_eq!(p.args, vec!["tests/test_a.py::test_two".to_string()]);
        let (p, _) = context_plan(Runner::Pytest, root, Path::new("/p/tests/test_a.py"), py, 3).unwrap();
        assert_eq!(p.args, vec!["tests/test_a.py::TestA".to_string()]);
        let (p, _) = context_plan(Runner::Unittest, root, Path::new("/p/tests/test_a.py"), py, 7).unwrap();
        assert_eq!(p.args, vec!["tests.test_a.TestA.test_one".to_string()]);

        let rs = "mod tests {\n    #[test]\n    fn queries() {\n        assert!(true);\n    }\n}\n";
        let (p, _) = context_plan(Runner::Cargo, root, Path::new("/p/src/gui/logs.rs"), rs, 3).unwrap();
        assert_eq!(p.after, vec!["queries".to_string()]);
        let (p, _) = context_plan(Runner::Cargo, root, Path::new("/p/src/gui/logs.rs"), rs, 0).unwrap();
        assert_eq!(p.after, vec!["gui::logs::".to_string()]);

        let go = "package m\n\nfunc TestAdd(t *testing.T) {\n\tt.Log(1)\n}\n";
        let (p, _) = context_plan(Runner::Go, root, Path::new("/p/math/m_test.go"), go, 3).unwrap();
        assert_eq!((p.flags, p.args), (vec!["-run".to_string(), "^TestAdd$".to_string()], vec!["./math".to_string()]));

        let js = "describe('math', () => {\n  it('adds', () => {\n    expect(1).toBe(1)\n  })\n})\n";
        let (p, _) = context_plan(Runner::Jest, root, Path::new("/p/src/a.test.js"), js, 2).unwrap();
        assert_eq!((p.flags, p.args), (vec!["-t".to_string(), "adds".to_string()], vec!["src/a.test.js".to_string()]));
    }

    #[test]
    fn links() {
        assert_eq!(find_link("tests/test_a.py:12: AssertionError"), Some((0, 18, "tests/test_a.py".into(), 12)));
        assert_eq!(find_link("  File \"/p/x.py\", line 9, in test"), Some((8, 15, "/p/x.py".into(), 9)));
        assert_eq!(find_link("panicked at src/gui/logs.rs:1548:9:"), Some((12, 34, "src/gui/logs.rs".into(), 1548)));
        assert_eq!(find_link("      at Object.<anonymous> (src/sum.test.js:9:21)"), Some((29, 49, "src/sum.test.js".into(), 9)));
        assert_eq!(find_link("no link here 1.5:3"), None);
        assert_eq!(fmt_ms(1230), "1 s 230 ms");
        assert_eq!(fmt_ms(12), "12 ms");
    }

    #[test]
    fn side_by_side() {
        let rows = diff_rows("{\n    'a': 2,\n    'b': 2,\n}", "{\n    'a': 1,\n    'b': 2,\n    'c': 3,\n}");
        let kinds: Vec<DKind> = rows.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, vec![DKind::Same, DKind::Changed, DKind::Same, DKind::Added, DKind::Same]);
        assert_eq!((rows[1].lhl.clone(), rows[1].rhl.clone()), (vec![(9, 10)], vec![(9, 10)]));
        assert_eq!(rows[3].left, None);
        assert_eq!(rows[3].right.as_deref(), Some("    'c': 3,"));
    }

    #[test]
    fn tree() {
        let mut r = Run::new(None, 0);
        for l in ["=== test session starts ===", "a.py::test_1 PASSED", "a.py::T::test_2 FAILED", "b.py::test_3 SKIPPED"] {
            r.push(l, 0);
        }
        let t = build_tree(&r, (0, r.version, false));
        assert_eq!(t.nodes[0].counts, [1, 1, 1, 0]);
        assert_eq!(t.nodes[0].status, Status::Failed);
        let a = t.by_key["a.py"];
        assert_eq!(t.nodes[a].counts, [1, 1, 0, 0]);
        let cls = t.by_key["a.py\u{1}T"];
        assert_eq!(t.nodes[cls].path, vec!["a.py", "T"]);
        let mut v = TestView::new();
        v.show_passed = false;
        let vis: Vec<String> = v.visible_nodes(&t).into_iter().map(|n| t.nodes[n].name.clone()).collect();
        assert_eq!(vis, vec!["Test Results", "a.py", "T", "test_2", "b.py", "test_3"]);
    }
}
