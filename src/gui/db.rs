//! Database connections for the database view (dbview.rs): the saved ones in
//! `~/.config/wicterm/db.toml` (passwords in the macOS Keychain), the ones a
//! project declares in `.env` and compose files, and a worker thread per open
//! connection that runs queries and sends the results back as events.
//!
//! PostgreSQL here; Redis in redis.rs. PostgreSQL values travel as text (the
//! simple query protocol): the view shows and edits text, and PostgreSQL
//! casts the quoted literals it gets back to each column's type.

use super::UserEvent;
use postgres::{CancelToken, Client, Config, SimpleQueryMessage};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use winit::event_loop::EventLoopProxy;

/// Rows a query from the editor keeps (the rest are not fetched).
pub const MAX_ROWS: usize = 1000;
/// Keychain service of the saved passwords.
const KEYCHAIN: &str = "wicterm-db";

// ------------------------------------------------------------ connections

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Env {
    #[default]
    Local,
    Dev,
    Staging,
    Production,
}

impl Env {
    pub const ALL: [Env; 4] = [Env::Local, Env::Dev, Env::Staging, Env::Production];

    pub fn label(self) -> &'static str {
        match self {
            Env::Local => "local",
            Env::Dev => "dev",
            Env::Staging => "staging",
            Env::Production => "production",
        }
    }

    /// Index into the theme's ANSI colours: green, blue, yellow, red.
    pub fn ansi(self) -> usize {
        match self {
            Env::Local => 2,
            Env::Dev => 4,
            Env::Staging => 3,
            Env::Production => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ssl {
    Disable,
    #[default]
    Prefer,
    Require,
}

impl Ssl {
    pub const ALL: [Ssl; 3] = [Ssl::Disable, Ssl::Prefer, Ssl::Require];

    pub fn label(self) -> &'static str {
        match self {
            Ssl::Disable => "disable",
            Ssl::Prefer => "prefer",
            Ssl::Require => "require",
        }
    }
}

/// What a connection talks to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Postgres,
    Redis,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Postgres, Kind::Redis];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Postgres => "PostgreSQL",
            Kind::Redis => "Redis",
        }
    }

    /// The two letters of the connections list.
    pub fn tag(self) -> &'static str {
        match self {
            Kind::Postgres => "PG",
            Kind::Redis => "RD",
        }
    }

    pub fn port(self) -> u16 {
        match self {
            Kind::Postgres => 5432,
            Kind::Redis => 6379,
        }
    }
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Where a connection comes from.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Source {
    #[default]
    Saved,
    /// Declared by the project (the file that says so).
    Detected(String),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnSpec {
    pub name: String,
    #[serde(skip_serializing_if = "is_default")]
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    #[serde(skip_serializing_if = "is_default")]
    pub env: Env,
    /// Sessions start read-only (`default_transaction_read_only`).
    #[serde(skip_serializing_if = "is_default")]
    pub readonly: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub ssl: Ssl,
    /// Reach the host through `ssh -L` on this "user@bastion[:port]".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ssh: String,
    /// A detected connection's password (saved ones: the Keychain).
    #[serde(skip)]
    pub password: Option<String>,
    #[serde(skip)]
    pub source: Source,
}

impl ConnSpec {
    /// "localhost:5432/api_dev".
    pub fn target(&self) -> String {
        let mut s = format!("{}:{}/{}", self.host, self.port, self.database);
        if !self.ssh.is_empty() {
            s.push_str(" · ssh");
        }
        if self.ssl == Ssl::Require {
            s.push_str(" · tls");
        }
        s
    }

    fn same_target(&self, o: &ConnSpec) -> bool {
        let local = |h: &str| matches!(h, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0");
        let host_eq = self.host == o.host || (local(&self.host) && local(&o.host));
        host_eq && self.kind == o.kind && self.port == o.port && self.database == o.database && self.ssh == o.ssh
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    #[serde(default, rename = "connection")]
    conns: Vec<ConnSpec>,
}

pub fn store_path() -> PathBuf {
    if let Ok(x) = std::env::var("XDG_CONFIG_HOME") {
        return PathBuf::from(x).join("wicterm/db.toml");
    }
    dirs::home_dir().unwrap_or_default().join(".config/wicterm/db.toml")
}

/// The saved connections.
pub fn load_saved() -> Vec<ConnSpec> {
    let Ok(text) = std::fs::read_to_string(store_path()) else { return Vec::new() };
    match toml::from_str::<Store>(&text) {
        Ok(s) => s.conns,
        Err(e) => {
            log::warn!("db.toml: {e}");
            Vec::new()
        }
    }
}

/// Write the saved connections (without passwords).
pub fn save_all(conns: &[ConnSpec]) -> Result<(), String> {
    let store = Store { conns: conns.iter().filter(|c| c.source == Source::Saved).cloned().collect() };
    let text = toml::to_string(&store).map_err(|e| e.to_string())?;
    let path = store_path();
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let header = "# Database connections of wicterm (⇧⌘B). Passwords are in the macOS Keychain.\n\n";
    std::fs::write(&path, format!("{header}{text}")).map_err(|e| e.to_string())
}

/// The saved password of a connection: None when there is none, an error
/// when the Keychain would not give it.
pub fn keychain_read(name: &str) -> Result<Option<String>, String> {
    match security_framework::passwords::get_generic_password(KEYCHAIN, name) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        // errSecItemNotFound
        Err(e) if e.code() == -25300 => Ok(None),
        Err(e) => Err(format!("could not read the password from the Keychain ({}): {e}", e.code())),
    }
}

pub fn keychain_get(name: &str) -> Option<String> {
    keychain_read(name).ok().flatten()
}

pub fn keychain_set(name: &str, password: &str) -> Result<(), String> {
    if password.is_empty() {
        let _ = security_framework::passwords::delete_generic_password(KEYCHAIN, name);
        return Ok(());
    }
    security_framework::passwords::set_generic_password(KEYCHAIN, name, password.as_bytes()).map_err(|e| e.to_string())
}

pub fn keychain_delete(name: &str) {
    let _ = security_framework::passwords::delete_generic_password(KEYCHAIN, name);
}

// -------------------------------------------------------------- detection

/// KEY=VALUE lines of a .env file (quotes removed, `export` allowed).
fn parse_env(text: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for l in text.lines() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let t = t.strip_prefix("export ").unwrap_or(t);
        if let Some((k, v)) = t.split_once('=') {
            let v = v.trim();
            let v = if (v.starts_with('"') && v.ends_with('"') && v.len() >= 2) || (v.starts_with('\'') && v.ends_with('\'') && v.len() >= 2) {
                &v[1..v.len() - 1]
            } else {
                v.split(" #").next().unwrap_or(v).trim()
            };
            m.insert(k.trim().to_string(), v.to_string());
        }
    }
    m
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `redis://[user]:pass@host:port/db`, `rediss://…` (TLS).
fn parse_redis_url(url: &str) -> Option<ConnSpec> {
    let (tls, rest) = match (url.strip_prefix("rediss://"), url.strip_prefix("redis://")) {
        (Some(r), _) => (true, r),
        (_, Some(r)) => (false, r),
        _ => return None,
    };
    let main = rest.split(['?', '#']).next().unwrap_or(rest);
    let (auth, hostpart) = match main.rsplit_once('@') {
        Some((a, h)) => (Some(a), h),
        None => (None, main),
    };
    let (hostport, db) = hostpart.split_once('/').unwrap_or((hostpart, ""));
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (hostport, 6379),
    };
    let (user, password) = match auth {
        Some(a) => match a.split_once(':') {
            Some((u, p)) => (percent_decode(u), Some(percent_decode(p)).filter(|p| !p.is_empty())),
            // "redis://secret@host": the password alone.
            None => (String::new(), Some(percent_decode(a))),
        },
        None => (String::new(), None),
    };
    Some(ConnSpec {
        kind: Kind::Redis,
        host: if host.is_empty() { "localhost".into() } else { host.trim_matches(['[', ']']).to_string() },
        port,
        user,
        database: if db.is_empty() { "0".into() } else { db.to_string() },
        password,
        ssl: if tls { Ssl::Require } else { Ssl::Disable },
        ..Default::default()
    })
}

/// `postgres://user:pass@host:port/db?sslmode=require` (or a Redis URL).
pub fn parse_url(url: &str) -> Option<ConnSpec> {
    if let Some(c) = parse_redis_url(url) {
        return Some(c);
    }
    let rest = url.strip_prefix("postgresql://").or_else(|| url.strip_prefix("postgres://"))?;
    let rest = rest.strip_prefix("postgresql+psycopg://").unwrap_or(rest);
    let (main, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (auth, hostpart) = match main.rsplit_once('@') {
        Some((a, h)) => (Some(a), h),
        None => (None, main),
    };
    let (hostport, db) = hostpart.split_once('/').unwrap_or((hostpart, ""));
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || p.chars().all(|c| c.is_ascii_digit()) => (h, p.parse().ok()?),
        _ => (hostport, 5432),
    };
    let (user, password) = match auth {
        Some(a) => match a.split_once(':') {
            Some((u, p)) => (percent_decode(u), Some(percent_decode(p))),
            None => (percent_decode(a), None),
        },
        None => ("postgres".to_string(), None),
    };
    let mut spec = ConnSpec {
        host: if host.is_empty() { "localhost".into() } else { host.trim_matches(['[', ']']).to_string() },
        port,
        user: user.clone(),
        database: if db.is_empty() { user } else { percent_decode(db) },
        password,
        ..Default::default()
    };
    for kv in query.split('&') {
        if let Some(("sslmode", m)) = kv.split_once('=') {
            spec.ssl = match m {
                "disable" | "allow" => Ssl::Disable,
                "require" | "verify-ca" | "verify-full" => Ssl::Require,
                _ => Ssl::Prefer,
            };
        }
    }
    Some(spec)
}

/// `${VAR:-default}` / `${VAR}` / `$VAR` in compose values, from the .env.
fn interpolate(v: &str, env: &HashMap<String, String>) -> String {
    let v = v.trim().trim_matches(['"', '\'']);
    let chars: Vec<char> = v.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() && chars[i + 1] == '{' {
            if let Some(end) = chars[i + 2..].iter().position(|c| *c == '}') {
                let inner: String = chars[i + 2..i + 2 + end].iter().collect();
                let (name, def) = match inner.split_once(":-").or_else(|| inner.split_once('-')) {
                    Some((n, d)) => (n.to_string(), Some(d.to_string())),
                    None => (inner.clone(), None),
                };
                let val = env.get(&name).filter(|x| !x.is_empty()).cloned().or(def).unwrap_or_default();
                out.push_str(&val);
                i += end + 3;
                continue;
            }
        }
        if chars[i] == '$' && i + 1 < chars.len() && (chars[i + 1].is_ascii_alphabetic() || chars[i + 1] == '_') {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            let name: String = chars[i + 1..j].iter().collect();
            out.push_str(env.get(&name).map(String::as_str).unwrap_or(""));
            i = j;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// PostgreSQL and Redis services of a compose file: (service, kind,
/// published port, env).
fn compose_services(text: &str, env: &HashMap<String, String>) -> Vec<(String, Kind, u16, HashMap<String, String>)> {
    type Svc = (String, Option<Kind>, Vec<(u16, u16)>, HashMap<String, String>);
    let mut out = Vec::new();
    let mut in_services = false;
    let mut svc_ind = None::<usize>;
    let mut cur: Option<Svc> = None;
    let mut key = String::new();
    let indent = |l: &str| l.len() - l.trim_start().len();
    let flush = |cur: &mut Option<Svc>, out: &mut Vec<_>| {
        if let Some((name, Some(kind), ports, e)) = cur.take() {
            let inner = kind.port();
            let port = ports.iter().find(|(_, c)| *c == inner).map(|(h, _)| *h).unwrap_or(inner);
            out.push((name, kind, port, e));
        }
    };
    for l in text.lines() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let ind = indent(l);
        if ind == 0 {
            flush(&mut cur, &mut out);
            in_services = t.starts_with("services:");
            svc_ind = None;
            continue;
        }
        if !in_services {
            continue;
        }
        let si = *svc_ind.get_or_insert(ind);
        if ind == si {
            flush(&mut cur, &mut out);
            cur = Some((t.trim_end_matches(':').to_string(), None, Vec::new(), HashMap::new()));
            continue;
        }
        let Some((_, kind, ports, e)) = cur.as_mut() else { continue };
        let (k, v) = t.split_once(':').map(|(k, v)| (k.trim(), v.trim())).unwrap_or((t, ""));
        if !t.starts_with('-') && v.is_empty() {
            key = k.to_string();
        } else if !t.starts_with('-') && ind <= si + 4 && matches!(k, "image" | "ports" | "environment") {
            key = k.to_string();
        }
        if k == "image" {
            let img = interpolate(v, env).to_lowercase();
            let name = img.rsplit('/').next().unwrap_or(&img).split(':').next().unwrap_or("").to_string();
            *kind = if ["postgres", "postgis", "timescale", "pgvector", "supabase/postgres"].iter().any(|x| img.contains(x)) {
                Some(Kind::Postgres)
            } else if ["redis", "valkey", "keydb", "dragonfly", "redis-stack", "redis-stack-server"].iter().any(|x| name == *x || name.starts_with(&format!("{x}-"))) {
                Some(Kind::Redis)
            } else {
                None
            };
            continue;
        }
        match key.as_str() {
            "ports" if t.starts_with('-') => {
                let item = interpolate(t.trim_start_matches('-').trim(), env);
                // "5433:5432", "127.0.0.1:5433:5432", "5432"
                let parts: Vec<&str> = item.split('/').next().unwrap_or("").split(':').collect();
                if let Some(Ok(inner)) = parts.last().map(|p| p.parse::<u16>()) {
                    let host = if parts.len() >= 2 { parts[parts.len() - 2] } else { parts[0] };
                    if let Ok(h) = host.parse() {
                        ports.push((h, inner));
                    }
                }
            }
            "environment" => {
                if let Some(item) = t.strip_prefix('-') {
                    if let Some((k, v)) = item.trim().trim_matches(['"', '\'']).split_once('=') {
                        e.insert(k.trim().to_string(), interpolate(v, env));
                    }
                } else if k != "environment" {
                    e.insert(k.to_string(), interpolate(v, env));
                }
            }
            _ => {}
        }
        if k == "command" && t.contains("--requirepass") {
            let words: Vec<String> = t.split_whitespace().map(|w| w.trim_matches(['"', '\'', '[', ']', ',']).to_string()).collect();
            if let Some(i) = words.iter().position(|w| w == "--requirepass") {
                if let Some(p) = words.get(i + 1) {
                    e.insert("REDIS_PASSWORD".into(), interpolate(p, env));
                }
            }
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// The connections a project declares: database URLs in its .env files and
/// PostgreSQL services of its compose files (with their published port).
pub fn detect(root: &Path) -> Vec<ConnSpec> {
    let project = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "project".into());
    let mut env = HashMap::new();
    let mut out: Vec<ConnSpec> = Vec::new();
    let push = |out: &mut Vec<ConnSpec>, mut c: ConnSpec| {
        if !out.iter().any(|o| o.same_target(&c)) {
            if out.iter().any(|o| o.name == c.name) {
                c.name = format!("{} ({})", c.name, c.database);
            }
            out.push(c);
        }
    };
    for f in [".env", ".env.local", ".env.development"] {
        let Ok(text) = std::fs::read_to_string(root.join(f)) else { continue };
        let vars = parse_env(&text);
        let mut keys: Vec<&String> = vars.keys().collect();
        keys.sort();
        for k in keys {
            let v = &vars[k];
            if let Some(mut c) = parse_url(v) {
                c.name = if k == "DATABASE_URL" { format!("{project} · postgres") } else { format!("{project} · {}", k.to_lowercase().trim_end_matches("_url")) };
                c.source = Source::Detected(format!("{f} · {k}"));
                push(&mut out, c);
            }
        }
        if let (Some(db), None) = (vars.get("POSTGRES_DB").or(vars.get("POSTGRES_DATABASE")), vars.get("DATABASE_URL")) {
            let c = ConnSpec {
                name: format!("{project} · postgres"),
                host: vars.get("POSTGRES_HOST").cloned().unwrap_or_else(|| "localhost".into()),
                port: vars.get("POSTGRES_PORT").and_then(|p| p.parse().ok()).unwrap_or(5432),
                user: vars.get("POSTGRES_USER").cloned().unwrap_or_else(|| "postgres".into()),
                database: db.clone(),
                password: vars.get("POSTGRES_PASSWORD").cloned(),
                source: Source::Detected(format!("{f} · POSTGRES_*")),
                ..Default::default()
            };
            push(&mut out, c);
        }
        for (k, v) in vars {
            env.entry(k).or_insert(v);
        }
    }
    if let Some(file) = super::docker::compose_file(root) {
        if let Ok(text) = std::fs::read_to_string(&file) {
            let fname = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            for (svc, kind, port, e) in compose_services(&text, &env) {
                if kind == Kind::Redis {
                    push(&mut out, ConnSpec {
                        name: format!("{project} · {svc}"),
                        kind,
                        host: "localhost".into(),
                        port,
                        database: "0".into(),
                        password: e.get("REDIS_PASSWORD").filter(|p| !p.is_empty()).cloned().or_else(|| env.get("REDIS_PASSWORD").cloned()),
                        ssl: Ssl::Disable,
                        source: Source::Detected(format!("{fname} · {svc}")),
                        ..Default::default()
                    });
                    continue;
                }
                let user = e.get("POSTGRES_USER").filter(|u| !u.is_empty()).cloned().unwrap_or_else(|| "postgres".into());
                let c = ConnSpec {
                    name: format!("{project} · {svc}"),
                    host: "localhost".into(),
                    port,
                    database: e.get("POSTGRES_DB").filter(|d| !d.is_empty()).cloned().unwrap_or_else(|| user.clone()),
                    user,
                    password: e.get("POSTGRES_PASSWORD").cloned(),
                    source: Source::Detected(format!("{fname} · {svc}")),
                    ..Default::default()
                };
                push(&mut out, c);
            }
        }
    }
    out
}

// ----------------------------------------------------------------- results

/// One result set (or a command's tag).
#[derive(Clone, Debug, Default)]
pub struct Grid {
    pub cols: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// "UPDATE 3", "SELECT 50"…
    pub tag: String,
    /// More rows than were kept.
    pub truncated: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Column {
    pub name: String,
    pub ty: String,
    pub nullable: bool,
    pub default: String,
    pub identity: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Structure {
    pub columns: Vec<Column>,
    pub pk: Vec<String>,
    /// (name, definition, size, scans)
    pub indexes: Vec<(String, String, String, String)>,
    /// (name, definition)
    pub fks: Vec<(String, String)>,
    /// (estimated rows, table size, indexes size)
    pub size: (i64, String, String),
    pub kind: String,
}

/// A table, view… of the database.
#[derive(Clone, Debug, PartialEq)]
pub struct Obj {
    pub schema: String,
    pub name: String,
    /// 'r' table, 'v' view, 'm' materialized view, 'p' partitioned, 'f' foreign.
    pub kind: char,
    pub rows: i64,
}

impl Obj {
    pub fn qualified(&self) -> String {
        format!("{}.{}", ident(&self.schema), ident(&self.name))
    }
}

/// What a connection is asked to do. `tab` says where the answer goes.
pub enum Req {
    Objects,
    Page { tab: u64, sql: String },
    Structure { tab: u64, schema: String, name: String },
    /// SQL from the editor: the first MAX_ROWS rows of each result.
    Run { tab: u64, sql: String },
    /// Several statements in one transaction (the grid's pending changes).
    Exec { tab: u64, sql: String },
    /// Redis: the keys of a database matching a pattern.
    RKeys { db: u32, pattern: String },
    /// Redis: a key's value into a tab.
    RLoad { tab: u64, key: Vec<u8> },
    /// Redis: commands of an edit (then the key again).
    RExec { tab: u64, cmds: Vec<Vec<Vec<u8>>>, reload: Option<Vec<u8>> },
    /// Redis: the commands of a `.redis` file, results into a tab.
    RRun { tab: u64, text: String },
}

pub enum Msg {
    Connected { version: String },
    Failed(String),
    Objects(Result<Vec<Obj>, String>),
    Page { tab: u64, res: Result<Grid, String>, ms: u128 },
    Structure { tab: u64, res: Result<Structure, String> },
    Run { tab: u64, res: Result<Vec<Grid>, String>, ms: u128 },
    Exec { tab: u64, res: Result<String, String> },
    /// The connection was lost (or closed by the server).
    Lost(String),
    /// "Test" in the connection form.
    Tested(Result<String, String>),
    /// Redis: the keys (and whether there were more), and the databases with keys.
    RKeys { db: u32, res: Result<(Vec<super::redis::Key>, bool, Vec<(u32, i64)>), String> },
    RValue { tab: u64, key: Vec<u8>, res: Result<(Grid, super::redis::KeyInfo), String>, ms: u128 },
}

pub struct DbEvent {
    pub conn: u64,
    pub msg: Msg,
}

// -------------------------------------------------------------- SQL helpers

/// A quoted identifier when it needs one.
pub fn ident(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !matches!(s, "user" | "order" | "group" | "table" | "select" | "where" | "from" | "default" | "check" | "limit" | "offset" | "column" | "desc" | "asc" | "end" | "all");
    if plain { s.to_string() } else { format!("\"{}\"", s.replace('"', "\"\"")) }
}

/// A literal: 'text' (quotes doubled) or NULL.
pub fn literal(v: Option<&str>) -> String {
    match v {
        None => "NULL".into(),
        Some(s) if s.contains('\\') => format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''")),
        Some(s) => format!("'{}'", s.replace('\'', "''")),
    }
}

/// The statement under `cursor` (char index) in `text`: split at `;` outside
/// quotes, comments and dollar quotes. Returns its char range.
pub fn statement_at(text: &str, cursor: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let mut bounds = vec![0usize];
    let mut i = 0;
    let n = chars.len();
    while i < n {
        let c = chars[i];
        match c {
            '\'' | '"' => {
                i += 1;
                while i < n && chars[i] != c {
                    i += 1;
                }
            }
            '-' if i + 1 < n && chars[i + 1] == '-' => {
                while i < n && chars[i] != '\n' {
                    i += 1;
                }
            }
            '/' if i + 1 < n && chars[i + 1] == '*' => {
                i += 2;
                while i + 1 < n && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                i += 1;
            }
            '$' => {
                // $tag$ … $tag$
                let mut j = i + 1;
                while j < n && (chars[j].is_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                if j < n && chars[j] == '$' {
                    let tag: String = chars[i..=j].iter().collect();
                    let mut k = j + 1;
                    let tl = tag.chars().count();
                    while k + tl <= n && chars[k..k + tl].iter().collect::<String>() != tag {
                        k += 1;
                    }
                    i = (k + tl).min(n);
                    continue;
                }
            }
            ';' => bounds.push(i + 1),
            _ => {}
        }
        i += 1;
    }
    bounds.push(n);
    // The piece holding the cursor; on a blank piece (after the last `;`),
    // the one before it.
    let mut pieces: Vec<(usize, usize)> = bounds.windows(2).map(|w| (w[0], w[1])).filter(|(a, b)| a < b).collect();
    if pieces.is_empty() {
        return (0, 0);
    }
    let blank = |(a, b): (usize, usize)| {
        let piece: String = chars[a..b].iter().collect();
        piece.lines().map(|l| l.split("--").next().unwrap_or("")).collect::<String>().trim().trim_end_matches(';').trim().is_empty()
    };
    let at = pieces.iter().position(|(a, b)| cursor >= *a && cursor < *b).unwrap_or(pieces.len() - 1);
    let mut k = at;
    while k > 0 && blank(pieces[k]) {
        k -= 1;
    }
    pieces.truncate(k + 1);
    let (a, b) = pieces[k];
    // Trim blank lines and the line comments before it.
    let mut a2 = a;
    loop {
        while a2 < b && chars[a2].is_whitespace() {
            a2 += 1;
        }
        if a2 + 1 < b && chars[a2] == '-' && chars[a2 + 1] == '-' {
            while a2 < b && chars[a2] != '\n' {
                a2 += 1;
            }
        } else {
            break;
        }
    }
    let mut b2 = b;
    while b2 > a2 && (chars[b2 - 1].is_whitespace() || chars[b2 - 1] == ';') {
        b2 -= 1;
    }
    (a2, b2)
}

/// A single statement whose rows can come through a cursor.
fn cursorable(sql: &str) -> bool {
    let mut t = sql.trim_start();
    // Leading comments.
    loop {
        if let Some(r) = t.strip_prefix("--") {
            t = r.split_once('\n').map(|x| x.1).unwrap_or("").trim_start();
        } else if let Some(r) = t.strip_prefix("/*") {
            t = r.split_once("*/").map(|x| x.1).unwrap_or("").trim_start();
        } else {
            break;
        }
    }
    let first = t.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("").to_lowercase();
    matches!(first.as_str(), "select" | "with" | "values" | "table")
}

/// Gather the messages of a simple query into result sets.
fn grids(msgs: Vec<SimpleQueryMessage>, max: usize) -> Vec<Grid> {
    let mut out = Vec::new();
    let mut cur: Option<Grid> = None;
    for m in msgs {
        match m {
            SimpleQueryMessage::RowDescription(cols) => {
                cur = Some(Grid { cols: cols.iter().map(|c| c.name().to_string()).collect(), ..Default::default() });
            }
            SimpleQueryMessage::Row(r) => {
                let g = cur.get_or_insert_with(|| Grid { cols: r.columns().iter().map(|c| c.name().to_string()).collect(), ..Default::default() });
                if g.rows.len() < max {
                    g.rows.push((0..r.len()).map(|i| r.get(i).map(str::to_string)).collect());
                } else {
                    g.truncated = true;
                }
            }
            SimpleQueryMessage::CommandComplete(n) => {
                let mut g = cur.take().unwrap_or_default();
                g.tag = n.to_string();
                out.push(g);
            }
            _ => {}
        }
    }
    if let Some(g) = cur {
        out.push(g);
    }
    out
}

fn err_text(e: &postgres::Error) -> String {
    match e.as_db_error() {
        Some(d) => {
            let mut s = format!("{}: {}", d.severity(), d.message());
            if let Some(det) = d.detail() {
                s.push_str(&format!("\n{det}"));
            }
            if let Some(h) = d.hint() {
                s.push_str(&format!("\nHINT: {h}"));
            }
            s
        }
        None => {
            // "error connecting to server: Connection refused (os error 61)"
            let mut s = e.to_string();
            let mut src = std::error::Error::source(e);
            while let Some(x) = src {
                let t = x.to_string();
                if !s.contains(&t) {
                    s.push_str(&format!(": {t}"));
                }
                src = x.source();
            }
            s
        }
    }
}

// ------------------------------------------------------------------ worker

/// `ssh -N -L` to reach the host; killed when dropped.
pub struct Tunnel(Child);

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn open_tunnel(spec: &ConnSpec) -> Result<(Tunnel, u16), String> {
    let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| e.to_string())?;
    let (dest, ssh_port) = match spec.ssh.rsplit_once(':') {
        Some((d, p)) if p.chars().all(|c| c.is_ascii_digit()) => (d.to_string(), p.to_string()),
        _ => (spec.ssh.clone(), "22".into()),
    };
    let child = Command::new("ssh")
        .args(["-N", "-o", "BatchMode=yes", "-o", "ExitOnForwardFailure=yes", "-o", "ConnectTimeout=10", "-p", &ssh_port])
        .arg("-L")
        .arg(format!("127.0.0.1:{port}:{}:{}", spec.host, spec.port))
        .arg(&dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ssh: {e}"))?;
    let mut t = Tunnel(child);
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().map_err(|_| "bad port".to_string())?;
    let until = Instant::now() + Duration::from_secs(15);
    while Instant::now() < until {
        if let Ok(Some(st)) = t.0.try_wait() {
            let mut err = String::new();
            if let Some(mut e) = t.0.stderr.take() {
                use std::io::Read;
                let _ = e.read_to_string(&mut err);
            }
            return Err(format!("ssh {dest} exited ({st}): {}", err.trim()));
        }
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            return Ok((t, port));
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err(format!("ssh {dest}: the tunnel did not open in 15 s"))
}

fn tls() -> Result<postgres_native_tls::MakeTlsConnector, String> {
    // Like libpq's prefer / require: encrypted, certificate not verified.
    let c = native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(postgres_native_tls::MakeTlsConnector::new(c))
}

/// Connect (through the tunnel when there is one).
fn connect(spec: &ConnSpec, password: Option<&str>) -> Result<(Client, Option<Tunnel>), String> {
    let (tunnel, host, port) = if spec.ssh.trim().is_empty() {
        (None, spec.host.clone(), spec.port)
    } else {
        let (t, p) = open_tunnel(spec)?;
        (Some(t), "127.0.0.1".to_string(), p)
    };
    let mut cfg = Config::new();
    cfg.host(&host).port(port).user(&spec.user).dbname(&spec.database).application_name("wicterm").connect_timeout(Duration::from_secs(10));
    if let Some(p) = password.filter(|p| !p.is_empty()) {
        cfg.password(p);
    }
    cfg.ssl_mode(match spec.ssl {
        Ssl::Disable => postgres::config::SslMode::Disable,
        Ssl::Prefer => postgres::config::SslMode::Prefer,
        Ssl::Require => postgres::config::SslMode::Require,
    });
    let mut client = if spec.ssl == Ssl::Disable {
        cfg.connect(postgres::NoTls).map_err(|e| err_text(&e))?
    } else {
        cfg.connect(tls()?).map_err(|e| err_text(&e))?
    };
    if spec.readonly {
        client.batch_execute("SET default_transaction_read_only = on").map_err(|e| err_text(&e))?;
    }
    Ok((client, tunnel))
}

/// Cancel what a connection is running.
#[derive(Clone, Default)]
pub struct Canceller(Arc<Mutex<Option<(CancelToken, bool)>>>);

impl Canceller {
    pub fn cancel(&self) {
        let Some((tok, tls_on)) = self.0.lock().ok().and_then(|g| g.clone()) else { return };
        std::thread::spawn(move || {
            let _ = if tls_on { tls().map_err(|_| ()).and_then(|t| tok.cancel_query(t).map_err(|_| ())) } else { tok.cancel_query(postgres::NoTls).map_err(|_| ()) };
        });
    }
}

/// A connection's worker: give it requests through `tx`; dropping `tx` ends it.
pub struct Worker {
    pub tx: Sender<Req>,
    pub cancel: Canceller,
}

/// The password to connect with: the spec's own, else a saved one's from the Keychain.
fn password_of(spec: &ConnSpec) -> Result<Option<String>, String> {
    match (&spec.password, &spec.source) {
        (Some(p), _) => Ok(Some(p.clone())),
        (None, Source::Saved) => keychain_read(&spec.name),
        _ => Ok(None),
    }
}

pub fn spawn(id: u64, spec: ConnSpec, proxy: EventLoopProxy<UserEvent>) -> Worker {
    let (tx, rx) = channel::<Req>();
    let cancel = Canceller::default();
    let c2 = cancel.clone();
    let _ = std::thread::Builder::new().name(format!("db-{id}")).spawn(move || {
        if spec.kind == Kind::Redis {
            match password_of(&spec) {
                Ok(pw) => super::redis::work(id, spec, pw, rx, proxy),
                Err(e) => {
                    let _ = proxy.send_event(UserEvent::Db(DbEvent { conn: id, msg: Msg::Failed(e) }));
                }
            }
        } else {
            work(id, spec, rx, c2, proxy)
        }
    });
    Worker { tx, cancel }
}

/// Try a connection once (the form's "Test").
pub fn test(spec: ConnSpec, password: Option<String>, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let t0 = Instant::now();
        if spec.kind == Kind::Redis {
            let res = super::redis::test(&spec, password.as_deref());
            let _ = proxy.send_event(UserEvent::Db(DbEvent { conn: 0, msg: Msg::Tested(res) }));
            return;
        }
        let res = connect(&spec, password.as_deref()).and_then(|(mut c, _t)| {
            let v = c.simple_query("SHOW server_version").map_err(|e| err_text(&e))?;
            let ver = grids(v, 1).first().and_then(|g| g.rows.first()).and_then(|r| r[0].clone()).unwrap_or_default();
            Ok(format!("PostgreSQL {} · {} ms", ver.split_whitespace().next().unwrap_or(""), t0.elapsed().as_millis()))
        });
        let _ = proxy.send_event(UserEvent::Db(DbEvent { conn: 0, msg: Msg::Tested(res) }));
    });
}

const OBJECTS_SQL: &str = "SELECT n.nspname, c.relname, c.relkind::text, greatest(c.reltuples, 0)::bigint \
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
    WHERE c.relkind IN ('r','v','m','p','f') AND NOT c.relispartition \
      AND n.nspname NOT IN ('pg_catalog','information_schema') \
      AND n.nspname NOT LIKE 'pg_toast%' AND n.nspname NOT LIKE 'pg_temp%' \
    ORDER BY n.nspname <> 'public', n.nspname, c.relname";

fn structure(c: &mut Client, schema: &str, name: &str) -> Result<Structure, String> {
    let rel = literal(Some(&format!("{}.{}", ident(schema), ident(name))));
    let sql = format!(
        "SELECT a.attname, format_type(a.atttypid, a.atttypmod), (NOT a.attnotnull)::text, coalesce(pg_get_expr(d.adbin, d.adrelid), ''), (a.attidentity <> '')::text \
           FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
           WHERE a.attrelid = {rel}::regclass AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum;\
         SELECT a.attname FROM pg_index i JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
           WHERE i.indrelid = {rel}::regclass AND i.indisprimary ORDER BY array_position(i.indkey, a.attnum);\
         SELECT ci.relname, pg_get_indexdef(i.indexrelid), pg_size_pretty(pg_relation_size(i.indexrelid)), coalesce(s.idx_scan, 0)::text \
           FROM pg_index i JOIN pg_class ci ON ci.oid = i.indexrelid LEFT JOIN pg_stat_user_indexes s ON s.indexrelid = i.indexrelid \
           WHERE i.indrelid = {rel}::regclass ORDER BY i.indisprimary DESC, ci.relname;\
         SELECT conname, pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid = {rel}::regclass AND contype = 'f' ORDER BY conname;\
         SELECT greatest(c.reltuples, 0)::bigint, pg_size_pretty(pg_table_size(c.oid)), pg_size_pretty(pg_indexes_size(c.oid)), c.relkind::text \
           FROM pg_class c WHERE c.oid = {rel}::regclass"
    );
    let g = grids(c.simple_query(&sql).map_err(|e| err_text(&e))?, usize::MAX);
    let cell = |g: &Grid, r: usize, i: usize| g.rows.get(r).and_then(|row| row.get(i)).cloned().flatten().unwrap_or_default();
    let mut s = Structure::default();
    if let Some(cols) = g.first() {
        for r in 0..cols.rows.len() {
            s.columns.push(Column {
                name: cell(cols, r, 0),
                ty: cell(cols, r, 1),
                nullable: cell(cols, r, 2) == "true",
                default: cell(cols, r, 3),
                identity: cell(cols, r, 4) == "true",
            });
        }
    }
    if let Some(pk) = g.get(1) {
        s.pk = (0..pk.rows.len()).map(|r| cell(pk, r, 0)).collect();
    }
    if let Some(ix) = g.get(2) {
        s.indexes = (0..ix.rows.len()).map(|r| (cell(ix, r, 0), cell(ix, r, 1), cell(ix, r, 2), cell(ix, r, 3))).collect();
    }
    if let Some(fk) = g.get(3) {
        s.fks = (0..fk.rows.len()).map(|r| (cell(fk, r, 0), cell(fk, r, 1))).collect();
    }
    if let Some(sz) = g.get(4) {
        s.size = (cell(sz, 0, 0).parse().unwrap_or(0), cell(sz, 0, 1), cell(sz, 0, 2));
        s.kind = cell(sz, 0, 3);
    }
    Ok(s)
}

/// Run SQL from the editor. A lone SELECT goes through a cursor so only the
/// first MAX_ROWS rows are fetched; anything else runs as is.
fn run(c: &mut Client, sql: &str) -> Result<Vec<Grid>, String> {
    let body = sql.trim().trim_end_matches(';').trim();
    let single = statement_at(body, 0) == (0, body.chars().count());
    if single && cursorable(body) {
        let batch = format!("BEGIN; DECLARE wicterm_c NO SCROLL CURSOR FOR {body}; FETCH {} FROM wicterm_c", MAX_ROWS + 1);
        match c.simple_query(&batch) {
            Ok(msgs) => {
                let _ = c.batch_execute("CLOSE wicterm_c; COMMIT");
                let mut gs = grids(msgs, MAX_ROWS);
                let mut g = gs.pop().unwrap_or_default();
                g.tag = if g.truncated { format!("SELECT {}+", MAX_ROWS) } else { format!("SELECT {}", g.rows.len()) };
                return Ok(vec![g]);
            }
            Err(e) => {
                let _ = c.batch_execute("ROLLBACK");
                let msg = err_text(&e);
                // Data-modifying WITH, FOR UPDATE…: not in a cursor; run it as is.
                if !msg.contains("DECLARE") && !msg.contains("cursor") {
                    return Err(msg);
                }
            }
        }
    }
    let msgs = c.simple_query(body).map_err(|e| {
        let _ = c.batch_execute("ROLLBACK");
        err_text(&e)
    })?;
    Ok(grids(msgs, MAX_ROWS))
}

fn work(id: u64, spec: ConnSpec, rx: Receiver<Req>, cancel: Canceller, proxy: EventLoopProxy<UserEvent>) {
    let send = |msg: Msg| proxy.send_event(UserEvent::Db(DbEvent { conn: id, msg })).is_ok();
    let password = match password_of(&spec) {
        Ok(p) => p,
        Err(e) => {
            send(Msg::Failed(e));
            return;
        }
    };
    let (mut client, _tunnel) = match connect(&spec, password.as_deref()) {
        Ok(x) => x,
        Err(e) => {
            send(Msg::Failed(e));
            return;
        }
    };
    if let Ok(mut g) = cancel.0.lock() {
        *g = Some((client.cancel_token(), spec.ssl != Ssl::Disable));
    }
    let version = client
        .simple_query("SHOW server_version")
        .ok()
        .and_then(|m| grids(m, 1).first().and_then(|g| g.rows.first()).and_then(|r| r[0].clone()))
        .unwrap_or_default();
    if !send(Msg::Connected { version: version.split_whitespace().next().unwrap_or("").to_string() }) {
        return;
    }
    while let Ok(req) = rx.recv() {
        if client.is_closed() {
            send(Msg::Lost("the connection was closed".into()));
            return;
        }
        let t0 = Instant::now();
        let ok = match req {
            Req::Objects => {
                let res = client.simple_query(OBJECTS_SQL).map_err(|e| err_text(&e)).map(|m| {
                    grids(m, usize::MAX)
                        .pop()
                        .unwrap_or_default()
                        .rows
                        .into_iter()
                        .map(|r| Obj {
                            schema: r[0].clone().unwrap_or_default(),
                            name: r[1].clone().unwrap_or_default(),
                            kind: r[2].as_deref().and_then(|k| k.chars().next()).unwrap_or('r'),
                            rows: r[3].as_deref().and_then(|n| n.parse().ok()).unwrap_or(0),
                        })
                        .collect()
                });
                send(Msg::Objects(res))
            }
            Req::Page { tab, sql } => {
                let res = client.simple_query(&sql).map_err(|e| err_text(&e)).map(|m| grids(m, usize::MAX).pop().unwrap_or_default());
                send(Msg::Page { tab, res, ms: t0.elapsed().as_millis() })
            }
            Req::Structure { tab, schema, name } => send(Msg::Structure { tab, res: structure(&mut client, &schema, &name) }),
            Req::Run { tab, sql } => {
                let res = run(&mut client, &sql);
                send(Msg::Run { tab, res, ms: t0.elapsed().as_millis() })
            }
            Req::Exec { tab, sql } => {
                let res = client.simple_query(&format!("BEGIN; {sql}; COMMIT")).map_err(|e| {
                    let _ = client.batch_execute("ROLLBACK");
                    err_text(&e)
                });
                let res = res.map(|m| {
                    let n: u64 = m.iter().filter_map(|x| if let SimpleQueryMessage::CommandComplete(n) = x { Some(*n) } else { None }).sum();
                    format!("{n} row(s) changed")
                });
                send(Msg::Exec { tab, res })
            }
            _ => true,
        };
        if !ok {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let c = parse_url("postgres://api:s%40cret@db.internal:5433/api_dev?sslmode=require").unwrap();
        assert_eq!((c.user.as_str(), c.password.as_deref(), c.host.as_str(), c.port, c.database.as_str(), c.ssl), ("api", Some("s@cret"), "db.internal", 5433, "api_dev", Ssl::Require));
        let c = parse_url("postgresql://localhost/app").unwrap();
        assert_eq!((c.user.as_str(), c.port, c.database.as_str(), c.password), ("postgres", 5432, "app", None));
        assert_eq!(parse_url("redis://localhost:6379").map(|c| c.kind), Some(Kind::Redis));
        assert!(parse_url("mysql://localhost/x").is_none());
    }

    #[test]
    fn statements() {
        let t = "select 1;\nselect ';' as x; -- ; here\nselect $$a;b$$;\n\n";
        let at = |c: usize| {
            let (a, b) = statement_at(t, c);
            t.chars().skip(a).take(b - a).collect::<String>()
        };
        assert_eq!(at(2), "select 1");
        assert_eq!(at(12), "select ';' as x");
        assert_eq!(at(t.find("$$a").unwrap()), "select $$a;b$$");
        // After the last statement: that one.
        assert_eq!(at(t.chars().count()), "select $$a;b$$");
    }

    #[test]
    fn quoting() {
        assert_eq!(ident("users"), "users");
        assert_eq!(ident("User"), "\"User\"");
        assert_eq!(ident("order"), "\"order\"");
        assert_eq!(literal(Some("O'Brien")), "'O''Brien'");
        assert_eq!(literal(Some("a\\b")), "E'a\\\\b'");
        assert_eq!(literal(None), "NULL");
    }

    #[test]
    fn compose_and_env() {
        let env = parse_env("POSTGRES_PASSWORD=pw\nDB_PORT=5433\n");
        let yml = "services:\n  db:\n    image: postgres:16\n    ports:\n      - \"${DB_PORT:-5432}:5432\"\n    environment:\n      POSTGRES_USER: api\n      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}\n      POSTGRES_DB: api_dev\n  redis:\n    image: redis:7\n";
        let s = compose_services(yml, &env);
        assert_eq!(s.len(), 2);
        let (name, kind, port, e) = &s[0];
        assert_eq!((name.as_str(), *kind, *port), ("db", Kind::Postgres, 5433));
        assert_eq!(e.get("POSTGRES_PASSWORD").map(String::as_str), Some("pw"));
        assert_eq!(e.get("POSTGRES_DB").map(String::as_str), Some("api_dev"));
        assert_eq!((s[1].0.as_str(), s[1].1, s[1].2), ("redis", Kind::Redis, 6379));
        let yml2 = "services:\n  pg:\n    image: postgis/postgis\n    environment:\n      - POSTGRES_DB=geo\n  cache:\n    ports:\n      - 6380:6379\n    image: valkey/valkey:8\n    command: valkey-server --requirepass s3cret\n  app:\n    image: myredis-app\n";
        let s = compose_services(yml2, &HashMap::new());
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].2, s[0].3.get("POSTGRES_DB").map(String::as_str)), (5432, Some("geo")));
        assert_eq!((s[1].1, s[1].2, s[1].3.get("REDIS_PASSWORD").map(String::as_str)), (Kind::Redis, 6380, Some("s3cret")));
        let r = parse_url("rediss://default:p%40ss@cache.io:6380/2").unwrap();
        assert_eq!((r.kind, r.user.as_str(), r.password.as_deref(), r.host.as_str(), r.port, r.database.as_str(), r.ssl), (Kind::Redis, "default", Some("p@ss"), "cache.io", 6380, "2", Ssl::Require));
        let r = parse_url("redis://secret@localhost").unwrap();
        assert_eq!((r.password.as_deref(), r.port, r.database.as_str(), r.ssl), (Some("secret"), 6379, "0", Ssl::Disable));
    }

    /// Against a real server: WICTERM_PG_TEST=postgres://… cargo test -- --ignored live
    #[test]
    #[ignore]
    fn live() {
        let Ok(url) = std::env::var("WICTERM_PG_TEST") else { return };
        let mut spec = parse_url(&url).unwrap();
        spec.ssl = Ssl::Disable;
        let pw = spec.password.clone();
        let (mut c, _t) = connect(&spec, pw.as_deref()).unwrap();
        // Objects.
        let g = grids(c.simple_query(OBJECTS_SQL).unwrap(), usize::MAX).pop().unwrap();
        let names: Vec<String> = g.rows.iter().map(|r| r[1].clone().unwrap()).collect();
        assert!(names.contains(&"users".to_string()) && names.contains(&"active_users".to_string()) && names.contains(&"Weird Name".to_string()), "{names:?}");
        // Structure.
        let st = structure(&mut c, "public", "users").unwrap();
        assert_eq!(st.pk, vec!["id"]);
        assert!(st.columns.iter().any(|c| c.name == "status" && c.ty == "user_status" && c.default.contains("invited")));
        assert!(st.indexes.iter().any(|i| i.0 == "users_org_id_idx"));
        assert_eq!(st.fks.len(), 1);
        let w = structure(&mut c, "public", "Weird Name").unwrap();
        assert!(w.pk.is_empty() && w.columns.len() == 2);
        // A page with a filter and an order.
        let page = grids(c.simple_query("SELECT * FROM users WHERE status = 'active' ORDER BY id DESC LIMIT 300 OFFSET 0").unwrap(), usize::MAX).pop().unwrap();
        assert_eq!(page.rows.len(), 300);
        assert_eq!(page.cols[0], "id");
        // Editor: a big SELECT stops at MAX_ROWS through the cursor.
        let r = run(&mut c, "select * from users;").unwrap();
        assert_eq!(r.len(), 1);
        assert!(r[0].truncated && r[0].rows.len() == MAX_ROWS, "{}", r[0].tag);
        // Several statements, and a statement without rows.
        let r = run(&mut c, "select 1 as a; select 2 as b, 3 as c").unwrap();
        assert_eq!((r.len(), r[1].cols.len()), (2, 2));
        let r = run(&mut c, "explain select * from users where org_id = 1").unwrap();
        assert!(!r[0].rows.is_empty());
        // An error leaves the session usable.
        assert!(run(&mut c, "select nope from users").unwrap_err().contains("nope"));
        assert_eq!(run(&mut c, "select 42").unwrap()[0].rows[0][0].as_deref(), Some("42"));
        // Changes in one transaction, quoted as the view quotes them.
        let q = format!("{}.{}", ident("public"), ident("Weird Name"));
        let sql = format!("UPDATE {q} SET {} = {} WHERE {} = {}", ident("Value"), literal(Some("7")), ident("k"), literal(Some("it's")));
        c.simple_query(&format!("BEGIN; {sql}; COMMIT")).unwrap();
        let v = run(&mut c, &format!("select {} from {q} where k = {}", ident("Value"), literal(Some("it's")))).unwrap();
        assert_eq!(v[0].rows[0][0].as_deref(), Some("7"));
        // A failing transaction changes nothing.
        let bad = format!("BEGIN; UPDATE {q} SET {} = 8 WHERE k IS NULL; UPDATE {q} SET {} = 'x'; COMMIT", ident("Value"), ident("Value"));
        assert!(c.simple_query(&bad).is_err());
        let _ = c.batch_execute("ROLLBACK");
        let v = run(&mut c, &format!("select {} from {q} where k is null", ident("Value"))).unwrap();
        assert_eq!(v[0].rows[0][0].as_deref(), Some("2"));
    }

    #[test]
    fn cursor_only_for_queries() {
        assert!(cursorable("select * from t"));
        assert!(cursorable("-- hi\nWITH x AS (select 1) select * from x"));
        assert!(!cursorable("update t set a = 1"));
        assert!(!cursorable("explain select 1"));
    }
}
