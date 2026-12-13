//! Wire protocol between the GUI/CLI clients and the session daemon.
//!
//! Frames are `u32` little-endian length + postcard-encoded message.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};
use std::path::PathBuf;

pub const PROTOCOL_VERSION: u32 = 4;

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
