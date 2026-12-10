//! Reads what test runners print and turns it into test results, the way
//! PyCharm's test runner shows them: pytest (`-v`, and the failures and
//! short summary of a plain run), unittest / Django (`-v` / `-v 2`), cargo
//! test, go test (`-v`), Jest (`--verbose`) and Vitest (`--reporter=verbose`).
//!
//! One `Run` holds the output of one command. Lines come in as they are
//! printed, so a run can be shown while it goes on.

use crate::proto::BlockId;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Status {
    /// Started and not finished (or never reported: the run was stopped).
    Running,
    Passed,
    /// Skipped, ignored, xfail, todo.
    Skipped,
    Failed,
    /// Crashed outside an assertion (pytest / unittest "ERROR").
    Error,
}

impl Status {
    pub fn is_bad(self) -> bool {
        matches!(self, Status::Failed | Status::Error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runner {
    Pytest,
    /// unittest, Django's `manage.py test`.
    Unittest,
    Cargo,
    Go,
    Jest,
    Vitest,
}

impl Runner {
    pub fn name(self) -> &'static str {
        match self {
            Runner::Pytest => "pytest",
            Runner::Unittest => "unittest",
            Runner::Cargo => "cargo test",
            Runner::Go => "go test",
            Runner::Jest => "Jest",
            Runner::Vitest => "Vitest",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Test {
    /// What the runner takes to run it again (pytest node id, unittest
    /// dotted name, cargo test path, go test name, jest / vitest title).
    pub id: String,
    /// First level of the tree: cargo's test binary, go's package, the
    /// test file of jest / vitest. None for pytest and unittest (the file
    /// or module is the first part of `path`).
    pub group: Option<String>,
    /// Levels of the tree under the group: file, class, function, params.
    pub path: Vec<String>,
    pub status: Status,
    /// Duration the runner reported.
    pub ms: Option<u64>,
    /// Duration guessed from when its result arrived.
    pub est_ms: Option<u64>,
    /// Short reason of a failure or skip.
    pub message: Option<String>,
    /// Its output: what it printed, the traceback of a failure.
    pub output: Vec<String>,
    /// Where it failed (file as printed, line).
    pub loc: Option<(String, u32)>,
}

impl Test {
    pub fn new(id: &str, group: Option<String>, path: Vec<String>) -> Self {
        Self { id: id.to_string(), group, path, status: Status::Running, ms: None, est_ms: None, message: None, output: Vec::new(), loc: None }
    }

    pub fn duration(&self) -> Option<u64> {
        self.ms.or(self.est_ms)
    }

    pub fn name(&self) -> &str {
        self.path.last().map(String::as_str).unwrap_or(&self.id)
    }
}

/// Where the parser is in the runner's output.
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Normal,
    /// pytest: FAILURES / ERRORS / PASSES (output of each test under its banner).
    PyTests,
    PySummary,
    PyDurations,
    /// Some other pytest section (warnings…).
    PyOther,
    /// unittest: after a line of `=`: "FAIL: test (id)" follows.
    UHeader,
    /// unittest: the dashes under the header.
    UDash,
    /// unittest: the traceback.
    UBody,
    /// cargo: "failures:" lists and "---- x stdout ----" sections.
    CargoFailures,
    CargoOut,
    /// jest / vitest: a failure's details.
    JsFailure,
}

pub struct Run {
    pub block: Option<BlockId>,
    pub runner: Option<Runner>,
    pub tests: Vec<Test>,
    /// Tests by key (see `key`).
    index: HashMap<String, usize>,
    /// Tests the runner said it would run.
    pub total: Option<usize>,
    /// Every line of the run (the root's console).
    pub lines: Vec<String>,
    /// Time of the first and last line (ms).
    pub started: u64,
    pub last_ts: u64,
    /// The runner's final words ("3 failed, 10 passed in 1.2s").
    pub summary: Option<String>,
    /// The runner said it has finished.
    pub done: bool,
    /// Bumped on every change, to know when to build the tree again.
    pub version: u64,
    st: State,
    /// Test that gets the lines that follow.
    cur: Option<usize>,
    /// cargo binary, go package (unknown until its end), jest file.
    group: Option<String>,
    /// Time the last result arrived (durations are guessed from it).
    prev_ts: u64,
    /// unittest: a "test (id)" line waiting for its docstring line's result.
    pend: Option<String>,
    /// jest: describe blocks around the current line (indent, title).
    describe: Vec<(usize, String)>,
    /// go: tests of the package that has not finished yet.
    go_open: Vec<usize>,
    /// cargo: the last line was "panicked at": its message follows.
    panic_next: bool,
    /// cargo: counts summed over its test binaries.
    cargo_counts: [usize; 3],
}

impl Run {
    pub fn new(block: Option<BlockId>, ts: u64) -> Self {
        Self {
            block,
            runner: None,
            tests: Vec::new(),
            index: HashMap::new(),
            total: None,
            lines: Vec::new(),
            started: ts,
            last_ts: ts,
            summary: None,
            done: false,
            version: 0,
            st: State::Normal,
            cur: None,
            group: None,
            prev_ts: ts,
            pend: None,
            describe: Vec::new(),
            go_open: Vec::new(),
            panic_next: false,
            cargo_counts: [0; 3],
        }
    }

    /// Counts of finished tests: passed, failed (and errors), skipped, running.
    pub fn counts(&self) -> [usize; 4] {
        let mut c = [0; 4];
        for t in &self.tests {
            match t.status {
                Status::Passed => c[0] += 1,
                Status::Failed | Status::Error => c[1] += 1,
                Status::Skipped => c[2] += 1,
                Status::Running => c[3] += 1,
            }
        }
        c
    }

    fn key(&self, id: &str) -> String {
        match self.runner {
            Some(Runner::Cargo | Runner::Jest | Runner::Vitest) => format!("{}\u{0}{id}", self.group.as_deref().unwrap_or("")),
            _ => id.to_string(),
        }
    }

    fn find(&self, id: &str) -> Option<usize> {
        if self.runner == Some(Runner::Go) {
            return self.go_open.iter().rev().copied().find(|&i| self.tests[i].id == id);
        }
        self.index.get(&self.key(id)).copied()
    }

    /// The test with this id, created (running) if it is new.
    fn upsert(&mut self, id: &str, path: impl FnOnce() -> Vec<String>) -> usize {
        if let Some(i) = self.find(id) {
            return i;
        }
        let group = match self.runner {
            Some(Runner::Pytest | Runner::Unittest) | None => None,
            Some(Runner::Go) => None,
            _ => self.group.clone(),
        };
        let i = self.tests.len();
        self.tests.push(Test::new(id, group, path()));
        if self.runner == Some(Runner::Go) {
            self.go_open.push(i);
        } else {
            let k = self.key(id);
            self.index.insert(k, i);
        }
        i
    }

    /// A test got its result.
    fn finish(&mut self, i: usize, status: Status, ts: u64) {
        let t = &mut self.tests[i];
        // A later, milder report (the summary) does not undo a failure.
        if t.status.is_bad() && !status.is_bad() {
            return;
        }
        if t.status == Status::Running && t.est_ms.is_none() {
            t.est_ms = Some(ts.saturating_sub(self.prev_ts));
            self.prev_ts = self.prev_ts.max(ts);
        }
        t.status = status;
    }

    /// A line the command printed, at `ts` (ms).
    pub fn push(&mut self, line: &str, ts: u64) {
        let line = line.trim_end();
        if self.lines.is_empty() {
            self.started = ts;
            self.prev_ts = ts;
        }
        self.lines.push(line.to_string());
        self.last_ts = ts;
        self.version += 1;
        if self.runner.is_none() {
            self.runner = detect(line);
            if self.runner.is_none() {
                return;
            }
        }
        match self.runner {
            Some(Runner::Pytest) => self.pytest(line, ts),
            Some(Runner::Unittest) => self.unittest(line, ts),
            Some(Runner::Cargo) => self.cargo(line, ts),
            Some(Runner::Go) => self.go(line, ts),
            Some(Runner::Jest) => self.jest(line, ts),
            Some(Runner::Vitest) => self.vitest(line, ts),
            None => {}
        }
    }

    fn out(&mut self, line: &str) {
        if let Some(i) = self.cur {
            self.tests[i].output.push(line.to_string());
        }
    }

    // ------------------------------------------------------------- pytest

    fn pytest(&mut self, line: &str, ts: u64) {
        let t = line.trim();
        if let Some(title) = banner(t, '=') {
            let lower = title.to_lowercase();
            self.cur = None;
            self.st = if lower.contains("test session starts") {
                State::Normal
            } else if lower == "failures" || lower == "errors" || lower == "passes" {
                State::PyTests
            } else if lower.contains("short test summary") {
                State::PySummary
            } else if lower.contains("durations") {
                State::PyDurations
            } else if is_pytest_final(&lower) {
                self.summary = Some(title.to_string());
                self.done = true;
                State::PyOther
            } else {
                State::PyOther
            };
            return;
        }
        match self.st {
            State::Normal => {
                if let Some(n) = pytest_collected(t) {
                    self.total = Some(n);
                    return;
                }
                if let Some((id, status, msg)) = pytest_result(t) {
                    let i = self.upsert(&id, || pytest_path(&id));
                    self.finish(i, status, ts);
                    if msg.is_some() && self.tests[i].message.is_none() {
                        self.tests[i].message = msg;
                    }
                    self.cur = None;
                    return;
                }
                // `-s`: the node id, then what the test prints, then its result.
                if let Some(first) = t.split(' ').next().filter(|f| f.contains("::") && !line.starts_with(' ')) {
                    let id = first.to_string();
                    let i = self.upsert(&id, || pytest_path(&id));
                    self.cur = Some(i);
                    let rest = t[first.len()..].trim();
                    if !rest.is_empty() {
                        self.out(rest);
                    }
                    return;
                }
                if let (Some(i), Some(status)) = (self.cur, pytest_status(t.split(' ').next().unwrap_or(""))) {
                    self.finish(i, status, ts);
                    self.cur = None;
                    return;
                }
                self.out(line);
            }
            State::PyTests => {
                if let Some(title) = banner(t, '_') {
                    self.cur = Some(self.pytest_section(title, ts));
                    return;
                }
                let Some(i) = self.cur else { return };
                let test = &mut self.tests[i];
                test.output.push(line.to_string());
                if test.status.is_bad() {
                    if let Some(m) = line.strip_prefix("E ") {
                        if test.message.is_none() && !m.trim().is_empty() {
                            test.message = Some(m.trim().to_string());
                        }
                    }
                    if let Some(loc) = py_location(line) {
                        test.loc = Some(loc);
                    }
                }
            }
            State::PySummary => {
                let Some((word, rest)) = t.split_once(' ') else { return };
                let Some(status) = pytest_status(word) else { return };
                // SKIPPED [1] tests/test_a.py:12: reason
                if word == "SKIPPED" {
                    return;
                }
                let (id, msg) = match rest.split_once(" - ") {
                    Some((id, m)) => (id.trim(), Some(m.trim().to_string())),
                    None => (rest.trim(), None),
                };
                if !id.contains("::") && !id.ends_with(".py") {
                    return;
                }
                let i = self.pytest_adopt(id);
                self.finish(i, status, ts);
                if self.tests[i].message.is_none() {
                    self.tests[i].message = msg;
                }
            }
            State::PyDurations => {
                // 0.51s call     tests/test_a.py::test_x
                let mut it = t.split_whitespace();
                let (Some(d), Some(_phase), Some(id)) = (it.next(), it.next(), it.next()) else { return };
                let Some(secs) = d.strip_suffix('s').and_then(|s| s.parse::<f64>().ok()) else { return };
                if let Some(i) = self.find(id) {
                    let ms = (secs * 1000.0).round() as u64;
                    let t = &mut self.tests[i];
                    t.ms = Some(t.ms.unwrap_or(0) + ms);
                }
            }
            _ => {}
        }
    }

    /// The test a "____ title ____" banner of FAILURES / ERRORS / PASSES is about.
    fn pytest_section(&mut self, title: &str, ts: u64) -> usize {
        let (title, error) = match title
            .strip_prefix("ERROR at setup of ")
            .or_else(|| title.strip_prefix("ERROR at teardown of "))
        {
            Some(t) => (t, true),
            None => (title, false),
        };
        if let Some(path) = title.strip_prefix("ERROR collecting ") {
            // The file could not even be imported.
            let path = path.trim().to_string();
            let i = self.upsert(&path, || vec![path.clone()]);
            self.finish(i, Status::Error, ts);
            return i;
        }
        let found = self
            .tests
            .iter()
            .enumerate()
            .filter(|(_, t)| pytest_title(&t.id) == title)
            .max_by_key(|(_, t)| t.status.is_bad())
            .map(|(i, _)| i);
        let i = match found {
            Some(i) => i,
            None => {
                // A plain run (no -v): names are only known from here.
                let id = title.to_string();
                self.upsert(&id, || vec![id.clone()])
            }
        };
        // The FAILURES section only lists failures; PASSES the passed.
        if self.tests[i].status == Status::Running {
            self.finish(i, if error { Status::Error } else { Status::Failed }, ts);
        } else if error {
            self.tests[i].status = Status::Error;
        }
        i
    }

    /// The test with node id `id`, taking over one created from a banner title.
    fn pytest_adopt(&mut self, id: &str) -> usize {
        if let Some(i) = self.find(id) {
            return i;
        }
        let title = pytest_title(id);
        if let Some(i) = self.tests.iter().position(|t| t.id == title && t.path.len() == 1) {
            self.index.remove(&self.tests[i].id.clone());
            self.tests[i].id = id.to_string();
            self.tests[i].path = pytest_path(id);
            self.index.insert(id.to_string(), i);
            return i;
        }
        let id = id.to_string();
        self.upsert(&id, || pytest_path(&id))
    }

    // ------------------------------------------------------------- unittest

    fn unittest(&mut self, line: &str, ts: u64) {
        let t = line.trim_end();
        let all = |c: char| t.len() >= 20 && t.chars().all(|x| x == c);
        match self.st {
            State::UHeader => {
                for (word, status) in [("FAIL: ", Status::Failed), ("ERROR: ", Status::Error), ("UNEXPECTED SUCCESS: ", Status::Failed)] {
                    if let Some(rest) = t.strip_prefix(word) {
                        if let Some((name, dotted)) = unittest_head(rest) {
                            let id = unittest_id(&name, &dotted);
                            let i = self.upsert(&id, || unittest_path(&id));
                            self.finish(i, status, ts);
                            self.cur = Some(i);
                        } else {
                            self.cur = None;
                        }
                        self.st = State::UDash;
                        return;
                    }
                }
                self.st = State::Normal;
            }
            State::UDash => {
                self.st = State::UBody;
            }
            State::UBody => {
                if all('=') {
                    self.st = State::UHeader;
                    self.cur = None;
                } else if all('-') {
                    self.st = State::Normal;
                    self.cur = None;
                } else if let Some(i) = self.cur {
                    let test = &mut self.tests[i];
                    test.output.push(line.to_string());
                    if let Some(loc) = py_location(line) {
                        test.loc = Some(loc);
                    }
                    if looks_like_exception(t) {
                        test.message = Some(t.to_string());
                    }
                }
            }
            _ => {
                if all('=') {
                    self.st = State::UHeader;
                    self.cur = None;
                    return;
                }
                if let Some(rest) = t.strip_prefix("Ran ") {
                    if let Some(n) = rest.split(' ').next().and_then(|n| n.parse().ok()) {
                        self.total = Some(n);
                    }
                    return;
                }
                if t == "OK" || t.starts_with("OK (") || t.starts_with("FAILED (") {
                    self.summary = Some(t.to_string());
                    self.done = true;
                    return;
                }
                if let Some(pos) = t.rfind(" ... ") {
                    let (head, res) = (&t[..pos], t[pos + 5..].trim());
                    let parsed = unittest_head(head).or_else(|| self.pend.take().and_then(|p| unittest_head(&p)));
                    if let (Some((name, dotted)), Some((status, msg))) = (parsed, unittest_status(res)) {
                        let id = unittest_id(&name, &dotted);
                        let i = self.upsert(&id, || unittest_path(&id));
                        self.finish(i, status, ts);
                        if msg.is_some() {
                            self.tests[i].message = msg;
                        }
                        self.pend = None;
                        return;
                    }
                }
                // A docstring is printed on the next line, before " ... ok".
                if unittest_head(t).is_some() {
                    self.pend = Some(t.to_string());
                }
            }
        }
    }

    // ------------------------------------------------------------- cargo

    fn cargo(&mut self, line: &str, ts: u64) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Running ") {
            // Running unittests src/lib.rs (target/debug/deps/x-123)
            if let Some(open) = rest.rfind(" (") {
                let what = &rest[..open];
                self.group = Some(what.strip_prefix("unittests ").unwrap_or(what).to_string());
                self.st = State::Normal;
                self.cur = None;
                return;
            }
        }
        if let Some(name) = t.strip_prefix("Doc-tests ") {
            self.group = Some(format!("doc-tests {name}"));
            self.st = State::Normal;
            self.cur = None;
            return;
        }
        if let Some(n) = t.strip_prefix("running ").and_then(|r| r.strip_suffix(" tests").or_else(|| r.strip_suffix(" test"))).and_then(|n| n.parse::<usize>().ok()) {
            self.total = Some(self.total.unwrap_or(0) + n);
            self.st = State::Normal;
            return;
        }
        if let Some(rest) = t.strip_prefix("test result: ") {
            self.st = State::Normal;
            self.cur = None;
            let num = |w: &str| rest.split("; ").find_map(|p| p.trim_start_matches(|c: char| !c.is_ascii_digit()).strip_suffix(w)?.trim().parse::<usize>().ok());
            // "ok. 3 passed; 1 failed; 0 ignored; …": the first part carries "ok." / "FAILED.".
            let first = rest.split("; ").next().unwrap_or("");
            let passed = first.split(' ').nth(1).and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
            self.cargo_counts[0] += passed;
            self.cargo_counts[1] += num(" failed").unwrap_or(0);
            self.cargo_counts[2] += num(" ignored").unwrap_or(0);
            let [p, f, i] = self.cargo_counts;
            let state = if f > 0 { "FAILED" } else { "ok" };
            self.summary = Some(format!("{state}. {p} passed; {f} failed; {i} ignored"));
            return;
        }
        if (t.starts_with("error: ") || t.starts_with("error[")) && self.cargo_counts == [0; 3] {
            if self.summary.is_none() || t.contains("could not compile") {
                self.summary = Some(t.to_string());
            }
        }
        if let Some(name) = t.strip_prefix("---- ").and_then(|r| r.strip_suffix(" stdout ----").or_else(|| r.strip_suffix(" stderr ----"))) {
            self.st = State::CargoOut;
            self.cur = self.find(name).or_else(|| self.tests.iter().rposition(|x| x.id == name));
            self.panic_next = false;
            return;
        }
        if t == "failures:" || t == "successes:" {
            self.st = State::CargoFailures;
            self.cur = None;
            return;
        }
        match self.st {
            State::CargoOut => {
                if let Some(i) = self.cur {
                    let test = &mut self.tests[i];
                    test.output.push(line.to_string());
                    if self.panic_next {
                        if test.message.is_none() && !t.is_empty() {
                            test.message = Some(t.to_string());
                        }
                        self.panic_next = false;
                    }
                    if let Some(p) = t.find("panicked at ") {
                        let after = &t[p + 12..];
                        // New: "panicked at src/x.rs:12:5:" + message line. Old: "panicked at 'msg', src/x.rs:12:5".
                        if let Some(rest) = after.strip_prefix('\'') {
                            if let Some(end) = rest.rfind("', ") {
                                test.message.get_or_insert_with(|| rest[..end].to_string());
                                test.loc = rust_location(&rest[end + 3..]);
                            }
                        } else {
                            test.loc = rust_location(after.trim_end_matches(':'));
                            self.panic_next = true;
                        }
                    }
                }
            }
            State::CargoFailures => {}
            _ => {
                let Some(rest) = t.strip_prefix("test ") else { return };
                let Some(pos) = rest.rfind(" ... ") else { return };
                let (name, res) = (&rest[..pos], rest[pos + 5..].trim());
                let (res, ms) = match res.rsplit_once(" <") {
                    // --report-time: "ok <0.003s>"
                    Some((r, tail)) => (r, tail.trim_end_matches('>').strip_suffix('s').and_then(|s| s.parse::<f64>().ok()).map(|s| (s * 1000.0).round() as u64)),
                    None => (res, None),
                };
                let status = if res == "ok" || res.starts_with("bench:") {
                    Status::Passed
                } else if res.starts_with("FAILED") {
                    Status::Failed
                } else if res.starts_with("ignored") {
                    Status::Skipped
                } else {
                    return;
                };
                let name = name.to_string();
                let i = self.upsert(&name, || cargo_path(&name));
                self.finish(i, status, ts);
                if ms.is_some() {
                    self.tests[i].ms = ms;
                }
                if let Some(reason) = res.strip_prefix("ignored, ") {
                    self.tests[i].message = Some(reason.to_string());
                }
            }
        }
    }

    // ------------------------------------------------------------- go

    fn go(&mut self, line: &str, ts: u64) {
        let t = line.trim();
        for (word, start) in [("=== RUN", true), ("=== CONT", false), ("=== NAME", false)] {
            if let Some(name) = t.strip_prefix(word) {
                let name = name.trim().to_string();
                if name.is_empty() {
                    return;
                }
                let i = if start { self.upsert(&name, || go_path(&name)) } else { self.find(&name).unwrap_or_else(|| self.upsert(&name, || go_path(&name))) };
                self.cur = Some(i);
                return;
            }
        }
        if t.starts_with("=== PAUSE") {
            self.cur = None;
            return;
        }
        for (word, status) in [("--- PASS: ", Status::Passed), ("--- FAIL: ", Status::Failed), ("--- SKIP: ", Status::Skipped)] {
            if let Some(rest) = t.strip_prefix(word) {
                // TestX/sub (0.00s)
                let (name, ms) = match rest.rsplit_once(" (") {
                    Some((n, d)) => (n.trim(), d.trim_end_matches(')').strip_suffix('s').and_then(|s| s.parse::<f64>().ok()).map(|s| (s * 1000.0).round() as u64)),
                    None => (rest.trim(), None),
                };
                let name = name.to_string();
                let i = self.upsert(&name, || go_path(&name));
                self.finish(i, status, ts);
                self.tests[i].ms = ms.or(self.tests[i].ms);
                // Lines after it (indented) are its log, printed at the end without -v.
                self.cur = Some(i);
                return;
            }
        }
        if t == "PASS" || t == "FAIL" {
            self.cur = None;
            return;
        }
        // ok  	example.com/pkg	0.012s / FAIL	example.com/pkg	0.01s / ?   	pkg	[no test files]
        let mut words = t.split_whitespace();
        if let (Some(w), Some(pkg), false) = (words.next(), words.next(), line.starts_with(' ')) {
            let rest: String = words.collect::<Vec<_>>().join(" ");
            let tail_ok = rest.starts_with(|c: char| c.is_ascii_digit() || c == '(' || c == '[');
            if (w == "ok" || w == "FAIL" || w == "?") && !pkg.starts_with('-') && tail_ok && !pkg.contains(':') {
                for &i in &self.go_open {
                    self.tests[i].group = Some(pkg.to_string());
                }
                self.go_open.clear();
                self.cur = None;
                if w == "FAIL" && rest.contains("build failed") {
                    self.summary = Some(t.to_string());
                }
                return;
            }
        }
        if let Some(i) = self.cur {
            let test = &mut self.tests[i];
            test.output.push(line.to_string());
            // "    x_test.go:12: got 1, want 2"
            if let Some((loc, msg)) = go_location(t) {
                test.loc.get_or_insert(loc);
                if test.message.is_none() && !msg.is_empty() {
                    test.message = Some(msg);
                }
            } else if let Some(p) = t.strip_prefix("panic: ") {
                test.message.get_or_insert_with(|| format!("panic: {p}"));
                test.status = Status::Failed;
            }
        }
    }

    // ------------------------------------------------------------- jest

    fn jest(&mut self, line: &str, ts: u64) {
        let t = line.trim();
        if let Some((word, file)) = jest_file(t) {
            self.group = Some(file);
            self.describe.clear();
            self.st = State::Normal;
            self.cur = None;
            let _ = word;
            return;
        }
        if let Some(rest) = t.strip_prefix("Tests:") {
            self.summary = Some(rest.trim().to_string());
            if let Some(n) = rest.split(',').find_map(|p| p.trim().strip_suffix(" total")).and_then(|n| n.trim().parse().ok()) {
                self.total = Some(n);
            }
            self.st = State::Normal;
            self.cur = None;
            return;
        }
        if t.starts_with("Ran all test suites") {
            self.done = true;
            return;
        }
        if t.starts_with("Test Suites:") || t.starts_with("Snapshots:") || t.starts_with("Time:") || t == "Summary of all failing tests" {
            self.st = State::Normal;
            self.cur = None;
            return;
        }
        if let Some(title) = t.strip_prefix("● ") {
            self.st = State::JsFailure;
            let parts: Vec<String> = title.split(" › ").map(str::to_string).collect();
            let id = parts.join(" ");
            let found = self.find(&id).or_else(|| self.tests.iter().rposition(|x| x.id == id));
            let i = match found {
                Some(i) => i,
                None => {
                    let file = self.group.clone();
                    let i = self.upsert(&id, || parts.clone());
                    self.tests[i].group = file;
                    i
                }
            };
            if !self.tests[i].status.is_bad() {
                self.finish(i, Status::Failed, ts);
            }
            self.cur = Some(i);
            return;
        }
        if self.st == State::JsFailure {
            if let Some(i) = self.cur {
                let test = &mut self.tests[i];
                test.output.push(line.to_string());
                if test.message.is_none() && !t.is_empty() {
                    test.message = Some(t.to_string());
                }
                if let Some(loc) = js_location(t) {
                    if test.loc.is_none() && !loc.0.contains("node_modules") {
                        test.loc = Some(loc);
                    }
                }
            }
            return;
        }
        if self.group.is_none() || t.is_empty() {
            return;
        }
        let indent = line.len() - line.trim_start().len();
        if let Some((status, name, ms)) = js_test_line(t) {
            let suites: Vec<String> = self.describe.iter().filter(|(d, _)| *d < indent).map(|(_, s)| s.clone()).collect();
            let mut path = suites;
            path.push(name);
            let id = path.join(" ");
            let i = self.upsert(&id, || path.clone());
            self.finish(i, status, ts);
            if ms.is_some() {
                self.tests[i].ms = ms;
            }
            return;
        }
        // A describe block's title (indented, under the file line).
        if indent > 0 && !t.contains("  ") {
            self.describe.retain(|(d, _)| *d < indent);
            self.describe.push((indent, t.to_string()));
        }
    }

    // ------------------------------------------------------------- vitest

    fn vitest(&mut self, line: &str, ts: u64) {
        let t = line.trim();
        if t.chars().count() >= 10 && t.chars().all(|c| c == '⎯' || c == '-' || c == ' ') {
            if self.st == State::JsFailure {
                self.st = State::Normal;
                self.cur = None;
            }
            return;
        }
        if let Some(rest) = t.strip_prefix("FAIL ") {
            let rest = rest.trim();
            if let Some((file, title)) = rest.split_once(" > ") {
                self.group = Some(file.trim().to_string());
                let parts: Vec<String> = title.split(" > ").map(|s| s.trim().to_string()).collect();
                let id = parts.join(" ");
                let i = self.upsert(&id, || parts.clone());
                if !self.tests[i].status.is_bad() {
                    self.finish(i, Status::Failed, ts);
                }
                self.cur = Some(i);
                self.st = State::JsFailure;
            }
            return;
        }
        if let Some(rest) = t.strip_prefix("Tests ") {
            self.summary = Some(rest.trim().to_string());
            if let Some(n) = rest.rsplit_once('(').and_then(|(_, n)| n.trim_end_matches(')').trim().parse().ok()) {
                self.total = Some(n);
            }
            return;
        }
        if t.starts_with("Duration ") {
            self.done = true;
            return;
        }
        if self.st == State::JsFailure {
            if let Some(i) = self.cur {
                let test = &mut self.tests[i];
                test.output.push(line.to_string());
                if test.message.is_none() && !t.is_empty() {
                    test.message = Some(t.to_string());
                }
                if let Some(rest) = t.strip_prefix("❯ ") {
                    if let Some(loc) = js_location(rest) {
                        if test.loc.is_none() && !loc.0.contains("node_modules") {
                            test.loc = Some(loc);
                        }
                    }
                }
            }
            return;
        }
        let Some((status, rest, ms)) = js_test_line(t) else { return };
        // A file's line: "✓ src/a.test.ts (3 tests) 5ms".
        if rest.contains(" tests)") || rest.contains(" test)") || rest.contains(" tests | ") {
            return;
        }
        let parts: Vec<String> = rest.split(" > ").map(|s| s.trim().to_string()).collect();
        let (file, parts) = match parts.split_first() {
            Some((f, more)) if !more.is_empty() && f.contains('.') => (Some(f.clone()), more.to_vec()),
            _ => (None, parts),
        };
        if file.is_some() {
            self.group = file;
        }
        let id = parts.join(" ");
        let i = self.upsert(&id, || parts.clone());
        self.finish(i, status, ts);
        if ms.is_some() {
            self.tests[i].ms = ms;
        }
    }
}

// ------------------------------------------------------------------ helpers

/// Which runner printed this line, if it is unmistakable.
fn detect(line: &str) -> Option<Runner> {
    let t = line.trim();
    if banner(t, '=').is_some_and(|b| b.contains("test session starts")) || pytest_result(t).is_some() {
        return Some(Runner::Pytest);
    }
    if t.starts_with("=== RUN ") || t.starts_with("--- FAIL: ") || t.starts_with("--- PASS: ") {
        return Some(Runner::Go);
    }
    if (t.starts_with("running ") && (t.ends_with(" tests") || t.ends_with(" test")) && t[8..].split(' ').next().is_some_and(|n| n.parse::<u32>().is_ok()))
        || (t.starts_with("Running ") && (t.contains("unittests ") || t.contains("target/") || t.contains("target\\")))
    {
        return Some(Runner::Cargo);
    }
    if t.starts_with("RUN  v") || t.starts_with("RUN v") {
        return Some(Runner::Vitest);
    }
    if jest_file(t).is_some() {
        return Some(Runner::Jest);
    }
    if let Some(pos) = t.rfind(" ... ") {
        if unittest_head(&t[..pos]).is_some() && unittest_status(t[pos + 5..].trim()).is_some() {
            return Some(Runner::Unittest);
        }
    }
    None
}

/// "=== title ===" (or with `_`): the title.
fn banner(t: &str, c: char) -> Option<&str> {
    let n = t.len() - t.trim_start_matches(c).len();
    let m = t.len() - t.trim_end_matches(c).len();
    if n < 3 || m < 3 || n + m >= t.len() {
        return None;
    }
    let inner = &t[n..t.len() - m];
    let title = inner.strip_prefix(' ')?.strip_suffix(' ')?;
    (!title.is_empty()).then_some(title.trim())
}

fn is_pytest_final(lower: &str) -> bool {
    (lower.contains(" in ") && ["passed", "failed", "error", "skipped", "deselected", "xfailed", "xpassed", "warning"].iter().any(|w| lower.contains(w)))
        || lower.starts_with("no tests ran")
        || lower.contains("interrupted")
}

/// "collected 12 items", "collected 12 items / 3 deselected / 9 selected".
fn pytest_collected(t: &str) -> Option<usize> {
    let p = t.find("collected ")?;
    let rest = &t[p + 10..];
    let n: usize = rest.split(' ').next()?.parse().ok()?;
    if let Some(sel) = rest.split(" / ").find_map(|s| s.trim().strip_suffix(" selected")) {
        return sel.trim().parse().ok().or(Some(n));
    }
    Some(n)
}

fn pytest_status(w: &str) -> Option<Status> {
    Some(match w {
        "PASSED" | "XPASS" => Status::Passed,
        "FAILED" => Status::Failed,
        "ERROR" => Status::Error,
        "SKIPPED" | "XFAIL" => Status::Skipped,
        _ => return None,
    })
}

/// A result line of `pytest -v`:
/// "tests/a.py::test_x PASSED  [ 50%]", "… SKIPPED (no db) [ 60%]",
/// "[gw0] [ 50%] PASSED tests/a.py::test_x" (xdist).
fn pytest_result(t: &str) -> Option<(String, Status, Option<String>)> {
    // xdist.
    let mut s = t;
    if s.starts_with("[gw") {
        s = s.split_once("] ")?.1;
        if s.starts_with('[') {
            s = s.split_once("] ")?.1;
        }
        let (w, id) = s.split_once(' ')?;
        let status = pytest_status(w)?;
        let id = id.trim();
        return id.contains("::").then(|| (id.to_string(), status, None));
    }
    if let Some(r) = sugar_result(s) {
        return Some(r);
    }
    // Drop the progress at the end.
    if s.ends_with("%]") {
        s = s[..s.rfind('[')?].trim_end();
    }
    let first = s.split(' ').next()?;
    if !first.contains("::") {
        return None;
    }
    let rest = s[first.len()..].trim();
    let (w, more) = rest.split_once(' ').unwrap_or((rest, ""));
    let status = pytest_status(w)?;
    let more = more.trim();
    let msg = more.strip_prefix('(').and_then(|m| m.strip_suffix(')')).map(str::to_string).or_else(|| (!more.is_empty()).then(|| more.to_string()));
    Some((first.to_string(), status, msg))
}

/// A result line of pytest-sugar with -v: "tests/a.py::Class.test_x ✓  10% ▉".
/// Its `Class.test` is pytest's `Class::test`.
fn sugar_result(t: &str) -> Option<(String, Status, Option<String>)> {
    let first = t.split_whitespace().next()?;
    let (file, name) = first.split_once("::")?;
    let rest = t[t.find(first)? + first.len()..].trim_start();
    let mark = rest.chars().next()?;
    let status = match mark {
        '✓' | '✔' | 'X' => Status::Passed,
        '⨯' | '✗' | '✕' | '✘' => Status::Failed,
        // xfail, skipped.
        'x' | 's' => Status::Skipped,
        _ => return None,
    };
    // After the mark: nothing, or the progress ("10% ▉▉").
    let after = rest[mark.len_utf8()..].trim_start();
    if !(after.is_empty() || after.split_whitespace().next().is_some_and(|w| w.ends_with('%'))) {
        return None;
    }
    // Dots outside the parameters separate class and function.
    let (base, params) = match name.find('[') {
        Some(b) => name.split_at(b),
        None => (name, ""),
    };
    Some((format!("{file}::{}{params}", base.replace('.', "::")), status, None))
}

/// Tree levels of a pytest node id: file, classes, function, then the
/// parameters on a level of their own (`test_x[1-2]` → `test_x`, `[1-2]`).
pub fn pytest_path(id: &str) -> Vec<String> {
    let mut parts: Vec<String> = id.split("::").map(str::to_string).collect();
    if let Some(last) = parts.last_mut() {
        if let Some(b) = last.find('[') {
            if b > 0 && last.ends_with(']') {
                let param = last[b..].to_string();
                last.truncate(b);
                parts.push(param);
            }
        }
    }
    parts
}

/// The title pytest gives a test in its FAILURES banners: "Class.test_x[1]".
fn pytest_title(id: &str) -> String {
    match id.split_once("::") {
        Some((_, rest)) => rest.replace("::", "."),
        None => id.to_string(),
    }
}

/// `File "x.py", line 12` or `x.py:12: AssertionError`.
fn py_location(line: &str) -> Option<(String, u32)> {
    let t = line.trim();
    if let Some(rest) = t.strip_prefix("File \"") {
        let (file, rest) = rest.split_once('"')?;
        let n = rest.trim_start_matches(", line ").split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
        return Some((file.to_string(), n));
    }
    if line.starts_with(' ') {
        return None;
    }
    let (file, rest) = t.split_once(".py:")?;
    let n = rest.split(':').next()?.parse().ok()?;
    (!file.contains(' ')).then(|| (format!("{file}.py"), n))
}

/// "test_x (pkg.mod.Class.test_x)" → (name, dotted). A subtest's
/// "(i=1)" after it is dropped.
fn unittest_head(s: &str) -> Option<(String, String)> {
    let s = s.trim();
    let (name, rest) = s.split_once(" (")?;
    if name.is_empty() || name.contains(' ') {
        return None;
    }
    let dotted = rest.split_once(')')?.0;
    if !dotted.contains('.') || dotted.contains(' ') {
        return None;
    }
    Some((name.to_string(), dotted.to_string()))
}

fn unittest_id(name: &str, dotted: &str) -> String {
    if dotted.ends_with(&format!(".{name}")) {
        dotted.to_string()
    } else {
        format!("{dotted}.{name}")
    }
}

/// module, class, method.
fn unittest_path(id: &str) -> Vec<String> {
    let parts: Vec<&str> = id.split('.').collect();
    if parts.len() >= 3 {
        vec![parts[..parts.len() - 2].join("."), parts[parts.len() - 2].to_string(), parts[parts.len() - 1].to_string()]
    } else {
        parts.into_iter().map(str::to_string).collect()
    }
}

fn unittest_status(res: &str) -> Option<(Status, Option<String>)> {
    Some(match res {
        "ok" => (Status::Passed, None),
        "FAIL" => (Status::Failed, None),
        "ERROR" => (Status::Error, None),
        "expected failure" => (Status::Skipped, Some("expected failure".into())),
        "unexpected success" => (Status::Failed, Some("unexpected success".into())),
        r if r.starts_with("skipped") => (Status::Skipped, Some(r.trim_start_matches("skipped").trim().trim_matches('\'').to_string()).filter(|m| !m.is_empty())),
        _ => return None,
    })
}

/// Modules of a cargo test name; a doc test stays whole.
fn cargo_path(name: &str) -> Vec<String> {
    if name.contains(" - ") || name.contains(" (line ") {
        return vec![name.to_string()];
    }
    name.split("::").map(str::to_string).collect()
}

/// "src/x.rs:12:5" → ("src/x.rs", 12).
fn rust_location(s: &str) -> Option<(String, u32)> {
    let mut it = s.trim().rsplitn(3, ':');
    let _col = it.next()?;
    let line = it.next()?.parse().ok()?;
    let file = it.next()?;
    file.ends_with(".rs").then(|| (file.to_string(), line))
}

/// Subtests are levels of their own.
fn go_path(name: &str) -> Vec<String> {
    name.split('/').map(str::to_string).collect()
}

/// "x_test.go:12: got 1" → ((file, line), message).
fn go_location(t: &str) -> Option<((String, u32), String)> {
    let (file, rest) = t.split_once(".go:")?;
    if file.contains(' ') {
        return None;
    }
    let (n, msg) = rest.split_once(':').unwrap_or((rest, ""));
    let n = n.parse().ok()?;
    Some(((format!("{file}.go"), n), msg.trim().to_string()))
}

/// " PASS  src/a.test.js (1.2 s)" → ("PASS", file).
fn jest_file(t: &str) -> Option<(&'static str, String)> {
    for w in ["PASS", "FAIL"] {
        if let Some(rest) = t.strip_prefix(w).and_then(|r| r.strip_prefix(' ')) {
            let file = rest.trim().split(' ').next()?;
            let looks = [".test.", ".spec.", "__tests__", "/test/", "/tests/"].iter().any(|p| file.contains(p));
            if looks && !file.contains(" > ") && !rest.contains(" > ") {
                return Some((if w == "PASS" { "PASS" } else { "FAIL" }, file.to_string()));
            }
        }
    }
    None
}

/// "✓ adds 1 + 2 (5 ms)", "✕ …", "○ skipped …", "✎ todo …", vitest's
/// "✓ a.test.ts > suite > name 3ms", "↓ … [skipped]".
fn js_test_line(t: &str) -> Option<(Status, String, Option<u64>)> {
    let mut chars = t.chars();
    let mark = chars.next()?;
    let status = match mark {
        '✓' | '√' | '✔' => Status::Passed,
        '✕' | '×' | '✗' | '✖' => Status::Failed,
        '○' | '↓' | '✎' => Status::Skipped,
        _ => return None,
    };
    let mut rest = chars.as_str().trim().to_string();
    if rest.is_empty() {
        return None;
    }
    for p in ["skipped ", "todo "] {
        if mark == '○' || mark == '✎' {
            if let Some(r) = rest.strip_prefix(p) {
                rest = r.to_string();
            }
        }
    }
    if let Some(r) = rest.strip_suffix(" [skipped]") {
        rest = r.to_string();
    }
    let mut ms = None;
    // "(5 ms)" (jest) or " 5ms" (vitest).
    if rest.ends_with(" ms)") {
        if let Some(open) = rest.rfind(" (") {
            ms = rest[open + 2..rest.len() - 4].trim().parse::<f64>().ok().map(|v| v as u64);
            rest.truncate(open);
        }
    } else if rest.ends_with("ms") {
        if let Some(sp) = rest.rfind(' ') {
            if let Ok(v) = rest[sp + 1..rest.len() - 2].parse::<f64>() {
                ms = Some(v as u64);
                rest.truncate(sp);
            }
        }
    }
    Some((status, rest.trim().to_string(), ms))
}

/// "at Object.<anonymous> (src/a.test.js:12:5)", "src/a.test.ts:12:5".
fn js_location(t: &str) -> Option<(String, u32)> {
    let s = match t.rfind('(') {
        Some(p) if t.ends_with(')') => &t[p + 1..t.len() - 1],
        _ => t.split_whitespace().last()?,
    };
    let mut it = s.rsplitn(3, ':');
    let _col = it.next()?.parse::<u32>().ok()?;
    let line = it.next()?.parse().ok()?;
    let file = it.next()?;
    let ext = file.rsplit('.').next()?;
    ["js", "ts", "jsx", "tsx", "mjs", "cjs", "mts", "cts"].contains(&ext).then(|| (file.trim_start_matches("file://").to_string(), line))
}


/// "ValueError: x", "AssertionError: 1 != 2", "mod.CustomError".
fn looks_like_exception(t: &str) -> bool {
    let head = t.split(':').next().unwrap_or("");
    !t.starts_with(' ') && !head.is_empty() && !head.contains(' ') && head.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.') && ["Error", "Exception", "Failure", "Exit", "Interrupt", "Warning"].iter().any(|w| head.ends_with(w))
}

// ------------------------------------------------------------------ expected / actual

/// What a failed test expected and what it got, for the diff view (as
/// PyCharm's "Click to see difference"): (expected, actual).
pub fn expected_actual(runner: Runner, t: &Test) -> Option<(String, String)> {
    if !t.status.is_bad() {
        return None;
    }
    let (e, a) = match runner {
        Runner::Pytest => pytest_diff(&t.output).or_else(|| assert_eq_line(t.message.as_deref()?.trim_start_matches("AssertionError: ").strip_prefix("assert ")?, " == ").map(|(l, r)| (r, l)))?,
        Runner::Unittest => unittest_diff(t)?,
        Runner::Cargo => cargo_diff(&t.output)?,
        Runner::Go => go_diff(t)?,
        Runner::Jest | Runner::Vitest => js_diff(&t.output)?,
    };
    // pytest leaves some sides unevaluated ("assert (1 / 1) == 2"): nothing to compare.
    let expression = |v: &str| v.starts_with('(') && v.ends_with(')') && [" + ", " - ", " * ", " / ", " % ", " // "].iter().any(|o| v.contains(o));
    if e == a || expression(&e) || expression(&a) {
        return None;
    }
    Some((pretty(&e), pretty(&a)))
}

/// pytest: its "Full diff" (complete with -vv), else the `assert x == y` line.
fn pytest_diff(out: &[String]) -> Option<(String, String)> {
    let e: Vec<&str> = out.iter().filter_map(|l| l.strip_prefix('E')).collect();
    if let Some(i) = e.iter().position(|l| l.trim_start().starts_with("Full diff:")) {
        let base = e[i].len() - e[i].trim_start().len();
        let block: Vec<&str> = e[i + 1..].iter().map(|l| l.get(base..).unwrap_or("")).collect();
        if !block.iter().any(|l| l.contains("Full output truncated")) {
            // "-" lines are the right side (expected), "+" the left (actual).
            if let Some(d) = marker_diff(&block) {
                return Some(d);
            }
        }
    }
    let first = e.iter().map(|l| l.trim()).find(|l| l.starts_with("assert ") || l.starts_with("AssertionError: assert "))?;
    let expr = first.trim_start_matches("AssertionError: ").strip_prefix("assert ")?;
    let (l, r) = assert_eq_line(expr, " == ")?;
    Some((r, l))
}

/// Lines of a "- expected / + actual" block: (expected, actual).
fn marker_diff(block: &[&str]) -> Option<(String, String)> {
    let (mut e, mut a) = (Vec::new(), Vec::new());
    let mut any = false;
    for l in block {
        let (m, rest) = (l.get(..1).unwrap_or(" "), l.get(2..).unwrap_or(""));
        match m {
            "-" => {
                e.push(rest);
                any = true;
            }
            "+" => {
                a.push(rest);
                any = true;
            }
            "?" => {}
            _ => {
                e.push(rest);
                a.push(rest);
            }
        }
    }
    while e.last().is_some_and(|l| l.trim().is_empty()) && a.last().is_some_and(|l| l.trim().is_empty()) {
        e.pop();
        a.pop();
    }
    any.then(|| (e.join("\n"), a.join("\n")))
}

/// `left OP right` split where OP is outside quotes and brackets.
fn assert_eq_line(expr: &str, op: &str) -> Option<(String, String)> {
    let b = expr.as_bytes();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(q) => {
                if c == b'\\' {
                    i += 1;
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                b'\'' | b'"' => quote = Some(c),
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ if depth == 0 && expr[i..].starts_with(op) => {
                    return Some((unrepr(expr[..i].trim()), unrepr(expr[i + op.len()..].trim())));
                }
                _ => {}
            },
        }
        i += 1;
    }
    None
}

/// A quoted string's text ('a\nb' → two lines); anything else as it is.
fn unrepr(s: &str) -> String {
    let q = s.chars().next().filter(|c| *c == '\'' || *c == '"');
    match q {
        Some(q) if s.len() >= 2 && s.ends_with(q) => {
            let inner = &s[1..s.len() - 1];
            let mut out = String::new();
            let mut it = inner.chars();
            while let Some(c) = it.next() {
                if c == '\\' {
                    match it.next() {
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some(o) => out.push(o),
                        None => {}
                    }
                } else {
                    out.push(c);
                }
            }
            out
        }
        _ => s.to_string(),
    }
}

/// unittest: "first != second" (assertEqual(first, second)), or its ndiff.
fn unittest_diff(t: &Test) -> Option<(String, String)> {
    let i = t.output.iter().rposition(|l| l.starts_with("AssertionError: "))?;
    let head = t.output[i].trim_start_matches("AssertionError: ");
    let head = ["Lists differ: ", "Tuples differ: ", "Sets differ: ", "Sequences differ: "].iter().find_map(|p| head.strip_prefix(p)).unwrap_or(head);
    // Long strings: an ndiff follows ("- first" / "+ second").
    let rest: Vec<&str> = t.output[i + 1..].iter().map(String::as_str).collect();
    let nd: Vec<&str> = rest.iter().copied().filter(|l| l.starts_with("- ") || l.starts_with("+ ") || l.starts_with("  ") || l.starts_with("? ")).collect();
    if head.ends_with(" != ") || (nd.len() > 2 && !head.contains(" != ")) {
        let (first, second) = marker_diff(&nd)?;
        return Some((second, first));
    }
    let (first, second) = assert_eq_line(head, " != ")?;
    Some((second, first))
}

/// assert_eq!(left, right): "  left: 1" / " right: 2" after the panic.
fn cargo_diff(out: &[String]) -> Option<(String, String)> {
    let val = |w: &str| {
        out.iter().find_map(|l| {
            let v = l.trim_start().strip_prefix(w)?.trim();
            let v = v.strip_suffix(',').unwrap_or(v);
            Some(v.strip_prefix('`').and_then(|v| v.strip_suffix('`')).unwrap_or(v).to_string())
        })
    };
    let (l, r) = (val("left:")?, val("right:")?);
    Some((unrepr(&r), unrepr(&l)))
}

/// testify ("expected: … / actual  : …") or "got X, want Y".
fn go_diff(t: &Test) -> Option<(String, String)> {
    let find = |w: &str| t.output.iter().find_map(|l| l.trim().trim_start_matches("Error:").trim().strip_prefix(w).map(|v| v.trim_start_matches(|c| c == ' ' || c == ':').trim().to_string()));
    if let (Some(e), Some(a)) = (find("expected"), find("actual")) {
        return Some((unrepr(&e), unrepr(&a)));
    }
    let m = t.message.as_deref()?;
    let g = m.find("got")?;
    let rest = m[g + 3..].trim_start_matches([':', ' ']);
    let (got, want) = rest.split_once(", want").or_else(|| rest.split_once("; want"))?;
    Some((unrepr(want.trim_start_matches([':', ' ']).trim()), unrepr(got.trim())))
}

/// Jest / Vitest: the "- Expected / + Received" block, or the
/// "Expected: … / Received: …" lines.
fn js_diff(out: &[String]) -> Option<(String, String)> {
    if let Some(i) = out.iter().position(|l| l.trim_start().starts_with("- Expected")) {
        let base = out[i].len() - out[i].trim_start().len();
        let mut j = i + 1;
        if out.get(j).is_some_and(|l| l.trim_start().starts_with("+ Received")) {
            j += 1;
        }
        while out.get(j).is_some_and(|l| l.trim().is_empty()) {
            j += 1;
        }
        let block: Vec<&str> = out[j..].iter().take_while(|l| !l.trim().is_empty()).map(|l| l.get(base..).unwrap_or("")).collect();
        if let Some(d) = marker_diff(&block) {
            return Some(d);
        }
    }
    let find = |w: &str| out.iter().find_map(|l| l.trim().strip_prefix(w).map(|v| v.trim().to_string()));
    let (e, a) = (find("Expected:")?, find("Received:")?);
    Some((unrepr(&e), unrepr(&a)))
}

/// One value per line when it is a long one-line structure
/// (`{'a': 1, 'b': [1, 2]}`, `Foo { a: 1 }`), so the diff lines up.
pub fn pretty(s: &str) -> String {
    if s.contains('\n') || s.chars().count() <= 60 || !s.contains([',', '{', '[', '(']) {
        return s.to_string();
    }
    let mut out = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut esc = false;
    let pad = |n: usize| "    ".repeat(n);
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                out.push(c);
            }
            '{' | '[' | '(' => {
                out.push(c);
                // Empty: keep `[]` together.
                if matches!(chars.peek(), Some('}' | ']' | ')')) {
                    continue;
                }
                depth += 1;
                out.push('\n');
                out.push_str(&pad(depth));
                while chars.peek() == Some(&' ') {
                    chars.next();
                }
            }
            '}' | ']' | ')' => {
                if out.ends_with(['{', '[', '(']) {
                    out.push(c);
                    continue;
                }
                depth = depth.saturating_sub(1);
                let trimmed = out.trim_end().len();
                out.truncate(trimmed);
                out.push(',');
                out.push('\n');
                out.push_str(&pad(depth));
                out.push(c);
            }
            ',' => {
                out.push(',');
                out.push('\n');
                out.push_str(&pad(depth));
                while chars.peek() == Some(&' ') {
                    chars.next();
                }
            }
            _ => out.push(c),
        }
    }
    // No trailing comma after a lone value.
    out.replace(",,", ",")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> Run {
        let mut r = Run::new(None, 0);
        for (i, l) in text.lines().enumerate() {
            r.push(l, i as u64 * 10);
        }
        r
    }

    fn get<'a>(r: &'a Run, id: &str) -> &'a Test {
        r.tests.iter().find(|t| t.id == id).unwrap_or_else(|| panic!("no test {id}: {:?}", r.tests.iter().map(|t| &t.id).collect::<Vec<_>>()))
    }

    #[test]
    fn pytest_verbose() {
        let r = run(r#"============================= test session starts ==============================
platform darwin -- Python 3.12.1, pytest-8.0.0, pluggy-1.4.0 -- /x/.venv/bin/python
collecting ... collected 5 items

tests/test_math.py::test_add PASSED                                      [ 20%]
tests/test_math.py::test_div FAILED                                      [ 40%]
tests/test_math.py::TestThing::test_x[1-2] PASSED                        [ 60%]
tests/test_math.py::test_skip SKIPPED (no network)                       [ 80%]
tests/test_math.py::test_err ERROR                                       [100%]

==================================== ERRORS ====================================
__________________________ ERROR at setup of test_err __________________________

    @pytest.fixture
    def db():
>       raise RuntimeError("boom")
E       RuntimeError: boom

tests/test_math.py:5: RuntimeError
=================================== FAILURES ===================================
___________________________________ test_div ___________________________________

    def test_div():
>       assert 1 / 1 == 2
E       assert 1.0 == 2

tests/test_math.py:12: AssertionError
=========================== short test summary info ============================
FAILED tests/test_math.py::test_div - assert 1.0 == 2
ERROR tests/test_math.py::test_err - RuntimeError: boom
============= 1 failed, 2 passed, 1 skipped, 1 error in 0.05s =============="#);
        assert_eq!(r.runner, Some(Runner::Pytest));
        assert_eq!(r.total, Some(5));
        assert_eq!(r.tests.len(), 5);
        assert!(r.done);
        assert_eq!(r.summary.as_deref(), Some("1 failed, 2 passed, 1 skipped, 1 error in 0.05s"));
        let d = get(&r, "tests/test_math.py::test_div");
        assert_eq!(d.status, Status::Failed);
        assert_eq!(d.message.as_deref(), Some("assert 1.0 == 2"));
        assert_eq!(d.loc, Some(("tests/test_math.py".into(), 12)));
        assert!(d.output.iter().any(|l| l.contains("assert 1 / 1 == 2")));
        let e = get(&r, "tests/test_math.py::test_err");
        assert_eq!(e.status, Status::Error);
        assert_eq!(e.message.as_deref(), Some("RuntimeError: boom"));
        let p = get(&r, "tests/test_math.py::TestThing::test_x[1-2]");
        assert_eq!(p.path, vec!["tests/test_math.py", "TestThing", "test_x", "[1-2]"]);
        let s = get(&r, "tests/test_math.py::test_skip");
        assert_eq!((s.status, s.message.as_deref()), (Status::Skipped, Some("no network")));
        assert_eq!(r.counts(), [2, 2, 1, 0]);
    }

    #[test]
    fn pytest_plain() {
        // pytest-sugar's lines.
        assert_eq!(
            sugar_result("apps/api/tests/test_d.py::ShipmentFormTest.test_ok ✓                10% ▉"),
            Some(("apps/api/tests/test_d.py::ShipmentFormTest::test_ok".into(), Status::Passed, None))
        );
        assert_eq!(sugar_result("tests/a.py::test_x[1.5] ⨯  20% ██").map(|r| (r.0, r.1)), Some(("tests/a.py::test_x[1.5]".into(), Status::Failed)));
        assert_eq!(sugar_result("tests/a.py::test_y s").map(|r| r.1), Some(Status::Skipped));
        assert_eq!(sugar_result("tests/a.py::test_y PASSED [ 50%]"), None);
        // No -v: names come from the failures and the summary.
        let r = run(r#"============================= test session starts ==============================
collected 3 items

tests/test_a.py .F.                                                      [100%]

=================================== FAILURES ===================================
_________________________________ TestA.test_b _________________________________
E       assert False
tests/test_a.py:8: AssertionError
=========================== short test summary info ============================
FAILED tests/test_a.py::TestA::test_b - assert False
========================= 1 failed, 2 passed in 0.01s ========================="#);
        assert_eq!(r.tests.len(), 1);
        let t = get(&r, "tests/test_a.py::TestA::test_b");
        assert_eq!(t.path, vec!["tests/test_a.py", "TestA", "test_b"]);
        assert_eq!(t.status, Status::Failed);
        assert_eq!(t.loc, Some(("tests/test_a.py".into(), 8)));
    }

    #[test]
    fn pytest_xdist_and_durations() {
        let r = run(r#"============================= test session starts ==============================
[gw0] [ 50%] PASSED tests/test_a.py::test_one
[gw1] [100%] FAILED tests/test_a.py::test_two
============================= slowest durations ==============================
0.51s call     tests/test_a.py::test_one
0.01s setup    tests/test_a.py::test_one
========================= 1 failed, 1 passed in 0.6s ========================="#);
        assert_eq!(get(&r, "tests/test_a.py::test_one").ms, Some(520));
        assert_eq!(get(&r, "tests/test_a.py::test_two").status, Status::Failed);
    }

    #[test]
    fn unittest_verbose() {
        let r = run(r#"test_add (tests.test_m.MathTest.test_add) ... ok
test_div (tests.test_m.MathTest.test_div) ... FAIL
test_old (tests.test_m.MathTest)
Docstring of the test ... skipped 'not today'
test_boom (tests.test_m.MathTest.test_boom) ... ERROR

======================================================================
ERROR: test_boom (tests.test_m.MathTest.test_boom)
----------------------------------------------------------------------
Traceback (most recent call last):
  File "/p/tests/test_m.py", line 14, in test_boom
    raise ValueError("x")
ValueError: x

======================================================================
FAIL: test_div (tests.test_m.MathTest.test_div)
----------------------------------------------------------------------
Traceback (most recent call last):
  File "/p/tests/test_m.py", line 9, in test_div
    self.assertEqual(1, 2)
AssertionError: 1 != 2

----------------------------------------------------------------------
Ran 4 tests in 0.001s

FAILED (failures=1, errors=1, skipped=1)"#);
        assert_eq!(r.runner, Some(Runner::Unittest));
        assert_eq!(r.tests.len(), 4);
        assert_eq!(r.total, Some(4));
        assert!(r.done);
        let d = get(&r, "tests.test_m.MathTest.test_div");
        assert_eq!(d.status, Status::Failed);
        assert_eq!(d.message.as_deref(), Some("AssertionError: 1 != 2"));
        assert_eq!(d.loc, Some(("/p/tests/test_m.py".into(), 9)));
        assert_eq!(d.path, vec!["tests.test_m", "MathTest", "test_div"]);
        assert_eq!(get(&r, "tests.test_m.MathTest.test_boom").message.as_deref(), Some("ValueError: x"));
        let s = get(&r, "tests.test_m.MathTest.test_old");
        assert_eq!((s.status, s.message.as_deref()), (Status::Skipped, Some("not today")));
    }

    #[test]
    fn cargo() {
        let r = run(r#"   Compiling wicterm v0.1.12 (/p)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 3.10s
     Running unittests src/main.rs (target/debug/deps/wicterm-0a1b)

running 3 tests
test gui::logs::tests::queries ... ok
test gui::logs::tests::wrapping ... FAILED
test config::tests::slow ... ignored, takes long

failures:

---- gui::logs::tests::wrapping stdout ----

thread 'gui::logs::tests::wrapping' panicked at src/gui/logs.rs:1548:9:
assertion `left == right` failed
  left: 1
 right: 2
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace


failures:
    gui::logs::tests::wrapping

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s

     Running tests/cli.rs (target/debug/deps/cli-9f)

running 1 test
test starts ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
"#);
        assert_eq!(r.runner, Some(Runner::Cargo));
        assert_eq!(r.total, Some(4));
        assert_eq!(r.tests.len(), 4);
        let w = get(&r, "gui::logs::tests::wrapping");
        assert_eq!(w.status, Status::Failed);
        assert_eq!(w.group.as_deref(), Some("src/main.rs"));
        assert_eq!(w.loc, Some(("src/gui/logs.rs".into(), 1548)));
        assert_eq!(w.message.as_deref(), Some("assertion `left == right` failed"));
        assert_eq!(w.path, vec!["gui", "logs", "tests", "wrapping"]);
        assert_eq!(get(&r, "config::tests::slow").message.as_deref(), Some("takes long"));
        assert_eq!(get(&r, "starts").group.as_deref(), Some("tests/cli.rs"));
        assert_eq!(r.summary.as_deref(), Some("FAILED. 2 passed; 1 failed; 1 ignored"));
    }

    #[test]
    fn go() {
        let r = run("=== RUN   TestAdd\n--- PASS: TestAdd (0.00s)\n=== RUN   TestTable\n=== RUN   TestTable/neg\n    math_test.go:21: got -1, want 1\n=== RUN   TestTable/zero\n--- FAIL: TestTable (0.01s)\n    --- FAIL: TestTable/neg (0.00s)\n    --- PASS: TestTable/zero (0.00s)\nFAIL\nFAIL\texample.com/m/math\t0.012s\n=== RUN   TestOther\n--- SKIP: TestOther (0.00s)\n    other_test.go:5: later\nok  \texample.com/m/other\t0.003s");
        assert_eq!(r.runner, Some(Runner::Go));
        assert_eq!(r.tests.len(), 5);
        let n = get(&r, "TestTable/neg");
        assert_eq!(n.status, Status::Failed);
        assert_eq!(n.loc, Some(("math_test.go".into(), 21)));
        assert_eq!(n.message.as_deref(), Some("got -1, want 1"));
        assert_eq!(n.group.as_deref(), Some("example.com/m/math"));
        assert_eq!(n.path, vec!["TestTable", "neg"]);
        assert_eq!(get(&r, "TestTable").ms, Some(10));
        let o = get(&r, "TestOther");
        assert_eq!((o.status, o.group.as_deref()), (Status::Skipped, Some("example.com/m/other")));
    }

    #[test]
    fn jest() {
        let r = run(" PASS  src/sum.test.js\n  math\n    ✓ adds (3 ms)\n    ✕ subtracts (1 ms)\n    ○ skipped later\n  ✓ top level\n\n  ● math › subtracts\n\n    expect(received).toBe(expected)\n\n      at Object.<anonymous> (src/sum.test.js:9:21)\n\nTests:       1 failed, 1 skipped, 2 passed, 4 total\nRan all test suites.");
        assert_eq!(r.runner, Some(Runner::Jest));
        assert_eq!(r.tests.len(), 4);
        let s = get(&r, "math subtracts");
        assert_eq!(s.status, Status::Failed);
        assert_eq!(s.group.as_deref(), Some("src/sum.test.js"));
        assert_eq!(s.path, vec!["math", "subtracts"]);
        assert_eq!(s.message.as_deref(), Some("expect(received).toBe(expected)"));
        assert_eq!(s.loc, Some(("src/sum.test.js".into(), 9)));
        assert_eq!(get(&r, "math adds").ms, Some(3));
        assert_eq!(get(&r, "top level").path, vec!["top level"]);
        assert_eq!(get(&r, "math later").status, Status::Skipped);
        assert_eq!(r.total, Some(4));
        assert!(r.done);
    }

    #[test]
    fn vitest() {
        let r = run(" RUN  v1.2.0 /p\n\n ✓ src/a.test.ts > math > adds 2ms\n × src/a.test.ts > math > subs 3ms\n ↓ src/a.test.ts > later [skipped]\n\n⎯⎯⎯⎯⎯⎯⎯ Failed Tests 1 ⎯⎯⎯⎯⎯⎯⎯\n\n FAIL  src/a.test.ts > math > subs\nAssertionError: expected 1 to be 2\n ❯ src/a.test.ts:9:15\n\n⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯\n\n Test Files  1 failed (1)\n      Tests  1 failed | 1 passed | 1 skipped (3)\n   Duration  300ms");
        assert_eq!(r.runner, Some(Runner::Vitest));
        assert_eq!(r.tests.len(), 3);
        let s = get(&r, "math subs");
        assert_eq!(s.status, Status::Failed);
        assert_eq!(s.message.as_deref(), Some("AssertionError: expected 1 to be 2"));
        assert_eq!(s.loc, Some(("src/a.test.ts".into(), 9)));
        assert_eq!(s.group.as_deref(), Some("src/a.test.ts"));
        assert_eq!(get(&r, "later").status, Status::Skipped);
        assert_eq!(r.total, Some(3));
        assert!(r.done);
    }


    #[test]
    fn diffs() {
        let mut r = run(r#"=== test session starts ===
tests/a.py::test_d FAILED
tests/a.py::test_s FAILED
=================================== FAILURES ===================================
____ test_d ____
E       AssertionError: assert {'a': 1, 'b': 2} == {'a': 2, 'b': 2}
E
E         Full diff: (-: missing in left side, +: extra in left side)
E           {
E         -     'a': 2,
E         ?          ^
E         +     'a': 1,
E         ?          ^
E               'b': 2,
E           }
tests/a.py:3: AssertionError
____ test_s ____
E       AssertionError: assert 'foo\nbar' == 'foo\nbaz'
tests/a.py:6: AssertionError
=== 2 failed in 0.1s ==="#);
        r.runner = Some(Runner::Pytest);
        let d = expected_actual(Runner::Pytest, get(&r, "tests/a.py::test_d")).unwrap();
        assert_eq!(d, ("{\n    'a': 2,\n    'b': 2,\n}".into(), "{\n    'a': 1,\n    'b': 2,\n}".into()));
        let s = expected_actual(Runner::Pytest, get(&r, "tests/a.py::test_s")).unwrap();
        assert_eq!(s, ("foo\nbaz".into(), "foo\nbar".into()));

        let c = run("     Running unittests src/main.rs (target/debug/deps/x)\nrunning 1 test\ntest t ... FAILED\n\nfailures:\n\n---- t stdout ----\nthread 't' panicked at src/a.rs:3:5:\nassertion `left == right` failed\n  left: \"abc\"\n right: \"abd\"\n\nfailures:\n    t\n");
        assert_eq!(expected_actual(Runner::Cargo, get(&c, "t")), Some(("abd".into(), "abc".into())));

        let u = run("test_a (m.T.test_a) ... FAIL\n\n======================================================================\nFAIL: test_a (m.T.test_a)\n----------------------------------------------------------------------\nTraceback (most recent call last):\n  File \"/p/m.py\", line 5, in test_a\n    self.assertEqual([1, 2], [1, 3])\nAssertionError: Lists differ: [1, 2] != [1, 3]\n\nFirst differing element 1:\n2\n3\n\n- [1, 2]\n?     ^\n\n+ [1, 3]\n?     ^\n\n----------------------------------------------------------------------\nRan 1 test in 0.001s\n\nFAILED (failures=1)");
        let t = get(&u, "m.T.test_a");
        assert_eq!(t.message.as_deref(), Some("AssertionError: Lists differ: [1, 2] != [1, 3]"));
        assert_eq!(expected_actual(Runner::Unittest, t), Some(("[1, 3]".into(), "[1, 2]".into())));

        let j = run(" FAIL  src/a.test.js\n  ✕ obj (2 ms)\n\n  ● obj\n\n    expect(received).toEqual(expected) // deep equality\n\n    - Expected  - 1\n    + Received  + 1\n\n      Object {\n    -   \"a\": 2,\n    +   \"a\": 1,\n      }\n\n      at Object.<anonymous> (src/a.test.js:3:15)\n");
        assert_eq!(expected_actual(Runner::Jest, get(&j, "obj")), Some(("Object {\n  \"a\": 2,\n}".into(), "Object {\n  \"a\": 1,\n}".into())));

        let g = run("=== RUN   TestX\n    x_test.go:9: got 1, want 2\n--- FAIL: TestX (0.00s)\nFAIL\nFAIL\tex/m\t0.01s");
        assert_eq!(expected_actual(Runner::Go, get(&g, "TestX")), Some(("2".into(), "1".into())));
        assert_eq!(pretty("{'aaaaaaaaaa': 1, 'bbbbbbbbbbbb': [1, 2], 'cccccccccccc': {}, 'dddddddddddd': 'x, y'}"), "{\n    'aaaaaaaaaa': 1,\n    'bbbbbbbbbbbb': [\n        1,\n        2,\n    ],\n    'cccccccccccc': {},\n    'dddddddddddd': 'x, y',\n}");
    }

    #[test]
    fn not_tests() {
        let r = run("hello\nINFO server started\n");
        assert_eq!(r.runner, None);
        assert!(r.tests.is_empty());
    }
}
