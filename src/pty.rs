//! PTY reader thread: feeds the terminal parser and intercepts OSC 133
//! (semantic prompt) marks to delimit command blocks.
//!
//! Block boundaries are anchored *inside the grid* as invisible zero-width
//! characters (private-use code points) on the last cell of a line, so they
//! scroll, reflow and get evicted together with the text they belong to.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::Processor;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

/// Command line of block `id` (low 16 bits).
pub const CMD_MARK_BASE: u32 = 0xF0000;
/// Last output line of block `id` (low 16 bits).
pub const END_MARK_BASE: u32 = 0x100000;

pub fn cmd_mark(id: u64) -> char {
    char::from_u32(CMD_MARK_BASE + (id & 0xFFFF) as u32).unwrap()
}

pub fn end_mark(id: u64) -> char {
    char::from_u32(END_MARK_BASE + (id & 0xFFFF) as u32).unwrap()
}

/// Decode a marker char into (is_end, id16).
pub fn decode_mark(c: char) -> Option<(bool, u16)> {
    let u = c as u32;
    if (CMD_MARK_BASE..CMD_MARK_BASE + 0x10000).contains(&u) {
        Some((false, (u - CMD_MARK_BASE) as u16))
    } else if (END_MARK_BASE..END_MARK_BASE + 0x10000).contains(&u) {
        Some((true, (u - END_MARK_BASE) as u16))
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum OscMark {
    PromptStart,
    /// A command (or a REPL cell) started. `src` names a program nested in
    /// the shell's command that marks its own cells ("ipython"), `cell` its
    /// cell number.
    CommandStart { cmd: String, src: Option<String>, cell: Option<u32> },
    /// The command finished; `src` as in CommandStart.
    CommandEnd { exit: Option<i32>, src: Option<String> },
    /// Line editor state: cursor index and buffer length (wicterm extension `133;X;c=N;l=M`).
    Edit(u32, u32),
}

/// Incremental scanner for `ESC ] 133 ; ... (BEL | ESC \)`, robust to splits across reads.
#[derive(Default)]
pub struct Scanner {
    state: St,
    buf: Vec<u8>,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum St {
    #[default]
    Ground,
    Esc,
    Osc,
    OscEsc,
}

impl Scanner {
    /// Returns (index just past the end of the sequence, mark) for every mark completed in `data`.
    pub fn feed(&mut self, data: &[u8]) -> Vec<(usize, OscMark)> {
        let mut out = Vec::new();
        for (i, &b) in data.iter().enumerate() {
            match self.state {
                St::Ground => {
                    if b == 0x1b {
                        self.state = St::Esc;
                    }
                }
                St::Esc => {
                    self.state = match b {
                        b']' => {
                            self.buf.clear();
                            St::Osc
                        }
                        0x1b => St::Esc,
                        _ => St::Ground,
                    }
                }
                St::Osc => match b {
                    0x07 => {
                        if let Some(m) = parse(&self.buf) {
                            out.push((i + 1, m));
                        }
                        self.state = St::Ground;
                    }
                    0x1b => self.state = St::OscEsc,
                    _ => {
                        // Only keep OSC 133 payloads; bail early on anything else long.
                        if self.buf.len() < 8192 {
                            self.buf.push(b);
                        }
                        if self.buf.len() == 4 && &self.buf[..] != b"133;" {
                            self.state = St::Ground;
                        }
                    }
                },
                St::OscEsc => {
                    if b == b'\\' {
                        if let Some(m) = parse(&self.buf) {
                            out.push((i + 1, m));
                        }
                        self.state = St::Ground;
                    } else if b == b']' {
                        self.buf.clear();
                        self.state = St::Osc;
                    } else {
                        self.state = if b == 0x1b { St::Esc } else { St::Ground };
                    }
                }
            }
        }
        out
    }
}

fn parse(buf: &[u8]) -> Option<OscMark> {
    let s = std::str::from_utf8(buf).ok()?;
    let rest = s.strip_prefix("133;")?;
    let mut parts = rest.splitn(2, ';');
    let kind = parts.next()?;
    let params = parts.next().unwrap_or("");
    match kind {
        "A" => Some(OscMark::PromptStart),
        "C" => {
            // Keys before the command line: `src=`, `cell=`. The command
            // line comes last, as `cmdline=` (raw, may hold `;`) or
            // `cmdline_url=` (percent-encoded, may hold newlines).
            let (src, cell) = keys(params.split(';').take_while(|kv| !kv.starts_with("cmdline")));
            let cmd = if let Some((_, c)) = params.split_once("cmdline_url=") {
                percent_decode(c.split(';').next().unwrap_or("")).trim_end().to_string()
            } else {
                params.split_once("cmdline=").map(|(_, c)| c.trim().to_string()).unwrap_or_default()
            };
            Some(OscMark::CommandStart { cmd, src, cell })
        }
        "D" => {
            let mut it = params.split(';');
            let exit = it.next().and_then(|c| c.trim().parse().ok());
            let (src, _) = keys(it);
            Some(OscMark::CommandEnd { exit, src })
        }
        "X" => {
            let mut c = None;
            let mut l = None;
            for kv in params.split(';') {
                match kv.split_once('=') {
                    Some(("c", v)) => c = v.trim().parse().ok(),
                    Some(("l", v)) => l = v.trim().parse().ok(),
                    _ => {}
                }
            }
            Some(OscMark::Edit(c?, l?))
        }
        _ => None,
    }
}

/// `src=` and `cell=` among `key=value` parameters.
fn keys<'a>(kvs: impl Iterator<Item = &'a str>) -> (Option<String>, Option<u32>) {
    let (mut src, mut cell) = (None, None);
    for kv in kvs {
        match kv.split_once('=') {
            Some(("src", v)) if !v.trim().is_empty() => src = Some(v.trim().to_string()),
            Some(("cell", v)) => cell = v.trim().parse().ok(),
            _ => {}
        }
    }
    (src, cell)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        // Bytes, not str slices: what follows a `%` may be any UTF-8.
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What the reader reports back to the daemon.
pub enum ReaderEvent {
    Wakeup,
    /// `parent`: the block it runs inside (a REPL cell inside `ipython`).
    /// `started`: when it started (Unix ms), if before now (a cell seen once done).
    BlockStart { id: u64, command: String, parent: Option<u64>, source: Option<String>, cell: Option<u32>, started: Option<u64> },
    BlockEnd { id: u64, exit: Option<i32> },
    Exit,
}

/// Place `mark` on the most recent *finished* line: the line above the cursor
/// if it sits at column 0, otherwise the cursor line.
fn place_mark<T: EventListener>(term: &mut Term<T>, mark: char) {
    let cursor = term.grid().cursor.point;
    let line = if cursor.column.0 == 0 { cursor.line.0 - 1 } else { cursor.line.0 };
    let history = term.grid().history_size() as i32;
    if line < -history || line >= term.screen_lines() as i32 {
        return;
    }
    let col = term.columns() - 1;
    term.grid_mut()[Line(line)][Column(col)].push_zerowidth(mark);
}

/// Place `mark` on grid line `line` (negative: scrollback).
fn place_mark_at<T: EventListener>(term: &mut Term<T>, line: i32, mark: char) {
    let history = term.grid().history_size() as i32;
    if line < -history || line >= term.screen_lines() as i32 {
        return;
    }
    let col = term.columns() - 1;
    term.grid_mut()[Line(line)][Column(col)].push_zerowidth(mark);
}

/// Text of grid line `l` and whether it wraps onto the next one.
fn row_text<T>(term: &Term<T>, l: i32) -> (String, bool) {
    use alacritty_terminal::term::cell::Flags;
    let row = &term.grid()[Line(l)];
    let cols = term.columns();
    let mut s = String::new();
    for c in 0..cols {
        let cell = &row[Column(c)];
        if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            s.push(cell.c);
        }
    }
    let wrapped = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    if !wrapped {
        s.truncate(s.trim_end().len());
    }
    (s, wrapped)
}

/// Logical lines (wrapped rows joined) from grid line `from` to `to`
/// inclusive, with the grid line each starts on.
fn logical_lines<T>(term: &Term<T>, from: i32, to: i32) -> Vec<(i32, String)> {
    let mut out: Vec<(i32, String)> = Vec::new();
    let mut joining = false;
    for l in from..=to {
        let (t, wrapped) = row_text(term, l);
        match out.last_mut() {
            Some(last) if joining => last.1.push_str(&t),
            _ => out.push((l, t)),
        }
        joining = wrapped;
    }
    out
}

/// `In [12]: ` at the start of a line: the cell number and the code after it.
pub fn ipython_prompt(line: &str) -> Option<(u32, &str)> {
    let rest = line.strip_prefix("In [")?;
    let (n, code) = rest.split_once("]: ").or_else(|| rest.strip_suffix("]:").map(|n| (n, "")))?;
    Some((n.parse().ok()?, code))
}

/// `   ...: ` continuation line of an IPython cell: the code after it.
fn ipython_more(line: &str) -> Option<&str> {
    let t = line.trim_start();
    t.strip_prefix("...: ").or_else(|| (t == "...:").then_some(""))
}

/// Output of a cell that ended in an exception (`Traceback`, `ZeroDivisionError: …`).
fn ipython_error(output: &[String]) -> bool {
    output.iter().any(|l| {
        let t = l.trim();
        t.contains("Traceback (most recent call last)") || t == "KeyboardInterrupt" || {
            let name = t.split([':', ' ']).next().unwrap_or("");
            (name.ends_with("Error") || name.ends_with("Exception"))
                && name.len() > 5
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
                && (t.len() == name.len() || t[name.len()..].starts_with(':'))
        }
    })
}

/// `>>> ` at the start of a line (Python's own REPL, bpython, ptpython's
/// classic prompt): the code after it.
pub fn python_prompt(line: &str) -> Option<&str> {
    line.strip_prefix(">>> ").or_else(|| (line == ">>>").then_some(""))
}

/// `... ` continuation line of the Python REPL: the code after it.
fn python_more(line: &str) -> Option<&str> {
    line.strip_prefix("... ").or_else(|| (line == "...").then_some(""))
}

/// The REPLs whose cells are recognised on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Dialect {
    /// `In [n]: ` / `   ...: ` (IPython, ptipython, jupyter console).
    IPython,
    /// `>>> ` / `... ` (python, manage.py shell(_plus) without IPython, bpython).
    Python,
}

impl Dialect {
    fn source(self) -> &'static str {
        match self {
            Dialect::IPython => "ipython",
            Dialect::Python => "python",
        }
    }

    /// The code after a prompt of this REPL (any cell's).
    fn prompt(self, line: &str) -> Option<&str> {
        match self {
            Dialect::IPython => ipython_prompt(line).map(|p| p.1),
            Dialect::Python => python_prompt(line),
        }
    }

    fn more(self, line: &str) -> Option<&str> {
        match self {
            Dialect::IPython => ipython_more(line),
            Dialect::Python => python_more(line),
        }
    }
}

/// Cells of a REPL that doesn't mark them itself (IPython inside Docker or
/// over ssh, without wicterm's startup file; Python's own REPL), seen on
/// screen: IPython's cell is over when the prompt's number changes;
/// Python's when an empty `>>>` shows up again after something else.
#[derive(Default)]
struct ReplWatch {
    /// The shell command IPython's prompt showed up in, and the last cell
    /// reported (0: none yet).
    prompt: Option<(u64, u32)>,
    /// Python's REPL: the shell command, whether the cursor line was an
    /// empty `>>>` when last looked at, and the cells counted so far.
    python: Option<(u64, bool, u32)>,
    /// A shell command whose REPL marks its own cells (no guessing there).
    marked: Option<u64>,
}

/// A cell found on screen: number, code, grid lines of its prompt and of
/// the line above the next prompt, and whether it raised.
#[derive(Debug, PartialEq)]
struct SeenCell {
    n: u32,
    code: String,
    first: i32,
    last: i32,
    failed: bool,
}

/// The last cell of `dialect` above grid line `cursor` (the next prompt),
/// numbered `n`; for IPython the one whose prompt shows `n`.
fn seen_cell<T>(term: &Term<T>, dialect: Dialect, n: u32, cursor: i32) -> Option<SeenCell> {
    let top = -(term.grid().history_size() as i32);
    let is_start = |t: &str| match dialect {
        Dialect::IPython => ipython_prompt(t).is_some_and(|(k, _)| k == n),
        Dialect::Python => python_prompt(t).is_some(),
    };
    // The cell's prompt: the nearest such line above.
    let mut start = None;
    let mut l = cursor - 1;
    while l >= top.max(cursor - 5000) {
        let (t, _) = row_text(term, l);
        if is_start(&t) {
            start = Some(l);
            break;
        }
        l -= 1;
    }
    let start = start?;
    let lines = logical_lines(term, start, cursor - 1);
    let code0 = dialect.prompt(&lines[0].1)?;
    let mut code = vec![code0.to_string()];
    let mut k = 1;
    while let Some(more) = lines.get(k).and_then(|(_, t)| dialect.more(t)) {
        code.push(more.to_string());
        k += 1;
    }
    let code = code.join("\n").trim_end().to_string();
    if code.trim().is_empty() {
        return None;
    }
    // Its output runs up to the next prompt (the same number again after an
    // empty Enter or Ctrl-C at the prompt, or the one at the cursor).
    let end = lines[k..].iter().position(|(_, t)| dialect.prompt(t).is_some()).map(|i| k + i).unwrap_or(lines.len());
    let output: Vec<String> = lines[k..end].iter().map(|(_, t)| t.clone()).collect();
    let last = lines.get(end).map(|(l, _)| l - 1).unwrap_or(cursor - 1);
    Some(SeenCell { n, code, first: start, last, failed: ipython_error(&output) })
}

/// Packed line-editor state shared with the snapshotter: `cursor << 32 | len`, NO_EDIT = none.
pub type EditState = Arc<std::sync::atomic::AtomicU64>;
pub const NO_EDIT: u64 = u64::MAX;

/// When Enter was last typed in the tab (Unix ms): when a cell seen on
/// screen started.
pub type LastEnter = Arc<std::sync::atomic::AtomicU64>;

pub fn decode_edit(v: u64) -> Option<(u32, u32)> {
    if v == NO_EDIT { None } else { Some(((v >> 32) as u32, v as u32)) }
}

/// Spawn the reader thread. `next_block` allocates globally unique block ids.
pub fn spawn_reader<T, F, N>(
    file: File,
    term: Arc<FairMutex<Term<T>>>,
    edit: EditState,
    last_enter: LastEnter,
    logs: crate::logbuf::Shared,
    mut notify: F,
    next_block: N,
)
where
    T: EventListener + Send + 'static,
    F: FnMut(ReaderEvent) + Send + 'static,
    N: Fn() -> u64 + Send + 'static,
{
    std::thread::Builder::new()
        .name("pty-reader".into())
        .spawn(move || {
            let mut file = file;
            let fd = file.as_raw_fd();
            let mut parser: Processor = Processor::new();
            let mut scanner = Scanner::default();
            let mut buf = vec![0u8; 64 * 1024];
            // Blocks running, innermost last: the shell's command and the
            // cells a REPL inside it marks (with their `src`).
            let mut open: Vec<(u64, Option<String>)> = Vec::new();
            let mut repl = ReplWatch::default();
            'outer: loop {
                // Wait for data (or for a synchronized-update timeout).
                let timeout_ms = parser
                    .sync_timeout()
                    .sync_timeout()
                    .map(|t| t.saturating_duration_since(Instant::now()).as_millis() as i32)
                    .unwrap_or(-1);
                let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
                let r = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
                if r < 0 {
                    if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                if r == 0 {
                    parser.stop_sync(&mut *term.lock());
                    notify(ReaderEvent::Wakeup);
                    continue;
                }
                let mut total = 0usize;
                loop {
                    let n = match file.read(&mut buf) {
                        Ok(0) => break 'outer,
                        Ok(n) => n,
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(_) => break 'outer, // EIO: the child exited.
                    };
                    let data = &buf[..n];
                    let marks = scanner.feed(data);
                    let mut term = term.lock();
                    let mut start = 0;
                    let mut logs = logs.lock().unwrap_or_else(|e| e.into_inner());
                    for (end, mark) in marks {
                        parser.advance(&mut *term, &data[start..end]);
                        logs.feed(&data[start..end], open.last().map(|b| b.0));
                        start = end;
                        match mark {
                            OscMark::PromptStart => edit.store(NO_EDIT, Ordering::Relaxed),
                            OscMark::Edit(c, l) => edit.store((c as u64) << 32 | l as u64, Ordering::Relaxed),
                            OscMark::CommandStart { cmd, src, cell } => {
                                edit.store(NO_EDIT, Ordering::Relaxed);
                                // A new start from the same source ends what it left open.
                                for (id, _) in close_to(&mut open, src.as_deref()) {
                                    place_mark(&mut term, end_mark(id));
                                    notify(ReaderEvent::BlockEnd { id, exit: None });
                                }
                                let id = next_block();
                                place_mark(&mut term, cmd_mark(id));
                                logs.boundary();
                                let parent = open.last().map(|b| b.0);
                                if src.is_some() {
                                    repl.marked = open.iter().rev().find(|b| b.1.is_none()).map(|b| b.0);
                                }
                                notify(ReaderEvent::BlockStart { id, command: cmd, parent, source: src.clone(), cell, started: None });
                                open.push((id, src));
                            }
                            OscMark::CommandEnd { exit, src } => {
                                let closed = close_to(&mut open, src.as_deref());
                                let n = closed.len();
                                for (k, (id, _)) in closed.into_iter().enumerate() {
                                    place_mark(&mut term, end_mark(id));
                                    // Inner blocks left open (a REPL that died
                                    // mid-cell) end without a status.
                                    notify(ReaderEvent::BlockEnd { id, exit: if k + 1 == n { exit } else { None } });
                                }
                                if n > 0 {
                                    logs.boundary();
                                }
                            }
                        }
                    }
                    parser.advance(&mut *term, &data[start..]);
                    logs.feed(&data[start..], open.last().map(|b| b.0));
                    watch_repl(&mut repl, &mut term, &open, &last_enter, &next_block, &mut notify);
                    drop(logs);
                    drop(term);
                    total += n;
                    if total > 1 << 20 {
                        break; // let the renderer take the lock
                    }
                }
                if total > 0 && parser.sync_bytes_count() < total {
                    notify(ReaderEvent::Wakeup);
                }
            }
            notify(ReaderEvent::Exit);
        })
        .expect("spawn pty reader");
}

/// Look at the cursor line for a REPL prompt: a cell that has just ended
/// is reported as a block inside the shell's command.
fn watch_repl<T: EventListener, F: FnMut(ReaderEvent), N: Fn() -> u64>(
    repl: &mut ReplWatch,
    term: &mut Term<T>,
    open: &[(u64, Option<String>)],
    last_enter: &LastEnter,
    next_block: &N,
    notify: &mut F,
) {
    // Only inside a command the shell runs, and not one whose REPL marks cells.
    let Some(&(shell_cmd, _)) = open.iter().rev().find(|b| b.1.is_none()) else {
        repl.prompt = None;
        repl.python = None;
        return;
    };
    if repl.marked == Some(shell_cmd) || open.last().is_some_and(|b| b.1.is_some()) {
        return;
    }
    let cursor = term.grid().cursor.point.line.0;
    let (line, _) = row_text(term, cursor);
    // The cells that have ended, oldest first.
    let mut ended: Vec<(Dialect, u32)> = Vec::new();
    if let Some((n, _)) = ipython_prompt(&line) {
        // Every cell from the last one reported up to this prompt's: when the
        // output comes in large pieces (a session over SSM), the prompts in
        // between were never under the cursor when it was looked at. The
        // first prompt seen picks up the cells still on screen above it.
        let done = repl.prompt.filter(|p| p.0 == shell_cmd).map(|p| p.1);
        // (The same prompt again: nothing new. A number not above the last
        // one reported: IPython started over, as at the first prompt seen.)
        let from = match done {
            Some(d) if d < n => d + 1,
            _ => n.saturating_sub(MAX_CATCH_UP).max(1),
        };
        ended.extend((from..n).map(|k| (Dialect::IPython, k)));
        repl.prompt = Some((shell_cmd, n.saturating_sub(1)));
    } else {
        // Python: an empty `>>>` after anything else (the cell's output, or
        // a line typed at it) ends the cell above it.
        let empty = line == ">>>";
        let (cmd, was_empty, count) = repl.python.filter(|p| p.0 == shell_cmd).unwrap_or((shell_cmd, true, 0));
        repl.python = Some((cmd, empty, count));
        if empty && !was_empty {
            ended.push((Dialect::Python, count + 1));
        }
    }
    for (dialect, n) in ended {
        let Some(cell) = seen_cell(term, dialect, n, cursor) else { continue };
        if dialect == Dialect::Python
            && let Some(p) = &mut repl.python
        {
            p.2 = n;
        }
        let id = next_block();
        place_mark_at(term, cell.first, cmd_mark(id));
        place_mark_at(term, cell.last, end_mark(id));
        let enter = last_enter.load(Ordering::Relaxed);
        notify(ReaderEvent::BlockStart {
            id,
            command: cell.code,
            parent: Some(shell_cmd),
            source: Some(dialect.source().into()),
            cell: Some(cell.n),
            started: (enter > 0).then_some(enter),
        });
        notify(ReaderEvent::BlockEnd { id, exit: Some(cell.failed as i32) });
    }
}

/// At most this many IPython cells missed are looked for on screen at once.
const MAX_CATCH_UP: u32 = 50;

/// Pop the blocks down to and including the innermost one from `src` (None:
/// the shell), innermost first. Nothing from `src` open: nothing is popped.
fn close_to(open: &mut Vec<(u64, Option<String>)>, src: Option<&str>) -> Vec<(u64, Option<String>)> {
    match open.iter().rposition(|b| b.1.as_deref() == src) {
        Some(i) => open.drain(i..).rev().collect(),
        None => Vec::new(),
    }
}

/// Write everything to a non-blocking PTY master.
pub fn write_all(file: &File, mut data: &[u8]) {
    let fd = file.as_raw_fd();
    let deadline = Instant::now() + std::time::Duration::from_secs(2);
    let mut f = file;
    while !data.is_empty() {
        match f.write(data) {
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if Instant::now() > deadline {
                    log::warn!("pty write timed out, dropping {} bytes", data.len());
                    return;
                }
                let mut pfd = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
                unsafe { libc::poll(&mut pfd, 1, 100) };
            }
            Err(e) => {
                log::warn!("pty write: {e}");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_marks_split_across_reads() {
        let mut s = Scanner::default();
        let a = b"out\x1b]133;D;1\x07\x1b]133;A\x07$ ls\r\n\x1b]133;C;cmd";
        let b = b"line=ls -la\x1b\\files";
        let ma = s.feed(a);
        assert_eq!(ma.len(), 2);
        assert_eq!(ma[0].1, OscMark::CommandEnd { exit: Some(1), src: None });
        assert_eq!(ma[1].1, OscMark::PromptStart);
        let mb = s.feed(b);
        assert_eq!(mb, vec![(b.len() - 5, OscMark::CommandStart { cmd: "ls -la".into(), src: None, cell: None })]);
    }

    #[test]
    fn ignores_other_osc() {
        let mut s = Scanner::default();
        assert!(s.feed(b"\x1b]0;title\x07\x1b]7;file://x\x1b\\").is_empty());
    }

    #[test]
    fn scans_edit_state() {
        let mut s = Scanner::default();
        let m = s.feed(b"\x1b]133;X;c=3;l=10\x07");
        assert_eq!(m[0].1, OscMark::Edit(3, 10));
        assert_eq!(decode_edit(3u64 << 32 | 10), Some((3, 10)));
        assert_eq!(decode_edit(NO_EDIT), None);
    }

    #[test]
    fn mark_roundtrip() {
        assert_eq!(decode_mark(cmd_mark(70000)), Some((false, (70000 & 0xFFFF) as u16)));
        assert_eq!(decode_mark(end_mark(3)), Some((true, 3)));
        assert_eq!(decode_mark('a'), None);
    }

    #[test]
    fn parses_repl_cells() {
        let mut s = Scanner::default();
        let m = s.feed(b"\x1b]133;C;src=ipython;cell=3;cmdline_url=x%20%3D%201%0Aprint(x)\x07\x1b]133;D;0;src=ipython\x07");
        assert_eq!(m[0].1, OscMark::CommandStart { cmd: "x = 1\nprint(x)".into(), src: Some("ipython".into()), cell: Some(3) });
        assert_eq!(m[1].1, OscMark::CommandEnd { exit: Some(0), src: Some("ipython".into()) });
        // A raw command line keeps its `;`.
        let m = s.feed(b"\x1b]133;C;cmdline=a; b=1\x07");
        assert_eq!(m[0].1, OscMark::CommandStart { cmd: "a; b=1".into(), src: None, cell: None });
        assert_eq!(percent_decode("%e2%9c%93 ok %zz %ñ%"), "✓ ok %zz %ñ%");
    }

    #[test]
    fn shell_end_closes_cells_left_open() {
        let mut open = vec![(1, None), (2, Some("ipython".to_string()))];
        assert!(close_to(&mut open, Some("other")).is_empty());
        let closed: Vec<u64> = close_to(&mut open, None).into_iter().map(|b| b.0).collect();
        assert_eq!(closed, vec![2, 1]);
        assert!(open.is_empty());
    }

    #[test]
    fn ipython_screen_parsing() {
        assert_eq!(ipython_prompt("In [12]: x = 1"), Some((12, "x = 1")));
        assert_eq!(ipython_prompt("In [3]:"), Some((3, "")));
        assert_eq!(ipython_prompt("Out[3]: 4"), None);
        assert_eq!(ipython_more("   ...:     return 1"), Some("    return 1"));
        assert!(ipython_error(&["ZeroDivisionError: division by zero".into()]));
        assert!(ipython_error(&["Cell In[2], line 1".into(), "SyntaxError: invalid syntax".into()]));
        assert!(ipython_error(&["ValueError".into()]));
        assert!(!ipython_error(&["Out[3]: 'no Error here'".into(), "42".into()]));
    }

    #[test]
    fn finds_cells_on_screen() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, test::TermSize};
        let mut term = Term::new(Config::default(), &TermSize::new(40, 20), VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut term, b"In [1]: def f():\r\n   ...:     return 1/0\r\n   ...: \r\n\r\nIn [2]: f()\r\n----\r\nZeroDivisionError: division by zero\r\n\r\nIn [3]: ");
        let cursor = term.grid().cursor.point.line.0;
        let c = seen_cell(&term, Dialect::IPython, 2, cursor).unwrap();
        assert_eq!((c.n, c.code.as_str(), c.failed), (2, "f()", true));
        let c = seen_cell(&term, Dialect::IPython, 1, cursor).unwrap();
        assert_eq!((c.code.as_str(), c.failed), ("def f():\n    return 1/0", false));
    }

    #[test]
    fn ipython_cells_that_came_in_one_piece() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, test::TermSize};
        let run = |pieces: &[&[u8]]| {
            let mut term = Term::new(Config::default(), &TermSize::new(60, 20), VoidListener);
            let mut p: Processor = Processor::new();
            let mut repl = ReplWatch::default();
            let open = vec![(1u64, None)];
            let le: LastEnter = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let n = std::cell::Cell::new(10u64);
            let next = || {
                n.set(n.get() + 1);
                n.get()
            };
            let mut cells = Vec::new();
            for piece in pieces {
                p.advance(&mut term, piece);
                watch_repl(&mut repl, &mut term, &open, &le, &next, &mut |e| {
                    if let ReaderEvent::BlockStart { command, cell, .. } = e {
                        cells.push((cell.unwrap(), command));
                    }
                });
            }
            cells
        };
        let banner = b"Python 3.12\r\nIPython 9 -- An enhanced Interactive Python.\r\n\r\n";
        let cells: &[u8] = b"\x1b[0;32mIn [\x1b[0;92;1m1\x1b[0;32m]: \x1b[0m1+1\r\r\n\x1b[J\x1b[0;31mOut[1]: \x1b[0m2\r\n\r\nIn [2]: print('hola')\r\r\nhola\r\n\r\n";
        let want = vec![(1, "1+1".to_string()), (2, "print('hola')".to_string())];
        // Prompt, cell, output and the next prompt in one read: none was
        // under the cursor when looked at but the last one.
        assert_eq!(run(&[banner, cells, b"In [3]: "]), want);
        assert_eq!(run(&[&[banner as &[u8], cells, b"In [3]: "].concat()]), want);
        // Seen one by one: each once.
        assert_eq!(run(&[banner, b"In [1]: ", b"1+1\r\r\nOut[1]: 2\r\n\r\nIn [2]: ", b"print('hola')\r\r\nhola\r\n\r\nIn [3]: ", b"\r\r\nIn [3]: "]), want);
        // IPython started over in the same command: its cells count again.
        assert_eq!(
            run(&[banner, cells, b"In [3]: ", b"exit\r\n$ ", banner, b"In [1]: 7\r\nOut[1]: 7\r\n\r\nIn [2]: "]),
            [want.clone(), vec![(1, "7".to_string())]].concat()
        );
    }

    #[test]
    fn finds_python_repl_cells() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, test::TermSize};
        let mut term = Term::new(Config::default(), &TermSize::new(40, 20), VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut term, b">>> x = 41\r\n>>> for i in range(2):\r\n...     print(i)\r\n...\r\n0\r\n1\r\n>>> 1/0\r\nTraceback (most recent call last):\r\nZeroDivisionError: division by zero\r\n>>> ");
        let cursor = term.grid().cursor.point.line.0;
        let c = seen_cell(&term, Dialect::Python, 3, cursor).unwrap();
        assert_eq!((c.code.as_str(), c.failed), ("1/0", true));
        // The cell before: from its own prompt up to the next one.
        let c = seen_cell(&term, Dialect::Python, 2, cursor - 3).unwrap();
        assert_eq!((c.code.as_str(), c.failed), ("for i in range(2):\n    print(i)", false));
        assert_eq!(python_prompt(">>>"), Some(""));
        assert_eq!(python_prompt(">>>x"), None);
    }
}
