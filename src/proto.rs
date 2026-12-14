//! Wire protocol between the GUI/CLI clients and the session daemon.
//!
//! Frames are `u32` little-endian length + postcard-encoded message.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};
use std::path::PathBuf;

/// The oldest version this build still speaks: a window and a daemon
/// meet if their ranges overlap.
pub const PROTOCOL_VERSION: u32 = 4;
/// The newest version this build speaks. 5: frames can come as `FrameDiff`
/// (only the rows that changed) and the client can ask for `Resync`.
/// 6: split panes (`SplitTab`, `SetLayout`, `Layout`), frames of every
/// visible pane.
pub const PROTOCOL_LATEST: u32 = 6;

/// The version a daemon speaks with a client that asked for `asked` (what
/// it sends back in Hello). Daemons before 0.1.29 always answer 4.
pub fn negotiate(asked: u32) -> u32 {
    if asked < PROTOCOL_VERSION { PROTOCOL_LATEST } else { asked.min(PROTOCOL_LATEST) }
}

pub type SessionId = u64;
pub type TabId = u64;
pub type BlockId = u64;

/// One executed command, delimited by shell-integration marks (OSC 133).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BlockInfo {
    pub id: BlockId,
    pub command: String,
    pub cwd: Option<PathBuf>,
    /// Unix time in milliseconds.
    pub started: u64,
    pub duration_ms: Option<u64>,
    /// None while running.
    pub exit: Option<i32>,
    /// The block this one ran inside: a REPL cell's `ipython` command.
    pub parent: Option<BlockId>,
    /// The program that marked it, when not the shell ("ipython").
    pub source: Option<String>,
    /// The REPL's own cell number (IPython's `In [n]`).
    pub cell: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryEntry {
    /// Unix time in milliseconds.
    pub ts: u64,
    pub session: String,
    pub cwd: Option<PathBuf>,
    pub command: String,
    pub exit: Option<i32>,
    pub duration_ms: Option<u64>,
}

/// A block boundary visible on screen.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Mark {
    pub row: u16,
    /// false = command line of the block, true = last line of its output.
    pub end: bool,
    /// Low 16 bits of the BlockId.
    pub id: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClientMsg {
    Hello { version: u32 },
    ListSessions,
    /// Create a session; optionally attach to it right away.
    CreateSession { name: Option<String>, cwd: Option<PathBuf>, attach: bool },
    KillSession { session: SessionId },
    RenameSession { session: SessionId, name: String },
    Attach { session: SessionId },
    Detach,
    NewTab { cwd: Option<PathBuf> },
    CloseTab { tab: TabId },
    SelectTab { tab: TabId },
    MoveTab { tab: TabId, to: usize },
    /// List `tab` under `parent` in the sidebar (None: top level again).
    SetTabParent { tab: TabId, parent: Option<TabId> },
    Input { tab: TabId, data: Vec<u8> },
    /// Grid size in cells for every tab of the attached session.
    Resize { cols: u16, rows: u16, cell_w: u16, cell_h: u16 },
    /// Positive = up into history.
    Scroll { tab: TabId, delta: i32 },
    ScrollToBottom { tab: TabId },
    ClearScrollback { tab: TabId },
    /// Scroll to the previous (-1) or next (+1) command of the tab.
    JumpCommand { tab: TabId, dir: i32 },
    /// Scroll so the given command block is at the top of the view.
    ScrollToBlock { tab: TabId, block: BlockId },
    /// Ask for a block's output text (None = last finished command). Reply: Clipboard.
    BlockOutput { tab: TabId, block: Option<BlockId> },
    /// Persistent command history, newest first. Reply: History.
    History { limit: usize },
    Shutdown,
    // ---- appended (older daemons answer these with a decode error)
    /// Text of the last `lines` lines of a tab (scrollback + screen). Reply: Clipboard.
    ReadTab { tab: TabId, lines: u32 },
    /// Command blocks of any tab, attached or not. Reply: Blocks.
    TabBlocks { tab: TabId },
    /// New tab in a given session without switching to it. Reply: TabCreated.
    NewTabIn { session: SessionId, cwd: Option<PathBuf> },
    /// Output lines of a tab from sequence number `since` on, at most `max`
    /// (for the logs view). Reply: LogLines.
    LogLines { tab: TabId, since: u64, max: u32 },
    /// Text from `start` to `end` (column, line counted from the top of the
    /// scrollback), both included: a selection larger than the screen.
    /// Reply: Clipboard.
    SelectionText { tab: TabId, start: (u16, i64), end: (u16, i64) },
    /// A fixed name for a tab (a run configuration's), shown instead of the
    /// title programs set; None goes back to their title.
    SetTabName { tab: TabId, name: Option<String> },
    // New messages go last. Send them only to a daemon that has them: one
    // that sends FrameExtra after its frames (an older one drops the
    // connection on a message it does not know).
    /// Find `query` in the tab's scrollback and screen (smart case: case
    /// sensitive once it has an uppercase letter).
    Search { tab: TabId, query: String },
    /// The client could not apply a FrameDiff: send the next frame whole
    /// (protocol 5).
    Resync,
    /// Split `tab`'s pane in two with a new tab (in its folder), side by
    /// side (`vertical`: the divider is vertical) or one above the other.
    /// The new tab becomes the active one (protocol 6).
    SplitTab { tab: TabId, vertical: bool },
    /// A group's new layout (dividers moved): the same tabs as a group of
    /// the attached session (protocol 6).
    SetLayout { tree: PaneTree },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ServerMsg {
    Hello { version: u32, pid: u32 },
    Sessions(Vec<SessionInfo>),
    Attached(SessionInfo),
    /// Tabs/titles/cwd of the attached session changed.
    SessionUpdate(SessionInfo),
    /// The attached session ended (killed or last tab closed).
    SessionClosed { session: SessionId },
    Frame(Frame),
    Bell { tab: TabId },
    /// Command blocks of one tab (sent on attach and whenever they change).
    Blocks { tab: TabId, blocks: Vec<BlockInfo> },
    History(Vec<HistoryEntry>),
    /// Text for the client to put on the clipboard.
    Clipboard(String),
    Ok,
    Error(String),
    TabCreated(TabId),
    /// Reply to LogLines. `first` is the oldest line the daemon still keeps.
    LogLines { tab: TabId, first: u64, lines: Vec<LogLine> },
    // New messages go last: a client reads the ones before from an older
    // daemon of the same protocol version.
    /// What the last frame of `tab` has beyond its cells (sent after it when
    /// there is any; a frame without one has none).
    FrameExtra(FrameExtra),
    /// A program in a tab copied text (OSC 52).
    SetClipboard(String),
    /// Where `query` is, oldest first, in scrollback coordinates (line 0 =
    /// the oldest kept), with the history size they were found at.
    SearchHits { tab: TabId, query: String, history: u32, hits: Vec<SearchHit>, more: bool },
    /// The next frame as a change to the previous one sent on this
    /// connection (only to a client that spoke protocol 5 in Hello).
    FrameDiff(FrameDiff),
    /// The split panes of the attached session (sent on attach and when
    /// they change; protocol 6). The tabs of the group with the active tab
    /// are on screen together; a tab in no group is shown alone.
    Layout { session: SessionId, groups: Vec<PaneTree> },
}

/// Tabs shown together: a tab, or a pane split in two.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum PaneTree {
    Tab(TabId),
    Split {
        /// Side by side, with a vertical divider (else one above the other).
        vertical: bool,
        /// The first pane's share, in thousandths.
        ratio: u16,
        a: Box<PaneTree>,
        b: Box<PaneTree>,
    },
}

/// A rectangle of cells: column, row, width, height.
pub type CellRect = (u16, u16, u16, u16);

/// A divider between two panes, for drawing and dragging it.
#[derive(Debug, Clone, PartialEq)]
pub struct Divider {
    /// Which split: from the root, false = first pane, true = second.
    pub path: Vec<bool>,
    pub vertical: bool,
    /// The whole split's cells (both panes and the divider).
    pub area: CellRect,
    /// The divider's own cells (one column or row).
    pub at: CellRect,
}

impl PaneTree {
    pub fn tabs(&self) -> Vec<TabId> {
        let mut v = Vec::new();
        self.each(&mut |t| v.push(t));
        v
    }

    fn each(&self, f: &mut impl FnMut(TabId)) {
        match self {
            PaneTree::Tab(t) => f(*t),
            PaneTree::Split { a, b, .. } => {
                a.each(f);
                b.each(f);
            }
        }
    }

    pub fn contains(&self, tab: TabId) -> bool {
        self.tabs().contains(&tab)
    }

    /// `tab`'s pane split with `new` after it.
    pub fn split(&mut self, tab: TabId, new: TabId, vertical: bool) -> bool {
        match self {
            PaneTree::Tab(t) if *t == tab => {
                *self = PaneTree::Split {
                    vertical,
                    ratio: 500,
                    a: Box::new(PaneTree::Tab(tab)),
                    b: Box::new(PaneTree::Tab(new)),
                };
                true
            }
            PaneTree::Tab(_) => false,
            PaneTree::Split { a, b, .. } => a.split(tab, new, vertical) || b.split(tab, new, vertical),
        }
    }

    /// The tree without `tab` (its sibling takes the space); None when
    /// nothing is left.
    pub fn remove(self, tab: TabId) -> Option<PaneTree> {
        match self {
            PaneTree::Tab(t) if t == tab => None,
            PaneTree::Tab(_) => Some(self),
            PaneTree::Split { vertical, ratio, a, b } => match (a.remove(tab), b.remove(tab)) {
                (Some(a), Some(b)) => Some(PaneTree::Split { vertical, ratio, a: Box::new(a), b: Box::new(b) }),
                (Some(x), None) | (None, Some(x)) => Some(x),
                (None, None) => None,
            },
        }
    }

    /// Each tab's cells inside `area`, a one-cell divider between panes.
    pub fn rects(&self, area: CellRect) -> Vec<(TabId, CellRect)> {
        let mut v = Vec::new();
        self.layout(area, &mut Vec::new(), &mut v, &mut Vec::new());
        v
    }

    /// The dividers inside `area`.
    pub fn dividers(&self, area: CellRect) -> Vec<Divider> {
        let mut v = Vec::new();
        self.layout(area, &mut Vec::new(), &mut Vec::new(), &mut v);
        v
    }

    fn layout(&self, (x, y, w, h): CellRect, path: &mut Vec<bool>, out: &mut Vec<(TabId, CellRect)>, divs: &mut Vec<Divider>) {
        match self {
            PaneTree::Tab(t) => out.push((*t, (x, y, w, h))),
            PaneTree::Split { vertical, ratio, a, b } => {
                let len = if *vertical { w } else { h };
                let avail = len.saturating_sub(1);
                let first = if avail < 2 {
                    avail
                } else {
                    ((avail as u32 * (*ratio).min(1000) as u32 + 500) / 1000).clamp(1, avail as u32 - 1) as u16
                };
                let second = avail - first;
                let (ra, at, rb) = if *vertical {
                    ((x, y, first, h), (x + first, y, len.min(1), h), (x + first + 1, y, second, h))
                } else {
                    ((x, y, w, first), (x, y + first, w, len.min(1)), (x, y + first + 1, w, second))
                };
                divs.push(Divider { path: path.clone(), vertical: *vertical, area: (x, y, w, h), at });
                path.push(false);
                a.layout(ra, path, out, divs);
                path.pop();
                path.push(true);
                b.layout(rb, path, out, divs);
                path.pop();
            }
        }
    }

    /// Set the ratio of the split at `path`.
    pub fn set_ratio(&mut self, path: &[bool], value: u16) {
        if let PaneTree::Split { ratio, a, b, .. } = self {
            match path.split_first() {
                None => *ratio = value.clamp(50, 950),
                Some((false, rest)) => a.set_ratio(rest, value),
                Some((true, rest)) => b.set_ratio(rest, value),
            }
        }
    }
}

/// A frame as the rows that changed since the previous one (same tab and
/// size), after moving them up by `scroll` rows, as output scrolling does.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FrameDiff {
    pub tab: TabId,
    pub cols: u16,
    pub rows: u16,
    /// Rows the old screen moves up before the changed rows are written
    /// (the rows it uncovers at the bottom are always among them).
    pub scroll: u16,
    /// (row, its `cols` cells).
    pub lines: Vec<(u16, Vec<Cell>)>,
    pub cursor: (u16, u16),
    pub cursor_shape: CursorShape,
    pub mode: u32,
    pub display_offset: u32,
    pub history: u32,
    pub marks: Vec<Mark>,
    pub edit: Option<(u32, u32)>,
}

/// A match: its first and last cell, (column, scrollback line), inclusive.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct SearchHit {
    pub start: (u16, i64),
    pub end: (u16, i64),
}

/// A frame's hyperlinks (OSC 8) and cursor blinking.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct FrameExtra {
    pub tab: TabId,
    pub links: Vec<Hyperlink>,
    /// The program asked for a blinking cursor.
    pub blink: bool,
}

/// A run of cells on a screen row that link to `uri` (end exclusive). Runs
/// of the same link (one wrapped over rows) share `group`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Hyperlink {
    pub row: u16,
    pub start: u16,
    pub end: u16,
    pub group: u16,
    pub uri: String,
}

/// One line a tab's programs printed, escape sequences removed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LogLine {
    pub seq: u64,
    /// Unix time in milliseconds when it arrived.
    pub ts: u64,
    /// The command that printed it (None: printed at the prompt).
    pub block: Option<BlockId>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: SessionId,
    pub name: String,
    pub created: u64,
    pub last_active: u64,
    pub clients: u32,
    pub active_tab: Option<TabId>,
    pub tabs: Vec<TabInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TabInfo {
    pub id: TabId,
    pub title: String,
    pub cwd: Option<PathBuf>,
    pub process: Option<String>,
    pub exited: bool,
    pub bell: bool,
    /// The tab this one is listed under (a run's dependency).
    pub parent: Option<TabId>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum WColor {
    Fg,
    Bg,
    Cursor,
    /// ANSI 0-15.
    Named(u8),
    /// Dim variant of ANSI 0-7 (8 = dim foreground).
    Dim(u8),
    BrightFg,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

pub mod flags {
    pub const BOLD: u16 = 1;
    pub const ITALIC: u16 = 1 << 1;
    pub const UNDERLINE: u16 = 1 << 2;
    pub const INVERSE: u16 = 1 << 3;
    pub const DIM: u16 = 1 << 4;
    pub const HIDDEN: u16 = 1 << 5;
    pub const STRIKE: u16 = 1 << 6;
    pub const WIDE: u16 = 1 << 7;
    pub const WIDE_SPACER: u16 = 1 << 8;
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Cell {
    pub c: char,
    pub fg: WColor,
    pub bg: WColor,
    pub flags: u16,
    /// Combining characters, if any.
    pub extra: Option<String>,
}

pub mod mode {
    pub const APP_CURSOR: u32 = 1;
    pub const APP_KEYPAD: u32 = 1 << 1;
    pub const BRACKETED_PASTE: u32 = 1 << 2;
    pub const ALT_SCREEN: u32 = 1 << 3;
    pub const MOUSE_REPORT: u32 = 1 << 4;
    pub const SGR_MOUSE: u32 = 1 << 5;
    pub const MOUSE_DRAG: u32 = 1 << 6;
    pub const MOUSE_MOTION: u32 = 1 << 7;
    pub const ALT_SCROLL: u32 = 1 << 8;
    pub const FOCUS_REPORT: u32 = 1 << 9;
    /// The program asked for the kitty keyboard protocol (`CSI > 1 u`):
    /// modified Enter, Tab, Backspace and Esc come as `CSI code;mods u`.
    pub const KITTY_KEYS: u32 = 1 << 10;
    /// The program takes the mouse. Click, drag and motion tracking (1000,
    /// 1002, 1003) replace each other, so any of them means reporting.
    pub const MOUSE_ANY: u32 = MOUSE_REPORT | MOUSE_DRAG | MOUSE_MOTION;
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Underline,
    Beam,
    Hidden,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Frame {
    pub tab: TabId,
    pub cols: u16,
    pub rows: u16,
    /// Row-major, `cols * rows` cells.
    pub cells: Vec<Cell>,
    pub cursor: (u16, u16),
    pub cursor_shape: CursorShape,
    pub mode: u32,
    pub display_offset: u32,
    pub history: u32,
    pub marks: Vec<Mark>,
    /// Line editor state reported by the shell while it reads a command:
    /// (cursor index, buffer length), both in characters. None = not at a prompt
    /// or the shell does not report it.
    pub edit: Option<(u32, u32)>,
}

impl Frame {
    fn row(&self, i: usize) -> &[Cell] {
        let c = self.cols as usize;
        &self.cells[i * c..(i + 1) * c]
    }

    /// `new` as a change to this frame; None when it is another tab or
    /// size, or when every row changed (the whole frame is as small).
    pub fn diff(&self, new: &Frame) -> Option<FrameDiff> {
        if self.tab != new.tab || self.cols != new.cols || self.rows != new.rows || new.cells.len() != self.cells.len() {
            return None;
        }
        let rows = new.rows as usize;
        if rows == 0 || new.cols == 0 {
            return None;
        }
        // Rows of `new` equal to row `i + k` of the old screen.
        let same = |k: usize| (0..rows - k).filter(|&i| new.row(i) == self.row(i + k)).count();
        // Did the screen scroll? Try the first few places where the old
        // screen has the new top row, and keep the one that matches most.
        let mut scroll = 0;
        let mut best = same(0);
        if best < rows {
            let top = new.row(0);
            for k in (1..rows).filter(|&k| self.row(k) == top).take(4) {
                let n = same(k);
                if n > best {
                    (scroll, best) = (k, n);
                }
            }
        }
        if best == 0 {
            return None;
        }
        let lines = (0..rows)
            .filter(|&i| i + scroll >= rows || new.row(i) != self.row(i + scroll))
            .map(|i| (i as u16, new.row(i).to_vec()))
            .collect();
        Some(FrameDiff {
            tab: new.tab,
            cols: new.cols,
            rows: new.rows,
            scroll: scroll as u16,
            lines,
            cursor: new.cursor,
            cursor_shape: new.cursor_shape,
            mode: new.mode,
            display_offset: new.display_offset,
            history: new.history,
            marks: new.marks.clone(),
            edit: new.edit,
        })
    }

    /// Apply `d` to this frame; false (and unchanged) when it does not fit.
    pub fn apply(&mut self, d: FrameDiff) -> bool {
        let (cols, rows) = (d.cols as usize, d.rows as usize);
        if self.tab != d.tab || self.cols != d.cols || self.rows != d.rows || self.cells.len() != cols * rows {
            return false;
        }
        if rows > 0 && d.scroll as usize >= rows {
            return false;
        }
        if d.lines.iter().any(|(r, cells)| *r as usize >= rows || cells.len() != cols) {
            return false;
        }
        self.cells.rotate_left(d.scroll as usize * cols);
        for (r, cells) in d.lines {
            let at = r as usize * cols;
            for (slot, c) in self.cells[at..at + cols].iter_mut().zip(cells) {
                *slot = c;
            }
        }
        self.cursor = d.cursor;
        self.cursor_shape = d.cursor_shape;
        self.mode = d.mode;
        self.display_offset = d.display_offset;
        self.history = d.history;
        self.marks = d.marks;
        self.edit = d.edit;
        true
    }
}

/// A client's copy of the last frame the daemon sent of each tab on its
/// connection, to turn FrameDiffs back into frames.
#[derive(Default)]
pub struct FrameBase(std::collections::HashMap<TabId, Frame>);

impl FrameBase {
    /// `msg` as the client should see it: a FrameDiff becomes the whole
    /// Frame. Err(()) when a diff does not fit the last frame (send Resync).
    pub fn take(&mut self, msg: ServerMsg) -> Result<ServerMsg, ()> {
        match msg {
            ServerMsg::Frame(f) => {
                self.0.insert(f.tab, f.clone());
                Ok(ServerMsg::Frame(f))
            }
            ServerMsg::FrameDiff(d) => {
                if let Some(base) = self.0.get_mut(&d.tab)
                    && base.apply(d)
                {
                    return Ok(ServerMsg::Frame(base.clone()));
                }
                self.0.clear();
                Err(())
            }
            // Closed tabs: forget their frames.
            ServerMsg::SessionUpdate(info) => {
                self.0.retain(|t, _| info.tabs.iter().any(|x| x.id == *t));
                Ok(ServerMsg::SessionUpdate(info))
            }
            other => Ok(other),
        }
    }
}

pub fn write_msg<W: Write, T: Serialize>(w: &mut W, msg: &T) -> io::Result<()> {
    let bytes = postcard::to_stdvec(msg).map_err(|e| io::Error::other(e.to_string()))?;
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

pub fn read_msg<R: Read, T: DeserializeOwned>(r: &mut R) -> io::Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > 64 * 1024 * 1024 {
        return Err(io::Error::other("frame too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    postcard::from_bytes(&buf).map_err(|e| io::Error::other(e.to_string()))
}

/// Directory holding the socket, pid file and logs.
pub fn runtime_dir() -> PathBuf {
    if let Ok(d) = std::env::var("WICTERM_RUNTIME_DIR") {
        return PathBuf::from(d);
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("wicterm")
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("wicterm.sock")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(c: char) -> Cell {
        Cell { c, fg: WColor::Fg, bg: WColor::Bg, flags: 0, extra: None }
    }

    /// A frame whose row `i` reads `text(i)`.
    fn frame(cols: u16, rows: u16, text: impl Fn(usize) -> String) -> Frame {
        let mut cells = Vec::new();
        for r in 0..rows as usize {
            let t: Vec<char> = text(r).chars().collect();
            cells.extend((0..cols as usize).map(|c| cell(*t.get(c).unwrap_or(&' '))));
        }
        Frame {
            tab: 1,
            cols,
            rows,
            cells,
            cursor: (0, 0),
            cursor_shape: CursorShape::Block,
            mode: 0,
            display_offset: 0,
            history: 0,
            marks: vec![],
            edit: None,
        }
    }

    fn size(m: &ServerMsg) -> usize {
        postcard::to_stdvec(m).unwrap().len()
    }

    fn round_trip(old: &Frame, new: &Frame) -> FrameDiff {
        let d = old.diff(new).expect("a diff");
        let mut base = FrameBase::default();
        base.take(ServerMsg::Frame(old.clone())).unwrap();
        match base.take(ServerMsg::FrameDiff(d.clone())).unwrap() {
            ServerMsg::Frame(f) => assert_eq!(f.cells, new.cells),
            _ => panic!(),
        }
        d
    }

    #[test]
    fn a_typed_character_sends_one_row() {
        let old = frame(80, 24, |r| format!("line {r}"));
        let mut new = old.clone();
        new.cells[5 * 80 + 10] = cell('x');
        new.cursor = (11, 5);
        let d = round_trip(&old, &new);
        assert_eq!((d.scroll, d.lines.len()), (0, 1));
        assert!(size(&ServerMsg::FrameDiff(d)) * 10 < size(&ServerMsg::Frame(new)));
    }

    #[test]
    fn scrolling_output_sends_the_new_rows() {
        let old = frame(80, 24, |r| format!("output {r}"));
        let new = frame(80, 24, |r| format!("output {}", r + 3));
        let d = round_trip(&old, &new);
        assert_eq!(d.scroll, 3);
        assert_eq!(d.lines.iter().map(|l| l.0).collect::<Vec<_>>(), [21, 22, 23]);
        // Blank rows match anywhere: still found with blank lines around.
        let old = frame(40, 10, |r| if r % 2 == 0 { String::new() } else { format!("o{r}") });
        let new = frame(40, 10, |r| if (r + 1) % 2 == 0 { String::new() } else { format!("o{}", r + 1) });
        assert_eq!(round_trip(&old, &new).scroll, 1);
    }

    #[test]
    fn no_diff_across_tabs_or_sizes() {
        let old = frame(80, 24, |r| format!("{r}"));
        let mut other = old.clone();
        other.tab = 2;
        assert!(old.diff(&other).is_none());
        assert!(old.diff(&frame(81, 24, |r| format!("{r}"))).is_none());
        // Everything changed: the whole frame is as small.
        assert!(old.diff(&frame(80, 24, |r| format!("other {r}"))).is_none());
        // A diff that does not fit is refused, and the base forgotten.
        let mut base = FrameBase::default();
        let d = old.diff(&{
            let mut f = old.clone();
            f.cells[0] = cell('z');
            f
        });
        assert!(base.take(ServerMsg::FrameDiff(d.unwrap())).is_err());
    }

    #[test]
    fn panes_split_and_close() {
        let mut t = PaneTree::Tab(1);
        assert!(t.split(1, 2, true));
        assert!(t.split(2, 3, false));
        assert_eq!(t.tabs(), [1, 2, 3]);
        // 81 columns: 40 | divider | 40, the right half 24 rows split 12 | 1 | 11.
        let r = t.rects((0, 0, 81, 24));
        assert_eq!(r, [(1, (0, 0, 40, 24)), (2, (41, 0, 40, 12)), (3, (41, 13, 40, 11))]);
        let d = t.dividers((0, 0, 81, 24));
        assert_eq!(d[0].at, (40, 0, 1, 24));
        assert_eq!(d[1].path, [true]);
        t.set_ratio(&[], 250);
        assert_eq!(t.rects((0, 0, 81, 24))[0].1, (0, 0, 20, 24));
        // Closing a pane gives its space to its sibling.
        let t = t.remove(2).unwrap();
        assert_eq!(t.rects((0, 0, 81, 24))[1], (3, (21, 0, 60, 24)));
        assert!(t.remove(3).unwrap().remove(1).is_none());
    }

    #[test]
    fn diffs_of_several_tabs_interleaved() {
        let a = frame(20, 4, |r| format!("a{r}"));
        let mut b = frame(20, 4, |r| format!("b{r}"));
        b.tab = 2;
        let mut base = FrameBase::default();
        base.take(ServerMsg::Frame(a.clone())).unwrap();
        base.take(ServerMsg::Frame(b.clone())).unwrap();
        let mut a2 = a.clone();
        a2.cells[0] = cell('z');
        match base.take(ServerMsg::FrameDiff(a.diff(&a2).unwrap())).unwrap() {
            ServerMsg::Frame(f) => assert_eq!(f.cells, a2.cells),
            _ => panic!(),
        }
    }

    #[test]
    fn versions_meet() {
        assert_eq!(negotiate(4), 4);
        assert_eq!(negotiate(5), 5);
        assert_eq!(negotiate(6), 6);
        assert_eq!(negotiate(9), PROTOCOL_LATEST);
        assert_eq!(negotiate(0), PROTOCOL_LATEST);
    }
}
