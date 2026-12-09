//! Logs view: a terminal tab's output shown the way log platforms show it
//! (Datadog, Better Stack, CloudWatch): one row per entry with its time,
//! level and service, a search with `key:value` filters, level facets, a
//! histogram, and a side panel with the entry's attributes as a JSON tree.
//!
//! The lines come from the daemon (logbuf.rs) over a connection of their
//! own, so a daemon too old to know the request only drops that one.
//! ⇧⌘L switches the active tab between the terminal and its logs.

use super::logparse::{self, Entry, Format, LEVELS, Level, Parser};
use super::*;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

/// How often the view asks the daemon for new lines.
const POLL: Duration = Duration::from_millis(250);
/// Lines asked for at once.
const BATCH: u32 = 5000;
/// Rows of the histogram.
const HIST_ROWS: f32 = 3.0;

pub struct Batch {
    pub tab: TabId,
    pub first: u64,
    pub lines: Vec<proto::LogLine>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LogHit {
    Search,
    Live,
    LastRun,
    Clear,
    Terminal,
    /// A level chip (index into LEVELS).
    Level(usize),
    /// A row of the table (entry index).
    Row(usize),
    /// A histogram bar: jump to its first entry.
    Bucket(usize),
    DetailClose,
    /// Fold / unfold a node of the attributes tree.
    Node(String),
    /// A value in the tree: filter by it (key, value).
    Value(String, String),
    CopyRaw,
    CopyJson,
    /// Show the entries of a trace.
    Trace(String),
    Prev,
    Next,
}

pub(super) struct Fetcher {
    stop: Arc<AtomicBool>,
}

impl Drop for Fetcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Op {
    /// Glob, lowercased (`*` matches anything).
    Eq(String),
    Gt(f64),
    Ge(f64),
    Lt(f64),
    Le(f64),
}

#[derive(Clone, Debug, PartialEq)]
struct Term {
    neg: bool,
    /// None: free text.
    key: Option<String>,
    op: Op,
}

pub struct LogView {
    pub open: bool,
    parser: Parser,
    /// Entries before this one were cleared.
    floor: usize,
    pub search: TextField,
    pub search_focus: bool,
    terms: Vec<Term>,
    levels_off: [bool; 7],
    /// Only the entries of the last command run in the tab.
    last_run: bool,
    /// Indexes into the entries that pass every filter.
    filtered: Vec<usize>,
    /// Entries that match the search, by level (the chips' counts).
    counts: [usize; 7],
    /// Entries looked at for `filtered` (new ones are added as they come).
    checked: usize,
    /// First visible row (index into `filtered`).
    scroll: usize,
    pub follow: bool,
    /// Selected entry (index into the entries); its detail panel is open.
    sel: Option<usize>,
    /// The other end of a selection of several rows (drag or ⇧-click), as
    /// an entry index: rows from `sel` to it are selected.
    sel_end: Option<usize>,
    /// The row a drag started on (the button is down).
    drag_from: Option<usize>,
    detail_scroll: usize,
    /// Tree nodes folded / unfolded by hand (against their default).
    toggled: HashSet<String>,
    error: Option<String>,
    fetcher: Option<Fetcher>,
    /// Sequence number of the last line received.
    seen: u64,
    /// Some line came from a command block (the shell has integration).
    any_block: bool,
    /// Rows the table showed last time it was drawn.
    rows: usize,
    detail_rows: usize,
    /// Areas of the last drawing, for the wheel.
    table_rect: Rect,
    detail_rect: Rect,
}

impl LogView {
    fn new() -> Self {
        Self {
            open: true,
            parser: Parser::default(),
            floor: 0,
            search: TextField::new(""),
            search_focus: false,
            terms: Vec::new(),
            levels_off: [false; 7],
            last_run: false,
            filtered: Vec::new(),
            counts: [0; 7],
            checked: 0,
            scroll: 0,
            follow: true,
            sel: None,
            sel_end: None,
            drag_from: None,
            detail_scroll: 0,
            toggled: HashSet::new(),
            error: None,
            fetcher: None,
            seen: 0,
            any_block: false,
            rows: 20,
            detail_rows: 20,
            table_rect: Rect::default(),
            detail_rect: Rect::default(),
        }
    }

    fn entries(&self) -> &[Entry] {
        &self.parser.entries
    }

    fn last_block(&self) -> Option<BlockId> {
        self.entries().iter().rev().find_map(|e| e.block)
    }

    /// Filters changed: look at every entry again.
    fn refilter(&mut self) {
        self.filtered.clear();
        self.counts = [0; 7];
        self.checked = self.floor;
        self.extend_filter();
        if self.follow {
            self.scroll_to_end();
        } else {
            self.scroll = self.scroll.min(self.filtered.len().saturating_sub(1));
        }
    }

    /// Look at the entries not checked yet.
    fn extend_filter(&mut self) {
        let block = if self.last_run { self.last_block() } else { None };
        let n = self.parser.entries.len();
        for i in self.checked..n {
            let e = &self.parser.entries[i];
            if self.last_run && e.block != block {
                continue;
            }
            // With shell integration, lines printed at the prompt are not a program's.
            if self.any_block && e.block.is_none() {
                continue;
            }
            if !self.terms.iter().all(|t| term_matches(t, e)) {
                continue;
            }
            self.counts[e.level.index()] += 1;
            if !self.levels_off[e.level.index()] {
                self.filtered.push(i);
            }
        }
        self.checked = n;
    }

    fn scroll_to_end(&mut self) {
        self.scroll = self.filtered.len().saturating_sub(self.rows.max(1));
    }

    /// New lines from the daemon.
    fn add(&mut self, lines: &[proto::LogLine]) {
        if lines.is_empty() {
            return;
        }
        let block_before = self.last_block();
        let n = self.parser.entries.len();
        let lines: Vec<proto::LogLine> = lines.iter().filter(|l| !l.text.trim().is_empty()).cloned().collect();
        let lines = &lines[..];
        // The first line from a command: hide what was printed at the prompt.
        let again = !self.any_block && lines.iter().any(|l| l.block.is_some());
        self.any_block |= again;
        // The last entry may grow (continuation lines): check it again.
        let mut grew = false;
        for l in lines {
            if self.parser.push(l) && self.parser.entries.len() == n {
                grew = true;
            }
        }
        if self.last_run && self.last_block() != block_before {
            // A new command started: "last run" now means that one.
            self.refilter();
            return;
        }
        if grew || again {
            // The last entry changed (more lines, maybe a new level), or the
            // prompt's lines must go: look at everything again.
            self.refilter();
            return;
        }
        self.extend_filter();
        if self.follow {
            self.scroll_to_end();
        }
    }

    fn set_query(&mut self, q: &str) {
        self.terms = parse_query(q);
        self.refilter();
    }

    /// Add `key:value` (or `-key:value`) to the search.
    fn add_filter(&mut self, key: &str, value: &str, neg: bool) {
        let v = if value.is_empty() || value.contains([' ', '"', ':']) {
            format!("\"{}\"", value.replace('"', "\\\""))
        } else {
            value.to_string()
        };
        let term = format!("{}{key}:{v}", if neg { "-" } else { "" });
        let mut q = self.search.text().trim().to_string();
        if !q.split(' ').any(|t| t == term) {
            if !q.is_empty() {
                q.push(' ');
            }
            q.push_str(&term);
        }
        self.search = TextField::new(&q);
        self.set_query(&q);
    }

    /// The selected entries, in order: the range from `sel` to `sel_end`
    /// among the filtered rows, or just `sel`.
    fn selected_entries(&self) -> Vec<usize> {
        let Some(a) = self.sel_row() else { return Vec::new() };
        let b = self.sel_end.and_then(|e| self.filtered.binary_search(&e).ok()).unwrap_or(a);
        self.filtered[a.min(b)..=a.max(b)].to_vec()
    }

    /// Raw text of the selected rows, as the program printed them.
    fn selected_text(&self) -> Option<(String, usize)> {
        let rows = self.selected_entries();
        let lines: Vec<String> = rows.iter().filter_map(|&i| self.parser.entries.get(i)).map(|e| e.raw.join("\n")).collect();
        (!lines.is_empty()).then(|| (lines.join("\n"), lines.len()))
    }

    /// Position of the selection in the filtered rows.
    fn sel_row(&self) -> Option<usize> {
        let s = self.sel?;
        self.filtered.binary_search(&s).ok()
    }

    fn select_row(&mut self, row: usize) {
        let Some(&i) = self.filtered.get(row) else { return };
        if self.sel != Some(i) {
            self.detail_scroll = 0;
        }
        self.sel = Some(i);
        let rows = self.rows.max(1);
        if row < self.scroll {
            self.scroll = row;
        } else if row >= self.scroll + rows {
            self.scroll = row + 1 - rows;
        }
        self.follow = row + 1 == self.filtered.len();
    }

    fn scroll_by(&mut self, delta: i32) {
        let max = self.filtered.len().saturating_sub(self.rows.max(1));
        self.scroll = (self.scroll as i64 - delta as i64).clamp(0, max as i64) as usize;
        self.follow = self.scroll >= max;
    }
}

// ------------------------------------------------------------------ search

/// `error "two words" -debug level:warn status:>=500 @user.id:42 service:api*`
fn parse_query(q: &str) -> Vec<Term> {
    let mut out = Vec::new();
    let chars: Vec<char> = q.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i] == ' ' {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let neg = chars[i] == '-' && i + 1 < chars.len() && chars[i + 1] != ' ';
        if neg {
            i += 1;
        }
        // A token: quoted parts keep their spaces.
        let mut tok = String::new();
        let mut key: Option<String> = None;
        let mut quoted = false;
        while i < chars.len() && (chars[i] != ' ' || quoted) {
            let c = chars[i];
            if c == '"' {
                quoted = !quoted;
            } else if c == '\\' && quoted && i + 1 < chars.len() {
                i += 1;
                tok.push(chars[i]);
            } else if c == ':' && !quoted && key.is_none() && !tok.is_empty() && chars.get(i + 1) != Some(&'/') {
                key = Some(std::mem::take(&mut tok));
            } else {
                tok.push(c);
            }
            i += 1;
        }
        let key = key.map(|k| k.trim_start_matches('@').to_string());
        let op = match key {
            Some(_) => {
                let num = |s: &str| s.trim().parse::<f64>().ok();
                if let Some(n) = tok.strip_prefix(">=").and_then(num) {
                    Op::Ge(n)
                } else if let Some(n) = tok.strip_prefix("<=").and_then(num) {
                    Op::Le(n)
                } else if let Some(n) = tok.strip_prefix('>').and_then(num) {
                    Op::Gt(n)
                } else if let Some(n) = tok.strip_prefix('<').and_then(num) {
                    Op::Lt(n)
                } else {
                    Op::Eq(tok.to_lowercase())
                }
            }
            None => Op::Eq(tok.to_lowercase()),
        };
        if key.is_none() && matches!(&op, Op::Eq(s) if s.is_empty()) {
            continue;
        }
        out.push(Term { neg, key, op });
    }
    out
}

fn glob(pat: &str, s: &str) -> bool {
    if !pat.contains('*') {
        return s == pat;
    }
    let parts: Vec<&str> = pat.split('*').collect();
    let mut pos = 0;
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() {
            continue;
        }
        if i == 0 {
            if !s.starts_with(p) {
                return false;
            }
            pos = p.len();
        } else if i == parts.len() - 1 {
            return s.len() >= pos + p.len() && s.ends_with(p);
        } else {
            match s[pos..].find(p) {
                Some(f) => pos += f + p.len(),
                None => return false,
            }
        }
    }
    true
}

fn term_matches(t: &Term, e: &Entry) -> bool {
    let m = match (&t.key, &t.op) {
        (None, Op::Eq(s)) => e.haystack.contains(s.as_str()),
        (None, _) => true,
        (Some(k), op) => key_matches(k, op, e),
    };
    m != t.neg
}

fn key_matches(k: &str, op: &Op, e: &Entry) -> bool {
    let value: Option<String> = match k {
        "level" | "status" | "severity" if k == "level" || !e.attrs.as_ref().and_then(|a| logparse::lookup(a, k)).is_some_and(Value::is_number) => {
            if let Op::Eq(s) = op {
                return Level::parse(s).map(|l| l == e.level).unwrap_or_else(|| glob(s, e.level.name()));
            }
            None
        }
        "service" if e.service.is_some() => e.service.clone(),
        "message" | "msg" => {
            if let Op::Eq(s) = op {
                let m = e.message.to_lowercase();
                return if s.contains('*') { glob(s, &m) } else { m.contains(s.as_str()) };
            }
            None
        }
        "trace_id" | "trace" if e.trace_id.is_some() => e.trace_id.clone(),
        "span_id" if e.span_id.is_some() => e.span_id.clone(),
        _ => e.attrs.as_ref().and_then(|a| logparse::lookup(a, k)).map(|v| match v {
            Value::String(s) => s.clone(),
            v => v.to_string(),
        }),
    };
    let Some(v) = value else { return false };
    match op {
        Op::Eq(s) => glob(s, &v.to_lowercase()),
        Op::Gt(n) => v.parse::<f64>().is_ok_and(|x| x > *n),
        Op::Ge(n) => v.parse::<f64>().is_ok_and(|x| x >= *n),
        Op::Lt(n) => v.parse::<f64>().is_ok_and(|x| x < *n),
        Op::Le(n) => v.parse::<f64>().is_ok_and(|x| x <= *n),
    }
}

// ------------------------------------------------------------------ fetching

/// Ask the daemon for the tab's lines from `since` on, every `POLL`, and
/// hand them to the GUI wrapped by `wrap` (the logs and tests views).
pub(super) fn spawn_fetcher(tab: TabId, since: u64, proxy: EventLoopProxy<UserEvent>, wrap: fn(Batch) -> UserEvent) -> Fetcher {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::Builder::new()
        .name("logs".into())
        .spawn(move || {
            let send = |b: Batch| proxy.send_event(wrap(b)).is_ok();
            let fail = |e: String| {
                let _ = proxy.send_event(wrap(Batch { tab, first: 0, lines: Vec::new(), error: Some(e) }));
            };
            let mut conn = match client::connect_existing() {
                Ok(c) => c,
                Err(e) => return fail(e.to_string()),
            };
            let mut since = since;
            while !flag.load(Ordering::Relaxed) {
                let reply = conn.request(&ClientMsg::LogLines { tab, since, max: BATCH });
                let more = match reply {
                    Ok(ServerMsg::LogLines { first, lines, .. }) => {
                        let full = lines.len() as u32 >= BATCH;
                        if let Some(l) = lines.last() {
                            since = l.seq + 1;
                        } else if since < first {
                            since = first;
                        }
                        if !lines.is_empty() && !send(Batch { tab, first, lines, error: None }) {
                            return;
                        }
                        full
                    }
                    Ok(_) => false,
                    Err(e) => {
                        let msg = e.to_string();
                        if msg.contains("no such tab") {
                            return fail("the tab is gone".into());
                        }
                        // An older daemon drops the connection on a request it does not know.
                        return fail(
                            "The running daemon is older than this view. Restart it to use it: `wicterm kill-server` (this closes the sessions).".into(),
                        );
                    }
                };
                if !more {
                    std::thread::sleep(POLL);
                }
            }
        })
        .expect("spawn logs thread");
    Fetcher { stop }
}

// ------------------------------------------------------------------ tree

enum DRow {
    /// Plain text: (text, color, bold).
    Text(String, Rgba, bool),
    /// A section title.
    Section(&'static str),
    /// Buttons (label, hit).
    Buttons(Vec<(String, LogHit)>),
    /// A tree node: depth, key, path, value summary, color, folded state
    /// (None for leaves), filter (key, value) of a leaf.
    Node { depth: usize, key: String, path: String, value: String, color: Rgba, fold: Option<bool>, filter: Option<(String, String)> },
    /// The rest of a long value, under its node.
    More { depth: usize, text: String, color: Rgba },
    Gap,
}

impl App {
    fn level_color(&self, l: Level) -> Rgba {
        let a = &self.theme.ansi;
        match l {
            Level::Fatal => a[13],
            Level::Error => a[9],
            Level::Warn => a[11],
            Level::Info => a[12],
            Level::Debug => mix(self.theme.fg, self.theme.bg, 0.45),
            Level::Trace | Level::None => mix(self.theme.fg, self.theme.bg, 0.6),
        }
    }

    /// A stable colour for a service name.
    fn service_color(&self, s: &str) -> Rgba {
        let h = s.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
        let pick = [14usize, 13, 10, 12, 11, 6, 5, 2];
        self.theme.ansi[pick[h as usize % pick.len()]]
    }

    fn tree_rows(&self, v: &LogView, e: &Entry, width: usize) -> Vec<DRow> {
        let th = &self.theme;
        let muted = th.sb_muted;
        let mut rows = Vec::new();
        // Header.
        rows.push(DRow::Text(e.message.clone(), th.fg, true));
        let mut meta = vec![logparse::fmt_full_time(e.time())];
        if let Some(s) = &e.service {
            meta.push(s.clone());
        }
        meta.push(
            match e.format {
                Format::Json => "JSON",
                Format::Logfmt => "logfmt",
                Format::Text => "text",
            }
            .into(),
        );
        if e.ts.is_none() {
            meta.push("time of arrival".into());
        }
        rows.push(DRow::Text(meta.join("  ·  "), muted, false));
        let mut buttons = vec![("Copy line".to_string(), LogHit::CopyRaw)];
        if e.attrs.is_some() {
            buttons.push(("Copy JSON".into(), LogHit::CopyJson));
        }
        if let Some(t) = &e.trace_id {
            buttons.push(("Logs of this trace".into(), LogHit::Trace(t.clone())));
        }
        buttons.push(("‹ Prev".into(), LogHit::Prev));
        buttons.push(("Next ›".into(), LogHit::Next));
        rows.push(DRow::Buttons(buttons));
        rows.push(DRow::Gap);

        // Wrap the message when it is long.
        if let Some(DRow::Text(m, ..)) = rows.first() {
            if m.chars().count() > width || m.contains('\n') {
                let lines = wrap(m, width);
                rows.remove(0);
                for (i, l) in lines.into_iter().take(40).enumerate() {
                    rows.insert(i, DRow::Text(l, th.fg, true));
                }
            }
        }

        if let Some(a) = &e.attrs {
            rows.push(DRow::Section("ATTRIBUTES"));
            if let Some(t) = &e.trace_id {
                rows.push(DRow::Node {
                    depth: 0,
                    key: "trace".into(),
                    path: "\u{1}trace".into(),
                    value: t.clone(),
                    color: th.accent,
                    fold: None,
                    filter: Some(("trace_id".into(), t.clone())),
                });
            }
            self.tree_value(v, &mut rows, a, "", "", 0, width, true);
            rows.push(DRow::Gap);
        }
        if e.format == Format::Text || e.raw.len() > 1 {
            rows.push(DRow::Section(if e.raw.len() > 1 { "LINES" } else { "LINE" }));
            for l in &e.raw {
                for w in wrap(l, width) {
                    rows.push(DRow::Text(w, th.fg, false));
                }
            }
        }
        rows
    }

    /// Rows for a value; `filterable` is false inside a JSON string.
    #[allow(clippy::too_many_arguments)]
    fn tree_value(&self, v: &LogView, rows: &mut Vec<DRow>, val: &Value, key: &str, path: &str, depth: usize, width: usize, filterable: bool) {
        let th = &self.theme;
        let a = &th.ansi;
        let children: Option<Vec<(String, &Value)>> = match val {
            Value::Object(m) => Some(m.iter().map(|(k, v)| (k.clone(), v)).collect()),
            Value::Array(xs) => Some(xs.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect()),
            _ => None,
        };
        // The root object: its keys at depth 0.
        if path.is_empty() {
            if let Some(ch) = children {
                for (k, c) in ch {
                    self.tree_value(v, rows, c, &k, &k, 0, width, filterable);
                }
            }
            return;
        }
        if let Some(ch) = children {
            let open_default = depth < 2 && ch.len() <= 30;
            let open = open_default != v.toggled.contains(path);
            let summary = match val {
                Value::Object(_) => format!("{{{}}}", ch.len()),
                _ => format!("[{}]", ch.len()),
            };
            rows.push(DRow::Node {
                depth,
                key: key.into(),
                path: path.into(),
                value: if open { summary } else { format!("{summary} {}", one_line(&val.to_string(), 80)) },
                color: th.sb_muted,
                fold: Some(open),
                filter: None,
            });
            if open {
                for (k, c) in ch {
                    self.tree_value(v, rows, c, &k, &format!("{path}.{k}"), depth + 1, width, filterable);
                }
            }
            return;
        }
        // A string holding JSON: unfold it like an object.
        if let Value::String(s) = val {
            let t = s.trim();
            if (t.starts_with('{') && t.ends_with('}')) || (t.starts_with('[') && t.ends_with(']') && t.len() > 2) {
                if let Ok(inner @ (Value::Object(_) | Value::Array(_))) = serde_json::from_str::<Value>(t) {
                    let open = (depth < 2) != v.toggled.contains(path);
                    rows.push(DRow::Node {
                        depth,
                        key: key.into(),
                        path: path.into(),
                        value: if open { "JSON in a string".into() } else { one_line(t, 80) },
                        color: th.sb_muted,
                        fold: Some(open),
                        filter: None,
                    });
                    if open {
                        if let Some(ch) = match &inner {
                            Value::Object(m) => Some(m.iter().map(|(k, v)| (k.clone(), v)).collect::<Vec<_>>()),
                            Value::Array(xs) => Some(xs.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect()),
                            _ => None,
                        } {
                            for (k, c) in ch {
                                self.tree_value(v, rows, c, &k, &format!("{path}.{k}"), depth + 1, width, false);
                            }
                        }
                    }
                    return;
                }
            }
        }
        let (text, color) = match val {
            Value::String(s) => (s.clone(), a[10]),
            Value::Number(n) => (n.to_string(), a[14]),
            Value::Bool(b) => (b.to_string(), a[13]),
            Value::Null => ("null".into(), th.sb_muted),
            _ => (val.to_string(), th.fg),
        };
        let filter_key = if filterable { path.to_string() } else { String::new() };
        let filter = Some((filter_key, text.clone()));
        // Long and multi-line values continue under the key.
        let room = width.saturating_sub(depth * 2 + key.chars().count() + 4).max(10);
        let mut lines = Vec::new();
        for l in text.lines() {
            lines.extend(wrap(l, room));
        }
        if lines.is_empty() {
            lines.push(String::new());
        }
        let first = lines.remove(0);
        rows.push(DRow::Node { depth, key: key.into(), path: path.into(), value: first, color, fold: None, filter });
        for l in lines.into_iter().take(300) {
            rows.push(DRow::More { depth, text: l, color });
        }
    }

    // ------------------------------------------------------------- state

    /// The logs view of the active tab, if it is showing.
    pub(super) fn logs_visible(&self) -> bool {
        self.active_tab().and_then(|t| self.logs.get(&t)).is_some_and(|v| v.open)
    }

    fn active_logs(&mut self) -> Option<&mut LogView> {
        let t = self.active_tab()?;
        self.logs.get_mut(&t).filter(|v| v.open)
    }

    /// ⇧⌘L: the active tab's logs, or its terminal again.
    pub(super) fn toggle_logs(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        let v = self.logs.entry(tab).or_insert_with(LogView::new);
        if v.open && v.error.is_none() {
            v.open = false;
            v.search_focus = false;
        } else {
            v.open = true;
            v.error = None;
            self.focus_editor = false;
            if let Some(t) = self.tests.views.get_mut(&tab) {
                t.open = false;
            }
        }
        self.logs_tick();
        self.redraw();
    }

    /// Start fetching for the view on screen, stop the others.
    pub(super) fn logs_tick(&mut self) {
        let active = self.active_tab();
        let tabs: HashSet<TabId> = self.session.as_ref().map(|s| s.tabs.iter().map(|t| t.id).collect()).unwrap_or_default();
        self.logs.retain(|t, _| tabs.contains(t));
        let proxy = self.proxy.clone();
        for (tab, v) in self.logs.iter_mut() {
            let want = v.open && Some(*tab) == active && v.error.is_none();
            if want && v.fetcher.is_none() {
                let since = if v.seen == 0 { 0 } else { v.next_seq() };
                v.fetcher = Some(spawn_fetcher(*tab, since, proxy.clone(), UserEvent::Logs));
            } else if !want {
                v.fetcher = None;
            }
        }
    }

    pub(super) fn on_logs(&mut self, b: Batch) {
        let Some(v) = self.logs.get_mut(&b.tab) else { return };
        if let Some(e) = b.error {
            v.error = Some(e);
            v.fetcher = None;
        } else {
            v.seen = b.lines.last().map(|l| l.seq).unwrap_or(v.seen).max(v.seen);
            let _ = b.first;
            v.add(&b.lines);
        }
        if self.active_tab() == Some(b.tab) {
            self.redraw();
        }
    }

    pub(super) fn logs_query_changed(&mut self) {
        if let Some(v) = self.active_logs() {
            if v.search_focus {
                let q = v.search.text();
                v.set_query(&q);
            }
        }
    }

    // ------------------------------------------------------------- input

    pub(super) fn logs_area(&self) -> Option<Rect> {
        if !self.logs_visible() {
            return None;
        }
        let l = self.layout()?;
        if l.term_hidden {
            return None;
        }
        Some(Self::logs_rect(&l))
    }

    fn logs_rect(l: &Layout) -> Rect {
        let y = if l.editor.is_some() { l.grid_y } else { l.top };
        Rect { x: l.term.x, y, w: l.term.w, h: l.term.h - y }
    }

    pub(super) fn logs_click(&mut self, h: LogHit) {
        let alt = self.mods.alt_key();
        let double = matches!(&self.last_click, Some((t, Hit::Log(x))) if *x == h && t.elapsed() < Duration::from_millis(400));
        let Some(tab) = self.active_tab() else { return };
        let mut copy: Option<(String, &'static str)> = None;
        let mut toggle = false;
        if let Some(v) = self.logs.get_mut(&tab) {
            if h != LogHit::Search {
                v.search_focus = false;
            }
            match h {
                LogHit::Search => v.search_focus = true,
                LogHit::Live => {
                    v.follow = !v.follow;
                    if v.follow {
                        v.scroll_to_end();
                    }
                }
                LogHit::LastRun => {
                    v.last_run = !v.last_run;
                    v.refilter();
                }
                LogHit::Clear => {
                    v.floor = v.parser.entries.len();
                    v.sel = None;
                    v.sel_end = None;
                    v.follow = true;
                    v.refilter();
                }
                LogHit::Terminal => toggle = true,
                LogHit::Level(i) => {
                    if alt {
                        // ⌥-click: only this level (again: all of them).
                        let only = (0..7).all(|j| v.levels_off[j] == (j != i));
                        v.levels_off = [!only; 7];
                        v.levels_off[i] = false;
                    } else {
                        v.levels_off[i] = !v.levels_off[i];
                    }
                    v.refilter();
                }
                LogHit::Row(i) => {
                    if self.mods.shift_key() && v.sel.is_some() {
                        // ⇧-click: every row from the selected one to this.
                        v.sel_end = Some(i);
                    } else {
                        let several = v.sel_end.is_some_and(|e| Some(e) != v.sel);
                        v.sel_end = None;
                        if v.sel == Some(i) && !double && !several {
                            v.sel = None;
                        } else if let Ok(row) = v.filtered.binary_search(&i) {
                            v.select_row(row);
                        }
                        // Dragging from here selects the rows it goes over.
                        v.drag_from = Some(i);
                    }
                }
                LogHit::Bucket(i) => {
                    if let Ok(row) = v.filtered.binary_search(&i) {
                        v.follow = false;
                        v.scroll = row.min(v.filtered.len().saturating_sub(v.rows.max(1)));
                    }
                }
                LogHit::DetailClose => {
                    v.sel = None;
                    v.sel_end = None;
                }
                LogHit::Node(p) => {
                    if !v.toggled.remove(&p) {
                        v.toggled.insert(p);
                    }
                }
                LogHit::Value(k, val) => {
                    if k.is_empty() {
                        // Inside a JSON string: search the text.
                        let q = format!("{} {}\"{}\"", v.search.text().trim(), if alt { "-" } else { "" }, val.replace('"', "\\\""));
                        let q = q.trim().to_string();
                        v.search = TextField::new(&q);
                        v.set_query(&q);
                    } else {
                        v.add_filter(&k, &val, alt);
                    }
                }
                LogHit::Trace(t) => {
                    let q = format!("trace_id:{t}");
                    v.search = TextField::new(&q);
                    v.set_query(&q);
                }
                LogHit::CopyRaw => {
                    if let Some((text, n)) = v.selected_text() {
                        copy = Some((text, if n == 1 { "line" } else { "lines" }));
                    }
                }
                LogHit::CopyJson => {
                    if let Some(a) = v.sel.and_then(|i| v.parser.entries.get(i)).and_then(|e| e.attrs.as_ref()) {
                        copy = Some((serde_json::to_string_pretty(a).unwrap_or_default(), "JSON"));
                    }
                }
                LogHit::Prev | LogHit::Next => {
                    let d: i64 = if h == LogHit::Prev { -1 } else { 1 };
                    if let Some(row) = v.sel_row() {
                        let to = (row as i64 + d).clamp(0, v.filtered.len() as i64 - 1) as usize;
                        v.select_row(to);
                    }
                }
            }
        }
        if let Some((text, what)) = copy {
            match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
                Ok(()) => self.toast(format!("copied {what}")),
                Err(e) => self.toast(format!("clipboard: {e}")),
            }
        }
        if toggle {
            self.toggle_logs();
        }
        self.redraw();
    }

    /// The pointer moved with the button down: a drag that started on a row
    /// selects the rows from there to the one under the pointer.
    pub(super) fn logs_drag(&mut self, row: Option<usize>) {
        let Some(t) = self.active_tab() else { return };
        let Some(v) = self.logs.get_mut(&t) else { return };
        let (Some(from), Some(to)) = (v.drag_from, row) else { return };
        if v.sel != Some(from) {
            v.sel = Some(from);
        }
        v.sel_end = (to != from).then_some(to);
        self.redraw();
    }

    /// The button came up: the drag is over.
    pub(super) fn logs_drag_end(&mut self) {
        if let Some(v) = self.active_tab().and_then(|t| self.logs.get_mut(&t)) {
            v.drag_from = None;
        }
    }

    /// Right-click on a row: copy it (or the selected rows, if it is one of them).
    pub(super) fn logs_menu(&mut self, i: usize, x: f32, y: f32) {
        let Some(t) = self.active_tab() else { return };
        let Some(v) = self.logs.get_mut(&t) else { return };
        if !v.selected_entries().contains(&i) {
            v.sel_end = None;
            if let Ok(row) = v.filtered.binary_search(&i) {
                v.select_row(row);
            }
        }
        let n = v.selected_entries().len();
        let json = n == 1 && v.parser.entries.get(i).is_some_and(|e| e.attrs.is_some());
        let mut items = vec![(if n == 1 { "Copy Line".to_string() } else { format!("Copy {n} Lines") }, MenuAction::Logs(0))];
        if json {
            items.push(("Copy JSON".to_string(), MenuAction::Logs(1)));
        }
        self.menu = Some(ContextMenu::new(x, y, items));
        self.redraw();
    }

    /// Wheel over the view. Returns false outside it.
    pub(super) fn logs_scroll(&mut self, x: f32, y: f32, n: i32) -> bool {
        if !self.logs_area().is_some_and(|a| a.contains(x, y)) {
            return false;
        }
        if let Some(v) = self.active_logs() {
            if v.sel.is_some() && v.detail_rect.contains(x, y) {
                v.detail_scroll = (v.detail_scroll as i64 - n as i64).max(0) as usize;
            } else {
                v.scroll_by(n);
            }
        }
        self.redraw();
        true
    }

    /// Keys while the logs view shows. Returns true if it used the key.
    pub(super) fn logs_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        if !self.logs_visible() || self.editor_focused() {
            return false;
        }
        let ctrl = self.mods.control_key();
        let cmd = self.mods.super_key();
        let tab = self.active_tab();
        // ⌃C (and ⌃D, ⌃Z) still reach the program.
        if ctrl && !cmd {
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
        let Some(v) = self.active_logs() else { return false };
        if cmd {
            match &ev.logical_key {
                Key::Character(c) if c.as_str() == "f" => v.search_focus = true,
                Key::Character(c) if c.as_str() == "c" && v.sel.is_some() && !v.search_focus => {
                    self.logs_click(LogHit::CopyRaw);
                    return true;
                }
                Key::Named(NamedKey::ArrowDown) => {
                    v.follow = true;
                    v.scroll_to_end();
                }
                Key::Named(NamedKey::ArrowUp) => {
                    v.follow = false;
                    v.scroll = 0;
                }
                _ => return false,
            }
            self.redraw();
            return true;
        }
        let page = v.rows.saturating_sub(2).max(1) as i32;
        let n = v.filtered.len();
        let cur = v.sel_row();
        let mv = |v: &mut LogView, d: i64| {
            if n == 0 {
                return;
            }
            let from = cur.map(|c| c as i64).unwrap_or(if d < 0 { n as i64 } else { v.scroll as i64 - 1 });
            v.select_row((from + d).clamp(0, n as i64 - 1) as usize);
        };
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => {
                if v.search_focus {
                    v.search_focus = false;
                } else if v.sel.is_some() {
                    v.sel = None;
                } else {
                    return false;
                }
            }
            Key::Named(NamedKey::Enter) if v.search_focus => v.search_focus = false,
            Key::Named(NamedKey::ArrowDown) => mv(v, 1),
            Key::Named(NamedKey::ArrowUp) => mv(v, -1),
            Key::Named(NamedKey::PageDown) => v.scroll_by(-page),
            Key::Named(NamedKey::PageUp) => v.scroll_by(page),
            Key::Named(NamedKey::Home) => {
                v.follow = false;
                v.scroll = 0;
            }
            Key::Named(NamedKey::End) => {
                v.follow = true;
                v.scroll_to_end();
            }
            _ if v.search_focus => return true,
            Key::Named(NamedKey::Enter) => {
                if v.sel.is_none() {
                    mv(v, 0);
                }
            }
            Key::Character(c) => match c.as_str() {
                "/" => v.search_focus = true,
                "j" => mv(v, 1),
                "k" => mv(v, -1),
                "g" => {
                    v.follow = false;
                    v.scroll = 0;
                }
                "G" => {
                    v.follow = true;
                    v.scroll_to_end();
                }
                "f" | " " => {
                    v.follow = !v.follow;
                    if v.follow {
                        v.scroll_to_end();
                    }
                }
                _ => return true, // never type into the program by accident
            },
            _ => return true,
        }
        self.redraw();
        true
    }

    // ------------------------------------------------------------- drawing

    pub(super) fn draw_logs(&mut self, r: &mut Renderer, l: &Layout) {
        let Some(tab) = self.active_tab() else { return };
        let Some(mut v) = self.logs.remove(&tab) else { return };
        self.draw_logs_view(r, l, &mut v);
        self.logs.insert(tab, v);
    }

    fn draw_logs_view(&mut self, r: &mut Renderer, l: &Layout, v: &mut LogView) {
        let th = self.theme.clone();
        let area = Self::logs_rect(l);
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let pad = (cw * 1.0).round();
        let x0 = area.x + pad;
        let w = area.w - 2.0 * pad;
        let cols = (w / cw).max(10.0) as usize;
        let line = l.scale.round().max(1.0);
        let (mx, my) = self.mouse;
        let muted = th.sb_muted;
        let panel_bg = mix(th.bg, th.fg, 0.04);
        let border = mix(th.bg, th.fg, 0.12);
        let mut hits: Vec<(Rect, Hit)> = Vec::new();
        let mut y = area.y + (ch * 0.5).round();

        // ---- toolbar: search, then buttons on the right
        let bh = (ch * 1.5).round();
        let ty = y + ((bh - ch) / 2.0).round();
        let mut bx = x0 + w;
        let button = |r: &mut Renderer, hits: &mut Vec<(Rect, Hit)>, bx: &mut f32, label: &str, on: bool, hit: LogHit, color: Rgba| {
            let n = label.chars().count() as f32;
            let bw = (n + 2.0) * cw;
            *bx -= bw;
            let rect = Rect { x: *bx, y, w: bw, h: bh };
            let hover = rect.contains(mx, my);
            let bg = if on { mix(th.bg, color, 0.22) } else if hover { mix(th.bg, th.fg, 0.10) } else { mix(th.bg, th.fg, 0.05) };
            r.rrect(rect.x, rect.y, rect.w, rect.h, bh * 0.25, bg);
            r.text(rect.x + cw, ty, label, if on { color } else { th.fg }, on, n as usize + 1);
            hits.push((rect, Hit::Log(hit)));
            *bx -= cw * 0.6;
        };
        let key = self.shortcut_for("toggle_logs");
        button(r, &mut hits, &mut bx, &format!("Terminal {key}").trim().to_string(), false, LogHit::Terminal, th.accent);
        button(r, &mut hits, &mut bx, "Clear", false, LogHit::Clear, th.accent);
        button(r, &mut hits, &mut bx, "Last run", v.last_run, LogHit::LastRun, th.accent);
        let live = if v.follow { "● Live" } else { "❚❚ Paused" };
        button(r, &mut hits, &mut bx, live, v.follow, LogHit::Live, th.ansi[10]);
        // Search field.
        let sw = (bx - x0 - cw * 0.4).max(cw * 10.0);
        let srect = Rect { x: x0, y, w: sw, h: bh };
        let focus = v.search_focus;
        r.rrect(srect.x, srect.y, srect.w, srect.h, bh * 0.25, if focus { mix(th.bg, th.fg, 0.08) } else { mix(th.bg, th.fg, 0.05) });
        if focus {
            let b = line;
            r.rrect(srect.x - b, srect.y - b, srect.w + 2.0 * b, srect.h + 2.0 * b, bh * 0.25 + b, with_alpha(th.accent, 0.5));
            r.rrect(srect.x, srect.y, srect.w, srect.h, bh * 0.25, mix(th.bg, th.fg, 0.08));
        }
        r.text(srect.x + cw * 0.7, ty, "⌕", muted, false, 1);
        let fx = srect.x + cw * 2.2;
        let fcells = ((srect.w - cw * 3.0) / cw).max(2.0) as usize;
        if focus {
            v.search.draw(r, fx, ty, fcells, th.fg, th.accent, false);
        } else if v.search.text().is_empty() {
            r.text(fx, ty, "Search  (/)   error  -debug  level:warn  status:>=500  service:api", muted, false, fcells);
        } else {
            r.text(fx, ty, &v.search.text(), th.fg, false, fcells);
        }
        hits.push((srect, Hit::Log(LogHit::Search)));
        y += bh + (ch * 0.5).round();

        // ---- level chips and count
        let mut cx = x0;
        for (i, lvl) in LEVELS.iter().enumerate() {
            let n = v.counts[i];
            if n == 0 && *lvl != Level::Error && *lvl != Level::Warn && *lvl != Level::Info {
                continue;
            }
            let label = format!("{} {}", lvl.label(), fmt_count(n));
            let nn = label.chars().count() as f32;
            let cwid = (nn + 2.0) * cw;
            let rect = Rect { x: cx, y, w: cwid, h: ch * 1.3 };
            let off = v.levels_off[i];
            let col = self.level_color(*lvl);
            let hover = rect.contains(mx, my);
            let bg = if off { mix(th.bg, th.fg, if hover { 0.08 } else { 0.03 }) } else { mix(th.bg, col, if hover { 0.28 } else { 0.18 }) };
            r.rrect(rect.x, rect.y, rect.w, rect.h, rect.h / 2.0, bg);
            let tcol = if off { muted } else { col };
            r.text(rect.x + cw, y + ch * 0.15, &label, tcol, !off, nn as usize);
            hits.push((rect, Hit::Log(LogHit::Level(i))));
            cx += cwid + cw * 0.5;
        }
        let total = v.entries().len() - v.floor;
        let info = if v.filtered.len() == total {
            format!("{} entries", fmt_count(total))
        } else {
            format!("{} of {} entries", fmt_count(v.filtered.len()), fmt_count(total))
        };
        let n = info.chars().count();
        if cx + (n as f32 + 1.0) * cw < x0 + w {
            r.text(x0 + w - n as f32 * cw, y + ch * 0.15, &info, muted, false, n);
        }
        y += (ch * 1.3).round() + (ch * 0.5).round();

        // ---- histogram
        let hh = (ch * HIST_ROWS).round();
        self.draw_histogram(r, v, Rect { x: x0, y, w, h: hh }, &mut hits);
        y += hh + (ch * 0.3).round();
        r.rect(area.x, y, area.w, line, border);
        y += line;

        // ---- error / empty states
        if let Some(e) = &v.error {
            let ey = y + ch;
            for (i, l) in wrap(e, cols).iter().enumerate() {
                r.text(x0, ey + i as f32 * ch, l, th.ansi[9], false, cols);
            }
            self.hits.extend(hits);
            return;
        }

        // ---- table and detail panel
        let body = Rect { x: area.x, y, w: area.w, h: area.y + area.h - y };
        let detail_w = if v.sel.is_some() {
            if cols >= 110 { (area.w * 0.42).max(cw * 46.0).round() } else { area.w }
        } else {
            0.0
        };
        let table = Rect { x: area.x, y, w: area.w - detail_w, h: body.h };
        v.table_rect = table;
        if table.w > cw * 20.0 {
            self.draw_table(r, l, v, table, &mut hits);
        }
        if detail_w > 0.0 {
            let d = Rect { x: area.x + area.w - detail_w, y, w: detail_w, h: body.h };
            v.detail_rect = d;
            r.rect(d.x, d.y, d.w, d.h, panel_bg);
            r.rect(d.x, d.y, line, d.h, border);
            self.draw_detail(r, v, d, &mut hits);
        } else {
            v.detail_rect = Rect::default();
        }
        self.hits.extend(hits);
    }

    fn draw_histogram(&self, r: &mut Renderer, v: &LogView, rect: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let entries = v.entries();
        if v.filtered.is_empty() {
            r.rect(rect.x, rect.y + rect.h - 1.0, rect.w, 1.0, mix(th.bg, th.fg, 0.1));
            return;
        }
        let times: Vec<i64> = v.filtered.iter().map(|&i| entries[i].time()).collect();
        let lo = *times.iter().min().unwrap();
        let hi = (*times.iter().max().unwrap()).max(lo + 1000);
        let label_w = cw * 13.0;
        let plot = Rect { x: rect.x, y: rect.y, w: rect.w - label_w, h: rect.h };
        let nb = ((plot.w / (cw * 0.8)) as usize).clamp(10, 240);
        let span = (hi - lo) as f64;
        let mut buckets = vec![[0usize; 4]; nb];
        let mut first_idx = vec![usize::MAX; nb];
        for (k, &i) in v.filtered.iter().enumerate() {
            let b = (((times[k] - lo) as f64 / span) * (nb as f64 - 1.0)).round() as usize;
            let b = b.min(nb - 1);
            let class = match entries[i].level {
                Level::Fatal | Level::Error => 0,
                Level::Warn => 1,
                Level::Info => 2,
                _ => 3,
            };
            buckets[b][class] += 1;
            if first_idx[b] == usize::MAX {
                first_idx[b] = i;
            }
        }
        let max = buckets.iter().map(|b| b.iter().sum::<usize>()).max().unwrap_or(1).max(1) as f32;
        let bw = plot.w / nb as f32;
        let colors = [self.theme.ansi[9], self.theme.ansi[11], with_alpha(self.theme.ansi[12], 0.75), mix(th.fg, th.bg, 0.55)];
        let (mx, my) = self.mouse;
        let mut tip: Option<(f32, String)> = None;
        for (bi, b) in buckets.iter().enumerate() {
            let total: usize = b.iter().sum();
            let x = plot.x + bi as f32 * bw;
            let col_rect = Rect { x, y: plot.y, w: bw, h: plot.h };
            let hover = col_rect.contains(mx, my);
            if hover {
                r.rect(x, plot.y, bw, plot.h, mix(th.bg, th.fg, 0.05));
            }
            if total == 0 {
                continue;
            }
            let mut top = plot.y + plot.h;
            for (c, &n) in b.iter().enumerate() {
                if n == 0 {
                    continue;
                }
                let h = (n as f32 / max * (plot.h - 2.0)).max(2.0);
                top -= h;
                r.rect(x + 1.0, top, (bw - 2.0).max(1.0), h, colors[c]);
            }
            hits.push((col_rect, Hit::Log(LogHit::Bucket(first_idx[bi]))));
            if hover {
                let t0 = lo + (span * bi as f64 / nb as f64) as i64;
                tip = Some((x, format!("{}  {} entries", logparse::fmt_time(t0), total)));
            }
        }
        r.rect(plot.x, plot.y + plot.h - 1.0, plot.w, 1.0, mix(th.bg, th.fg, 0.12));
        // Time range on the right.
        let lx = plot.x + plot.w + cw;
        r.text(lx, rect.y, &logparse::fmt_time(hi)[..8], th.sb_muted, false, 12);
        r.text(lx, rect.y + rect.h - ch, &logparse::fmt_time(lo)[..8], th.sb_muted, false, 12);
        if let Some((x, t)) = tip {
            let n = t.chars().count() as f32;
            let tx = x.min(plot.x + plot.w - (n + 1.0) * cw).max(plot.x);
            r.rrect(tx, rect.y, (n + 1.0) * cw, ch * 1.1, 3.0, th.sb_active);
            r.text(tx + cw * 0.5, rect.y + ch * 0.05, &t, th.sb_fg, false, n as usize);
        }
    }

    fn draw_table(&self, r: &mut Renderer, l: &Layout, v: &mut LogView, t: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let pad = cw;
        let x0 = t.x + pad;
        let cols = ((t.w - 2.0 * pad) / cw) as usize;
        let line = l.scale.round().max(1.0);
        let rh = (ch * 1.25).round();
        let entries = &v.parser.entries;
        let svc_w = v.filtered.iter().rev().take(2000).filter_map(|&i| entries[i].service.as_ref()).map(|s| s.chars().count()).max().unwrap_or(0).min(18);
        // Header.
        let hy = t.y + (ch * 0.3).round();
        let muted = th.sb_muted;
        let c_time = 0;
        let c_level = 13;
        let c_svc = c_level + 6;
        let c_msg = if svc_w > 0 { c_svc + svc_w + 2 } else { c_svc };
        r.text(x0 + c_time as f32 * cw, hy, "TIME", muted, true, 4);
        r.text(x0 + c_level as f32 * cw, hy, "LEVEL", muted, true, 5);
        if svc_w > 0 {
            r.text(x0 + c_svc as f32 * cw, hy, "SERVICE", muted, true, svc_w.min(7));
        }
        r.text(x0 + c_msg as f32 * cw, hy, "MESSAGE", muted, true, 7);
        let mut y = hy + ch + (ch * 0.3).round();
        r.rect(t.x, y, t.w, line, mix(th.bg, th.fg, 0.08));
        y += line;
        let rows = ((t.y + t.h - y) / rh).floor().max(1.0) as usize;
        v.rows = rows;
        if v.follow {
            v.scroll = v.filtered.len().saturating_sub(rows);
        }
        v.scroll = v.scroll.min(v.filtered.len().saturating_sub(1));
        if v.filtered.is_empty() {
            let msg = if v.entries().len() == v.floor {
                "Waiting for output…  Lines this tab's programs print show up here: JSON, logfmt or text with levels."
            } else {
                "No entries match the filters."
            };
            for (i, l) in wrap(msg, cols).iter().enumerate() {
                r.text(x0, y + ch + i as f32 * ch, l, muted, false, cols);
            }
            return;
        }
        let (mx, my) = self.mouse;
        let msg_cells = cols.saturating_sub(c_msg);
        // Rows of a multi-row selection, as positions in `filtered`.
        let (lo, hi) = match (v.sel_row(), v.sel_end.and_then(|e| v.filtered.binary_search(&e).ok())) {
            (Some(a), Some(b)) => (a.min(b), a.max(b)),
            (Some(a), None) => (a, a),
            _ => (usize::MAX, 0),
        };
        for (k, &i) in v.filtered.iter().enumerate().skip(v.scroll).take(rows) {
            let e = &entries[i];
            let ry = y + (k - v.scroll) as f32 * rh;
            let rect = Rect { x: t.x, y: ry, w: t.w, h: rh };
            let sel = k >= lo && k <= hi;
            let lc = self.level_color(e.level);
            let bg = if sel {
                Some(th.selection)
            } else if rect.contains(mx, my) {
                Some(mix(th.bg, th.fg, 0.06))
            } else {
                match e.level {
                    Level::Error | Level::Fatal => Some(mix(th.bg, lc, 0.07)),
                    Level::Warn => Some(mix(th.bg, lc, 0.04)),
                    _ => None,
                }
            };
            if let Some(bg) = bg {
                r.rect(rect.x, rect.y, rect.w, rect.h, bg);
            }
            // Level bar on the left edge.
            r.rect(t.x + 2.0 * line, ry + line * 2.0, (2.0 * line).max(2.0), rh - line * 4.0, lc);
            let ty = ry + ((rh - ch) / 2.0).round();
            r.text(x0 + c_time as f32 * cw, ty, &logparse::fmt_time(e.time()), if e.ts.is_some() { muted } else { mix(muted, th.bg, 0.35) }, false, 12);
            r.text(x0 + c_level as f32 * cw, ty, e.level.label(), lc, e.level >= Level::Warn && e.level != Level::None, 5);
            if let (Some(s), true) = (&e.service, svc_w > 0) {
                r.text(x0 + c_svc as f32 * cw, ty, s, self.service_color(s), false, svc_w);
            }
            let mx0 = x0 + c_msg as f32 * cw;
            let msg = one_line(&e.message, msg_cells + 1);
            let mut used = r.text(mx0, ty, &msg, if e.level == Level::Fatal { lc } else { th.fg }, false, msg_cells);
            let extra = if e.format == Format::Text { String::new() } else { e.inline_attrs() };
            if !extra.is_empty() && used + 3 < msg_cells {
                if used > 0 {
                    used += 2;
                }
                used += r.text(mx0 + used as f32 * cw, ty, &extra, muted, false, msg_cells - used);
            }
            if e.raw.len() > 1 {
                let more = format!(" +{} lines", e.raw.len() - 1);
                let n = more.chars().count();
                if used + n + 1 < msg_cells {
                    r.text(mx0 + (used + 1) as f32 * cw, ty, &more, mix(lc, th.bg, 0.2), false, n);
                }
            }
            hits.push((rect, Hit::Log(LogHit::Row(i))));
        }
        // Scroll bar.
        let n = v.filtered.len();
        if n > rows {
            let track = t.h - (y - t.y);
            let th_h = (track * rows as f32 / n as f32).max(ch);
            let ty = y + (track - th_h) * v.scroll as f32 / (n - rows) as f32;
            r.rrect(t.x + t.w - cw * 0.5, ty, cw * 0.3, th_h, cw * 0.15, mix(th.bg, th.fg, 0.25));
        }
        if !v.follow && v.scroll + rows < n {
            let label = format!(" ↓ {} newer  End ", fmt_count(n - v.scroll - rows));
            let nn = label.chars().count() as f32;
            let bx = t.x + (t.w - nn * cw) / 2.0;
            let by = t.y + t.h - ch * 1.8;
            let rect = Rect { x: bx, y: by, w: nn * cw, h: ch * 1.3 };
            r.rrect(rect.x, rect.y, rect.w, rect.h, rect.h / 2.0, th.accent);
            r.text(bx, by + ch * 0.15, &label, th.bg, true, nn as usize);
            hits.push((rect, Hit::Log(LogHit::Live)));
        }
    }

    fn draw_detail(&self, r: &mut Renderer, v: &mut LogView, d: Rect, hits: &mut Vec<(Rect, Hit)>) {
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let Some(e) = v.sel.and_then(|i| v.parser.entries.get(i)).cloned() else { return };
        let pad = cw * 1.5;
        let x0 = d.x + pad;
        let cols = ((d.w - 2.0 * pad) / cw).max(10.0) as usize;
        let (mx, my) = self.mouse;
        let mut y = d.y + (ch * 0.6).round();
        // Level badge and close.
        let lc = self.level_color(e.level);
        let label = format!(" {} ", e.level.label());
        let n = label.chars().count() as f32;
        r.rrect(x0, y - ch * 0.1, n * cw, ch * 1.2, 3.0, mix(th.bg, lc, 0.25));
        r.text(x0, y, &label, lc, true, n as usize);
        let pos = v.sel_row().map(|p| format!("{} / {}", fmt_count(p + 1), fmt_count(v.filtered.len()))).unwrap_or_default();
        r.text(x0 + (n + 1.0) * cw, y, &pos, th.sb_muted, false, pos.len());
        let close = Rect { x: d.x + d.w - cw * 3.0, y: y - ch * 0.2, w: cw * 2.0, h: ch * 1.4 };
        if close.contains(mx, my) {
            r.rrect(close.x, close.y, close.w, close.h, 3.0, mix(th.bg, th.fg, 0.1));
        }
        r.text(close.x + cw * 0.5, y, "×", th.fg, false, 1);
        hits.push((close, Hit::Log(LogHit::DetailClose)));
        y += ch * 1.8;

        let rows = self.tree_rows(v, &e, cols);
        let visible = ((d.y + d.h - y) / ch).floor().max(1.0) as usize;
        v.detail_rows = visible;
        v.detail_scroll = v.detail_scroll.min(rows.len().saturating_sub(visible.min(rows.len())));
        for row in rows.iter().skip(v.detail_scroll).take(visible) {
            match row {
                DRow::Text(s, c, b) => {
                    r.text(x0, y, s, *c, *b, cols);
                }
                DRow::Section(s) => {
                    r.text(x0, y, s, th.sb_muted, true, cols);
                }
                DRow::Gap => {}
                DRow::Buttons(bs) => {
                    let mut bx = x0;
                    for (label, hit) in bs {
                        let n = label.chars().count() as f32;
                        let rect = Rect { x: bx, y: y - ch * 0.1, w: (n + 2.0) * cw, h: ch * 1.2 };
                        if rect.x + rect.w > d.x + d.w - pad {
                            break;
                        }
                        let hover = rect.contains(mx, my);
                        r.rrect(rect.x, rect.y, rect.w, rect.h, 3.0, mix(th.bg, th.fg, if hover { 0.14 } else { 0.07 }));
                        r.text(bx + cw, y, label, th.fg, false, n as usize);
                        hits.push((rect, Hit::Log(hit.clone())));
                        bx += rect.w + cw * 0.5;
                    }
                }
                DRow::Node { depth, key, path, value, color, fold, filter } => {
                    let ix = x0 + (*depth * 2) as f32 * cw;
                    let rect = Rect { x: d.x, y, w: d.w, h: ch };
                    let hover = rect.contains(mx, my);
                    if hover {
                        r.rect(d.x + 1.0, y, d.w - 1.0, ch, mix(th.bg, th.fg, 0.07));
                    }
                    let mut used = 0usize;
                    if let Some(open) = fold {
                        r.text(ix, y, if *open { "▾" } else { "▸" }, th.sb_muted, false, 1);
                        used = 2;
                        hits.push((rect, Hit::Log(LogHit::Node(path.clone()))));
                    }
                    let room = cols.saturating_sub(depth * 2);
                    used += r.text(ix + used as f32 * cw, y, key, th.ansi[12], false, room.saturating_sub(used));
                    used += r.text(ix + used as f32 * cw, y, if fold.is_some() { " " } else { ": " }, th.sb_muted, false, 2);
                    r.text(ix + used as f32 * cw, y, value, *color, false, room.saturating_sub(used));
                    if let (Some((k, val)), None) = (filter, fold) {
                        hits.push((rect, Hit::Log(LogHit::Value(k.clone(), val.clone()))));
                    }
                }
                DRow::More { depth, text, color } => {
                    let ix = x0 + (*depth * 2 + 2) as f32 * cw;
                    r.text(ix, y, text, *color, false, cols.saturating_sub(depth * 2 + 2));
                }
            }
            y += ch;
        }
        // Hint at the bottom.
        let hint = "click a value: filter by it · ⌥click: exclude it";
        if y + ch * 1.5 < d.y + d.h {
            r.text(x0, d.y + d.h - ch * 1.4, hint, mix(th.sb_muted, th.bg, 0.3), false, cols);
        }
    }

    /// "≡ Logs ⇧⌘L" over the terminal while a command runs in it.
    pub(super) fn draw_logs_pill(&mut self, r: &mut Renderer, l: &Layout) {
        let Some(tab) = self.active_tab() else { return };
        let running = self.shell_block(tab).is_some_and(|b| b.exit.is_none() && b.duration_ms.is_none());
        let alt = self.frame.as_ref().is_some_and(|f| f.mode & mode::ALT_SCREEN != 0);
        let (mx, my) = self.mouse;
        let over = l.term.contains(mx, my) && my >= l.grid_y;
        if !running || alt || !over || l.term_hidden {
            return;
        }
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let key = self.shortcut_for("toggle_logs");
        let label = format!("≡ Logs {key}");
        let n = label.chars().count() as f32;
        let w = (n + 2.0) * cw;
        let rect = Rect { x: l.term.x + l.term.w - w - cw * 1.5, y: l.grid_y + ch * 0.3, w, h: ch * 1.4 };
        let hover = rect.contains(mx, my);
        let th = &self.theme;
        // Above the terminal's text.
        let layer = r.layer;
        r.layer = Layer::Overlay;
        r.rrect(rect.x, rect.y, rect.w, rect.h, rect.h / 2.0, if hover { th.accent } else { mix(th.bg, th.fg, 0.12) });
        r.text(rect.x + cw, rect.y + ch * 0.2, &label, if hover { th.bg } else { th.fg }, false, n as usize);
        r.layer = layer;
        self.hits.push((rect, Hit::Action("toggle_logs")));
    }
}

impl LogView {
    /// Sequence number to ask from next.
    fn next_seq(&self) -> u64 {
        self.seen + 1
    }
}

pub(super) fn fmt_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub(super) fn one_line(s: &str, max: usize) -> String {
    let mut out = String::new();
    for (n, c) in s.chars().enumerate() {
        if n >= max {
            out.push('…');
            break;
        }
        out.push(match c {
            '\n' => '⏎',
            '\t' => ' ',
            c => c,
        });
    }
    out
}

/// Break text into lines of at most `w` cells (at spaces when possible).
pub(super) fn wrap(s: &str, w: usize) -> Vec<String> {
    let w = w.max(4);
    let mut out = Vec::new();
    for para in s.split('\n') {
        let mut cur = String::new();
        let mut n = 0;
        for word in para.split_inclusive(' ') {
            let wl: usize = word.chars().map(|c| char_width(c).max(1)).sum();
            let visible = wl - (word.ends_with(' ') as usize);
            if n + visible > w && n > 0 {
                out.push(std::mem::take(&mut cur).trim_end().to_string());
                n = 0;
            }
            if wl > w {
                for c in word.chars() {
                    let cwid = char_width(c).max(1);
                    if n + cwid > w {
                        out.push(std::mem::take(&mut cur));
                        n = 0;
                    }
                    cur.push(c);
                    n += cwid;
                }
            } else {
                cur.push_str(word);
                n += wl;
            }
        }
        out.push(cur.trim_end().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(s: &str) -> Entry {
        logparse::parse_line(&proto::LogLine { seq: 1, ts: 0, block: None, text: s.into() })
    }

    fn matches(q: &str, line: &str) -> bool {
        let e = entry(line);
        parse_query(q).iter().all(|t| term_matches(t, &e))
    }

    #[test]
    fn queries() {
        let j = r#"{"level":"warn","msg":"slow query","status":503,"user":{"id":42},"service":"api"}"#;
        assert!(matches("slow", j));
        assert!(matches("level:warn", j));
        assert!(matches("level:warning", j));
        assert!(!matches("-level:warn", j));
        assert!(matches("status:>=500 status:<600", j));
        assert!(!matches("status:>503", j));
        assert!(matches("@user.id:42", j));
        assert!(matches("service:ap*", j));
        assert!(matches("\"slow query\"", j));
        assert!(!matches("\"query slow\"", j));
        assert!(matches("message:slow*", j));
        assert!(!matches("missing:x", j));
        assert!(matches("-missing:x", j));
        assert!(matches("http://x", "GET http://x/y"));
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("aaa bbb ccc", 7), vec!["aaa bbb", "ccc"]);
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(fmt_count(1234567), "1,234,567");
    }
}

