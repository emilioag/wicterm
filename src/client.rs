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
}

impl Conn {
    pub fn send(&mut self, msg: &ClientMsg) -> std::io::Result<()> {
        proto::write_msg(&mut self.writer, msg)
    }

    pub fn recv(&mut self) -> std::io::Result<ServerMsg> {
        proto::read_msg(&mut self.reader)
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
    let mut c = Conn { reader: BufReader::new(s), writer: BufWriter::new(w) };
    c.send(&ClientMsg::Hello { version: proto::PROTOCOL_VERSION })?;
    match c.recv()? {
        ServerMsg::Hello { version, .. } if version == proto::PROTOCOL_VERSION => Ok(c),
        ServerMsg::Hello { version, .. } => Err(std::io::Error::other(format!(
            "daemon speaks protocol v{version}, client v{}; run `wicterm kill-server`",
            proto::PROTOCOL_VERSION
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
    let mut c = Conn { reader: BufReader::new(s), writer: BufWriter::new(w) };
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
