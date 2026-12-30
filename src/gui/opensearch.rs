//! OpenSearch (and Elasticsearch) for the database view, in the spirit of
//! Kibana: the indices, aliases and data streams on the left; Discover tabs
//! that search an index or a pattern (a Lucene query, a time range, a
//! histogram of the hits over time, the documents in the grid); the mapping
//! in the Structure view; and Dev Tools: `.opensearch` files whose requests
//! (`GET _cat/indices`, `POST logs-*/_search` and a JSON body…) run with ⌘↵.
//!
//! A small HTTP/1.1 client over TCP or TLS (through the tunnel when there is
//! one), with basic auth; the documents travel to the view as the `Grid` the
//! other kinds use, their fields flattened to dotted names.

use super::UserEvent;
use super::db::{self, Column, ConnSpec, DbEvent, Grid, Msg, Obj, Req, Ssl, Structure};
use super::redis::Stream;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use winit::event_loop::EventLoopProxy;

/// Columns a page of documents keeps (the rest are left out of the grid).
const MAX_COLS: usize = 200;
/// The biggest response read.
const MAX_BODY: usize = 64 << 20;
/// `from + size` past this is refused by the server (index.max_result_window).
pub const MAX_WINDOW: usize = 10_000;

// ------------------------------------------------------------------- HTTP

/// An error of the connection itself (not an answer of the server).
pub struct Broken(pub String);

pub struct Client {
    io: Option<BufReader<Stream>>,
    /// Every address of the host ("localhost": ::1 and 127.0.0.1), tried in turn.
    addrs: Vec<SocketAddr>,
    /// The host for TLS and the Host header (the spec's, also through a tunnel).
    host: String,
    port: u16,
    tls: bool,
    auth: Option<String>,
    _tunnel: Option<db::Tunnel>,
    /// The fields of the indices (and patterns) searched, by name.
    fields: HashMap<String, Vec<(String, String)>>,
}

/// An answer: its status and body.
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }

    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// What went wrong, from the server's error object when it sent one.
    pub fn error(&self) -> String {
        if let Some(v) = self.json() {
            let e = &v["error"];
            if e.is_object() {
                let root = e["root_cause"].get(0).filter(|r| r.is_object()).unwrap_or(e);
                let ty = root["type"].as_str().unwrap_or("error");
                let reason = root["reason"].as_str().or(e["reason"].as_str()).unwrap_or("");
                let mut s = format!("{} {ty}: {reason}", self.status);
                // A query that does not parse says why further down.
                if let Some(c) = e["caused_by"]["reason"].as_str().filter(|c| *c != reason) {
                    s.push_str(&format!("\n{c}"));
                }
                return s;
            }
            if let Some(e) = e.as_str() {
                return format!("{}: {e}", self.status);
            }
            if let Some(m) = v["message"].as_str() {
                return format!("{}: {m}", self.status);
            }
        }
        let text = String::from_utf8_lossy(&self.body);
        let text = text.trim();
        let hint = if self.status == 401 { " (check the user and password)" } else { "" };
        if text.is_empty() {
            format!("HTTP {}{hint}", self.status)
        } else {
            format!("HTTP {}{hint}: {}", self.status, text.chars().take(300).collect::<String>())
        }
    }
}

/// Base64 (for basic auth).
fn base64(b: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A path as it goes on the request line: a leading `/`, spaces encoded.
fn norm_path(p: &str) -> String {
    let p = p.trim();
    let p = if p.starts_with('/') { p.to_string() } else { format!("/{p}") };
    p.replace(' ', "%20")
}

/// Read one answer (its head, then a body by length, by chunks or to the end).
/// The flag says whether the connection can be used again; the error's,
/// whether nothing came (a kept connection the server had closed).
fn read_response(io: &mut impl BufRead, head_only: bool) -> Result<(Response, bool), (Broken, bool)> {
    let broken = |e: std::io::Error| (Broken(e.to_string()), false);
    let mut line = String::new();
    let mut first = true;
    loop {
        line.clear();
        let n = io.read_line(&mut line).map_err(|e| (Broken(e.to_string()), first))?;
        if n == 0 {
            return Err((Broken("the server closed the connection".into()), first));
        }
        first = false;
        let status: u16 = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| (Broken(format!("not an HTTP answer: {}", line.trim())), false))?;
        let (mut len, mut chunked, mut keep) = (None::<usize>, false, !line.starts_with("HTTP/1.0"));
        loop {
            line.clear();
            if io.read_line(&mut line).map_err(broken)? == 0 {
                return Err((Broken("the answer ended early".into()), false));
            }
            let l = line.trim_end();
            if l.is_empty() {
                break;
            }
            if let Some((k, v)) = l.split_once(':') {
                let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase());
                match k.as_str() {
                    "content-length" => len = v.parse().ok(),
                    "transfer-encoding" => chunked = v.contains("chunked"),
                    "connection" => keep = !v.contains("close"),
                    _ => {}
                }
            }
        }
        if (100..200).contains(&status) {
            continue;
        }
        let mut body = Vec::new();
        if head_only || status == 204 || status == 304 {
        } else if chunked {
            loop {
                line.clear();
                io.read_line(&mut line).map_err(broken)?;
                let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or("").trim(), 16).map_err(|_| (Broken("bad chunk".into()), false))?;
                if size == 0 {
                    // Trailers, up to the blank line.
                    loop {
                        line.clear();
                        if io.read_line(&mut line).map_err(broken)? == 0 || line.trim_end().is_empty() {
                            break;
                        }
                    }
                    break;
                }
                if body.len() + size > MAX_BODY {
                    return Err((Broken(format!("the answer is bigger than {} MB", MAX_BODY >> 20)), false));
                }
                let at = body.len();
                body.resize(at + size, 0);
                io.read_exact(&mut body[at..]).map_err(broken)?;
                let mut crlf = [0u8; 2];
                io.read_exact(&mut crlf).map_err(broken)?;
            }
        } else if let Some(n) = len {
            if n > MAX_BODY {
                return Err((Broken(format!("the answer is bigger than {} MB", MAX_BODY >> 20)), false));
            }
            body.resize(n, 0);
            io.read_exact(&mut body).map_err(broken)?;
        } else {
            io.take(MAX_BODY as u64).read_to_end(&mut body).map_err(broken)?;
            keep = false;
        }
        return Ok((Response { status, body }, keep));
    }
}

impl Client {
    pub fn connect(spec: &ConnSpec, password: Option<&str>) -> Result<(Client, Value), String> {
        let (tunnel, host, port) = match db::open_tunnel(spec)? {
            None => (None, spec.host.clone(), spec.port),
            Some((t, p)) => (Some(t), "127.0.0.1".to_string(), p),
        };
        let addrs = db::resolve(&host, port)?;
        let auth = (!spec.user.trim().is_empty()).then(|| format!("Basic {}", base64(format!("{}:{}", spec.user.trim(), password.unwrap_or("")).as_bytes())));
        let mut c = Client { io: None, addrs, host: spec.host.clone(), port: spec.port, tls: spec.ssl != Ssl::Disable, auth, _tunnel: tunnel, fields: HashMap::new() };
        let first = c.request("GET", "/", None);
        let r = match first {
            Ok(r) => r,
            // Prefer: HTTPS when it answers, else plain HTTP.
            Err(Broken(e)) if spec.ssl == Ssl::Prefer => {
                c.tls = false;
                c.io = None;
                c.request("GET", "/", None).map_err(|Broken(e2)| format!("https: {e}\nhttp: {e2}"))?
            }
            Err(Broken(e)) => return Err(e),
        };
        if r.status == 401 || (r.status == 403 && c.auth.is_none()) {
            return Err(r.error());
        }
        Ok((c, r.json().unwrap_or(Value::Null)))
    }

    fn open(&self) -> Result<BufReader<Stream>, String> {
        let tcp = db::tcp_connect(&self.addrs, &self.host, self.port, Duration::from_secs(10))?;
        let _ = tcp.set_nodelay(true);
        let _ = tcp.set_read_timeout(Some(Duration::from_secs(120)));
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(30)));
        let stream = if self.tls {
            let c = native_tls::TlsConnector::builder()
                .danger_accept_invalid_certs(true)
                .danger_accept_invalid_hostnames(true)
                .build()
                .map_err(|e| e.to_string())?;
            Stream::Tls(Box::new(c.connect(&self.host, tcp).map_err(|e| format!("tls: {e}"))?))
        } else {
            Stream::Plain(tcp)
        };
        Ok(BufReader::with_capacity(64 * 1024, stream))
    }

    /// One request (JSON body unless it is a bulk one), on the kept
    /// connection, or on a new one when the server had closed it.
    pub fn request(&mut self, method: &str, path: &str, body: Option<&str>) -> Result<Response, Broken> {
        let path = norm_path(path);
        let ndjson = path.contains("_bulk") || path.contains("_msearch");
        let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nUser-Agent: wicterm\r\nAccept: application/json\r\n", self.host, self.port);
        if let Some(a) = &self.auth {
            head.push_str(&format!("Authorization: {a}\r\n"));
        }
        let mut payload = body.unwrap_or("").to_string();
        if body.is_some() {
            if ndjson && !payload.ends_with('\n') {
                payload.push('\n');
            }
            head.push_str(&format!("Content-Type: application/{}\r\n", if ndjson { "x-ndjson" } else { "json" }));
        }
        if body.is_some() || matches!(method, "POST" | "PUT" | "PATCH") {
            head.push_str(&format!("Content-Length: {}\r\n", payload.len()));
        }
        head.push_str("\r\n");
        let mut buf = head.into_bytes();
        buf.extend_from_slice(payload.as_bytes());
        for attempt in 0..2 {
            let fresh = self.io.is_none();
            if fresh {
                self.io = Some(self.open().map_err(Broken)?);
            }
            let io = self.io.as_mut().expect("connection");
            let sent = io.get_mut().write_all(&buf).and_then(|_| io.get_mut().flush());
            let res = match sent {
                Ok(()) => read_response(io, method == "HEAD"),
                Err(e) => Err((Broken(e.to_string()), true)),
            };
            match res {
                Ok((r, keep)) => {
                    if !keep {
                        self.io = None;
                    }
                    return Ok(r);
                }
                Err((e, retry)) => {
                    self.io = None;
                    if fresh || !retry || attempt == 1 {
                        return Err(e);
                    }
                }
            }
        }
        Err(Broken("no answer".into()))
    }

    /// A JSON request: the answer's JSON, or the server's error.
    fn json(&mut self, method: &str, path: &str, body: Option<&Value>) -> Result<Result<Value, String>, Broken> {
        let text = body.map(|b| b.to_string());
        let r = self.request(method, path, text.as_deref())?;
        if !r.ok() {
            return Ok(Err(r.error()));
        }
        Ok(r.json().ok_or_else(|| format!("{method} {path}: the answer is not JSON")))
    }

    /// The fields of an index (or pattern, or alias), from its mapping.
    fn fields_of(&mut self, index: &str) -> Result<Result<Vec<(String, String)>, String>, Broken> {
        if let Some(f) = self.fields.get(index) {
            return Ok(Ok(f.clone()));
        }
        let m = match self.json("GET", &format!("/{index}/_mapping"), None)? {
            Ok(m) => m,
            Err(e) => return Ok(Err(e)),
        };
        let f = mapping_fields(&m);
        self.fields.insert(index.to_string(), f.clone());
        Ok(Ok(f))
    }
}

/// "OpenSearch 2.11.0", "Elasticsearch 8.12.1".
pub fn version(root: &Value) -> String {
    let v = &root["version"];
    let name = if v["distribution"].as_str() == Some("opensearch") { "OpenSearch" } else if v.is_object() { "Elasticsearch" } else { "OpenSearch" };
    match v["number"].as_str() {
        Some(n) => format!("{name} {n}"),
        None => name.to_string(),
    }
}

// ---------------------------------------------------------------- mapping

/// Every field of a `_mapping` answer (of one index or many): dotted name and
/// type, multi-fields (`name.keyword`) included, sorted by name.
pub fn mapping_fields(m: &Value) -> Vec<(String, String)> {
    fn walk(prefix: &str, props: &serde_json::Map<String, Value>, out: &mut Vec<(String, String)>) {
        for (k, v) in props {
            let name = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
            if let Some(p) = v["properties"].as_object() {
                if v["type"].as_str() == Some("nested") {
                    out.push((name.clone(), "nested".into()));
                }
                walk(&name, p, out);
                continue;
            }
            out.push((name.clone(), v["type"].as_str().unwrap_or("object").to_string()));
            if let Some(f) = v["fields"].as_object() {
                for (sk, sv) in f {
                    out.push((format!("{name}.{sk}"), sv["type"].as_str().unwrap_or("object").to_string()));
                }
            }
        }
    }
    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(indices) = m.as_object() {
        for ix in indices.values() {
            let mut mp = &ix["mappings"];
            // Before 7: one level more, the type's ("_doc").
            if mp["properties"].is_null() {
                if let Some((_, inner)) = mp.as_object().and_then(|o| o.iter().find(|(_, v)| v["properties"].is_object())) {
                    mp = inner;
                }
            }
            let mut f = Vec::new();
            if let Some(p) = mp["properties"].as_object() {
                walk("", p, &mut f);
            }
            for (n, t) in f {
                if !out.iter().any(|(o, _)| *o == n) {
                    out.push((n, t));
                }
            }
        }
    }
    out.sort();
    out
}

fn is_date(ty: &str) -> bool {
    matches!(ty, "date" | "date_nanos")
}

/// The field the time range and the histogram use: the usual names first,
/// else the first date field.
pub fn time_field(fields: &[(String, String)]) -> Option<String> {
    let dates: Vec<&String> = fields.iter().filter(|(_, t)| is_date(t)).map(|(n, _)| n).collect();
    for want in ["@timestamp", "timestamp", "time", "date", "created_at", "createdAt", "ts", "datetime"] {
        if let Some(n) = dates.iter().find(|n| n.as_str() == want) {
            return Some((*n).clone());
        }
    }
    dates.first().map(|n| (*n).clone())
}

// --------------------------------------------------------------- Discover

/// The time range of a Discover tab.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Range {
    #[default]
    All,
    /// The last so many ms, up to now.
    Last(i64),
    /// From, to (ms since the epoch).
    Between(i64, i64),
}

/// What a Discover tab asks for.
#[derive(Clone, Debug, Default)]
pub struct Query {
    pub index: String,
    /// Lucene syntax (`status:500 AND service:api`); empty: everything.
    pub q: String,
    pub range: Range,
    /// A column and whether it goes down.
    pub sort: Option<(String, bool)>,
    pub from: usize,
    pub size: usize,
}

/// What a search found besides its documents.
#[derive(Clone, Debug, Default)]
pub struct Meta {
    pub total: i64,
    /// False: at least `total`.
    pub exact: bool,
    pub time_field: Option<String>,
    /// The histogram: (start, documents) per bucket, `interval` ms each.
    pub buckets: Vec<(i64, i64)>,
    pub interval: i64,
    /// The range the histogram covers.
    pub bounds: Option<(i64, i64)>,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// A histogram interval that cuts `span` ms into at most ~80 buckets.
pub fn interval(span: i64) -> i64 {
    const S: i64 = 1000;
    const M: i64 = 60 * S;
    const H: i64 = 60 * M;
    const D: i64 = 24 * H;
    let steps = [S, 2 * S, 5 * S, 10 * S, 30 * S, M, 2 * M, 5 * M, 10 * M, 30 * M, H, 3 * H, 6 * H, 12 * H, D, 2 * D, 7 * D, 14 * D, 30 * D, 90 * D, 365 * D];
    *steps.iter().find(|s| span / **s <= 80).unwrap_or(&steps[steps.len() - 1])
}

/// "30s", "5m", "3h", "7d": a `fixed_interval`.
pub fn fixed(ms: i64) -> String {
    match ms {
        m if m % 86_400_000 == 0 => format!("{}d", m / 86_400_000),
        m if m % 3_600_000 == 0 => format!("{}h", m / 3_600_000),
        m if m % 60_000 == 0 => format!("{}m", m / 60_000),
        m => format!("{}s", (m / 1000).max(1)),
    }
}

/// A time in the local zone, as precise as `step` needs.
pub fn time_text(ms: i64, step: i64) -> String {
    let t = ms.div_euclid(1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    let (y, mo, d, h, mi, s) = (tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec);
    if step >= 86_400_000 {
        format!("{y}-{mo:02}-{d:02}")
    } else if step >= 60_000 {
        format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02}")
    } else {
        format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
    }
}

/// A JSON value's leaves as (dotted name, text): objects go down, arrays
/// stay whole (as JSON), strings as they are.
fn flatten(prefix: &str, v: &Value, out: &mut Vec<(String, Option<String>)>) {
    match v {
        Value::Object(o) if !o.is_empty() => {
            for (k, x) in o {
                let name = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                flatten(&name, x, out);
            }
        }
        _ if prefix.is_empty() => {}
        Value::Null => out.push((prefix.to_string(), None)),
        Value::String(s) => out.push((prefix.to_string(), Some(s.clone()))),
        v => out.push((prefix.to_string(), Some(v.to_string()))),
    }
}

/// Search hits as a grid: the time field first, then the fields in the
/// order they first appear, then `_id` and `_index`.
pub fn docs_grid(hits: &[Value], time_field: Option<&str>) -> Grid {
    let mut cols: Vec<String> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut docs: Vec<HashMap<String, Option<String>>> = Vec::with_capacity(hits.len());
    if let Some(tf) = time_field {
        seen.insert(tf.to_string(), 0);
        cols.push(tf.to_string());
    }
    let mut more = false;
    for h in hits {
        let mut leaves = Vec::new();
        let src = if h["_source"].is_object() { &h["_source"] } else { &h["fields"] };
        flatten("", src, &mut leaves);
        let mut doc = HashMap::new();
        for (k, v) in leaves {
            if !seen.contains_key(&k) {
                if cols.len() >= MAX_COLS {
                    more = true;
                    continue;
                }
                seen.insert(k.clone(), cols.len());
                cols.push(k.clone());
            }
            doc.insert(k, v);
        }
        for meta in ["_id", "_index"] {
            if let Some(s) = h[meta].as_str() {
                doc.insert(meta.to_string(), Some(s.to_string()));
            }
        }
        docs.push(doc);
    }
    // A time field none of the documents has is no column.
    if let Some(tf) = time_field {
        if !docs.iter().any(|d| d.contains_key(tf)) {
            cols.remove(0);
        }
    }
    cols.push("_id".into());
    cols.push("_index".into());
    let rows = docs.iter().map(|d| cols.iter().map(|c| d.get(c).cloned().flatten()).collect()).collect();
    Grid { cols, rows, tag: if more { format!("first {MAX_COLS} fields") } else { String::new() }, truncated: false }
}

/// `hits.total`: a number (before 7) or {value, relation}.
fn total_of(v: &Value) -> (i64, bool) {
    let t = &v["hits"]["total"];
    match t.as_i64() {
        Some(n) => (n, true),
        None => (t["value"].as_i64().unwrap_or(0), t["relation"].as_str() != Some("gte")),
    }
}

/// The query part of a Discover search: the text (Lucene syntax) and the range.
fn query_clause(q: &str, tf: Option<&str>, bounds: Option<(i64, i64)>) -> Value {
    let text = if q.trim().is_empty() {
        json!({ "match_all": {} })
    } else {
        json!({ "query_string": { "query": q.trim(), "analyze_wildcard": true, "lenient": true } })
    };
    match (tf, bounds) {
        (Some(tf), Some((a, b))) => json!({ "bool": { "must": [text], "filter": [{ "range": { tf: { "gte": a, "lte": b, "format": "epoch_millis" } } }] } }),
        _ => text,
    }
}

/// The body of a Discover search: documents in `filter` (the whole time
/// when None), and the histogram over `hist`.
pub fn search_body(q: &Query, fields: &[(String, String)], tf: Option<&str>, filter: Option<(i64, i64)>, hist: Option<(i64, i64)>, interval: i64) -> Value {
    let ty = |f: &str| fields.iter().find(|(n, _)| n == f).map(|(_, t)| t.as_str());
    let mut body = json!({
        "from": q.from,
        "size": q.size,
        "track_total_hits": true,
        "query": query_clause(&q.q, tf, filter),
    });
    let sort = match &q.sort {
        Some((f, desc)) => {
            // A text field sorts by its keyword.
            let kw = format!("{f}.keyword");
            let field = if ty(f) == Some("text") && ty(&kw).is_some() { kw } else { f.clone() };
            let mut s = json!({ "order": if *desc { "desc" } else { "asc" } });
            if let Some(t) = ty(&field).filter(|t| !matches!(*t, "text" | "object" | "nested")) {
                s["unmapped_type"] = json!(t);
            }
            Some(json!([{ field: s }]))
        }
        None => tf.map(|tf| json!([{ tf: { "order": "desc", "unmapped_type": "date" } }])),
    };
    if let Some(s) = sort {
        body["sort"] = s;
    }
    if let (Some(tf), Some((a, b))) = (tf, hist) {
        body["aggs"] = json!({ "h": { "date_histogram": {
            "field": tf, "fixed_interval": fixed(interval), "min_doc_count": 0,
            "extended_bounds": { "min": a, "max": b }, "format": "epoch_millis"
        } } });
    }
    body
}

/// A Discover search: the page of documents, and the total and histogram.
fn search(c: &mut Client, q: &Query) -> Result<Result<(Grid, Meta), String>, Broken> {
    let fields = match c.fields_of(&q.index)? {
        Ok(f) => f,
        Err(e) => return Ok(Err(e)),
    };
    let tf = time_field(&fields);
    let bounds = match (q.range, &tf) {
        (_, None) => None,
        (Range::Last(d), _) => Some((now_ms() - d, now_ms())),
        (Range::Between(a, b), _) => Some((a, b)),
        (Range::All, Some(tf)) => {
            // The span of the matching documents, for the histogram.
            let body = json!({ "size": 0, "track_total_hits": false, "query": query_clause(&q.q, None, None), "aggs": { "lo": { "min": { "field": tf } }, "hi": { "max": { "field": tf } } } });
            match c.json("POST", &format!("/{}/_search", q.index), Some(&body))? {
                Ok(r) => match (r["aggregations"]["lo"]["value"].as_f64(), r["aggregations"]["hi"]["value"].as_f64()) {
                    (Some(a), Some(b)) => Some((a as i64, (b as i64).max(a as i64 + 1000))),
                    _ => None,
                },
                Err(e) => return Ok(Err(e)),
            }
        }
    };
    let iv = bounds.map(|(a, b)| interval(b - a)).unwrap_or(0);
    // "All" filters nothing: the bounds only shape the histogram.
    let filter = if q.range == Range::All { None } else { bounds };
    let body = search_body(q, &fields, tf.as_deref(), filter, bounds, iv);
    let r = match c.json("POST", &format!("/{}/_search", q.index), Some(&body))? {
        Ok(r) => r,
        Err(e) => return Ok(Err(e)),
    };
    let hits = r["hits"]["hits"].as_array().cloned().unwrap_or_default();
    let mut grid = docs_grid(&hits, tf.as_deref());
    let (total, exact) = total_of(&r);
    grid.truncated = (q.from + hits.len()) < total as usize;
    let buckets = r["aggregations"]["h"]["buckets"]
        .as_array()
        .map(|b| b.iter().filter_map(|x| Some((x["key"].as_i64().or_else(|| x["key"].as_f64().map(|f| f as i64))?, x["doc_count"].as_i64().unwrap_or(0)))).collect())
        .unwrap_or_default();
    Ok(Ok((grid, Meta { total, exact, time_field: tf, buckets, interval: iv, bounds })))
}

// ---------------------------------------------------------------- indices

/// The indices, aliases and data streams, as the sidebar's objects: kind 'i'
/// (schema: its health), 'a' and 's'; rows: documents.
fn objects(c: &mut Client) -> Result<Result<Vec<Obj>, String>, Broken> {
    let ix = match c.json("GET", "/_cat/indices?format=json&h=index,health,status,docs.count&s=index&expand_wildcards=all", None)? {
        Ok(v) => v,
        Err(e) => return Ok(Err(e)),
    };
    let mut out = Vec::new();
    // Data streams (OpenSearch 1+, Elasticsearch 7.9+): none when not there.
    if let Ok(Ok(ds)) = c.json("GET", "/_data_stream", None) {
        for d in ds["data_streams"].as_array().into_iter().flatten() {
            if let Some(n) = d["name"].as_str() {
                out.push(Obj { schema: d["status"].as_str().unwrap_or("").to_lowercase(), name: n.to_string(), kind: 's', rows: -1 });
            }
        }
    }
    if let Ok(Ok(al)) = c.json("GET", "/_cat/aliases?format=json&h=alias&s=alias", None) {
        let mut seen = Vec::new();
        for a in al.as_array().into_iter().flatten() {
            if let Some(n) = a["alias"].as_str().filter(|n| !seen.contains(n)) {
                seen.push(n);
                out.push(Obj { schema: String::new(), name: n.to_string(), kind: 'a', rows: -1 });
            }
        }
    }
    for i in ix.as_array().into_iter().flatten() {
        let Some(n) = i["index"].as_str() else { continue };
        let health = if i["status"].as_str() == Some("close") { "closed" } else { i["health"].as_str().unwrap_or("") };
        let rows = i["docs.count"].as_str().and_then(|d| d.parse().ok()).unwrap_or(0);
        out.push(Obj { schema: health.to_string(), name: n.to_string(), kind: 'i', rows });
    }
    Ok(Ok(out))
}

fn bytes_text(n: i64) -> String {
    let f = n as f64;
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", f / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MB", f / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.1} kB", f / 1024.0),
        n => format!("{n} B"),
    }
}

/// An index (or pattern, alias, data stream) for the Structure view: its
/// fields, its indices (name, health · shards, size, documents) and aliases.
fn structure(c: &mut Client, index: &str) -> Result<Result<Structure, String>, Broken> {
    let fields = match c.fields_of(index)? {
        Ok(f) => f,
        Err(e) => return Ok(Err(e)),
    };
    let mut s = Structure { kind: "index".into(), ..Default::default() };
    let tf = time_field(&fields);
    s.columns = fields
        .into_iter()
        .map(|(name, ty)| Column { default: if Some(&name) == tf.as_ref() { "time field".into() } else { String::new() }, name, ty, nullable: true, identity: false })
        .collect();
    let (mut docs, mut bytes) = (0i64, 0i64);
    if let Ok(cat) = c.json("GET", &format!("/_cat/indices/{index}?format=json&bytes=b&h=index,health,status,pri,rep,docs.count,store.size&s=index&expand_wildcards=all"), None)? {
        for i in cat.as_array().into_iter().flatten() {
            let get = |k: &str| i[k].as_str().unwrap_or("").to_string();
            let d: i64 = get("docs.count").parse().unwrap_or(0);
            let b: i64 = get("store.size").parse().unwrap_or(0);
            docs += d;
            bytes += b;
            let health = if get("status") == "close" { "closed".to_string() } else { get("health") };
            s.indexes.push((get("index"), format!("{health} · {} pri · {} rep", get("pri"), get("rep")), bytes_text(b), d.to_string()));
        }
    }
    if let Ok(al) = c.json("GET", &format!("/{index}/_alias"), None)? {
        for (ix, v) in al.as_object().into_iter().flatten() {
            for a in v["aliases"].as_object().into_iter().flatten().map(|(a, _)| a) {
                s.fks.push((a.clone(), ix.clone()));
            }
        }
        s.fks.sort();
    }
    s.size = (docs, bytes_text(bytes), String::new());
    Ok(Ok(s))
}

// -------------------------------------------------------------- Dev Tools

/// A request of a `.opensearch` file.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: Option<String>,
}

impl Request {
    pub fn line(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

const METHODS: [&str; 6] = ["GET", "POST", "PUT", "DELETE", "HEAD", "PATCH"];

/// The method and path of a line that starts a request.
fn request_line(l: &str) -> Option<(String, String)> {
    let mut w = l.split_whitespace();
    let m = w.next()?.to_ascii_uppercase();
    if !METHODS.contains(&m.as_str()) {
        return None;
    }
    let path = w.next().unwrap_or("/").to_string();
    Some((m, path))
}

/// Whether a line of a `.opensearch` file starts a request.
pub fn starts_request(l: &str) -> bool {
    request_line(l.trim()).is_some() && !l.starts_with([' ', '\t'])
}

/// The requests of a piece of a `.opensearch` file, in the syntax of Kibana's
/// Dev Tools: a method and a path, then the body (JSON, or one per line for
/// `_bulk`) up to the next request. `#` and `//` lines are comments.
pub fn requests(text: &str) -> Result<Vec<Request>, String> {
    let mut out: Vec<Request> = Vec::new();
    let mut body: Vec<&str> = Vec::new();
    let flush = |out: &mut Vec<Request>, body: &mut Vec<&str>| {
        if let Some(r) = out.last_mut() {
            let b = body.join("\n");
            r.body = (!b.trim().is_empty()).then(|| b.trim().to_string());
        }
        body.clear();
    };
    for (n, l) in text.lines().enumerate() {
        let t = l.trim();
        if t.starts_with('#') || t.starts_with("//") {
            continue;
        }
        if let Some((method, path)) = starts_request(l).then(|| request_line(t)).flatten() {
            flush(&mut out, &mut body);
            out.push(Request { method, path, body: None });
            continue;
        }
        if out.is_empty() {
            if !t.is_empty() {
                return Err(format!("line {}: a request starts with its method: GET, POST, PUT, DELETE…", n + 1));
            }
            continue;
        }
        body.push(l);
    }
    flush(&mut out, &mut body);
    Ok(out)
}

/// Requests a read-only connection may send: GET and HEAD, and the POSTs
/// that only read (searches, counts, SQL…).
pub fn is_read(method: &str, path: &str) -> bool {
    match method {
        "GET" | "HEAD" => true,
        "POST" => {
            let p = path.split('?').next().unwrap_or("");
            let read = ["_search", "_msearch", "_count", "_mget", "_explain", "_validate", "_field_caps", "_analyze", "_termvectors", "_mtermvectors", "_sql", "_ppl", "_render", "_rank_eval"];
            p.split('/').any(|seg| read.contains(&seg)) && !p.split('/').any(|seg| matches!(seg, "_delete_by_query" | "_update_by_query" | "_reindex"))
        }
        _ => false,
    }
}

/// `_cat` answers as JSON (so they come as a grid).
fn cat_json(path: &str) -> String {
    if !path.trim_start_matches('/').starts_with("_cat") || path.contains("format=") {
        return path.to_string();
    }
    let (base, query) = path.split_once('?').unwrap_or((path, ""));
    // `v` is the text table's header.
    let mut params: Vec<&str> = query.split('&').filter(|p| !p.is_empty() && *p != "v").collect();
    params.push("format=json");
    format!("{base}?{}", params.join("&"))
}

/// A JSON value's leaves, one row each: (path, value); arrays by index.
fn leaves(prefix: &str, v: &Value, out: &mut Vec<Vec<Option<String>>>) {
    if out.len() > db::MAX_ROWS {
        return;
    }
    match v {
        Value::Object(o) if !o.is_empty() => {
            for (k, x) in o {
                leaves(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, x, out);
            }
        }
        Value::Array(a) if !a.is_empty() && a.iter().any(|x| x.is_object() || x.is_array()) => {
            for (i, x) in a.iter().enumerate() {
                leaves(&format!("{prefix}[{i}]"), x, out);
            }
        }
        Value::Null => out.push(vec![Some(prefix.to_string()), None]),
        Value::String(s) => out.push(vec![Some(prefix.to_string()), Some(s.clone())]),
        v => out.push(vec![Some(prefix.to_string()), Some(v.to_string())]),
    }
}

/// An answer of the console as a grid: documents for searches, rows for
/// SQL and `_cat`, else every value of the JSON with its path.
pub fn response_grid(req: &Request, r: &Response) -> Result<Grid, String> {
    let head = fit(&req.line(), 60);
    if !r.ok() {
        return Err(format!("{head}: {}", r.error()));
    }
    let Some(v) = r.json() else {
        // Text (`_cat` with format=txt, HEAD…): a line per row.
        let text = String::from_utf8_lossy(&r.body).into_owned();
        let rows: Vec<Vec<Option<String>>> = text.lines().take(db::MAX_ROWS).map(|l| vec![Some(l.to_string())]).collect();
        let tag = if rows.is_empty() { format!("{head} · {}", r.status) } else { format!("{head} · {} lines", rows.len()) };
        return Ok(Grid { cols: vec!["response".into()], truncated: text.lines().count() > db::MAX_ROWS, rows, tag });
    };
    let mut g = if let Some(hits) = v["hits"]["hits"].as_array().filter(|h| !h.is_empty()) {
        let mut g = docs_grid(&hits[..hits.len().min(db::MAX_ROWS)], None);
        let (total, exact) = total_of(&v);
        g.tag = format!("{head} · {}{} hits · {} ms", if exact { "" } else { "≥" }, total, v["took"].as_i64().unwrap_or(0));
        g
    } else if let (Some(schema), Some(rows)) = (v["schema"].as_array(), v["datarows"].as_array()) {
        // SQL (_plugins/_sql): columns and rows.
        let cols = schema.iter().map(|c| c["alias"].as_str().or(c["name"].as_str()).unwrap_or("?").to_string()).collect();
        let rows: Vec<Vec<Option<String>>> = rows
            .iter()
            .take(db::MAX_ROWS)
            .map(|row| {
                row.as_array()
                    .map(|a| a.iter().map(|x| match x {
                        Value::Null => None,
                        Value::String(s) => Some(s.clone()),
                        x => Some(x.to_string()),
                    }).collect())
                    .unwrap_or_default()
            })
            .collect();
        Grid { cols, tag: format!("{head} · {} rows", rows.len()), truncated: v["datarows"].as_array().map(|a| a.len()).unwrap_or(0) > db::MAX_ROWS, rows }
    } else if let Some(items) = v.as_array().filter(|a| !a.is_empty() && a.iter().all(|x| x.is_object())) {
        // `_cat`, and other lists of objects.
        let mut cols: Vec<String> = Vec::new();
        let mut docs = Vec::new();
        for it in items.iter().take(db::MAX_ROWS) {
            let mut l = Vec::new();
            flatten("", it, &mut l);
            for (k, _) in &l {
                if !cols.contains(k) {
                    cols.push(k.clone());
                }
            }
            docs.push(l.into_iter().collect::<HashMap<_, _>>());
        }
        let rows = docs.iter().map(|d| cols.iter().map(|c| d.get(c).cloned().flatten()).collect()).collect();
        Grid { cols, rows, tag: format!("{head} · {} rows", items.len()), truncated: items.len() > db::MAX_ROWS }
    } else {
        // Anything else (an aggregation, the cluster's health…): its values.
        let src = if v["aggregations"].is_object() { &v["aggregations"] } else { &v };
        let mut rows = Vec::new();
        leaves("", src, &mut rows);
        let truncated = rows.len() > db::MAX_ROWS;
        rows.truncate(db::MAX_ROWS);
        let tag = match &v["hits"]["total"] {
            t if !t.is_null() => {
                let (total, exact) = total_of(&v);
                format!("{head} · {}{total} hits · {} ms", if exact { "" } else { "≥" }, v["took"].as_i64().unwrap_or(0))
            }
            _ => format!("{head} · {}", r.status),
        };
        if rows.is_empty() {
            rows.push(vec![Some("(answer)".into()), Some(v.to_string())]);
        }
        Grid { cols: vec!["field".into(), "value".into()], rows, tag, truncated }
    };
    if g.tag.is_empty() {
        g.tag = format!("{head} · {}", r.status);
    }
    Ok(g)
}

fn fit(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n - 1).collect();
    out.push('…');
    out
}

/// Run the requests of a piece of a `.opensearch` file.
fn run(c: &mut Client, text: &str, readonly: bool) -> Result<Vec<Grid>, String> {
    let reqs = requests(text)?;
    if reqs.is_empty() {
        return Err("no request: a line like GET _cat/indices starts one".into());
    }
    let mut out = Vec::new();
    for req in reqs {
        if readonly && !is_read(&req.method, &req.path) {
            return Err(format!("{}: the connection is read-only", req.line()));
        }
        let path = cat_json(&req.path);
        let r = c.request(&req.method, &path, req.body.as_deref()).map_err(|Broken(e)| format!("{}: {e}", req.line()))?;
        // An index created, deleted or remapped: its fields again.
        if !is_read(&req.method, &req.path) {
            c.fields.clear();
        }
        out.push(response_grid(&req, &r)?);
    }
    Ok(out)
}

// ----------------------------------------------------------------- worker

pub fn work(id: u64, spec: ConnSpec, password: Option<String>, rx: Receiver<Req>, proxy: EventLoopProxy<UserEvent>) {
    let send = |msg: Msg| proxy.send_event(UserEvent::Db(DbEvent { conn: id, msg })).is_ok();
    let (mut c, root) = match Client::connect(&spec, password.as_deref()) {
        Ok(x) => x,
        Err(e) => {
            send(Msg::Failed(e));
            return;
        }
    };
    let mut version = version(&root);
    if let Some(n) = root["cluster_name"].as_str() {
        version.push_str(&format!(" · {n}"));
    }
    if !send(Msg::Connected { version }) {
        return;
    }
    // Errors of the network are the request's: the next one connects again.
    let net = |e: Broken| e.0;
    while let Ok(req) = rx.recv() {
        let t0 = Instant::now();
        let ok = match req {
            Req::Objects => send(Msg::Objects(objects(&mut c).map_err(net).and_then(|r| r))),
            Req::Structure { tab, name, .. } => send(Msg::Structure { tab, res: structure(&mut c, &name).map_err(net).and_then(|r| r) }),
            Req::OsSearch { tab, q } => {
                let res = search(&mut c, &q).map_err(net).and_then(|r| r);
                send(Msg::OsHits { tab, res, ms: t0.elapsed().as_millis() })
            }
            Req::OsRun { tab, text } => {
                let res = run(&mut c, &text, spec.readonly);
                send(Msg::Run { tab, res, ms: t0.elapsed().as_millis() })
            }
            Req::OsForget => {
                c.fields.clear();
                true
            }
            _ => true,
        };
        if !ok {
            return;
        }
    }
}

/// "Test" in the connection form.
pub fn test(spec: &ConnSpec, password: Option<&str>) -> Result<String, String> {
    let t0 = Instant::now();
    let (_, root) = Client::connect(spec, password)?;
    Ok(format!("{} · {} ms", version(&root), t0.elapsed().as_millis()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_answers() {
        let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\ncontent-type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\nHTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
        let mut r = std::io::Cursor::new(raw.to_vec());
        let (a, keep) = read_response(&mut r, false).ok().unwrap();
        assert_eq!((a.status, a.body.as_slice(), keep), (200, b"{\"a\":1}".as_slice(), true));
        let (b, keep) = read_response(&mut r, false).ok().unwrap();
        assert_eq!((b.status, b.body.as_slice(), keep), (404, b"{}".as_slice(), false));
        // Nothing more: the server closed it, the request can go again.
        assert!(matches!(read_response(&mut r, false), Err((_, true))));
        assert_eq!(base64(b"admin:admin"), "YWRtaW46YWRtaW4=");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(norm_path("_cat/indices"), "/_cat/indices");
    }

    #[test]
    fn errors_say_why() {
        let r = Response { status: 400, body: br#"{"error":{"root_cause":[{"type":"query_shard_exception","reason":"Failed to parse query [a:]"}],"type":"search_phase_execution_exception","reason":"all shards failed"},"status":400}"#.to_vec() };
        assert_eq!(r.error(), "400 query_shard_exception: Failed to parse query [a:]");
        let r = Response { status: 401, body: b"Unauthorized".to_vec() };
        assert!(r.error().contains("check the user"));
    }

    #[test]
    fn mappings_give_fields_and_time() {
        let m: Value = serde_json::from_str(r#"{
            "logs-1": {"mappings": {"properties": {
                "@timestamp": {"type": "date"},
                "message": {"type": "text", "fields": {"keyword": {"type": "keyword"}}},
                "http": {"properties": {"status": {"type": "long"}}}
            }}},
            "old": {"mappings": {"_doc": {"properties": {"created": {"type": "date"}, "message": {"type": "keyword"}}}}}
        }"#).unwrap();
        let f = mapping_fields(&m);
        let names: Vec<&str> = f.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["@timestamp", "created", "http.status", "message", "message.keyword"]);
        assert_eq!(f.iter().find(|x| x.0 == "message").unwrap().1, "text");
        assert_eq!(time_field(&f).as_deref(), Some("@timestamp"));
        assert_eq!(time_field(&[("when".into(), "date_nanos".into())]).as_deref(), Some("when"));
        assert_eq!(time_field(&[("n".into(), "long".into())]), None);
    }

    #[test]
    fn hits_as_a_grid() {
        let hits: Vec<Value> = serde_json::from_str(r#"[
            {"_index": "logs-1", "_id": "a", "_source": {"msg": "hi", "http": {"status": 200}, "tags": ["x", "y"], "@timestamp": "2026-12-16T10:00:00Z"}},
            {"_index": "logs-1", "_id": "b", "_source": {"msg": "yo", "user": null, "@timestamp": "2026-12-16T10:01:00Z"}}
        ]"#).unwrap();
        let g = docs_grid(&hits, Some("@timestamp"));
        assert_eq!(g.cols, ["@timestamp", "msg", "http.status", "tags", "user", "_id", "_index"]);
        assert_eq!(g.rows[0][2].as_deref(), Some("200"));
        assert_eq!(g.rows[0][3].as_deref(), Some(r#"["x","y"]"#));
        assert_eq!(g.rows[1][2], None);
        assert_eq!(g.rows[1][5].as_deref(), Some("b"));
        // No document has the time field: no column for it.
        assert_eq!(docs_grid(&hits, Some("ts")).cols[0], "msg");
    }

    #[test]
    fn discover_bodies() {
        let fields = vec![("@timestamp".to_string(), "date".to_string()), ("msg".to_string(), "text".to_string()), ("msg.keyword".to_string(), "keyword".to_string())];
        let q = Query { index: "logs-*".into(), q: "msg:error".into(), range: Range::Last(3_600_000), sort: Some(("msg".into(), true)), from: 0, size: 50 };
        let b = search_body(&q, &fields, Some("@timestamp"), Some((1000, 2000)), Some((1000, 2000)), 1000);
        assert_eq!(b["query"]["bool"]["must"][0]["query_string"]["query"], "msg:error");
        assert_eq!(b["query"]["bool"]["filter"][0]["range"]["@timestamp"]["gte"], 1000);
        assert_eq!(b["sort"][0]["msg.keyword"]["order"], "desc");
        assert_eq!(b["aggs"]["h"]["date_histogram"]["fixed_interval"], "1s");
        let q = Query { index: "x".into(), size: 10, ..Default::default() };
        let b = search_body(&q, &[], None, None, None, 0);
        // "All": no filter, the histogram over the documents' span.
        let all = Query { range: Range::All, ..q.clone() };
        let b2 = search_body(&all, &fields, Some("@timestamp"), None, Some((5, 9)), 1000);
        assert!(b2["query"]["match_all"].is_object() && b2["aggs"]["h"]["date_histogram"]["extended_bounds"]["max"] == 9);
        assert!(b["query"]["match_all"].is_object() && b.get("sort").is_none() && b.get("aggs").is_none());
        assert_eq!(interval(15 * 60_000), 30_000);
        assert_eq!(interval(7 * 86_400_000), 3 * 3_600_000);
        assert_eq!((fixed(30_000), fixed(10_800_000), fixed(604_800_000)), ("30s".into(), "3h".into(), "7d".into()));
    }

    #[test]
    fn dev_tools_requests() {
        let text = "# a comment\nGET _cat/indices?v\n\nPOST logs-*/_search\n{\n  \"query\": {\"match_all\": {}}\n}\n// note\nPOST _bulk\n{\"index\": {\"_index\": \"t\"}}\n{\"a\": 1}\n";
        let r = requests(text).unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].method.as_str(), r[0].path.as_str(), r[0].body.as_deref()), ("GET", "_cat/indices?v", None));
        assert!(r[1].body.as_deref().unwrap().contains("match_all"));
        assert_eq!(r[2].body.as_deref().unwrap().lines().count(), 2);
        assert!(requests("{\"a\": 1}").is_err());
        assert_eq!(cat_json("_cat/indices?v"), "_cat/indices?format=json");
        assert_eq!(cat_json("_cat/indices?v&s=index"), "_cat/indices?s=index&format=json");
        assert_eq!(cat_json("/_cat/health"), "/_cat/health?format=json");
        assert_eq!(cat_json("_search"), "_search");
        assert!(is_read("POST", "logs/_search?size=1") && is_read("GET", "_cat/indices") && is_read("POST", "_plugins/_sql"));
        assert!(!is_read("POST", "logs/_doc") && !is_read("DELETE", "logs") && !is_read("POST", "logs/_delete_by_query"));
    }

    #[test]
    fn console_answers_as_grids() {
        let req = Request { method: "GET".into(), path: "_cluster/health".into(), body: None };
        let ok = |b: &str| Response { status: 200, body: b.as_bytes().to_vec() };
        let g = response_grid(&req, &ok(r#"{"cluster_name": "c", "status": "green", "nodes": {"n": 1}}"#)).unwrap();
        assert_eq!(g.cols, ["field", "value"]);
        assert_eq!(g.rows[2], vec![Some("nodes.n".into()), Some("1".into())]);
        let g = response_grid(&req, &ok(r#"[{"index": "a", "docs.count": "3"}, {"index": "b", "health": "green"}]"#)).unwrap();
        assert_eq!(g.cols, ["index", "docs.count", "health"]);
        let g = response_grid(&req, &ok(r#"{"schema": [{"name": "n", "type": "long"}], "datarows": [[1], [null]], "total": 2}"#)).unwrap();
        assert_eq!((g.cols.len(), g.rows[1][0].clone()), (1, None));
        let g = response_grid(&req, &ok(r#"{"took": 3, "hits": {"total": {"value": 10000, "relation": "gte"}, "hits": [{"_id": "1", "_index": "i", "_source": {"a": 1}}]}}"#)).unwrap();
        assert!(g.tag.contains("≥10000 hits"), "{}", g.tag);
        assert!(response_grid(&req, &Response { status: 404, body: br#"{"error": {"type": "index_not_found_exception", "reason": "no such index [x]"}, "status": 404}"#.to_vec() }).unwrap_err().contains("no such index"));
    }

    /// Against a real server: WICTERM_OPENSEARCH_TEST=https://admin:pass@localhost:9200 cargo test -- --ignored opensearch_live
    #[test]
    #[ignore]
    fn opensearch_live() {
        let Ok(url) = std::env::var("WICTERM_OPENSEARCH_TEST") else { return };
        let spec = db::parse_os_url(&url).unwrap();
        let pw = spec.password.clone();
        let (mut c, root) = Client::connect(&spec, pw.as_deref()).unwrap();
        assert!(version(&root).contains('.'), "{}", version(&root));
        let _ = c.request("DELETE", "/wicterm-test", None);
        let bulk = "{\"index\": {\"_index\": \"wicterm-test\", \"_id\": \"1\"}}\n{\"@timestamp\": \"2026-12-16T10:00:00Z\", \"msg\": \"hello\", \"n\": 1}\n{\"index\": {\"_index\": \"wicterm-test\", \"_id\": \"2\"}}\n{\"@timestamp\": \"2026-12-16T11:00:00Z\", \"msg\": \"bye\", \"n\": 2}\n";
        assert!(c.request("POST", "/_bulk?refresh=true", Some(bulk)).ok().unwrap().ok());
        let objs = objects(&mut c).ok().unwrap().unwrap();
        assert!(objs.iter().any(|o| o.name == "wicterm-test" && o.rows == 2));
        let q = Query { index: "wicterm-test".into(), q: "msg:hello".into(), size: 10, ..Default::default() };
        let (g, m) = search(&mut c, &q).ok().unwrap().unwrap();
        assert_eq!((m.total, g.rows.len(), m.time_field.as_deref()), (1, 1, Some("@timestamp")));
        let (_, m) = search(&mut c, &Query { q: String::new(), ..q }).ok().unwrap().unwrap();
        assert_eq!(m.buckets.iter().map(|b| b.1).sum::<i64>(), 2);
        let s = structure(&mut c, "wicterm-test").ok().unwrap().unwrap();
        assert!(s.columns.iter().any(|c| c.name == "msg.keyword"));
        let gs = run(&mut c, "GET _cat/indices/wicterm-test\nPOST wicterm-test/_search\n{\"size\": 0, \"aggs\": {\"m\": {\"max\": {\"field\": \"n\"}}}}", true).unwrap();
        assert_eq!(gs[1].rows[0], vec![Some("m.value".into()), Some("2.0".into())]);
        assert!(run(&mut c, "DELETE wicterm-test", true).is_err());
        assert!(c.request("DELETE", "/wicterm-test", None).ok().unwrap().ok());
    }
}
