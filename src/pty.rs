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
    CommandStart(String),
    CommandEnd(Option<i32>),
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
            let cmd = params
                .split_once("cmdline=")
                .map(|(_, c)| c.trim().to_string())
                .unwrap_or_default();
            Some(OscMark::CommandStart(cmd))
        }
        "D" => Some(OscMark::CommandEnd(params.split(';').next().and_then(|c| c.trim().parse().ok()))),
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

/// What the reader reports back to the daemon.
pub enum ReaderEvent {
    Wakeup,
    BlockStart { id: u64, command: String },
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
            let mut current: Option<u64> = None;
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
                        logs.feed(&data[start..end], current);
                        start = end;
                        match mark {
                            OscMark::PromptStart => edit.store(NO_EDIT, Ordering::Relaxed),
                            OscMark::Edit(c, l) => edit.store((c as u64) << 32 | l as u64, Ordering::Relaxed),
                            OscMark::CommandStart(command) => {
                                edit.store(NO_EDIT, Ordering::Relaxed);
                                let id = next_block();
                                place_mark(&mut term, cmd_mark(id));
                                logs.boundary();
                                current = Some(id);
                                notify(ReaderEvent::BlockStart { id, command });
                            }
                            OscMark::CommandEnd(exit) => {
                                if let Some(id) = current.take() {
                                    place_mark(&mut term, end_mark(id));
                                    logs.boundary();
                                    notify(ReaderEvent::BlockEnd { id, exit });
                                }
                            }
                        }
                    }
                    parser.advance(&mut *term, &data[start..]);
                    logs.feed(&data[start..], current);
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
        assert_eq!(ma[0].1, OscMark::CommandEnd(Some(1)));
        assert_eq!(ma[1].1, OscMark::PromptStart);
        let mb = s.feed(b);
        assert_eq!(mb, vec![(b.len() - 5, OscMark::CommandStart("ls -la".into()))]);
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
}
