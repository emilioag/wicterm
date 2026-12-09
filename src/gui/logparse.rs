//! Turns raw output lines into log entries, the way log platforms (Datadog,
//! Better Stack, CloudWatch…) do: JSON lines (pino, bunyan, structlog, zap,
//! slog, logrus, Serilog…), logfmt and plain text with a level and a time.
//! Indented lines and tracebacks are folded into the entry above them.

use crate::proto::{BlockId, LogLine};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
    /// No level found.
    None,
}

pub const LEVELS: [Level; 7] = [Level::Fatal, Level::Error, Level::Warn, Level::Info, Level::Debug, Level::Trace, Level::None];

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Trace => "TRACE",
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
            Level::Fatal => "FATAL",
            Level::None => "—",
        }
    }

    /// Name used in searches (`level:warn`).
    pub fn name(self) -> &'static str {
        match self {
            Level::None => "none",
            l => match l {
                Level::Trace => "trace",
                Level::Debug => "debug",
                Level::Info => "info",
                Level::Warn => "warn",
                Level::Error => "error",
                _ => "fatal",
            },
        }
    }

    pub fn index(self) -> usize {
        LEVELS.iter().position(|l| *l == self).unwrap_or(6)
    }

    /// A level name in any of the usual spellings.
    pub fn parse(s: &str) -> Option<Level> {
        let s = s.trim();
        if s.len() > 12 {
            return None;
        }
        Some(match s.to_ascii_lowercase().as_str() {
            "trace" | "trc" | "verbose" | "vrb" | "finest" | "finer" => Level::Trace,
            "debug" | "dbg" | "d" | "fine" => Level::Debug,
            "info" | "inf" | "information" | "informational" | "i" | "notice" | "log" => Level::Info,
            "warn" | "warning" | "wrn" | "w" => Level::Warn,
            "error" | "err" | "e" | "severe" | "exception" => Level::Error,
            "fatal" | "ftl" | "critical" | "crit" | "panic" | "alert" | "emerg" | "emergency" | "dpanic" => Level::Fatal,
            _ => return None,
        })
    }

    /// pino / bunyan numbers.
    fn from_number(n: f64) -> Level {
        match n as i64 {
            i64::MIN..=10 => Level::Trace,
            11..=20 => Level::Debug,
            21..=30 => Level::Info,
            31..=40 => Level::Warn,
            41..=50 => Level::Error,
            _ => Level::Fatal,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Json,
    Logfmt,
    Text,
}

#[derive(Clone, Debug)]
pub struct Entry {
    /// When the first line arrived (ms).
    pub received: u64,
    /// Time written in the log itself (ms since the epoch).
    pub ts: Option<i64>,
    pub level: Level,
    pub service: Option<String>,
    pub message: String,
    /// The JSON object (logfmt pairs become one too).
    pub attrs: Option<Value>,
    /// Lines as printed (continuation lines included).
    pub raw: Vec<String>,
    pub format: Format,
    pub block: Option<BlockId>,
    pub trace_id: Option<String>,
    pub span_id: Option<String>,
    /// Lowercased raw text, for searching.
    pub haystack: String,
    /// Keys shown in a column (level, message, time): not repeated inline.
    pub used: Vec<String>,
}

impl Entry {
    /// Time to show and to sort by: the log's own, else arrival.
    pub fn time(&self) -> i64 {
        self.ts.unwrap_or(self.received as i64)
    }

    /// Attributes shown inline after the message (not the ones already in a column).
    pub fn inline_attrs(&self) -> String {
        let Some(Value::Object(m)) = &self.attrs else { return String::new() };
        let mut out = String::new();
        for (k, v) in m {
            if self.used.iter().any(|u| u == k) {
                continue;
            }
            if out.len() > 400 {
                break;
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(k);
            out.push('=');
            match v {
                Value::String(s) => out.push_str(&s.replace('\n', "⏎")),
                Value::Object(_) | Value::Array(_) => out.push_str(&short_json(v)),
                v => out.push_str(&v.to_string()),
            }
        }
        out
    }
}

fn short_json(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 60 { format!("{}…", s.chars().take(59).collect::<String>()) } else { s }
}

const LEVEL_KEYS: &[&str] = &["level", "lvl", "severity", "levelname", "loglevel", "log.level", "@l", "status", "severity_text", "SeverityText", "level_name"];
const MSG_KEYS: &[&str] = &["msg", "message", "@m", "@mt", "event", "log", "text", "body", "Body", "short_message", "error"];
const TIME_KEYS: &[&str] = &["time", "ts", "timestamp", "@t", "@timestamp", "asctime", "datetime", "date", "t", "Timestamp", "eventTime"];
const SERVICE_KEYS: &[&str] = &["service", "service.name", "service_name", "logger", "logger_name", "name", "component", "app", "module", "target", "source"];
const TRACE_KEYS: &[&str] = &["trace_id", "traceId", "trace.id", "traceid", "dd.trace_id", "otelTraceID", "trace", "TraceId", "logging.googleapis.com/trace"];
const SPAN_KEYS: &[&str] = &["span_id", "spanId", "span.id", "spanid", "dd.span_id", "otelSpanID", "SpanId"];

/// A value by key: a top-level key ("service.name" too), else a dotted path.
pub fn lookup<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    let m = v.as_object()?;
    if let Some(x) = m.get(key) {
        return Some(x);
    }
    let mut cur = v;
    for part in key.split('.') {
        cur = match cur {
            Value::Object(m) => m.get(part)?,
            Value::Array(a) => a.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn first_str(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| match lookup(v, k)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

// ------------------------------------------------------------------ time

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn digits(b: &[u8], i: usize, n: usize) -> Option<i64> {
    let s = b.get(i..i + n)?;
    s.iter().all(u8::is_ascii_digit).then(|| s.iter().fold(0i64, |a, c| a * 10 + (c - b'0') as i64))
}

/// A date-time at the start of `s`: `2024-05-01T12:00:00.123Z`,
/// `2024-05-01 12:00:00,123 +02:00`, `2024/05/01 12:00:00`. Without a zone it
/// is local time. Returns (ms since epoch, bytes used).
pub fn parse_time_prefix(s: &str) -> Option<(i64, usize)> {
    let b = s.as_bytes();
    let y = digits(b, 0, 4)?;
    if !matches!(b.get(4), Some(b'-' | b'/')) || b.get(7) != b.get(4) {
        return None;
    }
    let mo = digits(b, 5, 2)?;
    let d = digits(b, 8, 2)?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let mut i = 10;
    let (mut h, mut mi, mut se, mut ms) = (0, 0, 0, 0);
    if matches!(b.get(10), Some(b'T' | b' ' | b'_')) && digits(b, 11, 2).is_some() && b.get(13) == Some(&b':') {
        h = digits(b, 11, 2)?;
        mi = digits(b, 14, 2)?;
        i = 16;
        if b.get(16) == Some(&b':') {
            se = digits(b, 17, 2)?;
            i = 19;
            if matches!(b.get(19), Some(b'.' | b',')) {
                let mut j = 20;
                let mut frac = 0i64;
                let mut n = 0;
                while let Some(c) = b.get(j).filter(|c| c.is_ascii_digit()) {
                    if n < 3 {
                        frac = frac * 10 + (c - b'0') as i64;
                        n += 1;
                    }
                    j += 1;
                }
                while n < 3 {
                    frac *= 10;
                    n += 1;
                }
                if j > 20 {
                    ms = frac;
                    i = j;
                }
            }
        }
    }
    let mut t = ((days_from_civil(y, mo, d) * 24 + h) * 60 + mi) * 60_000 + se * 1000 + ms;
    // Zone.
    let mut k = i;
    if b.get(k) == Some(&b' ') && matches!(b.get(k + 1), Some(b'Z' | b'+' | b'-')) && i > 10 {
        k += 1;
    }
    match b.get(k) {
        Some(b'Z') if i > 10 => return Some((t, k + 1)),
        Some(c @ (b'+' | b'-')) if i > 10 => {
            if let Some(oh) = digits(b, k + 1, 2) {
                let (om, end) = if b.get(k + 3) == Some(&b':') {
                    (digits(b, k + 4, 2).unwrap_or(0), k + 6)
                } else if let Some(om) = digits(b, k + 3, 2) {
                    (om, k + 5)
                } else {
                    (0, k + 3)
                };
                let off = (oh * 60 + om) * 60_000;
                t -= if *c == b'+' { off } else { -off };
                return Some((t, end));
            }
        }
        _ => {}
    }
    Some((t - local_offset_ms(t), i))
}

/// The local zone's offset from UTC at time `t` (ms).
pub fn local_offset_ms(t: i64) -> i64 {
    let secs = (t / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    tm.tm_gmtoff as i64 * 1000
}

/// A time value from JSON: a date string, or epoch seconds / ms / µs / ns.
fn json_time(v: &Value) -> Option<i64> {
    match v {
        Value::String(s) => parse_time_prefix(s).map(|t| t.0).or_else(|| s.parse::<f64>().ok().and_then(epoch)),
        Value::Number(n) => n.as_f64().and_then(epoch),
        Value::Object(m) => {
            // { "$date": … } and { "seconds": …, "nanos": … }
            m.get("$date").and_then(json_time).or_else(|| {
                let s = m.get("seconds").or(m.get("epochSecond"))?.as_f64()?;
                let ns = m.get("nanos").or(m.get("nanoOfSecond")).and_then(Value::as_f64).unwrap_or(0.0);
                Some((s * 1000.0 + ns / 1e6) as i64)
            })
        }
        _ => None,
    }
}

fn epoch(n: f64) -> Option<i64> {
    let ms = if n > 1e17 {
        n / 1e6
    } else if n > 1e14 {
        n / 1e3
    } else if n > 1e11 {
        n
    } else if n > 1e8 {
        n * 1000.0
    } else {
        return None;
    };
    Some(ms as i64)
}

/// `HH:MM:SS.mmm` in local time.
pub fn fmt_time(t: i64) -> String {
    let l = t + local_offset_ms(t);
    let ms = l.rem_euclid(1000);
    let s = (l / 1000).rem_euclid(86400);
    format!("{:02}:{:02}:{:02}.{:03}", s / 3600, s / 60 % 60, s % 60, ms)
}

/// `2024-05-01 12:00:00.123 +02:00` in local time.
pub fn fmt_full_time(t: i64) -> String {
    let off = local_offset_ms(t);
    let l = t + off;
    let days = l.div_euclid(86_400_000);
    // civil_from_days
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    let om = off / 60_000;
    format!(
        "{y:04}-{m:02}-{d:02} {} {}{:02}:{:02}",
        fmt_time(t),
        if om < 0 { '-' } else { '+' },
        om.abs() / 60,
        om.abs() % 60
    )
}

// ------------------------------------------------------------------ lines

/// `api-1  | rest` (docker compose) → ("api-1", "rest").
fn compose_prefix(s: &str) -> Option<(&str, &str)> {
    let bar = s.find(" | ").or_else(|| s.find(" |").filter(|&i| i + 2 == s.len()))?;
    let name = s[..bar].trim_end();
    if name.is_empty() || name.len() > 48 || !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        return None;
    }
    Some((name, s.get(bar + 3..).unwrap_or("")))
}

/// key=value pairs, if the line is logfmt (at least two pairs, one of them
/// a level or a message).
fn parse_logfmt(s: &str) -> Option<Map<String, Value>> {
    let b = s.as_bytes();
    let mut m = Map::new();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let ks = i;
        while i < b.len() && b[i] != b'=' && b[i] != b' ' {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' || i == ks {
            return None;
        }
        let key = &s[ks..i];
        i += 1;
        let val = if b.get(i) == Some(&b'"') {
            i += 1;
            let mut v = String::new();
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                    v.push(match b[i] {
                        b'n' => '\n',
                        b't' => '\t',
                        c => c as char,
                    });
                    i += 1;
                    continue;
                }
                let ch = s[i..].chars().next()?;
                v.push(ch);
                i += ch.len_utf8();
            }
            i += 1;
            Value::String(v)
        } else {
            let vs = i;
            while i < b.len() && b[i] != b' ' {
                i += 1;
            }
            scalar(&s[vs..i])
        };
        m.insert(key.to_string(), val);
    }
    let known = m.keys().any(|k| LEVEL_KEYS.contains(&k.as_str()) || MSG_KEYS.contains(&k.as_str()));
    (m.len() >= 2 && known).then_some(m)
}

fn scalar(s: &str) -> Value {
    if let Ok(n) = s.parse::<i64>() {
        return Value::from(n);
    }
    if let Ok(f) = s.parse::<f64>() {
        if f.is_finite() {
            return Value::from(f);
        }
    }
    match s {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ => Value::String(s.to_string()),
    }
}

/// A level word near the start of a text line: `INFO`, `[warn]`, `E0501`
/// (glog), `level=info`, `error:` …
fn text_level(s: &str) -> Option<(Level, usize, usize)> {
    let head: &str = match s.char_indices().nth(90) {
        Some((i, _)) => &s[..i],
        None => s,
    };
    let b = head.as_bytes();
    let mut i = 0;
    let mut nth = 0;
    while i < b.len() {
        if !b[i].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let st = i;
        while i < b.len() && b[i].is_ascii_alphabetic() {
            i += 1;
        }
        nth += 1;
        let w = &head[st..i];
        let prev = if st > 0 { b[st - 1] } else { b' ' };
        let next = b.get(i).copied().unwrap_or(b' ');
        let bracketed = matches!(prev, b'[' | b'<' | b'(' | b'|') || matches!(next, b']' | b'>' | b')' | b'|');
        let upper = w.len() >= 4 && w.bytes().all(|c| c.is_ascii_uppercase());
        let lower_start = nth == 1 && next == b':' && w.len() >= 4;
        if (upper || bracketed || lower_start) && w.len() >= 3 && prev != b'.' && prev != b'/' && next != b'.' {
            if let Some(l) = Level::parse(w) {
                return Some((l, st, i));
            }
        }
        // glog: I0501 12:00:00.000 …
        if nth == 1 && st == 0 && w.len() == 1 && digits(b, 1, 4).is_some() {
            match w {
                "I" => return Some((Level::Info, 0, 1)),
                "W" => return Some((Level::Warn, 0, 1)),
                "E" => return Some((Level::Error, 0, 1)),
                "F" => return Some((Level::Fatal, 0, 1)),
                _ => {}
            }
        }
        if nth > 8 {
            break;
        }
    }
    None
}

/// A line that carries on the entry above it.
fn continues(text: &str, prev: &Entry) -> bool {
    if prev.raw.len() >= 2000 || text.is_empty() {
        return false;
    }
    let t = text.trim_start();
    let traceback = prev.raw.first().is_some_and(|r| r.contains("Traceback (most recent call last)"))
        || prev.raw.len() > 1;
    if text.starts_with([' ', '\t']) {
        return prev.level != Level::None || prev.ts.is_some() || prev.format != Format::Text || traceback;
    }
    if t.starts_with("Traceback (most recent call last)") && matches!(prev.level, Level::Error | Level::Fatal) {
        return true;
    }
    if t.starts_with("Caused by") || t.starts_with("During handling") || t.starts_with("The above exception") {
        return true;
    }
    // Python's last traceback line: `ValueError: …`
    if traceback {
        let word: String = t.chars().take_while(|c| c.is_alphanumeric() || *c == '.' || *c == '_').collect();
        let rest = &t[word.len()..];
        return (word.ends_with("Error") || word.ends_with("Exception") || word.ends_with("Exit") || word.ends_with("Interrupt"))
            && (rest.is_empty() || rest.starts_with(':'));
    }
    false
}

/// Parse one line on its own.
pub fn parse_line(l: &LogLine) -> Entry {
    let mut text = l.text.as_str();
    let mut service = None;
    if let Some((name, rest)) = compose_prefix(text) {
        service = Some(name.to_string());
        text = rest;
    }
    let mut e = Entry {
        received: l.ts,
        ts: None,
        level: Level::None,
        service,
        message: String::new(),
        attrs: None,
        raw: vec![l.text.clone()],
        format: Format::Text,
        block: l.block,
        trace_id: None,
        span_id: None,
        haystack: l.text.to_lowercase(),
        used: Vec::new(),
    };
    let trimmed = text.trim();
    // A time before the JSON or logfmt (`2024-… {…}`, docker's --timestamps).
    let (pre_ts, body) = match parse_time_prefix(trimmed) {
        Some((t, n)) => (Some(t), trimmed[n..].trim_start_matches([' ', '-', '|'])),
        None => (None, trimmed),
    };
    // JSON: the object may follow a short prefix (`[app] {…}`).
    if let Some(open) = body.find('{').filter(|&i| i < 80) {
        if body.ends_with('}') {
            if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(&body[open..]) {
                e.format = Format::Json;
                fill_from_object(&mut e, v);
                if e.ts.is_none() {
                    e.ts = pre_ts;
                }
                let prefix = body[..open].trim();
                if !prefix.is_empty() {
                    if let Some((lvl, _, _)) = text_level(prefix).filter(|_| e.level == Level::None) {
                        e.level = lvl;
                    }
                    if e.service.is_none() {
                        let p = prefix.trim_matches(|c: char| "[]():".contains(c));
                        if !p.is_empty() && p.len() < 40 && !p.contains(' ') && Level::parse(p).is_none() {
                            e.service = Some(p.to_string());
                        }
                    }
                }
                return e;
            }
        }
    }
    if body.contains('=') {
        if let Some(m) = parse_logfmt(body) {
            e.format = Format::Logfmt;
            fill_from_object(&mut e, Value::Object(m));
            if e.ts.is_none() {
                e.ts = pre_ts;
            }
            return e;
        }
    }
    // Plain text.
    e.ts = pre_ts;
    let mut msg = body;
    if e.ts.is_none() {
        // A time after a level or in brackets: `[2024-… INFO x]`, `INFO 2024-…`.
        for (i, _) in body.char_indices().take(40) {
            if body.as_bytes()[i].is_ascii_digit() && (i == 0 || !body.as_bytes()[i - 1].is_ascii_digit()) {
                if let Some((t, _)) = parse_time_prefix(&body[i..]) {
                    e.ts = Some(t);
                    break;
                }
            }
        }
    }
    if let Some((lvl, st, end)) = text_level(body) {
        e.level = lvl;
        // `INFO:     Uvicorn running…`: drop a leading level from the message.
        if st == 0 || body[..st].trim_matches(|c: char| "[]<>()| ".contains(c)).is_empty() {
            msg = body[end..].trim_start_matches(|c: char| "]>):| ".contains(c));
        }
    } else if body.contains("Traceback (most recent call last)") || body.contains("panicked at") {
        e.level = Level::Error;
    }
    e.message = msg.to_string();
    e
}

fn fill_from_object(e: &mut Entry, v: Value) {
    // A level only when it looks like one (`"status": 200` is HTTP's).
    if let Some((k, l)) = LEVEL_KEYS.iter().find_map(|k| {
        let l = match lookup(&v, k)? {
            Value::String(s) => Level::parse(s)?,
            Value::Number(n) if matches!(*k, "level" | "lvl") => Level::from_number(n.as_f64()?),
            _ => return None,
        };
        Some((k, l))
    }) {
        e.level = l;
        e.used.push(k.to_string());
    }
    if let Some((k, m)) = MSG_KEYS.iter().find_map(|k| {
        let m = match lookup(&v, k)? {
            Value::String(s) => s.clone(),
            Value::Null => return None,
            x @ Value::Object(m) => m.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| short_json(x)),
            x => x.to_string(),
        };
        Some((k, m))
    }) {
        e.message = m;
        e.used.push(k.to_string());
    }
    if let Some((k, t)) = TIME_KEYS.iter().find_map(|k| Some((k, lookup(&v, k).and_then(json_time)?))) {
        e.ts = Some(t);
        e.used.push(k.to_string());
    }
    if e.service.is_none() {
        if let Some((k, s)) = SERVICE_KEYS.iter().find_map(|k| Some((k, first_str(&v, &[k])?))) {
            e.service = Some(s);
            e.used.push(k.to_string());
        }
    }
    e.trace_id = first_str(&v, TRACE_KEYS);
    e.span_id = first_str(&v, SPAN_KEYS);
    e.attrs = Some(v);
}

/// Builds entries from lines as they come, folding continuation lines.
#[derive(Default)]
pub struct Parser {
    pub entries: Vec<Entry>,
}

impl Parser {
    /// Add one line. Returns true if it was folded into the last entry.
    pub fn push(&mut self, l: &LogLine) -> bool {
        if let Some(prev) = self.entries.last_mut() {
            if prev.block == l.block && continues(&l.text, prev) {
                let text = compose_prefix(&l.text).map(|(_, r)| r).unwrap_or(&l.text);
                if prev.level == Level::None && text.contains("Traceback (most recent call last)") {
                    prev.level = Level::Error;
                }
                prev.haystack.push('\n');
                prev.haystack.push_str(&text.to_lowercase());
                prev.raw.push(text.to_string());
                return true;
            }
        }
        let e = parse_line(l);
        self.entries.push(e);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(s: &str) -> LogLine {
        LogLine { seq: 1, ts: 1_700_000_000_000, block: Some(1), text: s.into() }
    }

    #[test]
    fn json_pino() {
        let e = parse_line(&line(r#"{"level":50,"time":1700000000123,"msg":"boom","req":{"id":7},"trace_id":"abc"}"#));
        assert_eq!(e.format, Format::Json);
        assert_eq!(e.level, Level::Error);
        assert_eq!(e.message, "boom");
        assert_eq!(e.ts, Some(1700000000123));
        assert_eq!(e.trace_id.as_deref(), Some("abc"));
        assert!(e.inline_attrs().contains("req={\"id\":7}"));
        assert!(!e.inline_attrs().contains("boom"));
        let e = parse_line(&line(r#"{"msg":"GET /","status":200}"#));
        assert_eq!(e.level, Level::None);
        assert_eq!(e.inline_attrs(), "status=200");
    }

    #[test]
    fn json_structlog_with_compose_prefix() {
        let e = parse_line(&line(r#"api-1  | {"event":"user login","level":"warning","timestamp":"2024-05-01T10:00:00Z","logger":"auth"}"#));
        assert_eq!(e.service.as_deref(), Some("api-1"));
        assert_eq!(e.level, Level::Warn);
        assert_eq!(e.message, "user login");
        assert_eq!(e.ts, Some(days_from_civil(2024, 5, 1) * 86_400_000 + 10 * 3_600_000));
    }

    #[test]
    fn logfmt() {
        let e = parse_line(&line(r#"time=2024-05-01T10:00:00.5+02:00 level=info msg="request done" status=200 dur=1.5"#));
        assert_eq!(e.format, Format::Logfmt);
        assert_eq!(e.level, Level::Info);
        assert_eq!(e.message, "request done");
        assert_eq!(e.ts, Some(days_from_civil(2024, 5, 1) * 86_400_000 + 8 * 3_600_000 + 500));
        assert_eq!(lookup(e.attrs.as_ref().unwrap(), "status"), Some(&Value::from(200)));
    }

    #[test]
    fn text_levels() {
        assert_eq!(parse_line(&line("INFO:     Uvicorn running on http://127.0.0.1:8000")).message, "Uvicorn running on http://127.0.0.1:8000");
        assert_eq!(parse_line(&line("[2024-05-01T10:00:00Z ERROR app::db] connection refused")).level, Level::Error);
        assert_eq!(parse_line(&line("2024-05-01 10:00:00,123 - app - WARNING - slow")).level, Level::Warn);
        assert_eq!(parse_line(&line("error: could not compile")).level, Level::Error);
        assert_eq!(parse_line(&line("E0501 12:00:00.000000 1 main.go:10] bad")).level, Level::Error);
        assert_eq!(parse_line(&line("compiling information.rs")).level, Level::None);
        assert_eq!(parse_line(&line("GET /api/info 200")).level, Level::None);
    }

    #[test]
    fn folds_tracebacks() {
        let mut p = Parser::default();
        for l in [
            "ERROR: Exception in ASGI application",
            "Traceback (most recent call last):",
            "  File \"app.py\", line 3, in <module>",
            "ValueError: nope",
            "INFO: next",
        ] {
            p.push(&line(l));
        }
        assert_eq!(p.entries.len(), 2);
        assert_eq!(p.entries[0].raw.len(), 4);
        assert_eq!(p.entries[1].message, "next");
        // A bare traceback starts an error entry of its own.
        let mut p = Parser::default();
        for l in ["Traceback (most recent call last):", "  File \"x.py\", line 1", "KeyError: 'a'", "done"] {
            p.push(&line(l));
        }
        assert_eq!(p.entries.len(), 2);
        assert_eq!(p.entries[0].level, Level::Error);
    }

    #[test]
    fn plain_output_is_not_folded() {
        let mut p = Parser::default();
        for l in ["total 8", "  a.txt", "  b.txt"] {
            p.push(&line(l));
        }
        assert_eq!(p.entries.len(), 3);
    }
}
