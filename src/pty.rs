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
    BlockStart { id: u64, command: String, parent: Option<u64>, source: Option<String>, cell: Option<u32> },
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

/// Packed line-editor state shared with the snapshotter: `cursor << 32 | len`, NO_EDIT = none.
pub type EditState = Arc<std::sync::atomic::AtomicU64>;
pub const NO_EDIT: u64 = u64::MAX;

pub fn decode_edit(v: u64) -> Option<(u32, u32)> {
    if v == NO_EDIT { None } else { Some(((v >> 32) as u32, v as u32)) }
}

/// Spawn the reader thread. `next_block` allocates globally unique block ids.
pub fn spawn_reader<T, F, N>(
    file: File,
    term: Arc<FairMutex<Term<T>>>,
    edit: EditState,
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
                                notify(ReaderEvent::BlockStart { id, command: cmd, parent, source: src.clone(), cell });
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
}
