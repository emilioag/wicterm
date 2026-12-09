//! Raw output lines of a tab, kept by the daemon for the logs view.
//!
//! The terminal grid is no good for that: long lines are wrapped, the
//! scrollback is short and full-screen programs repaint it. So the PTY
//! reader also hands every byte here, where escape sequences are dropped,
//! `\r` overwrites (progress bars) and every finished line is stored with
//! the time it arrived and the command block it belongs to.

use crate::proto::{BlockId, LogLine};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Lines kept per tab.
const MAX_LINES: usize = 100_000;
/// Bytes of text kept per tab.
const MAX_BYTES: usize = 64 << 20;
/// A longer line is cut (the rest of it is dropped).
const MAX_LINE: usize = 1 << 20;

pub type Shared = Arc<Mutex<LogBuf>>;

#[derive(Clone, Copy, PartialEq)]
enum Esc {
    Ground,
    /// After ESC.
    Esc,
    /// ESC ( ) * + and friends: one more byte follows.
    Charset,
    /// ESC [ … final byte.
    Csi,
    /// ESC ] / P / X / ^ / _ … BEL or ESC \.
    Str,
    /// ESC inside a string: `\` ends it.
    StrEsc,
}

pub struct LogBuf {
    lines: VecDeque<LogLine>,
    /// Sequence number of the next line.
    next: u64,
    bytes: usize,
    partial: Vec<u8>,
    /// Block that was running when the partial line started.
    partial_block: Option<BlockId>,
    /// Block of the bytes being fed.
    block: Option<BlockId>,
    esc: Esc,
    /// A `\r` that may be the first half of `\r\n`.
    cr: bool,
}

impl Default for LogBuf {
    fn default() -> Self {
        Self {
            lines: VecDeque::new(),
            next: 1,
            bytes: 0,
            partial: Vec::new(),
            partial_block: None,
            block: None,
            esc: Esc::Ground,
            cr: false,
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl LogBuf {
    pub fn shared() -> Shared {
        Arc::new(Mutex::new(Self::default()))
    }

    /// Output bytes, written while `block` was running (None: at the prompt).
    pub fn feed(&mut self, data: &[u8], block: Option<BlockId>) {
        self.block = block;
        for &b in data {
            if self.cr {
                self.cr = false;
                if b != b'\n' {
                    // A lone CR: the line is drawn again from its start.
                    self.partial.clear();
                }
            }
            match self.esc {
                Esc::Ground => {}
                Esc::Esc => {
                    self.esc = match b {
                        b'[' => Esc::Csi,
                        b']' | b'P' | b'X' | b'^' | b'_' => Esc::Str,
                        b'(' | b')' | b'*' | b'+' | b'-' | b'.' | b'/' | b'#' | b'%' => Esc::Charset,
                        _ => Esc::Ground,
                    };
                    continue;
                }
                Esc::Charset => {
                    self.esc = Esc::Ground;
                    continue;
                }
                Esc::Csi => {
                    if (0x40..=0x7e).contains(&b) {
                        self.esc = Esc::Ground;
                    }
                    continue;
                }
                Esc::Str => {
                    match b {
                        0x07 => self.esc = Esc::Ground,
                        0x1b => self.esc = Esc::StrEsc,
                        _ => {}
                    }
                    continue;
                }
                Esc::StrEsc => {
                    self.esc = if b == b'\\' { Esc::Ground } else { Esc::Str };
                    continue;
                }
            }
            match b {
                0x1b => self.esc = Esc::Esc,
                b'\n' => self.end_line(),
                b'\r' => self.cr = true,
                0x08 => {
                    // Backspace: drop the last character (all of its UTF-8 bytes).
                    while let Some(c) = self.partial.pop() {
                        if c & 0xc0 != 0x80 {
                            break;
                        }
                    }
                }
                b'\t' => self.push(b),
                0..=0x1f | 0x7f => {}
                _ => self.push(b),
            }
        }
    }

    fn push(&mut self, b: u8) {
        if self.partial.is_empty() {
            self.partial_block = self.block;
        }
        if self.partial.len() < MAX_LINE {
            self.partial.push(b);
        }
    }

    /// The command ended or started: a line in progress is finished.
    pub fn boundary(&mut self) {
        self.cr = false;
        if !self.partial.is_empty() {
            self.end_line();
        }
    }

    fn end_line(&mut self) {
        let text = String::from_utf8_lossy(&self.partial).into_owned();
        self.partial.clear();
        let line = LogLine { seq: self.next, ts: now_ms(), block: self.partial_block, text };
        self.next += 1;
        self.bytes += line.text.len();
        self.lines.push_back(line);
        while self.lines.len() > MAX_LINES || self.bytes > MAX_BYTES {
            let Some(old) = self.lines.pop_front() else { break };
            self.bytes -= old.text.len();
        }
    }

    /// Lines from `since` on (at most `max`), and the sequence number of the
    /// oldest line still kept.
    pub fn since(&self, since: u64, max: usize) -> (u64, Vec<LogLine>) {
        let first = self.lines.front().map(|l| l.seq).unwrap_or(self.next);
        let skip = since.saturating_sub(first) as usize;
        (first, self.lines.iter().skip(skip).take(max).cloned().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(b: &LogBuf) -> Vec<(String, Option<BlockId>)> {
        b.since(0, 100).1.into_iter().map(|l| (l.text, l.block)).collect()
    }

    #[test]
    fn strips_escapes_and_splits_lines() {
        let mut b = LogBuf::default();
        b.feed(b"\x1b[32mINFO\x1b[0m ready\r\n\x1b]0;title\x07next", Some(3));
        b.feed(b" part\n", Some(3));
        assert_eq!(texts(&b), vec![("INFO ready".into(), Some(3)), ("next part".into(), Some(3))]);
    }

    #[test]
    fn carriage_return_overwrites() {
        let mut b = LogBuf::default();
        b.feed(b"10%\r", None);
        b.feed(b"50%\r100%\n", None);
        assert_eq!(texts(&b)[0].0, "100%");
    }

    #[test]
    fn since_and_eviction() {
        let mut b = LogBuf::default();
        for i in 0..5 {
            b.feed(format!("l{i}\n").as_bytes(), None);
        }
        let (first, lines) = b.since(3, 10);
        assert_eq!(first, 1);
        assert_eq!(lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["l2", "l3", "l4"]);
        assert_eq!(b.since(99, 10).1.len(), 0);
    }

    #[test]
    fn utf8_and_backspace() {
        let mut b = LogBuf::default();
        b.feed("añ\x08b ✓\n".as_bytes(), None);
        assert_eq!(texts(&b)[0].0, "ab ✓");
    }
}
