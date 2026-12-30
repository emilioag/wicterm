//! Database connections for the database view (dbview.rs): the saved ones in
//! `~/.config/wicterm/db.toml` (passwords in the macOS Keychain), the ones a
//! project declares in `.env` and compose files, and a worker thread per open
//! connection that runs queries and sends the results back as events.
//!
//! PostgreSQL here; Redis in redis.rs, OpenSearch in opensearch.rs. PostgreSQL values travel as text (the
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

/// A connection's label: its environment ("local", "dev", "staging",
/// "production"…) or any other word. Free text: its colour and the
/// production safeguards come from the words it has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Env(pub String);

impl Default for Env {
    fn default() -> Self {
        Env("local".into())
    }
}

impl Env {
    /// The labels the form offers before any other.
    pub const SUGGESTED: [&str; 4] = ["local", "dev", "staging", "prod"];

    pub fn label(&self) -> &str {
        self.0.trim()
    }

    /// "prod", "production", "eu-prod"…: changes ask first, it opens read-only.
    pub fn is_production(&self) -> bool {
        let l = self.0.to_lowercase();
        l.contains("prod") || l == "live"
    }

    /// Index into the theme's ANSI colours: red for production, yellow for
    /// staging-like, blue for dev, green for local, else one from the text.
    pub fn ansi(&self) -> usize {
        let l = self.0.trim().to_lowercase();
        let has = |ws: &[&str]| ws.iter().any(|w| l.contains(w));
        if self.is_production() {
            1
        } else if has(&["stag", "stage", "pre", "uat", "qa", "test", "sandbox"]) {
            3
        } else if has(&["dev"]) {
            4
        } else if l.is_empty() || has(&["local"]) {
            2
        } else {
            [5, 6, 4, 3][l.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize)) % 4]
        }
    }
}

/// How the host is reached: directly, or after a step that opens a tunnel
/// to it (or only prepares the way).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    #[default]
    Direct,
    /// `ssh -L` through a bastion.
    Ssh,
    /// AWS SSM port forwarding from an EC2 instance.
    Ec2,
    /// AWS SSM port forwarding from a running task of an ECS service.
    Ecs,
    /// A command of the user's: a tunnel while it runs, or a step before.
    Script,
}

impl Via {
    pub const ALL: [Via; 5] = [Via::Direct, Via::Ssh, Via::Ec2, Via::Ecs, Via::Script];

    pub fn label(self) -> &'static str {
        match self {
            Via::Direct => "Direct",
            Via::Ssh => "SSH",
            Via::Ec2 => "AWS EC2",
            Via::Ecs => "AWS ECS",
            Via::Script => "Script",
        }
    }

    pub fn aws(self) -> bool {
        matches!(self, Via::Ec2 | Via::Ecs)
    }
}

/// Where the password comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PwFrom {
    /// Typed in the form, kept in the Keychain.
    #[default]
    Keychain,
    /// An AWS Secrets Manager secret.
    AwsSecret,
    /// An IAM token (`aws rds generate-db-auth-token`), PostgreSQL.
    AwsIam,
    /// An environment variable of the ECS task (`via = "ecs"`).
    TaskVar,
    /// What a command prints.
    Command,
}

impl PwFrom {
    pub const ALL: [PwFrom; 5] = [PwFrom::Keychain, PwFrom::AwsSecret, PwFrom::AwsIam, PwFrom::TaskVar, PwFrom::Command];

    pub fn label(self) -> &'static str {
        match self {
            PwFrom::Keychain => "Keychain",
            PwFrom::AwsSecret => "AWS secret",
            PwFrom::AwsIam => "IAM",
            PwFrom::TaskVar => "Task var",
            PwFrom::Command => "Command",
        }
    }

    pub fn aws(self) -> bool {
        matches!(self, PwFrom::AwsSecret | PwFrom::AwsIam | PwFrom::TaskVar)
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
    /// OpenSearch (or Elasticsearch), over HTTP.
    #[serde(rename = "opensearch")]
    OpenSearch,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Postgres, Kind::Redis, Kind::OpenSearch];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Postgres => "PostgreSQL",
            Kind::Redis => "Redis",
            Kind::OpenSearch => "OpenSearch",
        }
    }

    /// The two letters of the connections list.
    pub fn tag(self) -> &'static str {
        match self {
            Kind::Postgres => "PG",
            Kind::Redis => "RD",
            Kind::OpenSearch => "OS",
        }
    }

    pub fn port(self) -> u16 {
        match self {
            Kind::Postgres => 5432,
            Kind::Redis => 6379,
            Kind::OpenSearch => 9200,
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
    /// How the host is reached; the fields of the others are kept.
    #[serde(skip_serializing_if = "is_default")]
    pub via: Via,
    /// SSH: "user@bastion[:port]".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ssh: String,
    /// AWS EC2: the instance ("i-0abc…") that reaches the host.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ec2_instance: String,
    /// AWS ECS: a running task of this service reaches the host.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ecs_cluster: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ecs_service: String,
    /// The task's container (else the first running one).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ecs_container: String,
    /// The AWS CLI profile (else the default credentials).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub aws_profile: String,
    /// The AWS region (else the profile's).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub aws_region: String,
    /// Script: run with `sh -c` before connecting, with WICTERM_DB_HOST,
    /// WICTERM_DB_PORT and WICTERM_LOCAL_PORT. While it runs and listens on
    /// the local port it is the tunnel; when it ends well it was a step
    /// before connecting to the host directly.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub script: String,
    #[serde(skip_serializing_if = "is_default")]
    pub password_from: PwFrom,
    /// The secret (id or ARN): the password, or its `password` (and
    /// `username`) when it is JSON like the ones RDS keeps.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub aws_secret: String,
    /// The variable of the ECS task, read with ECS Exec (`printenv`): the
    /// rights of a shell in the task, no others. A URL gives its user too
    /// (the password is that user's) and its database when none is set.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub task_var: String,
    /// A command whose output is the password (or a URL, as `task_var`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub password_command: String,
    /// A detected connection's password (saved ones: the Keychain).
    #[serde(skip)]
    pub password: Option<String>,
    #[serde(skip)]
    pub source: Source,
}

impl ConnSpec {
    /// "localhost:5432/api_dev".
    pub fn target(&self) -> String {
        let mut s = match self.kind {
            Kind::OpenSearch if self.database.is_empty() => format!("{}:{}", self.host, self.port),
            _ => format!("{}:{}/{}", self.host, self.port, self.database),
        };
        match self.via {
            Via::Direct => {}
            Via::Ssh => s.push_str(" · ssh"),
            Via::Ec2 => s.push_str(" · ec2"),
            Via::Ecs => s.push_str(" · ecs"),
            Via::Script => s.push_str(" · script"),
        }
        if self.ssl == Ssl::Require {
            s.push_str(" · tls");
        }
        s
    }

    fn same_target(&self, o: &ConnSpec) -> bool {
        let local = |h: &str| matches!(h, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0");
        let host_eq = self.host == o.host || (local(&self.host) && local(&o.host));
        host_eq && self.kind == o.kind && self.port == o.port && self.database == o.database && self.via == o.via
    }

    /// Saved before `via`: an SSH tunnel when `ssh` is set.
    fn normalize(&mut self) {
        if self.via == Via::Direct && !self.ssh.trim().is_empty() {
            self.via = Via::Ssh;
        }
    }

    /// What is missing for `via` and `password_from`, the form's words.
    pub fn check(&self) -> Result<(), String> {
        let empty = |s: &String| s.trim().is_empty();
        match self.via {
            Via::Ssh if empty(&self.ssh) => return Err("SSH: the bastion (user@host)".into()),
            Via::Ec2 if empty(&self.ec2_instance) => return Err("AWS EC2: the instance (i-…)".into()),
            Via::Ecs if empty(&self.ecs_cluster) || empty(&self.ecs_service) => return Err("AWS ECS: the cluster and the service".into()),
            Via::Script if empty(&self.script) => return Err("Script: the command to run".into()),
            _ => {}
        }
        match self.password_from {
            PwFrom::AwsSecret if empty(&self.aws_secret) => Err("AWS secret: its id or ARN".into()),
            PwFrom::AwsIam if self.kind != Kind::Postgres => Err("IAM tokens are for PostgreSQL".into()),
            PwFrom::TaskVar if self.via != Via::Ecs => Err("a task variable needs AWS ECS in Via".into()),
            PwFrom::TaskVar if empty(&self.task_var) => Err("Task variable: its name".into()),
            PwFrom::Command if empty(&self.password_command) => Err("Command: what prints the password".into()),
            _ => Ok(()),
        }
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
        Ok(mut s) => {
            s.conns.iter_mut().for_each(ConnSpec::normalize);
            s.conns
        }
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

/// `http(s)://[user:pass@]host[:port][/index]`: an OpenSearch node (https:
/// TLS required, http: none).
pub fn parse_os_url(url: &str) -> Option<ConnSpec> {
    let (tls, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(r), _) => (true, r),
        (_, Some(r)) => (false, r),
        _ => return None,
    };
    let main = rest.split(['?', '#']).next().unwrap_or(rest);
    let (auth, hostpart) = match main.rsplit_once('@') {
        Some((a, h)) => (Some(a), h),
        None => (None, main),
    };
    let (hostport, index) = hostpart.split_once('/').unwrap_or((hostpart, ""));
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || p.chars().all(|c| c.is_ascii_digit()) => (h, p.parse().ok()?),
        _ => (hostport, if tls && !hostport.contains("localhost") && !hostport.starts_with("127.") { 443 } else { 9200 }),
    };
    let (user, password) = match auth {
        Some(a) => match a.split_once(':') {
            Some((u, p)) => (percent_decode(u), Some(percent_decode(p))),
            None => (percent_decode(a), None),
        },
        None => (String::new(), None),
    };
    Some(ConnSpec {
        kind: Kind::OpenSearch,
        host: if host.is_empty() { "localhost".into() } else { host.trim_matches(['[', ']']).to_string() },
        port,
        user,
        database: percent_decode(index.trim_end_matches('/')),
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
/// The database services of a compose file: name, kind, the port on the
/// host (None when the service publishes none) and its environment.
fn compose_services(text: &str, env: &HashMap<String, String>) -> Vec<(String, Kind, Option<u16>, HashMap<String, String>)> {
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
            let port = ports.iter().find(|(_, c)| *c == inner).map(|(h, _)| *h);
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
            *kind = if ["opensearch", "elasticsearch"].contains(&name.as_str()) {
                Some(Kind::OpenSearch)
            } else if ["postgres", "postgis", "timescale", "pgvector", "supabase/postgres"].iter().any(|x| img.contains(x)) {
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
/// The files the connection list comes from: the saved connections and
/// those `detect` reads in the project.
pub fn sources(root: Option<&Path>) -> Vec<PathBuf> {
    let mut v = vec![store_path()];
    if let Some(root) = root {
        v.extend(DETECT_ENV.iter().map(|f| root.join(f)));
        v.extend(super::docker::compose_file(root));
    }
    v
}

/// A variable that holds the URL of an OpenSearch (or Elasticsearch) node.
fn is_os_var(k: &str) -> bool {
    let k = k.to_uppercase();
    (k.contains("OPENSEARCH") || k.contains("ELASTIC")) && (k.ends_with("_URL") || k.ends_with("_HOSTS") || k.ends_with("_HOST") || k.ends_with("_URI"))
}

const DETECT_ENV: [&str; 3] = [".env", ".env.local", ".env.development"];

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
    for f in DETECT_ENV {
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
            } else if let Some(mut c) = is_os_var(k).then(|| v.split(',').next().and_then(parse_os_url)).flatten() {
                // OPENSEARCH_URL, ELASTICSEARCH_HOSTS…: the first node.
                if c.user.is_empty() {
                    let prefix = k.split('_').next().unwrap_or("");
                    c.user = vars.get(&format!("{prefix}_USERNAME")).or(vars.get(&format!("{prefix}_USER"))).cloned().unwrap_or_default();
                    c.password = c.password.or_else(|| vars.get(&format!("{prefix}_PASSWORD")).cloned());
                }
                c.name = format!("{project} · {}", k.to_lowercase().trim_end_matches("_url").trim_end_matches("_hosts").trim_end_matches("_host"));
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
            for (svc, kind, published, e) in compose_services(&text, &env) {
                // Not published: only the compose network reaches it, so
                // through a tunnel container on that network.
                let (host, port, via, script) = match published {
                    Some(p) => ("localhost".to_string(), p, Via::Direct, String::new()),
                    None => (svc.clone(), kind.port(), Via::Script, compose_tunnel(file.parent().unwrap_or(root), &svc)),
                };
                if kind == Kind::OpenSearch {
                    // Security on (OpenSearch's default): HTTPS and admin
                    // (or elastic) with the initial password.
                    let off = |k: &str| e.get(k).is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
                    let no_security = off("DISABLE_SECURITY_PLUGIN") || off("plugins.security.disabled") || e.get("xpack.security.enabled").is_some_and(|v| v.trim() == "false");
                    let (user, password) = match (e.get("OPENSEARCH_INITIAL_ADMIN_PASSWORD"), e.get("ELASTIC_PASSWORD")) {
                        _ if no_security => (String::new(), None),
                        (Some(p), _) => ("admin".to_string(), Some(p.clone())),
                        (_, Some(p)) => ("elastic".to_string(), Some(p.clone())),
                        _ => ("admin".to_string(), Some("admin".to_string())),
                    };
                    push(&mut out, ConnSpec {
                        name: format!("{project} · {svc}"),
                        kind,
                        host,
                        port,
                        user,
                        password,
                        ssl: if no_security { Ssl::Disable } else { Ssl::Prefer },
                        via,
                        script,
                        source: Source::Detected(format!("{fname} · {svc}")),
                        ..Default::default()
                    });
                    continue;
                }
                if kind == Kind::Redis {
                    push(&mut out, ConnSpec {
                        name: format!("{project} · {svc}"),
                        kind,
                        host,
                        port,
                        database: "0".into(),
                        password: e.get("REDIS_PASSWORD").filter(|p| !p.is_empty()).cloned().or_else(|| env.get("REDIS_PASSWORD").cloned()),
                        ssl: Ssl::Disable,
                        via,
                        script,
                        source: Source::Detected(format!("{fname} · {svc}")),
                        ..Default::default()
                    });
                    continue;
                }
                let user = e.get("POSTGRES_USER").filter(|u| !u.is_empty()).cloned().unwrap_or_else(|| "postgres".into());
                let c = ConnSpec {
                    name: format!("{project} · {svc}"),
                    host,
                    port,
                    via,
                    script,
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

/// The Script of a compose service that publishes no port: a socat
/// container on the service's network, published on WICTERM_LOCAL_PORT
/// (Docker Desktop does not route the host to container addresses). Named
/// after the service's container, so one a killed tunnel left behind goes
/// on the next connect.
fn compose_tunnel(root: &Path, svc: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let filter = format!(
        "--filter label=com.docker.compose.project.working_dir={} --filter label=com.docker.compose.service={}",
        q(&root.to_string_lossy()),
        q(svc)
    );
    [
        format!("c=$(docker ps -q {filter} | head -n1)"),
        format!("[ -n \"$c\" ] || {{ echo {} >&2; exit 1; }}", q(&format!("{svc} is not running: docker compose up -d {svc}"))),
        "net=$(docker inspect -f '{{range $k, $v := .NetworkSettings.Networks}}{{$k}} {{end}}' \"$c\" | cut -d' ' -f1)".to_string(),
        "n=wicterm-tunnel-$c".to_string(),
        "docker rm -f \"$n\" >/dev/null 2>&1".to_string(),
        "exec docker run --rm --name \"$n\" --network \"$net\" -p \"127.0.0.1:$WICTERM_LOCAL_PORT:$WICTERM_DB_PORT\" alpine/socat \"tcp-listen:$WICTERM_DB_PORT,fork,reuseaddr\" \"tcp:$WICTERM_DB_HOST:$WICTERM_DB_PORT\"".to_string(),
    ]
    .join("\n")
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
    /// OpenSearch: a Discover tab's search.
    OsSearch { tab: u64, q: super::opensearch::Query },
    /// OpenSearch: the requests of a `.opensearch` file, results into a tab.
    OsRun { tab: u64, text: String },
    /// OpenSearch: read the mappings again (they may have changed).
    OsForget,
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
    /// OpenSearch: a page of a Discover tab, its total and histogram.
    OsHits { tab: u64, res: Result<(Grid, super::opensearch::Meta), String>, ms: u128 },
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

/// `ssh -N -L` or `aws ssm start-session` to reach the host; killed when
/// dropped. The AWS CLI runs the Session Manager plugin as a child: the
/// whole process group goes.
pub struct Tunnel {
    child: Child,
    group: bool,
}

/// The tunnels open now (pid, whether it leads its own process group), for
/// `close_tunnels` at exit: the worker threads that own them do not get to
/// drop them when the process ends.
static OPEN_TUNNELS: Mutex<Vec<(u32, bool)>> = Mutex::new(Vec::new());

impl Tunnel {
    fn new(child: Child, group: bool) -> Tunnel {
        OPEN_TUNNELS.lock().unwrap().push((child.id(), group));
        Tunnel { child, group }
    }
}

/// Ends every tunnel still open (when wicterm quits): a SIGTERM to each (its
/// group, when it has one), up to 3 s to clean up, then a SIGKILL.
pub fn close_tunnels() {
    close(std::mem::take(&mut *OPEN_TUNNELS.lock().unwrap()));
}

fn close(open: Vec<(u32, bool)>) {
    if open.is_empty() {
        return;
    }
    let target = |&(pid, group): &(u32, bool)| if group { -(pid as i32) } else { pid as i32 };
    for t in &open {
        unsafe { libc::kill(target(t), libc::SIGTERM) };
    }
    // Reaped here: the threads that own them will not wait for them.
    let gone = |pid: u32| unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG) } != 0;
    let mut left = open;
    let until = Instant::now() + Duration::from_secs(3);
    while !left.is_empty() && Instant::now() < until {
        left.retain(|&(pid, _)| !gone(pid));
        if !left.is_empty() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    for t in &left {
        unsafe { libc::kill(target(t), libc::SIGKILL) };
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let pid = self.child.id();
        OPEN_TUNNELS.lock().unwrap().retain(|&(p, _)| p != pid);
        if self.group {
            unsafe { libc::kill(-(self.child.id() as i32), libc::SIGTERM) };
            // A moment to clean up (`docker run` stops its container) before
            // the kill.
            let until = Instant::now() + Duration::from_secs(3);
            while Instant::now() < until && matches!(self.child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A TCP connection to the first address of the host that answers:
/// "localhost" is ::1 and 127.0.0.1, and a server (or a container's
/// published port) may listen on only one of them.
pub fn tcp_connect(addrs: &[SocketAddr], host: &str, port: u16, timeout: Duration) -> Result<TcpStream, String> {
    let mut last = format!("{host}: no address");
    for a in addrs {
        match TcpStream::connect_timeout(a, timeout) {
            Ok(t) => return Ok(t),
            Err(e) => last = format!("error connecting to {host}:{port}: {e}"),
        }
    }
    Err(last)
}

/// Every address of a host, for `tcp_connect`.
pub fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    use std::net::ToSocketAddrs;
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.collect();
    if addrs.is_empty() {
        return Err(format!("{host}: no address"));
    }
    Ok(addrs)
}

fn free_port() -> Result<u16, String> {
    TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).map_err(|e| e.to_string())
}

/// The tunnel `via` opens to the spec's host and port, and the local port
/// it listens on; None to go to the host itself (direct, or a script that
/// only prepared the way).
pub fn open_tunnel(spec: &ConnSpec) -> Result<Option<(Tunnel, u16)>, String> {
    spec.check()?;
    match spec.via {
        Via::Direct => Ok(None),
        Via::Ssh => open_ssh(spec).map(Some),
        Via::Ec2 | Via::Ecs => open_ssm(spec).map(Some),
        Via::Script => open_script(spec),
    }
}

/// `sh -c` on the login PATH, with the host, its port and a local port to
/// listen on in the environment.
fn shell(spec: &ConnSpec, script: &str, local_port: u16) -> Command {
    let mut c = Command::new("/bin/sh");
    c.arg("-c")
        .arg(script)
        .env("PATH", super::lsp::login_path())
        .env("WICTERM_DB_HOST", &spec.host)
        .env("WICTERM_DB_PORT", spec.port.to_string())
        .env("WICTERM_LOCAL_PORT", local_port.to_string())
        .stdin(Stdio::null());
    c
}

/// The last lines a command wrote to stderr, for a message.
fn tail(s: &str) -> String {
    let lines: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines[lines.len().saturating_sub(3)..].join(" · ")
}

/// Read a pipe on a thread as it comes (a full pipe blocks the writer).
fn drain(r: Option<impl std::io::Read + Send + 'static>) -> Arc<Mutex<String>> {
    let text = Arc::new(Mutex::new(String::new()));
    if let Some(mut r) = r {
        let text = text.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                text.lock().unwrap().push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
    }
    text
}

/// The user's script: the tunnel while it runs and listens on
/// WICTERM_LOCAL_PORT; when it ends well first, a step before connecting
/// (to the local port if something listens there now, else to the host).
fn open_script(spec: &ConnSpec) -> Result<Option<(Tunnel, u16)>, String> {
    use std::os::unix::process::CommandExt;
    let port = free_port()?;
    let child = shell(spec, &spec.script, port)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("script: {e}"))?;
    let mut t = Tunnel::new(child, true);
    let err = drain(t.child.stderr.take());
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().map_err(|_| "bad port".to_string())?;
    let listening = || TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok();
    let until = Instant::now() + Duration::from_secs(120);
    while Instant::now() < until {
        if let Ok(Some(st)) = t.child.try_wait() {
            std::thread::sleep(Duration::from_millis(100));
            let e = err.lock().unwrap().clone();
            if !st.success() {
                return Err(format!("Script failed ({st}){}", if e.trim().is_empty() { String::new() } else { format!(": {}", tail(&e)) }));
            }
            // Ended well: a step before, or a tunnel that went to the background.
            return Ok(listening().then_some((t, port)));
        }
        if listening() {
            return Ok(Some((t, port)));
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err("Script: it neither ended nor listened on $WICTERM_LOCAL_PORT in 2 minutes".into())
}

fn open_ssh(spec: &ConnSpec) -> Result<(Tunnel, u16), String> {
    let port = free_port()?;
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
    let mut t = Tunnel::new(child, false);
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().map_err(|_| "bad port".to_string())?;
    let until = Instant::now() + Duration::from_secs(15);
    while Instant::now() < until {
        if let Ok(Some(st)) = t.child.try_wait() {
            let mut err = String::new();
            if let Some(mut e) = t.child.stderr.take() {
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

/// `aws …` with the spec's profile and region, found on the login PATH.
fn aws(spec: &ConnSpec) -> Command {
    let mut c = Command::new("aws");
    c.env("PATH", super::lsp::login_path()).env("AWS_PAGER", "").stdin(Stdio::null());
    if !spec.aws_profile.trim().is_empty() {
        c.args(["--profile", spec.aws_profile.trim()]);
    }
    if !spec.aws_region.trim().is_empty() {
        c.args(["--region", spec.aws_region.trim()]);
    }
    c
}

/// What went wrong with the AWS CLI, with what to do when it is known.
fn aws_error(stderr: &str, spec: &ConnSpec) -> String {
    let e = stderr.trim();
    let low = e.to_lowercase();
    let profile = if spec.aws_profile.trim().is_empty() { String::new() } else { format!(" --profile {}", spec.aws_profile.trim()) };
    if low.contains("sso") && (low.contains("expired") || low.contains("token") || low.contains("login")) {
        format!("The AWS SSO session has expired: run `aws sso login{profile}` in a terminal and connect again.")
    } else if low.contains("sessionmanagerplugin is not found") || low.contains("session-manager-plugin") && low.contains("not found") {
        "The AWS Session Manager plugin is not installed: `brew install --cask session-manager-plugin`.".into()
    } else if low.contains("could not be found") && low.contains("profile") {
        format!("AWS: {}", e.lines().last().unwrap_or(e))
    } else {
        format!("AWS: {}", e.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("failed"))
    }
}

fn aws_out(spec: &ConnSpec, args: &[&str]) -> Result<String, String> {
    let out = aws(spec).args(args).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { "The AWS CLI is not installed: `brew install awscli`.".to_string() } else { format!("aws: {e}") }
    })?;
    if !out.status.success() {
        return Err(aws_error(&String::from_utf8_lossy(&out.stderr), spec));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A running ECS task's container.
#[derive(Debug, PartialEq)]
struct EcsTask {
    cluster: String,
    arn: String,
    container: String,
    runtime: String,
}

impl EcsTask {
    /// How SSM names it: `ecs:<cluster>_<task id>_<runtime id>`.
    fn ssm_target(&self) -> String {
        let task = self.arn.rsplit('/').next().unwrap_or(&self.arn);
        format!("ecs:{}_{task}_{}", self.cluster, self.runtime)
    }
}

/// The container named (else the first that has a runtime id) of a task,
/// from `describe-tasks`' containers.
fn pick_container(cluster: &str, task_arn: &str, containers: &str, container: Option<&str>) -> Result<EcsTask, String> {
    let list: Vec<serde_json::Value> = serde_json::from_str(containers).map_err(|e| format!("aws ecs describe-tasks: {e}"))?;
    let runtime = |c: &serde_json::Value| c["runtimeId"].as_str().map(String::from);
    let pick = match container {
        Some(n) => list.iter().find(|c| c["name"] == n).ok_or_else(|| {
            let names: Vec<&str> = list.iter().filter_map(|c| c["name"].as_str()).collect();
            format!("the task has no container {n} (it has: {})", names.join(", "))
        })?,
        None => list.iter().find(|c| runtime(c).is_some()).ok_or("the task has no running container")?,
    };
    let rid = runtime(pick).ok_or_else(|| format!("container {} is not running", pick["name"].as_str().unwrap_or("?")))?;
    Ok(EcsTask { cluster: cluster.into(), arn: task_arn.into(), container: pick["name"].as_str().unwrap_or_default().into(), runtime: rid })
}

/// The SSM target: the EC2 instance, or the ECS service's running task.
fn ssm_target(spec: &ConnSpec) -> Result<String, String> {
    match spec.via {
        Via::Ec2 => Ok(spec.ec2_instance.trim().to_string()),
        Via::Ecs => ecs_task(spec).map(|t| t.ssm_target()),
        _ => Err("AWS: Via is neither EC2 nor ECS".into()),
    }
}

/// The first running task of the ECS service.
fn ecs_task(spec: &ConnSpec) -> Result<EcsTask, String> {
    let (cluster, service) = (spec.ecs_cluster.trim(), spec.ecs_service.trim());
    let container = Some(spec.ecs_container.trim()).filter(|c| !c.is_empty());
    if cluster.is_empty() || service.is_empty() {
        return Err("AWS ECS: the cluster and the service".into());
    }
    let arn = aws_out(spec, &["ecs", "list-tasks", "--cluster", cluster, "--service-name", service, "--desired-status", "RUNNING", "--query", "taskArns[0]", "--output", "text"])?;
    if arn.is_empty() || arn == "None" {
        return Err(format!("No running task of {service} in {cluster}"));
    }
    let containers = aws_out(spec, &["ecs", "describe-tasks", "--cluster", cluster, "--tasks", &arn, "--query", "tasks[0].containers", "--output", "json"])?;
    pick_container(cluster, &arn, &containers, container)
}

/// Run `cmd` on a pseudo-terminal (the Session Manager plugin wants one) and
/// return all it printed, at most `limit` long.
fn run_in_pty(cmd: &mut Command, limit: Duration) -> Result<String, String> {
    use std::io::Read;
    use std::os::fd::FromRawFd;
    use std::os::unix::process::CommandExt;
    let (mut master, mut slave) = (0, 0);
    // Wide, so a long value is not wrapped.
    let mut ws = libc::winsize { ws_row: 50, ws_col: 4000, ws_xpixel: 0, ws_ypixel: 0 };
    if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), &mut ws) } != 0 {
        return Err(format!("openpty: {}", std::io::Error::last_os_error()));
    }
    let io = || unsafe { Stdio::from_raw_fd(libc::dup(slave)) };
    let spawned = cmd.stdin(io()).stdout(io()).stderr(io()).process_group(0).spawn();
    // Our ends of the terminal go, the Command's copies too: the reads end
    // when the child's do.
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    unsafe { libc::close(slave) };
    let mut out = unsafe { std::fs::File::from_raw_fd(master) };
    let mut child = spawned.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { "The AWS CLI is not installed: `brew install awscli`.".to_string() } else { format!("aws: {e}") }
    })?;
    // Read as it comes: the reads end (EIO) when every writer is gone.
    let (tx, rx) = channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n) = out.read(&mut buf) {
            if n == 0 {
                break;
            }
            all.extend_from_slice(&buf[..n]);
        }
        let _ = tx.send(all);
    });
    let until = Instant::now() + limit;
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if Instant::now() >= until {
            unsafe { libc::kill(-(child.id() as i32), libc::SIGTERM) };
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("no answer in {} s", limit.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let bytes = rx.recv_timeout(Duration::from_secs(3)).unwrap_or_default();
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// What a command run through ECS Exec printed: the lines between the
/// plugin's "Starting session" and "Exiting session", without terminal
/// escapes. None when no session started.
fn exec_output(raw: &str) -> Option<String> {
    let mut clean = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => {
                // CSI: ESC [ … final byte; else drop the next one.
                if chars.peek() == Some(&'[') {
                    chars.next();
                    while let Some(n) = chars.next() {
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                } else {
                    chars.next();
                }
            }
            '\r' => {}
            c => clean.push(c),
        }
    }
    let lines: Vec<&str> = clean.lines().collect();
    let start = lines.iter().position(|l| l.contains("Starting session with SessionId"))?;
    let end = lines.iter().rposition(|l| l.contains("Exiting session with sessionId")).filter(|e| *e > start).unwrap_or(lines.len());
    Some(lines[start + 1..end].iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n"))
}

/// An environment variable of the ECS task's container, read with ECS
/// Exec (the rights of a shell in the task, no others).
fn task_env(spec: &ConnSpec, var: &str) -> Result<String, String> {
    let ok = !var.is_empty() && !var.starts_with(|c: char| c.is_ascii_digit()) && var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !ok {
        return Err(format!("Task variable: \"{var}\" is not a variable name"));
    }
    if spec.via != Via::Ecs {
        return Err("a task variable needs AWS ECS in Via".into());
    }
    let task = ecs_task(spec)?;
    let command = format!("printenv {var}");
    let mut cmd = aws(spec);
    cmd.args(["ecs", "execute-command", "--cluster", &task.cluster, "--task", &task.arn, "--container", &task.container, "--interactive", "--command", &command]);
    let raw = run_in_pty(&mut cmd, Duration::from_secs(45)).map_err(|e| format!("ECS Exec: {e}"))?;
    match exec_output(&raw) {
        Some(v) if !v.is_empty() => Ok(v),
        Some(_) => Err(format!("The container {} has no variable {var}", task.container)),
        None => Err(aws_error(&raw, spec)),
    }
}

/// The password a value gives (a task variable, a command's output): a URL's (with its user, whose
/// password it is, and its database when the spec has none), else the
/// value itself.
fn from_task_value(spec: &mut ConnSpec, value: &str) -> String {
    let url = if spec.kind == Kind::OpenSearch { parse_os_url(value) } else { parse_url(value) };
    match url.filter(|u| u.kind == spec.kind) {
        Some(u) => {
            if !u.user.is_empty() {
                spec.user = u.user;
            }
            if spec.database.trim().is_empty() {
                spec.database = u.database;
            }
            u.password.unwrap_or_default()
        }
        None => value.to_string(),
    }
}

/// Users and databases left empty for AWS to fill: the usual defaults.
fn fill_defaults(spec: &mut ConnSpec) {
    match spec.kind {
        Kind::Postgres => {
            if spec.user.trim().is_empty() {
                spec.user = "postgres".into();
            }
            if spec.database.trim().is_empty() {
                spec.database = spec.user.clone();
            }
        }
        Kind::Redis => {
            if spec.database.trim().is_empty() {
                spec.database = "0".into();
            }
        }
        Kind::OpenSearch => {}
    }
}

/// Port forwarding through AWS Systems Manager to the host, from an
/// instance or ECS task that reaches it (Aurora in a private VPC).
fn open_ssm(spec: &ConnSpec) -> Result<(Tunnel, u16), String> {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;
    let target = ssm_target(spec)?;
    let port = free_port()?;
    let params = serde_json::json!({ "host": [spec.host], "portNumber": [spec.port.to_string()], "localPortNumber": [port.to_string()] }).to_string();
    let child = aws(spec)
        .args(["ssm", "start-session", "--target", &target, "--document-name", "AWS-StartPortForwardingSessionToRemoteHost", "--parameters", &params])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "The AWS CLI is not installed: `brew install awscli`.".to_string() } else { format!("aws: {e}") })?;
    let mut t = Tunnel::new(child, true);
    // The plugin says when it listens: no probe connection, which some
    // agents count as the session's only one.
    let (tx, rx) = channel::<()>();
    if let Some(out) = t.child.stdout.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if line.contains("Waiting for connections") {
                    let _ = tx.send(());
                }
            }
        });
    }
    // Read as it comes, so a chatty stderr never blocks the plugin.
    let err = drain(t.child.stderr.take());
    let until = Instant::now() + Duration::from_secs(30);
    while Instant::now() < until {
        if rx.recv_timeout(Duration::from_millis(150)).is_ok() {
            return Ok((t, port));
        }
        if let Ok(Some(st)) = t.child.try_wait() {
            std::thread::sleep(Duration::from_millis(100));
            let e = err.lock().unwrap().clone();
            return Err(if e.trim().is_empty() { format!("aws ssm start-session exited ({st})") } else { aws_error(&e, spec) });
        }
    }
    Err(format!("AWS SSM to {target}: the tunnel did not open in 30 s"))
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
    let (tunnel, host, port) = match open_tunnel(spec)? {
        None => (None, spec.host.clone(), spec.port),
        Some((t, p)) => (Some(t), "127.0.0.1".to_string(), p),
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
/// A secret's user and password: its `username` and `password` when it is
/// JSON (RDS's), else the whole text as the password.
fn secret_fields(s: &str) -> (Option<String>, String) {
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(v) if v.is_object() => (v["username"].as_str().map(String::from), v["password"].as_str().unwrap_or("").to_string()),
        _ => (None, s.trim().to_string()),
    }
}

/// What a password command prints (its last line that is not empty).
fn command_password(spec: &ConnSpec) -> Result<String, String> {
    let mut cmd = shell(spec, &spec.password_command, 0);
    let child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("password command: {e}"))?;
    let (tx, rx) = channel();
    let id = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let out = match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(r) => r.map_err(|e| format!("password command: {e}"))?,
        Err(_) => {
            unsafe { libc::kill(id as i32, libc::SIGTERM) };
            return Err("password command: no answer in 60 s".into());
        }
    };
    if !out.status.success() {
        let e = tail(&String::from_utf8_lossy(&out.stderr));
        return Err(format!("password command failed ({}){}", out.status, if e.is_empty() { String::new() } else { format!(": {e}") }));
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.lines().map(str::trim).filter(|l| !l.is_empty()).last().map(String::from).ok_or_else(|| "password command: it printed nothing".to_string())
}

/// The password from where `password_from` says (None: the Keychain's or
/// the form's), with the user and database it brings, else the defaults.
fn sourced_password(spec: &mut ConnSpec) -> Result<Option<String>, String> {
    let r = sourced_password_raw(spec);
    if spec.password_from != PwFrom::Keychain {
        fill_defaults(spec);
    }
    r
}

fn sourced_password_raw(spec: &mut ConnSpec) -> Result<Option<String>, String> {
    spec.check()?;
    match spec.password_from {
        PwFrom::Keychain => Ok(None),
        PwFrom::TaskVar => {
            let var = spec.task_var.trim().to_string();
            let value = task_env(spec, &var)?;
            Ok(Some(from_task_value(spec, &value)))
        }
        PwFrom::Command => {
            let value = command_password(spec)?;
            Ok(Some(from_task_value(spec, &value)))
        }
        PwFrom::AwsSecret => {
            let id = spec.aws_secret.trim().to_string();
            let text = aws_out(spec, &["secretsmanager", "get-secret-value", "--secret-id", &id, "--query", "SecretString", "--output", "text"])?;
            // The password is the secret's user's.
            let (user, pw) = secret_fields(&text);
            if let Some(u) = user.filter(|u| !u.is_empty()) {
                spec.user = u;
            }
            Ok(Some(pw))
        }
        PwFrom::AwsIam => {
            fill_defaults(spec);
            let port = spec.port.to_string();
            let token = aws_out(spec, &["rds", "generate-db-auth-token", "--hostname", &spec.host, "--port", &port, "--username", &spec.user])?;
            Ok(Some(token))
        }
    }
}

fn password_of(spec: &mut ConnSpec) -> Result<Option<String>, String> {
    if let Some(p) = sourced_password(spec)? {
        return Ok(Some(p));
    }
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
        let mut spec = spec;
        if spec.kind != Kind::Postgres {
            match password_of(&mut spec) {
                Ok(pw) if spec.kind == Kind::OpenSearch => super::opensearch::work(id, spec, pw, rx, proxy),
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
        let mut spec = spec;
        let password = match sourced_password(&mut spec) {
            Ok(Some(p)) => Some(p),
            Ok(None) => password,
            Err(e) => {
                let _ = proxy.send_event(UserEvent::Db(DbEvent { conn: 0, msg: Msg::Tested(Err(e)) }));
                return;
            }
        };
        if spec.kind != Kind::Postgres {
            let res = if spec.kind == Kind::OpenSearch { super::opensearch::test(&spec, password.as_deref()) } else { super::redis::test(&spec, password.as_deref()) };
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
    let mut spec = spec;
    let password = match password_of(&mut spec) {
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
    #[test]
    fn ecs_task_target_picks_the_container() {
        let arn = "arn:aws:ecs:eu-west-1:123:task/app-cluster/0abc";
        let cs = r#"[{"name":"datadog","runtimeId":"0abc-111"},{"name":"web","runtimeId":"0abc-222"}]"#;
        let web = pick_container("app-cluster", arn, cs, Some("web")).unwrap();
        assert_eq!((web.ssm_target().as_str(), web.container.as_str()), ("ecs:app-cluster_0abc_0abc-222", "web"));
        assert_eq!(pick_container("c", arn, cs, None).unwrap().ssm_target(), "ecs:c_0abc_0abc-111");
        assert!(pick_container("c", arn, cs, Some("api")).unwrap_err().contains("datadog, web"));
        assert!(pick_container("c", arn, r#"[{"name":"x","runtimeId":null}]"#, None).is_err());
    }

    #[test]
    fn ec2_instances_are_targets_as_they_are() {
        let spec = ConnSpec { via: Via::Ec2, ec2_instance: "i-0123456789abcdef0".into(), ..Default::default() };
        assert_eq!(ssm_target(&spec).unwrap(), "i-0123456789abcdef0");
        let bad = ConnSpec { via: Via::Ecs, ecs_cluster: "just-a-cluster".into(), ..Default::default() };
        assert!(bad.check().unwrap_err().contains("the cluster and the service"));
    }

    #[test]
    fn checks_name_what_is_missing() {
        let ok = ConnSpec { via: Via::Ecs, ecs_cluster: "c".into(), ecs_service: "s".into(), password_from: PwFrom::TaskVar, task_var: "DATABASE_URL".into(), ..Default::default() };
        assert!(ok.check().is_ok());
        let ssh = ConnSpec { via: Via::Ssh, ..Default::default() };
        assert!(ssh.check().unwrap_err().contains("SSH"));
        let task = ConnSpec { password_from: PwFrom::TaskVar, task_var: "X".into(), ..Default::default() };
        assert!(task.check().unwrap_err().contains("AWS ECS"));
        let iam = ConnSpec { kind: Kind::Redis, password_from: PwFrom::AwsIam, ..Default::default() };
        assert!(iam.check().is_err());
    }

    #[test]
    fn labels_are_free_text() {
        assert!(Env("production".into()).is_production() && Env("eu-prod".into()).is_production());
        assert!(!Env("dev".into()).is_production());
        assert_eq!((Env("prod".into()).ansi(), Env("stage".into()).ansi(), Env("dev".into()).ansi(), Env::default().ansi()), (1, 3, 4, 2));
        let c: Store = toml::from_str("[[connection]]\nname = \"a\"\nenv = \"staging\"\nssh = \"me@bastion\"\n").unwrap();
        assert_eq!(c.conns[0].env.label(), "staging");
        let mut a = c.conns[0].clone();
        a.normalize();
        assert_eq!(a.via, Via::Ssh);
        let c: Store = toml::from_str("[[connection]]\nname = \"b\"\nenv = \"qa-eu\"\n").unwrap();
        assert_eq!(c.conns[0].env.label(), "qa-eu");
    }

    #[test]
    fn tunnels_still_open_are_closed_at_exit() {
        // A script that ignores SIGTERM, with a child: the whole group goes.
        let srv = "trap '' TERM; sleep 60 & exec python3 -c \"import signal,socket,time;signal.signal(signal.SIGTERM,signal.SIG_IGN);s=socket.socket();s.bind(('127.0.0.1',$WICTERM_LOCAL_PORT));s.listen();time.sleep(60)\"";
        let spec = ConnSpec { host: "db.internal".into(), port: 5432, via: Via::Script, script: srv.into(), ..Default::default() };
        let (t, port) = open_tunnel(&spec).unwrap().expect("a tunnel");
        assert!(TcpStream::connect(("127.0.0.1", port)).is_ok());
        let pid = t.child.id();
        assert!(OPEN_TUNNELS.lock().unwrap().iter().any(|&(p, _)| p == pid));
        // Its worker thread never drops it: the process ends first. (Only
        // this one is closed: other tests' tunnels are open at the same time.)
        std::mem::forget(t);
        let mine: Vec<(u32, bool)> = {
            let mut open = OPEN_TUNNELS.lock().unwrap();
            let mine = open.iter().copied().filter(|&(p, _)| p == pid).collect();
            open.retain(|&(p, _)| p != pid);
            mine
        };
        close(mine);
        // SIGKILL is not instant: the group goes in a moment.
        let until = Instant::now() + Duration::from_secs(1);
        while unsafe { libc::kill(-(pid as i32), 0) } == 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(unsafe { libc::kill(-(pid as i32), 0) } != 0, "the group is gone");
        assert!(!OPEN_TUNNELS.lock().unwrap().iter().any(|&(p, _)| p == pid));
    }

    #[test]
    fn scripts_are_a_tunnel_or_a_step_before() {
        // Listens on the port it is given: the tunnel.
        let srv = "exec python3 -c \"import socket,time;s=socket.socket();s.bind(('127.0.0.1',$WICTERM_LOCAL_PORT));s.listen();time.sleep(30)\"";
        let spec = ConnSpec { host: "db.internal".into(), port: 5432, via: Via::Script, script: srv.into(), ..Default::default() };
        let (t, port) = open_tunnel(&spec).unwrap().expect("a tunnel");
        assert!(TcpStream::connect(("127.0.0.1", port)).is_ok());
        let pid = t.child.id() as i32;
        drop(t);
        std::thread::sleep(Duration::from_millis(200));
        assert!(unsafe { libc::kill(pid, 0) } != 0, "the script is gone");
        // Ends well: a step before, the host itself.
        let step = ConnSpec { via: Via::Script, script: "test \"$WICTERM_DB_HOST:$WICTERM_DB_PORT\" = db.internal:5432".into(), host: "db.internal".into(), port: 5432, ..Default::default() };
        assert!(open_tunnel(&step).unwrap().is_none());
        let bad = ConnSpec { via: Via::Script, script: "echo nope >&2; exit 3".into(), ..Default::default() };
        let e = open_tunnel(&bad).err().unwrap();
        assert!(e.contains("nope") && e.contains("3"), "{e}");
    }

    #[test]
    fn password_commands_give_password_or_url() {
        let mut s = ConnSpec { password_from: PwFrom::Command, password_command: "echo noise >&2; printf 'x\\npostgres://app:pw@h/appdb\\n'".into(), ..Default::default() };
        assert_eq!(sourced_password(&mut s).unwrap().as_deref(), Some("pw"));
        assert_eq!((s.user.as_str(), s.database.as_str()), ("app", "appdb"));
        let mut s = ConnSpec { password_from: PwFrom::Command, password_command: "echo secret".into(), ..Default::default() };
        assert_eq!(sourced_password(&mut s).unwrap().as_deref(), Some("secret"));
        assert_eq!(s.user, "postgres");
        let mut s = ConnSpec { password_from: PwFrom::Command, password_command: "exit 1".into(), ..Default::default() };
        assert!(sourced_password(&mut s).is_err());
    }

    #[test]
    fn exec_output_is_what_the_command_printed() {
        let raw = "\r\nThe Session Manager plugin was installed successfully. Use the AWS CLI to start a session.\r\n\r\n\r\nStarting session with SessionId: ecs-execute-command-0abc\r\n\x1b[?2004hpostgres://app:p%40ss@db.internal:5432/app\r\n\r\n\r\nExiting session with sessionId: ecs-execute-command-0abc.\r\n\r\n";
        assert_eq!(exec_output(raw).as_deref(), Some("postgres://app:p%40ss@db.internal:5432/app"));
        assert_eq!(exec_output("Starting session with SessionId: x\r\n\r\nExiting session with sessionId: x.\r\n").as_deref(), Some(""));
        assert_eq!(exec_output("An error occurred (AccessDeniedException) when calling the ExecuteCommand operation"), None);
    }

    #[test]
    fn task_values_give_password_user_and_database() {
        let mut s = ConnSpec { kind: Kind::Postgres, ..Default::default() };
        assert_eq!(from_task_value(&mut s, "postgres://app:p%40ss@db.internal:5432/appdb"), "p@ss");
        assert_eq!((s.user.as_str(), s.database.as_str()), ("app", "appdb"));
        let mut s = ConnSpec { kind: Kind::Postgres, user: "postgres".into(), database: "x".into(), ..Default::default() };
        assert_eq!(from_task_value(&mut s, "postgres://app:pw@h/appdb"), "pw");
        assert_eq!((s.user.as_str(), s.database.as_str()), ("app", "x"));
        let mut s = ConnSpec { kind: Kind::Postgres, ..Default::default() };
        assert_eq!(from_task_value(&mut s, "just-a-password"), "just-a-password");
        fill_defaults(&mut s);
        assert_eq!((s.user.as_str(), s.database.as_str()), ("postgres", "postgres"));
        assert!(task_env(&s, "BAD;rm").unwrap_err().contains("not a variable name"));
    }

    #[test]
    fn secrets_give_user_and_password() {
        assert_eq!(secret_fields(r#"{"engine":"postgres","username":"app","password":"p@ss","host":"h"}"#), (Some("app".into()), "p@ss".into()));
        assert_eq!(secret_fields("plain-secret\n"), (None, "plain-secret".into()));
    }

    #[test]
    fn aws_errors_say_what_to_do() {
        let spec = ConnSpec { aws_profile: "staging".into(), ..Default::default() };
        let e = aws_error("Error when retrieving token from sso: Token has expired and refresh failed", &spec);
        assert!(e.contains("aws sso login --profile staging"), "{e}");
        assert!(aws_error("SessionManagerPlugin is not found. Please refer to …", &spec).contains("brew install --cask session-manager-plugin"));
    }

    #[test]
    fn aws_settings_round_trip() {
        let spec = ConnSpec { name: "aurora".into(), host: "db.cluster-x.eu-west-1.rds.amazonaws.com".into(), port: 5432, via: Via::Ecs, ecs_cluster: "app-cluster".into(), ecs_service: "app-web".into(), ecs_container: "web".into(), aws_profile: "staging".into(), ..Default::default() };
        assert!(spec.target().ends_with(" · ecs"));
        let text = toml::to_string(&Store { conns: vec![spec.clone()] }).unwrap();
        let back: Store = toml::from_str(&text).unwrap();
        assert_eq!(back.conns[0], spec);
        assert!(text.contains("via = \"ecs\"") && !text.contains("password_from"), "{text}");
        assert_eq!(back.conns[0].aws_profile, "staging");
    }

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
        assert_eq!((name.as_str(), *kind, *port), ("db", Kind::Postgres, Some(5433)));
        assert_eq!(e.get("POSTGRES_PASSWORD").map(String::as_str), Some("pw"));
        assert_eq!(e.get("POSTGRES_DB").map(String::as_str), Some("api_dev"));
        assert_eq!((s[1].0.as_str(), s[1].1, s[1].2), ("redis", Kind::Redis, None));
        let yml2 = "services:\n  pg:\n    image: postgis/postgis\n    environment:\n      - POSTGRES_DB=geo\n  cache:\n    ports:\n      - 6380:6379\n    image: valkey/valkey:8\n    command: valkey-server --requirepass s3cret\n  app:\n    image: myredis-app\n";
        let s = compose_services(yml2, &HashMap::new());
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].2, s[0].3.get("POSTGRES_DB").map(String::as_str)), (None, Some("geo")));
        assert_eq!((s[1].1, s[1].2, s[1].3.get("REDIS_PASSWORD").map(String::as_str)), (Kind::Redis, Some(6380), Some("s3cret")));
        let r = parse_url("rediss://default:p%40ss@cache.io:6380/2").unwrap();
        assert_eq!((r.kind, r.user.as_str(), r.password.as_deref(), r.host.as_str(), r.port, r.database.as_str(), r.ssl), (Kind::Redis, "default", Some("p@ss"), "cache.io", 6380, "2", Ssl::Require));
        let r = parse_url("redis://secret@localhost").unwrap();
        assert_eq!((r.password.as_deref(), r.port, r.database.as_str(), r.ssl), (Some("secret"), 6379, "0", Ssl::Disable));
    }

    #[test]
    fn opensearch_is_detected() {
        let o = parse_os_url("https://admin:p%40ss@search.internal:9201/logs-*").unwrap();
        assert_eq!((o.kind, o.user.as_str(), o.password.as_deref(), o.host.as_str(), o.port, o.database.as_str(), o.ssl), (Kind::OpenSearch, "admin", Some("p@ss"), "search.internal", 9201, "logs-*", Ssl::Require));
        let o = parse_os_url("http://localhost").unwrap();
        assert_eq!((o.port, o.ssl, o.user.as_str()), (9200, Ssl::Disable, ""));
        assert_eq!(parse_os_url("https://vpc-x.eu-west-1.es.amazonaws.com").unwrap().port, 443);
        assert!(parse_url("http://localhost:9200").is_none());
        assert!(is_os_var("OPENSEARCH_URL") && is_os_var("ELASTICSEARCH_HOSTS") && !is_os_var("API_URL") && !is_os_var("ELASTIC_PASSWORD"));
        let yml = "services:\n  search:\n    image: opensearchproject/opensearch:2.17.0\n    ports:\n      - 9201:9200\n    environment:\n      - discovery.type=single-node\n      - OPENSEARCH_INITIAL_ADMIN_PASSWORD=S3cret!x\n  dash:\n    image: opensearchproject/opensearch-dashboards:2\n  es:\n    image: docker.elastic.co/elasticsearch/elasticsearch:8.15.0\n    environment:\n      xpack.security.enabled: \"false\"\n";
        let s = compose_services(yml, &HashMap::new());
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!((s[0].0.as_str(), s[0].1, s[0].2), ("search", Kind::OpenSearch, Some(9201)));
        assert_eq!(s[0].3.get("OPENSEARCH_INITIAL_ADMIN_PASSWORD").map(String::as_str), Some("S3cret!x"));
        assert_eq!((s[1].0.as_str(), s[1].2, s[1].3.get("xpack.security.enabled").map(String::as_str)), ("es", None, Some("false")));
    }

    /// A compose project whose Redis publishes no port, running:
    /// WICTERM_COMPOSE_TEST=/path/to/project cargo test -- --ignored compose_tunnel
    #[test]
    #[ignore]
    fn compose_tunnel_reaches_an_unpublished_service() {
        let Ok(root) = std::env::var("WICTERM_COMPOSE_TEST") else { return };
        let c = detect(Path::new(&root)).into_iter().find(|c| c.kind == Kind::Redis && c.via == Via::Script).expect("an unpublished redis");
        let (_t, port) = open_script(&c).unwrap().expect("the tunnel listens");
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        std::io::Write::write_all(&mut s, b"PING\r\n").unwrap();
        let mut buf = [0u8; 16];
        let n = std::io::Read::read(&mut s, &mut buf).unwrap();
        assert_eq!(&buf[..n], b"+PONG\r\n");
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
