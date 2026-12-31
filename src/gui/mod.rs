//! GUI client: window, sidebar (tabs + file tree), sessions overlay, terminal view.

mod filetree;
mod edit;
mod agent;
mod git;
mod prreview;
mod palette;
mod macwin;
mod updates;
mod watch;
mod editor;
mod find;
mod highlight;
mod markdown;
mod logparse;
mod logs;
mod testparse;
mod testview;
mod dockerview;
mod db;
mod dbview;
mod redis;
mod opensearch;
mod style;
mod lsp;
mod workspace;
mod glyphs;
mod icons;
mod nicons;
mod sketch;
mod input;
mod render;
mod termfind;
mod panes;
mod ctxmenu;
mod scroll;
mod textfield;
mod outline;
mod gotodef;
mod usages;
mod make;
mod configcomplete;
mod run;
mod rundeps;
mod docker;
mod rundialog;
mod filemenu;
mod debug;
mod shellcmd;
mod termlink;
mod subagents;
mod project;
mod index;

use crate::Target;
use crate::client;
use crate::config::{self, Config, FontArea, SidebarPanel, SidebarPosition, parse_color};
use crate::proto::{
    self, BlockId, BlockInfo, ClientMsg, Frame, HistoryEntry, ServerMsg, SessionInfo, TabId, TabInfo, WColor,
    flags, mode,
};
use filetree::{FileTree, shell_quote, tilde};
use glyphs::{FaceSpec, Glyphs};
use render::{Layer, Renderer, Rgba, char_width};
use textfield::{Outcome, TextField};
use std::collections::HashMap;
use std::io::BufWriter;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

pub enum UserEvent {
    /// The hang watchdog checking the UI thread still answers (see `watchdog`).
    Ping(u64),
    Server(ServerMsg),
    /// A frame diff from the daemon did not fit: ask for a whole frame.
    Resync,
    Disconnected,
    Lsp(lsp::LspEvent),
    /// A request from a coding agent (see agent.rs).
    Agent(agent::AgentReq),
    /// A file under the watched project changed (watch.rs).
    FileChanged(PathBuf),
    /// Repository state for the git panel.
    Git(Box<git::Snapshot>),
    /// A git command started from the panel finished.
    GitDone(git::Done),
    /// A file's text at HEAD, for the editor's change marks.
    GitBase(git::Base),
    /// Update check / download / install progress.
    Update(updates::UpdateEvent),
    /// PR review: sources, diffs and explanations.
    Pr(prreview::PrEvent),
    /// Find usages: the text search finished.
    Usages(usages::ScanDone),
    /// The debugger's connection to the program (debug.rs).
    Debug(debug::DebugEvent),
    /// A message from a background task, shown as a toast.
    Message(String),
    /// Subagents of the coding agents in the tabs (subagents.rs).
    Subagents(subagents::Subs),
    /// Output lines for a logs view (logs.rs).
    Logs(logs::Batch),
    /// Output lines for a tests view (testview.rs).
    Tests(logs::Batch),
    /// Lists, stats and command results for the Docker view (dockerview.rs).
    Docker(dockerview::DockerEvent),
    /// Results of a database connection (db.rs).
    Db(db::DbEvent),
    /// The run menu's scan of the project's Python files (run.rs).
    RunScan(Box<(PathBuf, Vec<run::RunConfig>)>),
    /// The project index changed (index.rs).
    Index(PathBuf, index::Note),
    /// Go to symbol: what the index found for a query.
    Symbols(String, Vec<index::SymHit>),
}

pub fn run(target: Target) -> anyhow::Result<()> {
    use winit::platform::macos::EventLoopBuilderExtMacOS;
    // No default app menu: its "Quit ⌘Q" would end the process without
    // asking about unsaved files. ⌘Q goes through the `quit` binding instead.
    let event_loop = EventLoop::<UserEvent>::with_user_event().with_default_menu(false).build()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    watchdog(proxy.clone());
    let mut app = App::new(target, proxy);
    let res = event_loop.run_app(&mut app);
    // The database connections' tunnels (ssh, aws ssm, scripts) run in their
    // own process groups: without this they outlive wicterm.
    db::close_tunnels();
    res?;
    if let Some(e) = app.fatal.take() {
        anyhow::bail!(e);
    }
    Ok(())
}

/// The last ping the UI thread answered.
static PONG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Notices a UI thread that stopped answering for 10 s and saves, once per
/// hang, what every thread was doing (macOS `sample`) to
/// ~/Library/Logs/wicterm/hang-<time>.txt, to find out why it hung.
fn watchdog(proxy: EventLoopProxy<UserEvent>) {
    const EVERY: Duration = Duration::from_secs(2);
    const MISSED: u64 = 5;
    let _ = std::thread::Builder::new().name("watchdog".into()).spawn(move || {
        let mut n = 0u64;
        let mut dumped = false;
        loop {
            n += 1;
            if proxy.send_event(UserEvent::Ping(n)).is_err() {
                return;
            }
            std::thread::sleep(EVERY);
            let pong = PONG.load(std::sync::atomic::Ordering::Relaxed);
            if pong + MISSED >= n {
                dumped = false;
                continue;
            }
            if dumped {
                continue;
            }
            dumped = true;
            let Some(home) = std::env::var_os("HOME") else { continue };
            let dir = PathBuf::from(home).join("Library/Logs/wicterm");
            let _ = std::fs::create_dir_all(&dir);
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let file = dir.join(format!("hang-{stamp}.txt"));
            log::warn!("the UI thread has not answered for {} s; sampling to {}", (n - pong) * EVERY.as_secs(), file.display());
            let _ = std::process::Command::new("/usr/bin/sample")
                .arg(std::process::id().to_string())
                .arg("3")
                .arg("-file")
                .arg(&file)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    });
}

#[derive(Clone)]
struct Theme {
    fg: Rgba,
    bg: Rgba,
    cursor: Rgba,
    selection: Rgba,
    sb_bg: Rgba,
    sb_fg: Rgba,
    sb_active: Rgba,
    sb_muted: Rgba,
    accent: Rgba,
    ansi: [Rgba; 16],
}

impl Theme {
    fn from(c: &config::ColorsConfig) -> Self {
        let mut ansi = [[0.0; 4]; 16];
        for i in 0..8 {
            ansi[i] = parse_color(&c.normal[i]);
            ansi[i + 8] = parse_color(&c.bright[i]);
        }
        Self {
            fg: parse_color(&c.foreground),
            bg: parse_color(&c.background),
            cursor: parse_color(&c.cursor),
            selection: parse_color(&c.selection),
            sb_bg: parse_color(&c.sidebar_background),
            sb_fg: parse_color(&c.sidebar_foreground),
            sb_active: parse_color(&c.sidebar_active),
            sb_muted: parse_color(&c.sidebar_muted),
            accent: parse_color(&c.accent),
            ansi,
        }
    }
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, 1.0]
}

fn with_alpha(c: Rgba, a: f32) -> Rgba {
    [c[0], c[1], c[2], a]
}

#[derive(Clone, PartialEq, Debug)]
enum Hit {
    /// A subagent row in the sidebar: open its view.
    Subagent(String),
    /// Its × : stop showing it.
    SubagentClose(String),
    Tab(TabId),
    CloseTab(TabId),
    Dir(PathBuf),
    File(PathBuf),
    /// Empty space of the file tree (right-click: menu for its root).
    FilesArea,
    /// The name being typed in the file tree (rename / new file).
    TreeEditField,
    FilesHeader,
    Overlay(usize),
    Block(BlockId),
    HistItem(usize),
    Panel(SidebarPanel),
    /// A symbol in the outline panel (index into its list).
    Symbol(usize),
    /// Something in the usages panel.
    Usage(usages::UsageHit),
    Make(make::MakeHit),
    Settings,
    /// Fold/unfold a session group in the tab list.
    SessionToggle(proto::SessionId),
    /// "+" on a session group: new tab in that session.
    SessionNewTab(proto::SessionId),
    /// A tab of a session other than the attached one.
    RemoteTab(proto::SessionId, TabId),
    NewSession,
    /// Item of the right-click menu.
    MenuItem(MenuAction),
    /// Click outside the open menu.
    MenuDismiss,
    FileTab(usize),
    FileTabClose(usize),
    Divider,
    CompletionItem(usize),
    Quick(usize),
    /// Part of the find bar (see find::F_*).
    Find(u8),
    /// The terminal's find bar (termfind.rs).
    TermFind(u8),
    /// Accept / reject button of an agent's proposed change.
    Review(u8),
    /// Something in the git panel.
    Git(git::GitHit),
    /// "↑ 0.2.0" in the icon bar: install the new version.
    Update,
    /// Title bar buttons (theme "wicterm"): run this action.
    Action(&'static str),
    /// Something in the PR review panel or view.
    Pr(prreview::PrHit),
    /// Something in the run configurations dialog.
    RunDlg(rundialog::DlgHit),
    /// Something in the Debug panel.
    Debug(debug::DebugHit),
    /// A link in the markdown preview.
    MdLink(String),
    /// The summary of a `<details>` in the markdown preview: open / close it.
    MdDetails(u32),
    /// The markdown preview's scroll bar.
    MdScrollbar,
    /// Something in the logs view.
    Log(logs::LogHit),
    /// Something in the tests view.
    Test(testview::TestHit),
    /// Something in the Docker view.
    Docker(dockerview::DockHit),
    /// Something in the database view.
    Db(dbview::DbHit),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MenuAction {
    RenameSession(proto::SessionId),
    NewTab(proto::SessionId),
    CloseSession(proto::SessionId),
    CloseTab(TabId),
    /// Git panel file menu: 0 show diff, 1 open, 2 rollback, 3 copy path;
    /// worktree menu: 10 open, 11 reveal, 12 copy path, 13 remove.
    Git(u8),
    /// PR review commit menu: 0 compare, 1 use as base, 2 copy hash.
    Pr(u8),
    /// A section title (not clickable).
    Header,
    /// Run menu: a configuration, an environment, or edit.
    Run(run::Pick),
    /// File tree menu (see filemenu::F_*).
    File(u8),
    /// "Open With" submenu: an app (index into the menu's apps; 255: choose one).
    OpenWith(u8),
    /// Opens submenu `n` (hovering shows it).
    Sub(u8),
    /// Logs view row menu: 0 copy the line(s), 1 copy the JSON.
    Logs(u8),
    /// Docker view row menu: an action (index into the view's menu).
    Docker(u8),
    /// An action by name, as a key binding or the palette runs it.
    Act(&'static str),
    /// An editor command (see `Editor::command`).
    Edit(char),
}

/// Right-click menu in the sidebar.
struct ContextMenu {
    x: f32,
    y: f32,
    /// Label; text after a tab is a dimmed detail on the right.
    items: Vec<(String, MenuAction)>,
    /// Submenus, opened by `MenuAction::Sub(i)` items.
    subs: Vec<Vec<(String, MenuAction)>>,
    /// The submenu shown.
    open_sub: Option<u8>,
}

impl ContextMenu {
    fn new(x: f32, y: f32, items: Vec<(String, MenuAction)>) -> Self {
        Self { x, y, items, subs: Vec::new(), open_sub: None }
    }
}

#[derive(Clone, Copy, Default)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// Title bar height (points) when the tabs live in it.
const TAB_BAR_H: f32 = 38.0;

#[derive(Clone)]
struct Layout {
    scale: f32,
    top: f32,
    sidebar: Option<Rect>,
    term: Rect,
    /// Editor pane (tabs + text) and the divider below it, when files are open.
    editor: Option<Rect>,
    divider: Option<Rect>,
    /// The terminal is hidden behind the editor (the divider is a bar to bring it back).
    term_hidden: bool,
    /// The terminal grid: the focused pane's when the active tab is split.
    grid_x: f32,
    grid_y: f32,
    cols: u16,
    rows: u16,
    /// The whole terminal grid (x, y, cols, rows): all panes.
    full: (f32, f32, u16, u16),
    /// The right edge of the grid's area (the pane's, or the terminal's).
    right: f32,
    /// A terminal cell's size.
    cell: (f32, f32),
}

struct Overlay {
    sessions: Vec<SessionInfo>,
    sel: usize,
    rename: Option<TextField>,
}

/// A dropped file's path as Terminal.app types it: special characters
/// escaped with a backslash ("Captura\ de\ pantalla.png").
fn drop_quote(p: &std::path::Path) -> String {
    let mut out = String::new();
    for c in p.display().to_string().chars() {
        if !(c.is_alphanumeric() || "/._-+~,@%:".contains(c)) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A terminal selection: anchor and head, each (column, scrollback line).
type Sel = ((u16, i64), (u16, i64));

/// Global command-history search (⌘R).
struct HistOverlay {
    query: TextField,
    entries: Vec<HistoryEntry>,
    loaded: bool,
    sel: usize,
}

impl HistOverlay {
    /// Matching entries, newest first, one per distinct command.
    fn filtered(&self) -> Vec<&HistoryEntry> {
        let q = self.query.text().to_lowercase();
        let mut seen = std::collections::HashSet::new();
        self.entries
            .iter()
            .filter(|e| q.is_empty() || e.command.to_lowercase().contains(&q))
            .filter(|e| seen.insert(e.command.as_str()))
            .take(500)
            .collect()
    }
}

/// What a vertical tab shows: an explicit title set by a program, otherwise the
/// running program, otherwise the folder name (like a page title in Arc).
fn tab_label(t: &TabInfo) -> String {
    let title = t.title.trim();
    let proc_name = t.process.as_deref().unwrap_or("").trim_start_matches('-');
    let default_title = title.is_empty()
        || (title.contains('@') && title.contains(':'))
        || title == proc_name
        || icons::is_shell(title);
    if !default_title {
        return title.to_string();
    }
    if !icons::is_shell(proc_name) {
        return proc_name.to_string();
    }
    match &t.cwd {
        Some(c) if Some(c.as_path()) == dirs::home_dir().as_deref() => "~".into(),
        Some(c) => c.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into()),
        None => "shell".into(),
    }
}

/// A tab being dragged in the sidebar to reorder it.
struct TabDrag {
    id: TabId,
    start_y: f32,
    active: bool,
}

fn fmt_duration(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms}ms"),
        1000..=59_999 => format!("{:.1}s", ms as f64 / 1000.0),
        60_000..=3_599_999 => format!("{}m{}s", ms / 60_000, (ms / 1000) % 60),
        _ => format!("{}h{}m", ms / 3_600_000, (ms / 60_000) % 60),
    }
}

fn fmt_ago(ts_ms: u64) -> String {
    let now = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(ts_ms);
    let d = now.saturating_sub(ts_ms) / 1000;
    match d {
        0..=59 => format!("{d}s"),
        60..=3599 => format!("{}m", d / 60),
        3600..=86399 => format!("{}h", d / 3600),
        _ => format!("{}d", d / 86400),
    }
}

#[derive(PartialEq)]
enum AfterList {
    Nothing,
    /// The attached session ended on its own (last tab closed): switch to
    /// another session, or close the window if none is left.
    SwitchOrExit,
    /// The attached session was killed from the overlay; attach to another or create one.
    Switch,
}

struct App {
    target: Option<Target>,
    proxy: EventLoopProxy<UserEvent>,
    /// Subagents running under each tab's coding agent.
    subagents: subagents::Subs,
    /// Subagents closed by hand.
    subagents_dismissed: std::collections::HashSet<String>,
    /// Logs views of the tabs (⇧⌘L).
    logs: HashMap<TabId, logs::LogView>,
    /// Tests views of the tabs (⇧⌘T) and the tests tab (⌃⇧R).
    tests: testview::Tests,
    /// The Docker view (⇧⌘D).
    dock: dockerview::DockerView,
    /// The database view (⇧⌘B).
    db: dbview::DbView,
    window: Option<Arc<Window>>,
    r: Option<Renderer>,
    writer: Option<BufWriter<UnixStream>>,
    fatal: Option<String>,

    cfg: Config,
    cfg_mtime: Option<SystemTime>,
    last_cfg_check: Instant,
    bindings: HashMap<String, String>,
    theme: Theme,
    /// Shapes of the views, from the theme and [style].
    style: style::Style,
    /// ⌘+ / ⌘- steps, in points, added to every area's font size.
    font_zoom: f32,

    session: Option<SessionInfo>,
    frame: Option<Frame>,
    sent_size: (u16, u16),
    /// Split panes of the attached session (panes.rs).
    panes: panes::Panes,
    /// The protocol the daemon agreed to (6: split panes).
    daemon_version: u32,

    sidebar_visible: bool,
    /// The sidebar folded to a column of icons (⌘\).
    sidebar_rail: bool,
    /// Scroll of the sidebar's tab list (px), the list's rect, and whether
    /// rows were left out below (so it can scroll further down).
    tabs_scroll: f32,
    tabs_rect: Rect,
    tabs_more: bool,
    sidebar_pos: SidebarPosition,
    show_files: bool,
    panel: SidebarPanel,
    tree: FileTree,
    blocks: HashMap<TabId, Vec<BlockInfo>>,
    hist_scroll: usize,
    hist: Option<HistOverlay>,
    /// Top y of every terminal row in the last drawn frame (rows shift by block spacing).
    row_ys: Vec<f32>,
    /// Latest session list (sidebar sessions panel).
    sessions_cache: Vec<SessionInfo>,
    last_sessions_req: Instant,
    drag: Option<TabDrag>,
    /// Session groups folded in the tab list.
    collapsed: std::collections::HashSet<proto::SessionId>,
    menu: Option<ContextMenu>,
    /// Session being renamed inline: (id, text being typed).
    renaming: Option<(proto::SessionId, TextField)>,
    /// Right-clicked file tree entry, for the menu's actions.
    file_menu: Option<filemenu::FileTarget>,
    /// Files copied (false) or cut (true) from the file tree.
    file_clip: Option<(Vec<PathBuf>, bool)>,
    /// Name being typed in the file tree (rename / new file / new folder).
    tree_edit: Option<filemenu::TreeEdit>,
    /// Tab rows in the last drawn sidebar, top to bottom.
    tab_rects: Vec<(TabId, Rect)>,
    hits: Vec<(Rect, Hit)>,
    files_rect: Rect,

    overlay: Option<Overlay>,
    after_list: AfterList,

    mods: ModifiersState,
    mouse: (f32, f32),
    mouse_buttons: u8,
    selecting: bool,
    /// Terminal selection: (column, line from the top of the scrollback), so
    /// it stays put while the view scrolls and can be larger than the screen.
    selection: Option<Sel>,
    /// Tabs already told that their program takes the mouse (⇧-drag selects).
    mouse_hint: std::collections::HashSet<TabId>,
    /// Last scroll made by dragging a selection past the terminal's edge.
    sel_autoscroll: Option<Instant>,
    last_click: Option<(Instant, Hit)>,
    /// Whether the click being handled is the second of a double click.
    click_double: bool,
    /// Where we just moved the shell's cursor to (until a frame confirms it).
    expected_cursor: Option<(usize, Instant)>,
    /// Keyboard selection: (anchor, head, selection it produced).
    kbd_sel: Option<(usize, usize, Option<Sel>)>,
    /// Multi-click tracking in the terminal: (time, cell, count).
    term_click: Option<(Instant, (u16, u16), u8)>,
    press_cell: Option<(u16, u16)>,
    // ---- files opened in the editor
    files: Vec<editor::Editor>,
    active_file: usize,
    focus_editor: bool,
    split: f32,
    /// Hide the terminal while files are open (the editor takes the height).
    terminal_hidden: bool,
    /// Last press on the divider (a double press hides the terminal).
    divider_press: Option<Instant>,
    split_drag: bool,
    /// Sidebar width in cells (starts at [sidebar] width; dragging its edge changes it).
    sidebar_width: f32,
    /// Dragging the sidebar's inner edge to resize it.
    sidebar_drag: bool,
    sidebar_edge_press: Option<Instant>,
    editor_selecting: bool,
    /// ⌥-drag in the editor: where the column selection started (line, display column).
    editor_block: Option<(usize, usize)>,
    editor_click: Option<(Instant, usize, u8)>,
    editor_geom: Option<workspace::EditorGeom>,
    completion: Option<workspace::Completion>,
    want_completion: bool,
    completion_req: Option<i64>,
    quick: Option<workspace::QuickOpen>,
    find: Option<find::Find>,
    hover: Option<workspace::Hover>,
    /// Hover waiting for the server's answer.
    hover_pending: Option<workspace::Hover>,
    /// Char under the resting mouse: (char, since, already asked).
    hover_at: Option<(usize, Instant, bool)>,
    hover_req: Option<i64>,
    def_req: Option<i64>,
    /// File and char of that request: searched without the server if it finds nothing.
    def_from: Option<(PathBuf, usize)>,
    /// Where go-to-definition jumps came from (Ctrl+- goes back).
    nav_back: Vec<(PathBuf, usize)>,
    state_restored: bool,
    state_written: Option<String>,
    /// Files per session ([editor] files_per_session): the session `files`
    /// belong to, the other sessions' open files, and saved ones not loaded yet.
    editor_session: Option<proto::SessionId>,
    editor_stash: HashMap<proto::SessionId, workspace::EditorSet>,
    editor_saved: std::collections::BTreeMap<String, workspace::SessionFiles>,
    /// Files saved before files were per session: they go to the first session.
    editor_legacy: Option<workspace::SessionFiles>,
    /// Changes proposed by agents, waiting for the user.
    reviews: std::collections::VecDeque<agent::Review>,
    last_focus: Instant,
    agent_listener: Option<agent::Listener>,
    /// Project folder watched while an agent runs in a tab.
    watch: Option<watch::Watch>,
    /// Mouse pointer shape currently set on the window.
    cursor_icon: winit::window::CursorIcon,
    git: git::Git,
    pr: prreview::PrReview,
    outline: outline::Outline,
    usages: usages::Usages,
    make: make::Make,
    /// Usages listed in the other sessions (each session keeps its own).
    usages_stash: HashMap<proto::SessionId, usages::Usages>,
    run: run::Run,
    /// Dependencies of the run configurations, each in its own tab.
    deps: rundeps::Deps,
    /// The current project's index (index.rs).
    index: Option<index::Handle>,
    run_dialog: Option<rundialog::Dialog>,
    debug: debug::Debug,
    /// The wicterm project the terminal is in (a folder with .wicterm/).
    project: Option<PathBuf>,
    /// When the project's settings file was last read.
    project_mtime: Option<SystemTime>,
    /// The terminal's folder the file tree last followed.
    tree_cwd: Option<PathBuf>,
    /// Action chosen in the command palette, run once the loop is idle
    /// (actions need the event loop).
    pending_action: Option<String>,
    /// Palette commands used lately, newest first.
    recent_cmds: Vec<String>,
    updates: updates::Updates,
    /// Title bar height in points (taller with tabs in the title bar).
    titlebar_h: f32,
    /// Branch shown in the "nativo" title bar: root, branch, when read.
    title_branch: Option<(PathBuf, String, Instant)>,
    lsp: lsp::Lsp,
    scroll_accum: f32,
    focused: bool,
    bell_until: Option<Instant>,
    /// Find in the terminal (⌘F there).
    tfind: Option<termfind::TermFind>,
    /// The daemon knows ClientMsg::Search (it sends FrameExtra).
    daemon_has_search: bool,
    /// Text the input method is composing (a dead key's accent, kana…) and
    /// its caret (a byte offset), drawn where the typing goes until committed.
    preedit: Option<(String, Option<usize>)>,
    /// Where the terminal's and the editor's carets were drawn this frame.
    /// (x, y, font face of the glyphs there.)
    ime_spots: (Option<(f32, f32, usize)>, Option<(f32, f32, usize)>),
    /// The spot last given to the input method (for its candidate window).
    ime_area: Option<(f32, f32, usize)>,
    /// The active tab's hyperlinks and cursor blinking (with its frame).
    frame_extra: Option<proto::FrameExtra>,
    /// When the cursor last moved: blinking starts from it, on.
    blink_from: Instant,
    /// Whether the last drawn frame showed a blinking cursor.
    blink_shown: bool,
    status: Option<(String, Instant)>,
}

impl App {
    fn new(target: Target, proxy: EventLoopProxy<UserEvent>) -> Self {
        let cfg = Config::load();
        let theme = Theme::from(&cfg.colors);
        let lsp = lsp::Lsp::new(proxy.clone(), cfg.editor.servers.clone(), cfg.editor.lsp);
        Self {
            target: Some(target),
            proxy,
            subagents: subagents::Subs::new(),
            subagents_dismissed: subagents::load_dismissed(),
            logs: HashMap::new(),
            tests: testview::Tests::default(),
            dock: dockerview::DockerView::default(),
            db: dbview::DbView::default(),
            window: None,
            r: None,
            writer: None,
            fatal: None,
            cfg_mtime: mtime(),
            last_cfg_check: Instant::now(),
            bindings: cfg.bindings(),
            theme,
            style: style::Style::resolve(cfg.window.theme, &cfg.style),
            font_zoom: 0.0,
            session: None,
            frame: None,
            sent_size: (0, 0),
            panes: Default::default(),
            daemon_version: proto::PROTOCOL_VERSION,
            sidebar_visible: cfg.sidebar.visible,
            sidebar_rail: cfg.style.sidebar.as_deref() == Some("rail"),
            tabs_scroll: 0.0,
            tabs_rect: Rect::default(),
            tabs_more: false,
            sidebar_pos: cfg.sidebar.position,
            show_files: cfg.sidebar.show_files,
            panel: cfg.sidebar.panel,
            tree: FileTree::new(cfg.sidebar.show_hidden),
            blocks: HashMap::new(),
            hist_scroll: 0,
            hist: None,
            row_ys: Vec::new(),
            sessions_cache: Vec::new(),
            last_sessions_req: Instant::now(),
            drag: None,
            collapsed: Default::default(),
            menu: None,
            renaming: None,
            file_menu: None,
            file_clip: None,
            tree_edit: None,
            tab_rects: Vec::new(),
            hits: Vec::new(),
            files_rect: Rect::default(),
            overlay: None,
            after_list: AfterList::Nothing,
            mods: ModifiersState::empty(),
            mouse: (0.0, 0.0),
            mouse_buttons: 0,
            selecting: false,
            selection: None,
            sel_autoscroll: None,
            mouse_hint: Default::default(),
            last_click: None,
            click_double: false,
            expected_cursor: None,
            kbd_sel: None,
            term_click: None,
            press_cell: None,
            files: Vec::new(),
            active_file: 0,
            focus_editor: false,
            split: cfg.editor.split.clamp(0.15, 0.9),
            terminal_hidden: false,
            divider_press: None,
            split_drag: false,
            sidebar_width: cfg.sidebar.width as f32,
            sidebar_drag: false,
            sidebar_edge_press: None,
            editor_selecting: false,
            editor_block: None,
            editor_click: None,
            editor_geom: None,
            completion: None,
            want_completion: false,
            completion_req: None,
            quick: None,
            find: None,
            hover: None,
            hover_pending: None,
            hover_at: None,
            hover_req: None,
            def_req: None,
            def_from: None,
            nav_back: Vec::new(),
            state_restored: false,
            state_written: None,
            editor_session: None,
            editor_stash: HashMap::new(),
            editor_saved: Default::default(),
            editor_legacy: None,
            reviews: Default::default(),
            last_focus: Instant::now(),
            agent_listener: None,
            watch: None,
            cursor_icon: winit::window::CursorIcon::Default,
            git: git::Git::default(),
            pr: prreview::PrReview::default(),
            outline: outline::Outline::default(),
            usages: usages::Usages::default(),
            make: make::Make::default(),
            usages_stash: HashMap::new(),
            run: run::Run::default(),
            deps: rundeps::Deps::default(),
            index: None,
            run_dialog: None,
            debug: debug::Debug::default(),
            project: None,
            project_mtime: None,
            tree_cwd: None,
            pending_action: None,
            recent_cmds: Vec::new(),
            updates: updates::Updates::default(),
            titlebar_h: 28.0,
            title_branch: None,
            lsp,
            scroll_accum: 0.0,
            focused: true,
            bell_until: None,
            tfind: None,
            daemon_has_search: false,
            preedit: None,
            ime_spots: (None, None),
            ime_area: None,
            frame_extra: None,
            blink_from: Instant::now(),
            blink_shown: true,
            status: None,
            cfg,
        }
    }

    fn send(&mut self, msg: ClientMsg) {
        if let Some(w) = &mut self.writer {
            if let Err(e) = proto::write_msg(w, &msg) {
                log::error!("send failed: {e}");
            }
        }
    }

    fn redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn toast(&mut self, s: impl Into<String>) {
        self.status = Some((s.into(), Instant::now()));
        self.redraw();
    }

    /// The tab's last shell command (not a REPL cell run inside one).
    pub(super) fn shell_block(&self, tab: TabId) -> Option<&BlockInfo> {
        self.blocks.get(&tab)?.iter().rev().find(|b| b.parent.is_none())
    }

    fn active_tab(&self) -> Option<TabId> {
        self.session.as_ref().and_then(|s| s.active_tab)
    }

    fn active_tab_info(&self) -> Option<&proto::TabInfo> {
        let s = self.session.as_ref()?;
        s.tabs.iter().find(|t| Some(t.id) == s.active_tab)
    }

    fn active_cwd(&self) -> Option<PathBuf> {
        let s = self.session.as_ref()?;
        s.tabs.iter().find(|t| Some(t.id) == s.active_tab)?.cwd.clone()
    }

    // ---------------------------------------------------------------- startup

    fn connect(&mut self) -> anyhow::Result<()> {
        let mut conn = client::connect()?;
        let target = self.target.take().unwrap_or(Target::Recent);
        let first = match target {
            Target::Recent => {
                let list = conn.sessions()?;
                match list.first() {
                    Some(s) => ClientMsg::Attach { session: s.id },
                    None => ClientMsg::CreateSession { name: Some("main".into()), cwd: None, attach: true },
                }
            }
            Target::New(name) => ClientMsg::CreateSession { name, cwd: None, attach: true },
            Target::Attach(name) => ClientMsg::Attach { session: conn.find(&name)?.id },
        };
        conn.send(&first)?;
        self.daemon_version = conn.version;
        let client::Conn { mut reader, writer, mut frames, .. } = conn;
        let proxy = self.proxy.clone();
        std::thread::Builder::new().name("daemon-reader".into()).spawn(move || {
            loop {
                match proto::read_msg::<_, ServerMsg>(&mut reader) {
                    Ok(msg) => {
                        // A diff becomes the whole frame here; one that does
                        // not fit asks for the next frame whole.
                        let ev = match frames.take(msg) {
                            Ok(msg) => UserEvent::Server(msg),
                            Err(()) => UserEvent::Resync,
                        };
                        if proxy.send_event(ev).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = proxy.send_event(UserEvent::Disconnected);
                        break;
                    }
                }
            }
        })?;
        self.writer = Some(writer);
        Ok(())
    }

    // ----------------------------------------------------------------- layout

    fn layout(&self) -> Option<Layout> {
        let r = self.r.as_ref()?;
        let scale = self.window.as_ref()?.scale_factor() as f32;
        let (w, h) = (r.width as f32, r.height as f32);
        let (cw, ch) = r.cell(FontArea::Terminal);
        let (sb_cw, _) = r.cell(FontArea::Sidebar);
        let (_, ed_ch) = r.cell(FontArea::Editor);
        let pad = self.cfg.window.padding * scale;
        let top = self.titlebar_h * scale;
        let sb_w = if self.sidebar_visible && self.sidebar_rail {
            Self::rail_width(sb_cw, scale)
        } else if self.sidebar_visible {
            ((self.sidebar_width + 2.0) * sb_cw).min(w * 0.6)
        } else {
            0.0
        };
        let (sidebar, term) = if sb_w > 0.0 {
            match self.sidebar_pos {
                SidebarPosition::Left => (
                    Some(Rect { x: 0.0, y: 0.0, w: sb_w, h }),
                    Rect { x: sb_w, y: 0.0, w: w - sb_w, h },
                ),
                SidebarPosition::Right => (
                    Some(Rect { x: w - sb_w, y: 0.0, w: sb_w, h }),
                    Rect { x: 0.0, y: 0.0, w: w - sb_w, h },
                ),
            }
        } else {
            (None, Rect { x: 0.0, y: 0.0, w, h })
        };
        let cols = (((term.w - 2.0 * pad) / cw).floor() as i32).max(2) as u16;
        // Open files: editor on top, divider, terminal below.
        let term_hidden = self.terminal_hidden && !self.files.is_empty();
        let (editor, divider, grid_y) = if self.files.is_empty() {
            (None, None, top)
        } else if term_hidden {
            // Editor down to a slim "Terminal" bar at the bottom.
            let bar = (ch * 1.5).round();
            let eh = (term.h - top - bar).max(ed_ch * 4.0);
            (
                Some(Rect { x: term.x, y: top, w: term.w, h: eh }),
                Some(Rect { x: term.x, y: top + eh, w: term.w, h: bar }),
                term.h,
            )
        } else {
            let avail = term.h - top;
            let dh = (ch * 0.6).round();
            let eh = (avail * self.split).round().clamp(ed_ch * 8.0, (avail - ch * 4.0 - dh).max(ed_ch * 8.0));
            (
                Some(Rect { x: term.x, y: top, w: term.w, h: eh }),
                Some(Rect { x: term.x, y: top + eh, w: term.w, h: dh }),
                top + eh + dh + (ch * 0.2).round(),
            )
        };
        let rows = (((term.h - grid_y - pad) / ch).floor() as i32).max(1) as u16;
        let grid_x = term.x + pad;
        // Split: the grid is the focused pane's.
        let pane = self.active_tab().and_then(|a| {
            let g = self.panes.groups.iter().find(|g| g.contains(a))?;
            g.rects((0, 0, cols, rows)).into_iter().find(|(t, _)| *t == a).map(|(_, c)| c)
        });
        let (px, py, pc, pr) = pane.unwrap_or((0, 0, cols, rows));
        let right = if pane.is_some() { grid_x + (px + pc) as f32 * cw } else { term.x + term.w };
        Some(Layout {
            scale,
            top,
            sidebar,
            term,
            editor,
            divider,
            term_hidden,
            grid_x: grid_x + px as f32 * cw,
            grid_y: grid_y + py as f32 * ch,
            cols: pc,
            rows: pr,
            full: (grid_x, grid_y, cols, rows),
            right,
            cell: (cw, ch),
        })
    }

    /// The strip around the sidebar's inner edge that resizes it when dragged.
    fn sidebar_edge(&self, l: &Layout) -> Option<Rect> {
        let sb = l.sidebar?;
        if self.sidebar_rail {
            return None;
        }
        let half = 4.0 * l.scale;
        let x = match self.sidebar_pos {
            SidebarPosition::Left => sb.x + sb.w,
            SidebarPosition::Right => sb.x,
        };
        Some(Rect { x: x - half, y: l.top.min(sb.y + sb.h), w: 2.0 * half, h: sb.h - l.top })
    }

    /// Sidebar width (cells) that puts its inner edge at window x.
    fn sidebar_width_at(&self, x: f32) -> Option<f32> {
        let r = self.r.as_ref()?;
        let (sb_cw, _) = r.cell(FontArea::Sidebar);
        let w = r.width as f32;
        let px = match self.sidebar_pos {
            SidebarPosition::Left => x,
            SidebarPosition::Right => w - x,
        };
        let max = (w * 0.6 / sb_cw - 2.0).max(12.0);
        Some((px / sb_cw - 2.0).round().clamp(12.0, max))
    }

    fn sync_size(&mut self, force: bool) {
        let Some(l) = self.layout() else { return };
        // Hidden terminal: programs in it keep their size (no reflow).
        if self.session.is_none() || l.term_hidden {
            return;
        }
        // The whole grid: the daemon sizes each pane's tab from it.
        let (cols, rows) = (l.full.2, l.full.3);
        if force || self.sent_size != (cols, rows) {
            self.sent_size = (cols, rows);
            let r = self.r.as_ref().unwrap();
            let (cw, ch) = r.cell(FontArea::Terminal);
            let (cw, ch) = (cw as u16, ch as u16);
            self.send(ClientMsg::Resize { cols, rows, cell_w: cw, cell_h: ch });
        }
    }

    /// The font of every area, in `FontArea` order, at `scale` × (size + zoom).
    fn face_specs(&self, scale: f32) -> Vec<FaceSpec> {
        FontArea::ALL
            .iter()
            .map(|&a| {
                let (family, size, line_height) = self.cfg.font.resolve(a);
                FaceSpec { family, size_px: (size + self.font_zoom).clamp(6.0, 72.0) * scale, line_height }
            })
            .collect()
    }

    fn apply_font(&mut self) {
        let Some(win) = &self.window else { return };
        let specs = self.face_specs(win.scale_factor() as f32);
        if let Some(r) = &mut self.r {
            r.glyphs.set_fonts(&specs);
        }
        self.sync_size(false);
        self.redraw();
    }

    // ----------------------------------------------------------------- config

    fn check_config(&mut self) {
        self.reload_config(false);
    }

    /// Read the config again if it (or the project's settings) changed, or
    /// `force` (the project changed).
    fn reload_config(&mut self, force: bool) {
        self.last_cfg_check = Instant::now();
        let m = mtime();
        let pm = self.project.as_deref().and_then(|p| std::fs::metadata(config::project_settings(p)).and_then(|m| m.modified()).ok());
        if !force && m == self.cfg_mtime && pm == self.project_mtime {
            return;
        }
        self.cfg_mtime = m;
        self.project_mtime = pm;
        match Config::try_load_for(self.project.as_deref()) {
            Ok(cfg) => {
                let font_changed = cfg.font != self.cfg.font;
                self.theme = Theme::from(&cfg.colors);
                self.style = style::Style::resolve(cfg.window.theme, &cfg.style);
                self.bindings = cfg.bindings();
                // Only what changed: moving between projects keeps the panel shown.
                let (old, new) = (&self.cfg.sidebar, &cfg.sidebar);
                if new.visible != old.visible {
                    self.sidebar_visible = new.visible;
                }
                if new.position != old.position {
                    self.sidebar_pos = new.position;
                }
                if new.width != old.width {
                    self.sidebar_width = new.width as f32;
                }
                if new.show_files != old.show_files {
                    self.show_files = new.show_files;
                }
                if new.panel != old.panel {
                    self.panel = new.panel;
                }
                let icon_changed = cfg.window.icon != self.cfg.window.icon;
                let tall = |c: &Config| c.window.theme.titlebar_tabs() || style::Style::resolve(c.window.theme, &c.style).status_bar_title;
                if tall(&cfg) != tall(&self.cfg) {
                    self.toast("theme changed: reopen wicterm to update the title bar");
                }
                // Only an edit of the setting itself overrides the menu's toggle.
                if cfg.sidebar.show_hidden != self.cfg.sidebar.show_hidden {
                    self.tree.set_show_hidden(cfg.sidebar.show_hidden);
                }
                if font_changed {
                    self.font_zoom = 0.0;
                }
                self.cfg = cfg;
                self.pr.ai = crate::agents::explainer(&self.cfg.ai);
                if icon_changed {
                    self.apply_icon();
                }
                let syn_theme = highlight::theme(&self.cfg.syntax_theme());
                for f in self.files.iter_mut().chain(self.editor_stash.values_mut().flat_map(|s| s.files.iter_mut())) {
                    f.hl.set_theme(syn_theme);
                }
                if !self.cfg.editor.files_per_session {
                    self.merge_editor_sessions();
                }
                self.lsp.set_config(self.cfg.editor.servers.clone(), self.cfg.editor.lsp);
                if font_changed {
                    self.apply_font();
                }
                self.apply_exclude();
                // A run.toml-less project may now detect (or not) its configurations.
                self.run_rescan();
                self.sync_size(false);
                if !force {
                    self.toast("config reloaded");
                }
            }
            Err(e) => self.toast(format!("config error: {e}")),
        }
    }

    // ---------------------------------------------------------------- actions

    fn action(&mut self, name: &str, el: &ActiveEventLoop) {
        let tabs: Vec<TabId> =
            self.session.as_ref().map(|s| s.tabs.iter().map(|t| t.id).collect()).unwrap_or_default();
        let idx = self.active_tab().and_then(|a| tabs.iter().position(|t| *t == a));
        match name {
            "new_tab" => self.send(ClientMsg::NewTab { cwd: None }),
            "split_right" => self.split_pane(true),
            "split_down" => self.split_pane(false),
            "focus_pane_left" => self.focus_pane(-1, 0),
            "focus_pane_right" => self.focus_pane(1, 0),
            "focus_pane_up" => self.focus_pane(0, -1),
            "focus_pane_down" => self.focus_pane(0, 1),
            "close_tab" if self.editor_focused() => self.close_file(self.active_file),
            "close_file" => self.close_file(self.active_file),
            "close_all_files" => self.close_files(None),
            "close_other_files" => self.close_files(Some(self.active_file)),
            "new_file" => self.new_file(),
            "save_file" => self.save_file(),
            "save_as" => self.save_file_as(),
            "find" if !self.editor_focused() && !self.db.open && !self.dock.open => self.open_term_find(),
            "find" => self.open_find(false),
            "replace" => self.open_find(true),
            "find_next" if self.tfind.is_some() && !self.editor_focused() => self.term_find_step(true),
            "find_prev" if self.tfind.is_some() && !self.editor_focused() => self.term_find_step(false),
            "find_next" => self.find_step(true),
            "find_prev" => self.find_step(false),
            "goto_definition" => {
                if let Some(c) = self.files.get(self.active_file).map(|e| e.cursor) {
                    self.goto_definition(c);
                }
            }
            "find_usages" => {
                if let Some(c) = self.files.get(self.active_file).map(|e| e.cursor) {
                    self.find_usages(c);
                }
            }
            "next_usage" => self.usages_step(true),
            "prev_usage" => self.usages_step(false),
            "go_back" => self.go_back(),
            "hide" => {
                use winit::platform::macos::ActiveEventLoopExtMacOS;
                el.hide_application();
            }
            "hide_others" => {
                use winit::platform::macos::ActiveEventLoopExtMacOS;
                el.hide_other_applications();
            }
            "minimize" => {
                if let Some(w) = &self.window {
                    w.set_minimized(true);
                }
            }
            "toggle_terminal" => self.toggle_terminal(),
            "terminal_button" => {
                // Over Docker or the databases: back to the terminal; else show / hide it.
                if self.db.open || self.dock.open {
                    if self.db.open {
                        self.toggle_db();
                    }
                    if self.dock.open {
                        self.toggle_docker();
                    }
                    self.focus_editor = false;
                } else if self.files.is_empty() {
                    // Nothing else to show: the terminal just takes the keyboard.
                    self.focus_editor = false;
                } else {
                    self.toggle_terminal();
                }
                self.redraw();
            }
            "toggle_markdown_preview" => self.toggle_md_preview(),
            "toggle_logs" => self.toggle_logs(),
            "toggle_tests" => self.toggle_tests(),
            "toggle_docker" => self.toggle_docker(),
            "toggle_db" => self.toggle_db(),
            "run_tests" => self.run_tests(),
            "run" => self.run_start(),
            "run_stop" => self.run_stop(),
            "run_menu" => self.run_menu(),
            "run_edit" => self.run_dialog_open(),
            "debug" | "debug_resume" | "debug_pause" | "debug_step_over" | "debug_step_into" | "debug_step_out"
            | "debug_stop" | "toggle_breakpoint" | "clear_breakpoints" => self.debug_action(name),
            "toggle_editor_focus" => {
                if self.terminal_hidden && !self.files.is_empty() {
                    // Focusing the terminal brings it back.
                    self.toggle_terminal();
                    self.focus_editor = false;
                } else if !self.files.is_empty() {
                    self.focus_editor = !self.focus_editor;
                    self.close_completion();
                    self.redraw();
                }
            }
            "open_file" => {
                if self.quick.take().is_none() {
                    self.open_quick();
                }
                self.redraw();
            }
            "goto_symbol" => {
                self.quick = None;
                self.open_quick();
                if let Some(q) = &mut self.quick {
                    q.query = TextField::new("#");
                }
                self.redraw();
            }
            "check_updates" => self.check_updates(true),
            "install_cli" => {
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let _ = proxy.send_event(UserEvent::Message(shellcmd::install()));
                });
            }
            "update_app" => self.start_update(),
            "command_palette" => {
                let open = self.quick.as_ref().is_some_and(|q| q.icons || q.query.text().starts_with('>'));
                if open {
                    self.quick = None;
                    self.redraw();
                } else {
                    self.open_palette();
                }
            }
            "next_file" | "prev_file" => {
                let n = self.files.len();
                if n > 0 {
                    self.active_file = if name == "next_file" { (self.active_file + 1) % n } else { (self.active_file + n - 1) % n };
                    self.focus_editor = true;
                    self.close_completion();
                    self.redraw();
                }
            }
            "close_tab" => {
                if let Some(t) = self.active_tab() {
                    self.send(ClientMsg::CloseTab { tab: t });
                }
            }
            "next_tab" | "prev_tab" => {
                if let (Some(i), false) = (idx, tabs.is_empty()) {
                    let n = tabs.len();
                    let j = if name == "next_tab" { (i + 1) % n } else { (i + n - 1) % n };
                    self.send(ClientMsg::SelectTab { tab: tabs[j] });
                }
            }
            s if s.starts_with("select_tab_") => {
                if let Ok(n) = s["select_tab_".len()..].parse::<usize>() {
                    // select_tab_9 = last tab, like browsers.
                    let t = if n == 9 { tabs.last() } else { tabs.get(n.saturating_sub(1)) };
                    if let Some(t) = t {
                        self.send(ClientMsg::SelectTab { tab: *t });
                    }
                }
            }
            "toggle_sidebar" => {
                self.sidebar_visible = !self.sidebar_visible;
                self.sync_size(false);
            }
            "toggle_sidebar_rail" => {
                // Folded ⇄ list; a hidden sidebar comes back folded.
                if self.sidebar_visible {
                    self.sidebar_rail = !self.sidebar_rail;
                } else {
                    self.sidebar_visible = true;
                    self.sidebar_rail = true;
                }
                self.sync_size(false);
            }
            "toggle_files" => self.toggle_panel(SidebarPanel::Files),
            "toggle_history" => self.toggle_panel(SidebarPanel::History),
            "toggle_git" => self.toggle_panel(SidebarPanel::Git),
            "toggle_review" => self.toggle_panel(SidebarPanel::Review),
            "toggle_outline" => self.toggle_panel(SidebarPanel::Outline),
            "toggle_usages" => self.toggle_panel(SidebarPanel::Usages),
            "toggle_debug" => self.toggle_panel(SidebarPanel::Debug),
            "toggle_make" => self.toggle_panel(SidebarPanel::Make),
            "prev_command" | "next_command" => {
                if let Some(t) = self.active_tab() {
                    let dir = if name == "prev_command" { -1 } else { 1 };
                    self.send(ClientMsg::JumpCommand { tab: t, dir });
                }
            }
            "copy_last_output" => {
                if let Some(t) = self.active_tab() {
                    self.send(ClientMsg::BlockOutput { tab: t, block: None });
                }
            }
            "history" => {
                self.overlay = None;
                self.hist = Some(HistOverlay { query: TextField::default(), entries: Vec::new(), loaded: false, sel: 0 });
                self.send(ClientMsg::History { limit: 20_000 });
            }
            "toggle_sidebar_position" => {
                self.sidebar_pos = match self.sidebar_pos {
                    SidebarPosition::Left => SidebarPosition::Right,
                    SidebarPosition::Right => SidebarPosition::Left,
                };
            }
            "sessions" => self.open_overlay(),
            "new_session" => {
                let cwd = self.active_cwd();
                self.send(ClientMsg::CreateSession { name: None, cwd, attach: true });
            }
            "detach" | "quit" => {
                if self.confirm_exit() {
                    self.send(ClientMsg::Detach);
                    el.exit();
                }
            }
            "copy" => self.copy_selection(),
            "paste" => self.paste(),
            "clear_scrollback" => {
                if let Some(t) = self.active_tab() {
                    self.send(ClientMsg::ClearScrollback { tab: t });
                    self.send(ClientMsg::Input { tab: t, data: vec![0x0c] });
                }
            }
            "font_bigger" => {
                self.font_zoom = (self.font_zoom + 1.0).min(48.0);
                self.apply_font();
            }
            "font_smaller" => {
                self.font_zoom = (self.font_zoom - 1.0).max(-12.0);
                self.apply_font();
            }
            "font_reset" => {
                self.font_zoom = 0.0;
                self.apply_font();
            }
            "open_config" => self.open_config(),
            "open_project_settings" => self.open_project_settings(),
            "make_project" => self.make_current_project(),
            "scroll_page_up" | "scroll_page_down" => {
                if let Some(t) = self.active_tab() {
                    let rows = self.frame.as_ref().map(|f| f.rows as i32).unwrap_or(24);
                    let d = if name == "scroll_page_up" { rows } else { -rows };
                    self.send(ClientMsg::Scroll { tab: t, delta: d });
                }
            }
            other => self.toast(format!("unknown action '{other}'")),
        }
        self.redraw();
    }

    /// Asks about unsaved files (Save / Don't Save / Cancel), remembers the
    /// open files for next time and stops language servers.
    fn confirm_exit(&mut self) -> bool {
        if !self.resolve_unsaved() {
            return false;
        }
        self.save_state();
        self.lsp.shutdown();
        true
    }

    /// Hide the terminal under the open files, or bring it back.
    fn toggle_terminal(&mut self) {
        if self.files.is_empty() {
            self.terminal_hidden = false;
            self.toast("the terminal hides only while files are open");
            return;
        }
        self.terminal_hidden = !self.terminal_hidden;
        if self.terminal_hidden {
            self.focus_editor = true;
            self.selection = None;
        }
        self.close_completion();
        self.sync_size(true);
        self.redraw();
    }

    /// Show `want` in the sidebar's bottom panel, or collapse it if it is already shown.
    fn toggle_panel(&mut self, want: SidebarPanel) {
        if !self.sidebar_visible {
            self.sidebar_visible = true;
            self.show_files = true;
            self.sync_size(false);
        } else if self.show_files && self.panel == want {
            self.show_files = false;
        } else {
            self.show_files = true;
        }
        self.panel = want;
        self.git_tick(true);
        self.pr_tick(false);
        self.redraw();
    }

    fn open_overlay(&mut self) {
        self.overlay = Some(Overlay { sessions: Vec::new(), sel: 0, rename: None });
        self.send(ClientMsg::ListSessions);
    }

    fn copy_selection(&mut self) {
        // Larger than the view: the daemon has the scrollback.
        if self.selection.is_some() && !self.sel_in_view() {
            if let (Some(tab), Some((start, end))) = (self.active_tab(), self.sel_abs_range()) {
                self.send(ClientMsg::SelectionText { tab, start, end });
            }
            return;
        }
        let Some(text) = self.selection_text() else { return };
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            Ok(()) => self.toast("copied"),
            Err(e) => self.toast(format!("clipboard: {e}")),
        }
    }

    fn paste(&mut self) {
        let Ok(text) = arboard::Clipboard::new().and_then(|mut c| c.get_text()) else { return };
        self.paste_text(text);
    }

    /// Files dropped on the window: a text file dropped on the editor opens
    /// there; anything else types its path in the terminal, quoted, like
    /// Terminal.app (an agent like Claude Code takes an image from its path).
    fn drop_file(&mut self, path: PathBuf) {
        let on_editor = self.layout().and_then(|l| l.editor).is_some_and(|e| e.contains(self.mouse.0, self.mouse.1));
        let text_file = path.is_file()
            && std::fs::File::open(&path).is_ok_and(|mut f| {
                let mut buf = [0u8; 8192];
                let n = std::io::Read::read(&mut f, &mut buf).unwrap_or(0);
                !buf[..n].contains(&0)
            });
        if on_editor && text_file && self.open_file(&path) {
            self.focus_editor = true;
            self.redraw();
            return;
        }
        self.focus_editor = false;
        self.paste_text(format!("{} ", drop_quote(&path)));
        self.redraw();
    }

    fn paste_text(&mut self, text: String) {
        if self.field_insert(text.lines().next().unwrap_or("")) || self.overlay.is_some() {
            return;
        }
        let Some(tab) = self.active_tab() else { return };
        if let Some(del) = self.delete_selection_bytes() {
            self.send(ClientMsg::Input { tab, data: del });
        }
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let bracketed = self.frame.as_ref().is_some_and(|f| f.mode & mode::BRACKETED_PASTE != 0);
        let data = if bracketed {
            // Strip nested paste markers so pasted text cannot escape bracketing.
            let clean = text.replace("\x1b[201~", "");
            format!("\x1b[200~{clean}\x1b[201~").into_bytes()
        } else {
            text.into_bytes()
        };
        self.send(ClientMsg::Input { tab, data });
    }

    fn type_text(&mut self, s: &str) {
        let mut data = self.delete_selection_bytes().unwrap_or_default();
        data.extend_from_slice(s.as_bytes());
        self.expected_cursor = None;
        self.selection = None;
        self.send_bytes(data);
    }

    fn send_bytes(&mut self, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        if let Some(tab) = self.active_tab() {
            self.send(ClientMsg::Input { tab, data });
        }
    }

    // ---------------------------------------------------- command-line editing

    /// The frame, if the shell is reading a command we can edit with the mouse.
    fn prompt_frame(&self) -> Option<&Frame> {
        let f = self.frame.as_ref()?;
        if f.mode & mode::ALT_SCREEN != 0 || self.mouse_mode() & mode::MOUSE_ANY != 0 || f.display_offset != 0 {
            return None;
        }
        if f.edit.is_none() {
            // No editor state: only guess when no command is running.
            let tab = self.active_tab()?;
            let running = self.shell_block(tab).is_some_and(|b| b.duration_ms.is_none());
            if running {
                return None;
            }
        }
        Some(f)
    }

    fn region(&self) -> Option<edit::Region> {
        edit::region(self.prompt_frame()?)
    }

    fn cursor_lin(&self) -> Option<usize> {
        if let Some((l, t)) = self.expected_cursor {
            if t.elapsed() < Duration::from_millis(500) {
                return Some(l);
            }
        }
        self.frame.as_ref().map(edit::cursor)
    }

    fn arrows(&self, n: i32) -> Vec<u8> {
        let app = self.mouse_mode() & mode::APP_CURSOR != 0;
        let seq: &[u8] = match (n > 0, app) {
            (true, true) => b"\x1bOC",
            (true, false) => b"\x1b[C",
            (false, true) => b"\x1bOD",
            (false, false) => b"\x1b[D",
        };
        seq.repeat(n.unsigned_abs() as usize)
    }

    /// Bytes moving the shell's cursor to cell `target`.
    fn move_to(&mut self, target: usize) -> Vec<u8> {
        let (Some(f), Some(cur)) = (self.frame.as_ref(), self.cursor_lin()) else { return vec![] };
        let n = edit::chars_between(f, cur, target);
        self.expected_cursor = Some((target, Instant::now()));
        self.arrows(n)
    }

    /// The selection as `[start, end)` cells inside the command, if any.
    fn editable_selection(&self) -> Option<(usize, usize)> {
        let reg = self.region().filter(|r| r.exact)?;
        let f = self.frame.as_ref()?;
        let (a, b) = self.sel_range()?;
        let s = edit::lin(f, a).max(reg.start);
        let e = edit::next(f, edit::lin(f, b)).min(reg.end);
        (s < e).then_some((s, e))
    }

    /// Bytes deleting the selected part of the command (and clearing the selection).
    fn delete_selection_bytes(&mut self) -> Option<Vec<u8>> {
        let (s, e) = self.editable_selection()?;
        let n = edit::chars_between(self.frame.as_ref()?, s, e);
        let mut data = self.move_to(e);
        data.extend(std::iter::repeat_n(0x7f, n.max(0) as usize));
        self.expected_cursor = Some((s, Instant::now()));
        self.selection = None;
        self.kbd_sel = None;
        Some(data)
    }

    fn set_selection_lin(&mut self, s: usize, e: usize) {
        let Some(f) = self.frame.as_ref() else { return };
        let sel = (s < e).then(|| (edit::pos(f, s), edit::pos(f, edit::prev(f, e).max(s))));
        self.selection = sel.map(|(a, b)| (self.to_abs(a), self.to_abs(b)));
        self.redraw();
    }

    /// Shift+arrows: grow/shrink the selection from the cursor, moving the cursor too.
    fn extend_selection(&mut self, right: bool, unit: u8) -> bool {
        let Some(reg) = self.region().filter(|r| r.exact) else { return false };
        let Some(cur) = self.cursor_lin() else { return false };
        let (anchor, head) = match self.kbd_sel {
            Some((a, h, set)) if set == self.selection => (a, h),
            _ => (cur, cur),
        };
        let f = self.frame.as_ref().unwrap();
        let new = match (unit, right) {
            (0, true) => edit::next(f, head).min(reg.end),
            (0, false) => edit::prev(f, head).max(reg.start),
            (1, true) => edit::word_right(f, head, reg.end),
            (1, false) => edit::word_left(f, head, reg.start),
            (_, true) => reg.end,
            (_, false) => reg.start,
        };
        let new = if head == reg.start && !right { reg.start } else { new };
        let data = self.move_to(new);
        self.send_bytes(data);
        self.set_selection_lin(anchor.min(new), anchor.max(new));
        self.kbd_sel = Some((anchor, new, self.selection));
        true
    }

    /// macOS-style editing keys. Returns true if the key was handled.
    fn edit_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
        let m = self.mods;
        if m.control_key() {
            return false;
        }
        let (cmd, alt, shift) = (m.super_key(), m.alt_key(), m.shift_key());
        let at_prompt = self.prompt_frame().is_some();
        match &ev.logical_key {
            Key::Named(k @ (NamedKey::ArrowLeft | NamedKey::ArrowRight)) => {
                let right = *k == NamedKey::ArrowRight;
                if shift && at_prompt {
                    let unit = if cmd { 2 } else if alt { 1 } else { 0 };
                    return self.extend_selection(right, unit);
                }
                if !shift && at_prompt {
                    if let Some((s, e)) = self.editable_selection() {
                        // Collapse the selection to the side of the arrow, like a text field.
                        let data = self.move_to(if right { e } else { s });
                        self.selection = None;
                        self.send_bytes(data);
                        self.redraw();
                        return true;
                    }
                }
                let data: &[u8] = match (cmd, alt, right) {
                    (true, _, false) => b"\x01", // beginning of line
                    (true, _, true) => b"\x05",  // end of line
                    (false, true, false) => b"\x1bb", // word back
                    (false, true, true) => b"\x1bf",  // word forward
                    _ => return false,
                };
                self.selection = None;
                self.expected_cursor = None;
                self.send_bytes(data.to_vec());
                self.redraw();
                true
            }
            Key::Named(NamedKey::Backspace | NamedKey::Delete) => {
                if let Some(data) = self.delete_selection_bytes() {
                    self.send_bytes(data);
                    self.redraw();
                    return true;
                }
                let fwd = matches!(ev.logical_key, Key::Named(NamedKey::Delete));
                let data: &[u8] = match (cmd, alt, fwd) {
                    (true, _, false) => b"\x15",     // kill to line start
                    (true, _, true) => b"\x0b",      // kill to line end
                    (false, true, false) => b"\x1b\x7f", // delete word back
                    (false, true, true) => b"\x1bd",  // delete word forward
                    _ => return false,
                };
                self.selection = None;
                self.expected_cursor = None;
                self.send_bytes(data.to_vec());
                true
            }
            _ if cmd => {
                let Key::Character(c) = ev.key_without_modifiers() else { return false };
                match c.to_lowercase().as_str() {
                    "a" => {
                        match self.region().filter(|r| r.exact && r.end > r.start) {
                            Some(r) => {
                                self.set_selection_lin(r.start, r.end);
                                self.kbd_sel = None;
                            }
                            None => {
                                // Everything: the scrollback and the screen.
                                if let Some(f) = &self.frame {
                                    let bottom = self.sel_base() + f.rows as i64 - 1;
                                    self.selection = Some(((0, 0), (f.cols - 1, bottom)));
                                    self.redraw();
                                }
                            }
                        }
                        true
                    }
                    "x" => {
                        self.copy_selection();
                        if let Some(data) = self.delete_selection_bytes() {
                            self.send_bytes(data);
                        }
                        self.redraw();
                        true
                    }
                    _ => false,
                }
            }
            _ => {
                // Typing over a selected part of the command replaces it.
                let Some(text) = ev.text.as_ref().filter(|t| t.chars().all(|c| !c.is_control())) else {
                    return false;
                };
                let meta = alt && self.cfg.window.option_as_alt && !input::option_types_symbol(ev, m);
                if meta || self.editable_selection().is_none() {
                    return false;
                }
                let text = text.to_string();
                self.type_text(&text);
                self.redraw();
                true
            }
        }
    }

    // -------------------------------------------------------------- selection

    /// Scrollback line of the view's first row.
    fn sel_base(&self) -> i64 {
        self.frame.as_ref().map(|f| f.history as i64 - f.display_offset as i64).unwrap_or(0)
    }

    /// A cell of the view in scrollback coordinates.
    fn to_abs(&self, c: (u16, u16)) -> (u16, i64) {
        (c.0, self.sel_base() + c.1 as i64)
    }

    /// The selection, start first, in scrollback coordinates.
    fn sel_abs_range(&self) -> Option<Sel> {
        let (a, b) = self.selection?;
        let key = |p: (u16, i64)| (p.1, p.0);
        Some(if key(a) <= key(b) { (a, b) } else { (b, a) })
    }

    /// The part of the selection in view, in view cells (None: none of it).
    fn sel_range(&self) -> Option<((u16, u16), (u16, u16))> {
        let (s, e) = self.sel_abs_range()?;
        let f = self.frame.as_ref()?;
        let base = self.sel_base();
        let (rows, cols) = (f.rows as i64, f.cols);
        let (sr, er) = (s.1 - base, e.1 - base);
        if er < 0 || sr >= rows {
            return None;
        }
        let s = if sr < 0 { (0, 0) } else { (s.0, sr as u16) };
        let e = if er >= rows { (cols - 1, (rows - 1) as u16) } else { (e.0, er as u16) };
        Some((s, e))
    }

    /// The view cell a selection being dragged reaches: the pointer's, or
    /// the nearest on the terminal's edge when it is outside.
    fn sel_cell_at(&self, (x, y): (f32, f32)) -> Option<(u16, u16)> {
        let l = self.layout()?;
        let (cw, ch) = self.r.as_ref()?.cell(FontArea::Terminal);
        let right = l.grid_x + l.cols as f32 * cw - 1.0;
        let bottom = l.grid_y + l.rows as f32 * ch - 1.0;
        let x = x.clamp(l.grid_x, right.max(l.grid_x)).min(l.right - 1.0);
        let y = y.clamp(l.grid_y, bottom.max(l.grid_y)).min(l.term.y + l.term.h - 1.0);
        self.cell_at(x, y)
    }

    /// Dragging a selection above or below the terminal scrolls it (a line
    /// per move, at most every 40 ms), so it can grow past the screen.
    fn selection_autoscroll(&mut self) {
        let (Some(l), Some(tab), Some(f)) = (self.layout(), self.active_tab(), self.frame.as_ref()) else { return };
        if f.mode & mode::ALT_SCREEN != 0 || self.sel_autoscroll.is_some_and(|t| t.elapsed() < Duration::from_millis(40)) {
            return;
        }
        let ch = self.r.as_ref().map(|r| r.cell(FontArea::Terminal).1).unwrap_or(16.0);
        let y = self.mouse.1;
        let bottom = l.grid_y + f.rows as f32 * ch;
        let delta = if y < l.grid_y && f.display_offset < f.history {
            1
        } else if y > bottom && f.display_offset > 0 {
            -1
        } else {
            return;
        };
        self.sel_autoscroll = Some(Instant::now());
        self.send(ClientMsg::Scroll { tab, delta });
    }

    /// The whole selection is in view.
    fn sel_in_view(&self) -> bool {
        let (Some((s, e)), Some(f)) = (self.sel_abs_range(), self.frame.as_ref()) else { return false };
        let base = self.sel_base();
        s.1 >= base && e.1 < base + f.rows as i64
    }

    fn is_selected(&self, range: Option<((u16, u16), (u16, u16))>, col: u16, row: u16) -> bool {
        let Some((s, e)) = range else { return false };
        let p = (row, col);
        p >= (s.1, s.0) && p <= (e.1, e.0)
    }

    fn selection_text(&self) -> Option<String> {
        let (s, e) = self.sel_range()?;
        let f = self.frame.as_ref()?;
        let mut out = String::new();
        for row in s.1..=e.1.min(f.rows.saturating_sub(1)) {
            let c0 = if row == s.1 { s.0 } else { 0 };
            let c1 = if row == e.1 { e.0 } else { f.cols - 1 };
            let mut line = String::new();
            for col in c0..=c1.min(f.cols - 1) {
                let cell = &f.cells[row as usize * f.cols as usize + col as usize];
                if cell.flags & flags::WIDE_SPACER != 0 {
                    continue;
                }
                line.push(cell.c);
                if let Some(x) = &cell.extra {
                    line.push_str(x);
                }
            }
            out.push_str(line.trim_end());
            if row != e.1 {
                out.push('\n');
            }
        }
        Some(out)
    }

    fn cell_at(&self, x: f32, y: f32) -> Option<(u16, u16)> {
        let l = self.layout()?;
        let r = self.r.as_ref()?;
        if !l.term.contains(x, y) || (l.editor.is_some() && y < l.grid_y - 2.0) {
            return None;
        }
        let (cw, ch) = r.cell(FontArea::Terminal);
        let col = ((x - l.grid_x) / cw).floor().clamp(0.0, (l.cols - 1) as f32) as u16;
        let row = if self.row_ys.is_empty() {
            ((y - l.grid_y) / ch).floor().clamp(0.0, (l.rows - 1) as f32) as u16
        } else {
            // Last row starting at or above y (a click in a gap selects the row above it).
            self.row_ys.iter().rposition(|&ry| ry <= y).unwrap_or(0).min(l.rows as usize - 1) as u16
        };
        Some((col, row))
    }

    // ------------------------------------------------------------------ mouse

    fn mouse_select(&mut self, cell: (u16, u16), count: u8) {
        let Some(f) = self.frame.as_ref() else { return };
        let l = edit::lin(f, cell);
        match count {
            2 => {
                let (s, e) = edit::word_at(f, l);
                self.selecting = false;
                self.set_selection_lin(s, e);
            }
            3 => {
                // The whole command when clicking on it, otherwise the whole row.
                self.selecting = false;
                let reg = self.region().filter(|r| r.exact && r.end > r.start);
                let f = self.frame.as_ref().unwrap();
                let cols = f.cols as usize;
                match reg {
                    Some(r) if l / cols >= r.start / cols && l / cols <= r.end.saturating_sub(1) / cols => {
                        self.set_selection_lin(r.start, r.end)
                    }
                    _ => {
                        let row = l / cols * cols;
                        self.set_selection_lin(row, row + cols);
                    }
                }
            }
            _ => {
                self.selecting = true;
                if self.mods.shift_key() {
                    // Shift+click extends the selection (or selects from the cursor).
                    let anchor = match self.selection {
                        Some((a, _)) => Some(a),
                        None => self.prompt_frame().map(|f| self.to_abs(f.cursor)),
                    };
                    if let Some(a) = anchor {
                        self.selection = Some((a, self.to_abs(cell)));
                        return;
                    }
                }
                let c = self.to_abs(cell);
                self.selection = Some((c, c));
            }
        }
    }

    /// Move the shell's cursor to the clicked cell when it is on the command line.
    fn click_to_move(&mut self, cell: (u16, u16)) {
        let Some(reg) = self.region() else { return };
        let f = self.frame.as_ref().unwrap();
        let cols = f.cols as usize;
        let l = edit::lin(f, cell);
        let (first_row, last_row) = (reg.start / cols, reg.end.max(reg.start + 1).saturating_sub(1) / cols);
        if l / cols < first_row || l / cols > last_row {
            return;
        }
        let target = l.clamp(reg.start, reg.end);
        let data = self.move_to(target);
        self.send_bytes(data);
    }

    /// The tab's terminal modes, but mouse reporting is left out while the
    /// shell reads a command: a program stopped with Ctrl-C (■) can leave it
    /// on, and the shell has no use for it (clicks would print garbage and
    /// nothing could be selected).
    fn mouse_mode(&self) -> u32 {
        let Some(f) = self.frame.as_ref() else { return 0 };
        if f.edit.is_some() && f.mode & mode::ALT_SCREEN == 0 { f.mode & !mode::MOUSE_ANY } else { f.mode }
    }

    fn report_mouse(&mut self, button: u8, cell: (u16, u16), pressed: bool) {
        let Some(tab) = self.active_tab() else { return };
        let m = self.mouse_mode();
        let mut b = button;
        if self.mods.shift_key() {
            b += 4;
        }
        if self.mods.alt_key() {
            b += 8;
        }
        if self.mods.control_key() {
            b += 16;
        }
        let (x, y) = (cell.0 as u32 + 1, cell.1 as u32 + 1);
        let data = if m & mode::SGR_MOUSE != 0 {
            format!("\x1b[<{b};{x};{y}{}", if pressed { 'M' } else { 'm' }).into_bytes()
        } else {
            let b = if pressed { b } else { 3 };
            if x > 222 || y > 222 {
                return;
            }
            vec![0x1b, b'[', b'M', 32 + b, 32 + x as u8, 32 + y as u8]
        };
        self.send(ClientMsg::Input { tab, data });
    }

    /// Pointer shape for what is under the mouse: I-beam over text, a hand
    /// over things to click, resize arrows over the editor/terminal divider.
    fn update_cursor_icon(&mut self) {
        use winit::window::CursorIcon;
        let (x, y) = self.mouse;
        let l = self.layout();
        let over_divider = l.as_ref().and_then(|l| l.divider).is_some_and(|d| d.contains(x, y));
        let hidden = l.as_ref().is_some_and(|l| l.term_hidden);
        let pane_div = self.over_pane_divider(x, y);
        let icon = if over_divider && hidden {
            CursorIcon::Pointer
        } else if let Some(vertical) = pane_div {
            if vertical { CursorIcon::ColResize } else { CursorIcon::RowResize }
        } else if self.split_drag || over_divider {
            CursorIcon::RowResize
        } else if self.sidebar_drag
            || (self.menu.is_none() && l.as_ref().and_then(|l| self.sidebar_edge(l)).is_some_and(|e| e.contains(x, y)))
        {
            CursorIcon::ColResize
        } else if self.editor_selecting || self.selecting {
            CursorIcon::Text
        } else if let Some(h) = self.sidebar_hit(x, y) {
            match h {
                Hit::Find(0 | 1) | Hit::Log(logs::LogHit::Search) | Hit::TermFind(termfind::TF_FIELD) => CursorIcon::Text,
                Hit::Docker(dockerview::DockHit::Filter | dockerview::DockHit::Cmd) => CursorIcon::Text,
                Hit::Db(dbview::DbHit::Filter | dbview::DbHit::Search | dbview::DbHit::Where | dbview::DbHit::FormField(_) | dbview::DbHit::Area) => CursorIcon::Text,
                Hit::Divider => CursorIcon::RowResize,
                Hit::MenuDismiss | Hit::FilesArea => CursorIcon::Default,
                Hit::TreeEditField => CursorIcon::Text,
                _ => CursorIcon::Pointer,
            }
        } else if self.editor_geom.is_some_and(|g| g.text.contains(x, y)) && !self.files.is_empty() {
            let ed_cw = self.r.as_ref().map(|r| r.cell(FontArea::Editor).0).unwrap_or(8.0);
            let in_gutter = self.editor_geom.is_some_and(|g| x < g.x0 - ed_cw * 0.5);
            if self.review_index().is_some() {
                CursorIcon::Default
            } else if in_gutter {
                CursorIcon::Pointer // a click sets / removes a breakpoint
            } else if self.mods.super_key() {
                CursorIcon::Pointer // ⌘-click: go to definition (⌘⇧: find usages)
            } else {
                CursorIcon::Text
            }
        } else if self.cell_at(x, y).is_some() && self.term_link_under_mouse().is_some() {
            CursorIcon::Pointer // ⌘-click opens the link
        } else if self.cell_at(x, y).is_some() {
            // Programs that take the mouse (vim, htop…) get the arrow.
            let reporting = self.mouse_mode() & mode::MOUSE_ANY != 0 && !self.mods.shift_key();
            if reporting { CursorIcon::Default } else { CursorIcon::Text }
        } else {
            CursorIcon::Default
        };
        if icon != self.cursor_icon {
            self.cursor_icon = icon;
            if let Some(w) = &self.window {
                w.set_cursor(icon);
            }
        }
    }

    /// Dock icon from `window.icon` (unknown names fall back to the default).
    fn apply_icon(&mut self) {
        let want = self.cfg.window.icon.clone();
        let name = match crate::icon::normalize(&want) {
            Some(n) => n,
            None => {
                self.toast(format!("unknown icon \"{want}\"; using {} (see `wicterm icon`)", crate::icon::DEFAULT));
                crate::icon::DEFAULT.to_string()
            }
        };
        if !crate::icon::set_dock_icon(&name) {
            log::warn!("could not set the Dock icon {name}");
        }
    }

    fn sidebar_hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| h.clone())
    }

    fn click_hit(&mut self, hit: Hit) {
        let double = self
            .last_click
            .as_ref()
            .is_some_and(|(t, h)| *h == hit && t.elapsed() < Duration::from_millis(400));
        self.last_click = Some((Instant::now(), hit.clone()));
        self.click_double = double;
        match hit {
            Hit::Tab(t) => self.send(ClientMsg::SelectTab { tab: t }),
            Hit::Subagent(id) => self.open_subagent(&id),
            Hit::SubagentClose(id) => {
                self.subagents_dismissed.insert(id);
                subagents::save_dismissed(&self.subagents_dismissed);
                self.redraw();
            }
            Hit::CloseTab(t) => self.send(ClientMsg::CloseTab { tab: t }),
            Hit::FilesHeader => {
                if let Some(root) = self.tree.root.clone() {
                    if double {
                        let _ = std::process::Command::new("open").arg(&root).spawn();
                    }
                }
            }
            Hit::Symbol(i) => self.outline_jump(i),
            Hit::Usage(h) => self.usages_click(h),
            Hit::Make(h) => self.make_click(h),
            Hit::Debug(h) => self.debug_click(h),
            Hit::Dir(p) => {
                // First click toggles; a double click undoes that toggle and cds into it.
                self.tree.toggle(&p);
                if double {
                    self.type_text(&format!("cd {}\r", shell_quote(&p)));
                }
            }
            Hit::File(p) => {
                // Click opens the file in the editor; ⌘-click types its path in the terminal.
                if self.mods.super_key() {
                    self.type_text(&format!("{} ", shell_quote(&p)));
                } else if !double {
                    self.open_file(&p);
                }
            }
            Hit::FileTab(i) => {
                self.active_file = i.min(self.files.len().saturating_sub(1));
                self.focus_editor = true;
                self.close_completion();
                self.redraw();
            }
            Hit::FileTabClose(i) => self.close_file(i),
            Hit::Find(c) => self.click_find(c),
            Hit::TermFind(c) => self.click_term_find(c),
            Hit::Review(c) => self.review_decide(c == agent::R_ACCEPT),
            Hit::Git(h) => self.git_click(h, double),
            Hit::Pr(h) => self.pr_click(h),
            Hit::Log(h) => self.logs_click(h),
            Hit::Test(h) => self.tests_click(h, double),
            Hit::Docker(h) => self.docker_click(h),
            Hit::Db(h) => self.db_click(h),
            Hit::Update => self.start_update(),
            Hit::RunDlg(h) => self.run_dialog_click(h),
            Hit::Action(a) => self.pending_action = Some(a.into()),
            Hit::MdLink(url) => self.md_open_link(&url),
            Hit::MdScrollbar => {
                let y = self.mouse.1;
                if let Some(p) = self.files.get_mut(self.active_file).and_then(|e| e.preview.as_mut()) {
                    p.bar_press(y);
                }
                self.redraw();
            }
            Hit::MdDetails(id) => {
                if let Some(p) = self.files.get_mut(self.active_file).and_then(|e| e.preview.as_mut()) {
                    p.toggle_details(id);
                }
                self.redraw();
            }
            Hit::Divider => {}
            Hit::CompletionItem(i) => self.click_completion(i),
            Hit::Quick(i) => self.quick_open_selected(Some(i)),
            Hit::Panel(p) if self.sidebar_rail => {
                // From the rail: unfold the sidebar on that panel.
                self.sidebar_rail = false;
                self.show_files = true;
                self.panel = p;
                self.git_tick(true);
                self.sync_size(false);
            }
            Hit::Panel(p) => self.toggle_panel(p),
            Hit::Settings => self.open_config(),
            Hit::SessionToggle(id) => {
                if !self.collapsed.remove(&id) {
                    self.collapsed.insert(id);
                }
                self.redraw();
            }
            Hit::SessionNewTab(id) => {
                if self.session.as_ref().map(|s| s.id) != Some(id) {
                    self.send(ClientMsg::Attach { session: id });
                }
                self.collapsed.remove(&id);
                self.send(ClientMsg::NewTab { cwd: None });
            }
            Hit::RemoteTab(sid, tab) => {
                // Make it the session's active tab, then switch to the session.
                self.send(ClientMsg::SelectTab { tab });
                self.send(ClientMsg::Attach { session: sid });
            }
            Hit::MenuDismiss => {
                self.menu = None;
                self.redraw();
            }
            Hit::FilesArea | Hit::TreeEditField => {}
            Hit::MenuItem(MenuAction::Sub(i)) => {
                if let Some(m) = &mut self.menu {
                    m.open_sub = Some(i);
                }
                self.redraw();
            }
            Hit::MenuItem(MenuAction::Header) => {}
            Hit::MenuItem(a) => {
                self.menu = None;
                match a {
                    MenuAction::File(op) => self.file_action(op),
                    MenuAction::OpenWith(i) => self.file_open_with(i),
                    MenuAction::Sub(_) => {}
                    MenuAction::RenameSession(id) => {
                        let name = self.group_name(id).unwrap_or_default();
                        self.collapsed.remove(&id);
                        self.renaming = Some((id, TextField::selected(&name)));
                    }
                    MenuAction::NewTab(id) => self.click_hit(Hit::SessionNewTab(id)),
                    MenuAction::CloseSession(id) => {
                        self.send(ClientMsg::KillSession { session: id });
                        self.send(ClientMsg::ListSessions);
                    }
                    MenuAction::CloseTab(t) => self.send(ClientMsg::CloseTab { tab: t }),
                    MenuAction::Pr(op) => self.pr_menu(op),
                    MenuAction::Header => {}
                    MenuAction::Run(p) => self.run_pick(p),
                    MenuAction::Logs(op) => self.logs_click(if op == 0 { logs::LogHit::CopyRaw } else { logs::LogHit::CopyJson }),
                    MenuAction::Docker(i) => self.docker_menu_pick(i),
                    MenuAction::Act(a) => self.pending_action = Some(a.to_string()),
                    MenuAction::Edit(c) => self.editor_command(c),
                    MenuAction::Git(op) if op >= 10 => {
                        let Some(i) = self.git.wt_menu.take() else { return };
                        let Some(path) = self.git.worktrees.get(i).map(|w| w.path.clone()) else { return };
                        match op {
                            10 => self.worktree_open(i),
                            11 => {
                                filemenu::reveal(&path);
                            }
                            12 => {
                                let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(path.to_string_lossy().into_owned()));
                                self.toast("path copied");
                            }
                            _ => self.worktree_remove(i),
                        }
                    }
                    MenuAction::Git(op) => {
                        if let Some(rel) = self.git.menu_target.take() {
                            match op {
                                0 => self.git_click(git::GitHit::File(rel), false),
                                1 => self.git_click(git::GitHit::File(rel), true),
                                2 => {
                                    self.git_rollback(&rel);
                                }
                                _ => {
                                    let full = self.git.repo.as_ref().map(|r| r.join(&rel)).unwrap_or_else(|| rel.into());
                                    let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(full.to_string_lossy().into_owned()));
                                    self.toast("path copied");
                                }
                            }
                        }
                    }
                }
                self.redraw();
            }
            Hit::NewSession => {
                let cwd = self.active_cwd();
                self.send(ClientMsg::CreateSession { name: None, cwd, attach: true });
            }
            Hit::Block(id) => {
                let cmd = self
                    .active_tab()
                    .and_then(|t| self.blocks.get(&t))
                    .and_then(|v| v.iter().find(|b| b.id == id))
                    .map(|b| b.command.clone());
                if double {
                    if let Some(c) = cmd {
                        self.type_text(&c);
                    }
                } else if let Some(t) = self.active_tab() {
                    self.send(ClientMsg::ScrollToBlock { tab: t, block: id });
                }
            }
            Hit::HistItem(i) => {
                let cmd = self.hist.as_ref().and_then(|h| h.filtered().get(i).map(|e| e.command.clone()));
                self.hist = None;
                if let Some(c) = cmd {
                    self.type_text(&c);
                }
            }
            Hit::Overlay(i) => {
                let id = self.overlay.as_ref().and_then(|o| o.sessions.get(i)).map(|s| s.id);
                if let Some(id) = id {
                    self.overlay = None;
                    self.send(ClientMsg::Attach { session: id });
                }
            }
        }
        self.redraw();
    }

    // ---------------------------------------------------------------- server

    fn on_server(&mut self, msg: ServerMsg, el: &ActiveEventLoop) {
        match msg {
            ServerMsg::Attached(info) => {
                self.frame = None;
                self.selection = None;
                self.panes = Default::default();
                let (id, name) = (info.id, info.name.clone());
                let old = self.session.as_ref().map(|s| s.id);
                self.session = Some(info);
                self.switch_usages_session(old, id);
                self.switch_editor_session(id, &name);
                self.on_session_changed();
                self.sync_size(true);
                self.last_sessions_req = Instant::now();
                self.send(ClientMsg::ListSessions);
            }
            ServerMsg::SessionUpdate(info) => {
                if self.session.as_ref().is_some_and(|s| s.id == info.id) {
                    let split_before = self.pane_group().is_some();
                    self.session = Some(info);
                    self.pane_focus_changed();
                    // Focus moved into or out of a split: the grid changed.
                    if split_before != self.pane_group().is_some() {
                        self.redraw();
                    }
                    self.on_session_changed();
                    self.run_session_update();
                }
            }
            ServerMsg::SessionClosed { session } => {
                if self.session.as_ref().is_some_and(|s| s.id == session) {
                    self.session = None;
                    self.frame = None;
                    if self.after_list != AfterList::Switch {
                        self.after_list = AfterList::SwitchOrExit;
                    }
                    self.send(ClientMsg::ListSessions);
                }
            }
            ServerMsg::Sessions(list) => {
                self.sessions_cache = list.clone();
                if self.after_list != AfterList::Nothing && self.session.is_none() {
                    let exit_if_empty = self.after_list == AfterList::SwitchOrExit;
                    self.after_list = AfterList::Nothing;
                    match list.first() {
                        Some(s) => self.send(ClientMsg::Attach { session: s.id }),
                        // Last shell of the last session exited: close the window like any terminal.
                        None if exit_if_empty => el.exit(),
                        None => self.send(ClientMsg::CreateSession {
                            name: Some("main".into()),
                            cwd: None,
                            attach: true,
                        }),
                    }
                }
                if let Some(ov) = &mut self.overlay {
                    ov.sel = ov.sel.min(list.len().saturating_sub(1));
                    ov.sessions = list;
                }
            }
            ServerMsg::Frame(f) => {
                if Some(f.tab) == self.active_tab() {
                    // The selection is in scrollback lines: scrolling keeps it.
                    if self.frame.as_ref().is_some_and(|old| old.tab != f.tab) {
                        self.selection = None;
                        // The pane that had the focus keeps its last frame.
                        if let Some(old) = self.frame.take() {
                            self.pane_frame(old);
                        }
                        self.panes.frames.remove(&f.tab);
                    }
                    let scrolled = self.frame.as_ref().is_some_and(|old| old.display_offset != f.display_offset);
                    if self.expected_cursor.is_some_and(|(want, _)| edit::cursor(&f) == want) {
                        self.expected_cursor = None;
                    }
                    // Its extra, if any, comes right after it.
                    self.frame_extra = None;
                    if self.frame.as_ref().is_none_or(|old| old.cursor != f.cursor || old.tab != f.tab) {
                        self.blink_from = Instant::now();
                    }
                    self.frame = Some(f);
                    // Dragging a selection with the wheel turning: it follows
                    // the text now under the pointer.
                    if scrolled
                        && self.selecting
                        && let (Some(c), Some((a, _))) = (self.sel_cell_at(self.mouse), self.selection)
                    {
                        self.selection = Some((a, self.to_abs(c)));
                    }
                    // The input method's window follows the caret (draw_preedit).
                } else {
                    // Another pane of the split, if it is on screen.
                    self.pane_frame(f);
                }
            }
            ServerMsg::Bell { tab } => {
                if Some(tab) == self.active_tab() {
                    self.bell_until = Some(Instant::now() + Duration::from_millis(120));
                }
            }
            ServerMsg::Blocks { tab, blocks } => {
                self.blocks.insert(tab, blocks);
            }
            ServerMsg::History(entries) => {
                if let Some(h) = &mut self.hist {
                    h.entries = entries;
                    h.loaded = true;
                    h.sel = 0;
                }
            }
            ServerMsg::SearchHits { tab, query, history, hits, more } => self.on_search_hits(tab, query, history, hits, more),
            // Turned into a Frame by the reader thread.
            ServerMsg::FrameDiff(_) => {}
            ServerMsg::Layout { session, groups } => self.on_layout(session, groups),
            ServerMsg::FrameExtra(x) => {
                self.daemon_has_search = true;
                if self.frame.as_ref().is_some_and(|f| f.tab == x.tab) {
                    self.frame_extra = Some(x);
                }
            }
            ServerMsg::SetClipboard(text) => {
                let n = text.lines().count().max(1);
                match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
                    Ok(()) => self.toast(format!("copied by the program ({n} line{})", if n == 1 { "" } else { "s" })),
                    Err(e) => self.toast(format!("clipboard: {e}")),
                }
            }
            ServerMsg::Clipboard(text) => {
                let n = text.lines().count();
                match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
                    Ok(()) => self.toast(format!("copied ({n} line{})", if n == 1 { "" } else { "s" })),
                    Err(e) => self.toast(format!("clipboard: {e}")),
                }
            }
            ServerMsg::Error(e) => self.toast(e),
            ServerMsg::Hello { .. } | ServerMsg::Ok | ServerMsg::TabCreated(_) | ServerMsg::LogLines { .. } => {}
        }
        self.redraw();
    }

    fn on_session_changed(&mut self) {
        self.project_update();
        self.logs_tick();
        self.tests_tick();
        if let (Some(w), Some(s)) = (&self.window, &self.session) {
            let title = s
                .tabs
                .iter()
                .find(|t| Some(t.id) == s.active_tab)
                .map(|t| format!("{} — {}", s.name, t.title))
                .unwrap_or_else(|| s.name.clone());
            w.set_title(&title);
        }
    }

    // ------------------------------------------------------------------- keys

    fn hist_key(&mut self, ev: &winit::event::KeyEvent) {
        let Some(h) = &mut self.hist else { return };
        let n = h.filtered().len();
        let mut insert = None;
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.hist = None;
                self.redraw();
                return;
            }
            Key::Named(NamedKey::ArrowDown) => h.sel = (h.sel + 1).min(n.saturating_sub(1)),
            Key::Named(NamedKey::ArrowUp) => h.sel = h.sel.saturating_sub(1),
            Key::Named(NamedKey::PageDown) => h.sel = (h.sel + 10).min(n.saturating_sub(1)),
            Key::Named(NamedKey::PageUp) => h.sel = h.sel.saturating_sub(10),
            Key::Named(NamedKey::Enter) => insert = h.filtered().get(h.sel).map(|e| e.command.clone()),
            _ => {} // editing keys are handled by the query field
        }
        if let Some(c) = insert {
            self.hist = None;
            self.type_text(&c);
        }
        self.redraw();
    }

    fn overlay_key(&mut self, ev: &winit::event::KeyEvent) {
        let current = self.session.as_ref().map(|c| c.id);
        let cwd = self.active_cwd();
        let Some(ov) = &mut self.overlay else { return };
        let mut out: Vec<ClientMsg> = Vec::new();
        let mut close = false;
        if let Some(field) = &mut ov.rename {
            match &ev.logical_key {
                Key::Named(NamedKey::Escape) => ov.rename = None,
                Key::Named(NamedKey::Enter) => {
                    let name = field.text().trim().to_string();
                    let id = ov.sessions.get(ov.sel).map(|s| s.id);
                    ov.rename = None;
                    if let (Some(id), false) = (id, name.is_empty()) {
                        out.push(ClientMsg::RenameSession { session: id, name });
                        out.push(ClientMsg::ListSessions);
                    }
                }
                _ => {} // editing keys are handled by the field
            }
        } else {
            let n = ov.sessions.len();
            match &ev.logical_key {
                Key::Named(NamedKey::Escape) => close = true,
                Key::Named(NamedKey::ArrowDown) => ov.sel = (ov.sel + 1).min(n.saturating_sub(1)),
                Key::Named(NamedKey::ArrowUp) => ov.sel = ov.sel.saturating_sub(1),
                Key::Named(NamedKey::Enter) => {
                    if let Some(s) = ov.sessions.get(ov.sel) {
                        out.push(ClientMsg::Attach { session: s.id });
                        close = true;
                    }
                }
                Key::Character(c) => match c.as_str() {
                    "j" => ov.sel = (ov.sel + 1).min(n.saturating_sub(1)),
                    "k" => ov.sel = ov.sel.saturating_sub(1),
                    "n" => {
                        out.push(ClientMsg::CreateSession { name: None, cwd, attach: true });
                        close = true;
                    }
                    "r" => {
                        if let Some(s) = ov.sessions.get(ov.sel) {
                            ov.rename = Some(TextField::selected(&s.name));
                        }
                    }
                    "x" | "d" => {
                        if let Some(s) = ov.sessions.get(ov.sel) {
                            if current == Some(s.id) {
                                self.after_list = AfterList::Switch;
                            }
                            out.push(ClientMsg::KillSession { session: s.id });
                            out.push(ClientMsg::ListSessions);
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        if close {
            self.overlay = None;
        }
        for m in out {
            self.send(m);
        }
        self.redraw();
    }

    // ------------------------------------------------------------------- draw

    fn color(&self, c: WColor, fg: bool, bold: bool) -> Rgba {
        let t = &self.theme;
        match c {
            WColor::Fg => t.fg,
            WColor::Bg => t.bg,
            WColor::Cursor => t.cursor,
            WColor::BrightFg => t.fg,
            WColor::Named(i) => {
                let i = i as usize;
                if fg && bold && i < 8 { t.ansi[i + 8] } else { t.ansi[i.min(15)] }
            }
            WColor::Dim(i) => {
                let base = if i >= 8 { t.fg } else { t.ansi[i as usize] };
                mix(base, t.bg, 0.33)
            }
            WColor::Indexed(i) => {
                let [r, g, b] = crate::daemon::xterm_256(i);
                [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
            }
            WColor::Rgb(r, g, b) => [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0],
        }
    }

    /// Where typed text goes now: a focused field's caret, the editor's or
    /// the terminal's.
    fn typing_spot(&mut self) -> Option<(f32, f32, usize)> {
        if let Some(f) = self.focused_field() {
            return f.caret_px();
        }
        if self.editor_focused() { self.ime_spots.1 } else { self.ime_spots.0 }
    }

    /// The input method's text being composed, underlined over where it
    /// will go; its candidate window is placed under it.
    fn draw_preedit(&mut self, r: &mut Renderer) {
        let spot = self.typing_spot();
        let Some((x, y, face)) = spot else { return };
        let prev = r.glyphs.cur;
        r.glyphs.select(face);
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        if spot != self.ime_area
            && let Some(w) = &self.window
        {
            w.set_ime_cursor_area(PhysicalPosition::new(x, y), PhysicalSize::new(cw, ch));
            self.ime_area = spot;
        }
        if let Some((text, caret)) = &self.preedit {
            self.draw_preedit_text(r, x, y, text, *caret);
        }
        r.glyphs.select(prev);
    }

    fn draw_preedit_text(&self, r: &mut Renderer, x: f32, y: f32, text: &str, caret: Option<usize>) {
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let cells = |s: &str| s.chars().map(|c| render::char_width(c).max(1)).sum::<usize>();
        let n = cells(text);
        let th = &self.theme;
        let line = (r.height as f32 / 800.0).max(1.0).round();
        r.rect(x, y, n as f32 * cw, ch, mix(th.bg, th.fg, 0.10));
        r.text(x, y, text, th.fg, false, n);
        r.rect(x, y + ch - line, n as f32 * cw, line, th.accent);
        if let Some(c) = caret.filter(|c| *c < text.len() && text.is_char_boundary(*c)) {
            let cx = x + cells(&text[..c]) as f32 * cw;
            r.rect(cx, y + ch * 0.1, (cw * 0.12).max(1.5).round(), ch * 0.8, th.cursor);
        }
    }

    fn draw(&mut self) {
        let Some(l) = self.layout() else { return };
        let mut r = self.r.take().unwrap();
        self.hits.clear();
        // Set again by the sidebar panel if one is drawn: a hidden sidebar
        // must not keep catching the wheel over the terminal.
        self.files_rect = Rect::default();
        r.layer = Layer::Base;
        r.set_ui_font(self.style.proportional);
        self.ime_spots = (None, None);

        self.draw_terminal(&mut r, &l);
        self.draw_editor(&mut r, &l);
        self.draw_review(&mut r, &l);
        // While the context menu is open, nothing under it reacts to hover.
        let mouse = self.mouse;
        if self.menu.is_some() {
            self.mouse = (-1e6, -1e6);
        }
        if let Some(sb) = l.sidebar {
            self.draw_sidebar(&mut r, &l, sb);
        }
        self.mouse = mouse;
        self.draw_titlebar(&mut r, &l);

        r.layer = Layer::Overlay;
        // Above the terminal's text (base text is drawn after base rects).
        self.draw_pr_view(&mut r, &l);
        if self.tfind.is_some() && !self.db.open && !self.dock.open {
            self.draw_term_find(&mut r, &l);
        }
        if self.overlay.is_some() {
            self.draw_overlay(&mut r, &l);
        }
        if self.hist.is_some() {
            self.draw_hist(&mut r, &l);
        }
        self.draw_completion(&mut r, &l);
        self.draw_hover(&mut r, &l);
        self.draw_quick(&mut r, &l);
        self.draw_run_dialog(&mut r, &l);
        self.draw_status(&mut r, &l);
        self.draw_menu(&mut r, &l);
        self.draw_preedit(&mut r);
        if self.bell_until.is_some_and(|t| Instant::now() < t) {
            // Visual bell: tint the whole window briefly.
            r.rect(0.0, 0.0, r.width as f32, r.height as f32, with_alpha(self.theme.fg, 0.07));
        }
        r.render(self.theme.bg);
        if r.glyphs.reset {
            r.glyphs.reset = false;
            self.redraw();
        }
        self.r = Some(r);
        self.update_cursor_icon();
        self.place_traffic_lights();
    }

    fn draw_terminal(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(FontArea::Terminal);
        if l.term_hidden {
            self.row_ys.clear();
            return;
        }
        if self.db.open {
            self.row_ys.clear();
            self.draw_db(r, l);
            return;
        }
        if self.dock.open {
            self.row_ys.clear();
            self.draw_docker(r, l);
            return;
        }
        if self.tests_visible() {
            self.row_ys.clear();
            self.draw_tests(r, l);
            return;
        }
        if self.logs_visible() {
            self.row_ys.clear();
            self.draw_logs(r, l);
            return;
        }
        self.draw_other_panes(r, l);
        self.draw_frame(r, l);
    }

    /// `self.frame` on the grid of `l` (the focused pane, or another pane
    /// while `panes.inactive`).
    fn draw_frame(&mut self, r: &mut Renderer, l: &Layout) {
        let inactive = self.panes.inactive;
        // Before taking the frame: the selection's range is measured on it.
        let sel = if inactive { None } else { self.sel_range() };
        let Some(f) = self.frame.take() else { return };
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let cols = f.cols.min(l.cols);
        let rows = f.rows.min(l.rows);
        let (cx, cy) = f.cursor;
        let blink_on = self.cursor_blink_on() || inactive;
        if !inactive {
            self.blink_shown = blink_on;
        }
        let focused = self.focused && !inactive;
        let cursor_visible = f.cursor_shape != proto::CursorShape::Hidden && blink_on;
        let line = l.scale.round().max(1.0);
        let mut text = String::new();
        let ys = self.row_positions(&f, l, ch, rows);
        // Find in the terminal: its matches on these rows.
        let marks = self.term_find_marks(&f);
        let mark_at = |col: u16, row: u16| marks.iter().find(|m| m.0 == row && col >= m.1 && col <= m.2).map(|m| m.3);
        let (match_bg, cur_bg) = (self.theme.ansi[3], self.theme.ansi[3]);
        let max_y = r.height as f32;
        let visible = |y: f32| y >= l.grid_y - 0.5 && y + ch <= max_y;

        for row in 0..rows {
            let y = ys[row as usize];
            if !visible(y) {
                continue;
            }
            for col in 0..cols {
                let cell = &f.cells[row as usize * f.cols as usize + col as usize];
                if cell.flags & flags::WIDE_SPACER != 0 {
                    continue;
                }
                let x = l.grid_x + col as f32 * cw;
                let wide = if cell.flags & flags::WIDE != 0 { 2.0 } else { 1.0 };
                let bold = cell.flags & flags::BOLD != 0;
                let mut fg = self.color(cell.fg, true, bold);
                let mut bg = self.color(cell.bg, false, false);
                if cell.flags & flags::INVERSE != 0 {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.flags & flags::DIM != 0 {
                    fg = mix(fg, bg, 0.4);
                }
                match mark_at(col, row) {
                    Some(true) => {
                        bg = cur_bg;
                        fg = self.theme.bg;
                    }
                    Some(false) => bg = mix(bg, match_bg, 0.35),
                    None => {}
                }
                if self.is_selected(sel, col, row) {
                    bg = self.theme.selection;
                }
                let is_cursor = cursor_visible && col == cx && row == cy;
                if is_cursor && focused && f.cursor_shape == proto::CursorShape::Block {
                    bg = self.theme.cursor;
                    fg = self.theme.bg;
                }
                if bg != self.theme.bg {
                    r.rect(x, y, cw * wide, ch, bg);
                }
                if cell.flags & flags::HIDDEN == 0 && (cell.c != ' ' || cell.extra.is_some()) {
                    text.clear();
                    text.push(cell.c);
                    if let Some(e) = &cell.extra {
                        text.push_str(e);
                    }
                    r.cell_glyph(x, y, &text, bold, cell.flags & flags::ITALIC != 0, fg);
                }
                if cell.flags & flags::UNDERLINE != 0 {
                    r.rect_top(x, y + r.glyphs.baseline + 2.0 * line, cw * wide, line, fg);
                }
                if cell.flags & flags::STRIKE != 0 {
                    r.rect_top(x, y + ch * 0.5, cw * wide, line, fg);
                }
            }
        }

        self.draw_blocks(r, l, &f, rows, &ys);
        if !inactive && cx < cols && cy < rows && visible(ys[cy as usize]) {
            self.ime_spots.0 = Some((l.grid_x + cx as f32 * cw, ys[cy as usize], r.glyphs.cur));
        }

        // Cursor shapes other than a focused block.
        if cursor_visible && cx < cols && cy < rows && visible(ys[cy as usize]) {
            let x = l.grid_x + cx as f32 * cw;
            let y = ys[cy as usize];
            let c = self.theme.cursor;
            let t = (2.0 * l.scale).round();
            if !focused {
                r.rect_top(x, y, cw, line, c);
                r.rect_top(x, y + ch - line, cw, line, c);
                r.rect_top(x, y, line, ch, c);
                r.rect_top(x + cw - line, y, line, ch, c);
            } else {
                match f.cursor_shape {
                    proto::CursorShape::Beam => r.rect_top(x, y, t, ch, c),
                    proto::CursorShape::Underline => r.rect_top(x, y + ch - t, cw, t, c),
                    _ => {}
                }
            }
        }

        // Scrollback indicator.
        if f.display_offset > 0 {
            let label = format!(" ↑ {}/{} ", f.display_offset, f.history);
            let n = label.chars().count() as f32;
            let x = l.right - (n + 1.0) * cw;
            let y = l.grid_y;
            r.rect_top(x, y, n * cw, ch, self.theme.accent);
            r.text(x, y, &label, self.theme.bg, true, label.len());
        }
        self.row_ys = ys;
        self.frame = Some(f);
        if inactive {
            return;
        }
        // ⌘ over a link: underlined, as it opens on click.
        if let Some((_, cells)) = self.term_link_under_mouse() {
            for (c, rw) in cells {
                if let Some(&y) = self.row_ys.get(rw as usize) {
                    r.rect_top(l.grid_x + c as f32 * cw, y + r.glyphs.baseline + 2.0 * line, cw, line, self.theme.accent);
                }
            }
        }
        self.draw_logs_pill(r, l);
        self.draw_tests_pill(r, l);
    }

    /// Row y positions: every row after a finished command's last line is pushed
    /// down by the block spacing. If that overflows the window, the view is shifted
    /// up so the content's last line (and the prompt) stay visible.
    fn row_positions(&self, f: &Frame, l: &Layout, ch: f32, rows: u16) -> Vec<f32> {
        // Split panes: rows stay on the grid (no room to push them down).
        let gap = if self.pane_group().is_some() { 0.0 } else { (self.cfg.terminal.block_spacing.clamp(0.0, 4.0) * ch).round() };
        let mut ys = Vec::with_capacity(rows as usize);
        let mut acc = 0.0;
        for row in 0..rows {
            ys.push(l.grid_y + row as f32 * ch + acc);
            if gap > 0.0 && f.marks.iter().any(|m| m.end && m.row == row) {
                acc += gap;
            }
        }
        if acc == 0.0 {
            return ys;
        }
        let last_text = (0..rows)
            .rev()
            .find(|&row| {
                let start = row as usize * f.cols as usize;
                f.cells[start..start + f.cols as usize].iter().any(|c| c.c != ' ' || c.bg != WColor::Bg)
            })
            .unwrap_or(0);
        let last = last_text.max(f.cursor.1).min(rows - 1) as usize;
        let bottom = l.term.h - self.cfg.window.padding * l.scale;
        let overflow = ys[last] + ch - bottom;
        if overflow > 0.0 {
            for y in &mut ys {
                *y -= overflow;
            }
        }
        ys
    }

    fn draw_titlebar(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(FontArea::Ui);
        if self.file_tabs_in_titlebar() {
            self.draw_tab_strip(r, l);
            return;
        }
        if self.style.status_bar_title {
            self.draw_titlebar_status(r, l);
            return;
        }
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let Some(s) = &self.session else { return };
        let title = s
            .tabs
            .iter()
            .find(|t| Some(t.id) == s.active_tab)
            .map(|t| t.title.clone())
            .unwrap_or_default();
        let max = ((l.term.w / cw) as usize).saturating_sub(16);
        let n = title.chars().map(char_width).sum::<usize>().min(max);
        let x = l.term.x + (l.term.w - n as f32 * cw) / 2.0;
        let y = ((l.top - ch) / 2.0).max(0.0);
        r.text(x, y, &title, self.theme.sb_muted, false, max);
    }

    /// Theme "nativo": a status capsule in the middle of the title bar
    /// (project · branch · tab, and what runs) and buttons on the right.
    fn draw_titlebar_status(&mut self, r: &mut Renderer, l: &Layout) {
        let th = self.theme.clone();
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let s = l.scale;
        let lw = s.max(1.0);
        let (x0, x1) = (l.term.x, l.term.x + l.term.w);
        let h = l.top;
        let bar = mix(th.bg, th.sb_bg, 0.85);
        r.rect(x0, 0.0, x1 - x0, h, bar);
        r.rect(x0, h - lw, x1 - x0, lw, mix(bar, th.fg, 0.08));
        let (mx, my) = self.mouse;
        let bh = (h - 10.0 * s).clamp(ch, ch * 1.5).round();
        let by = ((h - bh) / 2.0).round();
        let ty = by + ((bh - ch) / 2.0).round();
        let rad = (6.0 * s).round();
        let mut hits = Vec::new();
        // A bordered button, with the "nativo" icon before its label; returns its x.
        let ic = self.icons(r);
        let button = |r: &mut Renderer, right: f32, label: &str, on: bool, hit: Hit, hits: &mut Vec<(Rect, Hit)>| -> f32 {
            let icon = match label {
                "Terminal" => ic.nativo("terminal"),
                "Docker" => ic.nativo("container"),
                "Databases" => ic.nativo("database"),
                _ => None,
            };
            let lead = if icon.is_some() { cw * 2.0 } else { 0.0 };
            let w = (r.ui_width(label, false) + cw * 1.6 + lead).round();
            let b = Rect { x: right - w, y: by, w, h: bh };
            let over = b.contains(mx, my);
            let fill = if on { mix(bar, th.accent, 0.22) } else if over { mix(bar, th.fg, 0.12) } else { mix(bar, th.fg, 0.06) };
            r.rrect(b.x, b.y, b.w, b.h, rad, if on { mix(bar, th.accent, 0.45) } else { mix(bar, th.fg, 0.15) });
            r.rrect(b.x + lw, b.y + lw, b.w - 2.0 * lw, b.h - 2.0 * lw, (rad - lw).max(0.0), fill);
            if let Some(g) = icon {
                r.text(b.x + cw * 0.45, ty, g, if on { th.accent } else { th.sb_fg }, false, 2);
            }
            r.ui_text(b.x + cw * 0.8 + lead, ty, label, if on { th.accent } else { th.sb_fg }, false, w);
            hits.push((b, hit));
            b.x
        };
        let gap = (6.0 * s).round();
        let mut right = x1 - (10.0 * s).round();
        right = button(r, right, "⌘K", false, Hit::Action("command_palette"), &mut hits) - gap;
        right = button(r, right, "Databases", self.db.open, Hit::Action("toggle_db"), &mut hits) - gap;
        right = button(r, right, "Docker", self.dock.open, Hit::Action("toggle_docker"), &mut hits) - gap;
        {
            let shown = !self.terminal_hidden && !self.db.open && !self.dock.open;
            right = button(r, right, "Terminal", shown, Hit::Action("terminal_button"), &mut hits) - gap;
        }

        // Left, next to the traffic lights (the left edge in full screen):
        // the sidebar toggle, as in the "wicterm" theme.
        let full = self.window.as_ref().is_some_and(|w| macwin::is_fullscreen(w));
        let tog = Rect { x: if full { (10.0 * s).round() } else { (78.0 * s).round() }, y: by, w: bh, h: bh };
        let over = tog.contains(mx, my);
        if over {
            r.rrect(tog.x, tog.y, tog.w, tog.h, rad, with_alpha(th.sb_fg, 0.10));
        }
        // A window with its side panel, drawn (the font's glyph is tiny).
        let col = if over || self.sidebar_visible { th.sb_fg } else { th.sb_muted };
        let (iw, ih) = ((tog.w * 0.56).round(), (tog.w * 0.44).round());
        let (ix, iy) = ((tog.x + (tog.w - iw) / 2.0).round(), (tog.y + (tog.h - ih) / 2.0).round());
        let t = (1.5 * s).round().max(1.0);
        let ir = (3.0 * s).round();
        r.rrect(ix, iy, iw, ih, ir, col);
        r.rrect(ix + t, iy + t, iw - 2.0 * t, ih - 2.0 * t, (ir - t).max(0.0), if over { mix(bar, th.sb_fg, 0.10) } else { bar });
        let pw = (iw * 0.34).round();
        let px = if self.sidebar_pos == SidebarPosition::Left { ix } else { ix + iw - pw };
        r.rrect(px, iy, pw, ih, ir, col);
        hits.push((tog, Hit::Action("toggle_sidebar")));

        // The capsule, centred in the room left of the buttons.
        let root = self.project.clone().or_else(|| self.tree.root.clone());
        let project = root.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        let branch = if !self.git.branch.is_empty() {
            self.git.branch.clone()
        } else if let Some(root) = &root {
            // The git panel reads the branch only while shown: read HEAD (cached).
            let fresh = self.title_branch.as_ref().is_some_and(|(p, _, t)| p == root && t.elapsed() < Duration::from_secs(3));
            if !fresh {
                let b = git::head_branch(root);
                self.title_branch = Some((root.clone(), b, Instant::now()));
            }
            self.title_branch.as_ref().map(|(_, b, _)| b.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        let tab = self.session.as_ref().and_then(|s| s.tabs.iter().find(|t| Some(t.id) == s.active_tab)).map(|t| t.title.clone()).unwrap_or_default();
        let mut parts: Vec<(String, Rgba, bool)> = Vec::new();
        if let Some(p) = project {
            parts.push((p, th.fg, true));
        }
        if !branch.is_empty() {
            parts.push((format!("⎇ {branch}"), th.sb_muted, false));
        }
        if !tab.is_empty() {
            parts.push((tab, th.sb_muted, false));
        }
        let running = self.runs_running();
        let tail = if running > 0 { format!("{running} running") } else { String::new() };
        // Clear of the traffic lights when the sidebar is folded or hidden.
        let left = (x0 + (12.0 * s).round()).max(tog.x + tog.w + gap);
        let room = (right - gap - left).max(0.0);
        let cap_w = (520.0 * s).min(room).max(0.0);
        if cap_w < cw * 10.0 {
            self.hits.extend(hits);
            return;
        }
        let cx = left + (room - cap_w) / 2.0;
        let cap = Rect { x: cx, y: by, w: cap_w, h: bh };
        r.rrect(cap.x, cap.y, cap.w, cap.h, (8.0 * s).round(), mix(bar, th.fg, 0.12));
        r.rrect(cap.x + lw, cap.y + lw, cap.w - 2.0 * lw, cap.h - 2.0 * lw, (8.0 * s - lw).round().max(0.0), th.bg);
        let dot = (7.0 * s).round();
        let mut x = cap.x + cw;
        let dot_col = if running > 0 { th.ansi[2] } else { mix(th.sb_muted, th.bg, 0.3) };
        r.rrect(x, cap.y + (cap.h - dot) / 2.0, dot, dot, dot / 2.0, dot_col);
        x += dot + cw * 0.7;
        let tail_w = if tail.is_empty() { 0.0 } else { r.ui_width(&tail, false) + cw };
        let end = cap.x + cap.w - cw - tail_w;
        for (i, (text, col, bold)) in parts.iter().enumerate() {
            if i > 0 {
                x += r.ui_text(x, ty, ":", mix(th.sb_muted, th.bg, 0.35), false, end - x) + cw * 0.5;
            }
            if x >= end {
                break;
            }
            x += r.ui_text(x, ty, text, *col, *bold, end - x) + cw * 0.5;
        }
        if !tail.is_empty() {
            r.ui_text(cap.x + cap.w - cw - tail_w + cw, ty, &tail, th.sb_muted, false, tail_w);
        }
        hits.push((cap, Hit::Action("command_palette")));
        self.hits.extend(hits);
    }

    /// Theme "wicterm" puts the open files' tabs in the (taller) title bar.
    fn file_tabs_in_titlebar(&self) -> bool {
        self.cfg.window.theme.titlebar_tabs() && self.titlebar_h > 28.0
    }

    /// Theme "wicterm": the open files as pills in the title bar, next to the
    /// traffic lights, with a sidebar toggle, "+", search and settings.
    fn draw_tab_strip(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(FontArea::Ui);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (bar_bg, fg, muted) = (th.sb_bg, th.sb_fg, th.sb_muted);
        let s = l.scale;
        let (w, h) = (r.width as f32, l.top);
        let lw = s.max(1.0);
        r.rect(0.0, 0.0, w, h, bar_bg);
        r.rect(0.0, h - lw, w, lw, mix(bar_bg, fg, 0.08));
        let (mx, my) = self.mouse;
        let ic = self.icons(r);
        let pill_h = (h - 12.0 * s).round();
        let py = ((h - pill_h) / 2.0).round();
        let radius = (7.0 * s).round();
        let ty = py + ((pill_h - ch) / 2.0).round();
        let gap = (4.0 * s).round();
        let hover_bg = with_alpha(fg, 0.07);
        let active_bg = mix(bar_bg, fg, 0.11);
        let icon_w = if ic.nerd() { cw * 1.5 } else { cw };
        let mut hits = Vec::new();
        // A square icon button; returns its rect.
        let button = |r: &mut Renderer, x: f32, glyph: &str, hit: Hit, hits: &mut Vec<(Rect, Hit)>| {
            let b = Rect { x, y: py, w: pill_h, h: pill_h };
            let over = b.contains(mx, my);
            if over {
                r.rrect(b.x, b.y, b.w, b.h, radius, hover_bg);
            }
            r.text(b.x + (b.w - icon_w) / 2.0, ty, glyph, if over { fg } else { muted }, false, 1);
            hits.push((b, hit));
            b
        };

        // Left: traffic lights (AppKit), then the sidebar toggle. In full
        // screen AppKit hides the lights: the toggle goes to the left edge.
        let full = self.window.as_ref().is_some_and(|w| macwin::is_fullscreen(w));
        let tog_x = if full { (10.0 * s).round() } else { (78.0 * s).round() };
        let tog = button(r, tog_x, ic.sidebar(), Hit::Action("toggle_sidebar"), &mut hits);
        let mut x = tog.x + tog.w + gap * 2.0;

        // Right: settings, then a search field that opens the palette.
        let gear = button(r, w - pill_h - 10.0 * s, ic.settings(), Hit::Settings, &mut hits);
        let keys = palette::chord_label("cmd+shift+p");
        let sw = (cw * 24.0).min((w * 0.22).max(cw * 12.0));
        let search = Rect { x: gear.x - gap * 2.0 - sw, y: py, w: sw, h: pill_h };
        let over = search.contains(mx, my);
        r.rrect(search.x, search.y, search.w, search.h, radius, if over { hover_bg } else { with_alpha(fg, 0.045) });
        let mut sx = search.x + cw;
        if !ic.search().is_empty() {
            r.text(sx, ty, ic.search(), muted, false, 1);
            sx += cw * 2.2;
        }
        let room = ((search.x + search.w - sx) / cw) as usize;
        r.text(sx, ty, "Search", if over { fg } else { muted }, false, room.saturating_sub(keys.chars().count() + 1));
        let kn = keys.chars().count();
        if room > kn + 8 {
            r.text(search.x + search.w - cw * (kn as f32 + 1.0), ty, &keys, with_alpha(muted, 0.8), false, kn);
        }
        hits.push((search, Hit::Action("command_palette")));

        // With files open: show / hide the terminal below them (lit while shown).
        let mut right = search.x;
        if !self.files.is_empty() {
            let bx = search.x - gap * 2.0 - pill_h;
            if !self.terminal_hidden {
                r.rrect(bx, py, pill_h, pill_h, radius, with_alpha(fg, 0.1));
            }
            let b = button(r, bx, ic.terminal(), Hit::Action("toggle_terminal"), &mut hits);
            right = b.x;
        }
        // The Docker and database views (lit while shown).
        {
            let bx = right - gap * 2.0 - pill_h;
            if self.dock.open {
                r.rrect(bx, py, pill_h, pill_h, radius, with_alpha(fg, 0.1));
            }
            let b = button(r, bx, ic.docker(), Hit::Action("toggle_docker"), &mut hits);
            right = b.x;
            let bx = right - gap * 2.0 - pill_h;
            if self.db.open {
                r.rrect(bx, py, pill_h, pill_h, radius, with_alpha(fg, 0.1));
            }
            let b = button(r, bx, ic.database(), Hit::Action("toggle_db"), &mut hits);
            right = b.x;
        }
        // Run configuration selector, ▶ and ■ (IntelliJ style).
        right = self.draw_run_bar(r, l, right - gap * 3.0, py, pill_h, &mut hits);

        // Open files, as wide as their names within limits, shrinking to fit.
        // With none open, the terminal's title sits in the middle as before.
        let end = right - gap * 3.0 - pill_h - gap;
        if self.files.is_empty() {
            let title = self
                .session
                .as_ref()
                .and_then(|s| s.tabs.iter().find(|t| Some(t.id) == s.active_tab))
                .map(|t| t.title.clone())
                .unwrap_or_default();
            let max = ((end - x) / cw).max(0.0) as usize;
            let n = title.chars().map(char_width).sum::<usize>().min(max);
            let tx = (x + (end - x - n as f32 * cw) / 2.0).max(x);
            r.text(tx, ty, &title, muted, false, max);
        } else {
            let focused = self.editor_focused() && self.focused;
            let files: Vec<(String, bool)> = self.files.iter().map(|f| (f.name(), f.dirty)).collect();
            let want = |n: &String| (n.chars().map(char_width).sum::<usize>().clamp(6, 26) as f32 + 6.5) * cw;
            let total: f32 = files.iter().map(|(n, _)| want(n) + gap).sum();
            let avail = (end - x).max(0.0);
            let fit = (total > avail).then(|| ((avail / files.len() as f32) - gap).max(cw * 7.0));
            for (i, (name, dirty)) in files.iter().enumerate() {
                let tw = fit.unwrap_or_else(|| want(name)).round();
                if x + tw > end + 0.5 {
                    break;
                }
                let rect = Rect { x, y: py, w: tw, h: pill_h };
                let active = i == self.active_file;
                let hover = rect.contains(mx, my);
                if active {
                    r.shadow(rect.x, rect.y + s, rect.w, rect.h, radius, 3.0 * s, [0.0, 0.0, 0.0, 0.3]);
                    r.rrect(rect.x, rect.y, rect.w, rect.h, radius, if focused { active_bg } else { mix(bar_bg, active_bg, 0.7) });
                } else if hover {
                    r.rrect(rect.x, rect.y, rect.w, rect.h, radius, hover_bg);
                }
                let (glyph, gcolor) = ic.file(name);
                r.text(x + cw, ty, glyph, gcolor.map(parse_color).unwrap_or(muted), false, 1);
                let label_color = if active { fg } else if hover { mix(fg, muted, 0.3) } else { muted };
                let lx = x + cw * 3.2;
                let room = ((x + tw - lx) / cw - 2.6).max(1.0) as usize;
                r.text(lx, ty, name, label_color, active, room);
                hits.push((rect, Hit::FileTab(i)));
                let size = (pill_h * 0.68).round();
                let close = Rect { x: x + tw - size - gap, y: py + (pill_h - size) / 2.0, w: size, h: size };
                let over = close.contains(mx, my);
                if over {
                    r.rrect(close.x, close.y, close.w, close.h, (5.0 * s).round(), with_alpha(fg, 0.12));
                }
                let cx = close.x + (close.w - cw) / 2.0;
                if *dirty && !over {
                    r.text(cx, ty, "●", if active { fg } else { muted }, false, 1);
                } else if hover || active {
                    r.text(cx, ty, "×", if over { fg } else { muted }, false, 1);
                }
                hits.push((close, Hit::FileTabClose(i)));
                x += tw + gap;
            }
            button(r, x + gap, "+", Hit::Action("new_file"), &mut hits);
        }
        self.hits.extend(hits);
    }

    /// Width of the folded sidebar.
    fn rail_width(sb_cw: f32, scale: f32) -> f32 {
        (52.0 * scale).max(sb_cw * 4.5).round()
    }

    /// The sidebar folded to icons: the tabs (by session), "+", the panels
    /// (a click unfolds the sidebar on one) and a button that unfolds it.
    fn draw_sidebar_rail(&mut self, r: &mut Renderer, l: &Layout, sb: Rect) {
        let th = self.theme.clone();
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let s = l.scale;
        let lw = s.max(1.0);
        r.rect(sb.x, sb.y, sb.w, sb.h, th.sb_bg);
        let border_x = match self.sidebar_pos {
            SidebarPosition::Left => sb.x + sb.w - lw,
            SidebarPosition::Right => sb.x,
        };
        r.rect(border_x, 0.0, lw, sb.h, mix(th.sb_bg, th.sb_fg, 0.12));
        let ic = self.icons(r);
        let (mx, my) = self.mouse;
        let size = (sb.w - 14.0 * s).round();
        let bx = sb.x + ((sb.w - lw - size) / 2.0).round();
        let rad = (8.0 * s).round();
        let gap = (4.0 * s).round();
        let hover_bg = with_alpha(mix(th.sb_bg, th.sb_fg, 0.5), 0.12);
        let mut tip: Option<(f32, String)> = None;
        let mut hits: Vec<(Rect, Hit)> = Vec::new();
        let icon_y = |y: f32| y + ((size - ch) / 2.0).round();

        // Bottom up: unfold, settings, the panels.
        let mut by = sb.y + sb.h - size - (8.0 * s).round();
        let mut bottom: Vec<(&str, Hit, bool, String)> = vec![
            (if self.sidebar_pos == SidebarPosition::Left { "»" } else { "«" }, Hit::Action("toggle_sidebar_rail"), false, format!("Unfold the sidebar  {}", self.shortcut_for("toggle_sidebar_rail")).trim().to_string()),
            (ic.settings(), Hit::Settings, false, "Settings".into()),
        ];
        let mut order: Vec<SidebarPanel> = Vec::new();
        for p in &self.cfg.sidebar.panels {
            if !order.contains(p) {
                order.push(*p);
            }
        }
        if order.is_empty() {
            order = SidebarPanel::DEFAULT_ORDER.to_vec();
        }
        for p in order.into_iter().rev() {
            let (icon, name) = match p {
                SidebarPanel::Files => (ic.panel_files(), "Files"),
                SidebarPanel::Outline => (ic.panel_outline(), "Outline"),
                SidebarPanel::Usages => (ic.panel_usages(), "Usages"),
                SidebarPanel::Debug => (ic.panel_debug(), "Debug"),
                SidebarPanel::Make => (ic.panel_make(), "Make"),
                SidebarPanel::History => (ic.panel_history(), "History"),
                SidebarPanel::Git => (ic.panel_git(), "Git"),
                SidebarPanel::Review => (ic.panel_review(), "Review"),
            };
            bottom.push((icon, Hit::Panel(p), false, name.to_string()));
        }
        let scale = self.cfg.sidebar.panel_icon_scale.clamp(0.5, 2.5);
        let mut panels_top = by;
        for (icon, hit, on, name) in bottom {
            let rect = Rect { x: bx, y: by, w: size, h: size };
            let over = rect.contains(mx, my);
            if on || over {
                r.rrect(rect.x, rect.y, rect.w, rect.h, rad, hover_bg);
            }
            if over {
                tip = Some((rect.y, name));
            }
            if icon.chars().count() == 1 && !icon.chars().all(|c| ('\u{e000}'..='\u{f8ff}').contains(&c) || c as u32 >= 0xf0000) {
                r.text(rect.x + (rect.w - cw) / 2.0, icon_y(rect.y), icon, if over { th.sb_fg } else { th.sb_muted }, false, 1);
            } else {
                r.icon(rect.x, icon_y(rect.y), rect.w, icon, if over { th.sb_fg } else { th.sb_muted }, scale);
            }
            hits.push((rect, hit));
            panels_top = by;
            by -= size + gap;
        }
        let rule_y = panels_top - gap * 2.0;
        r.rect(sb.x + (8.0 * s).round(), rule_y, sb.w - lw - (16.0 * s).round(), lw, mix(th.sb_bg, th.sb_fg, 0.1));

        // Top down: the tabs of every session, a rule between sessions.
        let Some(session) = self.session.clone() else {
            self.hits.extend(hits);
            return;
        };
        let mut groups = self.sessions_cache.clone();
        match groups.iter_mut().find(|g| g.id == session.id) {
            Some(g) => *g = session.clone(),
            None => groups.push(session.clone()),
        }
        groups.sort_by_key(|g| (g.created, g.id));
        self.tab_rects.clear();
        let mut y = l.top + (8.0 * s).round();
        let limit = rule_y - size - gap;
        'outer: for (gi, g) in groups.iter().enumerate() {
            if gi > 0 {
                r.rect(sb.x + (12.0 * s).round(), y, sb.w - lw - (24.0 * s).round(), lw, mix(th.sb_bg, th.sb_fg, 0.1));
                y += gap * 2.0;
            }
            let current = g.id == session.id;
            for tab in &g.tabs {
                if y + size > limit {
                    break 'outer;
                }
                let rect = Rect { x: bx, y, w: size, h: size };
                let active = current && Some(tab.id) == g.active_tab;
                let over = rect.contains(mx, my);
                if active {
                    r.rrect(rect.x, rect.y, rect.w, rect.h, rad, th.sb_active);
                } else if over {
                    r.rrect(rect.x, rect.y, rect.w, rect.h, rad, hover_bg);
                }
                let (glyph, gcolor) = ic.process(tab.process.as_deref());
                let mut col = gcolor.map(parse_color).unwrap_or(if active { th.sb_fg } else { th.sb_muted });
                if !current || tab.exited {
                    col = with_alpha(col, 0.5);
                }
                r.icon(rect.x, icon_y(rect.y), rect.w, glyph, col, 1.15);
                if tab.bell {
                    let d = (6.0 * s).round();
                    r.rrect(rect.x + rect.w - d - 2.0 * s, rect.y + 2.0 * s, d, d, d / 2.0, th.accent);
                }
                if over {
                    tip = Some((rect.y, format!("{} · {}", tab_label(tab), g.name)));
                }
                hits.push((rect, if current { Hit::Tab(tab.id) } else { Hit::RemoteTab(g.id, tab.id) }));
                y += size + gap;
            }
        }
        // "+": a tab in the current session.
        if y + size <= rule_y {
            let rect = Rect { x: bx, y, w: size, h: size };
            let over = rect.contains(mx, my);
            if over {
                r.rrect(rect.x, rect.y, rect.w, rect.h, rad, hover_bg);
                tip = Some((rect.y, "New tab".into()));
            }
            r.text(rect.x + (rect.w - cw) / 2.0, icon_y(rect.y), "+", if over { th.sb_fg } else { th.sb_muted }, false, 1);
            hits.push((rect, Hit::SessionNewTab(session.id)));
        }

        // The name of what is under the mouse, beside the rail.
        if let Some((ty, text)) = tip {
            let layer = r.layer;
            r.layer = Layer::Overlay;
            let tw = r.ui_width(&text, false).min(cw * 50.0) + cw * 1.6;
            let th_ = (ch * 1.5).round();
            let tx = match self.sidebar_pos {
                SidebarPosition::Left => sb.x + sb.w + (6.0 * s).round(),
                SidebarPosition::Right => sb.x - tw - (6.0 * s).round(),
            };
            let tyy = ty + ((size - th_) / 2.0).round();
            r.shadow(tx, tyy, tw, th_, (6.0 * s).round(), 4.0 * s, [0.0, 0.0, 0.0, 0.35]);
            r.rrect(tx, tyy, tw, th_, (6.0 * s).round(), mix(th.sb_bg, th.sb_fg, 0.12));
            r.ui_text(tx + cw * 0.8, tyy + ((th_ - ch) / 2.0).round(), &text, th.sb_fg, false, tw - cw * 1.6);
            r.layer = layer;
        }
        self.hits.extend(hits);
    }

    fn draw_sidebar(&mut self, r: &mut Renderer, l: &Layout, sb: Rect) {
        r.font(FontArea::Sidebar);
        if self.sidebar_rail {
            self.draw_sidebar_rail(r, l, sb);
            return;
        }
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (sb_bg, sb_fg, sb_active, muted, accent, red) =
            (th.sb_bg, th.sb_fg, th.sb_active, th.sb_muted, th.accent, th.ansi[1]);
        r.rect(sb.x, sb.y, sb.w, sb.h, sb_bg);
        let border_x = match self.sidebar_pos {
            SidebarPosition::Left => sb.x + sb.w - l.scale,
            SidebarPosition::Right => sb.x,
        };
        let edge_hot = self.sidebar_drag
            || (self.menu.is_none() && self.sidebar_edge(l).is_some_and(|e| e.contains(self.mouse.0, self.mouse.1)));
        if edge_hot {
            let bw = (2.0 * l.scale).max(2.0);
            let bx = match self.sidebar_pos {
                SidebarPosition::Left => sb.x + sb.w - bw,
                SidebarPosition::Right => sb.x,
            };
            r.rect(bx, l.top, bw, sb.h - l.top, accent);
        } else {
            r.rect(border_x, 0.0, l.scale.max(1.0), sb.h, mix(sb_bg, sb_fg, 0.12));
        }

        let x0 = sb.x + cw;
        let inner = ((sb.w - 2.0 * cw) / cw).floor().max(4.0) as usize;
        let (mx, my) = self.mouse;
        let mut y = l.top + ch * 0.25;

        let Some(session) = self.session.clone() else { return };
        let _ = (x0, inner, sb_active);

        // Tab list, grouped by session (Rex style), with Arc/Dia-style rows:
        // rounded single-line tabs with a process icon and a lifted active tab.
        let bar_h = (ch * 1.7).round();
        let avail = sb.h - y - ch * 0.5 - bar_h - ch * 0.6;
        let tabs_h_max =
            if self.show_files { (avail * self.cfg.sidebar.tabs_fraction).max(ch * 4.0) } else { avail };
        let tabs_bottom = y + tabs_h_max;
        // Scrolled: rows go up past the list's top, cut there.
        let list_top = y;
        y -= self.tabs_scroll;
        let prev_clip = r.clip_to([f32::MIN, list_top, f32::MAX, f32::MAX]);
        let hits_from = self.hits.len();
        let ic = self.icons(r);
        let inset = (6.0 * l.scale).round();
        let radius = (8.0 * l.scale).round();
        let row_h = (ch * 1.75).round();
        let gap = (2.0 * l.scale).round();
        let tx = sb.x + inset;
        let tw = sb.w - 2.0 * inset;
        let text_y = |ry: f32| ry + ((row_h - ch) / 2.0).round();
        let hover_bg = with_alpha(mix(sb_bg, sb_fg, 0.5), 0.10);
        let active_bg = mix(sb_bg, sb_fg, 0.13);

        // Sessions in creation order; the attached one uses its live state.
        let mut groups = self.sessions_cache.clone();
        match groups.iter_mut().find(|g| g.id == session.id) {
            Some(g) => *g = session.clone(),
            None => groups.push(session.clone()),
        }
        groups.sort_by_key(|g| (g.created, g.id));

        let dragging = self.drag.as_ref().filter(|d| d.active).map(|d| d.id);
        self.tab_rects.clear();
        let mut clipped = false;
        'groups: for g in &groups {
            if y + row_h > tabs_bottom + 0.5 {
                clipped = true;
                break;
            }
            let current = g.id == session.id;
            let folded = self.collapsed.contains(&g.id);
            // Group header: chevron, name, tab count; "+" on hover.
            let hh = (ch * 1.5).round();
            let hdr = Rect { x: tx, y, w: tw, h: hh };
            let hover = hdr.contains(mx, my) && dragging.is_none();
            if hover {
                r.rrect(hdr.x, hdr.y, hdr.w, hdr.h, radius, hover_bg);
            }
            let hy = y + ((hh - ch) / 2.0).round();
            r.text(tx + cw * 0.6, hy, ic.chevron(!folded), muted, false, 1);
            let name_color = if current { sb_fg } else { mix(sb_fg, muted, 0.4) };
            let hx = tx + cw * 2.2;
            let name_room = ((tx + tw - hx) / cw).floor() as usize;
            let editing = self.renaming.as_ref().filter(|(id, _)| *id == g.id).map(|(_, t)| t.clone());
            if let Some(field) = editing {
                // Inline text field replacing the name.
                let fw = tx + tw - hx - inset * 0.4;
                let fy = y + l.scale * 2.0;
                let fh = hh - l.scale * 4.0;
                r.rrect(hx - cw * 0.4, fy, fw + cw * 0.4, fh, (5.0 * l.scale).round(), accent);
                r.rrect(hx - cw * 0.4 + l.scale, fy + l.scale, fw + cw * 0.4 - 2.0 * l.scale, fh - 2.0 * l.scale, (4.0 * l.scale).round(), sb_bg);
                let room = ((fw / cw).floor() as usize).saturating_sub(1);
                field.draw(r, hx, hy, room, sb_fg, accent, true);
                self.hits.push((hdr, Hit::SessionToggle(g.id)));
                y += hh + gap;
                if folded {
                    y += gap * 2.0;
                    continue;
                }
            } else {
            let used = r.label(hx, hy, &g.name, name_color, true, name_room.saturating_sub(5));
            if current {
                r.text(hx + used + 0.6 * cw, hy, "●", accent, false, 1);
            }
            let plus = Rect { x: tx + tw - hh - inset * 0.4, y, w: hh, h: hh };
            if hover {
                let over = plus.contains(mx, my);
                if over {
                    r.rrect(plus.x, plus.y, plus.w, plus.h, (5.0 * l.scale).round(), with_alpha(sb_fg, 0.12));
                }
                r.text(plus.x + (plus.w - cw) / 2.0, hy, "+", if over { sb_fg } else { muted }, false, 1);
            } else {
                let n = g.tabs.len().to_string();
                r.text(tx + tw - cw * (n.len() as f32 + 0.8), hy, &n, muted, false, n.len());
            }
            self.hits.push((hdr, Hit::SessionToggle(g.id)));
            self.hits.push((plus, Hit::SessionNewTab(g.id)));
            y += hh + gap;
            if folded {
                y += gap * 2.0;
                continue;
            }
            }

            let icon_x = tx + cw * 1.8;
            let label_x = icon_x + cw * 2.2;
            let label_cells = ((tx + tw - label_x) / cw).floor().max(1.0) as usize;
            // Child tabs (a run's dependencies) go right under their parent.
            let ids: std::collections::HashSet<TabId> = g.tabs.iter().map(|t| t.id).collect();
            let is_top = |t: &proto::TabInfo| t.parent.is_none_or(|p| !ids.contains(&p));
            let mut ordered: Vec<(&proto::TabInfo, Option<bool>)> = Vec::new();
            for t in g.tabs.iter().filter(|t| is_top(t)) {
                ordered.push((t, None));
                let kids: Vec<&proto::TabInfo> = g.tabs.iter().filter(|c| !is_top(c) && c.parent == Some(t.id)).collect();
                let n = kids.len();
                ordered.extend(kids.into_iter().enumerate().map(|(k, c)| (c, Some(k + 1 == n))));
            }
            for (tab, child) in ordered.into_iter() {
                if y + row_h > tabs_bottom + 0.5 {
                    // The rest is reached by scrolling the list.
                    clipped = true;
                    break 'groups;
                }
                let rect = Rect { x: tx, y, w: tw, h: row_h };
                if current {
                    self.tab_rects.push((tab.id, rect));
                }
                let active = current && Some(tab.id) == g.active_tab;
                let hover = rect.contains(mx, my) && dragging.is_none();
                let dimmed = dragging == Some(tab.id);
                if active {
                    r.shadow(rect.x, rect.y + l.scale, rect.w, rect.h, radius, 3.0 * l.scale, [0.0, 0.0, 0.0, 0.35]);
                    r.rrect(rect.x, rect.y, rect.w, rect.h, radius, active_bg);
                } else if hover {
                    r.rrect(rect.x, rect.y, rect.w, rect.h, radius, hover_bg);
                }
                let ty = text_y(y);
                // A child: "├"/"└" where the icon goes, icon and label after it.
                let (icon_x, label_x, label_cells) = match child {
                    Some(last) => {
                        r.text(icon_x, ty, if last { "└" } else { "├" }, with_alpha(muted, 0.6), false, 1);
                        let lx = label_x + cw * 2.2;
                        (label_x, lx, ((tx + tw - lx) / cw).floor().max(1.0) as usize)
                    }
                    None => (icon_x, label_x, label_cells),
                };
                let (glyph, gcolor) = ic.process(tab.process.as_deref());
                let base = if active { sb_fg } else if current { mix(sb_fg, muted, 0.3) } else { mix(sb_fg, muted, 0.55) };
                let mut icon_color = gcolor.map(parse_color).unwrap_or(if active { sb_fg } else { muted });
                let mut label_color = base;
                if dimmed || tab.exited {
                    icon_color = with_alpha(icon_color, 0.35);
                    label_color = with_alpha(label_color, 0.35);
                }
                r.text(icon_x, ty, glyph, icon_color, false, 1);
                let show_close = hover || active;
                let mut room = label_cells.saturating_sub(if show_close { 3 } else { 1 });
                if tab.bell {
                    room = room.saturating_sub(2);
                    r.text(tx + tw - cw * (if show_close { 4.2 } else { 2.0 }), ty, "●", accent, false, 1);
                }
                r.label(label_x, ty, &tab_label(tab), label_color, active, room);
                let hit = if current { Hit::Tab(tab.id) } else { Hit::RemoteTab(g.id, tab.id) };
                self.hits.push((rect, hit));
                if show_close {
                    let size = (row_h * 0.72).round();
                    let close = Rect { x: tx + tw - size - inset * 0.6, y: y + (row_h - size) / 2.0, w: size, h: size };
                    let over = close.contains(mx, my);
                    if over {
                        r.rrect(close.x, close.y, close.w, close.h, (5.0 * l.scale).round(), with_alpha(sb_fg, 0.12));
                    }
                    let c = if over { sb_fg } else if hover { muted } else { with_alpha(muted, 0.7) };
                    r.text(close.x + (close.w - cw) / 2.0, ty, "×", c, false, 1);
                    self.hits.push((close, Hit::CloseTab(tab.id)));
                }
                y += row_h + gap;
                // Subagents of the coding agent in this tab, as a tree under it.
                let subs: Vec<subagents::Sub> = self
                    .subagents
                    .get(&tab.id)
                    .map(|v| v.iter().filter(|s| !self.subagents_dismissed.contains(&s.id)).cloned().collect())
                    .unwrap_or_default();
                let n = subs.len();
                for (k, sub) in subs.iter().enumerate() {
                    if y + row_h > tabs_bottom + 0.5 {
                        clipped = true;
                        break 'groups;
                    }
                    let srect = Rect { x: tx, y, w: tw, h: row_h };
                    let shover = srect.contains(mx, my) && dragging.is_none();
                    if shover {
                        r.rrect(srect.x, srect.y, srect.w, srect.h, radius, hover_bg);
                    }
                    let sty = text_y(y);
                    let fade = if sub.running { 1.0 } else { 0.6 };
                    r.text(icon_x, sty, if k + 1 == n { "└" } else { "├" }, with_alpha(muted, 0.6), false, 1);
                    let (sg, sc) = ic.process(Some(sub.agent));
                    let sc = sc.map(parse_color).unwrap_or(muted);
                    r.text(label_x, sty, sg, with_alpha(sc, fade), false, 1);
                    let sx = label_x + cw * 2.2;
                    let cells = ((tx + tw - sx) / cw).floor().max(1.0) as usize;
                    let label = if sub.description.is_empty() { sub.kind.clone() } else { format!("{} · {}", sub.kind, sub.description) };
                    r.label(sx, sty, &label, with_alpha(mix(sb_fg, muted, 0.35), fade), false, cells.saturating_sub(3));
                    self.hits.push((srect, Hit::Subagent(sub.id.clone())));
                    if shover && !sub.running {
                        // Finished: × closes it.
                        let size = (row_h * 0.72).round();
                        let close = Rect { x: tx + tw - size - inset * 0.6, y: y + (row_h - size) / 2.0, w: size, h: size };
                        let over = close.contains(mx, my);
                        if over {
                            r.rrect(close.x, close.y, close.w, close.h, (5.0 * l.scale).round(), with_alpha(sb_fg, 0.12));
                        }
                        r.text(close.x + (close.w - cw) / 2.0, sty, "×", if over { sb_fg } else { muted }, false, 1);
                        self.hits.push((close, Hit::SubagentClose(sub.id.clone())));
                    } else {
                        let (mark, mc) = if sub.running { ("●", accent) } else { ("✓", muted) };
                        r.text(tx + tw - cw * 1.6, sty, mark, with_alpha(mc, fade), false, 1);
                    }
                    y += row_h + gap;
                }
            }
            y += gap * 3.0;
        }

        // "+ New Session"
        if !clipped && y + row_h <= tabs_bottom + 0.5 {
            let rect = Rect { x: tx, y, w: tw, h: row_h };
            let hover = rect.contains(mx, my);
            if hover {
                r.rrect(rect.x, rect.y, rect.w, rect.h, radius, hover_bg);
            }
            let c = if hover { sb_fg } else { muted };
            r.text(tx + cw * 0.6, text_y(y), ic.new_tab(), c, false, 1);
            r.label(tx + cw * 2.8, text_y(y), "New Session", c, false, ((tw - cw * 2.8) / cw) as usize);
            self.hits.push((rect, Hit::NewSession));
            y += row_h;
        }
        r.set_clip(prev_clip);
        // Rows above the top take no clicks; the cut ones only below it.
        let mut kept = self.hits.split_off(hits_from);
        kept.retain_mut(|(rc, _)| {
            if rc.y + rc.h <= list_top {
                return false;
            }
            if rc.y < list_top {
                rc.h -= list_top - rc.y;
                rc.y = list_top;
            }
            true
        });
        self.hits.extend(kept);
        self.tab_rects.retain(|(_, rc)| rc.y + rc.h > list_top);
        self.tabs_rect = Rect { x: sb.x, y: list_top, w: sb.w, h: (tabs_bottom - list_top).max(0.0) };
        self.tabs_more = clipped;
        // Fewer rows than before (tabs closed): no empty space at the end.
        if !clipped && self.tabs_scroll > 0.0 {
            let spare = tabs_bottom - y - row_h;
            if spare > 0.0 {
                self.tabs_scroll = (self.tabs_scroll - spare).max(0.0);
                self.redraw();
            }
        }

        // Drop indicator while dragging a tab.
        if let Some(id) = dragging {
            let idx = self.drop_index(id, my);
            let others: Vec<Rect> = self.tab_rects.iter().filter(|(t, _)| *t != id).map(|(_, r)| *r).collect();
            let ly = match others.get(idx) {
                Some(rr) => rr.y - gap / 2.0,
                None => others.last().map(|rr| rr.y + rr.h + gap / 2.0).unwrap_or(y),
            };
            let lh = (2.0 * l.scale).round();
            r.rrect(tx + inset, ly - lh / 2.0, tw - 2.0 * inset, lh, lh / 2.0, accent);
        }
        let _ = red;

        // Icon bar: switches the bottom panel. Sits under the tabs, or at the
        // bottom of the sidebar when the panel is collapsed.
        let bar_y = if self.show_files {
            tabs_bottom.max(y) + ch * 0.2
        } else {
            sb.h - bar_h - ch * 0.4
        };
        self.draw_panel_bar(r, l, sb, bar_y, bar_h);
        if !self.show_files {
            self.files_rect = Rect::default();
            return;
        }
        let y = bar_y + bar_h + ch * 0.4;
        match self.panel {
            SidebarPanel::History => self.draw_history_panel(r, l, sb, y),
            SidebarPanel::Files => self.draw_files_panel(r, l, sb, y),
            SidebarPanel::Git => self.draw_git_panel(r, l, sb, y),
            SidebarPanel::Review => self.draw_review_panel(r, l, sb, y),
            SidebarPanel::Outline => self.draw_outline_panel(r, l, sb, y),
            SidebarPanel::Usages => self.draw_usages_panel(r, l, sb, y),
            SidebarPanel::Debug => self.draw_debug_panel(r, l, sb, y),
            SidebarPanel::Make => self.draw_make_panel(r, l, sb, y),
        }
    }

    /// Open a subagent's view (its task, steps and result) as a markdown preview.
    fn open_subagent(&mut self, id: &str) {
        let Some(sub) = self.subagents.values().flatten().find(|s| s.id == id).cloned() else { return };
        if self.open_file(&sub.view) && !self.md_previewing() {
            self.toggle_md_preview();
        }
    }

    fn group_name(&self, id: proto::SessionId) -> Option<String> {
        if let Some(s) = self.session.as_ref().filter(|s| s.id == id) {
            return Some(s.name.clone());
        }
        self.sessions_cache.iter().find(|s| s.id == id).map(|s| s.name.clone())
    }

    /// Finish (commit = true) or abandon the inline session rename.
    fn end_rename(&mut self, commit: bool) {
        if let Some((id, field)) = self.renaming.take() {
            let name = field.text().trim().to_string();
            if commit && !name.is_empty() && Some(&name) != self.group_name(id).as_ref() {
                self.send(ClientMsg::RenameSession { session: id, name });
                self.send(ClientMsg::ListSessions);
            }
        }
        self.redraw();
    }

    /// Keys while renaming in the sidebar (editing keys already went to the field).
    /// Returns false for ⌘ chords so bindings like ⌘Q still work.
    fn rename_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => self.end_rename(true),
            Key::Named(NamedKey::Escape) => self.end_rename(false),
            _ => return !self.mods.super_key(),
        }
        true
    }

    /// The text field that has keyboard focus, if any.
    fn focused_field(&mut self) -> Option<&mut TextField> {
        let editor_focused = self.editor_focused();
        let logs_tab = self.active_tab().filter(|_| self.overlay.is_none() && !editor_focused);
        if self.run_dialog.is_some() {
            return self.run_dialog_field();
        }
        if let Some((_, f)) = &mut self.renaming {
            return Some(f);
        }
        if let Some(t) = &mut self.tree_edit {
            return Some(&mut t.field);
        }
        if let Some(h) = &mut self.hist {
            return Some(&mut h.query);
        }
        if let Some(f) = &mut self.git.wt_new {
            return Some(f);
        }
        if self.git.msg_focus {
            return Some(&mut self.git.message);
        }
        if self.debug.field_focus {
            return Some(&mut self.debug.field);
        }
        if let Some(q) = &mut self.quick {
            return Some(&mut q.query);
        }
        if editor_focused {
            if let Some(f) = &mut self.find {
                match f.focus {
                    0 => return Some(&mut f.query),
                    1 => return Some(&mut f.replace),
                    _ => {}
                }
            }
        }
        if !editor_focused && !self.db.open && !self.dock.open && self.overlay.is_none() {
            if let Some(f) = self.tfind.as_mut().filter(|f| f.focus) {
                return Some(&mut f.query);
            }
        }
        if self.db.open && !editor_focused && self.overlay.is_none() {
            if let Some(f) = self.db.field() {
                return Some(f);
            }
        }
        if self.dock.open && !editor_focused && self.overlay.is_none() {
            if self.dock.filter_focus {
                return Some(&mut self.dock.filter);
            }
            if self.dock.cmd_focus {
                return Some(&mut self.dock.cmd);
            }
        }
        if let Some(v) = logs_tab.and_then(|t| self.logs.get_mut(&t)) {
            if v.open && v.search_focus {
                return Some(&mut v.search);
            }
        }
        self.overlay.as_mut().and_then(|o| o.rename.as_mut())
    }

    /// Give a key to the focused text field. Returns true if it used it.
    fn field_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        let mods = self.mods;
        let Some(field) = self.focused_field() else { return false };
        let out = field.key(ev, mods);
        if out == Outcome::Changed {
            if let Some(h) = &mut self.hist {
                h.sel = 0;
            }
            self.quick_query_changed();
            self.find_changed();
            self.term_find_changed();
            self.logs_query_changed();
            self.docker_query_changed();
        }
        if out != Outcome::Ignored {
            self.redraw();
        }
        out != Outcome::Ignored
    }

    /// Text typed via the IME / pasted: goes to the focused field. Returns false if none.
    fn field_insert(&mut self, text: &str) -> bool {
        let Some(field) = self.focused_field() else { return false };
        field.insert(text);
        if let Some(h) = &mut self.hist {
            h.sel = 0;
        }
        self.quick_query_changed();
        self.find_changed();
        self.term_find_changed();
        self.redraw();
        true
    }

    fn open_menu(&mut self, hit: &Hit, x: f32, y: f32) {
        let items: Vec<(&'static str, MenuAction)> = match *hit {
            Hit::SessionToggle(id) | Hit::SessionNewTab(id) => vec![
                ("Rename Session", MenuAction::RenameSession(id)),
                ("New Tab", MenuAction::NewTab(id)),
                ("Close Session", MenuAction::CloseSession(id)),
            ],
            Hit::Tab(t) | Hit::CloseTab(t) => {
                let Some(sid) = self.session.as_ref().map(|s| s.id) else { return };
                vec![
                    ("Rename Session", MenuAction::RenameSession(sid)),
                    ("Close Tab", MenuAction::CloseTab(t)),
                ]
            }
            Hit::Git(git::GitHit::Worktree(i) | git::GitHit::WorktreeRemove(i)) => {
                self.git.wt_menu = Some(i);
                let mut items = vec![("Open in New Tab", MenuAction::Git(10)), ("Reveal in Finder", MenuAction::Git(11)), ("Copy Path", MenuAction::Git(12))];
                if i != 0 {
                    items.push(("Remove…", MenuAction::Git(13)));
                }
                items
            }
            Hit::Git(git::GitHit::File(ref rel)) => {
                self.git.menu_target = Some(rel.clone());
                let unv = self.git.changes.iter().any(|c| &c.rel == rel && c.status == '?');
                vec![
                    ("Show Diff", MenuAction::Git(0)),
                    ("Open File", MenuAction::Git(1)),
                    ("Copy Path", MenuAction::Git(3)),
                    (if unv { "Delete…" } else { "Rollback…" }, MenuAction::Git(2)),
                ]
            }
            Hit::Pr(prreview::PrHit::Commit(i)) => {
                let Some(c) = self.pr.commits.get(i) else { return };
                self.pr.menu_commit = Some(c.hash.clone());
                vec![
                    ("Compare With Base", MenuAction::Pr(0)),
                    ("Use as Base for Comparisons", MenuAction::Pr(1)),
                    ("Copy Hash", MenuAction::Pr(2)),
                ]
            }
            Hit::RemoteTab(sid, t) => vec![
                ("Rename Session", MenuAction::RenameSession(sid)),
                ("Close Tab", MenuAction::CloseTab(t)),
            ],
            Hit::File(ref p) => return self.open_file_menu(p.clone(), false, x, y),
            Hit::Dir(ref p) => return self.open_file_menu(p.clone(), true, x, y),
            Hit::FilesArea => {
                let Some(root) = self.tree.root.clone() else { return };
                return self.open_file_menu(root, true, x, y);
            }
            _ => return,
        };
        let items = items.into_iter().map(|(t, a)| (t.to_string(), a)).collect();
        self.menu = Some(ContextMenu::new(x, y, items));
        self.redraw();
    }

    fn draw_menu(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(FontArea::Ui);
        let Some(menu) = &self.menu else { return };
        let (items, subs, (mx, my)) = (menu.items.clone(), menu.subs.clone(), self.mouse);
        let pad = (5.0 * l.scale).round();
        let (rw, rh) = (r.width as f32, r.height as f32);
        let (w, h) = menu_size(r, l, &items);
        let x = menu.x.min(rw - w - pad).max(pad);
        let y = menu.y.min(rh - h - pad).max(pad);
        // Clicks anywhere else close the menu.
        self.hits.push((Rect { x: 0.0, y: 0.0, w: rw, h: rh }, Hit::MenuDismiss));
        // Hovering an item with a submenu opens it; hovering another item closes it.
        let rows = menu_rows(r, l, x, y, w, &items);
        let mut open = menu.open_sub;
        if let Some((_, a)) = rows.iter().find(|(rect, _)| rect.contains(mx, my)) {
            open = match a {
                MenuAction::Sub(i) => Some(*i),
                _ => None,
            };
        }
        self.draw_menu_panel(r, l, x, y, w, h, &items, open);
        if let Some(i) = open {
            let parent = rows.iter().find(|(_, a)| *a == MenuAction::Sub(i)).map(|(rect, _)| *rect);
            if let (Some(sub), Some(p)) = (subs.get(i as usize), parent) {
                let (sw, sh) = menu_size(r, l, sub);
                let mut sx = x + w - pad * 0.5;
                if sx + sw > rw - pad {
                    sx = (x - sw + pad * 0.5).max(pad);
                }
                let sy = (p.y - pad).min(rh - sh - pad).max(pad);
                // The panel itself swallows clicks between its items.
                self.hits.push((Rect { x: sx, y: sy, w: sw, h: sh }, Hit::MenuItem(MenuAction::Header)));
                self.draw_menu_panel(r, l, sx, sy, sw, sh, sub, None);
            }
        }
        if let Some(m) = &mut self.menu {
            m.open_sub = open;
        }
    }

    /// One menu panel: background, items and their hit areas.
    #[allow(clippy::too_many_arguments)]
    fn draw_menu_panel(&mut self, r: &mut Renderer, l: &Layout, x: f32, y: f32, w: f32, h: f32, items: &[(String, MenuAction)], open: Option<u8>) {
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (mx, my) = self.mouse;
        let pad = (5.0 * l.scale).round();
        let (lcols, dcols, cols) = menu_cols(items);
        let header_h = (ch * 1.3).round();
        let radius = (8.0 * l.scale).round();
        r.shadow(x, y + 2.0 * l.scale, w, h, radius, 8.0 * l.scale, [0.0, 0.0, 0.0, 0.45]);
        let bg = mix(th.sb_bg, th.sb_fg, 0.07);
        r.rrect(x, y, w, h, radius, mix(th.sb_bg, th.sb_fg, 0.18));
        r.rrect(x + l.scale, y + l.scale, w - 2.0 * l.scale, h - 2.0 * l.scale, radius - l.scale, bg);
        let red = th.ansi[1];
        let (accent, fg, muted, page) = (th.accent, th.sb_fg, th.sb_muted, th.bg);
        for (rect, (label, action)) in menu_rows(r, l, x, y, w, items).into_iter().map(|(rect, _)| rect).zip(items) {
            let (text, detail) = menu_split(label);
            if *action == MenuAction::Header {
                if text.is_empty() {
                    // Separator.
                    r.rect(x + pad + cw, rect.y + header_h / 2.0, w - 2.0 * (pad + cw), l.scale.max(1.0), mix(bg, fg, 0.12));
                } else {
                    r.text(x + pad + cw * 0.5, rect.y + (header_h - ch).max(0.0), &text, muted, false, cols - 2);
                }
                continue;
            }
            let hover = rect.contains(mx, my) || matches!(action, MenuAction::Sub(i) if Some(*i) == open);
            if hover {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * l.scale).round(), accent);
            }
            let destructive =
                matches!(action, MenuAction::CloseSession(_) | MenuAction::CloseTab(_) | MenuAction::Git(2) | MenuAction::File(filemenu::F_TRASH));
            let color = if hover { page } else if destructive { red } else { fg };
            let ty = rect.y + ((rect.h - ch) / 2.0).round();
            r.text(rect.x + cw, ty, &text, color, false, lcols + 1);
            if !detail.is_empty() {
                let dx = rect.x + rect.w - cw * (detail.chars().count() as f32 + 1.0);
                r.text(dx, ty, &detail, if hover { with_alpha(page, 0.75) } else { muted }, false, dcols);
            }
            self.hits.push((rect, Hit::MenuItem(*action)));
        }
    }

    /// Index the dragged tab would take if dropped at y (among the other tabs).
    fn drop_index(&self, id: TabId, y: f32) -> usize {
        self.tab_rects.iter().filter(|(t, r)| *t != id && r.y + r.h / 2.0 < y).count()
    }

    fn icons(&self, r: &Renderer) -> icons::Icons {
        icons::Icons::new(self.cfg.icons.set, r.glyphs.has_nerd_font(), self.cfg.window.theme == config::ThemeName::Nativo)
    }

    fn draw_panel_bar(&mut self, r: &mut Renderer, l: &Layout, sb: Rect, y: f32, h: f32) {
        r.font(FontArea::Sidebar);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (sb_bg, sb_fg, sb_active, muted, accent) = (th.sb_bg, th.sb_fg, th.sb_active, th.sb_muted, th.accent);
        let (mx, my) = self.mouse;
        let rule = mix(sb_bg, sb_fg, 0.1);
        let lw = l.scale.max(1.0);
        r.rect(sb.x, y, sb.w, lw, rule);
        r.rect(sb.x, y + h - lw, sb.w, lw, rule);
        let ic = self.icons(r);
        // In the configured order, each once; none listed: the default.
        let mut order: Vec<SidebarPanel> = Vec::new();
        for p in &self.cfg.sidebar.panels {
            if !order.contains(p) {
                order.push(*p);
            }
        }
        if order.is_empty() {
            order = SidebarPanel::DEFAULT_ORDER.to_vec();
        }
        let buttons: Vec<(&str, Hit)> = order
            .into_iter()
            .map(|p| {
                let icon = match p {
                    SidebarPanel::Files => ic.panel_files(),
                    SidebarPanel::Outline => ic.panel_outline(),
                    SidebarPanel::Usages => ic.panel_usages(),
                    SidebarPanel::Debug => ic.panel_debug(),
                    SidebarPanel::Make => ic.panel_make(),
                    SidebarPanel::History => ic.panel_history(),
                    SidebarPanel::Git => ic.panel_git(),
                    SidebarPanel::Review => ic.panel_review(),
                };
                (icon, Hit::Panel(p))
            })
            .collect();
        // Up to 4 cells a button; narrower when they and the gear don't fit.
        let n = buttons.len() as f32 + 1.0;
        let bw = ((sb.w - 2.0 * cw - (n - 1.0) * cw * 0.5) / n).min(cw * 4.0).max(cw * 2.0).floor();
        // Nerd Font icons are ~1.5 cells wide.
        let scale = self.cfg.sidebar.panel_icon_scale.clamp(0.5, 2.5);
        let ty = y + ((h - ch) / 2.0).round();
        let mut x = sb.x + cw;
        for (icon, hit) in buttons {
            let rect = Rect { x, y: y + lw, w: bw, h: h - 2.0 * lw };
            let active = matches!(&hit, Hit::Panel(p) if self.show_files && *p == self.panel);
            if active {
                r.rect(rect.x, rect.y, rect.w, rect.h, sb_active);
                r.rect(rect.x, rect.y + rect.h - (2.0 * l.scale).round(), rect.w, (2.0 * l.scale).round(), accent);
            } else if rect.contains(mx, my) {
                r.rect(rect.x, rect.y, rect.w, rect.h, mix(sb_bg, sb_active, 0.6));
            }
            let color = if active { accent } else if rect.contains(mx, my) { sb_fg } else { muted };
            r.icon(x, ty, bw, icon, color, scale);
            self.hits.push((rect, hit));
            x += bw + cw * 0.5;
        }
        // Settings, right-aligned.
        let rect = Rect { x: sb.x + sb.w - cw - bw, y: y + lw, w: bw, h: h - 2.0 * lw };
        // A new version: "↑ 0.2.0" just left of the gear.
        if let Some(rel) = &self.updates.available {
            let label = format!("↑ {}", crate::update::fmt(rel.version));
            let n = label.chars().count();
            let pw = (n as f32 + 2.0) * cw;
            let pr = Rect { x: rect.x - pw - cw * 0.5, y: y + h * 0.18, w: pw, h: h * 0.64 };
            if pr.x > x {
                let hover = pr.contains(mx, my);
                r.rrect(pr.x, pr.y, pr.w, pr.h, pr.h / 2.0, with_alpha(accent, if hover { 0.4 } else { 0.22 }));
                r.text(pr.x + cw, ty, &label, if hover { sb_fg } else { accent }, true, n);
                self.hits.push((pr, Hit::Update));
            }
        }
        let hover = rect.contains(mx, my);
        if hover {
            r.rect(rect.x, rect.y, rect.w, rect.h, mix(sb_bg, sb_active, 0.6));
        }
        r.icon(rect.x, ty, bw, ic.settings(), if hover { sb_fg } else { muted }, scale);
        self.hits.push((rect, Hit::Settings));
    }

    /// Panel header: "TITLE detail…" with the detail's tail kept visible.
    fn panel_header(&self, r: &mut Renderer, x0: f32, y: f32, inner: usize, title: &str, detail: &str) {
        let cw = r.glyphs.cell_w;
        let used_px = r.label(x0, y, title, self.theme.sb_muted, true, inner);
        if detail.is_empty() {
            return;
        }
        let used = (used_px / cw).ceil() as usize;
        let max = inner.saturating_sub(used + 1);
        let count = detail.chars().count();
        let shown: String = if count > max {
            let tail: String = detail.chars().skip(count - max.saturating_sub(1)).collect();
            format!("…{tail}")
        } else {
            detail.to_string()
        };
        r.label(x0 + used_px + cw, y, &shown, self.theme.accent, false, max);
    }

    fn draw_files_panel(&mut self, r: &mut Renderer, l: &Layout, sb: Rect, y: f32) {
        r.font(FontArea::Files);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (sb_bg, sb_fg, sb_active, muted, accent) = (th.sb_bg, th.sb_fg, th.sb_active, th.sb_muted, th.accent);
        let x0 = sb.x + cw;
        let inner = ((sb.w - 2.0 * cw) / cw).floor().max(4.0) as usize;
        let (mx, my) = self.mouse;
        let root = self.tree.root.clone();
        let detail = root.as_ref().map(|p| tilde(p)).unwrap_or_default();
        self.panel_header(r, x0, y, inner, "FILES", &detail);
        self.hits.push((Rect { x: sb.x, y, w: sb.w, h: ch }, Hit::FilesHeader));
        let top = y + ch * 1.35;
        let bottom = sb.h - ch * 0.5;
        self.files_rect = Rect { x: sb.x, y: top, w: sb.w, h: (bottom - top).max(0.0) };
        let visible = ((bottom - top) / ch).floor().max(0.0) as usize;
        self.hits.push((self.files_rect, Hit::FilesArea));
        let mut rows = self.tree.rows();
        // The name being typed: in place of a renamed entry, or a new row
        // at the top of the folder it goes in.
        let mut edit_row = None;
        if let Some(edit) = &self.tree_edit {
            if let Some(p) = edit.renaming() {
                edit_row = rows.iter().position(|r| r.entry.path == p);
            } else if let Some((dir, is_dir)) = edit.new_in() {
                let (at, depth) = if root.as_deref() == Some(dir) {
                    (0, 0)
                } else {
                    match rows.iter().position(|r| r.entry.path == dir) {
                        Some(i) => (i + 1, rows[i].depth + 1),
                        None => (0, 0),
                    }
                };
                let entry = filetree::Entry { name: String::new(), path: dir.join("\0"), is_dir };
                rows.insert(at, filetree::Row { depth, entry, expanded: false });
                edit_row = Some(at);
            }
        }
        let max_scroll = rows.len().saturating_sub(visible);
        self.tree.scroll = self.tree.scroll.min(max_scroll);
        if let Some(i) = edit_row {
            if i < self.tree.scroll {
                self.tree.scroll = i;
            } else if i >= self.tree.scroll + visible.max(1) {
                self.tree.scroll = (i + 1).saturating_sub(visible.max(1));
            }
        }
        if rows.is_empty() {
            let msg = if root.is_some() { "(empty)" } else { "(waiting for cwd…)" };
            r.text(x0, top, msg, muted, false, inner);
        }
        let ic = self.icons(r);
        let guide = mix(sb_bg, sb_fg, 0.16);
        let lw = l.scale.max(1.0);
        const INDENT: usize = 2;
        for (i, row) in rows.iter().skip(self.tree.scroll).take(visible).enumerate() {
            let ry = top + i as f32 * ch;
            let rect = Rect { x: sb.x, y: ry, w: sb.w, h: ch };
            if rect.contains(mx, my) {
                r.rect(sb.x + l.scale * 4.0, ry, sb.w - l.scale * 8.0, ch, mix(sb_bg, sb_active, 0.6));
            }
            // Icons sit between the chevron and the name, bigger than the text.
            let icon_scale = self.cfg.sidebar.file_icon_scale.clamp(0.5, 2.5);
            let icon_w = 2.25 * cw;
            let icon_x = |x: f32| x + 1.5 * cw;
            // Children are tabbed one level in per depth, with a guide line per ancestor.
            let depth = row.depth.min(inner.saturating_sub(6) / INDENT);
            for d in 0..depth {
                let gx = (x0 + (d * INDENT) as f32 * cw + cw * 0.5).round();
                r.rect(gx, ry, lw, ch, guide);
            }
            let x = x0 + (depth * INDENT) as f32 * cw;
            let room = inner.saturating_sub(depth * INDENT);
            let e = &row.entry;
            let field = self.tree_edit.as_ref().filter(|_| edit_row == Some(i + self.tree.scroll)).map(|t| t.field.clone());
            if let Some(field) = field {
                // Inline text field in place of the name.
                let typed = field.text();
                if e.is_dir {
                    r.icon(icon_x(x), ry, icon_w, ic.folder(false), accent, icon_scale);
                } else {
                    let (glyph, color) = ic.file(if typed.is_empty() { &e.name } else { &typed });
                    r.icon(icon_x(x), ry, icon_w, glyph, color.map(parse_color).unwrap_or(muted), icon_scale);
                }
                let fx = x + 4.0 * cw;
                let fw = (sb.x + sb.w - cw * 0.6 - fx).max(cw * 4.0);
                let rad = (4.0 * l.scale).round();
                r.rrect(fx - cw * 0.4, ry, fw + cw * 0.4, ch, rad, accent);
                r.rrect(fx - cw * 0.4 + l.scale, ry + l.scale, fw + cw * 0.4 - 2.0 * l.scale, ch - 2.0 * l.scale, rad, sb_bg);
                let cells = ((fw / cw).floor() as usize).saturating_sub(1);
                field.draw(r, fx, ry, cells, sb_fg, accent, false);
                self.hits.push((rect, Hit::TreeEditField));
            } else if e.is_dir {
                r.text(x, ry, ic.chevron(row.expanded), muted, false, 1);
                r.icon(icon_x(x), ry, icon_w, ic.folder(row.expanded), accent, icon_scale);
                // A folder holding uncommitted changes: tinted name and a dot.
                let mark = self.git.dir_marks.get(&e.path).map(|&st| git::mark_symbol(st, th).1);
                let name_color = mark.map_or(sb_fg, |c| mix(sb_fg, c, 0.45));
                let w = r.label(x + 4.0 * cw, ry, &e.name, name_color, false, room.saturating_sub(6));
                if let Some(c) = mark {
                    let d = (ch * 0.28).round().max(3.0);
                    r.rrect(x + 4.0 * cw + w + cw * 0.6, ry + ((ch - d) / 2.0).round(), d, d, d / 2.0, with_alpha(c, 0.8));
                }
                self.hits.push((rect, Hit::Dir(e.path.clone())));
            } else {
                let (glyph, color) = ic.file(&e.name);
                let icon_color = color.map(parse_color).unwrap_or(muted);
                r.icon(icon_x(x), ry, icon_w, glyph, icon_color, icon_scale);
                let mut name_color = mix(sb_fg, muted, 0.25);
                // Uncommitted change: + added, ± modified, left of the icon.
                if let Some(&st) = self.git.file_marks.get(&e.path) {
                    let (sym, c) = git::mark_symbol(st, th);
                    r.text(x, ry, sym, c, true, 1);
                    name_color = mix(sb_fg, c, 0.5);
                }
                r.label(x + 4.0 * cw, ry, &e.name, name_color, false, room.saturating_sub(4));
                self.hits.push((rect, Hit::File(e.path.clone())));
            }
        }
        // Scrollbar.
        if max_scroll > 0 {
            let track = bottom - top;
            let thumb = (track * visible as f32 / rows.len() as f32).max(ch);
            let ty = top + (track - thumb) * self.tree.scroll as f32 / max_scroll as f32;
            let sx = match self.sidebar_pos {
                SidebarPosition::Left => sb.x + sb.w - 5.0 * l.scale,
                SidebarPosition::Right => sb.x + 2.0 * l.scale,
            };
            r.rect(sx, ty, 3.0 * l.scale, thumb, with_alpha(muted, 0.6));
        }
    }

    fn block_color(&self, b: Option<&BlockInfo>) -> Rgba {
        match b.map(|b| (b.duration_ms.is_some(), b.exit)) {
            Some((false, _)) => self.theme.accent,
            Some((true, Some(0))) => self.theme.ansi[2],
            Some((true, Some(_))) => self.theme.ansi[1],
            Some((true, None)) | None => self.theme.sb_muted,
        }
    }

    /// Command separation: a status bar in the left gutter spanning each command
    /// and its output, and a rule under the output of every finished command.
    fn draw_blocks(&self, r: &mut Renderer, l: &Layout, f: &Frame, rows: u16, ys: &[f32]) {
        if f.marks.is_empty() {
            return;
        }
        let ch = r.glyphs.cell_h;
        let line = l.scale.round().max(1.0);
        let blocks = self.blocks.get(&f.tab);
        let mut ids: Vec<u16> = Vec::new();
        for m in &f.marks {
            if !ids.contains(&m.id) {
                ids.push(m.id);
            }
        }
        let right = if self.pane_group().is_some() { l.right } else { l.right - self.cfg.window.padding * l.scale };
        for id in ids {
            let start = f.marks.iter().find(|m| m.id == id && !m.end).map(|m| m.row);
            let end = f.marks.iter().filter(|m| m.id == id && m.end).map(|m| m.row).max();
            let info = blocks.and_then(|v| v.iter().rev().find(|b| (b.id & 0xFFFF) as u16 == id));
            let running = info.is_some_and(|b| b.duration_ms.is_none());
            let s = start.unwrap_or(0);
            let e = end.unwrap_or(if running { f.cursor.1.max(s) } else { rows.saturating_sub(1) });
            if s >= rows {
                continue;
            }
            let e = e.min(rows - 1);
            let color = self.block_color(info);
            let y0 = ys[s as usize].max(l.grid_y);
            let y1 = ys[e as usize] + ch;
            if y1 <= l.grid_y {
                continue;
            }
            let bar_w = (2.0 * l.scale).round();
            let bar_x = l.term.x + ((self.cfg.window.padding * l.scale - bar_w) / 2.0).max(0.0);
            r.rect(bar_x, y0 + line, bar_w, (y1 - y0 - 2.0 * line).max(line), with_alpha(color, 0.85));
            if end.is_some() && e + 1 < rows {
                // Centre the rule in the gap before the next row.
                let gap = ys[e as usize + 1] - y1;
                let y = (y1 + (gap - line) / 2.0).round();
                if y >= l.grid_y {
                    r.rect(l.grid_x, y, right - l.grid_x, line, mix(self.theme.bg, self.theme.fg, 0.14));
                }
            }
        }
    }

    /// Sidebar bottom panel: the active tab's cells, newest first. Every
    /// command the shell ran is a cell (number, start time, status,
    /// duration); the cells a REPL ran inside one (IPython's `In [n]`) are
    /// listed under it, indented.
    fn draw_history_panel(&mut self, r: &mut Renderer, l: &Layout, sb: Rect, y: f32) {
        r.font(FontArea::Files);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (sb_bg, sb_fg, sb_active, muted) = (th.sb_bg, th.sb_fg, th.sb_active, th.sb_muted);
        let x0 = sb.x + cw;
        let inner = ((sb.w - 2.0 * cw) / cw).floor().max(4.0) as usize;
        let (mx, my) = self.mouse;
        let all: Vec<BlockInfo> = self.active_tab().and_then(|t| self.blocks.get(&t)).cloned().unwrap_or_default();
        let rows = cell_rows(&all);
        let used = r.text(x0, y, "CELLS ", muted, true, inner);
        let hint = format!("{} · ⌘R", rows.len());
        let hn = hint.chars().count();
        if used + hn < inner {
            r.text(x0 + (inner - hn) as f32 * cw, y, &hint, muted, false, hn);
        }
        let top = y + ch * 1.35;
        let bottom = sb.h - ch * 0.5;
        self.files_rect = Rect { x: sb.x, y: top, w: sb.w, h: (bottom - top).max(0.0) };
        let visible = ((bottom - top) / ch).floor().max(0.0) as usize;
        self.hist_scroll = self.hist_scroll.min(rows.len().saturating_sub(visible));
        if rows.is_empty() {
            let msg = if self.cfg.shell.integration { "(no cells yet)" } else { "(shell integration off)" };
            r.text(x0, top, msg, muted, false, inner);
        }
        // Width of the number column, so commands line up.
        let num_w = rows.iter().map(|c| c.label.chars().count()).max().unwrap_or(0);
        for (i, c) in rows.iter().skip(self.hist_scroll).take(visible).enumerate() {
            let b = &all[c.index];
            let ry = top + i as f32 * ch;
            let rect = Rect { x: sb.x, y: ry, w: sb.w, h: ch };
            if rect.contains(mx, my) {
                r.rect(sb.x + l.scale * 4.0, ry, sb.w - l.scale * 8.0, ch, mix(sb_bg, sb_active, 0.6));
            }
            let (icon, color) = match (b.duration_ms, b.exit) {
                (None, _) => ("●", self.theme.accent),
                (Some(_), Some(0)) => ("✓", self.theme.ansi[2]),
                (Some(_), Some(_)) => ("✗", self.theme.ansi[1]),
                (Some(_), None) => ("·", muted),
            };
            let mut x = x0;
            if c.nested {
                r.text(x, ry, if c.last_child { "└" } else { "├" }, with_alpha(muted, 0.6), false, 1);
                x += 2.0 * cw;
            }
            r.text(x, ry, icon, color, true, 1);
            x += 2.0 * cw;
            let dur = b.duration_ms.map(fmt_duration).unwrap_or_else(|| "…".into());
            let dn = dur.chars().count();
            let end_cells = inner.saturating_sub(dn + 1);
            let mut col = ((x - x0) / cw).round() as usize;
            // Start time: a nested cell's (seconds apart) only when there is room.
            let time = logparse::fmt_time(b.started as i64);
            let time = &time[..8];
            if col + 9 + 8 < end_cells || (!c.nested && col + 9 + 4 < end_cells) {
                r.text(x, ry, time, muted, false, 8);
                x += 9.0 * cw;
                col += 9;
            }
            if col + num_w + 2 < end_cells {
                let label = format!("{:>w$}", c.label, w = num_w);
                r.text(x, ry, &label, with_alpha(muted, 0.8), false, num_w);
                x += (num_w + 1) as f32 * cw;
                col += num_w + 1;
            }
            let room = end_cells.saturating_sub(col + 1);
            r.text(x, ry, &cell_title(&b.command), sb_fg, false, room);
            r.text(x0 + (inner - dn) as f32 * cw, ry, &dur, muted, false, dn);
            self.hits.push((rect, Hit::Block(b.id)));
        }
    }

    /// Global history search overlay (⌘R).
    fn draw_hist(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(FontArea::Ui);
        let Some(h) = &self.hist else { return };
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (w, hgt) = (r.width as f32, r.height as f32);
        r.rect(0.0, 0.0, w, hgt, [0.0, 0.0, 0.0, 0.45]);
        let items = h.filtered();
        let cols = ((w / cw) as usize).saturating_sub(8).clamp(30, 90);
        let max_rows = (((hgt - l.top - ch * 6.0) / ch) as usize / 2).clamp(3, 14);
        let shown = items.len().min(max_rows).max(1);
        let bw = cols as f32 * cw + 2.0 * cw;
        let bh = (shown * 2 + 4) as f32 * ch;
        let bx = (w - bw) / 2.0;
        let by = l.top + ch * 2.0;
        r.rect(bx - l.scale, by - l.scale, bw + 2.0 * l.scale, bh + 2.0 * l.scale, mix(th.sb_bg, th.sb_fg, 0.2));
        r.rect(bx, by, bw, bh, th.sb_bg);
        let x0 = bx + cw;
        let mut y = by + ch * 0.5;
        let used = r.text(x0, y, "History ", th.sb_fg, true, cols);
        h.query.draw(r, x0 + used as f32 * cw, y, cols.saturating_sub(used + 22), th.accent, th.accent, false);
        let hint = "⏎ insert  ↑↓  esc";
        let hn = hint.chars().count();
        r.text(x0 + (cols - hn) as f32 * cw, y, hint, th.sb_muted, false, hn);
        y += ch * 1.5;
        if items.is_empty() {
            let msg = if !h.loaded { "loading…" } else if h.entries.is_empty() { "no history yet" } else { "no matches" };
            r.text(x0, y, msg, th.sb_muted, false, cols);
        }
        // Keep the selection in view.
        let first = h.sel.saturating_sub(max_rows - 1);
        let mut hits = Vec::new();
        for (i, e) in items.iter().enumerate().skip(first).take(max_rows) {
            let rect = Rect { x: bx, y, w: bw, h: ch * 2.0 };
            if i == h.sel {
                r.rect(bx + l.scale * 4.0, y, bw - l.scale * 8.0, ch * 2.0, th.sb_active);
                r.rect(bx + l.scale * 4.0, y, 3.0 * l.scale, ch * 2.0, th.accent);
            } else if rect.contains(self.mouse.0, self.mouse.1) {
                r.rect(bx + l.scale * 4.0, y, bw - l.scale * 8.0, ch * 2.0, mix(th.sb_bg, th.sb_active, 0.5));
            }
            let (icon, color) = match e.exit {
                Some(0) => ("✓", th.ansi[2]),
                Some(_) => ("✗", th.ansi[1]),
                None => ("·", th.sb_muted),
            };
            r.text(x0, y, icon, color, true, 1);
            let ago = fmt_ago(e.ts);
            let an = ago.chars().count();
            r.text(x0 + 2.0 * cw, y, &e.command, th.sb_fg, true, cols.saturating_sub(an + 4));
            r.text(x0 + (cols - an) as f32 * cw, y, &ago, th.sb_muted, false, an);
            let mut sub = e.cwd.as_ref().map(|c| tilde(c)).unwrap_or_default();
            sub.push_str(&format!("  ·  {}", e.session));
            if let Some(d) = e.duration_ms {
                sub.push_str(&format!("  ·  {}", fmt_duration(d)));
            }
            if let Some(code) = e.exit.filter(|c| *c != 0) {
                sub.push_str(&format!("  ·  exit {code}"));
            }
            r.text(x0 + 2.0 * cw, y + ch, &sub, th.sb_muted, false, cols - 2);
            hits.push((rect, Hit::HistItem(i)));
            y += ch * 2.0;
        }
        self.hits.extend(hits);
    }

    fn draw_overlay(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(FontArea::Ui);
        let Some(ov) = &self.overlay else { return };
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (w, h) = (r.width as f32, r.height as f32);
        r.rect(0.0, 0.0, w, h, [0.0, 0.0, 0.0, 0.45]);

        let cols = ((w / cw) as usize).saturating_sub(8).clamp(30, 76);
        let n = ov.sessions.len().max(1);
        let rows = n * 2 + 3;
        let bw = cols as f32 * cw + 2.0 * cw;
        let bh = rows as f32 * ch;
        let bx = (w - bw) / 2.0;
        let by = (l.top + ch * 2.0).min((h - bh) / 2.0).max(l.top);
        r.rect(bx - l.scale, by - l.scale, bw + 2.0 * l.scale, bh + 2.0 * l.scale, mix(th.sb_bg, th.sb_fg, 0.2));
        r.rect(bx, by, bw, bh, th.sb_bg);

        let x0 = bx + cw;
        let mut y = by + ch * 0.5;
        r.text(x0, y, "Sessions", th.sb_fg, true, cols);
        let hint = "⏎ attach  n new  r rename  x kill  esc";
        let hn = hint.chars().count().min(cols.saturating_sub(10));
        r.text(x0 + (cols - hn) as f32 * cw, y, hint, th.sb_muted, false, hn);
        y += ch * 1.5;

        if ov.sessions.is_empty() {
            r.text(x0, y, "loading…", th.sb_muted, false, cols);
        }
        let current = self.session.as_ref().map(|s| s.id);
        let mut hits = Vec::new();
        for (i, s) in ov.sessions.iter().enumerate() {
            let rect = Rect { x: bx, y, w: bw, h: ch * 2.0 };
            let selected = i == ov.sel;
            if selected {
                r.rect(bx + l.scale * 4.0, y, bw - l.scale * 8.0, ch * 2.0, th.sb_active);
                r.rect(bx + l.scale * 4.0, y, 3.0 * l.scale, ch * 2.0, th.accent);
            } else if rect.contains(self.mouse.0, self.mouse.1) {
                r.rect(bx + l.scale * 4.0, y, bw - l.scale * 8.0, ch * 2.0, mix(th.sb_bg, th.sb_active, 0.5));
            }
            let is_current = Some(s.id) == current;
            let dot = if is_current { "●" } else if s.clients > 0 { "◉" } else { "○" };
            r.text(x0, y, dot, if is_current { th.accent } else { th.sb_muted }, false, 1);
            match (&ov.rename, selected) {
                (Some(field), true) => {
                    field.draw(r, x0 + 2.0 * cw, y, cols / 2, th.sb_fg, th.accent, true);
                }
                _ => {
                    r.text(x0 + 2.0 * cw, y, &s.name, th.sb_fg, true, cols / 2);
                }
            }
            let meta = format!(
                "{} tab{}{}",
                s.tabs.len(),
                if s.tabs.len() == 1 { "" } else { "s" },
                if s.clients > 0 { format!(" · {} attached", s.clients) } else { String::new() }
            );
            let mn = meta.chars().count();
            r.text(x0 + cols.saturating_sub(mn) as f32 * cw, y, &meta, th.sb_muted, false, mn);
            let titles: Vec<String> = s.tabs.iter().take(6).map(|t| t.title.clone()).collect();
            let cwd = s
                .tabs
                .iter()
                .find(|t| Some(t.id) == s.active_tab)
                .and_then(|t| t.cwd.as_ref())
                .map(|c| tilde(c))
                .unwrap_or_default();
            let sub = format!("{cwd}  ·  {}", titles.join(", "));
            r.text(x0 + 2.0 * cw, y + ch, &sub, th.sb_muted, false, cols - 2);
            hits.push((rect, Hit::Overlay(i)));
            y += ch * 2.0;
        }
        self.hits.extend(hits);
    }

    fn draw_status(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(FontArea::Ui);
        let Some((msg, t)) = &self.status else { return };
        if t.elapsed() > Duration::from_secs(3) {
            self.status = None;
            return;
        }
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let n = msg.chars().count().min(((l.term.w / cw) as usize).saturating_sub(4));
        let x = l.term.x + l.term.w - (n as f32 + 3.0) * cw;
        let y = r.height as f32 - ch * 2.2;
        r.rect(x, y, (n as f32 + 2.0) * cw, ch * 1.4, self.theme.sb_active);
        r.text(x + cw, y + ch * 0.2, msg, self.theme.sb_fg, false, n);
    }
}

impl App {
    /// Keep the traffic lights centred in the taller title bar.
    fn place_traffic_lights(&self) {
        if let Some(w) = &self.window {
            if self.titlebar_h > 28.0 {
                macwin::place_traffic_lights(w, self.titlebar_h as f64, 14.0);
            }
        }
    }

    /// Open config.toml in wicterm's own editor (creating it from the
    /// example first). Saving it applies the changes within a second.
    fn open_config(&mut self) {
        let path = Config::path();
        if !path.exists() {
            if let Some(p) = path.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            if let Err(e) = std::fs::write(&path, config::EXAMPLE) {
                self.toast(format!("could not create {}: {e}", path.display()));
                return;
            }
        }
        self.open_file(&path);
    }
}

fn mtime() -> Option<SystemTime> {
    std::fs::metadata(Config::path()).and_then(|m| m.modified()).ok()
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("wicterm")
            .with_inner_size(LogicalSize::new(self.cfg.window.width, self.cfg.window.height))
            .with_min_inner_size(LogicalSize::new(360, 200));
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs = attrs
                .with_titlebar_transparent(true)
                .with_fullsize_content_view(true)
                .with_title_hidden(true);
        }
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.fatal = Some(format!("window: {e}"));
                el.exit();
                return;
            }
        };
        window.set_ime_allowed(true);
        if self.cfg.window.theme.titlebar_tabs() || self.style.status_bar_title {
            self.titlebar_h = TAB_BAR_H;
            macwin::place_traffic_lights(&window, TAB_BAR_H as f64, 14.0);
        }
        self.apply_icon();
        let scale = window.scale_factor() as f32;
        let glyphs = Glyphs::new(&self.face_specs(scale), &self.cfg.font.fallback);
        match Renderer::new(window.clone(), glyphs) {
            Ok(r) => self.r = Some(r),
            Err(e) => {
                self.fatal = Some(format!("GPU init failed: {e:#}"));
                el.exit();
                return;
            }
        }
        self.window = Some(window);
        subagents::spawn(self.proxy.clone());
        // Put the `wicterm` command on the PATH (silently; only when it needs no password).
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            if let shellcmd::Outcome::Linked(p) = shellcmd::ensure() {
                let _ = proxy.send_event(UserEvent::Message(format!("`wicterm` command installed ({})", p.display())));
            }
        });
        if let Err(e) = self.connect() {
            self.fatal = Some(format!("{e:#}"));
            el.exit();
            return;
        }
        self.restore_state();
        self.agent_listener = agent::listen(self.proxy.clone());
        self.redraw();
    }

    fn user_event(&mut self, el: &ActiveEventLoop, ev: UserEvent) {
        match ev {
            UserEvent::Ping(n) => PONG.store(n, std::sync::atomic::Ordering::Relaxed),
            UserEvent::Server(msg) => self.on_server(msg, el),
            UserEvent::Lsp(ev) => self.on_lsp(ev),
            UserEvent::Agent(req) => self.on_agent(req),
            UserEvent::FileChanged(p) => self.on_file_changed(p),
            UserEvent::Git(s) => self.on_git(*s),
            UserEvent::GitDone(d) => self.on_git_done(d),
            UserEvent::GitBase(b) => self.on_git_base(b),
            UserEvent::Update(ev) => self.on_update(ev),
            UserEvent::Pr(ev) => self.on_pr(ev),
            UserEvent::Usages(done) => self.on_usages_scan(done),
            UserEvent::Debug(ev) => self.on_debug(ev),
            UserEvent::Message(m) => self.toast(m),
            UserEvent::Logs(b) => self.on_logs(b),
            UserEvent::Tests(b) => self.on_tests(b),
            UserEvent::Docker(ev) => self.on_docker(ev),
            UserEvent::Db(ev) => self.on_db(ev),
            UserEvent::Index(root, n) => self.on_index(root, n),
            UserEvent::Symbols(q, hits) => self.on_symbols(q, hits),
            UserEvent::RunScan(b) => {
                let (root, configs) = *b;
                self.on_run_scan(root, configs);
            }
            UserEvent::Subagents(s) => {
                self.subagents = s;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            UserEvent::Resync => self.send(ClientMsg::Resync),
            UserEvent::Disconnected => {
                self.fatal = Some("lost connection to the wicterm daemon".into());
                el.exit();
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if let Some(a) = self.pending_action.take() {
            self.action(&a, el);
        }
        // The tab list shows every session, so keep the list fresh.
        if self.sidebar_visible && self.last_sessions_req.elapsed() >= Duration::from_secs(2) {
            self.last_sessions_req = Instant::now();
            self.send(ClientMsg::ListSessions);
        }
        if self.last_cfg_check.elapsed() >= Duration::from_secs(1) {
            self.check_config();
            self.check_files();
            self.save_state();
            self.update_watch();
            self.git_tick(false);
            self.pr_tick(false);
            self.update_tick();
            self.logs_tick();
            self.tests_tick();
            self.docker_tick();
            self.db_tick();
            // Keep the file tree fresh even when nothing else happens.
            if self.show_files && self.sidebar_visible {
                self.redraw();
            }
        }
        let mut next = self.last_cfg_check + Duration::from_secs(1);
        if let Some(t) = self.bell_until {
            if Instant::now() < t {
                next = next.min(t);
            } else {
                self.bell_until = None;
                self.redraw();
            }
        }
        if let Some((_, t)) = &self.status {
            next = next.min(*t + Duration::from_millis(3050));
        }
        if let Some(t) = self.hover_tick() {
            next = next.min(t);
        }
        if let Some(t) = self.blink_tick() {
            next = next.min(t);
        }
        if let Some(t) = self.term_find_tick() {
            next = next.min(t);
        }
        if let Some(t) = self.outline_tick() {
            next = next.min(t);
        }
        if let Some(t) = self.run_tick() {
            next = next.min(t);
        }
        if let Some(t) = self.watch_tick() {
            next = next.min(t);
        }
        if let Some(t) = self.tests_timer() {
            next = next.min(t);
        }
        if let Some(t) = self.make_timer() {
            next = next.min(t);
        }
        el.set_control_flow(ControlFlow::WaitUntil(next));
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                if self.confirm_exit() {
                    self.send(ClientMsg::Detach);
                    el.exit();
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.r {
                    r.resize(size.width, size.height);
                }
                self.sync_size(false);
                self.place_traffic_lights();
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => self.apply_font(),
            WindowEvent::Focused(f) => {
                self.focused = f;
                self.last_focus = Instant::now();
                if self.mouse_mode() & mode::FOCUS_REPORT != 0 {
                    let seq = if f { "\x1b[I" } else { "\x1b[O" };
                    self.type_text(seq);
                }
                self.redraw();
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
                self.update_cursor_icon();
                if self.cell_at(self.mouse.0, self.mouse.1).is_some() {
                    self.redraw(); // the ⌘ link underline
                }
            }
            WindowEvent::Ime(Ime::Preedit(text, cursor)) => {
                self.preedit = (!text.is_empty()).then(|| (text, cursor.map(|c| c.1)));
                self.redraw();
            }
            WindowEvent::Ime(Ime::Disabled) => {
                self.preedit = None;
                self.redraw();
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                self.preedit = None;
                if self.field_insert(&text) || self.overlay.is_some() {
                } else if self.editor_focused() {
                    self.editor_insert(&text);
                } else if self.docker_visible() || self.db_visible() {
                    // Never type into the shell hidden behind the Docker or database view.
                } else {
                    self.type_text(&text);
                }
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                // A focused text field gets editing keys (and ⌘A/C/X/V) first.
                if self.field_key(&event) {
                    return;
                }
                if self.overlay.is_none() && self.quick.is_none() && self.term_find_key(&event) {
                    return;
                }
                if self.run_dialog.is_some() {
                    self.run_dialog_key(&event);
                    return;
                }
                if self.renaming.is_some() && self.rename_key(&event) {
                    return;
                }
                if self.tree_edit.is_some() && self.tree_edit_key(&event) {
                    return;
                }
                if self.git_key(&event) || self.debug_key(&event) {
                    return;
                }
                let modal = self.overlay.is_some() || self.hist.is_some() || self.quick.is_some() || self.menu.is_some();
                if !modal && self.renaming.is_none() && self.pr_key(&event) {
                    return;
                }
                if self.quick.is_some() && !self.mods.super_key() {
                    self.quick_key(&event);
                    return;
                }
                // The editor gets keys before the bindings (⌘C/⌘V/⌘Z/⌘S… are editing there).
                let modal = self.overlay.is_some() || self.hist.is_some() || self.quick.is_some() || self.menu.is_some();
                if self.editor_focused() && !modal && self.review_key(&event) {
                    return;
                }
                if self.find_focused() && !modal {
                    // Typing in the find bar: Enter/Esc/Tab here, never into the file.
                    if self.find_key(&event) {
                        return;
                    }
                } else if self.editor_focused() && !modal && self.editor_key(&event) {
                    return;
                }
                if !modal && self.db_key(&event) {
                    return;
                }
                if !modal && self.docker_key(&event) {
                    return;
                }
                if !modal && self.tests_key(&event) {
                    return;
                }
                if !modal && self.logs_key(&event) {
                    return;
                }
                if self.menu.is_some() {
                    if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                        self.menu = None;
                        self.redraw();
                        return;
                    }
                }
                // Bindings first (⌘ chords keep working while the overlay is open).
                if let Some(ch) = input::chord(&event, self.mods) {
                    if let Some(action) = self.bindings.get(&ch).cloned() {
                        let modal = self.overlay.is_some() || self.hist.is_some() || self.quick.is_some();
                        // F7/F8/F9 step only while debugging; otherwise they reach the terminal.
                        let idle_step = action.starts_with("debug_") && !self.debug_active();
                        if (!modal || self.mods.super_key()) && !idle_step {
                            if action == "sessions" && self.overlay.is_some() {
                                self.overlay = None;
                                self.redraw();
                            } else if action == "history" && self.hist.is_some() {
                                self.hist = None;
                                self.redraw();
                            } else {
                                self.action(&action, el);
                            }
                            return;
                        }
                    }
                }
                if self.hist.is_some() {
                    self.hist_key(&event);
                    return;
                }
                if self.overlay.is_some() {
                    self.overlay_key(&event);
                    return;
                }
                if self.editor_focused() {
                    return; // never leak editor keys to the shell
                }
                if self.edit_key(&event) {
                    return;
                }
                let m = self.mouse_mode();
                let agent = self.active_tab_info().is_some_and(|t| watch::agent_of(t.process.as_deref(), &t.title).is_some());
                let modes = input::KeyModes { app_cursor: m & mode::APP_CURSOR != 0, kitty: m & mode::KITTY_KEYS != 0, agent };
                self.expected_cursor = None;
                if let Some(bytes) = input::key_bytes(&event, self.mods, modes, self.cfg.window.option_as_alt) {
                    if let Some(tab) = self.active_tab() {
                        self.selection = None;
                        self.send(ClientMsg::Input { tab, data: bytes });
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let old = self.mouse;
                self.mouse = (position.x as f32, position.y as f32);
                if !self.files.is_empty() {
                    self.hover_moved(self.mouse.0, self.mouse.1);
                }
                self.update_cursor_icon();
                if self.mods.super_key() && self.cell_at(self.mouse.0, self.mouse.1) != self.cell_at(old.0, old.1) {
                    self.redraw(); // the ⌘ link underline follows the mouse
                }
                // The faint breakpoint dot follows the mouse along the gutter.
                if let (Some(g), Some(r)) = (self.editor_geom, self.r.as_ref()) {
                    let (cw, ch) = r.cell(FontArea::Editor);
                    let row = |(x, y): (f32, f32)| {
                        (g.text.contains(x, y) && x < g.x0 - cw * 0.5).then(|| ((y - g.text.y) / ch).floor() as i32)
                    };
                    if row(old) != row(self.mouse) {
                        self.redraw();
                    }
                }
                if self.selecting {
                    if let (Some(c), Some((a, _))) = (self.sel_cell_at(self.mouse), self.selection) {
                        self.selection = Some((a, self.to_abs(c)));
                        self.redraw();
                    }
                    self.selection_autoscroll();
                } else if self.mouse_buttons & 1 != 0
                    && self.mouse_mode() & (mode::MOUSE_DRAG | mode::MOUSE_MOTION) != 0
                {
                    let (a, b) = (self.cell_at(old.0, old.1), self.cell_at(self.mouse.0, self.mouse.1));
                    if let (Some(a), Some(b)) = (a, b) {
                        if a != b {
                            self.report_mouse(32, b, true);
                        }
                    }
                } else if self.mouse_buttons == 0
                    && self.mouse_mode() & mode::MOUSE_MOTION != 0
                    && !self.mods.shift_key()
                {
                    // Any-motion tracking (1003): moves with no button held.
                    let (a, b) = (self.cell_at(old.0, old.1), self.cell_at(self.mouse.0, self.mouse.1));
                    if let Some(b) = b.filter(|b| Some(*b) != a) {
                        self.report_mouse(35, b, true);
                    }
                }
                if self.sidebar_drag {
                    if let Some(cells) = self.sidebar_width_at(self.mouse.0) {
                        if cells != self.sidebar_width {
                            self.sidebar_width = cells;
                            self.sync_size(false);
                            self.redraw();
                        }
                    }
                } else if let Some(p) =
                    self.files.get_mut(self.active_file).and_then(|e| e.preview.as_mut()).filter(|p| p.drag.is_some())
                {
                    p.bar_drag(self.mouse.1);
                    self.redraw();
                } else if self.panes.drag.is_some() {
                    self.pane_drag_to(self.mouse.0, self.mouse.1);
                } else if self.split_drag {
                    if let Some(l) = self.layout() {
                        let avail = (l.term.h - l.top).max(1.0);
                        self.split = ((self.mouse.1 - l.top) / avail).clamp(0.15, 0.9);
                        self.redraw();
                    }
                } else if self.editor_selecting {
                    self.editor_drag(self.mouse.0, self.mouse.1);
                } else if self.layout().and_then(|l| l.editor.zip(l.divider)).is_some_and(|(e, d)| {
                    let (mx, my) = self.mouse;
                    e.contains(mx, my) || d.contains(mx, my) || e.contains(old.0, old.1) || d.contains(old.0, old.1)
                }) {
                    self.redraw();
                }
                if self.pr_area().is_some_and(|a| a.contains(self.mouse.0, self.mouse.1) || a.contains(old.0, old.1)) {
                    self.redraw();
                }
                // Hover in the logs view, and the "Logs" pill over a running command.
                if self.tests_area().is_some_and(|a| a.contains(self.mouse.0, self.mouse.1) || a.contains(old.0, old.1)) {
                    self.redraw();
                }
                if self.docker_area().is_some_and(|a| a.contains(self.mouse.0, self.mouse.1) || a.contains(old.0, old.1)) {
                    self.redraw();
                }
                if self.db_area().is_some_and(|a| a.contains(self.mouse.0, self.mouse.1) || a.contains(old.0, old.1)) {
                    self.redraw();
                }
                if self.mouse_buttons & 1 != 0 && self.logs_area().is_some_and(|a| a.contains(self.mouse.0, self.mouse.1)) {
                    let row = match self.sidebar_hit(self.mouse.0, self.mouse.1) {
                        Some(Hit::Log(logs::LogHit::Row(i))) => Some(i),
                        _ => None,
                    };
                    self.logs_drag(row);
                }
                if self.logs_area().is_some_and(|a| a.contains(self.mouse.0, self.mouse.1) || a.contains(old.0, old.1))
                    || self.active_tab().and_then(|t| self.shell_block(t)).is_some_and(|b| b.exit.is_none() && b.duration_ms.is_none())
                {
                    self.redraw();
                }
                if let Some(d) = &mut self.drag {
                    let ch = self.r.as_ref().map(|r| r.cell(FontArea::Sidebar).1).unwrap_or(16.0);
                    if !d.active && (self.mouse.1 - d.start_y).abs() > ch * 0.6 {
                        d.active = true;
                    }
                }
                // Hover effects in the sidebar/overlay.
                let sb = self.layout().and_then(|l| l.sidebar);
                let in_sb = sb.is_some_and(|s| s.contains(self.mouse.0, self.mouse.1));
                let was_sb = sb.is_some_and(|s| s.contains(old.0, old.1));
                let edge = self.layout().and_then(|l| self.sidebar_edge(&l));
                let in_sb = in_sb || edge.is_some_and(|e| e.contains(self.mouse.0, self.mouse.1) != e.contains(old.0, old.1));
                let top = self.layout().map(|l| l.top).unwrap_or(0.0);
                let in_bar = self.titlebar_h > 28.0 && (self.mouse.1 < top || old.1 < top);
                if in_sb || was_sb || in_bar || self.overlay.is_some() || self.hist.is_some() || self.menu.is_some() {
                    self.redraw();
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let (x, y) = self.mouse;
                let pressed = state == ElementState::Pressed;
                let bcode: u8 = match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    _ => return,
                };
                if pressed && self.git.msg_focus && !matches!(self.sidebar_hit(x, y), Some(Hit::Git(git::GitHit::Message))) {
                    self.git.msg_focus = false;
                    self.redraw();
                }
                // Clicking away from an empty worktree name field closes it.
                if pressed
                    && self.git.wt_new.as_ref().is_some_and(|f| f.text().is_empty())
                    && !matches!(self.sidebar_hit(x, y), Some(Hit::Git(git::GitHit::WorktreeField | git::GitHit::WorktreeNew)))
                {
                    self.git.wt_new = None;
                    self.redraw();
                }
                if pressed && self.debug.field_focus && !matches!(self.sidebar_hit(x, y), Some(Hit::Debug(debug::DebugHit::Field))) {
                    self.debug.field_focus = false;
                    self.redraw();
                }
                if pressed {
                    self.mouse_buttons |= 1 << bcode;
                } else {
                    self.mouse_buttons &= !(1 << bcode);
                }
                // The terminal's find bar takes its clicks; a click elsewhere
                // gives the keyboard back.
                if pressed && let Some(f) = &mut self.tfind {
                    if f.rect.contains(x, y) && self.overlay.is_none() && self.menu.is_none() {
                        if let Some(Hit::TermFind(c)) = self.sidebar_hit(x, y) {
                            self.click_term_find(c);
                        }
                        return;
                    }
                    if f.focus {
                        f.focus = false;
                        self.redraw();
                    }
                }
                // A selection dragged out of the terminal ends wherever the
                // button comes up (title bar, sidebar, editor…).
                if !pressed
                    && bcode == 0
                    && self.selecting
                    && !self.layout().is_some_and(|l| l.term.contains(x, y) && y >= l.grid_y)
                {
                    self.selecting = false;
                    self.redraw();
                    return;
                }
                if self.menu.is_some() {
                    if pressed && bcode == 0 {
                        if let Some(h) = self.sidebar_hit(x, y) {
                            self.click_hit(h);
                        }
                    } else if pressed && bcode == 2 {
                        self.menu = None;
                        self.redraw();
                    }
                    return;
                }
                if self.run_dialog.is_some() {
                    if pressed && bcode == 0 {
                        if let Some(h @ Hit::RunDlg(_)) = self.sidebar_hit(x, y) {
                            self.click_hit(h);
                        }
                    }
                    return;
                }
                if pressed && self.tree_edit.is_some() && !matches!(self.sidebar_hit(x, y), Some(Hit::TreeEditField)) {
                    // Clicking elsewhere commits the name.
                    self.end_tree_edit(true);
                }
                if pressed && self.renaming.is_some() {
                    // Clicking elsewhere commits the new name.
                    let on_field = matches!(self.sidebar_hit(x, y), Some(Hit::SessionToggle(id)) if self.renaming.as_ref().is_some_and(|r| r.0 == id));
                    if on_field {
                        return;
                    }
                    self.end_rename(true);
                }
                if self.overlay.is_some() || self.hist.is_some() || self.quick.is_some() {
                    if pressed && bcode == 0 {
                        match self.sidebar_hit(x, y) {
                            Some(h @ (Hit::Overlay(_) | Hit::HistItem(_) | Hit::Quick(_))) => self.click_hit(h),
                            _ => {
                                self.overlay = None;
                                self.hist = None;
                                self.quick = None;
                                self.redraw();
                            }
                        }
                    }
                    return;
                }
                // The sidebar's inner edge: drag to resize, double-click for the configured width.
                if bcode == 0 && !pressed && self.sidebar_drag {
                    self.sidebar_drag = false;
                    self.save_state();
                    self.update_cursor_icon();
                    return;
                }
                if pressed && bcode == 0 && self.layout().and_then(|l| self.sidebar_edge(&l)).is_some_and(|e| e.contains(x, y)) {
                    let double = self.sidebar_edge_press.is_some_and(|t| t.elapsed() < Duration::from_millis(400));
                    self.sidebar_edge_press = Some(Instant::now());
                    if double {
                        self.sidebar_edge_press = None;
                        self.sidebar_width = self.cfg.sidebar.width as f32;
                        self.sync_size(false);
                        self.save_state();
                        self.redraw();
                    } else {
                        self.sidebar_drag = true;
                    }
                    return;
                }
                if !pressed && bcode == 0 {
                    if let Some(d) = self.drag.take() {
                        if d.active {
                            let to = self.drop_index(d.id, y);
                            self.send(ClientMsg::MoveTab { tab: d.id, to });
                            self.redraw();
                            return;
                        }
                    }
                }
                // The PR review view covers the editor and the terminal.
                if self.pr_area().is_some_and(|a| a.contains(x, y)) {
                    if pressed && bcode == 0 {
                        if let Some(h @ Hit::Pr(_)) = self.sidebar_hit(x, y) {
                            self.click_hit(h);
                        }
                    }
                    self.selecting = false;
                    self.editor_selecting = false;
                    return;
                }
                // Split panes: dragging a divider, a click on another pane.
                if bcode == 0 && !pressed && self.pane_release() {
                    return;
                }
                if bcode == 0
                    && pressed
                    && self.pane_group().is_some()
                    && self.layout().is_some_and(|l| {
                        let (gx, gy) = (l.full.0, l.full.1);
                        let (gw, gh) = (l.full.2 as f32 * l.cell.0, l.full.3 as f32 * l.cell.1);
                        x >= gx && y >= gy && x < gx + gw && y < gy + gh && !l.term_hidden
                    })
                    && self.pane_press(x, y)
                {
                    self.update_cursor_icon();
                    return;
                }
                // Right click on a pane without the focus: its menu (the pane
                // takes the focus), never the focused pane's program.
                if bcode == 2
                    && pressed
                    && self.layout().and_then(|l| self.pane_at(&l, x, y)).is_some_and(|t| Some(t) != self.active_tab())
                {
                    self.terminal_menu(x, y);
                    return;
                }
                // Editor: completion list, divider drag, tabs, text.
                if bcode == 0 && !pressed {
                    if let Some(p) = self.files.get_mut(self.active_file).and_then(|e| e.preview.as_mut()).filter(|p| p.drag.is_some()) {
                        p.drag = None;
                        self.redraw();
                        return;
                    }
                    if self.split_drag {
                        self.split_drag = false;
                        self.sync_size(false);
                        self.redraw();
                        return;
                    }
                    if self.editor_selecting {
                        self.editor_selecting = false;
                        return;
                    }
                }
                if pressed && bcode == 0 {
                    if let Some(Hit::CompletionItem(i)) = self.sidebar_hit(x, y) {
                        self.click_completion(i);
                        return;
                    }
                }
                if let Some(l) = self.layout() {
                    if let (Some(ed_rect), Some(div)) = (l.editor, l.divider) {
                        if pressed && bcode == 0 && div.contains(x, y) {
                            if l.term_hidden {
                                self.toggle_terminal();
                                return;
                            }
                            let double = self.divider_press.is_some_and(|t| t.elapsed() < Duration::from_millis(400));
                            self.divider_press = Some(Instant::now());
                            if double {
                                self.divider_press = None;
                                self.toggle_terminal();
                                return;
                            }
                            self.split_drag = true;
                            return;
                        }
                        if ed_rect.contains(x, y) {
                            if pressed && bcode == 2 && self.editor_geom.is_some_and(|g| g.text.contains(x, y)) {
                                self.editor_menu(x, y);
                                return;
                            }
                            if pressed && bcode == 0 {
                                match self.sidebar_hit(x, y) {
                                    Some(
                                        h @ (Hit::FileTab(_)
                                        | Hit::FileTabClose(_)
                                        | Hit::Find(_)
                                        | Hit::Review(_)
                                        | Hit::MdLink(_)
                                        | Hit::MdDetails(_)
                                        | Hit::MdScrollbar
                                        | Hit::Action(_)),
                                    ) => {
                                        self.focus_editor = true;
                                        self.click_hit(h)
                                    }
                                    _ => {
                                        if self.editor_geom.is_some_and(|g| y >= g.text.y && y < g.text.y + g.text.h) {
                                            self.editor_press(x, y);
                                        } else {
                                            self.focus_editor = true;
                                            self.redraw();
                                        }
                                    }
                                }
                            }
                            return;
                        }
                        if pressed && l.term.contains(x, y) && y >= l.grid_y - 2.0 && self.focus_editor {
                            // Clicking the terminal gives it the keyboard.
                            self.focus_editor = false;
                            self.close_completion();
                            self.redraw();
                        }
                    }
                }
                // Themes "wicterm" (tabs) and "nativo" (status capsule): the
                // title bar holds buttons. Empty space there is left to
                // AppKit (drag / double-click).
                let in_bar = (self.cfg.window.theme.titlebar_tabs() || self.style.status_bar_title)
                    && self.layout().is_some_and(|l| self.titlebar_h > 28.0 && y < l.top);
                if in_bar {
                    if pressed && (bcode == 0 || bcode == 2) {
                        if let Some(h) = self.sidebar_hit(x, y) {
                            if bcode == 2 {
                                self.open_menu(&h, x, y);
                            } else {
                                self.click_hit(h);
                            }
                        }
                    }
                    return;
                }
                let in_sidebar = self.layout().and_then(|l| l.sidebar).is_some_and(|s| s.contains(x, y));
                if in_sidebar {
                    if pressed && bcode == 2 {
                        if let Some(h) = self.sidebar_hit(x, y) {
                            self.open_menu(&h, x, y);
                        }
                        return;
                    }
                    if pressed && bcode == 0 {
                        if let Some(h) = self.sidebar_hit(x, y) {
                            if let Hit::Tab(id) = h {
                                self.drag = Some(TabDrag { id, start_y: y, active: false });
                            }
                            self.click_hit(h);
                        }
                    }
                    return;
                }
                if self.db_area().is_some_and(|a| a.contains(x, y)) {
                    if pressed && bcode == 0 {
                        self.focus_editor = false;
                        match self.sidebar_hit(x, y) {
                            Some(h @ Hit::Db(_)) => self.click_hit(h),
                            _ => {
                                self.db_cell_done(false);
                                self.db.focus = dbview::Focus::None;
                            }
                        }
                        self.redraw();
                    }
                    return;
                }
                if self.docker_area().is_some_and(|a| a.contains(x, y)) {
                    if pressed && bcode == 2 {
                        if let Some(Hit::Docker(dockerview::DockHit::Row(k))) = self.sidebar_hit(x, y) {
                            self.docker_menu(k, x, y);
                        }
                        return;
                    }
                    if pressed && bcode == 0 {
                        self.focus_editor = false;
                        match self.sidebar_hit(x, y) {
                            Some(h @ Hit::Docker(_)) => self.click_hit(h),
                            _ => {
                                self.dock.filter_focus = false;
                                self.dock.cmd_focus = false;
                            }
                        }
                        self.redraw();
                    }
                    return;
                }
                if self.tests_area().is_some_and(|a| a.contains(x, y)) {
                    if pressed && bcode == 0 {
                        self.focus_editor = false;
                        if let Some(h @ Hit::Test(_)) = self.sidebar_hit(x, y) {
                            self.click_hit(h);
                        }
                        self.redraw();
                    }
                    return;
                }
                if !pressed && bcode == 0 {
                    self.logs_drag_end();
                }
                if self.logs_area().is_some_and(|a| a.contains(x, y)) {
                    if pressed && bcode == 2 {
                        if let Some(Hit::Log(logs::LogHit::Row(i))) = self.sidebar_hit(x, y) {
                            self.logs_menu(i, x, y);
                        }
                        return;
                    }
                    if pressed && bcode == 0 {
                        self.focus_editor = false;
                        match self.sidebar_hit(x, y) {
                            Some(h @ Hit::Log(_)) => self.click_hit(h),
                            _ => {
                                if let Some(t) = self.active_tab() {
                                    if let Some(v) = self.logs.get_mut(&t) {
                                        v.search_focus = false;
                                    }
                                }
                                self.redraw();
                            }
                        }
                    }
                    return;
                }
                // The pills over the terminal ("≡ Logs", "✓ Tests") take the
                // click before the text or the program under them.
                if bcode == 0 && !self.selecting {
                    if let Some(h @ Hit::Action("toggle_logs" | "toggle_tests")) = self.sidebar_hit(x, y) {
                        if pressed {
                            self.click_hit(h);
                        }
                        return;
                    }
                }
                if !pressed && bcode == 0 && self.selecting {
                    self.selecting = false;
                    let single = self.term_click.is_some_and(|c| c.2 == 1);
                    let cell = self.cell_at(x, y);
                    if single && cell.is_some() && cell == self.press_cell && !self.mods.shift_key() {
                        // A plain click: no selection; inside the command it moves the cursor.
                        self.selection = None;
                        self.click_to_move(cell.unwrap());
                        self.redraw();
                    }
                    return;
                }
                let Some(cell) = self.cell_at(x, y) else { return };
                if pressed && bcode == 0 && self.mods.super_key() && self.term_open_link() {
                    return;
                }
                let reporting = self.mouse_mode() & mode::MOUSE_ANY != 0 && !self.mods.shift_key();
                if reporting {
                    // Once per tab: why dragging doesn't select here.
                    if pressed
                        && bcode == 0
                        && let Some(tab) = self.active_tab()
                        && self.mouse_hint.insert(tab)
                    {
                        let who = self.active_tab_info().and_then(|t| t.process.clone()).unwrap_or_else(|| "the program".into());
                        self.toast(format!("{who} takes the mouse here: ⇧-drag to select text"));
                    }
                    self.report_mouse(bcode, cell, pressed);
                    return;
                }
                if bcode == 2 && pressed {
                    self.terminal_menu(x, y);
                    return;
                }
                if bcode == 0 && pressed {
                    let count = match self.term_click {
                        Some((t, c, n)) if c == cell && t.elapsed() < Duration::from_millis(400) => n % 3 + 1,
                        _ => 1,
                    };
                    self.term_click = Some((Instant::now(), cell, count));
                    self.press_cell = Some(cell);
                    self.kbd_sel = None;
                    self.mouse_select(cell, count);
                    self.redraw();
                } else if bcode == 1 && pressed {
                    self.paste();
                }
            }
            WindowEvent::DroppedFile(path) => self.drop_file(path),
            WindowEvent::MouseWheel { delta, .. } => {
                let ch = self.r.as_ref().map(|r| r.cell(FontArea::Terminal).1).unwrap_or(16.0);
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * self.cfg.terminal.scroll_multiplier,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / ch,
                };
                if self.run_dialog.is_some() {
                    return;
                }
                self.scroll_accum += lines;
                let n = self.scroll_accum.trunc() as i32;
                if n == 0 {
                    return;
                }
                self.scroll_accum -= n as f32;
                let (x, y) = self.mouse;
                if self.hist.is_some() {
                    if let Some(h) = &mut self.hist {
                        let s = h.sel as i32 - n;
                        h.sel = s.max(0) as usize;
                    }
                    self.redraw();
                    return;
                }
                if self.pr_area().is_some_and(|a| a.contains(x, y)) {
                    self.pr_scroll(n);
                    return;
                }
                if self.layout().and_then(|l| l.editor).is_some_and(|e| e.contains(x, y)) {
                    if self.review_scroll(n) {
                        return;
                    }
                    self.editor_scroll(n, self.mods.shift_key());
                    return;
                }
                if self.tabs_rect.contains(x, y) && self.layout().and_then(|l| l.sidebar).is_some_and(|s| s.contains(x, y)) {
                    // The tab list: up to the top, down while rows are left out.
                    let step = n as f32 * ch;
                    if step < 0.0 && !self.tabs_more {
                        return;
                    }
                    self.tabs_scroll = (self.tabs_scroll - step).max(0.0);
                    self.redraw();
                    return;
                }
                if self.files_rect.contains(x, y) {
                    if self.panel == SidebarPanel::History {
                        let s = self.hist_scroll as i32 - n;
                        self.hist_scroll = s.max(0) as usize;
                    } else if self.panel == SidebarPanel::Outline {
                        let s = self.outline.scroll as i32 - n;
                        self.outline.scroll = s.max(0) as usize;
                    } else if self.panel == SidebarPanel::Usages {
                        let s = self.usages.scroll as i32 - n;
                        self.usages.scroll = s.max(0) as usize;
                    } else if self.panel == SidebarPanel::Debug {
                        self.debug_scroll(n);
                    } else if self.panel == SidebarPanel::Make {
                        self.make.scroll.wheel(x, y, n);
                    } else if self.panel == SidebarPanel::Review {
                        let s = self.pr.list_scroll as i32 - n;
                        self.pr.list_scroll = s.max(0) as usize;
                    } else if self.panel == SidebarPanel::Git {
                        let g = &mut self.git;
                        let sc = match g.tab {
                            0 => &mut g.scroll,
                            1 => &mut g.log_scroll,
                            _ => &mut g.wt_scroll,
                        };
                        *sc = (*sc as i32 - n).max(0) as usize;
                    } else {
                        let s = self.tree.scroll as i32 - n;
                        self.tree.scroll = s.max(0) as usize;
                    }
                    self.redraw();
                    return;
                }
                if self.layout().and_then(|l| l.sidebar).is_some_and(|s| s.contains(x, y)) {
                    return;
                }
                if self.db_scroll(x, y, n) {
                    return;
                }
                if self.docker_scroll(x, y, n) {
                    return;
                }
                if self.tests_scroll(x, y, n) {
                    return;
                }
                if self.logs_scroll(x, y, n) {
                    return;
                }
                // Over a pane without the focus: scroll its history.
                if let Some(other) = self.layout().and_then(|l| self.pane_at(&l, x, y)).filter(|t| Some(*t) != self.active_tab()) {
                    if self.panes.frames.get(&other).is_none_or(|f| f.mode & mode::ALT_SCREEN == 0) {
                        self.send(ClientMsg::Scroll { tab: other, delta: n });
                    }
                    return;
                }
                let Some(tab) = self.active_tab() else { return };
                let m = self.mouse_mode();
                if m & mode::MOUSE_ANY != 0 && !self.mods.shift_key() {
                    if let Some(cell) = self.cell_at(x, y) {
                        let b = if n > 0 { 64 } else { 65 };
                        for _ in 0..n.unsigned_abs().min(10) {
                            self.report_mouse(b, cell, true);
                        }
                    }
                } else if m & mode::ALT_SCREEN != 0 && m & mode::ALT_SCROLL != 0 {
                    let app = m & mode::APP_CURSOR != 0;
                    let seq = match (n > 0, app) {
                        (true, true) => "\x1bOA",
                        (true, false) => "\x1b[A",
                        (false, true) => "\x1bOB",
                        (false, false) => "\x1b[B",
                    };
                    let data = seq.repeat(n.unsigned_abs() as usize).into_bytes();
                    self.send(ClientMsg::Input { tab, data });
                } else if m & mode::ALT_SCREEN == 0 {
                    self.send(ClientMsg::Scroll { tab, delta: n });
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            _ => {}
        }
    }
}

/// Label and detail of a menu item (a tab in the label starts the detail).
fn menu_split(t: &str) -> (String, String) {
    match t.split_once('\t') {
        Some((a, b)) => (a.to_string(), b.to_string()),
        None => (t.to_string(), String::new()),
    }
}

/// Columns of a menu: label, detail, and the whole width.
fn menu_cols(items: &[(String, MenuAction)]) -> (usize, usize, usize) {
    let lcols = items.iter().map(|(t, _)| menu_split(t).0.chars().count()).max().unwrap_or(4);
    let dcols = items.iter().map(|(t, _)| menu_split(t).1.chars().count()).max().unwrap_or(0);
    (lcols, dcols, lcols + if dcols > 0 { dcols + 3 } else { 0 } + 4)
}

/// Width and height of a menu panel.
fn menu_size(r: &Renderer, l: &Layout, items: &[(String, MenuAction)]) -> (f32, f32) {
    let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
    let pad = (5.0 * l.scale).round();
    let (item_h, header_h) = ((ch * 1.5).round(), (ch * 1.3).round());
    let h = items.iter().map(|(_, a)| if *a == MenuAction::Header { header_h } else { item_h }).sum::<f32>() + 2.0 * pad;
    (menu_cols(items).2 as f32 * cw, h)
}

/// Where each item of a panel at (x, y) is.
fn menu_rows(r: &Renderer, l: &Layout, x: f32, y: f32, w: f32, items: &[(String, MenuAction)]) -> Vec<(Rect, MenuAction)> {
    let ch = r.glyphs.cell_h;
    let pad = (5.0 * l.scale).round();
    let (item_h, header_h) = ((ch * 1.5).round(), (ch * 1.3).round());
    let mut iy = y + pad;
    items
        .iter()
        .map(|(_, a)| {
            let h = if *a == MenuAction::Header { header_h } else { item_h };
            let rect = Rect { x: x + pad, y: iy, w: w - 2.0 * pad, h };
            iy += h;
            (rect, *a)
        })
        .collect()
}

/// One row of the cells panel.
#[derive(Debug, PartialEq)]
struct CellRow {
    /// Index in the tab's blocks.
    index: usize,
    /// "[3]": the shell cell's number in the tab, or the REPL's own.
    label: String,
    nested: bool,
    last_child: bool,
}

/// The cells panel's rows: shell commands newest first, each followed by the
/// REPL cells run inside it, newest first.
fn cell_rows(blocks: &[BlockInfo]) -> Vec<CellRow> {
    let mut rows = Vec::new();
    let tops: Vec<usize> = (0..blocks.len()).filter(|&i| blocks[i].parent.is_none()).collect();
    let known: std::collections::HashSet<BlockId> = blocks.iter().map(|b| b.id).collect();
    for (n, &i) in tops.iter().enumerate().rev() {
        rows.push(CellRow { index: i, label: format!("[{}]", n + 1), nested: false, last_child: false });
        let kids: Vec<usize> = (i + 1..blocks.len()).filter(|&k| blocks[k].parent == Some(blocks[i].id)).collect();
        for (j, &k) in kids.iter().enumerate().rev() {
            let label = blocks[k].cell.map(|c| format!("[{c}]")).unwrap_or_default();
            rows.push(CellRow { index: k, label, nested: true, last_child: j == 0 });
        }
    }
    // Cells whose command has scrolled out of the kept blocks.
    let orphans: Vec<usize> = (0..blocks.len())
        .filter(|&k| blocks[k].parent.is_some_and(|p| !known.contains(&p)))
        .collect();
    for (j, &k) in orphans.iter().enumerate().rev() {
        let label = blocks[k].cell.map(|c| format!("[{c}]")).unwrap_or_default();
        rows.push(CellRow { index: k, label, nested: true, last_child: j == 0 });
    }
    rows
}

/// A cell's command on one line: its first line, and how many follow.
fn cell_title(cmd: &str) -> String {
    let mut lines = cmd.lines().map(str::trim_end).filter(|l| !l.trim().is_empty());
    let first = lines.next().unwrap_or("").to_string();
    match lines.count() {
        0 => first,
        n => format!("{first}  ⏎{}", n + 1),
    }
}

#[cfg(test)]
mod cell_tests {
    #[test]
    fn dropped_paths_are_escaped() {
        use super::drop_quote;
        use std::path::Path;
        assert_eq!(drop_quote(Path::new("/Users/e/Desktop/Captura de pantalla 12.58.00.png")), "/Users/e/Desktop/Captura\\ de\\ pantalla\\ 12.58.00.png");
        assert_eq!(drop_quote(Path::new("/tmp/it's (1).txt")), "/tmp/it\\'s\\ \\(1\\).txt");
        assert_eq!(drop_quote(Path::new("/tmp/año.py")), "/tmp/año.py");
    }

    use super::*;

    fn b(id: BlockId, cmd: &str, parent: Option<BlockId>, cell: Option<u32>) -> BlockInfo {
        BlockInfo { id, command: cmd.into(), cwd: None, started: 0, duration_ms: None, exit: None, parent, source: None, cell }
    }

    #[test]
    fn repl_cells_go_under_their_command() {
        let blocks = vec![b(1, "ls", None, None), b(2, "ipython", None, None), b(3, "x = 1", Some(2), Some(1)), b(4, "x", Some(2), Some(2)), b(5, "git st", None, None)];
        let rows: Vec<(usize, String, bool, bool)> = cell_rows(&blocks).into_iter().map(|r| (r.index, r.label, r.nested, r.last_child)).collect();
        assert_eq!(
            rows,
            vec![
                (4, "[3]".into(), false, false),
                (1, "[2]".into(), false, false),
                (3, "[2]".into(), true, false),
                (2, "[1]".into(), true, true),
                (0, "[1]".into(), false, false),
            ]
        );
    }

    #[test]
    fn multiline_cell_title() {
        assert_eq!(cell_title("def f():\n    return 1\n\nf()"), "def f():  ⏎3");
        assert_eq!(cell_title("ls -la"), "ls -la");
    }
}
