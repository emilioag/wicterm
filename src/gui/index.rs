//! The project index: what is in a wicterm project, kept in SQLite at
//! `.wicterm/cache/index.db` so that it survives restarts and only what
//! changed is looked at again.
//!
//! - `files`: every file of the project (but dependency, build and hidden
//!   folders and `[files] exclude`), with its modification time and size.
//!   ⌘P, the tests view and the run menu list files from here instead of
//!   walking the disk.
//! - `symbols`: the declarations the outline's scan finds in each source file
//!   (go to definition without a language server, go to symbol).
//! - `words`: a full-text index of the source files' identifiers (FTS5), so
//!   that find usages only reads the files that contain the word.
//! - `files.run`: what a Python file offers to the run menu (run.rs).
//!
//! A thread owns the writing: a full pass when the project opens (stat only,
//! files whose time and size match are not read), then the file system's
//! change events (FSEvents through `notify`). Readers on any thread share one
//! connection; the database is in WAL mode, so they never wait for the writer.

use super::project::Exclude;
use super::*;
use notify::{RecursiveMode, Watcher};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, Weak};

const SCHEMA: &str = "1";
/// Files listed at most (and so looked at).
const MAX_FILES: usize = 200_000;
/// Bigger files are listed but not read.
const MAX_SIZE: u64 = 1 << 20;
/// Changes are applied once they have been quiet this long.
const SETTLE: Duration = Duration::from_millis(300);
/// Symbols kept per file (generated files declare tens of thousands).
const MAX_SYMBOLS: usize = 2000;
/// Files written per transaction during a full pass (readers see progress).
const BATCH: usize = 400;

/// Folders never indexed (with hidden ones, but .github, and virtualenvs).
const SKIP: &[&str] = &[
    "node_modules", "target", "venv", "env", "__pycache__", "site-packages", "dist", "build", "Library", "Pictures", "Music",
    "Movies",
];

pub fn db_path(root: &Path) -> PathBuf {
    root.join(".wicterm/cache/index.db")
}

fn skip_dir(name: &str, path: &Path) -> bool {
    (name.starts_with('.') && name != ".github")
        || SKIP.contains(&name)
        || (path.join("pyvenv.cfg").is_file() && path.join("bin").is_dir())
}

fn mtime_ns(meta: &std::fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as i64)
}

/// Language of a file for the outline's scan; "plaintext" = not read.
fn lang_of(path: &Path) -> &'static str {
    super::gotodef::scan_lang(path)
}

/// A symbol found by go to symbol.
#[derive(Clone, Debug)]
pub struct SymHit {
    pub name: String,
    pub kind: u32,
    pub detail: String,
    pub path: PathBuf,
    pub line: usize,
    pub col: usize,
}

/// A declaration of a name somewhere in the project.
#[derive(Clone, Debug)]
pub struct Def {
    pub path: PathBuf,
    pub line: usize,
    pub col: usize,
    pub kind: u32,
    pub depth: usize,
}

/// Read side of a project's index.
pub struct Index {
    pub root: PathBuf,
    db: Mutex<Connection>,
    /// A full pass has been made at least once (maybe in an earlier run):
    /// what is in the database can be trusted, if maybe a little behind.
    usable: AtomicBool,
}

/// Indexes alive, so that code with no App at hand (background threads,
/// tests view parsing) can find the one of a path.
static OPEN: Mutex<Vec<Weak<Index>>> = Mutex::new(Vec::new());

/// The usable index of the project `path` is in.
pub fn lookup(path: &Path) -> Option<Arc<Index>> {
    let mut open = OPEN.lock().unwrap();
    open.retain(|w| w.strong_count() > 0);
    open.iter().filter_map(Weak::upgrade).filter(|i| path.starts_with(&i.root) && i.usable()).max_by_key(|i| i.root.as_os_str().len())
}

fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(db)
}

fn create_schema(db: &Connection) -> rusqlite::Result<()> {
    let version: Option<String> = db
        .query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| r.get(0))
        .optional()
        .unwrap_or(None);
    if version.as_deref() != Some(SCHEMA) {
        db.execute_batch(
            "DROP TABLE IF EXISTS meta; DROP TABLE IF EXISTS files; DROP TABLE IF EXISTS symbols; DROP TABLE IF EXISTS words;",
        )?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS files(
             id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, mtime INTEGER NOT NULL,
             size INTEGER NOT NULL, lang TEXT NOT NULL, run TEXT);
         CREATE TABLE IF NOT EXISTS symbols(
             file_id INTEGER NOT NULL, name TEXT NOT NULL, kind INTEGER NOT NULL, depth INTEGER NOT NULL,
             line INTEGER NOT NULL, col INTEGER NOT NULL, detail TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS symbols_name ON symbols(name);
         CREATE INDEX IF NOT EXISTS symbols_file ON symbols(file_id);
         CREATE VIRTUAL TABLE IF NOT EXISTS words USING fts5(
             text, content='', contentless_delete=1, tokenize=\"unicode61 tokenchars '_$'\");",
    )?;
    db.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('schema', ?1)", [SCHEMA])?;
    Ok(())
}

/// Open (creating, or rebuilding when unreadable) the database of `root`.
fn open_or_rebuild(root: &Path) -> Option<Connection> {
    let path = db_path(root);
    let dir = path.parent()?;
    std::fs::create_dir_all(dir).ok()?;
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        let _ = std::fs::write(&ignore, "*\n");
    }
    // The index of 0.1.14 (JSON, Python files only) is replaced by this one.
    let _ = std::fs::remove_file(dir.join("index.json"));
    match open_db(&path).and_then(|db| create_schema(&db).map(|_| db)) {
        Ok(db) => Some(db),
        Err(e) => {
            log::warn!("index {}: {e}; rebuilding", path.display());
            for ext in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
            }
            let db = open_db(&path).ok()?;
            create_schema(&db).ok()?;
            Some(db)
        }
    }
}

impl Index {
    pub fn usable(&self) -> bool {
        self.usable.load(Ordering::Acquire)
    }

    fn abs(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// `base` relative to the root, as stored ("" for the root, else "a/b/").
    fn prefix(&self, base: &Path) -> Option<String> {
        let rel = base.strip_prefix(&self.root).ok()?.to_string_lossy().into_owned();
        Some(if rel.is_empty() { rel } else { format!("{rel}/") })
    }

    /// Files under `base`, relative to it, sorted.
    pub fn files_under(&self, base: &Path) -> Vec<String> {
        let Some(prefix) = self.prefix(base) else { return Vec::new() };
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare_cached("SELECT path FROM files WHERE substr(path, 1, ?2) = ?1 ORDER BY path") else {
            return Vec::new();
        };
        let n = prefix.len() as i64;
        st.query_map(params![prefix, n], |r| r.get::<_, String>(0))
            .map(|rows| rows.flatten().map(|p| p[prefix.len()..].to_string()).collect())
            .unwrap_or_default()
    }

    /// Files under `base` whose name ends with one of `suffixes`.
    pub fn files_with_suffix(&self, base: &Path, suffixes: &[&str]) -> Vec<PathBuf> {
        self.files_under(base).into_iter().filter(|f| suffixes.iter().any(|s| f.ends_with(s))).map(|f| base.join(f)).collect()
    }

    /// Declarations named `name`.
    pub fn definitions(&self, name: &str) -> Vec<Def> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare_cached(
            "SELECT f.path, s.line, s.col, s.kind, s.depth FROM symbols s JOIN files f ON f.id = s.file_id WHERE s.name = ?1",
        ) else {
            return Vec::new();
        };
        st.query_map([name], |r| {
            Ok(Def {
                path: self.abs(&r.get::<_, String>(0)?),
                line: r.get::<_, i64>(1)? as usize,
                col: r.get::<_, i64>(2)? as usize,
                kind: r.get::<_, i64>(3)? as u32,
                depth: r.get::<_, i64>(4)? as usize,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// Source files that contain the identifier `word` (in any case: check the text).
    pub fn files_with_word(&self, word: &str) -> Vec<PathBuf> {
        if word.is_empty() || word.contains('"') {
            return Vec::new();
        }
        let db = self.db.lock().unwrap();
        let Ok(mut st) =
            db.prepare_cached("SELECT f.path FROM words w JOIN files f ON f.id = w.rowid WHERE words MATCH ?1")
        else {
            return Vec::new();
        };
        st.query_map([format!("\"{word}\"")], |r| r.get::<_, String>(0))
            .map(|rows| rows.flatten().map(|p| self.abs(&p)).collect())
            .unwrap_or_default()
    }

    /// Declarations (types, functions, methods…) whose name contains `query`
    /// in any case, for go to symbol (the caller ranks them).
    pub fn symbols_like(&self, query: &str, limit: usize) -> Vec<SymHit> {
        let pat = format!("%{}%", query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare_cached(
            "SELECT s.name, s.kind, s.detail, f.path, s.line, s.col FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.name LIKE ?1 ESCAPE '\\' AND s.kind IN (2, 5, 6, 9, 10, 11, 12, 14, 22, 23, 26) LIMIT ?2",
        ) else {
            return Vec::new();
        };
        st.query_map(params![pat, limit as i64], |r| {
            Ok(SymHit {
                name: r.get(0)?,
                kind: r.get::<_, i64>(1)? as u32,
                detail: r.get(2)?,
                path: self.abs(&r.get::<_, String>(3)?),
                line: r.get::<_, i64>(4)? as usize,
                col: r.get::<_, i64>(5)? as usize,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// Python files with something to run: (path relative to the root, what, as JSON).
    pub fn run_entries(&self) -> Vec<(String, String)> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare_cached("SELECT path, run FROM files WHERE run IS NOT NULL ORDER BY path") else {
            return Vec::new();
        };
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// (files, symbols) in the index.
    pub fn counts(&self) -> (usize, usize) {
        let db = self.db.lock().unwrap();
        let n = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize;
        (n("SELECT count(*) FROM files"), n("SELECT count(*) FROM symbols"))
    }
}

enum Msg {
    Changed(Vec<PathBuf>),
    Rescan,
    Exclude(Exclude),
    Stop,
}

/// What the writer tells the app.
pub enum Note {
    /// The first full pass of this run is done: files, seconds, and whether
    /// the project has more files than the index keeps.
    Ready { files: usize, secs: f32, full: bool },
    /// Files changed; `run` if any matters to the run menu (Python files,
    /// compose files, Dockerfiles, package.json: it looks again).
    Changed { run: bool },
}

/// A running index: the read side, the writer thread and the watcher.
pub struct Handle {
    pub index: Arc<Index>,
    tx: Sender<Msg>,
    exclude: Exclude,
    _watcher: Option<notify::RecommendedWatcher>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
    }
}

impl Handle {
    /// Index the project at `root`; `notify` is called (on the writer thread)
    /// when the index changes.
    pub fn start(root: &Path, exclude: Exclude, notify: impl Fn(Note) + Send + 'static) -> Option<Handle> {
        let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let writer = open_or_rebuild(&root)?;
        let reader = open_db(&db_path(&root)).ok()?;
        let complete = writer.query_row("SELECT value FROM meta WHERE key = 'complete'", [], |r| r.get::<_, String>(0)).is_ok();
        let index = Arc::new(Index { root: root.clone(), db: Mutex::new(reader), usable: AtomicBool::new(complete) });
        OPEN.lock().unwrap().push(Arc::downgrade(&index));
        let (tx, rx) = std::sync::mpsc::channel();
        let watcher = {
            let tx = tx.clone();
            let w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
                Ok(ev) if ev.need_rescan() => {
                    let _ = tx.send(Msg::Rescan);
                }
                Ok(ev) if !matches!(ev.kind, notify::EventKind::Access(_)) => {
                    let _ = tx.send(Msg::Changed(ev.paths));
                }
                Ok(_) => {}
                Err(_) => {
                    let _ = tx.send(Msg::Rescan);
                }
            });
            w.ok().and_then(|mut w| match w.watch(&root, RecursiveMode::Recursive) {
                Ok(()) => Some(w),
                Err(e) => {
                    log::warn!("index: can't watch {}: {e}", root.display());
                    None
                }
            })
        };
        let mut w = Writer { db: writer, root: root.clone(), exclude: exclude.clone(), index: index.clone() };
        std::thread::Builder::new()
            .name("index".into())
            .spawn(move || w.run(rx, notify))
            .ok()?;
        Some(Handle { index, tx, exclude, _watcher: watcher })
    }

    /// `[files] exclude` changed: look at the project again with it.
    pub fn set_exclude(&mut self, exclude: Exclude) {
        if exclude != self.exclude {
            self.exclude = exclude.clone();
            let _ = self.tx.send(Msg::Exclude(exclude));
        }
    }
}

struct Writer {
    db: Connection,
    root: PathBuf,
    exclude: Exclude,
    index: Arc<Index>,
}

/// What a pass or a batch of changes did.
#[derive(Default)]
struct Done {
    changed: bool,
    run: bool,
}

/// A file the run menu's detection reads.
fn feeds_run(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    rel.ends_with(".py")
        || name.starts_with("Dockerfile")
        || name.ends_with(".Dockerfile")
        || ((name.starts_with("compose") || name.starts_with("docker-compose")) && (name.ends_with(".yml") || name.ends_with(".yaml")))
        || matches!(name, "package.json" | "Cargo.toml" | "go.mod" | "uv.lock" | "poetry.lock" | "Pipfile")
}

impl Done {
    fn add(&mut self, rel: &str) {
        self.changed = true;
        self.run |= feeds_run(rel);
    }
}

impl Writer {
    fn run(&mut self, rx: Receiver<Msg>, notify: impl Fn(Note)) {
        let t = Instant::now();
        match self.full_pass() {
            Ok(_) => {
                let (files, _) = self.index.counts();
                let full = files >= MAX_FILES;
                log::info!("index {}: {files} files in {:.1}s{}", self.root.display(), t.elapsed().as_secs_f32(), if full { " (limit reached)" } else { "" });
                notify(Note::Ready { files, secs: t.elapsed().as_secs_f32(), full });
            }
            Err(e) => log::warn!("index {}: {e}", self.root.display()),
        }
        loop {
            let Ok(first) = rx.recv() else { return };
            let mut paths = HashSet::new();
            let mut rescan = false;
            let mut take = |m: Msg, paths: &mut HashSet<PathBuf>, w: &mut Writer| -> bool {
                match m {
                    Msg::Changed(p) => paths.extend(p),
                    Msg::Rescan => rescan = true,
                    Msg::Exclude(e) => {
                        w.exclude = e;
                        rescan = true;
                    }
                    Msg::Stop => return false,
                }
                true
            };
            if !take(first, &mut paths, self) {
                return;
            }
            // Wait for the burst (a checkout, a build…) to settle.
            loop {
                match rx.recv_timeout(SETTLE) {
                    Ok(m) => {
                        if !take(m, &mut paths, self) {
                            return;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            let done = if rescan { self.full_pass() } else { self.apply(paths) };
            match done {
                Ok(d) if d.changed => notify(Note::Changed { run: d.run }),
                Ok(_) => {}
                Err(e) => log::warn!("index {}: {e}", self.root.display()),
            }
        }
    }

    fn rel(&self, p: &Path) -> Option<String> {
        Some(p.strip_prefix(&self.root).ok()?.to_string_lossy().into_owned())
    }

    /// Whether `p` is somewhere the index doesn't look (checked from the root down).
    fn ignored(&self, p: &Path, is_dir: bool) -> bool {
        let Ok(rel) = p.strip_prefix(&self.root) else { return true };
        let mut cur = self.root.clone();
        let comps: Vec<_> = rel.components().collect();
        for (i, c) in comps.iter().enumerate() {
            cur.push(c);
            let name = c.as_os_str().to_string_lossy();
            let last = i + 1 == comps.len();
            let dir = !last || is_dir;
            if (dir && skip_dir(&name, &cur)) || self.exclude.hides(&cur, &name, dir) {
                return true;
            }
        }
        false
    }

    /// Every file of the project now, walking the disk: (relative path, metadata).
    /// Breadth first: when the limit is reached, what is left out is the deepest.
    fn walk(&self, from: &Path, out: &mut Vec<(String, std::fs::Metadata)>) {
        let mut queue = std::collections::VecDeque::from([from.to_path_buf()]);
        while let Some(dir) = queue.pop_front() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(ft) = e.file_type() else { continue };
                if self.exclude.hides(&p, &name, ft.is_dir()) {
                    continue;
                }
                if ft.is_dir() {
                    if !skip_dir(&name, &p) {
                        queue.push_back(p);
                    }
                } else if ft.is_file() {
                    let (Some(rel), Ok(meta)) = (self.rel(&p), e.metadata()) else { continue };
                    out.push((rel, meta));
                    if out.len() >= MAX_FILES {
                        return;
                    }
                }
            }
        }
    }

    /// Bring the whole index up to date with the disk.
    fn full_pass(&mut self) -> rusqlite::Result<Done> {
        let mut known: HashMap<String, (i64, i64, i64)> = HashMap::new();
        {
            let mut st = self.db.prepare("SELECT path, id, mtime, size FROM files")?;
            for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))? {
                let (p, v) = row?;
                known.insert(p, v);
            }
        }
        let mut found = Vec::new();
        self.walk(&self.root.clone(), &mut found);
        let mut done = Done::default();
        let mut todo: Vec<(String, std::fs::Metadata, Option<i64>)> = Vec::new();
        for (rel, meta) in found {
            match known.remove(&rel) {
                Some((_, mtime, size)) if mtime == mtime_ns(&meta) && size == meta.len() as i64 => {}
                Some((id, _, _)) => todo.push((rel, meta, Some(id))),
                None => todo.push((rel, meta, None)),
            }
        }
        // Gone (or now excluded).
        let tx = self.db.transaction()?;
        for (rel, (id, _, _)) in &known {
            remove_id(&tx, *id)?;
            done.add(rel);
        }
        tx.commit()?;
        for chunk in todo.chunks(BATCH) {
            let tx = self.db.transaction()?;
            for (rel, meta, id) in chunk {
                put(&tx, &self.root, rel, meta, *id)?;
                done.add(rel);
            }
            tx.commit()?;
        }
        self.db.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('complete', '1')", [])?;
        self.index.usable.store(true, Ordering::Release);
        Ok(done)
    }

    /// Changed paths (files or folders, created, modified or removed).
    fn apply(&mut self, paths: HashSet<PathBuf>) -> rusqlite::Result<Done> {
        let mut done = Done::default();
        let mut found: Vec<(String, std::fs::Metadata)> = Vec::new();
        let mut gone: Vec<String> = Vec::new();
        for p in paths {
            // Events may name the path through a symlink (/var vs /private/var).
            let p = if p.starts_with(&self.root) { p } else { std::fs::canonicalize(&p).unwrap_or(p) };
            let Some(rel) = self.rel(&p) else { continue };
            if rel.is_empty() {
                continue;
            }
            match std::fs::metadata(&p) {
                Ok(meta) if meta.is_dir() => {
                    if !self.ignored(&p, true) {
                        self.walk(&p, &mut found);
                    }
                }
                Ok(meta) if meta.is_file() => {
                    if !self.ignored(&p, false) {
                        found.push((rel, meta));
                    }
                }
                Ok(_) => {}
                Err(_) => gone.push(rel),
            }
        }
        let tx = self.db.transaction()?;
        for rel in gone {
            let mut ids: Vec<(i64, String)> = Vec::new();
            {
                let mut st = tx.prepare_cached("SELECT id, path FROM files WHERE path = ?1 OR substr(path, 1, ?3) = ?2")?;
                let dir = format!("{rel}/");
                for row in st.query_map(params![rel, dir, dir.len() as i64], |r| Ok((r.get(0)?, r.get(1)?)))? {
                    ids.push(row?);
                }
            }
            for (id, path) in ids {
                remove_id(&tx, id)?;
                done.add(&path);
            }
        }
        for (rel, meta) in found {
            let old: Option<(i64, i64, i64)> = tx
                .query_row("SELECT id, mtime, size FROM files WHERE path = ?1", [&rel], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()?;
            if old.is_some_and(|(_, m, s)| m == mtime_ns(&meta) && s == meta.len() as i64) {
                continue;
            }
            put(&tx, &self.root, &rel, &meta, old.map(|o| o.0))?;
            done.add(&rel);
        }
        tx.commit()?;
        Ok(done)
    }
}

fn remove_id(tx: &rusqlite::Transaction, id: i64) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM symbols WHERE file_id = ?1", [id])?;
    tx.execute("DELETE FROM words WHERE rowid = ?1", [id])?;
    tx.execute("DELETE FROM files WHERE id = ?1", [id])?;
    Ok(())
}

/// Text of a file worth reading (not too big, not binary, UTF-8).
fn read_text(p: &Path, size: u64) -> Option<String> {
    if size > MAX_SIZE {
        return None;
    }
    let bytes = std::fs::read(p).ok()?;
    if bytes.iter().take(8192).any(|&b| b == 0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Write a file's row, symbols and words (replacing those of `id`).
fn put(tx: &rusqlite::Transaction, root: &Path, rel: &str, meta: &std::fs::Metadata, id: Option<i64>) -> rusqlite::Result<()> {
    let abs = root.join(rel);
    let lang = lang_of(&abs);
    let text = (lang != "plaintext").then(|| read_text(&abs, meta.len())).flatten();
    let run = match &text {
        Some(t) if rel.ends_with(".py") => {
            let name = abs.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match super::run::classify(&name, t) {
                super::run::PyKind::Plain => None,
                k => serde_json::to_string(&k).ok(),
            }
        }
        _ => None,
    };
    let id = match id {
        Some(id) => {
            tx.execute("DELETE FROM symbols WHERE file_id = ?1", [id])?;
            tx.execute("DELETE FROM words WHERE rowid = ?1", [id])?;
            tx.execute(
                "UPDATE files SET mtime = ?2, size = ?3, lang = ?4, run = ?5 WHERE id = ?1",
                params![id, mtime_ns(meta), meta.len() as i64, lang, run],
            )?;
            id
        }
        None => {
            tx.execute(
                "INSERT INTO files(path, mtime, size, lang, run) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![rel, mtime_ns(meta), meta.len() as i64, lang, run],
            )?;
            tx.last_insert_rowid()
        }
    };
    let Some(text) = text else { return Ok(()) };
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO symbols(file_id, name, kind, depth, line, col, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        // Locals are only looked up within their file (outline scan), not here.
        for s in super::outline::scan(&text, lang).into_iter().filter(|s| !(s.kind == 13 && s.depth > 0)).take(MAX_SYMBOLS) {
            st.execute(params![id, s.name, s.kind as i64, s.depth as i64, s.line as i64, s.col as i64, s.detail])?;
        }
    }
    tx.prepare_cached("INSERT INTO words(rowid, text) VALUES (?1, ?2)")?.execute(params![id, text])?;
    Ok(())
}

// ------------------------------------------------------------------ app

impl App {
    /// Index the current project (or stop indexing when there is none).
    pub(super) fn index_update(&mut self) {
        let Some(root) = self.project.clone() else {
            self.index = None;
            return;
        };
        let exclude = Exclude::new(&root, &self.cfg.files.exclude);
        let same = self.index.as_ref().is_some_and(|h| {
            h.index.root == root || std::fs::canonicalize(&root).is_ok_and(|r| r == h.index.root)
        });
        if same {
            if let Some(h) = &mut self.index {
                h.set_exclude(exclude);
            }
            return;
        }
        let proxy = self.proxy.clone();
        let r = root.clone();
        self.index = None;
        self.index = Handle::start(&root, exclude, move |n| {
            let _ = proxy.send_event(UserEvent::Index(r.clone(), n));
        });
    }

    pub(super) fn on_index(&mut self, root: PathBuf, note: Note) {
        if self.project.as_ref() != Some(&root) {
            return;
        }
        match note {
            Note::Ready { files, secs, full } => {
                self.run_rescan();
                if full {
                    self.toast(format!(
                        "project index: more than {files} files, the deepest are left out (add big folders to [files] exclude)"
                    ));
                } else if secs > 3.0 {
                    // Only worth telling when it took a while (the first time, a big project).
                    self.toast(format!("project indexed: {files} files in {secs:.0} s"));
                }
            }
            Note::Changed { run } => {
                if run {
                    self.run_rescan();
                }
            }
        }
        // ⌘P lists files again when reopened; an open one keeps its list.
        self.redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(cond: impl Fn() -> bool) {
        let t = Instant::now();
        while !cond() {
            assert!(t.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn indexes_and_follows_changes() {
        let root = std::env::temp_dir().join(format!("wicterm-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".wicterm")).unwrap();
        std::fs::create_dir_all(root.join("pkg")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::write(root.join("pkg/models.py"), "class Order:\n    def total_price(self):\n        pass\n").unwrap();
        std::fs::write(root.join("main.py"), "from pkg.models import Order\n\nif __name__ == '__main__':\n    Order()\n").unwrap();
        std::fs::write(root.join("node_modules/x/i.js"), "function Order() {}\n").unwrap();
        std::fs::write(root.join("data/big.py"), "class Order: pass\n").unwrap();
        std::fs::write(root.join("notes.txt"), "Order\n").unwrap();
        let ex = Exclude::new(&root, &["data".into()]);
        let ready = Arc::new(AtomicBool::new(false));
        let r2 = ready.clone();
        let h = Handle::start(&root, ex, move |n| {
            if matches!(n, Note::Ready { .. }) {
                r2.store(true, Ordering::SeqCst);
            }
        })
        .unwrap();
        wait(|| ready.load(Ordering::SeqCst));
        let ix = &h.index;
        let root = ix.root.clone();
        assert!(Arc::ptr_eq(&lookup(&root.join("pkg/models.py")).unwrap(), ix));
        assert_eq!(ix.files_under(&root), ["main.py", "notes.txt", "pkg/models.py"]);
        assert_eq!(ix.files_under(&root.join("pkg")), ["models.py"]);
        assert!(std::fs::read_to_string(root.join(".wicterm/cache/.gitignore")).unwrap().contains('*'));
        let defs = ix.definitions("Order");
        assert_eq!(defs.len(), 1);
        assert_eq!((defs[0].path.clone(), defs[0].line), (root.join("pkg/models.py"), 0));
        let mut with = ix.files_with_word("total_price");
        with.sort();
        assert_eq!(with, [root.join("pkg/models.py")]);
        let mut with = ix.files_with_word("Order");
        with.sort();
        assert_eq!(with, [root.join("main.py"), root.join("pkg/models.py")]);
        let hits = ix.symbols_like("price", 10);
        assert_eq!(hits.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["total_price"]);
        assert_eq!(ix.run_entries(), [("main.py".to_string(), "\"Script\"".to_string())]);

        // Changes on disk reach the index.
        std::fs::write(root.join("pkg/extra.py"), "def make_order():\n    pass\n").unwrap();
        wait(|| !ix.definitions("make_order").is_empty());
        std::fs::remove_dir_all(root.join("pkg")).unwrap();
        wait(|| ix.definitions("Order").is_empty() && ix.definitions("make_order").is_empty());
        assert_eq!(ix.files_under(&root), ["main.py", "notes.txt"]);
        drop(h);

        // Reopened: usable at once, from the database.
        let h = Handle::start(&root, Exclude::default(), |_| {}).unwrap();
        assert!(h.index.usable());
        assert!(h.index.files_under(&root).contains(&"main.py".to_string()));
        // Without the exclude, data/ comes in.
        wait(|| !h.index.definitions("Order").is_empty());
        drop(h);
        let _ = std::fs::remove_dir_all(&root);
    }
}

