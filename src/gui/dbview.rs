//! Database view, in the spirit of TablePlus: the connections (the
//! project's, from .env and compose files, and the saved ones), and for an
//! open connection its tables and views, each in a tab with its rows (edited
//! in place and committed together with ⌘S) or its structure, and the
//! results of the SQL run from `.sql` files in the editor (⌘↵). Redis keys
//! and OpenSearch indices (Discover, a histogram over time, Dev Tools in
//! `.opensearch` files) share the same grid.
//!
//! ⇧⌘B shows it in place of the terminal. Sizes come from `Style`, so the
//! theme decides how roomy the tables are.

use super::scroll::Scroll;
use super::db::{self, ConnSpec, Env, Grid, Kind, Msg, Obj, PwFrom, Req, Source, Ssl, Structure, Via, Worker};
use super::opensearch::{self as os, Range};
use super::redis::{self, KeyInfo};
use super::*;
use std::collections::{BTreeSet, HashMap};

/// Rows a table tab fetches per page.
const PAGE: usize = 300;
/// Documents a Discover tab fetches per page.
const OS_PAGE: usize = 100;
/// The time ranges a Discover tab offers.
const OS_RANGES: [(&str, Range); 6] = [
    ("15m", Range::Last(15 * 60_000)),
    ("1h", Range::Last(3_600_000)),
    ("24h", Range::Last(86_400_000)),
    ("7d", Range::Last(7 * 86_400_000)),
    ("30d", Range::Last(30 * 86_400_000)),
    ("All", Range::All),
];
/// The connection form's text fields.
const FORM: [&str; 18] = [
    "Name", "Host", "Port", "User", "Password", "Database", "Label", "Bastion", "Instance", "Cluster", "Service", "Container", "AWS profile", "Region", "Script",
    "Secret", "Variable", "Command",
];
const F_PASSWORD: usize = 4;
const F_LABEL: usize = 6;

#[derive(Clone, Debug, PartialEq)]
pub enum DbHit {
    // ---- connections screen
    /// A connection of the list (index into the specs).
    Spec(usize),
    New,
    Edit(usize),
    Delete(usize),
    Close,
    Filter,
    FormField(usize),
    /// A label offered under the form's Label field.
    FormLabel(String),
    FormVia(Via),
    FormPw(PwFrom),
    FormSsl,
    FormReadonly,
    FormTest,
    FormSave,
    FormCancel,
    // ---- an open connection
    /// Show this open connection (its id).
    Open(u64),
    Home,
    /// An object of the sidebar (index into the connection's objects).
    Obj(usize),
    Search,
    Tab(usize),
    TabClose(usize),
    /// Data (false) or Structure (true).
    Mode(bool),
    Where,
    Cell(usize, usize),
    Header(usize),
    Page(i8),
    Commit,
    Discard,
    CopySql,
    AddRow,
    Refresh,
    NewQuery,
    Disconnect,
    Retry,
    Result(usize),
    DetailClose,
    /// The multi-line editor: its text, apply, cancel, format.
    Area,
    AreaApply,
    AreaCancel,
    AreaFormat,
    // ---- Redis
    FormKind(Kind),
    /// The database before (-1) or after (+1).
    RDb(i32),
    RNewKey,
    RAdd,
    RRename,
    RTtl,
    RDeleteKey,
    PromptField(usize),
    PromptType(usize),
    PromptOk,
    PromptCancel,
    // ---- OpenSearch
    /// A time range of OS_RANGES.
    OsRange(usize),
    /// A bar of the histogram: zoom into it.
    OsBucket(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Focus {
    #[default]
    None,
    Filter,
    Search,
    Where,
    Cell,
    Form(usize),
    /// The multi-line editor of a JSON (or several-line) value.
    Area,
    /// A field of the Redis prompt (new key, add, rename, TTL).
    Prompt(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum TabKind {
    Table(Obj),
    /// The results of a .sql (or .redis) file run from the editor.
    Query(PathBuf),
    /// A Redis key (its name, as bytes).
    Key(Vec<u8>),
    /// OpenSearch: Discover on an index, alias, data stream or pattern.
    Index(String),
}

pub struct Tab {
    pub id: u64,
    pub kind: TabKind,
    pub structure: bool,
    /// The page of rows (table) or the results (query).
    results: Vec<Grid>,
    result: usize,
    error: Option<String>,
    st: Option<Structure>,
    pub where_: TextField,
    order: Option<(String, bool)>,
    offset: usize,
    sel: Option<(usize, usize)>,
    scroll: usize,
    hscroll: usize,
    /// (row, column) → new value (None: NULL). Rows past the page are new rows.
    edits: HashMap<(usize, usize), Option<String>>,
    deleted: BTreeSet<usize>,
    inserted: usize,
    loading: bool,
    ms: u128,
    /// What ran (a query tab's statement).
    sql: String,
    /// Rows that fit (set when drawn).
    fit: usize,
    struct_scroll: usize,
    /// The detail panel: where it was drawn, its row and its scroll (lines).
    detail_rect: Rect,
    detail_row: Option<usize>,
    detail_scroll: usize,
    /// Bring the selected column into view when drawn next.
    reveal_col: bool,
    /// A Redis key tab's header.
    rinfo: Option<KeyInfo>,
    /// The key's connection is read-only.
    readonly_key: bool,
    /// Discover: the time range, and what the last search found.
    os_range: Range,
    os_meta: Option<os::Meta>,
}

impl Tab {
    fn new(id: u64, kind: TabKind) -> Self {
        Tab {
            id,
            kind,
            structure: false,
            results: Vec::new(),
            result: 0,
            error: None,
            st: None,
            where_: TextField::default(),
            order: None,
            offset: 0,
            sel: None,
            scroll: 0,
            hscroll: 0,
            edits: HashMap::new(),
            deleted: BTreeSet::new(),
            inserted: 0,
            loading: false,
            ms: 0,
            sql: String::new(),
            fit: 1,
            struct_scroll: 0,
            detail_rect: Rect::default(),
            detail_row: None,
            detail_scroll: 0,
            reveal_col: false,
            rinfo: None,
            readonly_key: false,
            os_range: Range::All,
            os_meta: None,
        }
    }

    fn title(&self) -> String {
        match &self.kind {
            TabKind::Table(o) if o.schema == "public" => o.name.clone(),
            TabKind::Table(o) => format!("{}.{}", o.schema, o.name),
            TabKind::Query(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "query".into()),
            TabKind::Key(k) => redis::show(k),
            TabKind::Index(i) => i.clone(),
        }
    }

    fn editable(&self) -> bool {
        match &self.kind {
            TabKind::Table(o) => (o.kind == 'r' || o.kind == 'p') && !self.structure,
            TabKind::Key(_) => self.rinfo.is_some() && !self.readonly_key,
            TabKind::Query(_) | TabKind::Index(_) => false,
        }
    }

    /// A table or a Discover tab: pages, sorts and has a structure.
    fn browsable(&self) -> bool {
        matches!(self.kind, TabKind::Table(_) | TabKind::Index(_))
    }

    fn is_key(&self) -> bool {
        matches!(self.kind, TabKind::Key(_))
    }

    /// The Redis type of a key tab ("" otherwise).
    fn rtype(&self) -> &str {
        self.rinfo.as_ref().map(|i| i.ty.as_str()).unwrap_or("")
    }

    fn grid(&self) -> Option<&Grid> {
        self.results.get(self.result)
    }

    fn page_rows(&self) -> usize {
        self.grid().map(|g| g.rows.len()).unwrap_or(0)
    }

    fn rows(&self) -> usize {
        self.page_rows() + self.inserted
    }

    fn cols(&self) -> usize {
        self.grid().map(|g| g.cols.len()).unwrap_or(0)
    }

    /// A cell's value (edited or not) and whether it was edited.
    fn value(&self, r: usize, c: usize) -> (Option<String>, bool) {
        if let Some(v) = self.edits.get(&(r, c)) {
            return (v.clone(), true);
        }
        let orig = self.grid().and_then(|g| g.rows.get(r)).and_then(|row| row.get(c)).cloned().flatten();
        (orig, false)
    }

    fn pending(&self) -> usize {
        let page = self.page_rows();
        let edited: BTreeSet<usize> = self.edits.keys().map(|(r, _)| *r).filter(|r| *r < page && !self.deleted.contains(r)).collect();
        edited.len() + self.deleted.len() + self.inserted
    }

    fn clear_changes(&mut self) {
        self.edits.clear();
        self.deleted.clear();
        self.inserted = 0;
    }

    /// Keep the selected cell on screen.
    fn reveal(&mut self) {
        if let Some((r, c)) = self.sel {
            if r < self.scroll {
                self.scroll = r;
            } else if self.fit > 0 && r >= self.scroll + self.fit {
                self.scroll = r + 1 - self.fit;
            }
            if c < self.hscroll {
                self.hscroll = c;
            }
            self.reveal_col = true;
        }
    }
}

pub enum State {
    Connecting,
    Ready(String),
    Failed(String),
}

pub struct Conn {
    pub id: u64,
    pub spec: ConnSpec,
    worker: Worker,
    pub state: State,
    pub objects: Vec<Obj>,
    pub tabs: Vec<Tab>,
    pub tab: usize,
    obj_sel: Option<usize>,
    obj_scroll: usize,
    obj_fit: usize,
    /// Redis: the keys scanned, the database shown, the databases with keys,
    /// whether the scan stopped early, and the pattern it used.
    rkeys: Vec<redis::Key>,
    rdb: u32,
    rdbs: Vec<(u32, i64)>,
    rtruncated: bool,
    rpattern: String,
    rloading: bool,
}

impl Conn {
    fn send(&self, r: Req) {
        let _ = self.worker.tx.send(r);
    }

    fn tab_by_id(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn is_redis(&self) -> bool {
        self.spec.kind == Kind::Redis
    }

    fn is_os(&self) -> bool {
        self.spec.kind == Kind::OpenSearch
    }

    /// Ask for the keys of the database shown again.
    fn rescan(&mut self) {
        self.rloading = true;
        self.send(Req::RKeys { db: self.rdb, pattern: self.rpattern.clone() });
    }

    /// Objects (Redis: keys) matching the sidebar's search.
    fn visible_objs(&self, q: &str) -> Vec<usize> {
        let q = q.trim().to_lowercase();
        if self.is_redis() {
            // A glob is the scan's pattern: everything scanned matches it.
            if q.contains(['*', '?', '[']) {
                return (0..self.rkeys.len()).collect();
            }
            return (0..self.rkeys.len()).filter(|i| q.is_empty() || self.rkeys[*i].label().to_lowercase().contains(&q)).collect();
        }
        if self.is_os() {
            // System indices (".kibana", ".ds-…") only when asked for.
            let dots = q.starts_with('.');
            let glob = q.contains(['*', '?']);
            return (0..self.objects.len())
                .filter(|i| {
                    let n = self.objects[*i].name.to_lowercase();
                    (dots || !n.starts_with('.')) && (q.is_empty() || glob || n.contains(&q))
                })
                .collect();
        }
        (0..self.objects.len())
            .filter(|i| {
                let o = &self.objects[*i];
                q.is_empty() || o.name.to_lowercase().contains(&q) || format!("{}.{}", o.schema, o.name).to_lowercase().contains(&q)
            })
            .collect()
    }
}

struct Form {
    /// The saved connection being edited (index into the specs), or None.
    editing: Option<usize>,
    kind: Kind,
    fields: Vec<TextField>,
    via: Via,
    pw_from: PwFrom,
    ssl: Ssl,
    readonly: bool,
    status: Option<Result<String, String>>,
    testing: bool,
    /// Its body, under the title, when taller than the panel.
    scroll: Scroll,
    /// From the last frame: each field's top and bottom in the content.
    field_pos: Vec<(usize, f32, f32)>,
}

impl Form {
    fn from(spec: &ConnSpec, editing: Option<usize>, password: String) -> Self {
        let port = if spec.port == 0 { spec.kind.port().to_string() } else { spec.port.to_string() };
        let vals = [
            &spec.name, &spec.host, &port, &spec.user, &password, &spec.database, &spec.env.0, &spec.ssh, &spec.ec2_instance, &spec.ecs_cluster, &spec.ecs_service,
            &spec.ecs_container, &spec.aws_profile, &spec.aws_region, &spec.script, &spec.aws_secret, &spec.task_var, &spec.password_command,
        ];
        Form {
            editing,
            kind: spec.kind,
            fields: vals.iter().map(|v| TextField::new(v)).collect(),
            via: spec.via,
            pw_from: spec.password_from,
            ssl: spec.ssl,
            readonly: spec.readonly,
            status: None,
            testing: false,
            scroll: Scroll::default(),
            field_pos: Vec::new(),
        }
    }

    /// Scroll so that field `i` shows whole.
    fn reveal(&mut self, i: usize) {
        if let Some((_, top, bottom)) = self.field_pos.iter().find(|p| p.0 == i) {
            self.scroll.reveal(*top, *bottom);
        }
    }

    /// The fields of the Via choice.
    fn via_fields(&self) -> &'static [usize] {
        match self.via {
            Via::Direct => &[],
            Via::Ssh => &[7],
            Via::Ec2 => &[8],
            Via::Ecs => &[9, 10, 11],
            Via::Script => &[14],
        }
    }

    /// The fields of the password choice.
    fn pw_fields(&self) -> &'static [usize] {
        match self.pw_from {
            PwFrom::Keychain => &[F_PASSWORD],
            PwFrom::AwsSecret => &[15],
            PwFrom::AwsIam => &[],
            PwFrom::TaskVar => &[16],
            PwFrom::Command => &[17],
        }
    }

    fn aws(&self) -> bool {
        self.via.aws() || self.pw_from.aws()
    }

    /// The fields shown, in the order ⇥ goes through them.
    fn order(&self) -> Vec<usize> {
        let mut o = vec![0, F_LABEL, 1, 2, 3, 5];
        o.extend_from_slice(self.via_fields());
        if self.via.aws() {
            o.extend([12, 13]);
        }
        o.extend_from_slice(self.pw_fields());
        if self.pw_from.aws() && !self.via.aws() {
            o.extend([12, 13]);
        }
        o
    }

    /// The password choices for this kind and way in.
    fn pw_choices(&self) -> Vec<PwFrom> {
        PwFrom::ALL
            .into_iter()
            .filter(|p| match p {
                PwFrom::AwsIam => self.kind == Kind::Postgres,
                PwFrom::TaskVar => self.via == Via::Ecs || self.pw_from == PwFrom::TaskVar,
                _ => true,
            })
            .collect()
    }

    fn spec(&self) -> Result<(ConnSpec, String), String> {
        let f = |i: usize| self.fields[i].text().trim().to_string();
        let name = f(0);
        if name.is_empty() {
            return Err("give it a name".into());
        }
        let port = if f(2).is_empty() { self.kind.port() } else { f(2).parse().map_err(|_| "the port is a number".to_string())? };
        let redis = self.kind == Kind::Redis;
        let os = self.kind == Kind::OpenSearch;
        // User and database left empty: the password's source may give them
        // (a URL, a secret), else the defaults.
        let sourced = matches!(self.pw_from, PwFrom::AwsSecret | PwFrom::TaskVar | PwFrom::Command);
        if redis && !f(5).is_empty() && f(5).parse::<u32>().is_err() {
            return Err("the Redis database is a number (0, 1…)".into());
        }
        let spec = ConnSpec {
            name,
            kind: self.kind,
            host: if f(1).is_empty() { "localhost".into() } else { f(1) },
            port,
            user: if f(3).is_empty() && !redis && !os && !sourced { "postgres".into() } else { f(3) },
            database: match (redis, f(5).is_empty()) {
                _ if os => f(5),
                (false, true) if sourced => String::new(),
                (true, true) => "0".into(),
                (false, true) => if f(3).is_empty() { "postgres".into() } else { f(3) },
                _ => f(5),
            },
            env: Env(f(F_LABEL)),
            readonly: self.readonly,
            ssl: if redis && self.ssl == Ssl::Prefer { Ssl::Disable } else { self.ssl },
            via: self.via,
            ssh: f(7),
            ec2_instance: f(8),
            ecs_cluster: f(9),
            ecs_service: f(10),
            ecs_container: f(11),
            aws_profile: f(12),
            aws_region: f(13),
            script: self.fields[14].text().trim().to_string(),
            password_from: self.pw_from,
            aws_secret: f(15),
            task_var: f(16),
            password_command: self.fields[17].text().trim().to_string(),
            password: None,
            source: Source::Saved,
        };
        spec.check()?;
        let password = if self.pw_from == PwFrom::Keychain { self.fields[F_PASSWORD].text() } else { String::new() };
        Ok((spec, password))
    }

    /// Switch PostgreSQL / Redis, moving the defaults along.
    fn set_kind(&mut self, k: Kind) {
        if k == self.kind {
            return;
        }
        let old = self.kind;
        self.kind = k;
        let port = self.fields[2].text();
        if port.trim().is_empty() || port.trim() == old.port().to_string() {
            self.fields[2] = TextField::new(&k.port().to_string());
        }
        let user = self.fields[3].text();
        match k {
            Kind::OpenSearch => {
                if user == "postgres" {
                    self.fields[3] = TextField::new("admin");
                }
                if old == Kind::Redis || self.fields[5].text().trim() == "postgres" {
                    self.fields[5] = TextField::default();
                }
                if old == Kind::Redis && self.ssl == Ssl::Disable {
                    self.ssl = Ssl::Prefer;
                }
            }
            Kind::Redis => {
                if user == "postgres" {
                    self.fields[3] = TextField::default();
                }
                if self.fields[5].text().trim().parse::<u32>().is_err() {
                    self.fields[5] = TextField::new("0");
                }
                if self.ssl == Ssl::Prefer {
                    self.ssl = Ssl::Disable;
                }
            }
            Kind::Postgres => {
                if user.is_empty() || (user == "admin" && old == Kind::OpenSearch) {
                    self.fields[3] = TextField::new("postgres");
                }
                if self.fields[5].text().trim().parse::<u32>().is_ok() {
                    self.fields[5] = TextField::default();
                }
            }
        }
    }
}

/// The Redis prompt: a new key, an element to add, a new name, a TTL.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PromptKind {
    NewKey,
    Add,
    Rename,
    Ttl,
}

/// The types a new key can have.
const RTYPES: [&str; 5] = ["string", "hash", "list", "set", "zset"];

struct Prompt {
    kind: PromptKind,
    /// The key it acts on (none for a new key) and its type.
    key: Vec<u8>,
    ty: String,
    fields: Vec<(&'static str, TextField)>,
}

impl Prompt {
    /// The fields an element of a type needs.
    fn item_fields(ty: &str) -> Vec<(&'static str, TextField)> {
        let names: &[&'static str] = match ty {
            "hash" | "stream" => &["field", "value"],
            "zset" => &["member", "score"],
            "set" => &["member"],
            _ => &["value"],
        };
        names.iter().map(|n| (*n, TextField::default())).collect()
    }

    fn new_key(ty: &str) -> Self {
        let mut fields = vec![("key", TextField::default())];
        fields.extend(Self::item_fields(ty));
        Prompt { kind: PromptKind::NewKey, key: Vec::new(), ty: ty.to_string(), fields }
    }

    fn title(&self) -> String {
        match self.kind {
            PromptKind::NewKey => "New key".into(),
            PromptKind::Add => format!("Add to {}", redis::show(&self.key)),
            PromptKind::Rename => format!("Rename {}", redis::show(&self.key)),
            PromptKind::Ttl => format!("TTL of {} (seconds, empty: no expiry)", redis::show(&self.key)),
        }
    }
}

/// Which columns of a Redis value can be edited.
fn redis_col_editable(ty: &str, col: usize) -> bool {
    matches!((ty, col), ("string", 0) | ("hash", _) | ("list", 1) | ("set", 0) | ("zset", _))
}

#[derive(Default)]
pub struct DbView {
    pub open: bool,
    /// The project's connections, then the saved ones.
    specs: Vec<ConnSpec>,
    specs_root: Option<Option<PathBuf>>,
    /// When the files the list came from were last changed (`db::sources`).
    specs_stamp: Vec<Option<std::time::SystemTime>>,
    pub conns: Vec<Conn>,
    /// The connection shown (its id); None: the connections screen.
    active: Option<u64>,
    list_sel: usize,
    /// The connections list, and where each row was (content y).
    list_scroll: Scroll,
    list_pos: Vec<(usize, f32, f32)>,
    form: Option<Form>,
    pub focus: Focus,
    pub filter: TextField,
    pub search: TextField,
    pub cell: TextField,
    next_id: u64,
    /// The detail panel of the selected row.
    pub detail: bool,
    /// Where the object list was drawn (for the wheel).
    objs_rect: Rect,
    /// Passwords typed in the form this session (by connection name), so
    /// connecting does not depend on reading the Keychain back.
    passwords: HashMap<String, String>,
    /// The multi-line editor: the value, its cell (tab id, row, column),
    /// whether it is JSON, the first line and column shown, and where its
    /// text was drawn (x, y, line height, cell width) for clicks.
    pub area: TextField,
    area_cell: Option<(u64, usize, usize)>,
    area_json: bool,
    area_view: (usize, usize),
    area_geom: (f32, f32, f32, f32),
    /// The Redis prompt, when open.
    prompt: Option<Prompt>,
}

impl DbView {
    fn conn(&self) -> Option<&Conn> {
        let id = self.active?;
        self.conns.iter().find(|c| c.id == id)
    }

    fn conn_mut(&mut self) -> Option<&mut Conn> {
        let id = self.active?;
        self.conns.iter_mut().find(|c| c.id == id)
    }

    fn tab_mut(&mut self) -> Option<&mut Tab> {
        let c = self.conn_mut()?;
        let i = c.tab;
        c.tabs.get_mut(i)
    }

    fn tab(&self) -> Option<&Tab> {
        let c = self.conn()?;
        c.tabs.get(c.tab)
    }

    /// The focused text field.
    pub fn field(&mut self) -> Option<&mut TextField> {
        match self.focus {
            Focus::None => None,
            Focus::Filter => Some(&mut self.filter),
            Focus::Search => Some(&mut self.search),
            Focus::Cell => Some(&mut self.cell),
            Focus::Where => self.tab_mut().map(|t| &mut t.where_),
            Focus::Form(i) => self.form.as_mut().and_then(|f| f.fields.get_mut(i)),
            Focus::Area => Some(&mut self.area),
            Focus::Prompt(i) => self.prompt.as_mut().and_then(|p| p.fields.get_mut(i)).map(|f| &mut f.1),
        }
    }

    /// Specs matching the filter.
    fn visible_specs(&self) -> Vec<usize> {
        let q = self.filter.text().trim().to_lowercase();
        (0..self.specs.len())
            .filter(|i| {
                let s = &self.specs[*i];
                q.is_empty() || s.name.to_lowercase().contains(&q) || s.target().to_lowercase().contains(&q) || s.env.label().to_lowercase().contains(&q)
            })
            .collect()
    }

    fn open_conn_of(&self, spec: &ConnSpec) -> Option<u64> {
        self.conns.iter().find(|c| c.spec.name == spec.name && c.spec.source == spec.source).map(|c| c.id)
    }
}

/// The colour of a Redis type's tag.
fn rtype_color(th: &Theme, ty: &str) -> Rgba {
    match ty {
        "string" => th.ansi[2],
        "hash" => th.ansi[4],
        "list" => th.ansi[3],
        "set" => th.ansi[5],
        "zset" => th.ansi[6],
        "stream" => th.ansi[1],
        _ => th.sb_muted,
    }
}

/// The short tag of a Redis type in the key list.
fn rtype_tag(ty: &str) -> &'static str {
    match ty {
        "string" => "STR",
        "hash" => "HASH",
        "list" => "LIST",
        "set" => "SET",
        "zset" => "ZSET",
        "stream" => "STRM",
        _ => "MOD",
    }
}

/// "1.2 MB".
fn human_bytes(n: i64) -> String {
    let f = n as f64;
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", f / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MB", f / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.1} kB", f / 1024.0),
        n => format!("{n} B"),
    }
}

/// What drawing the multi-line editor needs (and moves: its view, where it was).
struct AreaDraw {
    field: TextField,
    cell: Option<(u64, usize, usize)>,
    json: bool,
    view: (usize, usize),
    geom: (f32, f32, f32, f32),
}

/// One line of a value: newlines and tabs shown as symbols.
fn one_line(s: &str) -> String {
    s.chars().map(|c| match c {
        '\n' => '↵',
        '\r' => ' ',
        '\t' => '→',
        c => c,
    }).collect()
}

fn fit(s: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// A JSON value indented, when the text is JSON.
fn pretty_json(s: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(s.trim()).ok()?;
    if !v.is_object() && !v.is_array() {
        return None;
    }
    serde_json::to_string_pretty(&v).ok()
}

/// A line of indented JSON in colours: keys, strings, numbers, literals.
fn json_segs(line: &str, th: &Theme, base: Rgba, muted: Rgba) -> Vec<(String, Rgba, bool)> {
    let chars: Vec<char> = line.chars().collect();
    let mut out: Vec<(String, Rgba, bool)> = Vec::new();
    let mut push = |s: String, c: Rgba| {
        if let Some(last) = out.last_mut().filter(|l| l.1 == c) {
            last.0.push_str(&s);
        } else {
            out.push((s, c, false));
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != '"' {
                j += if chars[j] == '\\' { 2 } else { 1 };
            }
            let j = (j + 1).min(chars.len());
            let s: String = chars[i..j].iter().collect();
            let is_key = chars[j..].iter().find(|c| !c.is_whitespace()) == Some(&':');
            push(s, if is_key { th.ansi[4] } else { th.ansi[2] });
            i = j;
        } else if c == '-' || c.is_ascii_digit() {
            let mut j = i;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || matches!(chars[j], '-' | '+' | '.')) {
                j += 1;
            }
            push(chars[i..j].iter().collect(), th.ansi[3]);
            i = j;
        } else if c.is_ascii_alphabetic() {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_alphabetic() {
                j += 1;
            }
            push(chars[i..j].iter().collect(), th.ansi[5]);
            i = j;
        } else if c.is_whitespace() {
            push(c.to_string(), base);
            i += 1;
        } else {
            push(c.to_string(), muted);
            i += 1;
        }
    }
    if out.is_empty() {
        out.push((String::new(), base, false));
    }
    out
}

/// Coloured segments cut into lines of at most `n` cells.
fn wrap_segs(segs: Vec<(String, Rgba, bool)>, n: usize) -> Vec<Vec<(String, Rgba, bool)>> {
    let n = n.max(1);
    let mut lines = vec![Vec::new()];
    let mut used = 0;
    for (s, c, b) in segs {
        let mut cur = String::new();
        for ch in s.chars() {
            if used == n {
                if !cur.is_empty() {
                    lines.last_mut().expect("line").push((std::mem::take(&mut cur), c, b));
                }
                lines.push(Vec::new());
                used = 0;
            }
            cur.push(ch);
            used += 1;
        }
        if !cur.is_empty() {
            lines.last_mut().expect("line").push((cur, c, b));
        }
    }
    lines
}

/// Words into lines of at most `n` cells (an empty text is one empty line).
fn wrap(s: &str, n: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    for w in s.split(' ') {
        let last = out.last_mut().expect("line");
        let len = last.chars().count();
        if len > 0 && len + 1 + w.chars().count() > n.max(1) {
            out.push(w.to_string());
        } else {
            if len > 0 {
                last.push(' ');
            }
            last.push_str(w);
        }
    }
    out
}

/// "48213" → "48.213" (thousands separated).
fn thousands(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

fn short_count(n: i64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 10_000 => format!("{}k", n / 1000),
        n if n >= 1000 => format!("{:.1}k", n as f64 / 1e3),
        n => n.to_string(),
    }
}

/// Name for a .sql file of a connection.
fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

// ------------------------------------------------------------------- app

impl App {
    pub(super) fn db_visible(&self) -> bool {
        self.db.open && self.layout().is_some_and(|l| !l.term_hidden)
    }

    pub(super) fn db_area(&self) -> Option<Rect> {
        if !self.db.open {
            return None;
        }
        let l = self.layout()?;
        if l.term_hidden {
            return None;
        }
        Some(Self::db_rect(&l))
    }

    fn db_rect(l: &Layout) -> Rect {
        let y = if l.editor.is_some() { l.grid_y } else { l.top };
        Rect { x: l.term.x, y, w: l.term.w, h: l.term.h - y }
    }

    /// ⇧⌘B: the database view, or the terminal again.
    pub(super) fn toggle_db(&mut self) {
        if self.db.open {
            self.db.open = false;
            self.db.focus = Focus::None;
        } else {
            self.db_show();
        }
        self.redraw();
    }

    /// Every second while the panel is open: pick up connections added to
    /// db.toml (or the project's files) by hand. Not while the form is open:
    /// it edits a connection by its place in the list.
    pub(super) fn db_tick(&mut self) {
        if self.db.open && self.db.form.is_none() && self.db_load_specs(false) {
            self.redraw();
        }
    }

    fn db_show(&mut self) {
        if self.terminal_hidden && !self.files.is_empty() {
            self.toggle_terminal();
        }
        self.dock.open = false;
        self.db.open = true;
        self.focus_editor = false;
        self.db_load_specs(false);
    }

    /// Read the project's and the saved connections (again when the project
    /// or one of the files they come from changed).
    fn db_load_specs(&mut self, force: bool) -> bool {
        let root = self.project.clone();
        let stamp: Vec<_> = db::sources(root.as_deref()).iter().map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok()).collect();
        if !force && self.db.specs_root.as_ref() == Some(&root) && self.db.specs_stamp == stamp {
            return false;
        }
        self.db.specs_stamp = stamp;
        let mut specs = root.as_deref().map(db::detect).unwrap_or_default();
        let saved = db::load_saved();
        specs.retain(|d| !saved.iter().any(|s| s.host == d.host && s.port == d.port && s.database == d.database && s.via == d.via));
        specs.extend(saved);
        self.db.specs = specs;
        self.db.specs_root = Some(root);
        self.db.list_sel = self.db.list_sel.min(self.db.specs.len().saturating_sub(1));
        true
    }

    /// Open (or show) the connection of a spec.
    fn db_connect(&mut self, i: usize) {
        let Some(spec) = self.db.specs.get(i).cloned() else { return };
        if let Some(id) = self.db.open_conn_of(&spec) {
            self.db.active = Some(id);
            self.db.form = None;
            self.redraw();
            return;
        }
        self.db_connect_spec(spec);
    }

    fn db_connect_spec(&mut self, mut spec: ConnSpec) -> u64 {
        if spec.password.is_none() && spec.source == Source::Saved {
            spec.password = self.db.passwords.get(&spec.name).cloned();
        }
        self.db.next_id += 1;
        let id = self.db.next_id;
        let worker = db::spawn(id, spec.clone(), self.proxy.clone());
        let rdb: u32 = spec.database.trim().parse().unwrap_or(0);
        let is_redis = spec.kind == Kind::Redis;
        if is_redis {
            worker.tx.send(Req::RKeys { db: rdb, pattern: String::new() }).ok();
        } else {
            worker.tx.send(Req::Objects).ok();
        }
        self.db.conns.push(Conn {
            id,
            spec,
            worker,
            state: State::Connecting,
            objects: Vec::new(),
            tabs: Vec::new(),
            tab: 0,
            obj_sel: None,
            obj_scroll: 0,
            obj_fit: 1,
            rkeys: Vec::new(),
            rdb,
            rdbs: Vec::new(),
            rtruncated: false,
            rpattern: String::new(),
            rloading: is_redis,
        });
        self.db.active = Some(id);
        self.db.form = None;
        self.db.focus = Focus::None;
        self.db.search = TextField::default();
        // OpenSearch: the index (or pattern) of the connection, in Discover.
        let index = self.db.conn().filter(|c| c.is_os()).map(|c| c.spec.database.trim().to_string()).filter(|i| !i.is_empty());
        if let Some(i) = index {
            self.db_open_index(i);
        }
        self.redraw();
        id
    }

    fn db_disconnect(&mut self, id: u64) {
        let dirty = self.db.conns.iter().find(|c| c.id == id).is_some_and(|c| c.tabs.iter().any(|t| t.pending() > 0));
        if dirty && !self.confirm("Close the connection?", "Its tabs have changes that were not committed: they are lost.", "Close") {
            return;
        }
        self.db.conns.retain(|c| c.id != id);
        if self.db.active == Some(id) {
            self.db.active = None;
        }
        self.redraw();
    }

    pub(super) fn on_db(&mut self, ev: db::DbEvent) {
        let db::DbEvent { conn, msg } = ev;
        if let Msg::Tested(res) = msg {
            if let Some(f) = &mut self.db.form {
                f.testing = false;
                f.status = Some(res);
            }
            self.redraw();
            return;
        }
        let mut toast: Option<String> = None;
        let mut reload: Option<u64> = None;
        {
            let Some(c) = self.db.conns.iter_mut().find(|c| c.id == conn) else { return };
            match msg {
                Msg::Connected { version } => c.state = State::Ready(version),
                Msg::Failed(e) => c.state = State::Failed(e),
                Msg::Lost(e) => {
                    c.state = State::Failed(e);
                }
                Msg::Objects(Ok(objs)) => c.objects = objs,
                Msg::Objects(Err(e)) => toast = Some(format!("✗ {}", e.lines().next().unwrap_or(""))),
                Msg::Page { tab, res, ms } => {
                    if let Some(t) = c.tab_by_id(tab) {
                        t.loading = false;
                        t.ms = ms;
                        match res {
                            Ok(g) => {
                                t.results = vec![g];
                                t.result = 0;
                                t.error = None;
                                let rows = t.rows();
                                if let Some((r, col)) = t.sel {
                                    t.sel = if rows == 0 { None } else { Some((r.min(rows - 1), col)) };
                                }
                            }
                            Err(e) => {
                                t.results.clear();
                                t.error = Some(e);
                            }
                        }
                    }
                }
                Msg::Structure { tab, res } => {
                    if let Some(t) = c.tab_by_id(tab) {
                        match res {
                            Ok(s) => t.st = Some(s),
                            Err(e) => t.error = Some(e),
                        }
                    }
                }
                Msg::Run { tab, res, ms } => {
                    if let Some(t) = c.tab_by_id(tab) {
                        t.loading = false;
                        t.ms = ms;
                        t.sel = None;
                        t.scroll = 0;
                        t.hscroll = 0;
                        match res {
                            Ok(gs) => {
                                // Show the last result with rows (else the last one).
                                t.result = gs.iter().rposition(|g| !g.cols.is_empty()).unwrap_or(gs.len().saturating_sub(1));
                                t.results = gs;
                                t.error = None;
                            }
                            Err(e) => {
                                t.results.clear();
                                t.error = Some(e);
                            }
                        }
                    }
                    // A statement may have created or dropped tables (or keys).
                    if c.is_redis() {
                        c.rescan();
                    } else {
                        c.send(Req::Objects);
                    }
                }
                Msg::Exec { tab, res } => {
                    if let Some(t) = c.tab_by_id(tab) {
                        t.loading = false;
                        match res {
                            Ok(m) if t.is_key() => toast = Some(format!("✓ {m}")),
                            Ok(m) => {
                                t.clear_changes();
                                toast = Some(format!("✓ committed · {m}"));
                                reload = Some(tab);
                            }
                            Err(e) => {
                                t.error = None;
                                toast = Some(format!("✗ {}", e.lines().next().unwrap_or("")));
                            }
                        }
                    }
                }
                Msg::Tested(_) => {}
                Msg::OsHits { tab, res, ms } => {
                    if let Some(t) = c.tab_by_id(tab) {
                        t.loading = false;
                        t.ms = ms;
                        match res {
                            Ok((g, meta)) => {
                                t.results = vec![g];
                                t.result = 0;
                                t.error = None;
                                t.os_meta = Some(meta);
                                let rows = t.rows();
                                if let Some((r, col)) = t.sel {
                                    t.sel = if rows == 0 { None } else { Some((r.min(rows - 1), col)) };
                                }
                            }
                            Err(e) => {
                                t.results.clear();
                                t.os_meta = None;
                                t.error = Some(e);
                            }
                        }
                    }
                }
                Msg::RKeys { db, res } => {
                    c.rloading = false;
                    match res {
                        Ok((keys, truncated, dbs)) => {
                            c.rdb = db;
                            c.rkeys = keys;
                            c.rtruncated = truncated;
                            c.rdbs = dbs;
                            c.obj_sel = c.obj_sel.filter(|i| *i < c.rkeys.len());
                        }
                        Err(e) => toast = Some(format!("✗ {}", e.lines().next().unwrap_or(""))),
                    }
                }
                Msg::RValue { tab, key, res, ms } => {
                    let ro = c.spec.readonly;
                    if let Some(t) = c.tab_by_id(tab).filter(|t| t.kind == TabKind::Key(key.clone())) {
                        t.loading = false;
                        t.ms = ms;
                        t.readonly_key = ro;
                        match res {
                            Ok((g, info)) => {
                                t.results = vec![g];
                                t.result = 0;
                                t.error = None;
                                t.rinfo = Some(info);
                                let rows = t.rows();
                                if let Some((r, col)) = t.sel {
                                    t.sel = if rows == 0 { None } else { Some((r.min(rows - 1), col)) };
                                }
                            }
                            Err(e) => {
                                t.results.clear();
                                t.rinfo = None;
                                t.error = Some(e);
                            }
                        }
                    }
                }
            }
        }
        if let Some(t) = toast {
            self.toast(t);
        }
        if let Some(tab) = reload {
            self.db_load_page_of(conn, tab);
        }
        if self.db.open {
            self.redraw();
        }
    }

    /// Open a table or view in a tab (or show its tab).
    fn db_open_obj(&mut self, oi: usize) {
        if self.db.conn().is_some_and(|c| c.is_redis()) {
            self.db_open_key(oi);
            return;
        }
        if self.db.conn().is_some_and(|c| c.is_os()) {
            let Some(c) = self.db.conn_mut() else { return };
            let Some(name) = c.objects.get(oi).map(|o| o.name.clone()) else { return };
            c.obj_sel = Some(oi);
            self.db_open_index(name);
            return;
        }
        let next = self.db.next_id + 1;
        let Some(c) = self.db.conn_mut() else { return };
        let Some(obj) = c.objects.get(oi).cloned() else { return };
        c.obj_sel = Some(oi);
        if let Some(i) = c.tabs.iter().position(|t| t.kind == TabKind::Table(obj.clone())) {
            c.tab = i;
            self.redraw();
            return;
        }
        self.db.next_id = next;
        let tab = Tab::new(next, TabKind::Table(obj.clone()));
        let c = self.db.conn_mut().expect("conn");
        c.tabs.push(tab);
        c.tab = c.tabs.len() - 1;
        c.send(Req::Structure { tab: next, schema: obj.schema.clone(), name: obj.name.clone() });
        let id = c.id;
        self.db_load_page_of(id, next);
    }

    /// OpenSearch: Discover on an index, alias, data stream or pattern (its
    /// tab, or a new one).
    fn db_open_index(&mut self, name: String) {
        let next = self.db.next_id + 1;
        let Some(c) = self.db.conn_mut() else { return };
        if let Some(i) = c.tabs.iter().position(|t| t.kind == TabKind::Index(name.clone())) {
            c.tab = i;
            self.redraw();
            return;
        }
        self.db.next_id = next;
        let c = self.db.conn_mut().expect("conn");
        c.tabs.push(Tab::new(next, TabKind::Index(name.clone())));
        c.tab = c.tabs.len() - 1;
        c.send(Req::Structure { tab: next, schema: String::new(), name });
        let id = c.id;
        self.db_load_page_of(id, next);
    }

    /// (Re)load the page of a table tab (or search again in a Discover one).
    fn db_load_page_of(&mut self, conn: u64, tab: u64) {
        let Some(c) = self.db.conns.iter_mut().find(|c| c.id == conn) else { return };
        let Some(t) = c.tabs.iter_mut().find(|t| t.id == tab) else { return };
        if let TabKind::Index(index) = &t.kind {
            let q = os::Query { index: index.clone(), q: t.where_.text().trim().to_string(), range: t.os_range, sort: t.order.clone(), from: t.offset, size: OS_PAGE };
            t.loading = true;
            t.sql = if q.q.is_empty() { "*".into() } else { q.q.clone() };
            let _ = c.worker.tx.send(Req::OsSearch { tab, q });
            self.redraw();
            return;
        }
        let TabKind::Table(obj) = &t.kind else { return };
        let mut sql = format!("SELECT * FROM {}", obj.qualified());
        let w = t.where_.text();
        if !w.trim().is_empty() {
            sql.push_str(&format!(" WHERE {}", w.trim()));
        }
        if let Some((col, desc)) = &t.order {
            sql.push_str(&format!(" ORDER BY {}{}", db::ident(col), if *desc { " DESC" } else { "" }));
        }
        sql.push_str(&format!(" LIMIT {PAGE} OFFSET {}", t.offset));
        t.loading = true;
        t.sql = sql.clone();
        let _ = c.worker.tx.send(Req::Page { tab, sql });
        self.redraw();
    }

    fn db_reload(&mut self) {
        let Some(c) = self.db.conn() else { return };
        let (id, tab) = (c.id, c.tabs.get(c.tab).map(|t| (t.id, matches!(t.kind, TabKind::Table(_)))));
        if c.is_redis() {
            let key = c.tabs.get(c.tab).and_then(|t| if let TabKind::Key(k) = &t.kind { Some((t.id, k.clone())) } else { None });
            if let Some(c) = self.db.conn_mut() {
                c.rescan();
                if let Some((tab, key)) = key {
                    c.send(Req::RLoad { tab, key });
                }
            }
            self.toast("refreshing");
            return;
        }
        if c.is_os() {
            c.send(Req::OsForget);
            c.send(Req::Objects);
            if let Some(TabKind::Index(ix)) = self.db.tab().map(|t| t.kind.clone()) {
                let tid = self.db.tab().map(|t| t.id).unwrap_or(0);
                c.send(Req::Structure { tab: tid, schema: String::new(), name: ix });
                self.db_load_page_of(id, tid);
            }
            self.toast("refreshing");
            return;
        }
        c.send(Req::Objects);
        if let Some((tid, true)) = tab {
            if self.db.tab().is_some_and(|t| t.pending() > 0)
                && !self.confirm("Reload the table?", "The changes that were not committed are lost.", "Reload")
            {
                return;
            }
            if let Some(t) = self.db.tab_mut() {
                t.clear_changes();
            }
            if let Some(TabKind::Table(o)) = self.db.tab().map(|t| t.kind.clone()) {
                if let Some(c) = self.db.conn() {
                    c.send(Req::Structure { tab: tid, schema: o.schema, name: o.name });
                }
            }
            self.db_load_page_of(id, tid);
        }
        self.toast("refreshing");
    }

    /// The SQL that commits a table tab's pending changes.
    fn db_changes_sql(&self) -> Result<String, String> {
        let t = self.db.tab().ok_or("no table")?;
        let TabKind::Table(obj) = &t.kind else { return Err("not a table".into()) };
        let g = t.grid().ok_or("nothing loaded")?;
        let st = t.st.as_ref().ok_or("the table's structure is still loading")?;
        let q = obj.qualified();
        let page = g.rows.len();
        let key = |r: usize| -> Result<String, String> {
            if st.pk.is_empty() {
                return Err(format!("{} has no primary key: change its rows with SQL", obj.name));
            }
            let parts: Result<Vec<String>, String> = st
                .pk
                .iter()
                .map(|k| {
                    let ci = g.cols.iter().position(|c| c == k).ok_or(format!("the key column {k} is not in the result"))?;
                    let v = g.rows[r][ci].as_deref();
                    Ok(match v {
                        Some(v) => format!("{} = {}", db::ident(k), db::literal(Some(v))),
                        None => format!("{} IS NULL", db::ident(k)),
                    })
                })
                .collect();
            Ok(parts?.join(" AND "))
        };
        let mut out: Vec<String> = Vec::new();
        for r in &t.deleted {
            if *r < page {
                out.push(format!("DELETE FROM {q} WHERE {}", key(*r)?));
            }
        }
        let mut rows: Vec<usize> = t.edits.keys().map(|(r, _)| *r).filter(|r| *r < page && !t.deleted.contains(r)).collect();
        rows.sort();
        rows.dedup();
        for r in rows {
            let mut cols: Vec<usize> = t.edits.keys().filter(|(rr, _)| *rr == r).map(|(_, c)| *c).collect();
            cols.sort();
            let set: Vec<String> = cols.iter().map(|c| format!("{} = {}", db::ident(&g.cols[*c]), db::literal(t.edits[&(r, *c)].as_deref()))).collect();
            out.push(format!("UPDATE {q} SET {} WHERE {}", set.join(", "), key(r)?));
        }
        for n in 0..t.inserted {
            let r = page + n;
            let mut cols: Vec<usize> = t.edits.keys().filter(|(rr, _)| *rr == r).map(|(_, c)| *c).collect();
            cols.sort();
            if cols.is_empty() {
                out.push(format!("INSERT INTO {q} DEFAULT VALUES"));
            } else {
                let names: Vec<String> = cols.iter().map(|c| db::ident(&g.cols[*c])).collect();
                let vals: Vec<String> = cols.iter().map(|c| db::literal(t.edits[&(r, *c)].as_deref())).collect();
                out.push(format!("INSERT INTO {q} ({}) VALUES ({})", names.join(", "), vals.join(", ")));
            }
        }
        Ok(out.join(";\n"))
    }

    fn db_commit(&mut self) {
        self.db_cell_done(false);
        let Some(t) = self.db.tab() else { return };
        if t.pending() == 0 {
            return;
        }
        let sql = match self.db_changes_sql() {
            Ok(s) => s,
            Err(e) => {
                self.toast(format!("✗ {e}"));
                return;
            }
        };
        let Some(c) = self.db.conn() else { return };
        if c.spec.env.is_production() {
            let n = t.pending();
            if !self.confirm(&format!("Commit {n} change(s) to production?"), &format!("{}:\n\n{}", c.spec.name, fit(&sql, 600)), "Commit") {
                return;
            }
        }
        let Some(c) = self.db.conn() else { return };
        let tid = c.tabs[c.tab].id;
        c.send(Req::Exec { tab: tid, sql });
        if let Some(t) = self.db.tab_mut() {
            t.loading = true;
        }
        self.redraw();
    }

    fn db_discard(&mut self) {
        self.db.focus = Focus::None;
        if let Some(t) = self.db.tab_mut() {
            let rows = t.page_rows();
            t.clear_changes();
            if let Some((r, c)) = t.sel {
                t.sel = if rows == 0 { None } else { Some((r.min(rows - 1), c)) };
            }
        }
        self.redraw();
    }

    /// Start editing the selected cell (with `text` typed, or its value).
    fn db_cell_edit(&mut self, typed: Option<&str>) {
        let Some(t) = self.db.tab() else { return };
        if !t.editable() {
            return;
        }
        let Some((r, c)) = t.sel else { return };
        if t.deleted.contains(&r) || t.is_key() && !redis_col_editable(t.rtype(), c) {
            return;
        }
        let (v, _) = t.value(r, c);
        // JSON and values of several lines get the multi-line editor.
        if typed.is_none() {
            let name = t.grid().and_then(|g| g.cols.get(c)).cloned().unwrap_or_default();
            let ty = t.st.as_ref().and_then(|s| s.columns.iter().find(|x| x.name == name)).map(|x| x.ty.clone()).unwrap_or_default();
            let text = v.clone().unwrap_or_default();
            let json = ty.starts_with("json") || (ty.is_empty() && pretty_json(&text).is_some());
            if json || text.contains('\n') {
                let shown = if json { pretty_json(&text).unwrap_or(text) } else { text };
                let tid = t.id;
                self.db.area = TextField::multiline(&shown);
                self.db.area_cell = Some((tid, r, c));
                self.db.area_json = json;
                self.db.area_view = (0, 0);
                self.db.focus = Focus::Area;
                self.db.detail = true;
                self.redraw();
                return;
            }
        }
        self.db.cell = match typed {
            Some(s) => TextField::new(s),
            None => TextField::selected(&v.unwrap_or_default()),
        };
        self.db.focus = Focus::Cell;
        self.redraw();
    }

    /// Finish editing a cell: keep the value (unless `cancel`).
    pub(super) fn db_cell_done(&mut self, cancel: bool) {
        if self.db.focus != Focus::Cell {
            return;
        }
        self.db.focus = Focus::None;
        if cancel {
            return;
        }
        let text = self.db.cell.text();
        if let Some((r, c)) = self.db.tab().filter(|t| t.is_key()).and_then(|t| t.sel) {
            self.db_key_write(r, c, text);
            return;
        }
        if let Some(t) = self.db.tab_mut() {
            if let Some((r, c)) = t.sel {
                let orig = t.grid().and_then(|g| g.rows.get(r)).and_then(|row| row.get(c)).cloned();
                match orig {
                    // Back to what it was: not a change.
                    Some(o) if o.as_deref() == Some(text.as_str()) => {
                        t.edits.remove(&(r, c));
                    }
                    _ => {
                        t.edits.insert((r, c), Some(text));
                    }
                }
            }
        }
    }

    /// Keep what the multi-line editor holds as the cell's new value.
    /// JSON must parse (it is stored compact); returns false when it does not.
    fn db_area_apply(&mut self) -> bool {
        let Some((tid, r, c)) = self.db.area_cell else { return true };
        let text = self.db.area.text();
        let value = if self.db.area_json {
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(v) => v.to_string(),
                Err(e) => {
                    self.toast(format!("✗ not valid JSON: line {}, column {}", e.line(), e.column()));
                    return false;
                }
            }
        } else {
            text
        };
        let json = self.db.area_json;
        if let Some(t) = self.db.tab().filter(|t| t.id == tid && t.is_key()) {
            // The same JSON (only indented differently) is not a change.
            let orig = t.grid().and_then(|g| g.rows.get(r)).and_then(|row| row.get(c)).cloned().flatten();
            let same = json && orig.as_deref().and_then(|o| serde_json::from_str::<serde_json::Value>(o).ok()).map(|v| v.to_string()).as_deref() == Some(value.as_str());
            self.db_area_close();
            if !same {
                self.db_key_write(r, c, value);
            }
            return true;
        }
        if let Some(t) = self.db.tab_mut().filter(|t| t.id == tid) {
            let orig = t.grid().and_then(|g| g.rows.get(r)).and_then(|row| row.get(c)).cloned();
            let same = match &orig {
                Some(Some(o)) if json => serde_json::from_str::<serde_json::Value>(o).ok().map(|v| v.to_string()).as_deref() == Some(value.as_str()),
                Some(Some(o)) => *o == value,
                _ => false,
            };
            if same {
                t.edits.remove(&(r, c));
            } else {
                t.edits.insert((r, c), Some(value));
            }
        }
        self.db_area_close();
        true
    }

    fn db_area_close(&mut self) {
        self.db.area_cell = None;
        self.db.area = TextField::default();
        if self.db.focus == Focus::Area {
            self.db.focus = Focus::None;
        }
        self.redraw();
    }

    /// Indent the JSON being edited (when it parses).
    fn db_area_format(&mut self) {
        if !self.db.area_json {
            return;
        }
        match pretty_json(&self.db.area.text()) {
            Some(p) => {
                self.db.area = TextField::multiline(&p);
                self.db.area_view = (0, 0);
            }
            None => self.toast("✗ not valid JSON: nothing to format"),
        }
        self.redraw();
    }

    fn db_set_null(&mut self) {
        if let Some(t) = self.db.tab_mut() {
            if !t.editable() || t.is_key() {
                return;
            }
            if let Some((r, c)) = t.sel {
                let orig_null = t.grid().and_then(|g| g.rows.get(r)).and_then(|row| row.get(c)).is_some_and(|v| v.is_none());
                if orig_null {
                    t.edits.remove(&(r, c));
                } else {
                    t.edits.insert((r, c), None);
                }
            }
        }
        self.redraw();
    }

    fn db_toggle_delete(&mut self) {
        if self.db.tab().is_some_and(|t| t.is_key()) {
            self.db_key_delete_row();
            return;
        }
        let Some(t) = self.db.tab_mut() else { return };
        if !t.editable() {
            return;
        }
        let Some((r, c)) = t.sel else { return };
        let page = t.page_rows();
        if r >= page {
            // A new row: drop it (and move the later ones' edits up).
            let n = r - page;
            let edits: HashMap<(usize, usize), Option<String>> = t
                .edits
                .drain()
                .filter(|((rr, _), _)| *rr != r)
                .map(|((rr, cc), v)| if rr > r { ((rr - 1, cc), v) } else { ((rr, cc), v) })
                .collect();
            t.edits = edits;
            t.inserted -= 1;
            let rows = t.rows();
            t.sel = if rows == 0 { None } else { Some(((page + n).min(rows - 1), c)) };
        } else if !t.deleted.remove(&r) {
            t.deleted.insert(r);
        }
        self.redraw();
    }

    fn db_add_row(&mut self) {
        if self.db.tab().is_some_and(|t| t.is_key()) {
            self.db_prompt_open(PromptKind::Add);
            return;
        }
        let Some(t) = self.db.tab_mut() else { return };
        if !t.editable() || t.grid().is_none() {
            return;
        }
        t.inserted += 1;
        let r = t.rows() - 1;
        t.sel = Some((r, 0));
        t.reveal();
        self.redraw();
    }

    fn db_copy(&mut self, text: String, what: &str) {
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            Ok(()) => self.toast(format!("copied {what}")),
            Err(e) => self.toast(format!("clipboard: {e}")),
        }
    }

    /// A .sql file for the shown connection, opened in the editor.
    fn db_new_query(&mut self) {
        let Some(c) = self.db.conn() else {
            self.toast("open a connection first");
            return;
        };
        let name = c.spec.name.clone();
        let redis = c.is_redis();
        let os = c.is_os();
        let dir = match &self.project {
            Some(p) => p.join(".wicterm/queries"),
            None => dirs::home_dir().unwrap_or_default().join(".config/wicterm/queries"),
        };
        let path = dir.join(format!("{}.{}", slug(&name), if redis { "redis" } else if os { "opensearch" } else { "sql" }));
        if !path.exists() {
            let _ = std::fs::create_dir_all(&dir);
            let head = if os {
                format!(
                    "# connection: {name}\n# ⌘↵ runs the request under the cursor (or those of the selected lines) · results below\n# Dev Tools syntax: a method and a path, then a JSON body.\n\nGET _cluster/health\n\nGET _cat/indices?s=index\n\nPOST {}/_search\n{{\n  \"size\": 20,\n  \"query\": {{ \"query_string\": {{ \"query\": \"*\" }} }}\n}}\n",
                    if c.spec.database.trim().is_empty() { "*" } else { c.spec.database.trim() }
                )
            } else if redis {
                format!("# connection: {name}\n# ⌘↵ runs the command under the cursor (or the selected lines) · results below\n\n")
            } else {
                format!("-- connection: {name}\n-- ⌘↵ runs the statement under the cursor (or the selection) · results below\n\n")
            };
            if let Err(e) = std::fs::write(&path, head) {
                self.toast(format!("✗ {e}"));
                return;
            }
        }
        if self.open_file(&path) {
            self.focus_editor = true;
            if let Some(ed) = self.files.get_mut(self.active_file) {
                let end = ed.rope.len_chars();
                ed.set_cursor(end, false);
            }
        }
        self.redraw();
    }

    /// ⌘↵ in a .sql file: run the statement under the cursor (or the
    /// selection) on its connection ("-- connection: NAME" on top, else the
    /// one shown) and show the results.
    pub(super) fn db_run_editor(&mut self) -> bool {
        let Some(ed) = self.files.get(self.active_file) else { return false };
        let ext = ed.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if ext != "sql" && ext != "redis" && ext != "opensearch" {
            return false;
        }
        let redis_file = ext == "redis";
        let os_file = ext == "opensearch";
        let text = ed.text();
        let sql = match ed.selection() {
            Some((s, e)) if e > s && redis_file => {
                // Whole lines of the selection.
                let (a, b) = (ed.rope.char_to_line(s), ed.rope.char_to_line(e.saturating_sub(1).max(s)));
                (a..=b).map(|l| ed.rope.line(l).to_string()).collect()
            }
            Some((s, e)) if e > s && os_file => {
                // From the request the selection starts in to its last line.
                let (a, b) = (ed.rope.char_to_line(s), ed.rope.char_to_line(e.saturating_sub(1).max(s)));
                let a = (0..=a).rev().find(|l| os::starts_request(&ed.rope.line(*l).to_string())).unwrap_or(a);
                (a..=b).map(|l| ed.rope.line(l).to_string()).collect()
            }
            Some((s, e)) if e > s => ed.rope.slice(s..e).to_string(),
            _ if redis_file => ed.rope.line(ed.rope.char_to_line(ed.cursor.min(ed.rope.len_chars()))).to_string(),
            _ if os_file => {
                // The request under the cursor: its line and its body.
                let lines: Vec<String> = text.lines().map(String::from).collect();
                let at = ed.rope.char_to_line(ed.cursor.min(ed.rope.len_chars())).min(lines.len().saturating_sub(1));
                match (0..=at).rev().find(|l| lines.get(*l).is_some_and(|x| os::starts_request(x))) {
                    Some(a) => {
                        let b = (a + 1..lines.len()).find(|l| os::starts_request(&lines[*l])).unwrap_or(lines.len());
                        lines[a..b].join("\n")
                    }
                    None => String::new(),
                }
            }
            _ => {
                let (a, b) = db::statement_at(&text, ed.cursor);
                text.chars().skip(a).take(b - a).collect()
            }
        };
        let path = ed.path.clone();
        let is_comment = |l: &str| l.trim().is_empty() || l.trim().starts_with('#') || l.trim().starts_with("//");
        if sql.trim().is_empty() || (redis_file || os_file) && sql.lines().all(is_comment) {
            self.toast(if redis_file { "no command under the cursor" } else if os_file { "no request under the cursor: a line like GET _cat/indices starts one" } else { "no statement under the cursor" });
            return true;
        }
        let wanted = text.lines().take(5).find_map(|l| l.trim().strip_prefix("-- connection:").or_else(|| l.trim().strip_prefix("# connection:")).map(|n| n.trim().to_string()));
        self.db_load_specs(false);
        let mut conn = wanted.as_ref().and_then(|n| self.db.conns.iter().find(|c| &c.spec.name == n).map(|c| c.id));
        if conn.is_none() {
            if let Some(i) = wanted.as_ref().and_then(|n| self.db.specs.iter().position(|s| &s.name == n)) {
                let spec = self.db.specs[i].clone();
                conn = Some(self.db_connect_spec(spec));
            }
        }
        let conn = conn.or(self.db.active).or_else(|| self.db.conns.last().map(|c| c.id));
        let Some(conn) = conn else {
            self.toast("no connection: open one in the database view (⇧⌘B) or name it on top: -- connection: NAME");
            return true;
        };
        let want = if redis_file { Kind::Redis } else if os_file { Kind::OpenSearch } else { Kind::Postgres };
        if self.db.conns.iter().find(|c| c.id == conn).is_some_and(|c| c.spec.kind != want) {
            self.toast(format!("this is a{} {} file: name a {} connection on top ({} connection: NAME)", if os_file { "n" } else { "" }, if want == Kind::Postgres { "SQL" } else { want.label() }, want.label(), if want == Kind::Postgres { "--" } else { "#" }));
            return true;
        }
        // Changes to production ask first (read-only ones are refused by the worker).
        if os_file {
            if let Some(c) = self.db.conns.iter().find(|c| c.id == conn).filter(|c| c.spec.env.is_production() && !c.spec.readonly) {
                let writes: Vec<String> = os::requests(&sql).unwrap_or_default().iter().filter(|r| !os::is_read(&r.method, &r.path)).map(|r| r.line()).collect();
                if !writes.is_empty() && !self.confirm("Change OpenSearch in production?", &format!("{}:\n\n{}", c.spec.name, fit(&writes.join("\n"), 600)), "Run") {
                    return true;
                }
            }
        }
        let next = self.db.next_id + 1;
        let c = self.db.conns.iter_mut().find(|c| c.id == conn).expect("conn");
        let ti = match c.tabs.iter().position(|t| t.kind == TabKind::Query(path.clone())) {
            Some(i) => i,
            None => {
                c.tabs.push(Tab::new(next, TabKind::Query(path.clone())));
                c.tabs.len() - 1
            }
        };
        if c.tabs[ti].id == next {
            self.db.next_id = next;
        }
        let c = self.db.conns.iter_mut().find(|c| c.id == conn).expect("conn");
        c.tab = ti;
        let t = &mut c.tabs[ti];
        t.loading = true;
        t.sql = sql.trim().to_string();
        let tid = t.id;
        if redis_file {
            c.send(Req::RRun { tab: tid, text: sql });
        } else if os_file {
            c.send(Req::OsRun { tab: tid, text: sql });
        } else {
            c.send(Req::Run { tab: tid, sql });
        }
        self.db.active = Some(conn);
        if !self.db.open {
            self.db.open = true;
            self.dock.open = false;
            if self.terminal_hidden {
                self.toggle_terminal();
            }
        }
        self.redraw();
        true
    }

    fn db_cancel(&mut self) {
        if let Some(c) = self.db.conn() {
            c.worker.cancel.cancel();
            self.toast("cancelling…");
        }
    }

    // ------------------------------------------------------------ form

    fn db_form_new(&mut self) {
        let spec = ConnSpec { host: "localhost".into(), port: 5432, user: "postgres".into(), ..Default::default() };
        self.db.form = Some(Form::from(&spec, None, String::new()));
        self.db.focus = Focus::Form(0);
        self.redraw();
    }

    fn db_form_edit(&mut self, i: usize) {
        let Some(spec) = self.db.specs.get(i).cloned() else { return };
        let saved = spec.source == Source::Saved;
        let password = if saved { self.db.passwords.get(&spec.name).cloned().or_else(|| db::keychain_get(&spec.name)).unwrap_or_default() } else { spec.password.clone().unwrap_or_default() };
        self.db.form = Some(Form::from(&spec, saved.then_some(i), password));
        self.db.focus = Focus::Form(0);
        self.redraw();
    }

    fn db_form_save(&mut self, connect: bool) {
        let Some(f) = &self.db.form else { return };
        let (spec, password) = match f.spec() {
            Ok(x) => x,
            Err(e) => {
                if let Some(f) = &mut self.db.form {
                    f.status = Some(Err(e));
                }
                self.redraw();
                return;
            }
        };
        let editing = f.editing;
        let mut saved = db::load_saved();
        let old_name = editing.and_then(|i| self.db.specs.get(i)).map(|s| s.name.clone());
        if saved.iter().any(|s| s.name == spec.name && Some(&s.name) != old_name.as_ref()) {
            if let Some(f) = &mut self.db.form {
                f.status = Some(Err(format!("there is already a connection named “{}”", spec.name)));
            }
            self.redraw();
            return;
        }
        match old_name.as_ref().and_then(|n| saved.iter().position(|s| &s.name == n)) {
            Some(i) => saved[i] = spec.clone(),
            None => saved.push(spec.clone()),
        }
        if let Some(old) = old_name.clone().filter(|o| *o != spec.name) {
            db::keychain_delete(&old);
        }
        if let Some(old) = old_name.as_ref() {
            self.db.passwords.remove(old);
        }
        self.db.passwords.insert(spec.name.clone(), password.clone());
        let res = db::keychain_set(&spec.name, &password).and_then(|_| db::save_all(&saved));
        if let Err(e) = res {
            if let Some(f) = &mut self.db.form {
                f.status = Some(Err(e));
            }
            self.redraw();
            return;
        }
        self.db.form = None;
        self.db.focus = Focus::None;
        self.db_load_specs(true);
        if let Some(i) = self.db.specs.iter().position(|s| s.name == spec.name && s.source == Source::Saved) {
            self.db.list_sel = i;
            if connect {
                self.db_connect(i);
            }
        }
        self.toast(format!("saved {}", spec.name));
        self.redraw();
    }

    fn db_form_test(&mut self) {
        let Some(f) = &mut self.db.form else { return };
        match f.spec() {
            Ok((spec, pw)) => {
                f.testing = true;
                f.status = None;
                db::test(spec, Some(pw), self.proxy.clone());
            }
            Err(e) => f.status = Some(Err(e)),
        }
        self.redraw();
    }

    fn db_delete_spec(&mut self, i: usize) {
        let Some(spec) = self.db.specs.get(i).cloned() else { return };
        if spec.source != Source::Saved {
            self.toast("this connection comes from the project's files");
            return;
        }
        if !self.confirm(&format!("Delete connection “{}”?", spec.name), "Its saved password is removed from the Keychain.", "Delete") {
            return;
        }
        let saved: Vec<ConnSpec> = db::load_saved().into_iter().filter(|s| s.name != spec.name).collect();
        db::keychain_delete(&spec.name);
        if let Err(e) = db::save_all(&saved) {
            self.toast(format!("✗ {e}"));
        }
        self.db_load_specs(true);
        self.redraw();
    }

    // ----------------------------------------------------------- input

    pub(super) fn db_click(&mut self, h: DbHit) {
        let double = self.click_double;
        if self.db.focus == Focus::Cell && !matches!(h, DbHit::Cell(..)) {
            self.db_cell_done(false);
        }
        let focus_before = self.db.focus;
        self.db.focus = Focus::None;
        match h {
            DbHit::Spec(i) => {
                self.db.list_sel = i;
                if double {
                    self.db_connect(i);
                }
            }
            DbHit::New => self.db_form_new(),
            DbHit::Edit(i) => {
                self.db.active = None;
                self.db_form_edit(i);
            }
            DbHit::Delete(i) => self.db_delete_spec(i),
            DbHit::Close => self.toggle_db(),
            DbHit::Filter => self.db.focus = Focus::Filter,
            DbHit::FormField(i) => self.db.focus = Focus::Form(i),
            DbHit::FormLabel(l) => {
                if let Some(f) = &mut self.db.form {
                    if Env(l.clone()).is_production() {
                        f.readonly = true;
                    }
                    f.fields[F_LABEL] = TextField::new(&l);
                }
            }
            DbHit::FormVia(via) => {
                if let Some(f) = &mut self.db.form {
                    f.via = via;
                    if f.pw_from == PwFrom::TaskVar && via != Via::Ecs {
                        f.pw_from = PwFrom::Keychain;
                    }
                    f.status = None;
                    if let Some(i) = f.via_fields().first() {
                        self.db.focus = Focus::Form(*i);
                    }
                }
            }
            DbHit::FormPw(p) => {
                if let Some(f) = &mut self.db.form {
                    f.pw_from = p;
                    f.status = None;
                    if let Some(i) = f.pw_fields().first() {
                        self.db.focus = Focus::Form(*i);
                    }
                }
            }
            DbHit::FormSsl => {
                if let Some(f) = &mut self.db.form {
                    let i = Ssl::ALL.iter().position(|s| *s == f.ssl).unwrap_or(0);
                    f.ssl = Ssl::ALL[(i + 1) % Ssl::ALL.len()];
                }
            }
            DbHit::FormReadonly => {
                if let Some(f) = &mut self.db.form {
                    f.readonly = !f.readonly;
                }
            }
            DbHit::FormTest => self.db_form_test(),
            DbHit::FormSave => self.db_form_save(true),
            DbHit::FormCancel => self.db.form = None,
            DbHit::Open(id) => self.db.active = Some(id),
            DbHit::Home => self.db.active = None,
            DbHit::Obj(i) => self.db_open_obj(i),
            DbHit::Search => self.db.focus = Focus::Search,
            DbHit::Tab(i) => {
                if let Some(c) = self.db.conn_mut() {
                    c.tab = i.min(c.tabs.len().saturating_sub(1));
                }
            }
            DbHit::TabClose(i) => self.db_close_tab(i),
            DbHit::Mode(s) => {
                if let Some(t) = self.db.tab_mut() {
                    t.structure = s;
                }
            }
            DbHit::Where => self.db.focus = Focus::Where,
            DbHit::Cell(r, c) => {
                let editing_same = focus_before == Focus::Cell && self.db.tab().and_then(|t| t.sel) == Some((r, c));
                if editing_same {
                    self.db.focus = Focus::Cell;
                } else {
                    if let Some(t) = self.db.tab_mut() {
                        t.sel = Some((r, c));
                    }
                    self.db.detail = true;
                    if double {
                        self.db_cell_edit(None);
                    }
                }
            }
            DbHit::Header(c) => {
                let ok = self.db.tab().is_some_and(|t| t.pending() == 0)
                    || self.confirm("Sort again?", "The changes that were not committed are lost.", "Sort");
                let tab = self.db.tab_mut().filter(|t| t.browsable());
                if let (true, Some(t)) = (ok, tab) {
                    let name = t.grid().and_then(|g| g.cols.get(c)).cloned().unwrap_or_default();
                    t.order = match &t.order {
                        Some((n, false)) if *n == name => Some((name, true)),
                        Some((n, true)) if *n == name => None,
                        _ => Some((name, false)),
                    };
                    t.offset = 0;
                    t.clear_changes();
                    let tid = t.id;
                    let cid = self.db.active.unwrap_or(0);
                    self.db_load_page_of(cid, tid);
                }
            }
            DbHit::Page(d) => self.db_page(d),
            DbHit::Commit => self.db_commit(),
            DbHit::Discard => self.db_discard(),
            DbHit::CopySql => match self.db_changes_sql() {
                Ok(s) => self.db_copy(format!("{s};"), "SQL"),
                Err(e) => self.toast(format!("✗ {e}")),
            },
            DbHit::AddRow => self.db_add_row(),
            DbHit::Refresh => {
                if self.db.active.is_some() {
                    self.db_reload();
                } else {
                    self.db_load_specs(true);
                }
            }
            DbHit::NewQuery => self.db_new_query(),
            DbHit::Disconnect => {
                if let Some(id) = self.db.active {
                    self.db_disconnect(id);
                }
            }
            DbHit::Retry => {
                if let Some(c) = self.db.conn() {
                    let spec = c.spec.clone();
                    let id = c.id;
                    self.db.conns.retain(|c| c.id != id);
                    self.db_connect_spec(spec);
                }
            }
            DbHit::Result(i) => {
                if let Some(t) = self.db.tab_mut() {
                    t.result = i.min(t.results.len().saturating_sub(1));
                    t.sel = None;
                    t.scroll = 0;
                    t.hscroll = 0;
                }
            }
            DbHit::DetailClose => {
                if self.db.area_cell.is_some() {
                    self.db_area_close();
                } else {
                    self.db.detail = false;
                }
            }
            DbHit::Area => {
                let (gx, gy, lh, cw) = self.db.area_geom;
                let line = ((self.mouse.1 - gy).max(0.0) / lh) as usize + self.db.area_view.0;
                let col = ((self.mouse.0 - gx).max(0.0) / cw).round() as usize + self.db.area_view.1;
                self.db.area.set_line_col(line, col);
                self.db.focus = Focus::Area;
            }
            DbHit::AreaApply => {
                if !self.db_area_apply() {
                    self.db.focus = Focus::Area;
                }
            }
            DbHit::AreaCancel => self.db_area_close(),
            DbHit::FormKind(k) => {
                if let Some(f) = &mut self.db.form {
                    f.set_kind(k);
                }
            }
            DbHit::RDb(d) => {
                if let Some(c) = self.db.conn_mut() {
                    let to = (c.rdb as i64 + d as i64).clamp(0, 15) as u32;
                    if to != c.rdb {
                        c.rdb = to;
                        c.rkeys.clear();
                        c.obj_sel = None;
                        c.obj_scroll = 0;
                        c.rescan();
                    }
                }
            }
            DbHit::RNewKey => self.db_prompt_open(PromptKind::NewKey),
            DbHit::RAdd => self.db_prompt_open(PromptKind::Add),
            DbHit::RRename => self.db_prompt_open(PromptKind::Rename),
            DbHit::RTtl => self.db_prompt_open(PromptKind::Ttl),
            DbHit::RDeleteKey => self.db_key_delete(),
            DbHit::PromptField(i) => {
                if i != usize::MAX {
                    self.db.focus = Focus::Prompt(i);
                } else {
                    self.db.focus = focus_before;
                }
            }
            DbHit::PromptType(i) => {
                if let Some(p) = &mut self.db.prompt {
                    let key = p.fields.first().map(|f| f.1.clone()).unwrap_or_default();
                    *p = Prompt::new_key(RTYPES[i]);
                    p.fields[0].1 = key;
                }
                self.db.focus = Focus::Prompt(0);
            }
            DbHit::PromptOk => self.db_prompt_apply(),
            DbHit::PromptCancel => self.db.prompt = None,
            DbHit::AreaFormat => {
                self.db_area_format();
                self.db.focus = Focus::Area;
            }
            DbHit::OsRange(i) => {
                if let (Some(t), Some(r)) = (self.db.tab_mut(), OS_RANGES.get(i)) {
                    t.os_range = r.1;
                }
                self.db_search_again();
            }
            DbHit::OsBucket(i) => {
                if let Some(t) = self.db.tab_mut() {
                    if let Some((at, step)) = t.os_meta.as_ref().and_then(|m| m.buckets.get(i).map(|b| (b.0, m.interval))) {
                        t.os_range = Range::Between(at, at + step - 1);
                    }
                }
                self.db_search_again();
            }
        }
        self.redraw();
    }

    fn db_close_tab(&mut self, i: usize) {
        let dirty = self.db.conn().and_then(|c| c.tabs.get(i)).is_some_and(|t| t.pending() > 0);
        if dirty && !self.confirm("Close the tab?", "Its changes that were not committed are lost.", "Close") {
            return;
        }
        if let Some(c) = self.db.conn_mut() {
            if i < c.tabs.len() {
                c.tabs.remove(i);
                if c.tab >= i && c.tab > 0 {
                    c.tab -= 1;
                }
            }
        }
        self.db.focus = Focus::None;
        self.redraw();
    }

    /// A Discover tab from its first page (its query or range changed).
    fn db_search_again(&mut self) {
        let Some(t) = self.db.tab_mut().filter(|t| matches!(t.kind, TabKind::Index(_))) else { return };
        t.offset = 0;
        t.sel = None;
        t.scroll = 0;
        let tid = t.id;
        let cid = self.db.active.unwrap_or(0);
        self.db_load_page_of(cid, tid);
    }

    fn db_page(&mut self, d: i8) {
        let Some(t) = self.db.tab() else { return };
        if !t.browsable() {
            return;
        }
        let os_tab = matches!(t.kind, TabKind::Index(_));
        let size = if os_tab { OS_PAGE } else { PAGE };
        if d > 0 && t.page_rows() < size || d < 0 && t.offset == 0 {
            return;
        }
        if os_tab && d > 0 {
            let total = t.os_meta.as_ref().map(|m| m.total as usize).unwrap_or(0);
            if t.offset + size >= total {
                return;
            }
            if t.offset + 2 * size > os::MAX_WINDOW {
                self.toast(format!("the first {} documents only: narrow the query or the time range", thousands(os::MAX_WINDOW as i64)));
                return;
            }
        }
        if t.pending() > 0 && !self.confirm("Change page?", "The changes that were not committed are lost.", "Change") {
            return;
        }
        let Some(t) = self.db.tab_mut() else { return };
        t.offset = if d > 0 { t.offset + size } else { t.offset.saturating_sub(size) };
        t.clear_changes();
        t.sel = None;
        t.scroll = 0;
        let tid = t.id;
        let cid = self.db.active.unwrap_or(0);
        self.db_load_page_of(cid, tid);
    }

    /// Wheel over the view. Returns false outside it.
    pub(super) fn db_scroll(&mut self, x: f32, y: f32, n: i32) -> bool {
        if !self.db_area().is_some_and(|a| a.contains(x, y)) {
            return false;
        }
        if self.db.form.as_mut().is_some_and(|f| f.scroll.wheel(x, y, n)) || (self.db.active.is_none() && self.db.list_scroll.wheel(x, y, n)) {
            self.redraw();
            return true;
        }
        let shift = self.mods.shift_key();
        let over_objs = matches!(self.sidebar_hit(x, y), Some(Hit::Db(DbHit::Obj(_)))) || self.db.objs_rect.contains(x, y);
        if let Some(c) = self.db.conn_mut() {
            if over_objs {
                let n_objs = if c.is_redis() { c.rkeys.len() } else { c.objects.len() };
                let max = n_objs.saturating_sub(c.obj_fit.max(1));
                c.obj_scroll = ((c.obj_scroll as i64 - n as i64).max(0) as usize).min(max);
            } else if let Some(t) = c.tabs.get_mut(c.tab) {
                if t.detail_rect.contains(x, y) {
                    t.detail_scroll = (t.detail_scroll as i64 - n as i64).max(0) as usize;
                } else if t.structure {
                    t.struct_scroll = (t.struct_scroll as i64 - n as i64).max(0) as usize;
                } else if shift {
                    let max = t.cols().saturating_sub(1);
                    t.hscroll = ((t.hscroll as i64 - n as i64).max(0) as usize).min(max);
                } else {
                    let max = t.rows().saturating_sub(t.fit.max(1));
                    t.scroll = ((t.scroll as i64 - n as i64).max(0) as usize).min(max);
                }
            }
        }
        self.redraw();
        true
    }

    /// Keys while the view shows. Returns true if it used the key.
    pub(super) fn db_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        if !self.db_visible() || self.editor_focused() {
            return false;
        }
        let cmd = self.mods.super_key();
        let shift = self.mods.shift_key();
        let alt = self.mods.alt_key();
        let key = &ev.logical_key;
        let ch = |s: &str| matches!(key, Key::Character(c) if c.as_str().eq_ignore_ascii_case(s));

        // ---- a focused field
        match self.db.focus {
            Focus::None => {}
            Focus::Prompt(i) => {
                let n = self.db.prompt.as_ref().map(|p| p.fields.len()).unwrap_or(1).max(1);
                match key {
                    Key::Named(NamedKey::Escape) => {
                        self.db.prompt = None;
                        self.db.focus = Focus::None;
                    }
                    Key::Named(NamedKey::Tab) => self.db.focus = Focus::Prompt(if shift { (i + n - 1) % n } else { (i + 1) % n }),
                    Key::Named(NamedKey::Enter) => self.db_prompt_apply(),
                    _ => return !cmd,
                }
                self.redraw();
                return true;
            }
            Focus::Area => {
                match key {
                    Key::Named(NamedKey::Escape) => self.db_area_close(),
                    Key::Named(NamedKey::Enter) if cmd => {
                        self.db_area_apply();
                    }
                    _ if cmd && shift && ch("f") => self.db_area_format(),
                    _ if cmd && ch("s") => {
                        if self.db_area_apply() {
                            self.db_commit();
                        }
                    }
                    _ => return !cmd,
                }
                self.redraw();
                return true;
            }
            Focus::Cell => {
                match key {
                    Key::Named(NamedKey::Escape) => self.db_cell_done(true),
                    Key::Named(NamedKey::Enter) => {
                        self.db_cell_done(false);
                        self.db_move(if shift { -1 } else { 1 }, 0);
                    }
                    Key::Named(NamedKey::Tab) => {
                        self.db_cell_done(false);
                        self.db_move(0, if shift { -1 } else { 1 });
                        self.db_cell_edit(None);
                    }
                    _ if cmd && ch("s") => self.db_commit(),
                    _ => return !cmd,
                }
                self.redraw();
                return true;
            }
            Focus::Form(i) => {
                match key {
                    Key::Named(NamedKey::Escape) => {
                        self.db.form = None;
                        self.db.focus = Focus::None;
                    }
                    Key::Named(NamedKey::Tab) => {
                        let order = self.db.form.as_ref().map(|f| f.order()).unwrap_or_default();
                        let n = order.len().max(1);
                        let at = order.iter().position(|x| *x == i).unwrap_or(0);
                        let next = order.get(if shift { (at + n - 1) % n } else { (at + 1) % n }).copied().unwrap_or(0);
                        self.db.focus = Focus::Form(next);
                        if let Some(f) = &mut self.db.form {
                            f.reveal(next);
                        }
                    }
                    Key::Named(NamedKey::Enter) => self.db_form_save(true),
                    _ => return !cmd,
                }
                self.redraw();
                return true;
            }
            Focus::Filter | Focus::Search | Focus::Where => {
                let f = self.db.focus;
                match key {
                    Key::Named(NamedKey::Escape) => self.db.focus = Focus::None,
                    Key::Named(NamedKey::Enter) => {
                        self.db.focus = Focus::None;
                        match f {
                            Focus::Where if self.db.tab().is_some_and(|t| matches!(t.kind, TabKind::Index(_))) => self.db_search_again(),
                            Focus::Where => {
                                if let Some(t) = self.db.tab_mut() {
                                    t.offset = 0;
                                    t.clear_changes();
                                    t.sel = None;
                                    t.scroll = 0;
                                    let tid = t.id;
                                    let cid = self.db.active.unwrap_or(0);
                                    self.db_load_page_of(cid, tid);
                                }
                            }
                            Focus::Search if self.db.conn().is_some_and(|c| c.is_redis()) => {
                                // ↵ scans with the text as pattern ("user" → "*user*").
                                let q = self.db.search.text().trim().to_string();
                                let pattern = if q.is_empty() { String::new() } else if q.contains(['*', '?', '[']) { q } else { format!("*{q}*") };
                                if let Some(c) = self.db.conn_mut() {
                                    c.rpattern = pattern;
                                    c.obj_scroll = 0;
                                    c.rescan();
                                }
                            }
                            Focus::Search if self.db.conn().is_some_and(|c| c.is_os()) && self.db.search.text().contains(['*', ',']) => {
                                // A pattern ("logs-*"): Discover on it.
                                let q = self.db.search.text().trim().replace(' ', "");
                                self.db_open_index(q);
                            }
                            Focus::Search => {
                                let q = self.db.search.text();
                                let first = self.db.conn().and_then(|c| {
                                    let v = c.visible_objs(&q);
                                    c.obj_sel.filter(|s| v.contains(s)).or(v.first().copied())
                                });
                                if let Some(i) = first {
                                    self.db_open_obj(i);
                                }
                            }
                            _ => {
                                let v = self.db.visible_specs();
                                if let Some(i) = v.first() {
                                    self.db.list_sel = *i;
                                }
                            }
                        }
                    }
                    Key::Named(NamedKey::ArrowDown) | Key::Named(NamedKey::ArrowUp) if f != Focus::Where => {
                        let d: i64 = if matches!(key, Key::Named(NamedKey::ArrowDown)) { 1 } else { -1 };
                        if f == Focus::Search {
                            self.db_move_obj(d);
                        } else {
                            self.db_move_spec(d);
                        }
                    }
                    _ => return !cmd,
                }
                self.redraw();
                return true;
            }
        }

        // ---- the connections screen
        if self.db.active.is_none() {
            if cmd {
                match key {
                    _ if ch("n") => self.db_form_new(),
                    _ if ch("f") => self.db.focus = Focus::Filter,
                    _ if ch("r") => {
                        self.db_load_specs(true);
                    }
                    Key::Named(NamedKey::Backspace) => {
                        let i = self.db.list_sel;
                        self.db_delete_spec(i);
                    }
                    _ => return false,
                }
                self.redraw();
                return true;
            }
            match key {
                Key::Named(NamedKey::Escape) => {
                    if self.db.form.is_some() {
                        self.db.form = None;
                    } else {
                        self.toggle_db();
                        return true;
                    }
                }
                Key::Named(NamedKey::ArrowDown) => self.db_move_spec(1),
                Key::Named(NamedKey::ArrowUp) => self.db_move_spec(-1),
                Key::Named(NamedKey::Enter) => {
                    let i = self.db.list_sel;
                    self.db_connect(i);
                }
                Key::Character(c) => match c.as_str() {
                    "/" => self.db.focus = Focus::Filter,
                    "j" => self.db_move_spec(1),
                    "k" => self.db_move_spec(-1),
                    "e" => {
                        let i = self.db.list_sel;
                        self.db_form_edit(i);
                    }
                    "n" => self.db_form_new(),
                    _ => {}
                },
                _ => {}
            }
            self.redraw();
            return true;
        }

        // ---- an open connection
        if cmd {
            match key {
                _ if ch("n") && self.db.conn().is_some_and(|c| c.is_redis()) => self.db_prompt_open(PromptKind::NewKey),
                _ if ch("s") => self.db_commit(),
                _ if ch("f") => self.db.focus = Focus::Search,
                _ if ch("r") => self.db_reload(),
                _ if ch("i") => self.db_add_row(),
                _ if ch("w") => {
                    let i = self.db.conn().map(|c| c.tab).unwrap_or(0);
                    if self.db.conn().is_some_and(|c| !c.tabs.is_empty()) {
                        self.db_close_tab(i);
                    } else {
                        return false;
                    }
                }
                _ if ch(".") => self.db_cancel(),
                _ if ch("c") => {
                    let v = self.db.tab().and_then(|t| t.sel.map(|(r, c)| t.value(r, c).0));
                    match v {
                        Some(v) => self.db_copy(v.unwrap_or_else(|| "NULL".into()), "value"),
                        None => return false,
                    }
                }
                Key::Named(NamedKey::ArrowDown) => self.db_page(1),
                Key::Named(NamedKey::ArrowUp) => self.db_page(-1),
                Key::Named(NamedKey::Enter) => self.db_new_query(),
                Key::Named(NamedKey::Backspace) => self.db_toggle_delete(),
                _ => return false,
            }
            self.redraw();
            return true;
        }
        match key {
            Key::Named(NamedKey::Escape) => {
                if let Some(t) = self.db.tab_mut().filter(|t| t.sel.is_some()) {
                    t.sel = None;
                } else {
                    self.db.active = None;
                }
            }
            Key::Named(NamedKey::ArrowDown) => self.db_move(1, 0),
            Key::Named(NamedKey::ArrowUp) => self.db_move(-1, 0),
            Key::Named(NamedKey::ArrowRight) => self.db_move(0, 1),
            Key::Named(NamedKey::ArrowLeft) => self.db_move(0, -1),
            Key::Named(NamedKey::Tab) => self.db_move(0, if shift { -1 } else { 1 }),
            Key::Named(NamedKey::PageDown) => {
                let p = self.db.tab().map(|t| t.fit.max(2) - 1).unwrap_or(10) as i64;
                self.db_move(p, 0);
            }
            Key::Named(NamedKey::PageUp) => {
                let p = self.db.tab().map(|t| t.fit.max(2) - 1).unwrap_or(10) as i64;
                self.db_move(-p, 0);
            }
            Key::Named(NamedKey::Home) => self.db_move(-1_000_000, 0),
            Key::Named(NamedKey::End) => self.db_move(1_000_000, 0),
            Key::Named(NamedKey::Enter) | Key::Named(NamedKey::F2) => self.db_cell_edit(None),
            Key::Named(NamedKey::Backspace) | Key::Named(NamedKey::Delete) if alt => self.db_set_null(),
            Key::Named(NamedKey::Backspace) | Key::Named(NamedKey::Delete) => self.db_toggle_delete(),
            Key::Character(c) if c.as_str() == "/" => {
                if self.db.tab().is_some_and(|t| t.browsable()) {
                    self.db.focus = Focus::Where;
                }
            }
            Key::Character(c) if !c.is_empty() && !self.mods.control_key() => {
                // Typing on a selected cell starts editing it.
                let s = c.to_string();
                if self.db.tab().is_some_and(|t| t.editable() && t.sel.is_some()) {
                    self.db_cell_edit(Some(&s));
                }
            }
            _ => {}
        }
        self.redraw();
        true
    }

    fn db_move(&mut self, dr: i64, dc: i64) {
        let Some(t) = self.db.tab_mut() else { return };
        let (rows, cols) = (t.rows(), t.cols());
        if rows == 0 || cols == 0 {
            return;
        }
        let (r, c) = t.sel.unwrap_or((t.scroll, t.hscroll));
        let r = (r as i64 + dr).clamp(0, rows as i64 - 1) as usize;
        let c = (c as i64 + dc).clamp(0, cols as i64 - 1) as usize;
        t.sel = Some((r, c));
        t.reveal();
    }

    fn db_move_spec(&mut self, d: i64) {
        let v = self.db.visible_specs();
        if v.is_empty() {
            return;
        }
        let cur = v.iter().position(|i| *i == self.db.list_sel);
        let to = match cur {
            Some(p) => (p as i64 + d).clamp(0, v.len() as i64 - 1) as usize,
            None => 0,
        };
        self.db.list_sel = v[to];
        let sel = self.db.list_sel;
        if let Some(&(_, top, bottom)) = self.db.list_pos.iter().find(|p| p.0 == sel) {
            self.db.list_scroll.reveal(top, bottom);
        }
    }

    fn db_move_obj(&mut self, d: i64) {
        let q = self.db.search.text();
        let Some(c) = self.db.conn_mut() else { return };
        let v = c.visible_objs(&q);
        if v.is_empty() {
            return;
        }
        let cur = c.obj_sel.and_then(|s| v.iter().position(|i| *i == s));
        let to = match cur {
            Some(p) => (p as i64 + d).clamp(0, v.len() as i64 - 1) as usize,
            None => 0,
        };
        c.obj_sel = Some(v[to]);
        if to < c.obj_scroll {
            c.obj_scroll = to;
        } else if to >= c.obj_scroll + c.obj_fit.max(1) {
            c.obj_scroll = to + 1 - c.obj_fit.max(1);
        }
    }
}

// ------------------------------------------------------------------ redis

/// A command from words (the bytes of shown text: `\xHH` back to bytes).
fn rcmd(words: &[&str]) -> Vec<Vec<u8>> {
    words.iter().enumerate().map(|(i, w)| if i == 0 { w.as_bytes().to_vec() } else { redis::unshow(w) }).collect()
}

impl App {
    /// Show a key in the key tab (there is one, reused).
    fn db_open_key(&mut self, i: usize) {
        let next = self.db.next_id + 1;
        let Some(c) = self.db.conn_mut() else { return };
        let Some(key) = c.rkeys.get(i).map(|k| k.name.clone()) else { return };
        c.obj_sel = Some(i);
        let ro = c.spec.readonly;
        let ti = match c.tabs.iter().position(|t| t.is_key()) {
            Some(ti) => {
                if c.tabs[ti].kind != TabKind::Key(key.clone()) {
                    let id = c.tabs[ti].id;
                    c.tabs[ti] = Tab::new(id, TabKind::Key(key.clone()));
                }
                ti
            }
            None => {
                c.tabs.push(Tab::new(next, TabKind::Key(key.clone())));
                c.tabs.len() - 1
            }
        };
        c.tab = ti;
        let t = &mut c.tabs[ti];
        t.loading = true;
        t.readonly_key = ro;
        let tid = t.id;
        c.send(Req::RLoad { tab: tid, key });
        if tid == next {
            self.db.next_id = next;
        }
        if self.db.area_cell.is_some_and(|(t, _, _)| t == tid) {
            self.db_area_close();
        }
        self.redraw();
    }

    /// The key tab shown: (tab id, key, type, ttl).
    fn db_key_tab(&self) -> Option<(u64, Vec<u8>, String, i64)> {
        let t = self.db.tab()?;
        let TabKind::Key(k) = &t.kind else { return None };
        let info = t.rinfo.as_ref()?;
        Some((t.id, k.clone(), info.ty.clone(), info.ttl))
    }

    /// Run the commands of an edit on the key tab `tab`, then show `reload`.
    fn db_key_exec(&mut self, tab: u64, cmds: Vec<Vec<Vec<u8>>>, reload: Option<Vec<u8>>, rescan: bool) {
        let Some(c) = self.db.conn() else { return };
        if c.spec.readonly {
            self.toast("the connection is read-only");
            return;
        }
        if c.spec.env.is_production() {
            let text: Vec<String> = cmds.iter().map(|a| a.iter().map(|x| redis::show(x)).collect::<Vec<_>>().join(" ")).collect();
            if !self.confirm("Change Redis in production?", &format!("{}:\n\n{}", c.spec.name, fit(&text.join("\n"), 600)), "Run") {
                return;
            }
        }
        let Some(c) = self.db.conn_mut() else { return };
        c.send(Req::RExec { tab, cmds, reload });
        if rescan {
            c.rescan();
        }
        if let Some(t) = c.tab_by_id(tab) {
            t.loading = true;
        }
        self.redraw();
    }

    /// A cell of the key tab edited: the commands that store it.
    fn db_key_write(&mut self, r: usize, col: usize, value: String) {
        let Some((tab, key, ty, ttl)) = self.db_key_tab() else { return };
        let Some(t) = self.db.tab() else { return };
        let row: Vec<String> = t.grid().and_then(|g| g.rows.get(r)).map(|row| row.iter().map(|v| v.clone().unwrap_or_default()).collect()).unwrap_or_default();
        let k = redis::show(&key);
        let k = k.as_str();
        let v = value.as_str();
        let cell = |i: usize| row.get(i).map(String::as_str).unwrap_or("");
        if row.get(col).map(String::as_str) == Some(v) {
            return;
        }
        let ttl_s = ttl.to_string();
        let cmds: Vec<Vec<Vec<u8>>> = match (ty.as_str(), col) {
            ("string", _) if ttl > 0 => vec![rcmd(&["SET", k, v, "PX", &ttl_s])],
            ("string", _) => vec![rcmd(&["SET", k, v])],
            ("hash", 1) => vec![rcmd(&["HSET", k, cell(0), v])],
            ("hash", _) => {
                if v.is_empty() {
                    self.toast("✗ a field needs a name");
                    return;
                }
                vec![rcmd(&["HSET", k, v, cell(1)]), rcmd(&["HDEL", k, cell(0)])]
            }
            ("list", _) => vec![rcmd(&["LSET", k, cell(0), v])],
            ("set", _) => vec![rcmd(&["SADD", k, v]), rcmd(&["SREM", k, cell(0)])],
            ("zset", 1) => {
                if v.trim().parse::<f64>().is_err() {
                    self.toast("✗ a score is a number");
                    return;
                }
                vec![rcmd(&["ZADD", k, v.trim(), cell(0)])]
            }
            ("zset", _) => vec![rcmd(&["ZADD", k, cell(1), v]), rcmd(&["ZREM", k, cell(0)])],
            _ => return,
        };
        self.db_key_exec(tab, cmds, Some(key), false);
    }

    /// ⌫ on a row of the key tab: remove that element.
    fn db_key_delete_row(&mut self) {
        let Some((tab, key, ty, _)) = self.db_key_tab() else { return };
        let Some(t) = self.db.tab() else { return };
        if !t.editable() {
            return;
        }
        let Some((r, _)) = t.sel else { return };
        let row: Vec<String> = t.grid().and_then(|g| g.rows.get(r)).map(|row| row.iter().map(|v| v.clone().unwrap_or_default()).collect()).unwrap_or_default();
        let Some(first) = row.first().cloned() else { return };
        let k = redis::show(&key);
        let marker = format!("__wicterm_deleted_{}__", std::process::id());
        let cmds = match ty.as_str() {
            "hash" => vec![rcmd(&["HDEL", &k, &first])],
            "list" => vec![rcmd(&["LSET", &k, &first, &marker]), rcmd(&["LREM", &k, "1", &marker])],
            "set" => vec![rcmd(&["SREM", &k, &first])],
            "zset" => vec![rcmd(&["ZREM", &k, &first])],
            "stream" => vec![rcmd(&["XDEL", &k, &first])],
            _ => {
                self.toast("a string has no elements: Delete removes the key");
                return;
            }
        };
        self.db_key_exec(tab, cmds, Some(key), true);
    }

    /// Delete the key shown.
    fn db_key_delete(&mut self) {
        let Some((tab, key, _, _)) = self.db_key_tab() else { return };
        let k = redis::show(&key);
        if !self.confirm(&format!("Delete key “{}”?", fit(&k, 80)), "The key and its value are removed.", "Delete") {
            return;
        }
        self.db_key_exec(tab, vec![rcmd(&["DEL", &k])], None, true);
        if let Some(c) = self.db.conn_mut() {
            if let Some(i) = c.tabs.iter().position(|t| t.id == tab) {
                c.tabs.remove(i);
                c.tab = c.tab.min(c.tabs.len().saturating_sub(1));
            }
        }
        self.redraw();
    }

    fn db_prompt_open(&mut self, kind: PromptKind) {
        if self.db.conn().is_some_and(|c| c.spec.readonly) {
            self.toast("the connection is read-only");
            return;
        }
        let p = if kind == PromptKind::NewKey {
            Prompt::new_key("string")
        } else {
            let Some((_, key, ty, ttl)) = self.db_key_tab() else { return };
            let fields = match kind {
                PromptKind::Add if ty == "string" => {
                    self.toast("a string has no elements: edit its value (↵)");
                    return;
                }
                PromptKind::Add => Prompt::item_fields(&ty),
                PromptKind::Rename => vec![("name", TextField::new(&redis::show(&key)))],
                _ => vec![("seconds", TextField::new(&if ttl > 0 { (ttl / 1000).to_string() } else { String::new() }))],
            };
            Prompt { kind, key, ty, fields }
        };
        self.db.prompt = Some(p);
        self.db.focus = Focus::Prompt(0);
        self.redraw();
    }

    fn db_prompt_apply(&mut self) {
        let Some(p) = self.db.prompt.take() else { return };
        let f = |i: usize| p.fields.get(i).map(|x| x.1.text()).unwrap_or_default();
        let fail = |app: &mut App, p: Prompt, msg: &str| {
            app.toast(format!("✗ {msg}"));
            app.db.prompt = Some(p);
        };
        let k = redis::show(&p.key);
        // The element of an "add" (or of a new key), from field `o` on.
        let item = |o: usize, k: &str| -> Result<Vec<Vec<u8>>, String> {
            Ok(match p.ty.as_str() {
                "string" => rcmd(&["SET", k, &f(o), "NX"]),
                "hash" => rcmd(&["HSET", k, &f(o), &f(o + 1)]),
                "list" => rcmd(&["RPUSH", k, &f(o)]),
                "set" => rcmd(&["SADD", k, &f(o)]),
                "zset" => {
                    let score = f(o + 1);
                    if score.trim().parse::<f64>().is_err() {
                        return Err("a score is a number".into());
                    }
                    rcmd(&["ZADD", k, score.trim(), &f(o)])
                }
                "stream" => rcmd(&["XADD", k, "*", &f(o), &f(o + 1)]),
                _ => return Err("this type has no elements to add".into()),
            })
        };
        match p.kind {
            PromptKind::NewKey => {
                let name = f(0);
                if name.is_empty() {
                    return fail(self, p, "the key needs a name");
                }
                let cmd = match item(1, &name) {
                    Ok(c) => c,
                    Err(e) => return fail(self, p, &e),
                };
                // Show it in the key tab.
                let next = self.db.next_id + 1;
                let key = redis::unshow(&name);
                let Some(c) = self.db.conn_mut() else { return };
                let ti = match c.tabs.iter().position(|t| t.is_key()) {
                    Some(ti) => {
                        let id = c.tabs[ti].id;
                        c.tabs[ti] = Tab::new(id, TabKind::Key(key.clone()));
                        ti
                    }
                    None => {
                        c.tabs.push(Tab::new(next, TabKind::Key(key.clone())));
                        c.tabs.len() - 1
                    }
                };
                c.tab = ti;
                let tid = c.tabs[ti].id;
                if tid == next {
                    self.db.next_id = next;
                }
                self.db_key_exec(tid, vec![cmd], Some(key), true);
            }
            PromptKind::Add => {
                let Some((tab, key, _, _)) = self.db_key_tab() else { return };
                match item(0, &k) {
                    Ok(c) => self.db_key_exec(tab, vec![c], Some(key), true),
                    Err(e) => return fail(self, p, &e),
                }
            }
            PromptKind::Rename => {
                let Some((tab, _, _, _)) = self.db_key_tab() else { return };
                let new = f(0);
                if new.is_empty() {
                    return fail(self, p, "the key needs a name");
                }
                if new == k {
                    self.db.focus = Focus::None;
                    return;
                }
                let new_key = redis::unshow(&new);
                if let Some(t) = self.db.tab_mut() {
                    t.kind = TabKind::Key(new_key.clone());
                }
                self.db_key_exec(tab, vec![rcmd(&["RENAMENX", &k, &new])], Some(new_key), true);
            }
            PromptKind::Ttl => {
                let Some((tab, key, _, _)) = self.db_key_tab() else { return };
                let v = f(0).trim().to_string();
                let cmd = if v.is_empty() || v == "0" || v == "-1" {
                    rcmd(&["PERSIST", &k])
                } else if v.parse::<u64>().is_ok() {
                    rcmd(&["EXPIRE", &k, &v])
                } else {
                    return fail(self, p, "the TTL is a number of seconds");
                };
                self.db_key_exec(tab, vec![cmd], Some(key), true);
            }
        }
        self.db.focus = Focus::None;
        self.redraw();
    }
}

// --------------------------------------------------------------- drawing

/// Sizes and colours shared by the drawing code.
struct Ui {
    th: Theme,
    /// The icon set (buttons get "nativo" icons).
    ic: super::icons::Icons,
    cw: f32,
    ch: f32,
    /// Button / field height.
    bh: f32,
    /// Table row height.
    rh: f32,
    rad: f32,
    line: f32,
    mx: f32,
    my: f32,
    border: Rgba,
    panel: Rgba,
    muted: Rgba,
    zebra: bool,
    grid: super::style::GridLines,
    /// Interface text proportional (see `Renderer::ui_text`).
    prop: bool,
    /// Buttons with a 1 px border.
    bordered: bool,
}

impl Ui {
    fn ty(&self, y: f32, h: f32) -> f32 {
        y + ((h - self.ch) / 2.0).round()
    }

    /// Width of a button with `label`.
    fn width(&self, r: &mut Renderer, label: &str) -> f32 {
        match self.ic.for_label(label) {
            Some((_, "")) => self.icon_w() + 2.0 * self.pad() * 0.6,
            Some((_, rest)) => self.icon_w() + self.cw * 0.3 + r.ui_width(rest, false) + 2.0 * self.pad(),
            None => r.ui_width(label, false) + 2.0 * self.pad(),
        }
    }

    /// Room of a button's icon.
    fn icon_w(&self) -> f32 {
        (self.cw * 1.5).round()
    }

    /// Room on each side of a button's label.
    fn pad(&self) -> f32 {
        if self.prop { (self.cw * 0.9).round() } else { self.cw }
    }

    /// A control's rounded fill, inside a 1 px border when the style has one.
    fn fill(&self, r: &mut Renderer, rect: Rect, bg: Rgba, border: Rgba) {
        let rad = self.bh * self.rad;
        if self.bordered {
            r.rrect(rect.x, rect.y, rect.w, rect.h, rad, border);
            let l = self.line;
            r.rrect(rect.x + l, rect.y + l, rect.w - 2.0 * l, rect.h - 2.0 * l, (rad - l).max(0.0), bg);
        } else {
            r.rrect(rect.x, rect.y, rect.w, rect.h, rad, bg);
        }
    }

    /// Segmented control (one pill, the chosen part filled); returns its right edge.
    fn segmented(&self, r: &mut Renderer, hits: &mut Vec<(Rect, Hit)>, x: f32, y: f32, items: &[(&str, bool, DbHit)]) -> f32 {
        let th = &self.th;
        let pad = self.pad();
        let widths: Vec<f32> = items.iter().map(|(l, ..)| (r.ui_width(l, false) + 2.0 * pad).round()).collect();
        let total: f32 = widths.iter().sum();
        let all = Rect { x, y, w: total, h: self.bh };
        self.fill(r, all, mix(th.bg, th.fg, 0.05), mix(th.bg, th.fg, 0.14));
        let mut sx = x;
        let inset = self.line * 2.0;
        for ((label, on, hit), w) in items.iter().zip(widths) {
            let seg = Rect { x: sx, y, w, h: self.bh };
            if *on {
                r.rrect(seg.x + inset, seg.y + inset, seg.w - 2.0 * inset, seg.h - 2.0 * inset, (self.bh * self.rad - inset).max(0.0), mix(th.bg, th.fg, 0.16));
            } else if seg.contains(self.mx, self.my) {
                r.rrect(seg.x + inset, seg.y + inset, seg.w - 2.0 * inset, seg.h - 2.0 * inset, (self.bh * self.rad - inset).max(0.0), mix(th.bg, th.fg, 0.09));
            }
            r.ui_text(seg.x + pad, self.ty(y, self.bh), label, if *on { th.fg } else { self.muted }, false, w);
            hits.push((seg, Hit::Db(hit.clone())));
            sx += w;
        }
        x + total
    }

    /// Interface text; returns its width.
    fn text(&self, r: &mut Renderer, x: f32, y: f32, s: &str, color: Rgba, bold: bool, max_w: f32) -> f32 {
        r.ui_text(x, y, s, color, bold, max_w)
    }

    /// A button with a label; returns its rect.
    fn button(&self, r: &mut Renderer, hits: &mut Vec<(Rect, Hit)>, x: f32, y: f32, label: &str, on: bool, hit: DbHit, color: Rgba) -> Rect {
        let th = &self.th;
        let rect = Rect { x, y, w: self.width(r, label), h: self.bh };
        let hover = rect.contains(self.mx, self.my);
        let bg = if on { mix(th.bg, color, 0.22) } else if hover { mix(th.bg, th.fg, 0.10) } else { mix(th.bg, th.fg, 0.05) };
        self.fill(r, rect, bg, if on { mix(th.bg, color, 0.45) } else { mix(th.bg, th.fg, 0.14) });
        let fg = if on { color } else { th.fg };
        let ty = self.ty(y, self.bh);
        match self.ic.for_label(label) {
            Some((g, rest)) => {
                let ix = if rest.is_empty() { rect.x + (rect.w - self.icon_w()) / 2.0 } else { rect.x + self.pad() };
                r.icon(ix, ty, self.icon_w(), g, fg, 1.0);
                if !rest.is_empty() {
                    r.ui_text(ix + self.icon_w() + self.cw * 0.3, ty, rest, fg, false, rect.w);
                }
            }
            // Bold changes a proportional label's width: only on the grid.
            None => {
                r.ui_text(rect.x + self.pad(), ty, label, fg, on && !self.prop, rect.w);
            }
        }
        hits.push((rect, Hit::Db(hit)));
        rect
    }

    /// A small coloured label ("local", "PG").
    fn tag(&self, r: &mut Renderer, x: f32, y: f32, h: f32, label: &str, color: Rgba) -> f32 {
        let pad = (self.cw * 0.5).round();
        let w = r.ui_width(label, false) + 2.0 * pad;
        let th = self.ch * 1.2;
        r.rrect(x, y + ((h - th) / 2.0).round(), w, th, th * 0.25, mix(self.th.bg, color, 0.2));
        r.ui_text(x + pad, self.ty(y, h), label, color, false, w);
        w
    }

    /// A text field with an icon and a placeholder.
    fn field(&self, r: &mut Renderer, rect: Rect, icon: &str, f: &TextField, focus: bool, placeholder: &str, mask: bool) {
        let th = &self.th;
        let (cw, line) = (self.cw, self.line);
        let rad = rect.h * self.rad;
        if focus {
            r.rrect(rect.x - line, rect.y - line, rect.w + 2.0 * line, rect.h + 2.0 * line, rad + line, with_alpha(th.accent, 0.5));
        }
        let bg = if focus { mix(th.bg, th.fg, 0.08) } else { mix(th.bg, th.fg, 0.05) };
        if self.bordered && !focus {
            r.rrect(rect.x, rect.y, rect.w, rect.h, rad, mix(th.bg, th.fg, 0.13));
            r.rrect(rect.x + line, rect.y + line, rect.w - 2.0 * line, rect.h - 2.0 * line, (rad - line).max(0.0), bg);
        } else {
            r.rrect(rect.x, rect.y, rect.w, rect.h, rad, bg);
        }
        let ty = self.ty(rect.y, rect.h);
        let mut fx = rect.x + cw * 0.7;
        if !icon.is_empty() {
            r.text(fx, ty, icon, self.muted, false, 2);
            fx = rect.x + cw * 2.4;
        }
        let cells = ((rect.x + rect.w - fx - cw * 0.5) / cw).max(2.0) as usize;
        let shown;
        let f = if mask {
            shown = TextField::new(&"•".repeat(f.text().chars().count()));
            &shown
        } else {
            f
        };
        if focus {
            f.draw(r, fx, ty, cells, th.fg, th.accent, false);
        } else if f.text().is_empty() {
            let p = if placeholder.chars().count() > cells { placeholder.split("   ").next().unwrap_or(placeholder) } else { placeholder };
            r.text(fx, ty, p, self.muted, false, cells);
        } else {
            r.text(fx, ty, &one_line(&f.text()), th.fg, false, cells);
        }
    }
}

/// The colour of a kind's tag in the connections list.
fn kind_color(th: &Theme, k: Kind) -> Rgba {
    match k {
        Kind::Postgres => th.ansi[4],
        Kind::Redis => th.ansi[1],
        Kind::OpenSearch => th.ansi[6],
    }
}

/// The colour of an index's health.
fn health_color(th: &Theme, health: &str) -> Rgba {
    match health {
        "green" => th.ansi[2],
        "yellow" => th.ansi[3],
        "red" => th.ansi[1],
        _ => th.sb_muted,
    }
}

fn obj_glyph(kind: char) -> &'static str {
    match kind {
        'v' => "◫",
        'm' => "◩",
        'p' => "▤",
        'f' => "⇄",
        _ => "▦",
    }
}

impl App {
    pub(super) fn draw_db(&mut self, r: &mut Renderer, l: &Layout) {
        let mut v = std::mem::take(&mut self.db);
        let mut hits: Vec<(Rect, Hit)> = Vec::new();
        let th = self.theme.clone();
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let st = self.style;
        let ui = Ui {
            ic: self.icons(r),
            cw,
            ch,
            bh: (ch * st.control_h).round(),
            rh: (ch * st.row_h).round(),
            rad: st.radius,
            line: l.scale.round().max(1.0),
            mx: self.mouse.0,
            my: self.mouse.1,
            border: mix(th.bg, th.fg, 0.12),
            panel: mix(th.bg, th.fg, 0.04),
            muted: th.sb_muted,
            zebra: st.zebra,
            grid: st.grid,
            prop: st.proportional,
            bordered: st.bordered,
            th,
        };
        let area = Self::db_rect(l);
        if v.active.is_some() && v.conn().is_some() {
            self.draw_db_conn(r, area, &mut v, &ui, &mut hits);
        } else {
            v.active = None;
            self.draw_db_home(r, area, &mut v, &ui, &mut hits);
        }
        self.db = v;
        self.hits.extend(hits);
    }

    // ------------------------------------------------ connections screen

    fn draw_db_home(&self, r: &mut Renderer, area: Rect, v: &mut DbView, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) {
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let pad = cw.round();
        let x0 = area.x + pad;
        let w = area.w - 2.0 * pad;
        let mut y = area.y + (ch * 0.5).round();

        // ---- toolbar
        let title = format!("Databases {}", v.specs.len());
        let t = ui.button(r, hits, x0, y, &title, true, DbHit::Home, th.accent);
        let mut rx = x0 + w;
        let key = self.shortcut_for("toggle_db");
        for (label, hit) in [
            (format!("Terminal {key}").trim().to_string(), DbHit::Close),
            ("↻".to_string(), DbHit::Refresh),
            ("+ New connection".to_string(), DbHit::New),
        ] {
            rx -= ui.width(r, &label);
            ui.button(r, hits, rx, y, &label, false, hit, th.accent);
            rx -= cw * 0.4;
        }
        let fx = t.x + t.w + cw * 0.6;
        let frect = Rect { x: fx, y, w: (rx - fx - cw * 0.4).max(cw * 10.0), h: ui.bh };
        ui.field(r, frect, "⌕", &v.filter, v.focus == Focus::Filter, "Filter  (/)   name, host, database, environment…", false);
        hits.push((frect, Hit::Db(DbHit::Filter)));
        y += ui.bh + (ch * 0.4).round();

        // Open connections.
        if !v.conns.is_empty() {
            let mut bx = x0;
            bx += ui.text(r, bx, ui.ty(y, ui.bh), "Open", ui.muted, false, 8.0 * cw) + cw;
            for c in &v.conns {
                let dot = match c.state {
                    State::Connecting => th.ansi[3],
                    State::Ready(_) => th.ansi[c.spec.env.ansi()],
                    State::Failed(_) => th.ansi[1],
                };
                let label = format!("● {}", c.spec.name);
                let b = ui.button(r, hits, bx, y, &label, false, DbHit::Open(c.id), th.accent);
                ui.text(r, b.x + ui.pad(), ui.ty(y, ui.bh), "●", dot, false, cw * 1.5);
                bx = b.x + b.w + cw * 0.4;
                if bx > x0 + w - cw * 10.0 {
                    break;
                }
            }
            y += ui.bh + (ch * 0.4).round();
        }
        y += (ch * 0.1).round();
        r.rect(area.x, y, area.w, ui.line, ui.border);
        y += ui.line;

        // Footer hints.
        let fy = area.y + area.h - ch * 1.4;
        let body = Rect { x: area.x, y, w: area.w, h: fy - ch * 0.3 - y };

        // ---- form on the right
        let form_w = if v.form.is_some() { (area.w * 0.4).max(cw * 56.0).min(area.w * 0.62).round() } else { 0.0 };
        let hint_cells = ((w - form_w) / cw).max(0.0) as usize;
        ui.text(r, x0, fy, "↵ open · n new · e edit · ⌘⌫ delete · / filter · esc terminal", ui.muted, false, hint_cells as f32 * ui.cw);
        if v.form.is_some() {
            let fr = Rect { x: area.x + area.w - form_w, y: body.y, w: form_w, h: area.y + area.h - body.y };
            r.rect(fr.x, fr.y, fr.w, fr.h, ui.panel);
            r.rect(fr.x, fr.y, ui.line, fr.h, ui.border);
            self.draw_db_form(r, fr, v, ui, hits);
        }

        // ---- list
        let lw = area.w - form_w;
        let lx = x0;
        let cols = ((lw - 2.0 * pad) / cw).max(20.0) as usize;
        let vis = v.visible_specs();
        if v.specs.is_empty() {
            let mut yy = body.y + ch;
            for (t, c) in [
                ("No connections yet.", th.fg),
                ("", ui.muted),
                ("+ New connection (n) adds one. The project's own show here too:", ui.muted),
                ("DATABASE_URL and POSTGRES_* in .env, and postgres services of its compose file.", ui.muted),
            ] {
                for l in wrap(t, cols) {
                    ui.text(r, lx, yy, &l, c, false, cols as f32 * ui.cw);
                    yy += ch * 1.2;
                }
            }
            return;
        }
        // Column widths (cells): tag, name, target, env, status, source.
        let (wn, we, ws) = (26usize.min(cols / 3), 12usize, 14usize);
        let wsrc = if cols > 110 { 26 } else { 0 };
        let wt = cols.saturating_sub(4 + wn + we + ws + wsrc + 5).max(8);
        let col_x = [0usize, 4, 5 + wn, 6 + wn + wt, 7 + wn + wt + we, 8 + wn + wt + we + ws];
        let cx = |i: usize| lx + col_x[i] as f32 * cw;
        let mut scroll = v.list_scroll;
        let view = Rect { x: area.x, y: body.y, w: lw, h: body.h.max(0.0) };
        let mut yy = scroll.begin(r, view, ui.rh) + (ch * 0.4).round();
        let first_hit = hits.len();
        let mut list_pos = Vec::new();
        let mut last_group: Option<bool> = None;
        let project = self.project.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        for i in vis {
            let s = &v.specs[i];
            let detected = s.source != Source::Saved;
            if last_group != Some(detected) {
                last_group = Some(detected);
                yy += (ch * 0.3).round();
                let (h, sub) = if detected {
                    (format!("Project · {project}"), "from .env and compose files".to_string())
                } else {
                    ("Saved".to_string(), db::store_path().display().to_string().replace(&dirs::home_dir().unwrap_or_default().display().to_string(), "~"))
                };
                let n = ui.text(r, lx, yy, &h, th.fg, true, cols as f32 * ui.cw);
                ui.text(r, lx + n + 2.0 * cw, yy, &sub, ui.muted, false, cols as f32 * cw - n - 2.0 * cw);
                yy += ch * 1.4;
            }
            let rect = Rect { x: area.x, y: yy, w: lw, h: ui.rh };
            list_pos.push((i, scroll.content_y(yy), scroll.content_y(yy + ui.rh)));
            // Off the view: only its place counts.
            if yy > view.y + view.h || yy + ui.rh < view.y {
                yy += ui.rh;
                continue;
            }
            let sel = v.list_sel == i;
            let hover = rect.contains(ui.mx, ui.my);
            if sel {
                r.rect(rect.x, rect.y, rect.w, rect.h, with_alpha(th.accent, 0.16));
            } else if hover {
                r.rect(rect.x, rect.y, rect.w, rect.h, mix(th.bg, th.fg, 0.05));
            }
            let ty = ui.ty(yy, ui.rh);
            ui.tag(r, cx(0), yy, ui.rh, s.kind.tag(), kind_color(th, s.kind));
            ui.text(r, cx(1), ty, &s.name, th.fg, false, wn as f32 * ui.cw);
            ui.text(r, cx(2), ty, &s.target(), ui.muted, false, wt as f32 * ui.cw);
            ui.tag(r, cx(3), yy, ui.rh, s.env.label(), th.ansi[s.env.ansi()]);
            let (status, scol) = match v.conns.iter().find(|c| c.spec.name == s.name && c.spec.source == s.source).map(|c| &c.state) {
                Some(State::Ready(_)) => ("● open", th.ansi[2]),
                Some(State::Connecting) => ("● connecting…", th.ansi[3]),
                Some(State::Failed(_)) => ("● failed", th.ansi[1]),
                None if s.readonly => ("read-only", ui.muted),
                None => ("", ui.muted),
            };
            ui.text(r, cx(4), ty, status, scol, false, ws as f32 * ui.cw);
            if wsrc > 0 {
                let src = match &s.source {
                    Source::Detected(f) => f.clone(),
                    Source::Saved => "saved".into(),
                };
                ui.text(r, cx(5), ty, &src, ui.muted, false, wsrc as f32 * ui.cw);
            }
            hits.push((rect, Hit::Db(DbHit::Spec(i))));
            // Edit / delete on the hovered or selected row.
            if hover || sel {
                let mut bx = area.x + lw - pad;
                let mut btns = vec![(if detected { "Save…" } else { "Edit" }, DbHit::Edit(i))];
                if !detected {
                    btns.push(("✕", DbHit::Delete(i)));
                }
                for (label, hit) in btns.into_iter().rev() {
                    let bw = ui.width(r, label);
                    bx -= bw;
                    let b = Rect { x: bx, y: yy + ui.rh * 0.12, w: bw, h: ui.rh * 0.76 };
                    let over = b.contains(ui.mx, ui.my);
                    let col = if label == "✕" { th.ansi[1] } else { th.fg };
                    r.rrect(b.x, b.y, b.w, b.h, b.h * ui.rad, if over { mix(th.bg, col, 0.25) } else { mix(th.bg, th.fg, 0.09) });
                    ui.text(r, b.x + ui.pad(), ty, label, col, false, b.w);
                    hits.push((b, Hit::Db(hit)));
                    bx -= cw * 0.4;
                }
            }
            yy += ui.rh;
        }
        scroll.end(r, yy + (ch * 0.4).round(), hits, first_hit, with_alpha(th.fg, 0.25));
        v.list_scroll = scroll;
        v.list_pos = list_pos;
    }

    fn draw_db_form(&self, r: &mut Renderer, fr: Rect, v: &mut DbView, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) {
        let Some(f) = &v.form else { return };
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let pad = cw * 1.5;
        let x0 = fr.x + pad;
        let w = fr.w - 2.0 * pad;
        let cols = (w / cw) as usize;
        // The status line under the title, if any.
        let status: Option<(String, Rgba)> = match (&f.status, f.testing) {
            (_, true) => Some(("Connecting…".into(), th.ansi[3])),
            (Some(Ok(m)), _) => Some((format!("✓ {m}"), th.ansi[2])),
            (Some(Err(e)), _) => Some((format!("✗ {}", e.lines().next().unwrap_or("")), th.ansi[1])),
            _ => None,
        };
        // The body scrolls under the title (and status), drawn over it last.
        let body_top = (fr.y + ch * 0.6 + ui.bh + (ch * 0.3).round() + if status.is_some() { ch * 1.3 } else { (ch * 0.4).round() }).round();
        let mut scroll = f.scroll;
        let view = Rect { x: fr.x, y: body_top, w: fr.w, h: (fr.y + fr.h - body_top).max(0.0) };
        let mut y = scroll.begin(r, view, (ch * 1.2).round());
        let first_hit = hits.len();
        let pos = std::cell::RefCell::new(Vec::<(usize, f32, f32)>::new());
        // Label on the left, fields on the right; host:port and user/password share a row.
        let lw = cw * 11.0;
        let fx = x0 + lw;
        let fw = w - lw;
        let gap = (ch * 0.45).round();
        // PostgreSQL or Redis.
        ui.text(r, x0, ui.ty(y, ui.bh), "Type", ui.muted, false, 10.0 * ui.cw);
        let mut kx = fx;
        for k in Kind::ALL {
            let b = ui.button(r, hits, kx, y, k.label(), f.kind == k, DbHit::FormKind(k), th.accent);
            kx = b.x + b.w + cw * 0.4;
        }
        y += ui.bh + gap;
        let redis = f.kind == Kind::Redis;
        let os = f.kind == Kind::OpenSearch;
        // A row: its label, then its fields (index, placeholder) side by side.
        let row = |r: &mut Renderer, hits: &mut Vec<(Rect, Hit)>, y: f32, label: &str, cells: &[(usize, &str)]| {
            ui.text(r, x0, ui.ty(y, ui.bh), label, ui.muted, false, 10.0 * ui.cw);
            let mut x = fx;
            for (k, (i, ph)) in cells.iter().enumerate() {
                let (label_w, width) = match (cells.len(), k) {
                    (1, _) => (0.0, fw),
                    (_, 0) if *i == 1 => (0.0, fw - cw * 13.0),
                    (_, 1) if *i == 2 => (cw * 2.0, cw * 11.0),
                    (_, 0) => (0.0, fw * 0.45),
                    _ => (cw * 10.0, fw * 0.55 - cw * 10.0),
                };
                if k > 0 {
                    let l = match i {
                        2 => ":",
                        5 if redis => "DB index",
                        5 if os => "Index",
                        i => FORM[*i],
                    };
                    ui.text(r, x + cw * 0.6, ui.ty(y, ui.bh), l, ui.muted, false, 9.0 * ui.cw);
                }
                let rect = Rect { x: x + label_w, y, w: width - cw * 0.2, h: ui.bh };
                pos.borrow_mut().push((*i, rect.y, rect.y + rect.h));
                ui.field(r, rect, "", &f.fields[*i], v.focus == Focus::Form(*i), ph, *i == F_PASSWORD);
                hits.push((rect, Hit::Db(DbHit::FormField(*i))));
                x += label_w + width;
            }
            y + ui.bh + gap
        };
        // A choice: segments on as many lines as they need.
        let choice = |r: &mut Renderer, hits: &mut Vec<(Rect, Hit)>, mut y: f32, label: &str, items: Vec<(&str, bool, DbHit)>| {
            ui.text(r, x0, ui.ty(y, ui.bh), label, ui.muted, false, 10.0 * ui.cw);
            let mut line: Vec<(&str, bool, DbHit)> = Vec::new();
            let mut used = 0.0;
            for it in items {
                let w = (r.ui_width(it.0, false) + 2.0 * ui.pad()).round();
                if !line.is_empty() && used + w > fw {
                    ui.segmented(r, hits, fx, y, &line);
                    y += ui.bh + gap * 0.5;
                    line.clear();
                    used = 0.0;
                }
                used += w;
                line.push(it);
            }
            ui.segmented(r, hits, fx, y, &line);
            y + ui.bh + gap
        };
        // Muted lines under a field.
        let note = |r: &mut Renderer, mut y: f32, text: &str| {
            for l in wrap(text, (fw / cw) as usize) {
                ui.text(r, fx, y, &l, ui.muted, false, fw);
                y += ch * 1.15;
            }
            y + gap * 0.5
        };
        y = row(r, hits, y, FORM[0], &[(0, "")]);
        // Label: free text, with the usual ones and those in use to pick.
        let label_w = (cw * 13.0).min(fw * 0.4);
        ui.text(r, x0, ui.ty(y, ui.bh), FORM[F_LABEL], ui.muted, false, 10.0 * ui.cw);
        let rect = Rect { x: fx, y, w: label_w, h: ui.bh };
        pos.borrow_mut().push((F_LABEL, rect.y, rect.y + rect.h));
        ui.field(r, rect, "", &f.fields[F_LABEL], v.focus == Focus::Form(F_LABEL), "dev, staging, prod…", false);
        hits.push((rect, Hit::Db(DbHit::FormField(F_LABEL))));
        let current = f.fields[F_LABEL].text().trim().to_lowercase();
        let mut labels: Vec<String> = Env::SUGGESTED.iter().map(|s| s.to_string()).collect();
        for s in &v.specs {
            let l = s.env.label();
            if !l.is_empty() && !labels.iter().any(|x| x.eq_ignore_ascii_case(l)) {
                labels.push(l.to_string());
            }
        }
        let mut bx = fx + label_w + cw * 0.6;
        for l in labels {
            let bw = ui.width(r, &l);
            if bx + bw > x0 + w {
                break;
            }
            let b = ui.button(r, hits, bx, y, &l, l.to_lowercase() == current, DbHit::FormLabel(l.clone()), th.ansi[Env(l.clone()).ansi()]);
            bx = b.x + b.w + cw * 0.3;
        }
        y += ui.bh + gap;
        y = row(r, hits, y, FORM[1], &[(1, ""), (2, "")]);
        let user_ph = if redis {
            "optional (ACL)"
        } else if os {
            "basic auth, or none"
        } else if f.pw_from != PwFrom::Keychain && f.pw_from != PwFrom::AwsIam {
            "from the source"
        } else {
            ""
        };
        y = row(r, hits, y, FORM[3], &[(3, user_ph), (5, if os { "to open: logs-*" } else { "" })]);

        // ---- how the host is reached
        r.rect(x0, y - gap * 0.5, w, ui.line, ui.border);
        y += gap * 0.5;
        let vias = Via::ALL.iter().map(|x| (x.label(), *x == f.via, DbHit::FormVia(*x))).collect();
        y = choice(r, hits, y, "Via", vias);
        match f.via {
            Via::Direct if os => y = note(r, y, "Straight to Host:Port. SSL prefer: HTTPS when it answers, else HTTP; require: HTTPS only."),
            Via::Direct => y = note(r, y, "Straight to Host:Port."),
            Via::Ssh => y = row(r, hits, y, FORM[7], &[(7, "user@bastion[:port]")]),
            Via::Ec2 => y = row(r, hits, y, FORM[8], &[(8, "i-0abc…: SSM forwards to Host from it")]),
            Via::Ecs => {
                y = row(r, hits, y, FORM[9], &[(9, ""), (10, "")]);
                y = row(r, hits, y, FORM[11], &[(11, "else the first running one")]);
            }
            Via::Script => {
                y = row(r, hits, y, FORM[14], &[(14, "a command, run with sh -c")]);
                y = note(
                    r,
                    y,
                    "Gets $WICTERM_DB_HOST, $WICTERM_DB_PORT, $WICTERM_LOCAL_PORT. Listening on the local port: the tunnel. Ending well: a step, then Host:Port.",
                );
            }
        }
        if f.via.aws() {
            y = row(r, hits, y, "AWS", &[(12, "profile (else default)"), (13, "profile's")]);
        }

        // ---- the password
        r.rect(x0, y - gap * 0.5, w, ui.line, ui.border);
        y += gap * 0.5;
        let pws = f.pw_choices().into_iter().map(|p| (p.label(), p == f.pw_from, DbHit::FormPw(p))).collect();
        y = choice(r, hits, y, "Password", pws);
        match f.pw_from {
            PwFrom::Keychain => y = row(r, hits, y, "", &[(F_PASSWORD, "kept in the Keychain")]),
            PwFrom::AwsSecret => y = row(r, hits, y, FORM[15], &[(15, "id or ARN (JSON: username, password)")]),
            PwFrom::AwsIam => y = note(r, y, "An IAM token for User (aws rds generate-db-auth-token)."),
            PwFrom::TaskVar => {
                y = row(r, hits, y, FORM[16], &[(16, "a variable of the task")]);
                y = note(r, y, "Read with ECS Exec: a password, or a URL (user and database too).");
            }
            PwFrom::Command => {
                y = row(r, hits, y, FORM[17], &[(17, "run with sh -c")]);
                y = note(r, y, "Its last line: a password, or a URL (user and database too).");
            }
        }
        if f.aws() && !f.via.aws() {
            y = row(r, hits, y, "AWS", &[(12, "profile (else default)"), (13, "profile's")]);
        }

        // SSL and read-only.
        r.rect(x0, y - gap * 0.5, w, ui.line, ui.border);
        y += gap * 0.5;
        let ssl = format!("SSL: {}", f.ssl.label());
        let ro = if f.readonly { "☑ Read-only" } else { "☐ Read-only" };
        let b = ui.button(r, hits, fx, y, &ssl, false, DbHit::FormSsl, th.accent);
        ui.button(r, hits, b.x + b.w + cw * 0.4, y, ro, f.readonly, DbHit::FormReadonly, th.ansi[1]);
        y += ui.bh + ch;
        let field_pos = pos.into_inner().into_iter().map(|(i, t, b)| (i, scroll.content_y(t), scroll.content_y(b))).collect();
        scroll.end(r, y, hits, first_hit, with_alpha(th.fg, 0.25));
        if scroll.offset > 0.0 {
            r.rect(fr.x + ui.line, body_top - ui.line, fr.w - ui.line, ui.line, ui.border);
        }
        let mut y = fr.y + ch * 0.6;
        let title = if f.editing.is_some() { "Edit connection".to_string() } else { format!("New connection · {}", f.kind.label()) };
        let title = title.as_str();
        // Buttons on the title row, right-aligned.
        let mut bx = x0 + w;
        for (label, hit, on) in [("Cancel", DbHit::FormCancel, false), ("Save ↵", DbHit::FormSave, true), ("Test", DbHit::FormTest, false)] {
            bx -= ui.width(r, label);
            ui.button(r, hits, bx, y, label, on, hit, th.accent);
            bx -= cw * 0.4;
        }
        let tn = ((bx - x0) / cw).max(0.0) as usize;
        ui.text(r, x0, ui.ty(y, ui.bh), &title, th.fg, true, tn as f32 * ui.cw);
        y += ui.bh + (ch * 0.3).round();
        if let Some((m, c)) = status {
            ui.text(r, x0, y, &m, c, false, cols as f32 * ui.cw);
        }
        if let Some(f) = &mut v.form {
            f.scroll = scroll;
            f.field_pos = field_pos;
        }
    }

    // ------------------------------------------------ an open connection

    fn draw_db_conn(&self, r: &mut Renderer, area: Rect, v: &mut DbView, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) {
        let ic = self.icons(r);
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let pad = cw.round();
        let x0 = area.x + pad;
        let w = area.w - 2.0 * pad;
        let search = v.search.clone();
        let focus = v.focus;
        let detail_on = v.detail;
        let cell = v.cell.clone();
        let mut editor = AreaDraw { field: v.area.clone(), cell: v.area_cell, json: v.area_json, view: v.area_view, geom: v.area_geom };
        let edit_idx = v.conn().and_then(|c| v.specs.iter().position(|s| s.name == c.spec.name && s.source == c.spec.source));
        let Some(c) = v.conn_mut() else { return };
        let env_col = th.ansi[c.spec.env.ansi()];

        // Environment strip.
        let strip = (ui.line * 2.0).max(2.0);
        r.rect(area.x, area.y, area.w, strip, env_col);
        let mut y = area.y + strip + (ch * 0.4).round();

        // ---- toolbar: ◂, environment, name · database · version | buttons
        let b = ui.button(r, hits, x0, y, "◂ Connections", false, DbHit::Home, th.accent);
        let mut x = b.x + b.w + cw;
        x += ui.tag(r, x, y, ui.bh, c.spec.env.label(), env_col) + cw;
        let ty = ui.ty(y, ui.bh);
        let n = ui.text(r, x, ty, &c.spec.name, th.fg, true, 40.0 * ui.cw);
        x += n + 2.0 * cw;
        let info = match &c.state {
            State::Ready(ver) if c.is_redis() => format!("db {} · {ver}{}", c.rdb, if c.spec.readonly { " · read-only" } else { "" }),
            State::Ready(ver) if c.is_os() => format!("{ver}{}", if c.spec.readonly { " · read-only" } else { "" }),
            State::Ready(ver) => format!("{} · PostgreSQL {ver}{}", c.spec.database, if c.spec.readonly { " · read-only" } else { "" }),
            State::Connecting => "connecting…".into(),
            State::Failed(_) => "not connected".into(),
        };
        let mut rx = x0 + w;
        let mut right: Vec<(String, DbHit, bool, Rgba)> = vec![
            ("✕".into(), DbHit::Disconnect, false, th.accent),
            ("↻".into(), DbHit::Refresh, false, th.accent),
            (if c.is_redis() || c.is_os() { "› Console ⌘↵" } else { "› New query ⌘↵" }.into(), DbHit::NewQuery, false, th.accent),
        ];
        if c.is_redis() && !c.spec.readonly {
            right.push(("+ Key ⌘N".into(), DbHit::RNewKey, false, th.accent));
        }
        // Theme "nativo" has Data / Structure in the bar at the bottom.
        if let Some(t) = c.tabs.get(c.tab).filter(|t| t.browsable() && !ui.prop) {
            right.push(("Structure".into(), DbHit::Mode(true), t.structure, th.accent));
            right.push(("Data".into(), DbHit::Mode(false), !t.structure, th.accent));
        }
        for (label, hit, on, col) in right {
            rx -= ui.width(r, &label);
            ui.button(r, hits, rx, y, &label, on, hit, col);
            rx -= cw * 0.4;
        }
        let room = ((rx - x) / cw).max(0.0) as usize;
        ui.text(r, x, ty, &info, ui.muted, false, (room.saturating_sub(1)) as f32 * ui.cw);
        y += ui.bh + (ch * 0.4).round();
        r.rect(area.x, y, area.w, ui.line, ui.border);
        y += ui.line;

        // ---- not connected
        if !matches!(c.state, State::Ready(_)) {
            let mut yy = y + ch;
            match &c.state {
                State::Connecting => {
                    ui.text(r, x0, yy, &format!("Connecting to {}…", c.spec.target()), ui.muted, false, ((w / cw) as usize) as f32 * ui.cw);
                }
                State::Failed(e) => {
                    ui.text(r, x0, yy, "Could not connect", th.ansi[1], true, ((w / cw) as usize) as f32 * ui.cw);
                    yy += ch * 1.4;
                    for l in e.lines().take(8) {
                        ui.text(r, x0, yy, l, th.fg, false, ((w / cw) as usize) as f32 * ui.cw);
                        yy += ch * 1.2;
                    }
                    yy += ch * 0.6;
                    let b = ui.button(r, hits, x0, yy, "↻ Retry", false, DbHit::Retry, th.accent);
                    if let Some(i) = edit_idx {
                        ui.button(r, hits, b.x + b.w + cw * 0.5, yy, "Edit connection", false, DbHit::Edit(i), th.accent);
                    }
                }
                State::Ready(_) => {}
            }
            return;
        }

        // ---- objects on the left
        let ow = (area.w * 0.2).clamp(cw * 24.0, cw * 38.0).round();
        let orect = Rect { x: area.x, y, w: ow, h: area.y + area.h - y };
        r.rect(orect.x, orect.y, orect.w, orect.h, ui.panel);
        r.rect(orect.x + orect.w - ui.line, orect.y, ui.line, orect.h, ui.border);
        let open_obj = c.tabs.get(c.tab).and_then(|t| if let TabKind::Table(o) = &t.kind { Some(o.clone()) } else { None });
        let objs_rect = if c.is_redis() {
            let open_key = c.tabs.iter().find_map(|t| if let TabKind::Key(k) = &t.kind { Some(k.clone()) } else { None });
            self.draw_db_rkeys(r, orect, c, &search, focus == Focus::Search, open_key.as_deref(), ui, hits)
        } else {
            self.draw_db_objs(r, orect, c, &search, focus == Focus::Search, open_obj.as_ref(), ui, hits)
        };

        // ---- tabs and the tab's content
        let mx0 = orect.x + orect.w;
        let main = Rect { x: mx0, y, w: area.x + area.w - mx0, h: area.y + area.h - y };
        let mut ty0 = main.y + (ch * 0.35).round();
        let mut bx = main.x + pad;
        if !c.tabs.is_empty() {
            for (i, t) in c.tabs.iter().enumerate() {
                let dirty = t.pending() > 0;
                let glyph = match &t.kind {
                    TabKind::Table(o) => obj_glyph(o.kind),
                    TabKind::Query(_) => "›",
                    TabKind::Key(_) => "⚿",
                    TabKind::Index(_) => "⌕",
                };
                // "nativo": a table's badge is drawn on its own, before the title.
                let badge = match &t.kind {
                    TabKind::Table(o) => ic.db_object(o.kind),
                    _ => None,
                };
                let label = if badge.is_some() { fit(&t.title(), 24) } else { format!("{glyph} {}", fit(&t.title(), 24)) };
                let lead = if badge.is_some() { cw * 2.0 } else { 0.0 };
                // Room after the label: the dot of pending changes and ×.
                let extra = cw * if dirty { 4.2 } else { 2.4 } + lead;
                let bw = ui.width(r, &label) + extra;
                if bx + bw > main.x + main.w - pad {
                    break;
                }
                let on = i == c.tab;
                let rect = Rect { x: bx, y: ty0, w: bw, h: ui.bh };
                let hover = rect.contains(ui.mx, ui.my);
                let bg = if on { mix(th.bg, th.accent, 0.22) } else if hover { mix(th.bg, th.fg, 0.10) } else { mix(th.bg, th.fg, 0.05) };
                ui.fill(r, rect, bg, if on { mix(th.bg, th.accent, 0.45) } else { mix(th.bg, th.fg, 0.14) });
                if let Some(b) = badge {
                    r.text(rect.x + ui.pad() - cw * 0.25, ui.ty(ty0, ui.bh), b, th.fg, false, 2);
                }
                ui.text(r, rect.x + ui.pad() + lead, ui.ty(ty0, ui.bh), &label, if on { th.accent } else { th.fg }, on && !ui.prop, bw - extra);
                hits.push((rect, Hit::Db(DbHit::Tab(i))));
                let b = rect;
                if dirty {
                    ui.text(r, b.x + b.w - cw * 3.6, ui.ty(ty0, ui.bh), "●", th.ansi[3], false, cw * 1.5);
                }
                let xr = Rect { x: b.x + b.w - cw * 2.2, y: ty0, w: cw * 2.2, h: ui.bh };
                ui.text(r, xr.x + cw * 0.5, ui.ty(ty0, ui.bh), "×", if xr.contains(ui.mx, ui.my) { th.fg } else { ui.muted }, false, cw * 1.5);
                hits.push((xr, Hit::Db(DbHit::TabClose(i))));
                bx = b.x + b.w + cw * 0.4;
            }
            ty0 += ui.bh + (ch * 0.35).round();
            r.rect(main.x, ty0, main.w, ui.line, ui.border);
            ty0 += ui.line;
        }
        let body = Rect { x: main.x, y: ty0, w: main.w, h: main.y + main.h - ty0 };
        let ci = c.tab;
        let redis_help = [
            ("Pick a key on the left: ⌘F filters them, ↵ there scans with a pattern (user:*).", th.fg),
            ("", ui.muted),
            ("Edit a value in place (↵), ⌫ removes the element, ⌘I adds one, ⌘N makes a new key. Changes go to Redis at once.", ui.muted),
            ("› Console (⌘↵) opens a .redis file for this connection: ⌘↵ there runs the command under the cursor.", ui.muted),
        ];
        let prompt_y = body.y;
        let Some(t) = c.tabs.get_mut(ci) else {
            let cols = (body.w / cw) as usize;
            let mut yy = body.y + ch;
            let pg_help = [
                ("Pick a table on the left (⌘F searches them).", th.fg),
                ("", ui.muted),
                ("Edit cells in place (↵ or type), ⌫ marks a row for deletion, ⌘I adds one; ⌘S commits it all.", ui.muted),
                ("› New query (⌘↵) opens a .sql file for this connection: ⌘↵ there runs the statement under the cursor.", ui.muted),
            ];
            let os_help = [
                ("Pick an index on the left (⌘F filters them; . shows the system ones): it opens in Discover.", th.fg),
                ("", ui.muted),
                ("A pattern (logs-*) and ↵ in the filter searches several at once. In Discover, / writes a query (Lucene: status:500 AND service:api), the bars pick a time range and the histogram zooms in; Structure shows the mapping.", ui.muted),
                ("› Console (⌘↵) opens a .opensearch file for this connection, in the syntax of Dev Tools: ⌘↵ there runs the request under the cursor.", ui.muted),
            ];
            let help = match c.spec.kind {
                Kind::Redis => &redis_help,
                Kind::OpenSearch => &os_help,
                Kind::Postgres => &pg_help,
            };
            for (s, col) in help.iter().copied() {
                for l in wrap(s, cols.saturating_sub(2)) {
                    ui.text(r, body.x + pad, yy, &l, col, false, (cols.saturating_sub(2)) as f32 * ui.cw);
                    yy += ch * 1.2;
                }
            }
            v.objs_rect = objs_rect;
            if let Some(p) = &v.prompt {
                self.draw_db_prompt(r, Rect { x: main.x, y: prompt_y, w: main.w, h: 0.0 }, p, focus, ui, hits);
            }
            return;
        };
        if t.structure && ui.prop {
            // The bar at the bottom, to go back to the data.
            let data = if matches!(t.kind, TabKind::Index(_)) { "Documents" } else { "Data" };
            let bar_h = ui.bh + (ch * 0.5).round();
            let by = body.y + body.h - bar_h;
            self.draw_db_structure(r, Rect { h: body.h - bar_h, ..body }, t, ui);
            r.rect(body.x, by, body.w, ui.line, ui.border);
            ui.segmented(r, hits, body.x + pad, by + (ch * 0.25).round(), &[(data, false, DbHit::Mode(false)), ("Structure", true, DbHit::Mode(true))]);
        } else if t.structure {
            self.draw_db_structure(r, body, t, ui);
        } else {
            self.draw_db_tab(r, body, t, focus, &cell, detail_on, &mut editor, ui, hits);
        }
        v.objs_rect = objs_rect;
        v.area_view = editor.view;
        v.area_geom = editor.geom;
        if let Some(p) = &v.prompt {
            self.draw_db_prompt(r, Rect { x: main.x, y: prompt_y, w: main.w, h: 0.0 }, p, focus, ui, hits);
        }
    }

    /// Redis: the database, the pattern and the keys; returns the list's rect.
    #[allow(clippy::too_many_arguments)]
    fn draw_db_rkeys(&self, r: &mut Renderer, o: Rect, c: &mut Conn, search: &TextField, focused: bool, open: Option<&[u8]>, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) -> Rect {
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let pad = (cw * 0.8).round();
        let cols = ((o.w - 2.0 * pad) / cw) as usize;
        let mut y = o.y + (ch * 0.5).round();
        // Database: ‹ db 0 › and its keys.
        let b = ui.button(r, hits, o.x + pad, y, "‹", false, DbHit::RDb(-1), th.accent);
        let label = format!("db {}", c.rdb);
        let n = ui.text(r, b.x + b.w + cw * 0.6, ui.ty(y, ui.bh), &label, th.fg, true, 8.0 * ui.cw);
        let b2 = ui.button(r, hits, b.x + b.w + cw * 1.2 + n, y, "›", false, DbHit::RDb(1), th.accent);
        let keys = c.rdbs.iter().find(|(d, _)| *d == c.rdb).map(|(_, k)| *k).unwrap_or(c.rkeys.len() as i64);
        let others: Vec<String> = c.rdbs.iter().filter(|(d, k)| *d != c.rdb && *k > 0).map(|(d, _)| format!("db{d}")).collect();
        let mut info = format!("{} keys", short_count(keys));
        if !others.is_empty() {
            info.push_str(&format!(" · also {}", others.join(" ")));
        }
        let ix = b2.x + b2.w + cw * 0.6;
        let room = ((o.x + o.w - pad - ix) / cw).max(0.0) as usize;
        ui.text(r, ix, ui.ty(y, ui.bh), &info, ui.muted, false, room as f32 * ui.cw);
        y += ui.bh + (ch * 0.4).round();
        let srect = Rect { x: o.x + pad, y, w: o.w - 2.0 * pad, h: ui.bh };
        ui.field(r, srect, "⌕", search, focused, "Filter  ⌘F   ↵ scans: user:*", false);
        hits.push((srect, Hit::Db(DbHit::Search)));
        y += ui.bh + (ch * 0.4).round();
        if !c.rpattern.is_empty() {
            ui.text(r, o.x + pad, y, &format!("SCAN MATCH {}", c.rpattern), ui.muted, false, cols as f32 * ui.cw);
            y += ch * 1.3;
        }
        // Footer: a scan that stopped early.
        let foot = if c.rtruncated { ch * 1.4 } else { 0.0 };
        if c.rtruncated {
            ui.text(r, o.x + pad, o.y + o.h - ch * 1.3, &format!("first {} keys: refine the pattern", redis::MAX_KEYS), th.ansi[3], false, cols as f32 * ui.cw);
        }
        let list = Rect { x: o.x, y, w: o.w, h: o.y + o.h - y - foot };
        let lh = (ch * (1.0 + (ui.rh / ch - 1.0) * 0.6)).round();
        let fit_n = ((list.h / lh).floor() as usize).max(1);
        c.obj_fit = fit_n;
        let vis = c.visible_objs(&search.text());
        c.obj_scroll = c.obj_scroll.min(vis.len().saturating_sub(fit_n));
        if vis.is_empty() {
            let msg = if c.rloading { "Scanning…" } else if c.rkeys.is_empty() { "No keys." } else { "Nothing matches." };
            ui.text(r, o.x + pad, y + ch * 0.3, msg, ui.muted, false, cols as f32 * ui.cw);
        }
        for i in vis.iter().skip(c.obj_scroll).take(fit_n) {
            let k = &c.rkeys[*i];
            let rect = Rect { x: o.x, y, w: o.w - ui.line, h: lh };
            let is_open = open == Some(k.name.as_slice());
            if is_open {
                r.rect(rect.x, rect.y, rect.w, rect.h, with_alpha(th.accent, 0.18));
            } else if c.obj_sel == Some(*i) {
                r.rect(rect.x, rect.y, rect.w, rect.h, mix(th.bg, th.fg, 0.08));
            } else if rect.contains(ui.mx, ui.my) {
                r.rect(rect.x, rect.y, rect.w, rect.h, mix(th.bg, th.fg, 0.05));
            }
            let ty = ui.ty(y, lh);
            ui.text(r, o.x + pad, ty, rtype_tag(&k.ty), rtype_color(th, &k.ty), false, 4.0 * ui.cw);
            let ttl = if k.ttl >= 0 { redis::ttl_text(k.ttl).split(' ').next().unwrap_or("").to_string() } else { String::new() };
            let tn = ttl.chars().count();
            let nn = cols.saturating_sub(tn + 6);
            ui.text(r, o.x + pad + cw * 5.0, ty, &one_line(&k.label()), th.fg, false, nn as f32 * ui.cw);
            let tw = r.ui_width(&ttl, false);
            ui.text(r, o.x + o.w - pad - tw, ty, &ttl, th.ansi[3], false, tw + 1.0);
            hits.push((rect, Hit::Db(DbHit::Obj(*i))));
            y += lh;
        }
        list
    }

    /// The Redis prompt (new key, add, rename, TTL), over the top of the main panel.
    fn draw_db_prompt(&self, r: &mut Renderer, at: Rect, p: &Prompt, focus: Focus, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) {
        // Above the grid's text.
        let layer = r.layer;
        r.layer = Layer::Overlay;
        self.draw_db_prompt_in(r, at, p, focus, ui, hits);
        r.layer = layer;
    }

    fn draw_db_prompt_in(&self, r: &mut Renderer, at: Rect, p: &Prompt, focus: Focus, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) {
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let pad = (cw * 1.2).round();
        let gap = (ch * 0.4).round();
        let x0 = at.x + pad;
        let w = at.w - 2.0 * pad;
        let rows = 1 + usize::from(p.kind == PromptKind::NewKey) + p.fields.len() + 1;
        let h = gap + ch * 1.4 + rows as f32 * (ui.bh + gap);
        let bg = Rect { x: at.x, y: at.y, w: at.w, h };
        r.shadow(bg.x, bg.y, bg.w, bg.h, 0.0, ch * 0.8, with_alpha(th.bg, 0.6));
        r.rect(bg.x, bg.y, bg.w, bg.h, ui.panel);
        r.rect(bg.x, bg.y + bg.h - ui.line, bg.w, ui.line, ui.border);
        hits.push((bg, Hit::Db(DbHit::PromptField(usize::MAX))));
        let mut y = at.y + gap;
        let cols = (w / cw) as usize;
        ui.text(r, x0, y, &p.title(), th.fg, true, cols as f32 * ui.cw);
        y += ch * 1.4;
        let lw = cw * 9.0;
        if p.kind == PromptKind::NewKey {
            ui.text(r, x0, ui.ty(y, ui.bh), "type", ui.muted, false, 8.0 * ui.cw);
            let mut bx = x0 + lw;
            for (i, t) in RTYPES.iter().enumerate() {
                let b = ui.button(r, hits, bx, y, t, p.ty == *t, DbHit::PromptType(i), rtype_color(th, t));
                bx = b.x + b.w + cw * 0.4;
            }
            y += ui.bh + gap;
        }
        for (i, (label, f)) in p.fields.iter().enumerate() {
            ui.text(r, x0, ui.ty(y, ui.bh), label, ui.muted, false, 8.0 * ui.cw);
            let rect = Rect { x: x0 + lw, y, w: w - lw, h: ui.bh };
            ui.field(r, rect, "", f, focus == Focus::Prompt(i), "", false);
            hits.push((rect, Hit::Db(DbHit::PromptField(i))));
            y += ui.bh + gap;
        }
        let mut bx = x0 + w;
        for (label, hit, on) in [("Cancel", DbHit::PromptCancel, false), ("OK ↵", DbHit::PromptOk, true)] {
            bx -= ui.width(r, label);
            ui.button(r, hits, bx, y, label, on, hit, th.accent);
            bx -= cw * 0.4;
        }
        ui.text(r, x0, ui.ty(y, ui.bh), "tab next field · esc cancels", ui.muted, false, (((bx - x0) / cw).max(0.0) as usize) as f32 * ui.cw);
    }

    /// The tables and views; returns the list's rect.
    #[allow(clippy::too_many_arguments)]
    fn draw_db_objs(&self, r: &mut Renderer, o: Rect, c: &mut Conn, search: &TextField, focused: bool, open: Option<&Obj>, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) -> Rect {
        let ic = self.icons(r);
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let pad = (cw * 0.8).round();
        let mut y = o.y + (ch * 0.5).round();
        let srect = Rect { x: o.x + pad, y, w: o.w - 2.0 * pad, h: ui.bh };
        let ph = if c.is_os() { "Filter  ⌘F   ↵ on logs-*: Discover" } else { "Search  ⌘F" };
        ui.field(r, srect, "⌕", search, focused, ph, false);
        hits.push((srect, Hit::Db(DbHit::Search)));
        y += ui.bh + (ch * 0.5).round();
        let list = Rect { x: o.x, y, w: o.w, h: o.y + o.h - y };
        let lh = (ch * (1.0 + (ui.rh / ch - 1.0) * 0.6)).round();
        let fit_n = ((list.h / lh).floor() as usize).max(1);
        c.obj_fit = fit_n;
        let vis = c.visible_objs(&search.text());
        c.obj_scroll = c.obj_scroll.min(vis.len().saturating_sub(fit_n));
        let cols = ((o.w - 2.0 * pad) / cw) as usize;
        if vis.is_empty() {
            let msg = match (c.objects.is_empty(), c.is_os()) {
                (true, true) => "No indices.",
                (true, false) => "No tables.",
                _ => "Nothing matches.",
            };
            ui.text(r, o.x + pad, y + ch * 0.3, msg, ui.muted, false, cols as f32 * ui.cw);
        }
        let mut last_schema = String::new();
        for (k, i) in vis.iter().enumerate().skip(c.obj_scroll).take(fit_n) {
            let ob = &c.objects[*i];
            let _ = k;
            let rect = Rect { x: o.x, y, w: o.w - ui.line, h: lh };
            let is_open = open.is_some_and(|x| x == ob);
            let sel = c.obj_sel == Some(*i);
            if is_open {
                r.rect(rect.x, rect.y, rect.w, rect.h, with_alpha(th.accent, 0.18));
            } else if sel {
                r.rect(rect.x, rect.y, rect.w, rect.h, mix(th.bg, th.fg, 0.08));
            } else if rect.contains(ui.mx, ui.my) {
                r.rect(rect.x, rect.y, rect.w, rect.h, mix(th.bg, th.fg, 0.05));
            }
            let ty = ui.ty(y, lh);
            if c.spec.kind == Kind::OpenSearch {
                // Health dot (indices), ⇢ alias, ≋ data stream; documents on the right.
                let (glyph, gcol) = match ob.kind {
                    'a' => ("⇢", ui.muted),
                    's' => ("≋", health_color(th, &ob.schema)),
                    _ => ("●", health_color(th, &ob.schema)),
                };
                ui.text(r, o.x + pad, ty, glyph, gcol, false, 2.0 * ui.cw);
                let count = if ob.rows >= 0 { short_count(ob.rows) } else if ob.kind == 'a' { "alias".into() } else { "stream".into() };
                let nn = cols.saturating_sub(count.chars().count() + 3);
                ui.text(r, o.x + pad + cw * 2.0, ty, &ob.name, if ob.schema == "closed" { ui.muted } else { th.fg }, false, nn as f32 * ui.cw);
                let tw = r.ui_width(&count, false);
                ui.text(r, o.x + o.w - pad - tw, ty, &count, ui.muted, false, tw + 1.0);
                hits.push((rect, Hit::Db(DbHit::Obj(*i))));
                y += lh;
                continue;
            }
            let label = if ob.schema != "public" && ob.schema != last_schema { format!("{}.{}", ob.schema, ob.name) } else { ob.name.clone() };
            last_schema = ob.schema.clone();
            match ic.db_object(ob.kind) {
                Some(b) => {
                    r.text(o.x + pad - cw * 0.25, ty, b, th.fg, false, 2);
                }
                None => {
                    ui.text(r, o.x + pad, ty, obj_glyph(ob.kind), if is_open { th.accent } else { ui.muted }, false, 2.0 * ui.cw);
                }
            }
            let count = if ob.kind == 'v' { String::new() } else { short_count(ob.rows) };
            let cn = count.chars().count();
            let nn = cols.saturating_sub(cn + 3);
            ui.text(r, o.x + pad + cw * 2.0, ty, &label, th.fg, false, nn as f32 * ui.cw);
            let tw = r.ui_width(&count, false);
            ui.text(r, o.x + o.w - pad - tw, ty, &count, ui.muted, false, tw + 1.0);
            hits.push((rect, Hit::Db(DbHit::Obj(*i))));
            y += lh;
        }
        list
    }

    /// A table tab's rows (or a query tab's results), with its bars.
    #[allow(clippy::too_many_arguments)]
    fn draw_db_tab(&self, r: &mut Renderer, body: Rect, t: &mut Tab, focus: Focus, cell: &TextField, detail_on: bool, area: &mut AreaDraw, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) {
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let pad = cw.round();
        let mut y = body.y + (ch * 0.35).round();
        let is_table = matches!(t.kind, TabKind::Table(_));

        // ---- top bar: WHERE (tables), the key's header (Redis) or the results and the statement (queries)
        if let (TabKind::Key(key), Some(info)) = (&t.kind, &t.rinfo) {
            let mut x = body.x + pad;
            x += ui.tag(r, x, y, ui.bh, &info.ty, rtype_color(th, &info.ty)) + cw;
            let mut rx = body.x + body.w - pad;
            if t.editable() {
                let mut btns = vec![("Delete", DbHit::RDeleteKey), ("Rename", DbHit::RRename), ("TTL", DbHit::RTtl)];
                if info.ty != "string" {
                    btns.push(("+ Add ⌘I", DbHit::RAdd));
                }
                for (label, hit) in btns {
                    rx -= ui.width(r, label);
                    ui.button(r, hits, rx, y, label, false, hit, if label == "Delete" { th.ansi[1] } else { th.accent });
                    rx -= cw * 0.4;
                }
            }
            let ttl = if info.ttl >= 0 { format!("TTL {}", redis::ttl_text(info.ttl)) } else { "no expiry".into() };
            let mut meta = vec![ttl];
            if info.ty == "string" {
                meta.push(format!("{} bytes", thousands(info.len)));
            } else {
                meta.push(format!("{} item{}", thousands(info.len), if info.len == 1 { "" } else { "s" }));
            }
            if !info.encoding.is_empty() {
                meta.push(info.encoding.clone());
            }
            if info.memory > 0 {
                meta.push(human_bytes(info.memory));
            }
            let room = ((rx - x) / cw).max(0.0) as usize;
            let name = redis::show(key);
            let n = ui.text(r, x, ui.ty(y, ui.bh), &name, th.fg, true, (room.min(60)) as f32 * ui.cw);
            ui.text(r, x + n + 2.0 * cw, ui.ty(y, ui.bh), &meta.join(" · "), if info.ttl >= 0 { th.ansi[3] } else { ui.muted }, false, room as f32 * cw - n - 2.0 * cw);
        } else if t.is_key() {
            ui.text(r, body.x + pad, ui.ty(y, ui.bh), &t.title(), th.fg, true, 60.0 * ui.cw);
        } else if matches!(t.kind, TabKind::Index(_)) {
            // The query, and the time range on the right (when there is a time field).
            let mut rx = body.x + body.w - pad;
            if t.os_meta.as_ref().is_none_or(|m| m.time_field.is_some()) {
                let custom = matches!(t.os_range, Range::Between(..));
                let mut items: Vec<(&str, bool, DbHit)> = Vec::new();
                if custom {
                    items.push(("Zoomed", true, DbHit::OsRange(usize::MAX)));
                }
                for (i, (label, rg)) in OS_RANGES.iter().enumerate() {
                    items.push((label, !custom && t.os_range == *rg, DbHit::OsRange(i)));
                }
                let total: f32 = items.iter().map(|(l, ..)| (r.ui_width(l, false) + 2.0 * ui.pad()).round()).sum();
                rx -= total;
                ui.segmented(r, hits, rx, y, &items);
                rx -= cw * 0.6;
            }
            let frect = Rect { x: body.x + pad, y, w: (rx - body.x - pad).max(cw * 12.0), h: ui.bh };
            ui.field(r, frect, "⌕", &t.where_, focus == Focus::Where, "Search (/), then ↵   Lucene: status:500 AND service:api   message:\"timed out\"", false);
            hits.push((frect, Hit::Db(DbHit::Where)));
        } else if is_table {
            ui.text(r, body.x + pad, ui.ty(y, ui.bh), "WHERE", ui.muted, true, 8.0 * ui.cw);
            let mut rx = body.x + body.w - pad;
            if t.editable() {
                rx -= ui.width(r, "+ Row ⌘I");
                ui.button(r, hits, rx, y, "+ Row ⌘I", false, DbHit::AddRow, th.accent);
                rx -= cw * 0.6;
            }
            if let Some((col, desc)) = &t.order {
                let s = format!("ORDER BY {col} {}", if *desc { "↓" } else { "↑" });
                let n = r.ui_width(&s, false);
                rx -= n;
                ui.text(r, rx, ui.ty(y, ui.bh), &s, ui.muted, false, n + 1.0);
                rx -= cw;
            }
            let fx = body.x + pad + r.ui_width("WHERE", true).max(cw * 5.0) + cw * 1.5;
            let frect = Rect { x: fx, y, w: (rx - fx - cw * 0.5).max(cw * 12.0), h: ui.bh };
            ui.field(r, frect, "", &t.where_, focus == Focus::Where, "condition, then ↵   status = 'active' AND created_at > now() - interval '30 days'", false);
            hits.push((frect, Hit::Db(DbHit::Where)));
        } else {
            let mut bx = body.x + pad;
            if t.results.len() > 1 {
                for (i, g) in t.results.iter().enumerate() {
                    let label = if g.cols.is_empty() { g.tag.clone() } else { format!("{} · {}", i + 1, g.tag) };
                    let b = ui.button(r, hits, bx, y, &label, i == t.result, DbHit::Result(i), th.accent);
                    bx = b.x + b.w + cw * 0.4;
                    if bx > body.x + body.w * 0.6 {
                        break;
                    }
                }
                bx += cw * 0.6;
            }
            let room = ((body.x + body.w - pad - bx) / cw).max(0.0) as usize;
            ui.text(r, bx, ui.ty(y, ui.bh), &one_line(&t.sql), ui.muted, false, room as f32 * ui.cw);
        }
        y += ui.bh + (ch * 0.35).round();
        r.rect(body.x, y, body.w, ui.line, ui.border);
        y += ui.line;

        // ---- Discover: the histogram of the hits over time
        if let Some(m) = t.os_meta.clone().filter(|m| !m.buckets.is_empty()) {
            let hh = (ch * 5.5).round().min((body.h * 0.3).round());
            self.draw_db_hist(r, Rect { x: body.x, y, w: body.w, h: hh }, &m, ui, hits);
            y += hh;
            r.rect(body.x, y, body.w, ui.line, ui.border);
            y += ui.line;
        }

        // ---- bottom bar
        let bar_h = ui.bh + (ch * 0.5).round();
        let by = body.y + body.h - bar_h;
        r.rect(body.x, by, body.w, ui.line, ui.border);
        let bty = by + (ch * 0.25).round();
        let pending = t.pending();
        let mut lx = body.x + pad;
        if pending > 0 {
            r.rect(body.x, by + ui.line, body.w, bar_h - ui.line, mix(th.bg, th.ansi[3], 0.06));
        }
        if is_table && ui.prop {
            lx = ui.segmented(r, hits, lx, bty, &[("Data", true, DbHit::Mode(false)), ("Structure", false, DbHit::Mode(true))]) + cw;
        }
        if pending > 0 {
            let s = format!("● {pending} change{}", if pending == 1 { "" } else { "s" });
            let n = ui.text(r, lx, ui.ty(bty, ui.bh), &s, th.ansi[3], true, 20.0 * ui.cw);
            lx += n + 2.0 * cw;
            for (label, hit, on) in [("Copy SQL", DbHit::CopySql, false), ("Discard", DbHit::Discard, false), ("Commit ⌘S", DbHit::Commit, true)] {
                let b = ui.button(r, hits, lx, bty, label, on, hit, th.ansi[2]);
                lx = b.x + b.w + cw * 0.4;
            }
        } else if let Some(e) = &t.error {
            let first = e.lines().next().unwrap_or("");
            let room = ((body.w * 0.6) / cw) as usize;
            ui.text(r, lx, ui.ty(bty, ui.bh), &first, th.ansi[1], false, room as f32 * ui.cw);
        } else if t.loading {
            ui.text(r, lx, ui.ty(bty, ui.bh), "running…   ⌘. cancels", th.ansi[3], false, 24.0 * ui.cw);
        } else if let Some(g) = t.grid() {
            let s = if is_table {
                String::new()
            } else if let Some(m) = &t.os_meta {
                let mut s = format!("{}{} hits", if m.exact { "" } else { "≥" }, thousands(m.total));
                match &m.time_field {
                    Some(f) => s.push_str(&format!(" · {f}")),
                    None => s.push_str(" · no time field"),
                }
                if let Range::Between(a, b) = t.os_range {
                    s.push_str(&format!(" · {} – {}", os::time_text(a, m.interval), os::time_text(b, m.interval)));
                }
                if !g.tag.is_empty() {
                    s.push_str(&format!(" · {}", g.tag));
                }
                s
            } else if let (true, Some(info)) = (t.is_key(), &t.rinfo) {
                if g.truncated && info.ty == "string" {
                    "first 1 MB shown".to_string()
                } else if g.truncated {
                    format!("first {} of {}", thousands(g.rows.len() as i64), thousands(info.len))
                } else {
                    String::new()
                }
            } else if g.truncated {
                format!("{} · first {} rows", g.tag, db::MAX_ROWS)
            } else {
                g.tag.clone()
            };
            let room = if t.browsable() { body.w * 0.55 } else { 40.0 * ui.cw };
            ui.text(r, lx, ui.ty(bty, ui.bh), &s, ui.muted, false, room);
        }
        // Right: rows, pages, time.
        let mut rx = body.x + body.w - pad;
        let ms = if t.loading { String::new() } else { format!("{} ms", t.ms) };
        rx -= r.ui_width(&ms, false);
        ui.text(r, rx, ui.ty(bty, ui.bh), &ms, ui.muted, false, body.w);
        if t.browsable() {
            rx -= cw;
            for (label, d) in [("›", 1i8), ("‹", -1i8)] {
                rx -= ui.width(r, label);
                ui.button(r, hits, rx, bty, label, false, DbHit::Page(d), th.accent);
                rx -= cw * 0.3;
            }
            let shown = t.page_rows();
            let (total, exact) = match &t.kind {
                TabKind::Table(o) if t.where_.text().trim().is_empty() => (o.rows, false),
                TabKind::Index(_) => (t.os_meta.as_ref().map(|m| m.total).unwrap_or(0), true),
                _ => (0, false),
            };
            let s = if shown == 0 {
                if matches!(t.kind, TabKind::Index(_)) { "no documents" } else { "no rows" }.to_string()
            } else {
                let mut s = format!("{}–{}", thousands((t.offset + 1) as i64), thousands((t.offset + shown) as i64));
                if total > 0 {
                    s.push_str(&format!(" of {}{}", if exact { "" } else { "~" }, thousands(total.max((t.offset + shown) as i64))));
                }
                s
            };
            let n = r.ui_width(&s, false);
            rx -= n + cw;
            ui.text(r, rx, ui.ty(bty, ui.bh), &s, ui.muted, false, n + 1.0);
        }

        // ---- grid and detail
        let gh = by - y;
        let mut grid = Rect { x: body.x, y, w: body.w, h: gh };
        let editing = area.cell.is_some_and(|(tid, _, _)| tid == t.id);
        let show_detail = editing || detail_on && t.sel.is_some() && t.grid().is_some_and(|g| !g.cols.is_empty()) && body.w > cw * 80.0;
        if show_detail {
            let dw = if editing { (body.w * 0.5).clamp(cw * 40.0, cw * 90.0).min(body.w - cw * 12.0) } else { (body.w * 0.3).clamp(cw * 36.0, cw * 56.0) }.round();
            grid.w -= dw;
            let d = Rect { x: grid.x + grid.w, y, w: dw, h: gh };
            r.rect(d.x, d.y, d.w, d.h, ui.panel);
            r.rect(d.x, d.y, ui.line, d.h, ui.border);
            if editing {
                self.draw_db_area(r, d, t, focus == Focus::Area, area, ui, hits);
            } else {
                self.draw_db_detail(r, d, t, ui, hits);
            }
        } else {
            t.detail_rect = Rect::default();
        }
        match t.grid() {
            Some(g) if !g.cols.is_empty() => self.draw_db_grid(r, grid, t, focus, cell, ui, hits),
            Some(g) => {
                ui.text(r, body.x + pad, y + ch, &g.tag, th.fg, false, 60.0 * ui.cw);
            }
            None => {
                let mut yy = y + ch;
                if let Some(e) = &t.error {
                    for l in e.lines().take(10) {
                        r.text(body.x + pad, yy, l, th.ansi[1], false, (grid.w / cw) as usize);
                        yy += ch * 1.2;
                    }
                } else if t.loading {
                    ui.text(r, body.x + pad, yy, "Loading…", ui.muted, false, 20.0 * ui.cw);
                }
            }
        }
    }

    /// Discover's histogram: a bar per interval, the hovered one told above
    /// (a click zooms into it), the span below.
    fn draw_db_hist(&self, r: &mut Renderer, a: Rect, m: &os::Meta, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) {
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let pad = cw.round();
        let n = m.buckets.len().max(1);
        let max = m.buckets.iter().map(|b| b.1).max().unwrap_or(0).max(1);
        let text_y = a.y + (ch * 0.25).round();
        let top = a.y + (ch * 1.5).round();
        let axis = (ch * 1.3).round();
        let bottom = a.y + a.h - axis;
        let (x0, w) = (a.x + pad, a.w - 2.0 * pad);
        let bw = w / n as f32;
        let gap = if bw >= cw * 0.5 { (bw * 0.18).max(ui.line) } else { 0.0 };
        let mut hover = None;
        for (i, (_, count)) in m.buckets.iter().enumerate() {
            let bx = x0 + i as f32 * bw;
            let col = Rect { x: bx, y: top, w: bw, h: bottom - top };
            let over = col.contains(ui.mx, ui.my);
            if over {
                hover = Some(i);
                r.rect(col.x, col.y, col.w, col.h, mix(th.bg, th.fg, 0.05));
            }
            if *count > 0 {
                let h = ((bottom - top) * *count as f32 / max as f32).max(ui.line * 2.0);
                r.rect(bx + gap * 0.5, bottom - h, (bw - gap).max(1.0), h, if over { th.accent } else { with_alpha(th.accent, 0.6) });
            }
            hits.push((col, Hit::Db(DbHit::OsBucket(i))));
        }
        r.rect(x0, bottom, w, ui.line, ui.border);
        let (text, col) = match hover {
            Some(i) => {
                let (at, c) = m.buckets[i];
                (format!("{} · {} hit{} · click to zoom in", os::time_text(at, m.interval), thousands(c), if c == 1 { "" } else { "s" }), th.fg)
            }
            None => (format!("{}{} hits · a bar each {}", if m.exact { "" } else { "≥" }, thousands(m.total), os::fixed(m.interval)), ui.muted),
        };
        let peak = format!("max {}", thousands(max));
        let pw = r.ui_width(&peak, false);
        ui.text(r, x0, text_y, &text, col, false, w - pw - cw);
        ui.text(r, x0 + w - pw, text_y, &peak, ui.muted, false, pw + 1.0);
        if let Some((lo, hi)) = m.bounds {
            let ay = bottom + ((axis - ch) / 2.0).round();
            let (l, h) = (os::time_text(lo, m.interval), os::time_text(hi, m.interval));
            ui.text(r, x0, ay, &l, ui.muted, false, w / 2.0);
            let hw = r.ui_width(&h, false);
            ui.text(r, x0 + w - hw, ay, &h, ui.muted, false, hw + 1.0);
        }
    }

    fn draw_db_grid(&self, r: &mut Renderer, area: Rect, t: &mut Tab, focus: Focus, cell: &TextField, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) {
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let Some(g) = t.results.get(t.result) else { return };
        let page = g.rows.len();
        let rows = page + t.inserted;
        let ncols = g.cols.len();
        // Column widths in cells, from the header and the first rows.
        let mut widths: Vec<usize> = g.cols.iter().map(|c| c.chars().count() + 2).collect();
        for row in g.rows.iter().take(200) {
            for (i, v) in row.iter().enumerate() {
                let n = v.as_deref().map(|s| one_line(s).chars().count()).unwrap_or(4);
                if n > widths[i] {
                    widths[i] = n;
                }
            }
        }
        for w in &mut widths {
            *w = (*w).clamp(4, 40);
        }
        let num_w = (rows.max(1).to_string().len() + 1).max(3);
        let x0 = area.x + cw * 0.5;
        let data_x = x0 + (num_w as f32 + 1.0) * cw;
        let right = area.x + area.w;
        t.hscroll = t.hscroll.min(ncols.saturating_sub(1));
        // Scroll right until the selected column shows.
        if std::mem::take(&mut t.reveal_col) {
            if let Some((_, sc)) = t.sel {
                // Enough of the column to read it (all of a narrow one):
                // the columns on its left stay while they can.
                let need = (widths[sc].min(16) as f32 + 1.0) * cw;
                let fits = |from: usize| {
                    let start: f32 = widths[from..sc.max(from)].iter().map(|w| (*w as f32 + 1.0) * cw).sum();
                    data_x + start + need <= right
                };
                while t.hscroll < sc && !fits(t.hscroll) {
                    t.hscroll += 1;
                }
            }
        }
        // The columns on screen.
        let mut col_x: Vec<(usize, f32, usize)> = Vec::new();
        let mut x = data_x;
        for (ci, w) in widths.iter().enumerate().skip(t.hscroll) {
            if x >= right {
                break;
            }
            let room = ((right - x) / cw) as usize;
            col_x.push((ci, x, (*w).min(room.saturating_sub(1))));
            x += (*w as f32 + 1.0) * cw;
        }
        let rh = ui.rh;
        let off = ((rh - ch) / 2.0).round();
        // Header.
        let mut y = area.y;
        r.rect(area.x, y, area.w, rh, mix(th.bg, th.fg, 0.03));
        r.text(x0, y + off, "#", ui.muted, false, num_w);
        for (ci, x, w) in &col_x {
            let name = &g.cols[*ci];
            let arrow = match &t.order {
                Some((n, d)) if n == name => if *d { " ↓" } else { " ↑" },
                _ => "",
            };
            let rect = Rect { x: x - cw * 0.5, y, w: (*w as f32 + 1.0) * cw, h: rh };
            if rect.contains(ui.mx, ui.my) && t.browsable() {
                r.rect(rect.x, rect.y, rect.w, rect.h, mix(th.bg, th.fg, 0.07));
            }
            ui.text(r, *x, y + off, &format!("{name}{arrow}"), ui.muted, true, (*w) as f32 * ui.cw);
            if t.browsable() {
                hits.push((rect, Hit::Db(DbHit::Header(*ci))));
            }
        }
        y += rh;
        r.rect(area.x, y - ui.line, area.w, ui.line, ui.border);
        let fit_rows = ((area.y + area.h - y) / rh).floor().max(1.0) as usize;
        t.fit = fit_rows;
        t.scroll = t.scroll.min(rows.saturating_sub(fit_rows));
        if rows == 0 {
            ui.text(r, x0, y + off, "No rows.", ui.muted, false, 20.0 * ui.cw);
        }
        let line_col = mix(th.bg, th.fg, 0.07);
        let editable = t.editable();
        for ri in t.scroll..(t.scroll + fit_rows).min(rows) {
            let rect = Rect { x: area.x, y, w: area.w, h: rh };
            let new = ri >= page;
            let deleted = t.deleted.contains(&ri);
            let row_sel = t.sel.is_some_and(|(r0, _)| r0 == ri);
            let bg = if deleted {
                Some(mix(th.bg, th.ansi[1], 0.12))
            } else if new {
                Some(mix(th.bg, th.ansi[2], 0.10))
            } else if row_sel {
                Some(with_alpha(th.accent, 0.12))
            } else if rect.contains(ui.mx, ui.my) {
                Some(mix(th.bg, th.fg, 0.04))
            } else if ui.zebra && ri % 2 == 1 {
                Some(mix(th.bg, th.fg, 0.025))
            } else {
                None
            };
            if let Some(bg) = bg {
                r.rect(rect.x, rect.y, rect.w, rect.h, bg);
            }
            let num = if new { "+".to_string() } else { (t.offset + ri + 1).to_string() };
            let ncol = if deleted { th.ansi[1] } else if new { th.ansi[2] } else { ui.muted };
            r.text(x0 + (num_w - num.chars().count()) as f32 * cw, y + off, &num, ncol, false, num_w);
            for (ci, x, w) in &col_x {
                let (val, edited) = t.value(ri, *ci);
                let crect = Rect { x: x - cw * 0.5, y, w: (*w as f32 + 1.0) * cw, h: rh };
                if edited && !deleted {
                    r.rect(crect.x, crect.y, crect.w, crect.h, mix(th.bg, th.ansi[3], 0.16));
                }
                let is_sel = t.sel == Some((ri, *ci));
                if is_sel && focus == Focus::Cell {
                    let fr = Rect { x: crect.x, y: crect.y + ui.line, w: crect.w.max(cw * 20.0).min(right - crect.x), h: rh - 2.0 * ui.line };
                    r.rect(fr.x, fr.y, fr.w, fr.h, mix(th.bg, th.fg, 0.1));
                    cell.draw(r, *x, y + off, ((fr.w / cw) as usize).saturating_sub(1), th.fg, th.accent, false);
                } else {
                    let (text, col) = match &val {
                        None if new && !edited => ("DEFAULT".to_string(), ui.muted),
                        None => ("NULL".to_string(), ui.muted),
                        Some(s) => (one_line(s), if deleted { ui.muted } else if edited { th.ansi[11] } else { th.fg }),
                    };
                    r.text(*x, y + off, &fit(&text, *w), col, false, *w);
                }
                if deleted {
                    r.rect(crect.x, y + rh / 2.0, crect.w, ui.line, with_alpha(th.ansi[1], 0.6));
                }
                if is_sel {
                    let a = th.accent;
                    let l = ui.line * 1.5;
                    r.rect(crect.x, crect.y, crect.w, l, a);
                    r.rect(crect.x, crect.y + rh - l, crect.w, l, a);
                    r.rect(crect.x, crect.y, l, rh, a);
                    r.rect(crect.x + crect.w - l, crect.y, l, rh, a);
                }
                if ui.grid == super::style::GridLines::All {
                    r.rect(crect.x + crect.w - ui.line, y, ui.line, rh, line_col);
                }
                hits.push((crect, Hit::Db(DbHit::Cell(ri, *ci))));
            }
            if ui.grid != super::style::GridLines::None {
                r.rect(area.x, y + rh - ui.line, area.w, ui.line, line_col);
            }
            y += rh;
        }
        let _ = editable;
        // Scroll positions.
        if rows > fit_rows {
            let track = area.h - rh;
            let hh = (track * fit_rows as f32 / rows as f32).max(ch);
            let yy = area.y + rh + (track - hh) * t.scroll as f32 / (rows - fit_rows) as f32;
            r.rrect(area.x + area.w - cw * 0.45, yy, cw * 0.3, hh, cw * 0.15, with_alpha(th.fg, 0.2));
        }
        if t.hscroll > 0 || col_x.last().is_some_and(|(ci, _, _)| *ci + 1 < ncols) {
            let shown = col_x.len().max(1) as f32;
            let tw = area.w - data_x + area.x;
            let ww = (tw * shown / ncols as f32).max(cw * 2.0);
            let xx = data_x + (tw - ww) * t.hscroll as f32 / (ncols as f32 - shown).max(1.0);
            r.rrect(xx, area.y + area.h - cw * 0.4, ww, cw * 0.28, cw * 0.14, with_alpha(th.fg, 0.2));
        }
    }

    /// The selected row, one field per line.
    fn draw_db_detail(&self, r: &mut Renderer, d: Rect, t: &mut Tab, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) {
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let Some((ri, sc)) = t.sel else { return };
        t.detail_rect = d;
        if t.detail_row != Some(ri) {
            t.detail_row = Some(ri);
            t.detail_scroll = 0;
        }
        let Some(g) = t.grid() else { return };
        let pad = cw * 1.2;
        let x0 = d.x + pad;
        let cols = ((d.w - 2.0 * pad) / cw).max(8.0) as usize;
        let mut y = d.y + ch * 0.5;
        let title = if ri >= g.rows.len() { "New row".to_string() } else { format!("Row {}", t.offset + ri + 1) };
        ui.text(r, x0, y, &title, th.fg, true, cols as f32 * ui.cw);
        let close = Rect { x: d.x + d.w - pad - cw * 2.0, y: y - ch * 0.2, w: cw * 2.4, h: ch * 1.4 };
        ui.text(r, close.x + cw * 0.7, y, "✕", ui.muted, false, 2.0 * ui.cw);
        hits.push((close, Hit::Db(DbHit::DetailClose)));
        y += ch * 1.6;
        let types: HashMap<&str, &str> = t.st.as_ref().map(|s| s.columns.iter().map(|c| (c.name.as_str(), c.ty.as_str())).collect()).unwrap_or_default();
        let pk: Vec<&str> = t.st.as_ref().map(|s| s.pk.iter().map(String::as_str).collect()).unwrap_or_default();

        // Every line of the panel: (field it belongs to, segments, height in lines).
        let dim = mix(ui.muted, th.bg, 0.35);
        let mut lines: Vec<(usize, Vec<(String, Rgba, bool)>, f32)> = Vec::new();
        for (ci, name) in g.cols.iter().enumerate() {
            let (val, edited) = t.value(ri, ci);
            let key = if pk.contains(&name.as_str()) { " ⚷" } else { "" };
            let ty = types.get(name.as_str()).copied().unwrap_or("");
            let mut head = vec![(format!("{name}{key}"), if ci == sc { th.accent } else { ui.muted }, ci == sc)];
            if !ty.is_empty() {
                head.push((format!(" {ty}"), dim, false));
            }
            lines.push((ci, head, 1.1));
            let base = if edited { th.ansi[11] } else { th.fg };
            match &val {
                None => lines.push((ci, vec![("NULL".into(), ui.muted, false)], 1.05)),
                Some(v) => {
                    let pretty = if ty.starts_with("json") || v.trim_start().starts_with(['{', '[']) { pretty_json(v) } else { None };
                    match pretty {
                        Some(p) => {
                            for l in p.lines() {
                                for chunk in wrap_segs(json_segs(l, th, base, ui.muted), cols) {
                                    lines.push((ci, chunk, 1.05));
                                }
                            }
                        }
                        None => {
                            let mut any = false;
                            for l in v.lines() {
                                let chars: Vec<char> = l.chars().collect();
                                if chars.is_empty() {
                                    lines.push((ci, vec![(String::new(), base, false)], 1.05));
                                }
                                for chunk in chars.chunks(cols.max(1)) {
                                    lines.push((ci, vec![(chunk.iter().collect(), base, false)], 1.05));
                                }
                                any = true;
                            }
                            if !any {
                                lines.push((ci, vec![(String::new(), base, false)], 1.05));
                            }
                        }
                    }
                }
            }
            lines.push((ci, Vec::new(), 0.45));
        }

        // Scroll (in lines), clamped so the last line can reach the bottom.
        let room = d.y + d.h - y - ch * 0.3;
        let mut tail = 0.0;
        let mut max_scroll = lines.len();
        for (i, l) in lines.iter().enumerate().rev() {
            tail += l.2 * ch;
            if tail > room {
                max_scroll = i + 1;
                break;
            }
            max_scroll = 0;
        }
        t.detail_scroll = t.detail_scroll.min(max_scroll);
        let top_y = y;
        let mut field_top: Option<(usize, f32)> = None;
        let push_field = |hits: &mut Vec<(Rect, Hit)>, ci: usize, from: f32, to: f32| {
            hits.push((Rect { x: d.x, y: from - ch * 0.15, w: d.w, h: to - from + ch * 0.2 }, Hit::Db(DbHit::Cell(ri, ci))));
        };
        for (ci, segs, h) in lines.iter().skip(t.detail_scroll) {
            if y + ch > d.y + d.h {
                break;
            }
            match field_top {
                Some((c, from)) if c != *ci => {
                    push_field(hits, c, from, y);
                    field_top = Some((*ci, y));
                }
                None => field_top = Some((*ci, y)),
                _ => {}
            }
            let mut x = x0;
            for (text, col, bold) in segs {
                let n = r.text(x, y, text, *col, *bold, cols);
                x += n as f32 * cw;
            }
            y += h * ch;
        }
        if let Some((c, from)) = field_top {
            push_field(hits, c, from, y);
        }
        // Scroll position.
        if max_scroll > 0 {
            let track = d.y + d.h - top_y;
            let total = lines.len() as f32;
            let hh = (track * (lines.len() - max_scroll) as f32 / total).max(ch);
            let yy = top_y + (track - hh) * t.detail_scroll as f32 / max_scroll as f32;
            r.rrect(d.x + d.w - cw * 0.45, yy, cw * 0.3, hh, cw * 0.15, with_alpha(th.fg, 0.2));
        }
    }

    /// The multi-line editor of a value, in place of the detail panel.
    #[allow(clippy::too_many_arguments)]
    fn draw_db_area(&self, r: &mut Renderer, d: Rect, t: &Tab, focused: bool, a: &mut AreaDraw, ui: &Ui, hits: &mut Vec<(Rect, Hit)>) {
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let Some((_, ri, ci)) = a.cell else { return };
        let pad = (cw * 1.2).round();
        let x0 = d.x + pad;
        let w = d.w - 2.0 * pad;
        let mut y = d.y + (ch * 0.4).round();
        // Title.
        let name = t.grid().and_then(|g| g.cols.get(ci)).cloned().unwrap_or_default();
        let ty = t.st.as_ref().and_then(|s| s.columns.iter().find(|c| c.name == name)).map(|c| c.ty.clone()).unwrap_or_default();
        let room = (w / cw).max(0.0) as usize;
        let row = if ri >= t.page_rows() { "new row".to_string() } else { format!("row {}", t.offset + ri + 1) };
        let n = ui.text(r, x0, y, &name, th.fg, true, room as f32 * ui.cw);
        ui.text(r, x0 + n + cw, y, &format!("{ty} · {row}"), ui.muted, false, room as f32 * cw - n - cw);
        y += (ch * 1.5).round();
        // Buttons at the bottom right, the status on their left.
        let by = d.y + d.h - ui.bh - (ch * 0.4).round();
        let mut bx = x0 + w;
        let mut btns = vec![("Cancel", DbHit::AreaCancel, false), ("Apply ⌘↵", DbHit::AreaApply, true)];
        if a.json {
            btns.push(("Format ⇧⌘F", DbHit::AreaFormat, false));
        }
        for (label, hit, on) in btns {
            bx -= ui.width(r, label);
            ui.button(r, hits, bx, by, label, on, hit, th.accent);
            bx -= cw * 0.4;
        }
        let text = a.field.text();
        let (status, scol) = if a.json {
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(_) => ("✓ valid JSON".to_string(), th.ansi[2]),
                Err(e) => (format!("✗ line {}, col {}: {e}", e.line(), e.column()), th.ansi[1]),
            }
        } else {
            (format!("{} lines", text.lines().count().max(1)), ui.muted)
        };
        let scols = ((bx - x0) / cw).max(0.0) as usize;
        // A long error goes on its own line above the buttons.
        let sy = if status.chars().count() > scols { by - ch * 1.3 } else { ui.ty(by, ui.bh) };
        let cols = if sy < by { room } else { scols };
        ui.text(r, x0, sy, &status, scol, false, cols as f32 * ui.cw);
        let sy = sy.min(by);
        // The text.
        let bx = Rect { x: x0, y, w, h: sy - ch * 0.4 - y };
        if focused {
            r.rrect(bx.x - ui.line, bx.y - ui.line, bx.w + 2.0 * ui.line, bx.h + 2.0 * ui.line, ui.rad * ui.bh + ui.line, with_alpha(th.accent, 0.5));
        }
        r.rrect(bx.x, bx.y, bx.w, bx.h, ui.rad * ui.bh, th.bg);
        let lh = (ch * 1.15).round();
        let tx = bx.x + cw * 0.6;
        let ty = bx.y + (ch * 0.3).round();
        let tcols = ((bx.w - cw * 1.2) / cw).max(2.0) as usize;
        let rows = ((bx.h - ch * 0.6) / lh).floor().max(1.0) as usize;
        a.field.draw_area(r, tx, ty, tcols, rows, lh, &mut a.view, th.fg, if focused { th.accent } else { with_alpha(th.accent, 0.0) });
        a.geom = (tx, ty, lh, cw);
        hits.push((bx, Hit::Db(DbHit::Area)));
    }

    /// Columns, indexes and foreign keys of a table tab.
    fn draw_db_structure(&self, r: &mut Renderer, body: Rect, t: &mut Tab, ui: &Ui) {
        let th = &ui.th;
        let (cw, ch) = (ui.cw, ui.ch);
        let pad = cw * 1.5;
        let x0 = body.x + pad;
        let cols = ((body.w - 2.0 * pad) / cw).max(20.0) as usize;
        let Some(st) = &t.st else {
            let msg = t.error.clone().unwrap_or_else(|| "Loading…".into());
            ui.text(r, x0, body.y + ch, &msg, ui.muted, false, cols as f32 * ui.cw);
            return;
        };
        // Lines: (segments of (text, width, colour, bold)).
        type Seg = (String, usize, Rgba, bool);
        let mut lines: Vec<Vec<Seg>> = Vec::new();
        let head = |s: &str| vec![(s.to_string(), cols, th.fg, true)];
        let os_ix = matches!(t.kind, TabKind::Index(_));
        let (rows, size, isize) = &st.size;
        if os_ix {
            let n = st.indexes.len();
            lines.push(vec![(format!("{} documents · {size} on disk · {n} ind{}", thousands(*rows), if n == 1 { "ex" } else { "ices" }), cols, ui.muted, false)]);
        } else {
            lines.push(vec![(format!("~{} rows · {size} data · {isize} indexes", thousands(*rows)), cols, ui.muted, false)]);
        }
        lines.push(Vec::new());
        lines.push(head(&format!("{}  {}", if os_ix { "Fields" } else { "Columns" }, st.columns.len())));
        let wn = st.columns.iter().map(|c| c.name.chars().count()).max().unwrap_or(4).clamp(6, 32) + 3;
        let wt = st.columns.iter().map(|c| c.ty.chars().count()).max().unwrap_or(4).clamp(6, 30) + 2;
        lines.push(vec![
            ("name".into(), wn, ui.muted, false),
            ("type".into(), wt, ui.muted, false),
            ((if os_ix { "" } else { "null" }).into(), 6, ui.muted, false),
            ((if os_ix { "" } else { "default" }).into(), cols.saturating_sub(wn + wt + 6), ui.muted, false),
        ]);
        for c in st.columns.iter().filter(|_| os_ix) {
            lines.push(vec![(c.name.clone(), wn, th.fg, false), (c.ty.clone(), wt, th.ansi[4], false), (String::new(), 6, th.fg, false), (c.default.clone(), cols.saturating_sub(wn + wt + 6), th.ansi[2], false)]);
        }
        for c in st.columns.iter().filter(|_| !os_ix) {
            let key = if st.pk.contains(&c.name) { " ⚷" } else { "" };
            let def = if c.identity { "identity".to_string() } else { c.default.clone() };
            lines.push(vec![
                (format!("{}{key}", c.name), wn, th.fg, false),
                (c.ty.clone(), wt, th.ansi[4], false),
                ((if c.nullable { "yes" } else { "no" }).into(), 6, if c.nullable { th.fg } else { ui.muted }, false),
                (def, cols.saturating_sub(wn + wt + 6), th.ansi[2], false),
            ]);
        }
        lines.push(Vec::new());
        lines.push(head(&format!("{}  {}", if os_ix { "Indices" } else { "Indexes" }, st.indexes.len())));
        for (name, def, size, docs) in st.indexes.iter().filter(|_| os_ix) {
            let meta = format!("{def} · {} docs · {size}", thousands(docs.parse().unwrap_or(0)));
            let col = if def.starts_with("red") || def.starts_with("closed") { th.ansi[1] } else if def.starts_with("yellow") { th.ansi[3] } else { th.fg };
            lines.push(vec![(name.clone(), wn.max(24), col, false), (meta, cols.saturating_sub(wn.max(24)), ui.muted, false)]);
        }
        for (name, def, size, scans) in st.indexes.iter().filter(|_| !os_ix) {
            let unused = scans == "0";
            let meta = format!("{size} · {scans} scans{}", if unused { " · unused" } else { "" });
            let wm = meta.chars().count() + 2;
            lines.push(vec![(name.clone(), wn.max(24), if unused { th.ansi[3] } else { th.fg }, false), (meta, wm, if unused { th.ansi[3] } else { ui.muted }, false)]);
            let using = def.split_once(" USING ").map(|(_, u)| format!("USING {u}")).unwrap_or_else(|| def.clone());
            lines.push(vec![(format!("  {using}"), cols, ui.muted, false)]);
        }
        if !st.fks.is_empty() {
            lines.push(Vec::new());
            lines.push(head(&format!("{}  {}", if os_ix { "Aliases" } else { "Foreign keys" }, st.fks.len())));
            for (name, def) in &st.fks {
                lines.push(vec![(name.clone(), wn.max(24), th.fg, false), (def.clone(), cols.saturating_sub(wn.max(24)), th.ansi[4], false)]);
            }
        }
        let lh = ch * 1.25;
        let mut y = body.y + ch * 0.6;
        let fit_n = ((body.y + body.h - y) / lh).floor().max(1.0) as usize;
        t.struct_scroll = t.struct_scroll.min(lines.len().saturating_sub(fit_n));
        for segs in lines.iter().skip(t.struct_scroll).take(fit_n) {
            let mut x = x0;
            for (s, w, col, bold) in segs {
                r.text(x, y, &fit(&one_line(s), *w), *col, *bold, *w);
                x += (*w as f32) * cw;
                if x > body.x + body.w {
                    break;
                }
            }
            y += lh;
        }
    }
}




#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_in_the_detail() {
        assert_eq!(pretty_json(r#"{"a": 1, "b": [true, null]}"#).unwrap().lines().count(), 7);
        assert!(pretty_json("42").is_none() && pretty_json("{nope").is_none() && pretty_json("[").is_none());
        let th = Theme::from(&crate::config::ColorsConfig::default());
        let segs = json_segs(r#"  "key": "value","#, &th, th.fg, th.sb_muted);
        let text: String = segs.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(text, r#"  "key": "value","#);
        assert!(segs.iter().any(|s| s.0 == "\"key\"" && s.1 == th.ansi[4]));
        assert!(segs.iter().any(|s| s.0 == "\"value\"" && s.1 == th.ansi[2]));
        let lines = wrap_segs(vec![("abcdef".into(), th.fg, false), ("gh".into(), th.fg, false)], 3);
        let joined: Vec<String> = lines.iter().map(|l| l.iter().map(|s| s.0.as_str()).collect()).collect();
        assert_eq!(joined, vec!["abc", "def", "gh"]);
    }
}
