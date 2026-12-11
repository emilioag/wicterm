//! Redis for the database view: a small RESP2 client over TCP (or TLS,
//! through the SSH tunnel when there is one) and the worker thread of an
//! open connection. Keys are scanned (never KEYS), collections are read in
//! bounded pages, and values travel to the view as the same `Grid` the
//! PostgreSQL tables use, so the grid, the detail panel and the editors are
//! shared.

use super::UserEvent;
use super::db::{self, ConnSpec, DbEvent, Grid, Msg, Req, Ssl};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use winit::event_loop::EventLoopProxy;

/// Keys a scan keeps.
pub const MAX_KEYS: usize = 5000;
/// Elements of a collection shown.
pub const MAX_ITEMS: usize = 1000;
/// Bytes of a string shown.
const MAX_STRING: usize = 1 << 20;

// -------------------------------------------------------------------- RESP

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Nil,
    Int(i64),
    Bulk(Vec<u8>),
    Status(String),
    Error(String),
    Array(Vec<Value>),
}

impl Value {
    pub fn text(&self) -> String {
        match self {
            Value::Nil => String::new(),
            Value::Int(i) => i.to_string(),
            Value::Bulk(b) => show(b),
            Value::Status(s) | Value::Error(s) => s.clone(),
            Value::Array(a) => a.iter().map(|v| v.text()).collect::<Vec<_>>().join(" "),
        }
    }

    fn int(&self) -> i64 {
        match self {
            Value::Int(i) => *i,
            Value::Bulk(b) => String::from_utf8_lossy(b).trim().parse().unwrap_or(0),
            _ => 0,
        }
    }

    fn array(self) -> Vec<Value> {
        match self {
            Value::Array(a) => a,
            _ => Vec::new(),
        }
    }

    fn bytes(self) -> Vec<u8> {
        match self {
            Value::Bulk(b) => b,
            v => v.text().into_bytes(),
        }
    }

    /// As JSON-ish text (nested replies in the console).
    fn json(&self) -> String {
        match self {
            Value::Nil => "null".into(),
            Value::Int(i) => i.to_string(),
            Value::Array(a) => format!("[{}]", a.iter().map(|v| v.json()).collect::<Vec<_>>().join(", ")),
            v => serde_json::Value::String(v.text()).to_string(),
        }
    }
}

/// Bytes as text: UTF-8 as is, other bytes escaped as redis-cli does.
pub fn show(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let mut out = String::new();
            for c in b.utf8_chunks() {
                out.push_str(c.valid());
                for x in c.invalid() {
                    out.push_str(&format!("\\x{x:02x}"));
                }
            }
            out
        }
    }
}

/// The bytes of a text shown by `show` (`\xHH` back to bytes).
pub fn unshow(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 4 <= b.len() && b[i + 1] == b'x' {
            if let Some(v) = std::str::from_utf8(&b[i + 2..i + 4]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<native_tls::TlsStream<TcpStream>>),
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

/// An error of the connection itself (not a reply of the server).
pub struct Broken(pub String);

pub struct Client {
    io: BufReader<Stream>,
    _tunnel: Option<db::Tunnel>,
    pub db: u32,
}

fn encode(args: &[Vec<u8>], out: &mut Vec<u8>) {
    out.extend_from_slice(format!("*{}\r\n", args.len()).as_bytes());
    for a in args {
        out.extend_from_slice(format!("${}\r\n", a.len()).as_bytes());
        out.extend_from_slice(a);
        out.extend_from_slice(b"\r\n");
    }
}

/// Read one reply.
fn read_value(r: &mut impl BufRead) -> Result<Value, Broken> {
    let mut line = Vec::new();
    r.read_until(b'\n', &mut line).map_err(|e| Broken(e.to_string()))?;
    if line.is_empty() {
        return Err(Broken("the server closed the connection".into()));
    }
    while line.last().is_some_and(|c| *c == b'\n' || *c == b'\r') {
        line.pop();
    }
    let (kind, rest) = (line[0], String::from_utf8_lossy(&line[1..]).into_owned());
    let num = || rest.trim().parse::<i64>().map_err(|_| Broken(format!("bad reply: {rest}")));
    Ok(match kind {
        b'+' => Value::Status(rest),
        b'-' => Value::Error(rest),
        b':' => Value::Int(num()?),
        b'$' => {
            let n = num()?;
            if n < 0 {
                Value::Nil
            } else {
                let mut buf = vec![0u8; n as usize + 2];
                r.read_exact(&mut buf).map_err(|e| Broken(e.to_string()))?;
                buf.truncate(n as usize);
                Value::Bulk(buf)
            }
        }
        b'*' => {
            let n = num()?;
            if n < 0 {
                Value::Nil
            } else {
                let mut v = Vec::with_capacity(n.min(4096) as usize);
                for _ in 0..n {
                    v.push(read_value(r)?);
                }
                Value::Array(v)
            }
        }
        _ => return Err(Broken(format!("bad reply: {}", show(&line)))),
    })
}

pub fn args(parts: &[&str]) -> Vec<Vec<u8>> {
    parts.iter().map(|p| p.as_bytes().to_vec()).collect()
}

impl Client {
    pub fn connect(spec: &ConnSpec, password: Option<&str>) -> Result<Client, String> {
        let (tunnel, host, port) = if spec.ssh.trim().is_empty() {
            (None, spec.host.clone(), spec.port)
        } else {
            let (t, p) = db::open_tunnel(spec)?;
            (Some(t), "127.0.0.1".to_string(), p)
        };
        let addr = (host.as_str(), port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.next().ok_or(format!("{host}: no address"))?;
        let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(|e| format!("error connecting to {host}:{port}: {e}"))?;
        let _ = tcp.set_nodelay(true);
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(60)));
        let stream = if spec.ssl == Ssl::Require {
            let c = native_tls::TlsConnector::builder()
                .danger_accept_invalid_certs(true)
                .danger_accept_invalid_hostnames(true)
                .build()
                .map_err(|e| e.to_string())?;
            Stream::Tls(Box::new(c.connect(&host, tcp).map_err(|e| format!("tls: {e}"))?))
        } else {
            Stream::Plain(tcp)
        };
        let mut c = Client { io: BufReader::with_capacity(64 * 1024, stream), _tunnel: tunnel, db: 0 };
        let fail = |e: Broken| e.0;
        if let Some(p) = password.filter(|p| !p.is_empty()) {
            let mut a = vec![b"AUTH".to_vec()];
            if !spec.user.is_empty() && spec.user != "default" {
                a.push(spec.user.as_bytes().to_vec());
            }
            a.push(p.as_bytes().to_vec());
            if let Value::Error(e) = c.cmd(&a).map_err(fail)? {
                return Err(e);
            }
        }
        let db: u32 = spec.database.trim().parse().unwrap_or(0);
        c.select(db)?;
        let _ = c.cmd(&args(&["CLIENT", "SETNAME", "wicterm"]));
        // A server that wants a password says so on the first command.
        if let Value::Error(e) = c.cmd(&args(&["PING"])).map_err(fail)? {
            return Err(e);
        }
        Ok(c)
    }

    pub fn select(&mut self, db: u32) -> Result<(), String> {
        match self.cmd(&args(&["SELECT", &db.to_string()])).map_err(|e| e.0)? {
            Value::Error(e) => Err(e),
            _ => {
                self.db = db;
                Ok(())
            }
        }
    }

    pub fn cmd(&mut self, a: &[Vec<u8>]) -> Result<Value, Broken> {
        Ok(self.pipeline(std::slice::from_ref(&a.to_vec()))?.pop().unwrap_or(Value::Nil))
    }

    /// Send several commands at once and read their replies.
    pub fn pipeline(&mut self, cmds: &[Vec<Vec<u8>>]) -> Result<Vec<Value>, Broken> {
        let mut buf = Vec::new();
        for c in cmds {
            encode(c, &mut buf);
        }
        let s = self.io.get_mut();
        s.write_all(&buf).and_then(|_| s.flush()).map_err(|e| Broken(e.to_string()))?;
        let mut out = Vec::with_capacity(cmds.len());
        for _ in cmds {
            out.push(read_value(&mut self.io)?);
        }
        Ok(out)
    }

    fn version(&mut self) -> String {
        let info = self.cmd(&args(&["INFO", "server"])).map(|v| v.text()).unwrap_or_default();
        let get = |k: &str| info.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim().to_string());
        match (get("valkey_version:"), get("redis_version:")) {
            (Some(v), _) => format!("Valkey {v}"),
            (_, Some(v)) => format!("Redis {v}"),
            _ => "Redis".into(),
        }
    }
}

// ------------------------------------------------------------ the console

/// The words of a command line, as redis-cli reads them: quotes, `\n`,
/// `\xHH`…
pub fn split_args(line: &str) -> Result<Vec<Vec<u8>>, String> {
    let mut out = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut has = false;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            if has {
                out.push(std::mem::take(&mut cur));
                has = false;
            }
            i += 1;
        } else if c == '"' || c == '\'' {
            has = true;
            i += 1;
            let mut closed = false;
            while i < chars.len() {
                let d = chars[i];
                if d == c {
                    closed = true;
                    i += 1;
                    break;
                }
                if d == '\\' && i + 1 < chars.len() {
                    let e = chars[i + 1];
                    if c == '\'' {
                        if e == '\'' {
                            cur.push(b'\'');
                            i += 2;
                            continue;
                        }
                    } else {
                        let esc = match e {
                            'n' => Some(b'\n'),
                            'r' => Some(b'\r'),
                            't' => Some(b'\t'),
                            '"' => Some(b'"'),
                            '\\' => Some(b'\\'),
                            _ => None,
                        };
                        if let Some(b) = esc {
                            cur.push(b);
                            i += 2;
                            continue;
                        }
                        if e == 'x' && i + 3 < chars.len() {
                            let h: String = chars[i + 2..i + 4].iter().collect();
                            if let Ok(v) = u8::from_str_radix(&h, 16) {
                                cur.push(v);
                                i += 4;
                                continue;
                            }
                        }
                    }
                }
                let mut b = [0u8; 4];
                cur.extend_from_slice(d.encode_utf8(&mut b).as_bytes());
                i += 1;
            }
            if !closed {
                return Err("unbalanced quotes".into());
            }
        } else {
            has = true;
            let mut b = [0u8; 4];
            cur.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
            i += 1;
        }
    }
    if has {
        out.push(cur);
    }
    Ok(out)
}

/// The commands of a piece of a `.redis` file: one per line, `#` comments.
pub fn commands(text: &str) -> Result<Vec<Vec<Vec<u8>>>, String> {
    let mut out = Vec::new();
    for (n, l) in text.lines().enumerate() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
            continue;
        }
        let a = split_args(t).map_err(|e| format!("line {}: {e}", n + 1))?;
        if !a.is_empty() {
            out.push(a);
        }
    }
    Ok(out)
}

/// Commands a read-only connection may run.
fn is_read(cmd: &str) -> bool {
    matches!(
        cmd,
        "get" | "mget" | "strlen" | "getrange" | "exists" | "type" | "ttl" | "pttl" | "expiretime" | "keys" | "scan" | "dbsize" | "info" | "ping" | "echo" | "time"
            | "hget" | "hmget" | "hgetall" | "hkeys" | "hvals" | "hlen" | "hexists" | "hscan" | "hstrlen" | "hrandfield"
            | "lrange" | "llen" | "lindex" | "lpos"
            | "smembers" | "scard" | "sismember" | "smismember" | "sscan" | "srandmember" | "sinter" | "sunion" | "sdiff"
            | "zrange" | "zrangebyscore" | "zrevrange" | "zrevrangebyscore" | "zcard" | "zscore" | "zmscore" | "zrank" | "zrevrank" | "zcount" | "zscan"
            | "xrange" | "xrevrange" | "xlen" | "xinfo" | "xread" | "xpending"
            | "object" | "memory" | "client" | "config" | "slowlog" | "select" | "command" | "pfcount" | "getbit" | "bitcount" | "bitpos"
            | "json.get" | "json.type" | "json.objlen" | "json.arrlen" | "json.strlen" | "json.objkeys" | "ft.search" | "ft.info" | "ft._list"
    )
}

/// A console reply as a grid: scalars in one cell, arrays one per row
/// (nested arrays as JSON).
fn reply_grid(cmd: &str, v: Value) -> Grid {
    match v {
        Value::Array(items) => {
            let truncated = items.len() > db::MAX_ROWS;
            let rows: Vec<Vec<Option<String>>> = items
                .iter()
                .take(db::MAX_ROWS)
                .enumerate()
                .map(|(i, x)| {
                    let val = match x {
                        Value::Nil => None,
                        Value::Array(_) => Some(x.json()),
                        x => Some(x.text()),
                    };
                    vec![Some((i + 1).to_string()), val]
                })
                .collect();
            let tag = format!("{cmd} · {} item{}", items.len(), if items.len() == 1 { "" } else { "s" });
            Grid { cols: vec!["#".into(), "reply".into()], rows, tag, truncated }
        }
        Value::Nil => Grid { cols: vec!["reply".into()], rows: vec![vec![None]], tag: format!("{cmd} · (nil)"), truncated: false },
        Value::Int(i) => Grid { cols: vec!["reply".into()], rows: vec![vec![Some(i.to_string())]], tag: format!("{cmd} · (integer) {i}"), truncated: false },
        v => Grid { cols: vec!["reply".into()], rows: vec![vec![Some(v.text())]], tag: cmd.to_string(), truncated: false },
    }
}

// ------------------------------------------------------------------- keys

/// A key of the list: its name (bytes), type and time to live (ms, -1 none).
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub name: Vec<u8>,
    pub ty: String,
    pub ttl: i64,
}

impl Key {
    pub fn label(&self) -> String {
        show(&self.name)
    }
}

/// What the header of a key tab shows.
#[derive(Clone, Debug, Default)]
pub struct KeyInfo {
    pub ty: String,
    /// ms; -1 no expiry, -2 gone.
    pub ttl: i64,
    pub len: i64,
    pub encoding: String,
    pub memory: i64,
}

/// "3h 12m", "45s", "2d 4h".
pub fn ttl_text(ms: i64) -> String {
    if ms < 0 {
        return String::new();
    }
    let s = ms / 1000;
    match s {
        s if s >= 86400 => format!("{}d {}h", s / 86400, s % 86400 / 3600),
        s if s >= 3600 => format!("{}h {}m", s / 3600, s % 3600 / 60),
        s if s >= 60 => format!("{}m {}s", s / 60, s % 60),
        s => format!("{s}s"),
    }
}

/// Scan the keys matching a pattern (with their type and TTL).
fn scan(c: &mut Client, pattern: &str) -> Result<(Vec<Key>, bool), Broken> {
    let mut names: Vec<Vec<u8>> = Vec::new();
    let mut cursor = b"0".to_vec();
    let t0 = Instant::now();
    loop {
        let r = c.cmd(&[b"SCAN".to_vec(), cursor.clone(), b"MATCH".to_vec(), pattern.as_bytes().to_vec(), b"COUNT".to_vec(), b"1000".to_vec()])?;
        let mut parts = r.array().into_iter();
        cursor = parts.next().map(|v| v.bytes()).unwrap_or_else(|| b"0".to_vec());
        for k in parts.next().map(|v| v.array()).unwrap_or_default() {
            names.push(k.bytes());
        }
        if cursor == b"0" || names.len() >= MAX_KEYS || t0.elapsed() > Duration::from_secs(5) {
            break;
        }
    }
    let truncated = cursor != b"0";
    names.sort();
    names.dedup();
    names.truncate(MAX_KEYS);
    let mut keys = Vec::with_capacity(names.len());
    for chunk in names.chunks(500) {
        let mut cmds = Vec::with_capacity(chunk.len() * 2);
        for k in chunk {
            cmds.push(vec![b"TYPE".to_vec(), k.clone()]);
            cmds.push(vec![b"PTTL".to_vec(), k.clone()]);
        }
        let r = c.pipeline(&cmds)?;
        for (i, k) in chunk.iter().enumerate() {
            let ty = r[2 * i].text();
            if ty == "none" {
                continue;
            }
            keys.push(Key { name: k.clone(), ty, ttl: r[2 * i + 1].int() });
        }
    }
    Ok((keys, truncated))
}

/// The databases with keys: (index, keys), from INFO keyspace.
fn keyspace(c: &mut Client) -> Result<Vec<(u32, i64)>, Broken> {
    let info = c.cmd(&args(&["INFO", "keyspace"]))?.text();
    let mut out: Vec<(u32, i64)> = info
        .lines()
        .filter_map(|l| {
            let (db, rest) = l.strip_prefix("db")?.split_once(':')?;
            let keys = rest.split(',').find_map(|kv| kv.strip_prefix("keys="))?.parse().ok()?;
            Some((db.parse().ok()?, keys))
        })
        .collect();
    if !out.iter().any(|(d, _)| *d == c.db) {
        out.push((c.db, 0));
    }
    out.sort();
    Ok(out)
}

fn pairs(v: Value) -> Vec<(Value, Value)> {
    let mut out = Vec::new();
    let mut it = v.array().into_iter();
    while let (Some(a), Some(b)) = (it.next(), it.next()) {
        out.push((a, b));
    }
    out
}

/// A key's value as a grid, and its header.
fn load(c: &mut Client, key: &[u8]) -> Result<Result<(Grid, KeyInfo), String>, Broken> {
    let k = key.to_vec();
    let r = c.pipeline(&[vec![b"TYPE".to_vec(), k.clone()], vec![b"PTTL".to_vec(), k.clone()], vec![b"OBJECT".to_vec(), b"ENCODING".to_vec(), k.clone()], vec![b"MEMORY".to_vec(), b"USAGE".to_vec(), k.clone()]])?;
    let ty = r[0].text();
    let mut info = KeyInfo { ty: ty.clone(), ttl: r[1].int(), encoding: r[2].text(), memory: if matches!(r[3], Value::Error(_)) { 0 } else { r[3].int() }, len: 0 };
    let cell = |v: Value| match v {
        Value::Nil => None,
        v => Some(v.text()),
    };
    let max = MAX_ITEMS.to_string();
    let grid = match ty.as_str() {
        "none" => return Ok(Err("the key no longer exists".into())),
        "string" => {
            let len = c.cmd(&[b"STRLEN".to_vec(), k.clone()])?.int();
            info.len = len;
            let v = if len as usize > MAX_STRING { c.cmd(&[b"GETRANGE".to_vec(), k.clone(), b"0".to_vec(), (MAX_STRING - 1).to_string().into_bytes()])? } else { c.cmd(&[b"GET".to_vec(), k.clone()])? };
            Grid { cols: vec!["value".into()], rows: vec![vec![cell(v)]], tag: String::new(), truncated: len as usize > MAX_STRING }
        }
        "hash" => {
            info.len = c.cmd(&[b"HLEN".to_vec(), k.clone()])?.int();
            let mut rows = Vec::new();
            let mut cursor = b"0".to_vec();
            loop {
                let r = c.cmd(&[b"HSCAN".to_vec(), k.clone(), cursor.clone(), b"COUNT".to_vec(), b"500".to_vec()])?;
                let mut parts = r.array().into_iter();
                cursor = parts.next().map(|v| v.bytes()).unwrap_or_else(|| b"0".to_vec());
                for (f, v) in pairs(parts.next().unwrap_or(Value::Nil)) {
                    rows.push(vec![cell(f), cell(v)]);
                }
                if cursor == b"0" || rows.len() >= MAX_ITEMS {
                    break;
                }
            }
            rows.sort_by(|a, b| a[0].cmp(&b[0]));
            rows.truncate(MAX_ITEMS);
            Grid { cols: vec!["field".into(), "value".into()], truncated: (rows.len() as i64) < info.len, rows, tag: String::new() }
        }
        "list" => {
            info.len = c.cmd(&[b"LLEN".to_vec(), k.clone()])?.int();
            let items = c.cmd(&[b"LRANGE".to_vec(), k.clone(), b"0".to_vec(), (MAX_ITEMS - 1).to_string().into_bytes()])?.array();
            let rows: Vec<_> = items.into_iter().enumerate().map(|(i, v)| vec![Some(i.to_string()), cell(v)]).collect();
            Grid { cols: vec!["index".into(), "value".into()], truncated: (rows.len() as i64) < info.len, rows, tag: String::new() }
        }
        "set" => {
            info.len = c.cmd(&[b"SCARD".to_vec(), k.clone()])?.int();
            let mut rows = Vec::new();
            let mut cursor = b"0".to_vec();
            loop {
                let r = c.cmd(&[b"SSCAN".to_vec(), k.clone(), cursor.clone(), b"COUNT".to_vec(), b"500".to_vec()])?;
                let mut parts = r.array().into_iter();
                cursor = parts.next().map(|v| v.bytes()).unwrap_or_else(|| b"0".to_vec());
                for m in parts.next().map(|v| v.array()).unwrap_or_default() {
                    rows.push(vec![cell(m)]);
                }
                if cursor == b"0" || rows.len() >= MAX_ITEMS {
                    break;
                }
            }
            rows.sort();
            rows.truncate(MAX_ITEMS);
            Grid { cols: vec!["member".into()], truncated: (rows.len() as i64) < info.len, rows, tag: String::new() }
        }
        "zset" => {
            info.len = c.cmd(&[b"ZCARD".to_vec(), k.clone()])?.int();
            let r = c.cmd(&[b"ZRANGE".to_vec(), k.clone(), b"0".to_vec(), (MAX_ITEMS - 1).to_string().into_bytes(), b"WITHSCORES".to_vec()])?;
            let rows: Vec<_> = pairs(r).into_iter().map(|(m, s)| vec![cell(m), cell(s)]).collect();
            Grid { cols: vec!["member".into(), "score".into()], truncated: (rows.len() as i64) < info.len, rows, tag: String::new() }
        }
        "stream" => {
            info.len = c.cmd(&[b"XLEN".to_vec(), k.clone()])?.int();
            let r = c.cmd(&[b"XREVRANGE".to_vec(), k.clone(), b"+".to_vec(), b"-".to_vec(), b"COUNT".to_vec(), max.into_bytes()])?;
            let rows: Vec<_> = r
                .array()
                .into_iter()
                .map(|e| {
                    let mut p = e.array().into_iter();
                    let id = p.next().map(|v| v.text());
                    let mut obj = serde_json::Map::new();
                    for (f, v) in pairs(p.next().unwrap_or(Value::Nil)) {
                        obj.insert(f.text(), serde_json::Value::String(v.text()));
                    }
                    vec![id, Some(serde_json::Value::Object(obj).to_string())]
                })
                .collect();
            Grid { cols: vec!["id".into(), "fields".into()], truncated: (rows.len() as i64) < info.len, rows, tag: String::new() }
        }
        other => {
            // Module types (ReJSON…): JSON.GET when it answers.
            let v = c.cmd(&[b"JSON.GET".to_vec(), k.clone()])?;
            let text = match v {
                Value::Error(_) => format!("({other}: not shown)"),
                v => v.text(),
            };
            Grid { cols: vec!["value".into()], rows: vec![vec![Some(text)]], tag: String::new(), truncated: false }
        }
    };
    Ok(Ok((grid, info)))
}

// ----------------------------------------------------------------- worker

pub fn work(id: u64, spec: ConnSpec, password: Option<String>, rx: Receiver<Req>, proxy: EventLoopProxy<UserEvent>) {
    let send = |msg: Msg| proxy.send_event(UserEvent::Db(DbEvent { conn: id, msg })).is_ok();
    let mut c = match Client::connect(&spec, password.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            send(Msg::Failed(e));
            return;
        }
    };
    let version = c.version();
    if !send(Msg::Connected { version }) {
        return;
    }
    while let Ok(req) = rx.recv() {
        let res: Result<bool, Broken> = (|| {
            Ok(match req {
                Req::RKeys { db, pattern } => {
                    if db != c.db {
                        if let Err(e) = c.select(db) {
                            return Ok(send(Msg::RKeys { db, res: Err(e) }));
                        }
                    }
                    let dbs = keyspace(&mut c)?;
                    let (keys, truncated) = scan(&mut c, if pattern.is_empty() { "*" } else { &pattern })?;
                    send(Msg::RKeys { db, res: Ok((keys, truncated, dbs)) })
                }
                Req::RLoad { tab, key } => {
                    let t0 = Instant::now();
                    let r = load(&mut c, &key)?;
                    send(Msg::RValue { tab, key, res: r, ms: t0.elapsed().as_millis() })
                }
                Req::RExec { tab, cmds, reload } => {
                    let mut err = None;
                    for a in &cmds {
                        if let Value::Error(e) = c.cmd(a)? {
                            err = Some(e);
                            break;
                        }
                    }
                    let n = cmds.len();
                    send(Msg::Exec { tab, res: match err {
                        Some(e) => Err(e),
                        None => Ok(format!("{n} command{}", if n == 1 { "" } else { "s" })),
                    } });
                    if let Some(key) = reload {
                        let t0 = Instant::now();
                        let r = load(&mut c, &key)?;
                        send(Msg::RValue { tab, key, res: r, ms: t0.elapsed().as_millis() });
                    }
                    true
                }
                Req::RRun { tab, text } => {
                    let t0 = Instant::now();
                    let res = (|| -> Result<Result<Vec<Grid>, String>, Broken> {
                        let cmds = match commands(&text) {
                            Ok(c) => c,
                            Err(e) => return Ok(Err(e)),
                        };
                        let mut grids = Vec::new();
                        for a in cmds {
                            let name = String::from_utf8_lossy(&a[0]).to_lowercase();
                            let line = a.iter().map(|x| show(x)).collect::<Vec<_>>().join(" ");
                            if spec.readonly && !is_read(&name) {
                                return Ok(Err(format!("{line}: the connection is read-only")));
                            }
                            if matches!(name.as_str(), "subscribe" | "psubscribe" | "monitor" | "blpop" | "brpop" | "blmove" | "bzpopmin" | "bzpopmax" | "xread" if name != "xread" || a.iter().any(|x| x.eq_ignore_ascii_case(b"block"))) {
                                return Ok(Err(format!("{line}: blocking commands are not run here")));
                            }
                            let v = c.cmd(&a)?;
                            if name == "select" && !matches!(v, Value::Error(_)) {
                                c.db = a.get(1).map(|x| String::from_utf8_lossy(x).parse().unwrap_or(0)).unwrap_or(0);
                            }
                            if let Value::Error(e) = v {
                                return Ok(Err(format!("{line}: {e}")));
                            }
                            grids.push(reply_grid(&fit_cmd(&line), v));
                        }
                        Ok(Ok(grids))
                    })()?;
                    send(Msg::Run { tab, res, ms: t0.elapsed().as_millis() })
                }
                _ => true,
            })
        })();
        match res {
            Ok(true) => {}
            Ok(false) => return,
            Err(Broken(e)) => {
                send(Msg::Lost(e));
                return;
            }
        }
    }
}

fn fit_cmd(s: &str) -> String {
    if s.chars().count() <= 60 {
        return s.to_string();
    }
    let mut out: String = s.chars().take(59).collect();
    out.push('…');
    out
}

/// "Test" in the connection form.
pub fn test(spec: &ConnSpec, password: Option<&str>) -> Result<String, String> {
    let t0 = Instant::now();
    let mut c = Client::connect(spec, password)?;
    let v = c.version();
    Ok(format!("{v} · {} ms", t0.elapsed().as_millis()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resp() {
        let mut r = std::io::Cursor::new(b"*3\r\n$3\r\nfoo\r\n:42\r\n*2\r\n$-1\r\n+OK\r\n-ERR nope\r\n".to_vec());
        assert_eq!(read_value(&mut r).ok(), Some(Value::Array(vec![Value::Bulk(b"foo".to_vec()), Value::Int(42), Value::Array(vec![Value::Nil, Value::Status("OK".into())])])));
        assert_eq!(read_value(&mut r).ok(), Some(Value::Error("ERR nope".into())));
        assert!(read_value(&mut r).is_err());
        let mut out = Vec::new();
        encode(&args(&["SET", "a b", ""]), &mut out);
        assert_eq!(out, b"*3\r\n$3\r\nSET\r\n$3\r\na b\r\n$0\r\n\r\n");
    }

    #[test]
    fn console_lines() {
        let a = split_args(r#"SET "user:1" "{\"a\": 1}\n" 'it\'s' \x41 "\x41""#).unwrap();
        assert_eq!(a, vec![b"SET".to_vec(), b"user:1".to_vec(), b"{\"a\": 1}\n".to_vec(), b"it's".to_vec(), b"\\x41".to_vec(), b"A".to_vec()]);
        assert!(split_args("GET \"open").is_err());
        let c = commands("# connection: x\nPING\n\n  // note\nGET k\n").unwrap();
        assert_eq!(c.len(), 2);
        assert!(is_read("hgetall") && !is_read("del"));
    }

    #[test]
    fn bytes_shown_and_back() {
        let b = vec![b'a', 0xff, b'z', 0x00];
        let s = show(&b);
        assert_eq!(s, "a\\xffz\u{0}");
        assert_eq!(unshow(&s), b);
        assert_eq!(unshow("plain ñ"), "plain ñ".as_bytes());
        assert_eq!(ttl_text(-1), "");
        assert_eq!(ttl_text(3_725_000), "1h 2m");
    }

    #[test]
    fn replies_as_grids() {
        let g = reply_grid("LRANGE l 0 -1", Value::Array(vec![Value::Bulk(b"a".to_vec()), Value::Nil, Value::Array(vec![Value::Int(1)])]));
        assert_eq!(g.cols, vec!["#", "reply"]);
        assert_eq!(g.rows[1][1], None);
        assert_eq!(g.rows[2][1].as_deref(), Some("[1]"));
        assert_eq!(reply_grid("INCR n", Value::Int(3)).tag, "INCR n · (integer) 3");
    }

    /// Against a real server: WICTERM_REDIS_TEST=redis://… cargo test -- --ignored redis_live
    #[test]
    #[ignore]
    fn redis_live() {
        let Ok(url) = std::env::var("WICTERM_REDIS_TEST") else { return };
        let spec = db::parse_url(&url).unwrap();
        let pw = spec.password.clone();
        let mut c = Client::connect(&spec, pw.as_deref()).unwrap();
        assert!(c.version().starts_with("Redis") || c.version().starts_with("Valkey"));
        c.select(15).unwrap();
        c.cmd(&args(&["FLUSHDB"])).ok().unwrap();
        c.cmd(&args(&["HSET", "h", "b", "2", "a", "{\"x\":1}"])).ok().unwrap();
        c.cmd(&args(&["RPUSH", "l", "x", "y"])).ok().unwrap();
        c.cmd(&args(&["SET", "s", "hola", "EX", "100"])).ok().unwrap();
        c.cmd(&[b"SET".to_vec(), vec![0xff, b'k'], b"bin".to_vec()]).ok().unwrap();
        c.cmd(&args(&["ZADD", "z", "2", "b", "1", "a"])).ok().unwrap();
        c.cmd(&args(&["XADD", "st", "*", "f", "v"])).ok().unwrap();
        let (keys, truncated) = scan(&mut c, "*").ok().unwrap();
        assert!(!truncated);
        assert_eq!(keys.len(), 6);
        assert!(keys.iter().any(|k| k.name == vec![0xff, b'k'] && k.ty == "string"));
        assert!(keys.iter().any(|k| k.label() == "s" && k.ttl > 90_000));
        let (g, info) = load(&mut c, b"h").ok().unwrap().unwrap();
        assert_eq!((info.ty.as_str(), info.len), ("hash", 2));
        assert_eq!(g.rows[0], vec![Some("a".into()), Some("{\"x\":1}".into())]);
        let (g, _) = load(&mut c, b"z").ok().unwrap().unwrap();
        assert_eq!(g.rows[0][0].as_deref(), Some("a"));
        let (g, _) = load(&mut c, b"st").ok().unwrap().unwrap();
        assert_eq!(g.rows[0][1].as_deref(), Some("{\"f\":\"v\"}"));
        let ks = keyspace(&mut c).ok().unwrap();
        assert!(ks.iter().any(|(d, n)| *d == 15 && *n == 6));
        assert!(matches!(c.cmd(&args(&["NOPE"])).ok().unwrap(), Value::Error(_)));
        assert_eq!(c.cmd(&args(&["PING"])).ok().unwrap(), Value::Status("PONG".into()));
        c.cmd(&args(&["FLUSHDB"])).ok().unwrap();
    }
}
