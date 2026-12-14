//! Session daemon: owns PTYs and terminal state, so sessions outlive GUI windows.
//!
//! Architecture: a single "hub" thread owns all state and processes a channel of
//! events (client commands, PTY events, ticks). Each client connection has a reader
//! thread feeding the hub and a writer thread draining a bounded channel.

use crate::config::Config;
use crate::proto::{self, *};
use crate::pty::{self as wpty, ReaderEvent};
use alacritty_terminal::event::{Event, EventListener, OnResize, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config as TermConfig, Osc52, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{self, Color, NamedColor};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Write as _};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type ClientId = u64;

enum Hub {
    NewClient(ClientId, SyncSender<ServerMsg>),
    Client(ClientId, ClientMsg),
    ClientGone(ClientId),
    Pane(TabId, PaneEvent),
}

enum PaneEvent {
    Wakeup,
    Title(String),
    ResetTitle,
    Bell,
    PtyWrite(String),
    BlockStart {
        id: BlockId,
        command: String,
        parent: Option<BlockId>,
        source: Option<String>,
        cell: Option<u32>,
        started: Option<u64>,
    },
    BlockEnd { id: BlockId, exit: Option<i32> },
    /// OSC 52: a program copied this.
    Copy(String),
    Exit,
}

static NEXT_BLOCK: AtomicU64 = AtomicU64::new(1);
static SHELL_DIR: OnceLock<PathBuf> = OnceLock::new();

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Clone)]
struct Proxy {
    tab: TabId,
    tx: Sender<Hub>,
    size: Arc<Mutex<WindowSize>>,
}

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        let ev = match event {
            Event::Wakeup => PaneEvent::Wakeup,
            Event::Title(t) => PaneEvent::Title(t),
            Event::ResetTitle => PaneEvent::ResetTitle,
            Event::Bell => PaneEvent::Bell,
            Event::PtyWrite(s) => PaneEvent::PtyWrite(s),
            Event::Exit | Event::ChildExit(_) => PaneEvent::Exit,
            Event::ClipboardStore(_, text) => PaneEvent::Copy(text),
            // The frame says whether it blinks.
            Event::CursorBlinkingChange => PaneEvent::Wakeup,
            Event::ColorRequest(idx, f) => PaneEvent::PtyWrite(f(default_rgb(idx))),
            Event::TextAreaSizeRequest(f) => {
                PaneEvent::PtyWrite(f(*self.size.lock().unwrap()))
            }
            // Reading the clipboard (OSC 52 paste) is never allowed.
            _ => return,
        };
        let _ = self.tx.send(Hub::Pane(self.tab, ev));
    }
}

/// Answer for OSC 4/10/11 colour queries (approximate: default theme).
fn default_rgb(idx: usize) -> ansi::Rgb {
    let cfg = crate::config::ColorsConfig::default();
    let pick = |s: &str| {
        let c = crate::config::parse_color(s);
        ansi::Rgb { r: (c[0] * 255.0) as u8, g: (c[1] * 255.0) as u8, b: (c[2] * 255.0) as u8 }
    };
    match idx {
        0..=7 => pick(&cfg.normal[idx]),
        8..=15 => pick(&cfg.bright[idx - 8]),
        256 => pick(&cfg.foreground),
        257 => pick(&cfg.background),
        258 => pick(&cfg.cursor),
        _ => {
            let [r, g, b] = xterm_256(idx as u8);
            ansi::Rgb { r, g, b }
        }
    }
}

pub fn xterm_256(i: u8) -> [u8; 3] {
    match i {
        16..=231 => {
            let i = i - 16;
            let v = |x: u8| if x == 0 { 0 } else { 55 + x * 40 };
            [v(i / 36), v((i / 6) % 6), v(i % 6)]
        }
        232..=255 => {
            let g = 8 + (i - 232) * 10;
            [g, g, g]
        }
        _ => [128, 128, 128],
    }
}

struct TermSize {
    cols: usize,
    lines: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

struct Tab {
    id: TabId,
    title: String,
    term: Arc<FairMutex<Term<Proxy>>>,
    /// Owns the master fd and the child; dropped on a helper thread (it waits for the child).
    pty: Option<tty::Pty>,
    writer: File,
    size: Arc<Mutex<WindowSize>>,
    blocks: Vec<BlockInfo>,
    pid: i32,
    fd: i32,
    cwd: Option<PathBuf>,
    process: Option<String>,
    dirty: bool,
    bell: bool,
    /// Line-editor state reported by the shell (see `pty::EditState`).
    edit: wpty::EditState,
    /// Output lines for the logs view.
    logs: crate::logbuf::Shared,
    /// The tab it belongs to (a run configuration's dependency, listed under
    /// the run that started it).
    parent: Option<TabId>,
    /// When Enter was last typed (see `pty::LastEnter`).
    last_enter: wpty::LastEnter,
    /// Name given by the client (SetTabName): shown instead of `title`.
    name: Option<String>,
}

impl Drop for Tab {
    fn drop(&mut self) {
        if let Some(pty) = self.pty.take() {
            std::thread::spawn(move || drop(pty));
        }
    }
}

impl Tab {
    fn write(&self, data: &[u8]) {
        wpty::write_all(&self.writer, data);
    }

    fn info(&self) -> TabInfo {
        TabInfo {
            id: self.id,
            title: self.name.clone().unwrap_or_else(|| self.title.clone()),
            cwd: self.cwd.clone(),
            process: self.process.clone(),
            exited: false,
            bell: self.bell,
            parent: self.parent,
        }
    }
}

struct Session {
    id: SessionId,
    name: String,
    created: u64,
    last_active: u64,
    tabs: Vec<Tab>,
    active: Option<TabId>,
    size: WindowSize,
    /// Split panes: tabs shown together (each with two tabs or more).
    groups: Vec<PaneTree>,
}

impl Session {
    /// The group `tab` is in.
    fn group_of(&self, tab: TabId) -> Option<usize> {
        self.groups.iter().position(|g| g.contains(tab))
    }

    /// The tabs on screen: the active one's group, or the active one.
    fn visible(&self) -> Vec<TabId> {
        let Some(a) = self.active else { return Vec::new() };
        match self.group_of(a) {
            Some(g) => self.groups[g].tabs(),
            None => vec![a],
        }
    }

    /// `tab`'s size: its pane's, or the whole window's.
    fn pane_size(&self, tab: TabId) -> WindowSize {
        let ws = self.size;
        let Some(g) = self.group_of(tab) else { return ws };
        let area = (0, 0, ws.num_cols, ws.num_lines);
        match self.groups[g].rects(area).into_iter().find(|(t, _)| *t == tab) {
            Some((_, (_, _, w, h))) => WindowSize { num_cols: w.max(2), num_lines: h.max(1), ..ws },
            None => ws,
        }
    }

    /// Every tab at its size (after the window or the panes changed).
    fn relayout(&mut self) {
        let sizes: Vec<WindowSize> = self.tabs.iter().map(|t| self.pane_size(t.id)).collect();
        for (t, ws) in self.tabs.iter_mut().zip(sizes) {
            resize_tab(t, ws);
        }
    }

    /// Drop `tab` from its group; a group left with one tab ends.
    fn ungroup(&mut self, tab: TabId) {
        let groups = std::mem::take(&mut self.groups);
        self.groups = groups
            .into_iter()
            .filter_map(|g| if g.contains(tab) { g.remove(tab) } else { Some(g) })
            .filter(|g| matches!(g, PaneTree::Split { .. }))
            .collect();
    }

    fn mark_visible_dirty(&mut self) {
        let vis = self.visible();
        for t in self.tabs.iter_mut().filter(|t| vis.contains(&t.id)) {
            t.dirty = true;
        }
    }
}

struct Client {
    tx: SyncSender<ServerMsg>,
    attached: Option<SessionId>,
    /// The protocol agreed in Hello (4 until then).
    version: u32,
    /// The last frame of each tab this client got, for FrameDiffs (protocol 5).
    last: HashMap<TabId, Frame>,
}

struct State {
    hub_tx: Sender<Hub>,
    sessions: Vec<Session>,
    clients: HashMap<ClientId, Client>,
    next_id: u64,
    shutdown: bool,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn run(foreground: bool) -> anyhow::Result<()> {
    let dir = proto::runtime_dir();
    std::fs::create_dir_all(&dir)?;
    let sock = proto::socket_path();

    // Refuse to start twice.
    if UnixStream::connect(&sock).is_ok() {
        anyhow::bail!("daemon already running at {}", sock.display());
    }
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;
    std::fs::write(dir.join("wicterm.pid"), std::process::id().to_string())?;
    log::info!("wicterm daemon listening on {} (foreground={foreground})", sock.display());

    let (hub_tx, hub_rx) = mpsc::channel::<Hub>();

    {
        let hub_tx = hub_tx.clone();
        std::thread::Builder::new().name("accept".into()).spawn(move || {
            let mut next: ClientId = 1;
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let id = next;
                next += 1;
                spawn_client(id, stream, hub_tx.clone());
            }
        })?;
    }

    let mut state = State {
        hub_tx: hub_tx.clone(),
        sessions: Vec::new(),
        clients: HashMap::new(),
        next_id: 1,
        shutdown: false,
    };
    hub_loop(&mut state, hub_rx);
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_file(dir.join("wicterm.pid"));
    log::info!("daemon stopped");
    Ok(())
}

fn spawn_client(id: ClientId, stream: UnixStream, hub: Sender<Hub>) {
    let (tx, rx) = mpsc::sync_channel::<ServerMsg>(512);
    let Ok(write_stream) = stream.try_clone() else { return };
    let _ = hub.send(Hub::NewClient(id, tx));

    std::thread::spawn(move || writer(write_stream, rx));
    std::thread::spawn(move || {
        let mut r = BufReader::new(stream);
        loop {
            match proto::read_msg::<_, ClientMsg>(&mut r) {
                Ok(msg) => {
                    if hub.send(Hub::Client(id, msg)).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = hub.send(Hub::ClientGone(id));
    });
}

fn writer(stream: UnixStream, rx: Receiver<ServerMsg>) {
    let mut w = std::io::BufWriter::new(stream);
    while let Ok(msg) = rx.recv() {
        if proto::write_msg(&mut w, &msg).is_err() {
            break;
        }
    }
    let _ = w.get_ref().shutdown(std::net::Shutdown::Both);
}

const FRAME_INTERVAL: Duration = Duration::from_millis(7);
const META_INTERVAL: Duration = Duration::from_millis(750);

fn hub_loop(st: &mut State, rx: Receiver<Hub>) {
    let mut last_frame = Instant::now();
    let mut last_meta = Instant::now();
    loop {
        let timeout = FRAME_INTERVAL.saturating_sub(last_frame.elapsed());
        match rx.recv_timeout(timeout) {
            Ok(msg) => handle(st, msg),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        // Drain everything queued before rendering.
        while let Ok(msg) = rx.try_recv() {
            handle(st, msg);
        }
        if st.shutdown {
            st.sessions.clear();
            std::thread::sleep(Duration::from_millis(100));
            break;
        }
        if last_frame.elapsed() >= FRAME_INTERVAL {
            flush_frames(st);
            last_frame = Instant::now();
        }
        if last_meta.elapsed() >= META_INTERVAL {
            refresh_meta(st);
            last_meta = Instant::now();
        }
    }
}

fn send(st: &mut State, client: ClientId, msg: ServerMsg) {
    if let Some(c) = st.clients.get(&client) {
        if let Err(TrySendError::Disconnected(_)) = c.tx.try_send(msg) {
            st.clients.remove(&client);
        }
    }
}

fn session_info(st: &State, s: &Session) -> SessionInfo {
    SessionInfo {
        id: s.id,
        name: s.name.clone(),
        created: s.created,
        last_active: s.last_active,
        clients: st.clients.values().filter(|c| c.attached == Some(s.id)).count() as u32,
        active_tab: s.active,
        tabs: s.tabs.iter().map(Tab::info).collect(),
    }
}

fn all_sessions(st: &State) -> Vec<SessionInfo> {
    let mut v: Vec<_> = st.sessions.iter().map(|s| session_info(st, s)).collect();
    v.sort_by(|a, b| b.last_active.cmp(&a.last_active));
    v
}

fn broadcast_session(st: &mut State, sid: SessionId) {
    let Some(s) = st.sessions.iter().find(|s| s.id == sid) else { return };
    let info = session_info(st, s);
    let targets: Vec<_> =
        st.clients.iter().filter(|(_, c)| c.attached == Some(sid)).map(|(id, _)| *id).collect();
    for c in targets {
        send(st, c, ServerMsg::SessionUpdate(info.clone()));
    }
}

fn mark_active_dirty(st: &mut State, sid: SessionId) {
    if let Some(s) = st.sessions.iter_mut().find(|s| s.id == sid) {
        s.mark_visible_dirty();
    }
}

/// The session's split panes, to its clients that know them (protocol 6).
fn broadcast_layout(st: &mut State, sid: SessionId) {
    let Some(s) = st.sessions.iter().find(|s| s.id == sid) else { return };
    let msg = ServerMsg::Layout { session: sid, groups: s.groups.clone() };
    let targets: Vec<_> = st
        .clients
        .iter()
        .filter(|(_, c)| c.attached == Some(sid) && c.version >= 6)
        .map(|(id, _)| *id)
        .collect();
    for c in targets {
        send(st, c, msg.clone());
    }
}

fn handle(st: &mut State, msg: Hub) {
    match msg {
        Hub::NewClient(id, tx) => {
            st.clients.insert(id, Client { tx, attached: None, version: PROTOCOL_VERSION, last: HashMap::new() });
        }
        Hub::ClientGone(id) => {
            if let Some(c) = st.clients.remove(&id) {
                if let Some(sid) = c.attached {
                    broadcast_session(st, sid);
                }
            }
        }
        Hub::Client(id, msg) => handle_client(st, id, msg),
        Hub::Pane(tab, ev) => handle_pane(st, tab, ev),
    }
}

fn find_tab(st: &mut State, tab: TabId) -> Option<(usize, usize)> {
    for (si, s) in st.sessions.iter().enumerate() {
        if let Some(ti) = s.tabs.iter().position(|t| t.id == tab) {
            return Some((si, ti));
        }
    }
    None
}

fn handle_pane(st: &mut State, tab: TabId, ev: PaneEvent) {
    let Some((si, ti)) = find_tab(st, tab) else { return };
    let sid = st.sessions[si].id;
    match ev {
        PaneEvent::Wakeup => st.sessions[si].tabs[ti].dirty = true,
        PaneEvent::Title(t) => {
            st.sessions[si].tabs[ti].title = t;
            broadcast_session(st, sid);
        }
        PaneEvent::ResetTitle => {
            let t = &mut st.sessions[si].tabs[ti];
            t.title = t.process.clone().unwrap_or_else(|| "shell".into());
            broadcast_session(st, sid);
        }
        PaneEvent::Copy(text) => {
            // From any tab of the session: the viewers' clipboard.
            const MAX: usize = 8 << 20;
            if text.len() <= MAX {
                let targets: Vec<_> = st.clients.iter().filter(|(_, c)| c.attached == Some(sid)).map(|(id, _)| *id).collect();
                for c in targets {
                    send(st, c, ServerMsg::SetClipboard(text.clone()));
                }
            }
        }
        PaneEvent::Bell => {
            let is_active = st.sessions[si].active == Some(tab);
            st.sessions[si].tabs[ti].bell = !is_active;
            let targets: Vec<_> = st
                .clients
                .iter()
                .filter(|(_, c)| c.attached == Some(sid))
                .map(|(id, _)| *id)
                .collect();
            for c in targets {
                send(st, c, ServerMsg::Bell { tab });
            }
            if !is_active {
                broadcast_session(st, sid);
            }
        }
        PaneEvent::PtyWrite(s) => st.sessions[si].tabs[ti].write(s.as_bytes()),
        PaneEvent::BlockStart { id, command, parent, source, cell, started } => {
            let t = &mut st.sessions[si].tabs[ti];
            // The shell's own cwd is exact at preexec time (a REPL cell runs
            // where its REPL was started).
            let cwd = match parent.and_then(|p| t.blocks.iter().rev().find(|b| b.id == p)) {
                Some(p) => p.cwd.clone(),
                None => proc_cwd(t.pid).or_else(|| t.cwd.clone()),
            };
            let started = started.filter(|&s| s <= now_ms()).unwrap_or_else(now_ms);
            t.blocks.push(BlockInfo { id, command, cwd, started, duration_ms: None, exit: None, parent, source, cell });
            if t.blocks.len() > 1000 {
                t.blocks.remove(0);
            }
            broadcast_blocks(st, si, ti);
        }
        PaneEvent::BlockEnd { id, exit } => {
            let session = st.sessions[si].name.clone();
            let t = &mut st.sessions[si].tabs[ti];
            if let Some(b) = t.blocks.iter_mut().rev().find(|b| b.id == id) {
                b.exit = exit;
                b.duration_ms = Some(now_ms().saturating_sub(b.started));
                // The shell history (⌘R reruns in the shell) keeps shell
                // commands only, not REPL cells.
                if b.parent.is_some() {
                    broadcast_blocks(st, si, ti);
                    return;
                }
                let entry = HistoryEntry {
                    ts: b.started,
                    session,
                    cwd: b.cwd.clone(),
                    command: b.command.clone(),
                    exit,
                    duration_ms: b.duration_ms,
                };
                append_history(&entry);
            }
            broadcast_blocks(st, si, ti);
        }
        PaneEvent::Exit => remove_tab(st, si, ti),
    }
}

fn remove_tab(st: &mut State, si: usize, ti: usize) {
    let s = &mut st.sessions[si];
    let tab = s.tabs.remove(ti);
    let sid = s.id;
    for t in s.tabs.iter_mut().filter(|t| t.parent == Some(tab.id)) {
        t.parent = None;
    }
    // In a group: the next tab of the group takes the focus, and the
    // others the space.
    let grouped = s.group_of(tab.id).map(|g| s.groups[g].tabs());
    s.ungroup(tab.id);
    if let Some(mates) = &grouped
        && s.active == Some(tab.id)
    {
        let i = mates.iter().position(|t| *t == tab.id).unwrap_or(0);
        s.active = mates.iter().filter(|t| **t != tab.id).nth(i.saturating_sub(1)).copied().or(s.active);
    }
    if s.active == Some(tab.id) {
        let idx = ti.min(s.tabs.len().saturating_sub(1));
        s.active = s.tabs.get(idx).map(|t| t.id);
        if let Some(t) = s.tabs.get_mut(idx) {
            t.dirty = true;
            t.bell = false;
        }
    }
    if grouped.is_some() {
        s.relayout();
        s.mark_visible_dirty();
    }
    for c in st.clients.values_mut() {
        c.last.remove(&tab.id);
    }
    if st.sessions[si].tabs.is_empty() {
        kill_session(st, sid);
    } else {
        broadcast_session(st, sid);
        if grouped.is_some() {
            broadcast_layout(st, sid);
        }
    }
}

fn kill_session(st: &mut State, sid: SessionId) {
    let Some(pos) = st.sessions.iter().position(|s| s.id == sid) else { return };
    drop(st.sessions.remove(pos));
    let targets: Vec<_> =
        st.clients.iter().filter(|(_, c)| c.attached == Some(sid)).map(|(id, _)| *id).collect();
    for c in targets {
        if let Some(cl) = st.clients.get_mut(&c) {
            cl.attached = None;
        }
        send(st, c, ServerMsg::SessionClosed { session: sid });
    }
}

fn unique_name(st: &State, wanted: Option<String>) -> String {
    let base = wanted.filter(|s| !s.trim().is_empty());
    if let Some(b) = &base {
        if !st.sessions.iter().any(|s| &s.name == b) {
            return b.clone();
        }
    }
    let prefix = base.unwrap_or_else(|| "session".into());
    (1..)
        .map(|i| format!("{prefix}-{i}"))
        .find(|n| !st.sessions.iter().any(|s| &s.name == n))
        .unwrap()
}

fn handle_client(st: &mut State, cid: ClientId, msg: ClientMsg) {
    let attached = st.clients.get(&cid).and_then(|c| c.attached);
    match msg {
        ClientMsg::Hello { version } => {
            let version = proto::negotiate(version);
            if let Some(c) = st.clients.get_mut(&cid) {
                c.version = version;
            }
            send(st, cid, ServerMsg::Hello { version, pid: std::process::id() })
        }
        ClientMsg::Resync => {
            if let Some(c) = st.clients.get_mut(&cid) {
                c.last.clear();
            }
            if let Some(s) = attached.and_then(|s| st.sessions.iter_mut().find(|x| x.id == s)) {
                s.mark_visible_dirty();
            }
        }
        ClientMsg::SplitTab { tab, vertical } => {
            let Some((si, _)) = find_tab(st, tab) else { return };
            let sid = st.sessions[si].id;
            let cwd = st.sessions[si].tabs.iter().find(|t| t.id == tab).and_then(|t| t.cwd.clone());
            let mut session = std::mem::replace(&mut st.sessions[si], placeholder());
            match spawn_tab(st, &mut session, cwd) {
                Ok(new) => {
                    let id = new.id;
                    let idx = session.tabs.iter().position(|t| t.id == tab).map(|i| i + 1).unwrap_or(session.tabs.len());
                    session.tabs.insert(idx, new);
                    match session.group_of(tab) {
                        Some(g) => {
                            session.groups[g].split(tab, id, vertical);
                        }
                        None => {
                            let mut g = PaneTree::Tab(tab);
                            g.split(tab, id, vertical);
                            session.groups.push(g);
                        }
                    }
                    session.active = Some(id);
                    session.relayout();
                    session.mark_visible_dirty();
                }
                Err(e) => send(st, cid, ServerMsg::Error(format!("cannot spawn shell: {e}"))),
            }
            st.sessions[si] = session;
            broadcast_session(st, sid);
            broadcast_layout(st, sid);
        }
        ClientMsg::SetLayout { tree } => {
            let Some(sid) = attached else { return };
            let Some(s) = st.sessions.iter_mut().find(|s| s.id == sid) else { return };
            let mut want = tree.tabs();
            want.sort_unstable();
            let Some(g) = s.groups.iter().position(|g| {
                let mut have = g.tabs();
                have.sort_unstable();
                have == want
            }) else {
                return;
            };
            if s.groups[g] != tree {
                s.groups[g] = tree;
                s.relayout();
                broadcast_layout(st, sid);
            }
        }
        ClientMsg::ListSessions => {
            let list = all_sessions(st);
            send(st, cid, ServerMsg::Sessions(list));
        }
        ClientMsg::CreateSession { name, cwd, attach } => {
            let name = unique_name(st, name);
            let id = st.next_id;
            st.next_id += 1;
            let size = WindowSize { num_lines: 24, num_cols: 80, cell_width: 8, cell_height: 16 };
            let mut session =
                Session { id, name, created: now(), last_active: now(), tabs: vec![], active: None, size, groups: Vec::new() };
            match spawn_tab(st, &mut session, cwd) {
                Ok(tab) => {
                    session.active = Some(tab.id);
                    session.tabs.push(tab);
                }
                Err(e) => {
                    send(st, cid, ServerMsg::Error(format!("cannot spawn shell: {e}")));
                    return;
                }
            }
            st.sessions.push(session);
            if attach {
                do_attach(st, cid, id);
            } else {
                let info = session_info(st, st.sessions.last().unwrap());
                send(st, cid, ServerMsg::Sessions(vec![info]));
            }
        }
        ClientMsg::KillSession { session } => {
            kill_session(st, session);
            send(st, cid, ServerMsg::Ok);
        }
        ClientMsg::RenameSession { session, name } => {
            if st.sessions.iter().any(|s| s.name == name && s.id != session) {
                send(st, cid, ServerMsg::Error(format!("session '{name}' already exists")));
                return;
            }
            if let Some(s) = st.sessions.iter_mut().find(|s| s.id == session) {
                s.name = name;
            }
            broadcast_session(st, session);
            send(st, cid, ServerMsg::Ok);
        }
        ClientMsg::Attach { session } => do_attach(st, cid, session),
        ClientMsg::Detach => {
            if let Some(c) = st.clients.get_mut(&cid) {
                c.attached = None;
            }
            if let Some(sid) = attached {
                broadcast_session(st, sid);
            }
        }
        ClientMsg::NewTab { cwd } => {
            let Some(sid) = attached else { return };
            let Some(pos) = st.sessions.iter().position(|s| s.id == sid) else { return };
            // Default to the active tab's cwd.
            let cwd = cwd.or_else(|| {
                let s = &st.sessions[pos];
                s.tabs.iter().find(|t| Some(t.id) == s.active).and_then(|t| t.cwd.clone())
            });
            let mut session = std::mem::replace(&mut st.sessions[pos], placeholder());
            match spawn_tab(st, &mut session, cwd) {
                Ok(tab) => {
                    let id = tab.id;
                    let idx = session
                        .active
                        .and_then(|a| session.tabs.iter().position(|t| t.id == a))
                        .map(|i| i + 1)
                        .unwrap_or(session.tabs.len());
                    session.tabs.insert(idx, tab);
                    session.active = Some(id);
                }
                Err(e) => send(st, cid, ServerMsg::Error(format!("cannot spawn shell: {e}"))),
            }
            st.sessions[pos] = session;
            broadcast_session(st, sid);
        }
        ClientMsg::CloseTab { tab } => {
            if let Some((si, ti)) = find_tab(st, tab) {
                remove_tab(st, si, ti);
            }
        }
        ClientMsg::SelectTab { tab } => {
            if let Some((si, ti)) = find_tab(st, tab) {
                let s = &mut st.sessions[si];
                s.active = Some(tab);
                s.tabs[ti].dirty = true;
                s.tabs[ti].bell = false;
                s.mark_visible_dirty();
                let sid = s.id;
                broadcast_session(st, sid);
            }
        }
        ClientMsg::SetTabName { tab, name } => {
            if let Some((si, ti)) = find_tab(st, tab) {
                let name = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
                if st.sessions[si].tabs[ti].name != name {
                    st.sessions[si].tabs[ti].name = name;
                    let sid = st.sessions[si].id;
                    broadcast_session(st, sid);
                }
            }
        }
        ClientMsg::SetTabParent { tab, parent } => {
            if let Some((si, ti)) = find_tab(st, tab) {
                let s = &mut st.sessions[si];
                // Only a tab of the same session, and one level deep.
                let ok = parent.is_none_or(|p| p != tab && s.tabs.iter().any(|t| t.id == p && t.parent.is_none()));
                if ok && s.tabs[ti].parent != parent {
                    s.tabs[ti].parent = parent;
                    let sid = s.id;
                    broadcast_session(st, sid);
                }
            }
        }
        ClientMsg::MoveTab { tab, to } => {
            if let Some((si, ti)) = find_tab(st, tab) {
                let s = &mut st.sessions[si];
                let t = s.tabs.remove(ti);
                let to = to.min(s.tabs.len());
                s.tabs.insert(to, t);
                let sid = s.id;
                broadcast_session(st, sid);
            }
        }
        ClientMsg::Input { tab, data } => {
            if let Some((si, ti)) = find_tab(st, tab) {
                let s = &mut st.sessions[si];
                s.last_active = now();
                let t = &mut s.tabs[ti];
                // Typing snaps the view back to the bottom, like every terminal.
                {
                    let mut term = t.term.lock();
                    if term.grid().display_offset() != 0 {
                        term.scroll_display(Scroll::Bottom);
                        t.dirty = true;
                    }
                }
                if data.contains(&b'\r') {
                    t.last_enter.store(now_ms(), Ordering::Relaxed);
                }
                t.write(&data);
            }
        }
        ClientMsg::Resize { cols, rows, cell_w, cell_h } => {
            let Some(sid) = attached else { return };
            let Some(s) = st.sessions.iter_mut().find(|s| s.id == sid) else { return };
            let ws = WindowSize {
                num_lines: rows.max(1),
                num_cols: cols.max(2),
                cell_width: cell_w,
                cell_height: cell_h,
            };
            s.size = ws;
            s.relayout();
        }
        ClientMsg::Scroll { tab, delta } => {
            if let Some((si, ti)) = find_tab(st, tab) {
                let t = &mut st.sessions[si].tabs[ti];
                t.term.lock().scroll_display(Scroll::Delta(delta));
                t.dirty = true;
            }
        }
        ClientMsg::ScrollToBottom { tab } => {
            if let Some((si, ti)) = find_tab(st, tab) {
                let t = &mut st.sessions[si].tabs[ti];
                t.term.lock().scroll_display(Scroll::Bottom);
                t.dirty = true;
            }
        }
        ClientMsg::ClearScrollback { tab } => {
            if let Some((si, ti)) = find_tab(st, tab) {
                let t = &mut st.sessions[si].tabs[ti];
                t.term.lock().grid_mut().clear_history();
                t.dirty = true;
            }
        }
        ClientMsg::JumpCommand { tab, dir } => {
            if let Some((si, ti)) = find_tab(st, tab) {
                let t = &mut st.sessions[si].tabs[ti];
                let mut term = t.term.lock();
                let mut lines: Vec<i32> =
                    find_marks(&term).into_iter().filter(|m| !m.1).map(|m| m.0).collect();
                lines.sort_unstable();
                lines.dedup();
                let top = -(term.grid().display_offset() as i32);
                let target = if dir < 0 {
                    lines.iter().rev().find(|&&l| l < top).copied()
                } else {
                    lines.iter().find(|&&l| l > top).copied()
                };
                match target {
                    Some(l) => scroll_line_to_top(&mut term, l),
                    None if dir > 0 => term.scroll_display(Scroll::Bottom),
                    None => {}
                }
                drop(term);
                t.dirty = true;
            }
        }
        ClientMsg::ScrollToBlock { tab, block } => {
            if let Some((si, ti)) = find_tab(st, tab) {
                let t = &mut st.sessions[si].tabs[ti];
                let mut term = t.term.lock();
                let line = find_marks(&term)
                    .into_iter()
                    .filter(|m| !m.1 && m.2 == (block & 0xFFFF) as u16)
                    .map(|m| m.0)
                    .next_back();
                match line {
                    Some(l) => {
                        scroll_line_to_top(&mut term, l);
                        drop(term);
                        t.dirty = true;
                    }
                    None => {
                        drop(term);
                        send(st, cid, ServerMsg::Error("that command is no longer in the scrollback".into()));
                    }
                }
            }
        }
        ClientMsg::SelectionText { tab, start, end } => {
            let Some((si, ti)) = find_tab(st, tab) else { return };
            let text = selection_text(&st.sessions[si].tabs[ti].term.lock(), start, end);
            let reply = if text.trim().is_empty() {
                ServerMsg::Error("the selection is no longer in the scrollback".into())
            } else {
                ServerMsg::Clipboard(text)
            };
            send(st, cid, reply);
        }
        ClientMsg::BlockOutput { tab, block } => {
            let Some((si, ti)) = find_tab(st, tab) else { return };
            let t = &st.sessions[si].tabs[ti];
            let id = block.or_else(|| t.blocks.iter().rev().find(|b| b.exit.is_some()).map(|b| b.id));
            let reply = match id {
                None => ServerMsg::Error("no finished command yet".into()),
                Some(id) => match block_output(&t.term.lock(), id) {
                    Some(text) if !text.trim().is_empty() => ServerMsg::Clipboard(text),
                    Some(_) => ServerMsg::Error("that command printed nothing".into()),
                    None => ServerMsg::Error("that command is no longer in the scrollback".into()),
                },
            };
            send(st, cid, reply);
        }
        ClientMsg::Search { tab, query } => {
            let Some((si, ti)) = find_tab(st, tab) else { return };
            let term = st.sessions[si].tabs[ti].term.lock();
            let history = term.grid().history_size() as u32;
            let (hits, more) = search(&term, &query, 20_000);
            drop(term);
            send(st, cid, ServerMsg::SearchHits { tab, query, history, hits, more });
        }
        ClientMsg::ReadTab { tab, lines } => {
            let Some((si, ti)) = find_tab(st, tab) else {
                return send(st, cid, ServerMsg::Error("no such tab".into()));
            };
            let text = tail_text(&st.sessions[si].tabs[ti].term.lock(), lines.clamp(1, 5000) as usize);
            send(st, cid, ServerMsg::Clipboard(text));
        }
        ClientMsg::LogLines { tab, since, max } => {
            let Some((si, ti)) = find_tab(st, tab) else {
                return send(st, cid, ServerMsg::Error("no such tab".into()));
            };
            let logs = st.sessions[si].tabs[ti].logs.clone();
            let (first, lines) = logs.lock().unwrap_or_else(|e| e.into_inner()).since(since, max.clamp(1, 20_000) as usize);
            send(st, cid, ServerMsg::LogLines { tab, first, lines });
        }
        ClientMsg::TabBlocks { tab } => {
            let Some((si, ti)) = find_tab(st, tab) else {
                return send(st, cid, ServerMsg::Error("no such tab".into()));
            };
            let blocks = st.sessions[si].tabs[ti].blocks.clone();
            send(st, cid, ServerMsg::Blocks { tab, blocks });
        }
        ClientMsg::NewTabIn { session, cwd } => {
            let Some(pos) = st.sessions.iter().position(|s| s.id == session) else {
                return send(st, cid, ServerMsg::Error("no such session".into()));
            };
            let cwd = cwd.or_else(|| {
                let s = &st.sessions[pos];
                s.tabs.iter().find(|t| Some(t.id) == s.active).and_then(|t| t.cwd.clone())
            });
            let mut s = std::mem::replace(&mut st.sessions[pos], placeholder());
            let reply = match spawn_tab(st, &mut s, cwd) {
                Ok(tab) => {
                    let id = tab.id;
                    s.tabs.push(tab);
                    ServerMsg::TabCreated(id)
                }
                Err(e) => ServerMsg::Error(format!("cannot spawn shell: {e}")),
            };
            st.sessions[pos] = s;
            broadcast_session(st, session);
            send(st, cid, reply);
        }
        ClientMsg::History { limit } => {
            let h = read_history(limit);
            send(st, cid, ServerMsg::History(h));
        }
        ClientMsg::Shutdown => {
            send(st, cid, ServerMsg::Ok);
            st.shutdown = true;
        }
    }
}

fn placeholder() -> Session {
    Session {
        id: 0,
        name: String::new(),
        created: 0,
        last_active: 0,
        tabs: vec![],
        active: None,
        size: WindowSize { num_lines: 1, num_cols: 1, cell_width: 1, cell_height: 1 },
        groups: Vec::new(),
    }
}

fn resize_tab(t: &mut Tab, ws: WindowSize) {
    let mut cur = t.size.lock().unwrap();
    if cur.num_cols == ws.num_cols && cur.num_lines == ws.num_lines {
        *cur = ws;
        return;
    }
    *cur = ws;
    drop(cur);
    t.term.lock().resize(TermSize { cols: ws.num_cols as usize, lines: ws.num_lines as usize });
    if let Some(pty) = &mut t.pty {
        pty.on_resize(ws);
    }
    t.dirty = true;
}

fn do_attach(st: &mut State, cid: ClientId, sid: SessionId) {
    if !st.sessions.iter().any(|s| s.id == sid) {
        send(st, cid, ServerMsg::Error(format!("no session {sid}")));
        return;
    }
    let prev = st.clients.get(&cid).and_then(|c| c.attached);
    if let Some(c) = st.clients.get_mut(&cid) {
        c.attached = Some(sid);
    }
    if let Some(s) = st.sessions.iter_mut().find(|s| s.id == sid) {
        s.last_active = now();
    }
    let info = session_info(st, st.sessions.iter().find(|s| s.id == sid).unwrap());
    send(st, cid, ServerMsg::Attached(info));
    let blocks: Vec<(TabId, Vec<BlockInfo>)> = st
        .sessions
        .iter()
        .find(|s| s.id == sid)
        .map(|s| s.tabs.iter().map(|t| (t.id, t.blocks.clone())).collect())
        .unwrap_or_default();
    for (tab, blocks) in blocks {
        send(st, cid, ServerMsg::Blocks { tab, blocks });
    }
    if st.clients.get(&cid).is_some_and(|c| c.version >= 6) {
        let groups = st.sessions.iter().find(|s| s.id == sid).map(|s| s.groups.clone()).unwrap_or_default();
        send(st, cid, ServerMsg::Layout { session: sid, groups });
    }
    mark_active_dirty(st, sid);
    broadcast_session(st, sid);
    if let Some(p) = prev.filter(|p| *p != sid) {
        broadcast_session(st, p);
    }
}

fn spawn_tab(st: &mut State, session: &mut Session, cwd: Option<PathBuf>) -> anyhow::Result<Tab> {
    let cfg = Config::load();
    let id = st.next_id;
    st.next_id += 1;

    let mut env: HashMap<String, String> = cfg.shell.env.clone();
    env.insert("TERM".into(), "xterm-256color".into());
    env.insert("COLORTERM".into(), "truecolor".into());
    env.insert("TERM_PROGRAM".into(), "wicterm".into());
    env.insert("TERM_PROGRAM_VERSION".into(), env!("CARGO_PKG_VERSION").into());
    env.insert("WICTERM_SESSION".into(), session.name.clone());
    env.insert("WICTERM_TAB".into(), id.to_string());
    if std::env::var("LANG").is_err() && !env.contains_key("LANG") {
        env.insert("LANG".into(), "en_US.UTF-8".into());
    }

    let program = cfg.shell_program();
    let mut args = cfg.shell.args.clone();
    if cfg.shell.integration {
        inject_integration(&program, &mut args, &mut env);
        if cfg.shell.ipython {
            install_ipython(&env);
        }
    }
    let cwd = cwd.filter(|p| p.is_dir()).or_else(dirs::home_dir);
    let opts = tty::Options {
        shell: Some(tty::Shell::new(program, args)),
        working_directory: cwd.clone(),
        drain_on_exit: true,
        env,
        ..Default::default()
    };
    let ws = session.size;
    let pty = tty::new(&opts, ws, id)?;
    let pid = pty.child().id() as i32;
    let fd = pty.file().as_raw_fd();
    let reader = pty.file().try_clone()?;
    let writer = pty.file().try_clone()?;

    let size = Arc::new(Mutex::new(ws));
    let proxy = Proxy { tab: id, tx: st.hub_tx.clone(), size: size.clone() };
    // kitty_keyboard: programs that ask for it (Claude Code…) tell Shift+Enter from Enter.
    // The cursor blinks by default or not in the GUI ([terminal]
    // cursor_blink): frames say whether the program asked for it.
    let tcfg = TermConfig {
        scrolling_history: cfg.terminal.scrollback,
        kitty_keyboard: true,
        osc52: if cfg.terminal.osc52 { Osc52::OnlyCopy } else { Osc52::Disabled },
        ..Default::default()
    };

    let term = Term::new(
        tcfg,
        &TermSize { cols: ws.num_cols as usize, lines: ws.num_lines as usize },
        proxy.clone(),
    );
    let term = Arc::new(FairMutex::new(term));
    if cfg.terminal.banner {
        if let Some(b) = crate::icon::banner(&cfg.window.icon, ws.num_cols as usize) {
            let mut p: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
            p.advance(&mut *term.lock(), b.as_bytes());
        }
    }
    drop(proxy);
    let tx = st.hub_tx.clone();
    let edit: wpty::EditState = Arc::new(std::sync::atomic::AtomicU64::new(wpty::NO_EDIT));
    let logs = crate::logbuf::LogBuf::shared();
    let last_enter: wpty::LastEnter = Arc::new(AtomicU64::new(0));
    wpty::spawn_reader(
        reader,
        term.clone(),
        edit.clone(),
        last_enter.clone(),
        logs.clone(),
        move |ev| {
            let ev = match ev {
                ReaderEvent::Wakeup => PaneEvent::Wakeup,
                ReaderEvent::BlockStart { id, command, parent, source, cell, started } => {
                    PaneEvent::BlockStart { id, command, parent, source, cell, started }
                }
                ReaderEvent::BlockEnd { id, exit } => PaneEvent::BlockEnd { id, exit },
                ReaderEvent::Exit => PaneEvent::Exit,
            };
            let _ = tx.send(Hub::Pane(id, ev));
        },
        || NEXT_BLOCK.fetch_add(1, Ordering::Relaxed),
    );

    let shell_name = std::path::Path::new(&cfg.shell_program())
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "shell".into());

    Ok(Tab {
        id,
        title: shell_name.clone(),
        term,
        pty: Some(pty),
        writer,
        size,
        blocks: Vec::new(),
        pid,
        fd,
        cwd,
        process: Some(shell_name),
        dirty: true,
        bell: false,
        edit,
        logs,
        parent: None,
        last_enter,
        name: None,
    })
}

fn flush_frames(st: &mut State) {
    let mut out: Vec<(ClientId, Frame, Option<FrameExtra>)> = Vec::new();
    for s in &mut st.sessions {
        let viewers: Vec<(ClientId, bool)> = st
            .clients
            .iter()
            .filter(|(_, c)| c.attached == Some(s.id))
            .map(|(id, c)| (*id, c.version >= 6))
            .collect();
        if viewers.is_empty() {
            continue;
        }
        let Some(active) = s.active else { continue };
        // Every pane on screen; a client without split panes gets the
        // active tab only.
        let visible = s.visible();
        for tab in s.tabs.iter_mut().filter(|t| visible.contains(&t.id)) {
            if !tab.dirty {
                continue;
            }
            tab.dirty = false;
            let (frame, extra) = snapshot(tab);
            for (v, panes) in &viewers {
                if *panes || tab.id == active {
                    out.push((*v, frame.clone(), extra.clone()));
                }
            }
        }
    }
    for (cid, frame, extra) in out {
        let tab = frame.tab;
        if let Some(c) = st.clients.get_mut(&cid) {
            // Only what changed since the last frame this client got, when
            // it can take that.
            let diff = if c.version >= 5 { c.last.get(&tab).and_then(|l| l.diff(&frame)) } else { None };
            let msg = match diff {
                Some(d) => ServerMsg::FrameDiff(d),
                None => ServerMsg::Frame(frame.clone()),
            };
            match c.tx.try_send(msg) {
                Ok(()) => {
                    if c.version >= 5 {
                        c.last.insert(tab, frame);
                    }
                    if let Some(x) = extra {
                        let _ = c.tx.try_send(ServerMsg::FrameExtra(x));
                    }
                }
                // Client is behind: drop this frame and retry next tick (the
                // next diff is from the last frame it did get).
                Err(TrySendError::Full(_)) => {
                    if let Some((si, ti)) = find_tab(st, tab) {
                        st.sessions[si].tabs[ti].dirty = true;
                    }
                }
                Err(TrySendError::Disconnected(_)) => {
                    st.clients.remove(&cid);
                }
            }
        }
    }
}

fn conv_color(c: Color) -> WColor {
    match c {
        Color::Spec(rgb) => WColor::Rgb(rgb.r, rgb.g, rgb.b),
        Color::Indexed(i) if i < 16 => WColor::Named(i),
        Color::Indexed(i) => WColor::Indexed(i),
        Color::Named(n) => match n {
            NamedColor::Foreground => WColor::Fg,
            NamedColor::Background => WColor::Bg,
            NamedColor::Cursor => WColor::Cursor,
            NamedColor::BrightForeground => WColor::BrightFg,
            NamedColor::DimForeground => WColor::Dim(8),
            NamedColor::DimBlack => WColor::Dim(0),
            NamedColor::DimRed => WColor::Dim(1),
            NamedColor::DimGreen => WColor::Dim(2),
            NamedColor::DimYellow => WColor::Dim(3),
            NamedColor::DimBlue => WColor::Dim(4),
            NamedColor::DimMagenta => WColor::Dim(5),
            NamedColor::DimCyan => WColor::Dim(6),
            NamedColor::DimWhite => WColor::Dim(7),
            other => WColor::Named((other as usize).min(15) as u8),
        },
    }
}

/// Terminal modes as the GUI gets them.
fn mode_bits(m: TermMode) -> u32 {
    let mut mode = 0u32;
    let mut set = |tm: TermMode, bit: u32| {
        if m.intersects(tm) {
            mode |= bit;
        }
    };
    set(TermMode::APP_CURSOR, proto::mode::APP_CURSOR);
    set(TermMode::KITTY_KEYBOARD_PROTOCOL, proto::mode::KITTY_KEYS);
    set(TermMode::APP_KEYPAD, proto::mode::APP_KEYPAD);
    set(TermMode::BRACKETED_PASTE, proto::mode::BRACKETED_PASTE);
    set(TermMode::ALT_SCREEN, proto::mode::ALT_SCREEN);
    // Mouse tracking modes replace each other: drag or motion tracking also
    // reports clicks and the wheel.
    set(TermMode::MOUSE_MODE, proto::mode::MOUSE_REPORT);
    set(TermMode::SGR_MOUSE, proto::mode::SGR_MOUSE);
    set(TermMode::MOUSE_DRAG, proto::mode::MOUSE_DRAG);
    set(TermMode::MOUSE_MOTION, proto::mode::MOUSE_MOTION);
    set(TermMode::ALTERNATE_SCROLL, proto::mode::ALT_SCROLL);
    set(TermMode::FOCUS_IN_OUT, proto::mode::FOCUS_REPORT);
    mode
}

fn snapshot(tab: &Tab) -> (Frame, Option<FrameExtra>) {
    let term = tab.term.lock();
    let cols = term.columns();
    let rows = term.screen_lines();
    let content = term.renderable_content();
    let offset = content.display_offset as i32;
    let blank = proto::Cell { c: ' ', fg: WColor::Fg, bg: WColor::Bg, flags: 0, extra: None };
    let mut cells = vec![blank; cols * rows];
    let mut marks = Vec::new();
    let mut links = Links::default();
    for ind in content.display_iter {
        let line = ind.point.line.0 + offset;
        if line < 0 || line as usize >= rows {
            continue;
        }
        let col = ind.point.column.0;
        if col >= cols {
            continue;
        }
        let cell = ind.cell;
        let f = cell.flags;
        let mut fl = 0u16;
        if f.contains(Flags::BOLD) {
            fl |= flags::BOLD;
        }
        if f.contains(Flags::ITALIC) {
            fl |= flags::ITALIC;
        }
        if f.intersects(Flags::ALL_UNDERLINES) {
            fl |= flags::UNDERLINE;
        }
        if f.contains(Flags::INVERSE) {
            fl |= flags::INVERSE;
        }
        if f.contains(Flags::DIM) {
            fl |= flags::DIM;
        }
        if f.contains(Flags::HIDDEN) {
            fl |= flags::HIDDEN;
        }
        if f.contains(Flags::STRIKEOUT) {
            fl |= flags::STRIKE;
        }
        if f.contains(Flags::WIDE_CHAR) {
            fl |= flags::WIDE;
        }
        if f.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            fl |= flags::WIDE_SPACER;
        }
        if let Some(h) = cell.hyperlink() {
            links.add(line as u16, col as u16, h.id(), h.uri());
        }
        cells[line as usize * cols + col] = proto::Cell {
            c: cell.c,
            fg: conv_color(cell.fg),
            bg: conv_color(cell.bg),
            flags: fl,
            extra: cell.zerowidth().and_then(|z| {
                let mut s = String::new();
                for &c in z {
                    match wpty::decode_mark(c) {
                        Some((end, id)) => marks.push(Mark { row: line as u16, end, id }),
                        None => s.push(c),
                    }
                }
                if s.is_empty() { None } else { Some(s) }
            }),
        };
    }
    let cur = content.cursor;
    let cl = cur.point.line.0 + offset;
    let shape = match cur.shape {
        _ if cl < 0 || cl as usize >= rows => CursorShape::Hidden,
        ansi::CursorShape::Hidden => CursorShape::Hidden,
        ansi::CursorShape::Beam => CursorShape::Beam,
        ansi::CursorShape::Underline => CursorShape::Underline,
        _ => CursorShape::Block,
    };
    let mode = mode_bits(content.mode);
    let blink = shape != CursorShape::Hidden && term.cursor_style().blinking;
    // Always sent: it also tells the client this daemon knows the newer
    // messages (Search).
    let extra = Some(FrameExtra { tab: tab.id, links: links.runs, blink });

    let frame = Frame {
        tab: tab.id,
        cols: cols as u16,
        rows: rows as u16,
        cells,
        cursor: (cur.point.column.0 as u16, cl.max(0) as u16),
        cursor_shape: shape,
        mode,
        display_offset: content.display_offset as u32,
        history: term.grid().history_size() as u32,
        marks,
        edit: if mode & proto::mode::ALT_SCREEN != 0 {
            None
        } else {
            wpty::decode_edit(tab.edit.load(Ordering::Relaxed))
        },
    };
    (frame, extra)
}

/// The hyperlinks of a screen, as runs of cells (built cell by cell, in order).
#[derive(Default)]
struct Links {
    runs: Vec<Hyperlink>,
    /// (id, uri) of each group.
    groups: Vec<(String, String)>,
}

impl Links {
    fn add(&mut self, row: u16, col: u16, id: &str, uri: &str) {
        if let Some(r) = self.runs.last_mut()
            && r.row == row
            && r.end == col
            && self.groups[r.group as usize].0 == id
            && r.uri == uri
        {
            r.end = col + 1;
            return;
        }
        let group = match self.groups.iter().position(|(i, u)| i == id && u == uri) {
            Some(g) => g,
            None => {
                self.groups.push((id.to_string(), uri.to_string()));
                self.groups.len() - 1
            }
        };
        self.runs.push(Hyperlink { row, start: col, end: col + 1, group: group as u16, uri: uri.to_string() });
    }
}

/// Poll each tab's foreground process and working directory (macOS libproc).
fn refresh_meta(st: &mut State) {
    let mut changed = Vec::new();
    for s in &mut st.sessions {
        let mut any = false;
        for t in &mut s.tabs {
            let fg = unsafe { libc::tcgetpgrp(t.fd) };
            let pid = if fg > 0 { fg } else { t.pid };
            let cwd = proc_cwd(pid).or_else(|| proc_cwd(t.pid));
            let process = proc_name(pid);
            if cwd.is_some() && cwd != t.cwd {
                t.cwd = cwd;
                any = true;
            }
            if process.is_some() && process != t.process {
                t.process = process;
                any = true;
            }
        }
        if any {
            changed.push(s.id);
        }
    }
    for sid in changed {
        broadcast_session(st, sid);
    }
}

#[cfg(target_os = "macos")]
fn proc_cwd(pid: i32) -> Option<PathBuf> {
    use std::ffi::CStr;
    unsafe {
        let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as i32;
        let r = libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        );
        if r != size {
            return None;
        }
        let p = CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr() as *const libc::c_char);
        let s = p.to_string_lossy();
        if s.is_empty() { None } else { Some(PathBuf::from(s.into_owned())) }
    }
}

#[cfg(target_os = "macos")]
fn proc_name(pid: i32) -> Option<String> {
    let mut buf = [0u8; 256];
    let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr() as *mut libc::c_void, buf.len() as u32) };
    if n <= 0 {
        // proc_name is denied for processes of other users (e.g. setuid-root `top`);
        // the kernel process table (what `ps` reads) still has the short name.
        return sysctl_comm(pid);
    }
    Some(String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

/// `kinfo_proc.kp_proc.p_comm` via sysctl(KERN_PROC_PID). Layout from <sys/sysctl.h>
/// (size 648, p_comm at 243, 17 bytes) — identical on x86_64 and arm64.
#[cfg(target_os = "macos")]
fn sysctl_comm(pid: i32) -> Option<String> {
    const SIZE: usize = 648;
    const COMM: usize = 243;
    let mut buf = [0u8; SIZE];
    let mut len = SIZE;
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];
    let r = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            4,
            buf.as_mut_ptr() as *mut libc::c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 || len != SIZE {
        return None;
    }
    let comm = &buf[COMM..COMM + 17];
    let end = comm.iter().position(|&b| b == 0).unwrap_or(comm.len());
    let s = String::from_utf8_lossy(&comm[..end]).into_owned();
    if s.is_empty() { None } else { Some(s) }
}

#[cfg(not(target_os = "macos"))]
fn proc_cwd(pid: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(not(target_os = "macos"))]
fn proc_name(pid: i32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|s| s.trim().to_string())
}

// ------------------------------------------------------------------ blocks

fn broadcast_blocks(st: &mut State, si: usize, ti: usize) {
    let sid = st.sessions[si].id;
    let tab = st.sessions[si].tabs[ti].id;
    let blocks = st.sessions[si].tabs[ti].blocks.clone();
    let targets: Vec<_> =
        st.clients.iter().filter(|(_, c)| c.attached == Some(sid)).map(|(id, _)| *id).collect();
    for c in targets {
        send(st, c, ServerMsg::Blocks { tab, blocks: blocks.clone() });
    }
}

/// All block marks in the grid (scrollback + screen): (line, is_end, id16).
fn find_marks<T>(term: &Term<T>) -> Vec<(i32, bool, u16)> {
    let grid = term.grid();
    let hist = grid.history_size() as i32;
    let rows = term.screen_lines() as i32;
    let cols = term.columns();
    let mut out = Vec::new();
    for l in -hist..rows {
        let row = &grid[Line(l)];
        for c in 0..cols {
            if let Some(z) = row[Column(c)].zerowidth() {
                for &ch in z {
                    if let Some((end, id)) = wpty::decode_mark(ch) {
                        out.push((l, end, id));
                    }
                }
            }
        }
    }
    out
}

fn scroll_line_to_top(term: &mut Term<Proxy>, line: i32) {
    let offset = (-line).clamp(0, term.grid().history_size() as i32);
    term.scroll_display(Scroll::Bottom);
    if offset > 0 {
        term.scroll_display(Scroll::Delta(offset));
    }
}

fn line_text<T>(term: &Term<T>, l: i32) -> (String, bool) {
    let row = &term.grid()[Line(l)];
    let cols = term.columns();
    let mut s = String::new();
    for c in 0..cols {
        let cell = &row[Column(c)];
        if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        s.push(cell.c);
        if let Some(z) = cell.zerowidth() {
            s.extend(z.iter().filter(|c| wpty::decode_mark(**c).is_none()));
        }
    }
    let wrapped = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    if !wrapped {
        let t = s.trim_end().len();
        s.truncate(t);
    }
    (s, wrapped)
}

/// Where `query` is in the scrollback and on the screen, oldest first, at
/// most `max` (and whether there were more). A line wrapped onto the next is
/// one line, so a match can go over the wrap. Smart case.
fn search<T>(term: &Term<T>, query: &str, max: usize) -> (Vec<SearchHit>, bool) {
    let q: Vec<char> = query.chars().collect();
    if q.is_empty() {
        return (Vec::new(), false);
    }
    let case = q.iter().any(|c| c.is_uppercase());
    let fold = |c: char| if case { c } else { c.to_lowercase().next().unwrap_or(c) };
    let q: Vec<char> = q.into_iter().map(fold).collect();
    let history = term.grid().history_size() as i64;
    let cols = term.columns();
    let last = term.screen_lines() as i64 - 1;
    let mut hits = Vec::new();
    // One logical line: its characters and the cell each one starts at.
    let mut chars: Vec<char> = Vec::new();
    let mut at: Vec<(u16, i64)> = Vec::new();
    for abs in 0..=history + last {
        let row = &term.grid()[Line((abs - history) as i32)];
        for c in 0..cols {
            let cell = &row[Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            chars.push(fold(cell.c));
            at.push((c as u16, abs));
        }
        if row[Column(cols - 1)].flags.contains(Flags::WRAPLINE) && abs < history + last {
            continue;
        }
        let mut i = 0;
        while i + q.len() <= chars.len() {
            if chars[i..i + q.len()] == q[..] {
                if hits.len() == max {
                    return (hits, true);
                }
                hits.push(SearchHit { start: at[i], end: at[i + q.len() - 1] });
                i += q.len();
            } else {
                i += 1;
            }
        }
        chars.clear();
        at.clear();
    }
    (hits, false)
}

/// Text of a selection in scrollback coordinates (line 0 = the oldest line
/// kept). A line that wraps onto the next is joined to it.
fn selection_text<T>(term: &Term<T>, start: (u16, i64), end: (u16, i64)) -> String {
    let history = term.grid().history_size() as i64;
    let last = term.screen_lines() as i64 - 1;
    let cols = term.columns();
    let mut out = String::new();
    for abs in start.1.max(0)..=end.1 {
        let l = abs - history;
        if l > last {
            break;
        }
        let (text, wrapped) = line_text(term, l as i32);
        let chars: Vec<char> = text.chars().collect();
        let c0 = if abs == start.1 { start.0 as usize } else { 0 };
        let c1 = if abs == end.1 { (end.0 as usize + 1).min(cols) } else { chars.len() };
        let part: String = chars.get(c0.min(chars.len())..c1.min(chars.len())).map(|c| c.iter().collect()).unwrap_or_default();
        if abs == end.1 || !wrapped {
            out.push_str(part.trim_end());
        } else {
            out.push_str(&part);
        }
        if abs != end.1 && !wrapped {
            out.push('\n');
        }
    }
    out
}

/// The last `n` lines of text (scrollback + screen), without trailing blank lines.
fn tail_text<T>(term: &Term<T>, n: usize) -> String {
    let top = -(term.grid().history_size() as i32);
    let mut bottom = term.screen_lines() as i32 - 1;
    let cursor = term.grid().cursor.point.line.0;
    while bottom > cursor && line_text(term, bottom).0.is_empty() {
        bottom -= 1;
    }
    // Walk up collecting logical lines (wrapped rows joined).
    let mut lines: Vec<String> = Vec::new();
    let mut l = bottom;
    while l >= top && lines.len() < n {
        let mut row = line_text(term, l).0;
        // Prepend rows that wrap into this one.
        while l - 1 >= top && line_text(term, l - 1).1 {
            l -= 1;
            row = line_text(term, l).0 + &row;
        }
        lines.push(row);
        l -= 1;
    }
    lines.reverse();
    lines.join("\n")
}

/// Text printed by block `id`, if its command line is still in the grid.
fn block_output<T>(term: &Term<T>, id: BlockId) -> Option<String> {
    let id16 = (id & 0xFFFF) as u16;
    let marks = find_marks(term);
    let start = marks.iter().filter(|m| !m.1 && m.2 == id16).map(|m| m.0).next_back()?;
    let end = marks
        .iter()
        .filter(|m| m.1 && m.2 == id16 && m.0 >= start)
        .map(|m| m.0)
        .next()
        .unwrap_or(term.grid().cursor.point.line.0);
    let mut out = String::new();
    for l in start + 1..=end {
        let (text, wrapped) = line_text(term, l);
        out.push_str(&text);
        if !wrapped && l != end {
            out.push('\n');
        }
    }
    Some(out)
}

// ----------------------------------------------------------------- history

fn history_path() -> PathBuf {
    proto::runtime_dir().join("history.jsonl")
}

fn append_history(e: &HistoryEntry) {
    if e.command.trim().is_empty() {
        return;
    }
    let Ok(line) = serde_json::to_string(e) else { return };
    let res = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(history_path())
        .and_then(|mut f| writeln!(f, "{line}"));
    if let Err(err) = res {
        log::warn!("history: {err}");
    }
}

fn read_history(limit: usize) -> Vec<HistoryEntry> {
    let Ok(f) = File::open(history_path()) else { return Vec::new() };
    let all: Vec<HistoryEntry> = BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str(&l).ok())
        .collect();
    let skip = all.len().saturating_sub(limit);
    all.into_iter().skip(skip).rev().collect()
}

// ------------------------------------------------------- shell integration

const ZSHENV: &str = include_str!("shell/zshenv");
const ZSH: &str = include_str!("shell/wicterm.zsh");
const BASH: &str = include_str!("shell/wicterm.bash");
const FISH: &str = include_str!("shell/fish/wicterm.fish");
const IPYTHON: &str = include_str!("shell/wicterm_ipython.py");

/// Keep IPython's startup file for cells up to date, in the IPython folder
/// of the shell about to start (`$IPYTHONDIR`, else ~/.ipython). Only where
/// IPython has run before (its folder exists): nothing is created for people
/// who don't use it.
fn install_ipython(env: &HashMap<String, String>) {
    let base = env
        .get("IPYTHONDIR")
        .cloned()
        .or_else(|| std::env::var("IPYTHONDIR").ok())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".ipython")));
    let Some(base) = base.filter(|b| b.is_dir()) else { return };
    let path = base.join("profile_default/startup/99-wicterm.py");
    if std::fs::read_to_string(&path).is_ok_and(|s| s == IPYTHON) {
        return;
    }
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    if let Err(e) = std::fs::write(&path, IPYTHON) {
        log::warn!("ipython cells: {}: {e}", path.display());
    }
}

/// Write the integration scripts under the runtime dir (once per daemon).
fn shell_dir() -> &'static PathBuf {
    SHELL_DIR.get_or_init(|| {
        let dir = proto::runtime_dir().join("shell");
        let files = [
            (dir.join(".zshenv"), ZSHENV),
            (dir.join("wicterm.zsh"), ZSH),
            (dir.join("wicterm.bash"), BASH),
            (dir.join("fish/vendor_conf.d/wicterm.fish"), FISH),
        ];
        for (path, body) in files {
            if let Some(p) = path.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            if let Err(e) = std::fs::write(&path, body) {
                log::warn!("shell integration: {}: {e}", path.display());
            }
        }
        dir
    })
}

fn inject_integration(program: &str, args: &mut Vec<String>, env: &mut HashMap<String, String>) {
    let dir = shell_dir();
    let name = std::path::Path::new(program).file_name().and_then(|s| s.to_str()).unwrap_or("");
    env.insert("WICTERM_SHELL_DIR".into(), dir.display().to_string());
    match name {
        "zsh" => {
            let orig = env.get("ZDOTDIR").cloned().or_else(|| std::env::var("ZDOTDIR").ok());
            if let Some(o) = orig {
                env.insert("WICTERM_ORIG_ZDOTDIR".into(), o);
            }
            env.insert("ZDOTDIR".into(), dir.display().to_string());
        }
        "bash" => {
            // --rcfile only applies to non-login interactive shells; our rcfile
            // sources the login files itself.
            args.retain(|a| a != "-l" && a != "--login");
            args.splice(0..0, ["--rcfile".to_string(), dir.join("wicterm.bash").display().to_string(), "-i".into()]);
        }
        "fish" => {
            let base = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
            env.insert("XDG_DATA_DIRS".into(), format!("{}:{base}", dir.display()));
        }
        _ => {}
    }
}

#[cfg(test)]
mod mode_tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, test::TermSize};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    #[test]
    fn motion_tracking_still_reports_the_mouse() {
        // What Claude Code sends: the last tracking mode replaces the others.
        let mut term = Term::new(Config::default(), &TermSize::new(80, 24), VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut term, b"\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h");
        let m = mode_bits(*term.mode());
        assert_ne!(m & proto::mode::MOUSE_REPORT, 0);
        assert_ne!(m & proto::mode::MOUSE_MOTION, 0);
        assert_ne!(m & proto::mode::SGR_MOUSE, 0);
        p.advance(&mut term, b"\x1b[?1003l");
        assert_eq!(mode_bits(*term.mode()) & proto::mode::MOUSE_ANY, 0);
    }

    #[test]
    fn hyperlinks_are_runs_of_cells() {
        let mut term = Term::new(Config::default(), &TermSize::new(10, 3), VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        // A link wrapped over two rows, plain text, then another link.
        p.advance(&mut term, b"ab\x1b]8;id=1;https://ex.com/x\x1b\\0123456789\x1b]8;;\x1b\\ \x1b]8;;file:///tmp/a\x07ls\x1b]8;;\x07");
        let mut links = Links::default();
        for ind in term.renderable_content().display_iter {
            if let Some(h) = ind.cell.hyperlink() {
                links.add(ind.point.line.0 as u16, ind.point.column.0 as u16, h.id(), h.uri());
            }
        }
        let got: Vec<_> = links.runs.iter().map(|h| (h.row, h.start, h.end, h.group, h.uri.as_str())).collect();
        assert_eq!(got, vec![(0, 2, 10, 0, "https://ex.com/x"), (1, 0, 2, 0, "https://ex.com/x"), (1, 3, 5, 1, "file:///tmp/a")]);
    }

    #[test]
    fn search_finds_matches_across_wraps_in_smart_case() {
        let mut term = Term::new(Config::default(), &TermSize::new(10, 3), VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        // "0123456789abc" wraps; the screen keeps the last 3 rows.
        p.advance(&mut term, b"Error one\r\nerror two\r\n012345678ERror\r\nlast");
        let (hits, more) = search(&term, "error", 100);
        let at: Vec<_> = hits.iter().map(|h| (h.start, h.end)).collect();
        // Line 2 wraps onto line 3: the third one goes over the wrap.
        assert_eq!(at, vec![((0, 0), (4, 0)), ((0, 1), (4, 1)), ((9, 2), (3, 3))]);
        assert!(!more);
        assert_eq!(search(&term, "Error", 100).0.len(), 1);
        let (hits, more) = search(&term, "e", 2);
        assert_eq!((hits.len(), more), (2, true));
        assert!(search(&term, "", 10).0.is_empty());
    }

    #[test]
    fn programs_ask_for_a_blinking_cursor() {
        let mut term = Term::new(Config::default(), &TermSize::new(10, 3), VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        assert!(!term.cursor_style().blinking);
        p.advance(&mut term, b"\x1b[5 q");
        assert!(term.cursor_style().blinking);
        p.advance(&mut term, b"\x1b[6 q");
        assert!(!term.cursor_style().blinking);
        let mut cfg = Config::default();
        cfg.default_cursor_style.blinking = true;
        assert!(Term::new(cfg, &TermSize::new(10, 3), VoidListener).cursor_style().blinking);
    }

    #[test]
    fn osc52_copies_and_never_pastes() {
        #[derive(Clone)]
        struct Got(Arc<Mutex<Vec<String>>>);
        impl EventListener for Got {
            fn send_event(&self, e: Event) {
                let s = match e {
                    Event::ClipboardStore(_, t) => format!("store {t}"),
                    Event::ClipboardLoad(..) => "load".into(),
                    _ => return,
                };
                self.0.lock().unwrap().push(s);
            }
        }
        let got = Got(Arc::new(Mutex::new(Vec::new())));
        let cfg = Config { osc52: Osc52::OnlyCopy, ..Default::default() };
        let mut term = Term::new(cfg, &TermSize::new(10, 3), got.clone());
        let mut p: Processor<StdSyncHandler> = Processor::new();
        // "hola" in base64, then a request to read the clipboard.
        p.advance(&mut term, b"\x1b]52;c;aG9sYQ==\x07\x1b]52;c;?\x07");
        assert_eq!(*got.0.lock().unwrap(), vec!["store hola".to_string()]);
        let mut term = Term::new(Config { osc52: Osc52::Disabled, ..Default::default() }, &TermSize::new(10, 3), got.clone());
        p.advance(&mut term, b"\x1b]52;c;aG9sYQ==\x07");
        assert_eq!(got.0.lock().unwrap().len(), 1);
    }

    #[test]
    fn selection_text_reaches_the_scrollback() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, test::TermSize};
        let mut term = Term::new(Config::default(), &TermSize::new(10, 3), VoidListener);
        let mut p: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
        // "0123456789abc" wraps onto a second row.
        p.advance(&mut term, b"line one\r\nline two\r\n0123456789abc\r\nline four\r\nlast");
        assert_eq!(term.grid().history_size(), 3);
        // Line 0 is the oldest kept: from "one" to "four" (inclusive columns).
        assert_eq!(selection_text(&term, (5, 0), (8, 4)), "one\nline two\n0123456789abc\nline four");
        assert_eq!(selection_text(&term, (0, 5), (3, 5)), "last");
    }
}
