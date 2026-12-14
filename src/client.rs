//! Client side of the daemon connection, shared by the GUI and the CLI.

use crate::proto::{self, ClientMsg, ServerMsg, SessionInfo};
use std::io::{BufReader, BufWriter};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct Conn {
    pub reader: BufReader<UnixStream>,
    pub writer: BufWriter<UnixStream>,
    /// The last frame of each tab, to rebuild frames sent as diffs.
    pub frames: proto::FrameBase,
    /// The protocol the daemon agreed to in Hello.
    pub version: u32,
}

impl Conn {
    pub fn send(&mut self, msg: &ClientMsg) -> std::io::Result<()> {
        proto::write_msg(&mut self.writer, msg)
    }

    /// The next message; a FrameDiff comes back as the whole Frame.
    pub fn recv(&mut self) -> std::io::Result<ServerMsg> {
        loop {
            let msg = proto::read_msg(&mut self.reader)?;
            match self.frames.take(msg) {
                Ok(m) => return Ok(m),
                Err(()) => self.send(&ClientMsg::Resync)?,
            }
        }
    }

    /// Send a request and wait for the first reply that is not a frame/update.
    pub fn request(&mut self, msg: &ClientMsg) -> anyhow::Result<ServerMsg> {
        self.send(msg)?;
        loop {
            match self.recv()? {
                ServerMsg::Frame(_) | ServerMsg::SessionUpdate(_) | ServerMsg::Bell { .. } => continue,
                ServerMsg::Error(e) => anyhow::bail!(e),
                other => return Ok(other),
            }
        }
    }

    pub fn sessions(&mut self) -> anyhow::Result<Vec<SessionInfo>> {
        match self.request(&ClientMsg::ListSessions)? {
            ServerMsg::Sessions(s) => Ok(s),
            other => anyhow::bail!("unexpected reply: {other:?}"),
        }
    }

    pub fn find(&mut self, name_or_id: &str) -> anyhow::Result<SessionInfo> {
        let list = self.sessions()?;
        list.iter()
            .find(|s| s.name == name_or_id || s.id.to_string() == name_or_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no session named '{name_or_id}'"))
    }
}

fn try_connect() -> std::io::Result<Conn> {
    let s = UnixStream::connect(proto::socket_path())?;
    let w = s.try_clone()?;
    let mut c = Conn { reader: BufReader::new(s), writer: BufWriter::new(w), frames: Default::default(), version: proto::PROTOCOL_VERSION };
    // Ask for the newest version; the daemon answers the one both speak
    // (an older daemon always answers its own).
    c.send(&ClientMsg::Hello { version: proto::PROTOCOL_LATEST })?;
    match c.recv()? {
        ServerMsg::Hello { version, .. } if (proto::PROTOCOL_VERSION..=proto::PROTOCOL_LATEST).contains(&version) => {
            c.version = version;
            Ok(c)
        }
        ServerMsg::Hello { version, .. } => Err(std::io::Error::other(format!(
            "daemon speaks protocol v{version}, client v{}–v{}; run `wicterm kill-server`",
            proto::PROTOCOL_VERSION,
            proto::PROTOCOL_LATEST
        ))),
        _ => Err(std::io::Error::other("bad handshake")),
    }
}

/// PID of the running daemon, whatever protocol version it speaks (the
/// handshake reply's layout is the same in every version).
pub fn daemon_pid() -> Option<u32> {
    let s = UnixStream::connect(proto::socket_path()).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let w = s.try_clone().ok()?;
    let mut c = Conn { reader: BufReader::new(s), writer: BufWriter::new(w), frames: Default::default(), version: proto::PROTOCOL_VERSION };
    c.send(&ClientMsg::Hello { version: proto::PROTOCOL_VERSION }).ok()?;
    match c.recv().ok()? {
        ServerMsg::Hello { pid, .. } => Some(pid),
        _ => None,
    }
}

/// Connect without starting the daemon.
pub fn connect_existing() -> anyhow::Result<Conn> {
    try_connect().map_err(|e| anyhow::anyhow!("daemon not reachable ({e}); is it running?"))
}

/// Connect, starting the daemon in the background if needed.
pub fn connect() -> anyhow::Result<Conn> {
    if let Ok(c) = try_connect() {
        return Ok(c);
    }
    spawn_daemon()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match try_connect() {
            Ok(c) => return Ok(c),
            Err(e) if Instant::now() > deadline => {
                anyhow::bail!("daemon did not start: {e} (see {})", log_path().display())
            }
            Err(_) => std::thread::sleep(Duration::from_millis(40)),
        }
    }
}

pub fn log_path() -> std::path::PathBuf {
    proto::runtime_dir().join("daemon.log")
}

fn spawn_daemon() -> anyhow::Result<()> {
    std::fs::create_dir_all(proto::runtime_dir())?;
    let exe = std::env::current_exe()?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(log_path())?;
    let mut cmd = Command::new(exe);
    cmd.arg("daemon")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .current_dir(dirs::home_dir().unwrap_or_else(|| "/".into()));
    // Detach from the GUI's process group so closing the window keeps the sessions.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Frame;

    /// A real daemon (in a temporary runtime dir), a client of protocol 4
    /// (whole frames) and one of 5 (diffs) attached to the same session:
    /// both end with the same screen, and the second got diffs.
    /// `cargo test --bin wicterm diffs_end_to_end -- --ignored`
    #[test]
    #[ignore]
    fn diffs_end_to_end() {
        let dir = std::env::temp_dir().join(format!("wicterm-diff-test-{}", std::process::id()));
        unsafe { std::env::set_var("WICTERM_RUNTIME_DIR", &dir) };
        std::thread::spawn(|| crate::daemon::run(true));
        let open = |version: u32| {
            let deadline = Instant::now() + Duration::from_secs(5);
            let s = loop {
                match UnixStream::connect(proto::socket_path()) {
                    Ok(s) => break s,
                    Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                    Err(e) => panic!("{e}"),
                }
            };
            s.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
            let w = s.try_clone().unwrap();
            let mut c = Conn { reader: BufReader::new(s), writer: BufWriter::new(w), frames: Default::default(), version: proto::PROTOCOL_VERSION };
            c.send(&ClientMsg::Hello { version }).unwrap();
            match proto::read_msg::<_, ServerMsg>(&mut c.reader).unwrap() {
                ServerMsg::Hello { version: v, .. } => assert_eq!(v, version),
                m => panic!("{m:?}"),
            }
            c
        };
        let mut old = open(4);
        let mut new = open(5);
        old.send(&ClientMsg::CreateSession { name: Some("diff".into()), cwd: None, attach: true }).unwrap();
        let sid = loop {
            if let ServerMsg::Attached(s) = proto::read_msg::<_, ServerMsg>(&mut old.reader).unwrap() {
                break s.id;
            }
        };
        new.send(&ClientMsg::Attach { session: sid }).unwrap();
        old.send(&ClientMsg::Resize { cols: 80, rows: 24, cell_w: 8, cell_h: 16 }).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let tab = loop {
            if let ServerMsg::Attached(s) = proto::read_msg::<_, ServerMsg>(&mut new.reader).unwrap() {
                break s.active_tab.unwrap();
            }
        };
        let input = b"for i in $(seq 1 60); do echo line $i; sleep 0.01; done; printf 'done\\n'\r".to_vec();
        old.send(&ClientMsg::Input { tab, data: input }).unwrap();
        // Read both until quiet; count what the new one got.
        let drain = |c: &mut Conn, count: &mut (usize, usize, usize)| -> Option<Frame> {
            let mut last = None;
            let quiet = Instant::now() + Duration::from_secs(4);
            while Instant::now() < quiet {
                let Ok(msg) = proto::read_msg::<_, ServerMsg>(&mut c.reader) else { continue };
                let bytes = postcard::to_stdvec(&msg).map(|b| b.len()).unwrap_or(0);
                match &msg {
                    ServerMsg::Frame(_) => (count.0, count.2) = (count.0 + 1, count.2 + bytes),
                    ServerMsg::FrameDiff(_) => (count.1, count.2) = (count.1 + 1, count.2 + bytes),
                    _ => {}
                }
                if let Ok(ServerMsg::Frame(f)) = c.frames.take(msg) {
                    last = Some(f);
                }
            }
            last
        };
        let (mut co, mut cn) = ((0, 0, 0), (0, 0, 0));
        let h = std::thread::spawn(move || {
            let f = drain(&mut old, &mut co);
            (f, co, old)
        });
        let fnew = drain(&mut new, &mut cn).expect("frames");
        let (fold, co, mut old) = h.join().unwrap();
        let fold = fold.expect("frames");
        let text = |f: &Frame| f.cells.iter().map(|c| c.c).collect::<String>();
        assert!(text(&fnew).contains("line 60"), "{}", text(&fnew));
        assert_eq!(fold.cells, fnew.cells);
        assert_eq!(co.1, 0, "protocol 4 got diffs");
        assert!(cn.1 > 0, "protocol 5 got no diffs: {cn:?}");
        eprintln!("protocol 4: {co:?} (frames, diffs, bytes); protocol 5: {cn:?}");
        let _ = old.send(&ClientMsg::KillSession { session: sid });
        let _ = old.send(&ClientMsg::Shutdown);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Split panes with a real daemon: a protocol-6 client splits a tab and
    /// gets the layout and frames of both panes, each tab at its pane's
    /// size; a protocol-4 client on the same session only gets the active
    /// tab. `cargo test --bin wicterm splits_end_to_end -- --ignored`
    #[test]
    #[ignore]
    fn splits_end_to_end() {
        let dir = std::env::temp_dir().join(format!("wicterm-split-test-{}", std::process::id()));
        unsafe { std::env::set_var("WICTERM_RUNTIME_DIR", &dir) };
        std::thread::spawn(|| crate::daemon::run(true));
        let open = |version: u32| {
            let deadline = Instant::now() + Duration::from_secs(5);
            let s = loop {
                match UnixStream::connect(proto::socket_path()) {
                    Ok(s) => break s,
                    Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                    Err(e) => panic!("{e}"),
                }
            };
            s.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
            let w = s.try_clone().unwrap();
            let mut c = Conn { reader: BufReader::new(s), writer: BufWriter::new(w), frames: Default::default(), version };
            c.send(&ClientMsg::Hello { version }).unwrap();
            let _ = proto::read_msg::<_, ServerMsg>(&mut c.reader).unwrap();
            c
        };
        let mut new = open(6);
        new.send(&ClientMsg::CreateSession { name: Some("split".into()), cwd: None, attach: true }).unwrap();
        let (sid, first) = loop {
            if let Ok(ServerMsg::Attached(s)) = proto::read_msg::<_, ServerMsg>(&mut new.reader) {
                break (s.id, s.active_tab.unwrap());
            }
        };
        let mut old = open(4);
        old.send(&ClientMsg::Attach { session: sid }).unwrap();
        new.send(&ClientMsg::Resize { cols: 81, rows: 24, cell_w: 8, cell_h: 16 }).unwrap();
        new.send(&ClientMsg::SplitTab { tab: first, vertical: true }).unwrap();
        // Read until quiet: the layout and the last frame of each tab.
        let read = |c: &mut Conn| {
            let mut layout = None;
            let mut frames: HashMap<u64, (u16, u16)> = HashMap::new();
            let quiet = Instant::now() + Duration::from_secs(3);
            while Instant::now() < quiet {
                let Ok(msg) = proto::read_msg::<_, ServerMsg>(&mut c.reader) else { continue };
                match c.frames.take(msg) {
                    Ok(ServerMsg::Layout { groups, .. }) => layout = Some(groups),
                    Ok(ServerMsg::Frame(f)) => {
                        frames.insert(f.tab, (f.cols, f.rows));
                    }
                    _ => {}
                }
            }
            (layout, frames)
        };
        use std::collections::HashMap;
        let h = std::thread::spawn(move || {
            let r = read(&mut old);
            (r, old)
        });
        let (layout, frames) = read(&mut new);
        let ((old_layout, old_frames), mut old) = h.join().unwrap();
        let groups = layout.expect("a layout");
        assert_eq!(groups.len(), 1);
        let tabs = groups[0].tabs();
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs[0], first);
        assert_eq!(frames.get(&tabs[0]), Some(&(40, 24)), "{frames:?}");
        assert_eq!(frames.get(&tabs[1]), Some(&(40, 24)), "{frames:?}");
        // The old client knows nothing of panes: no layout, the active tab only.
        assert!(old_layout.is_none());
        assert!(old_frames.keys().all(|t| *t == tabs[1]), "{old_frames:?}");
        // Closing a pane gives the whole width back to the other.
        new.send(&ClientMsg::CloseTab { tab: tabs[1] }).unwrap();
        let (layout, frames) = read(&mut new);
        assert_eq!(layout, Some(vec![]));
        assert_eq!(frames.get(&first), Some(&(81, 24)), "{frames:?}");
        let _ = old.send(&ClientMsg::KillSession { session: sid });
        let _ = new.send(&ClientMsg::Shutdown);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
