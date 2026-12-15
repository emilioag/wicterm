//! Run configurations, IntelliJ style: a selector in the title bar with the
//! project's run configurations and its Python environment, a ▶ button that
//! runs the chosen one in a terminal tab of its own (rerun = stop + run), and
//! a ■ button that stops it.
//!
//! Configurations are found in the project (FastAPI / Flask apps, Django's
//! manage.py, Python scripts with a `__main__` guard, package.json scripts,
//! Cargo, Go) plus "Current File", and can be written by hand in
//! `.wicterm/run.toml` at the project root:
//!
//! ```toml
//! environment = ".venv"        # default environment
//! [[run]]
//! name = "API"
//! command = "uvicorn app.main:app --reload --port 8000"
//! cwd = "backend"
//! env = { DEBUG = "1" }
//! ```

use super::*;
use std::path::{Path, PathBuf};

/// Wait this long after Ctrl-C before typing the command again (rerun).
const RERUN_DELAY: Duration = Duration::from_millis(450);
/// A new tab's shell gets this long to start before we type into it.
const NEW_TAB_DELAY: Duration = Duration::from_millis(300);
/// After ■, how long a run may take to exit before its tab is closed anyway
/// (docker compose waits up to 10 s for a container to stop).
const STOP_GRACE: Duration = Duration::from_secs(12);
/// Python files looked at when searching for apps and scripts.
const MAX_SCAN: usize = 3000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Python,
    Node,
    Rust,
    Go,
    Shell,
    Docker,
}

impl Kind {
    /// A file name whose icon stands for the kind.
    fn icon_name(self) -> &'static str {
        match self {
            Kind::Python => "x.py",
            Kind::Node => "package.json",
            Kind::Rust => "x.rs",
            Kind::Go => "x.go",
            Kind::Shell => "x.sh",
            Kind::Docker => "Dockerfile",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RunConfig {
    /// Stable key for the selection ("current" for Current File).
    pub id: String,
    pub name: String,
    pub command: String,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub kind: Kind,
    /// Runs inside the selected Python environment.
    pub python: bool,
    /// Shown dimmed next to the name in the menu ("FastAPI · app.main:app").
    pub detail: String,
    /// Python environment of this configuration (None = the project's).
    pub environment: Option<String>,
    /// Configurations (by name) started first, each in a terminal listed
    /// under this run's, and left running on rerun; ■ stops them all.
    pub depends_on: Vec<String>,
    /// Configurations (by name) started together with this one, each in a
    /// terminal listed under its run tab (a "compound": its command may be
    /// empty). ■ stops them all.
    pub compound: Vec<String>,
    /// When this configuration, run as a dependency, is ready for the next
    /// one to start: "port:5432" (accepts connections on localhost), "5s"
    /// (after that long). None: straight away.
    pub ready: Option<String>,
    /// .env files read before `env` (full paths; run.toml has them relative
    /// to the project): their variables go to the program, and `env` can use
    /// them as `${VAR}`.
    pub env_file: Vec<String>,
}

/// How an environment is entered before the command.
#[derive(Clone, Debug, PartialEq)]
pub enum Setup {
    None,
    /// Shell code run first (`source .venv/bin/activate`).
    Before(String),
    /// Put in front of the command (`uv run`).
    Prefix(String),
    /// Inside a container (compose service or Dockerfile).
    Docker(super::docker::Target),
}

#[derive(Clone, Debug)]
pub struct PyEnv {
    pub name: String,
    pub detail: String,
    pub setup: Setup,
    /// Interpreter the language server should use (None: its own choice).
    pub python: Option<PathBuf>,
}

/// A choice in the run menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pick {
    Config(u16),
    Env(u16),
    Edit,
    /// Dialog "+": 0 empty, n = copy of detected configuration n-1.
    DlgAdd(u16),
    /// Dialog environment: 0 project default, n = environment n-1, MAX none.
    DlgEnv(u16),
    /// Dialog "+" › Docker: 0 empty, n = copy of detected Docker environment n-1.
    DlgAddDocker(u16),
    /// Dialog: Docker file n of the project picked for the File field.
    DlgFile(u16),
    /// Dialog: toggle configuration n of the Depends on menu.
    DlgDep(u16),
    /// Restart the editor's language server in the Docker environment.
    LspRestart,
}

/// Command waiting to be typed into the run tab.
struct Pending {
    /// The configuration (id) it runs, and its name for the tab.
    config: String,
    name: String,
    line: String,
    /// None: a new tab was asked for; it is the one not in `known`.
    tab: Option<TabId>,
    known: Vec<TabId>,
    at: Instant,
    /// Rerun in a tab that was stopped: wait for what ran there to exit (a
    /// `docker compose run` takes seconds), at most until this time.
    stopping: Option<Instant>,
}

/// A configuration's run tab.
struct Slot {
    tab: TabId,
    /// The last command line typed there (to tell it from what the user ran
    /// there afterwards: a coding agent, an editor…).
    typed: Option<String>,
}

#[derive(Default)]
pub struct Run {
    pub root: Option<PathBuf>,
    pub configs: Vec<RunConfig>,
    pub envs: Vec<PyEnv>,
    /// Selected configuration and environment, by id / name.
    pub config: Option<String>,
    pub env: Option<String>,
    /// Each configuration's run tab, by configuration id: ▶ on another
    /// configuration opens its own tab instead of taking this one's.
    slots: std::collections::HashMap<String, Slot>,
    /// Commands waiting for their tab (a new one, or one being stopped).
    pending: Vec<Pending>,
    /// Environment named in run.toml.
    toml_env: Option<String>,
    /// Where the selector was drawn (the menu opens under it).
    pub button: Option<Rect>,
    /// Stopped run tabs to close once their command has exited (or at the deadline).
    closing: Vec<(TabId, Instant)>,
    /// (project, environment) last told to the language server.
    applied: Option<(Option<PathBuf>, Option<String>)>,
    scanned: Option<Instant>,
    /// Hand-written configurations and the detected ones but Python's.
    user: Vec<RunConfig>,
    other: Vec<RunConfig>,
    /// Python configurations of `py_root`, from the index until the
    /// background scan (`py_busy`) brings them up to date.
    py: Vec<RunConfig>,
    py_root: Option<PathBuf>,
    py_busy: bool,
    /// Scan again when the one going finishes (asked for meanwhile).
    py_again: bool,
    /// run.toml's `detect_configurations = false`: only its own configurations.
    hide_detected: bool,
    /// run.toml can't be read: why (told once per change).
    pub toml_error: Option<String>,
    /// What the user chose (configuration id, environment name). While it is
    /// missing (a scan in progress, a Docker file not found yet) a default is
    /// shown; when it shows up again it is selected again.
    want: (Option<String>, Option<String>),
}

#[derive(serde::Deserialize, Default)]
struct RunToml {
    environment: Option<String>,
    #[serde(default)]
    run: Vec<TomlConfig>,
    /// Docker environments written by hand (compose files / Dockerfiles anywhere).
    #[serde(default)]
    docker: Vec<super::docker::Spec>,
    /// Also look for compose files and Dockerfiles in the project (default true).
    detect_docker: Option<bool>,
    /// Offer the configurations found in the project (and Current File) in
    /// the run menu, besides these (default true). Environments are still found.
    detect_configurations: Option<bool>,
}

/// Docker environments written in run.toml, and whether to look for more.
pub(super) fn docker_settings(root: &Path) -> (Vec<super::docker::Spec>, bool) {
    let t = load_toml(root);
    (t.docker, t.detect_docker.unwrap_or(true))
}

fn load_toml(root: &Path) -> RunToml {
    let Ok(text) = std::fs::read_to_string(root.join(".wicterm/run.toml")) else { return RunToml::default() };
    toml::from_str::<RunToml>(&text).unwrap_or_else(|e| {
        log::warn!("run.toml: {e}");
        RunToml::default()
    })
}

/// What is wrong with the project's run.toml, if it can't be read: "line 3:
/// expected …". Nothing in it is used meanwhile, and the dialog won't write it.
pub(super) fn toml_error(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join(".wicterm/run.toml")).ok()?;
    let e = toml::from_str::<RunToml>(&text).err()?;
    let line = e.span().map(|s| text[..s.start.min(text.len())].lines().count().max(1));
    let msg = e.message().trim().to_string();
    Some(match line {
        Some(n) => format!("line {n}: {msg}"),
        None => msg,
    })
}

/// run.toml asks for the detected configurations to be left out.
pub(super) fn detected_hidden(root: &Path) -> bool {
    hide_detected(root)
}

fn hide_detected(root: &Path) -> bool {
    load_toml(root).detect_configurations == Some(false)
}

#[derive(serde::Deserialize)]
struct TomlConfig {
    name: String,
    #[serde(default)]
    command: String,
    cwd: Option<String>,
    #[serde(default)]
    env: std::collections::BTreeMap<String, String>,
    python: Option<bool>,
    environment: Option<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    compound: Vec<String>,
    ready: Option<String>,
    #[serde(default)]
    env_file: OneOrMany,
}

/// `env_file = ".env"` or `env_file = [".env", ".env.local"]`.
#[derive(serde::Deserialize, Default)]
#[serde(untagged)]
enum OneOrMany {
    #[default]
    None,
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn list(self) -> Vec<String> {
        match self {
            OneOrMany::None => Vec::new(),
            OneOrMany::One(s) => vec![s],
            OneOrMany::Many(v) => v,
        }
        .into_iter()
        .filter(|f| !f.trim().is_empty())
        .collect()
    }
}

/// Selections per project, remembered between runs (runtime dir / run.json).
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Saved {
    #[serde(default)]
    projects: std::collections::BTreeMap<String, (Option<String>, Option<String>)>,
}

fn saved_path() -> PathBuf {
    crate::proto::runtime_dir().join("run.json")
}

fn load_saved() -> Saved {
    std::fs::read_to_string(saved_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn skip_dir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules" | "__pycache__" | "site-packages" | "target" | "dist" | "build" | "venv" | "env"
                | "Library" | "Pictures" | "Music" | "Movies"
        )
}

fn is_venv(p: &Path) -> bool {
    p.join("pyvenv.cfg").is_file() && p.join("bin/activate").is_file()
}

/// Python version written in a venv's pyvenv.cfg.
fn venv_version(p: &Path) -> String {
    let cfg = std::fs::read_to_string(p.join("pyvenv.cfg")).unwrap_or_default();
    cfg.lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| matches!(k.trim(), "version" | "version_info"))
        .map(|(_, v)| format!("Python {}", v.trim()))
        .unwrap_or_else(|| "virtualenv".into())
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

/// Python files under `root` (depth-limited, skipping venvs, the like and
/// what `[files] exclude` hides), with their modification time (ns) and size.
fn python_files(root: &Path, max_depth: usize, exclude: &super::project::Exclude) -> Vec<(PathBuf, u64, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if exclude.hides(&p, &name, ft.is_dir()) {
                continue;
            }
            if ft.is_dir() {
                if depth < max_depth && !skip_dir(&name) && !is_venv(&p) {
                    stack.push((p, depth + 1));
                }
            } else if name.ends_with(".py") {
                let Ok(meta) = e.metadata() else { continue };
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos() as u64);
                out.push((p, mtime, meta.len()));
                if out.len() >= MAX_SCAN {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

/// What a Python file offers to run (kept in the project index, index.rs).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) enum PyKind {
    Plain,
    Django,
    /// Web apps: (attribute, "FastAPI" | "Flask", is a factory).
    Apps(Vec<(String, String, bool)>),
    Script,
}

pub(super) fn classify(name: &str, text: &str) -> PyKind {
    if name == "manage.py" && text.contains("DJANGO_SETTINGS_MODULE") {
        return PyKind::Django;
    }
    let apps = web_apps(text);
    if !apps.is_empty() {
        return PyKind::Apps(apps.into_iter().map(|(v, l, f)| (v, l.to_string(), f)).collect());
    }
    if text.contains("if __name__ == \"__main__\"") || text.contains("if __name__ == '__main__'") {
        return PyKind::Script;
    }
    PyKind::Plain
}

/// Configurations the Python files offer: (path relative to root, what), in path order.
fn python_configs(root: &Path, files: &[(String, PyKind)]) -> Vec<RunConfig> {
    let mut configs = Vec::new();
    let mut scripts = Vec::new();
    for (rel_path, kind) in files {
        let f = root.join(rel_path);
        match kind {
            PyKind::Plain => {}
            PyKind::Script => scripts.push(f),
            PyKind::Django => {
                let dir = f.parent().unwrap_or(root).to_path_buf();
                configs.push(RunConfig {
                    id: format!("django:{}", rel(root, &f)),
                    name: dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "django".into()),
                    command: "python manage.py runserver".into(),
                    cwd: dir.clone(),
                    env: Vec::new(),
                    kind: Kind::Python,
                    python: true,
                    detail: "Django".into(),
                    environment: None,
                    depends_on: Vec::new(),
                    compound: Vec::new(),
                    ready: None,
                    env_file: Vec::new(),
                });
            }
            PyKind::Apps(apps) => {
                for (target, label, factory) in apps {
                    let (cwd, module) = module_of(root, &f);
                    let target = format!("{module}:{target}");
                    let command = match (label.as_str(), factory) {
                        ("FastAPI", false) => format!("python -m uvicorn {target} --reload"),
                        ("FastAPI", true) => format!("python -m uvicorn {target} --factory --reload"),
                        _ => format!("python -m flask --app {target} run --debug"),
                    };
                    configs.push(RunConfig {
                        id: format!("{label}:{}:{target}", rel(root, &f)),
                        name: short_name(root, &f),
                        command,
                        cwd,
                        env: Vec::new(),
                        kind: Kind::Python,
                        python: true,
                        detail: format!("{label} · {target}"),
                        environment: None,
                        depends_on: Vec::new(),
                        compound: Vec::new(),
                        ready: None,
                        env_file: Vec::new(),
                    });
                }
            }
        }
    }
    for f in scripts.into_iter().take(12) {
        let dir = f.parent().unwrap_or(root).to_path_buf();
        let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        configs.push(RunConfig {
            id: format!("script:{}", rel(root, &f)),
            name: name.clone(),
            command: format!("python {}", shell_quote(Path::new(&name))),
            detail: format!("script · {}", rel(root, &f)),
            cwd: dir,
            env: Vec::new(),
            kind: Kind::Python,
            python: true,
            environment: None,
            depends_on: Vec::new(),
            compound: Vec::new(),
            ready: None,
            env_file: Vec::new(),
        });
    }
    configs
}

/// Python configurations from the project index, if it is ready.
fn indexed_python(root: &Path) -> Option<Vec<RunConfig>> {
    let ix = super::index::lookup(root).filter(|ix| ix.root == root || std::fs::canonicalize(root).is_ok_and(|r| r == ix.root))?;
    let files: Vec<(String, PyKind)> =
        ix.run_entries().into_iter().filter_map(|(p, k)| Some((p, serde_json::from_str(&k).ok()?))).collect();
    Some(python_configs(&ix.root, &files))
}

/// Python configurations as last indexed: instant, maybe out of date.
fn cached_python(root: &Path) -> Vec<RunConfig> {
    indexed_python(root).unwrap_or_default()
}

/// The project's Python configurations: from the index, or (not ready yet)
/// reading the files.
fn scan_python(root: &Path, shallow: bool, exclude: &super::project::Exclude) -> Vec<RunConfig> {
    if let Some(c) = indexed_python(root) {
        return c;
    }
    let mut files = Vec::new();
    for (f, _, size) in python_files(root, if shallow { 1 } else { 4 }, exclude) {
        if size > 512 * 1024 {
            continue;
        }
        let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        files.push((rel(root, &f), classify(&name, &text)));
    }
    python_configs(root, &files)
}

/// Where Python must run from to import `file` as a module, and that module:
/// up through the folders that are packages (have __init__.py).
fn module_of(root: &Path, file: &Path) -> (PathBuf, String) {
    let mut base = file.parent().unwrap_or(root).to_path_buf();
    while base.join("__init__.py").is_file() && base != root {
        match base.parent() {
            Some(p) => base = p.to_path_buf(),
            None => break,
        }
    }
    let rel = file.strip_prefix(&base).unwrap_or(file).with_extension("");
    let module = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join(".");
    (base, module)
}

/// `app = FastAPI(` / `app: FastAPI = FastAPI(` → "app".
fn assigned_var(line: &str, ctor: &str) -> Option<String> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    let (lhs, rhs) = line.split_once('=')?;
    if !rhs.trim_start().starts_with(ctor) {
        return None;
    }
    let var = lhs.split(':').next()?.trim();
    (!var.is_empty() && var.chars().all(|c| c.is_alphanumeric() || c == '_')).then(|| var.to_string())
}

/// Web apps in a Python module: (attribute, "FastAPI" | "Flask", is a factory).
/// `app = FastAPI()` at the top level is an app; a top-level function that
/// builds one (`def create_app() -> FastAPI:` or `app = FastAPI()` inside it)
/// is a factory, unless the module also calls it at the top level
/// (`app = create_app()`), which is then the app.
fn web_apps(text: &str) -> Vec<(String, &'static str, bool)> {
    let mut apps = Vec::new();
    let mut factories: Vec<(String, &'static str)> = Vec::new();
    let mut current_def: Option<String> = None;
    for line in text.lines() {
        let top = !line.starts_with(char::is_whitespace);
        if top && !line.trim().is_empty() {
            current_def = None;
        }
        let t = line.trim();
        if top {
            if let Some(rest) = t.strip_prefix("def ").or_else(|| t.strip_prefix("async def ")) {
                let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                current_def = Some(name.clone());
                for (ty, label) in [("FastAPI", "FastAPI"), ("Flask", "Flask")] {
                    if t.contains(&format!("-> {ty}")) && !factories.iter().any(|f| f.0 == name) {
                        factories.push((name.clone(), label));
                    }
                }
                continue;
            }
        }
        for (ctor, label) in [("FastAPI(", "FastAPI"), ("Flask(", "Flask")] {
            if top {
                if let Some(var) = assigned_var(line, ctor) {
                    apps.push((var, label));
                }
            } else if let Some(def) = &current_def {
                let builds = t.starts_with(&format!("return {ctor}"))
                    || t.split_once('=').is_some_and(|(_, r)| r.trim_start().starts_with(ctor));
                if builds && !factories.iter().any(|f| &f.0 == def) {
                    factories.push((def.clone(), label));
                }
            }
        }
        // `app = create_app()` at the top level: the factory's result is the app.
        if top {
            for (name, label) in factories.clone() {
                if let Some(var) = assigned_var(line, &format!("{name}(")) {
                    apps.push((var, label));
                }
            }
        }
    }
    if !apps.is_empty() {
        return apps.into_iter().map(|(v, l)| (v, l, false)).collect();
    }
    factories.into_iter().map(|(n, l)| (n, l, true)).collect()
}

/// IntelliJ-like short name for an app module: its file name, or its folder's
/// for the usual entry-point names (apps/api/main.py → "api").
fn short_name(root: &Path, file: &Path) -> String {
    let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let generic = matches!(stem.as_str(), "main" | "app" | "server" | "asgi" | "wsgi" | "application" | "__init__" | "api");
    if generic && file.parent().is_some_and(|p| p != root) {
        if let Some(d) = file.parent().and_then(|p| p.file_name()) {
            return d.to_string_lossy().into_owned();
        }
    }
    stem
}

fn node_runner(dir: &Path) -> &'static str {
    if dir.join("pnpm-lock.yaml").exists() {
        "pnpm"
    } else if dir.join("yarn.lock").exists() {
        "yarn"
    } else if dir.join("bun.lockb").exists() || dir.join("bun.lock").exists() {
        "bun"
    } else {
        "npm"
    }
}

fn package_scripts(root: &Path, dir: &Path, out: &mut Vec<RunConfig>) {
    let Ok(text) = std::fs::read_to_string(dir.join("package.json")) else { return };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return };
    let Some(scripts) = v.get("scripts").and_then(|s| s.as_object()) else { return };
    let runner = node_runner(dir);
    let sub = rel(root, dir);
    for name in scripts.keys() {
        let label = if sub.is_empty() { name.clone() } else { format!("{sub}/{name}") };
        out.push(RunConfig {
            id: format!("npm:{sub}:{name}"),
            name: label,
            command: format!("{runner} run {name}"),
            cwd: dir.to_path_buf(),
            env: Vec::new(),
            kind: Kind::Node,
            python: false,
            detail: format!("{runner} script"),
            environment: None,
            depends_on: Vec::new(),
            compound: Vec::new(),
            ready: None,
            env_file: Vec::new(),
        });
    }
}

/// The project's own configurations (.wicterm/run.toml) and its default environment.
pub(super) fn load_user(root: &Path) -> (Option<String>, Vec<RunConfig>) {
    let t = load_toml(root);
    let configs = t
        .run
        .into_iter()
        .filter(|c| !c.command.trim().is_empty() || !c.compound.is_empty())
        .map(|c| RunConfig {
            id: format!("user:{}", c.name),
            cwd: c.cwd.filter(|d| !d.is_empty()).map(|d| root.join(d)).unwrap_or_else(|| root.to_path_buf()),
            env: c.env.into_iter().collect(),
            kind: Kind::Shell,
            python: c.python.unwrap_or(true),
            detail: if c.command.trim().is_empty() { "compound".into() } else { "custom".into() },
            environment: c.environment.filter(|e| !e.is_empty()),
            name: c.name,
            command: c.command,
            depends_on: c.depends_on.into_iter().filter(|d| !d.trim().is_empty()).collect(),
            compound: c.compound.into_iter().filter(|d| !d.trim().is_empty()).collect(),
            ready: c.ready.filter(|r| !r.trim().is_empty()),
            env_file: c.env_file.list().into_iter().map(|f| root.join(f).display().to_string()).collect(),
        })
        .collect();
    (t.environment, configs)
}

/// What is runnable in the project, but for Python files (scan_python) and
/// Current File: the hand-written configurations, the rest that is detected
/// (with `auto`), the environments and run.toml's environment.
fn detect(root: &Path, shallow: bool, auto: bool) -> (Vec<RunConfig>, Vec<RunConfig>, Vec<PyEnv>, Option<String>) {
    // Hand-written configurations come first.
    let (toml_env, user) = load_user(root);
    let t = load_toml(root);
    let docker_auto = auto && t.detect_docker.unwrap_or(true);
    let mut configs = Vec::new();
    if !auto {
        return (user, configs, python_envs(root, &t.docker, false), toml_env);
    }

    // Node scripts, at the root and one level down (frontend/, web/…).
    package_scripts(root, root, &mut configs);
    if !shallow {
        if let Ok(rd) = std::fs::read_dir(root) {
            let mut dirs: Vec<_> = rd.flatten().filter(|e| e.path().is_dir()).map(|e| e.path()).collect();
            dirs.sort();
            for d in dirs {
                let n = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if !skip_dir(&n) {
                    package_scripts(root, &d, &mut configs);
                }
            }
        }
    }

    // Rust, Go.
    if root.join("Cargo.toml").is_file() {
        for (id, cmd) in [("cargo:run", "cargo run"), ("cargo:test", "cargo test")] {
            configs.push(RunConfig {
                id: id.into(),
                name: cmd.into(),
                command: cmd.into(),
                cwd: root.to_path_buf(),
                env: Vec::new(),
                kind: Kind::Rust,
                python: false,
                detail: String::new(),
                environment: None,
                depends_on: Vec::new(),
                compound: Vec::new(),
                ready: None,
                env_file: Vec::new(),
            });
        }
    }
    // compose up / down for each compose file ("compose up (backend)").
    for file in super::docker::compose_files(root, &t.docker, docker_auto) {
        let dir = file.parent().unwrap_or(root).to_path_buf();
        let at = rel(root, &dir);
        let default = super::docker::compose_file(&dir).as_deref() == Some(file.as_path());
        let fname = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let flag = if default { String::new() } else { format!(" -f {}", shell_quote(Path::new(&fname))) };
        let mut label = if at.is_empty() { String::new() } else { at.clone() };
        if !default {
            label = if label.is_empty() { fname.clone() } else { format!("{label}/{fname}") };
        }
        for (verb, args) in [("up", "up --build"), ("down", "down")] {
            configs.push(RunConfig {
                id: if label.is_empty() { format!("compose:{verb}") } else { format!("compose:{verb}:{label}") },
                name: if label.is_empty() { format!("compose {verb}") } else { format!("compose {verb} ({label})") },
                command: format!("docker compose{flag} {args}"),
                cwd: dir.clone(),
                env: Vec::new(),
                kind: Kind::Docker,
                python: false,
                detail: "Docker Compose".into(),
                environment: None,
                depends_on: Vec::new(),
                compound: Vec::new(),
                ready: None,
                env_file: Vec::new(),
            });
        }
    }
    if root.join("go.mod").is_file() {
        configs.push(RunConfig {
            id: "go:run".into(),
            name: "go run .".into(),
            command: "go run .".into(),
            cwd: root.to_path_buf(),
            env: Vec::new(),
            kind: Kind::Go,
            python: false,
            detail: String::new(),
            environment: None,
            depends_on: Vec::new(),
            compound: Vec::new(),
            ready: None,
            env_file: Vec::new(),
        });
    }

    (user, configs, python_envs(root, &t.docker, docker_auto), toml_env)
}

/// Python environments: venvs in the project, uv / poetry / pipenv, conda envs.
fn python_envs(root: &Path, docker: &[super::docker::Spec], docker_auto: bool) -> Vec<PyEnv> {
    let mut envs = vec![PyEnv { name: "System".into(), detail: "PATH as is".into(), setup: Setup::None, python: None }];
    let mut venvs = Vec::new();
    let look = |dir: &Path, depth: usize, venvs: &mut Vec<PathBuf>| {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && is_venv(&p) {
                venvs.push(p);
            } else if depth == 0 && p.is_dir() {
                let n = e.file_name().to_string_lossy().into_owned();
                if !n.starts_with('.') && !matches!(n.as_str(), "node_modules" | "target") {
                    // backend/.venv and the like
                    if let Ok(rd2) = std::fs::read_dir(&p) {
                        for e2 in rd2.flatten() {
                            if e2.path().is_dir() && is_venv(&e2.path()) {
                                venvs.push(e2.path());
                            }
                        }
                    }
                }
            }
        }
    };
    look(root, 0, &mut venvs);
    venvs.sort();
    for v in venvs {
        envs.push(PyEnv {
            name: rel(root, &v),
            detail: venv_version(&v),
            setup: Setup::Before(format!("source {}", shell_quote(&v.join("bin/activate")))),
            python: Some(v.join("bin/python")),
        });
    }
    for (lock, name, prefix) in [
        ("uv.lock", "uv", "uv run"),
        ("poetry.lock", "Poetry", "poetry run"),
        ("Pipfile", "Pipenv", "pipenv run"),
    ] {
        if root.join(lock).is_file() {
            let venv = root.join(".venv/bin/python");
            envs.push(PyEnv {
                name: name.into(),
                detail: prefix.into(),
                setup: Setup::Prefix(prefix.into()),
                python: venv.is_file().then_some(venv),
            });
        }
    }
    // Docker: compose services built with Python, or a lone Dockerfile.
    for t in super::docker::detect(root, docker, docker_auto) {
        let at = rel(root, &t.root);
        let place = if at.is_empty() { t.workdir.clone() } else { format!("{at} → {}", t.workdir) };
        envs.push(PyEnv {
            name: t.name.clone(),
            detail: if t.compose { format!("compose · {place}") } else { format!("image · {place}") },
            setup: Setup::Docker(t),
            python: None,
        });
    }
    // Conda: `source <base>/bin/activate <env>` works without `conda init`.
    let home = dirs::home_dir().unwrap_or_default();
    let bases = [
        home.join("miniconda3"),
        home.join("anaconda3"),
        home.join("miniforge3"),
        home.join("mambaforge"),
        PathBuf::from("/opt/homebrew/Caskroom/miniconda/base"),
        PathBuf::from("/opt/miniconda3"),
        PathBuf::from("/opt/anaconda3"),
    ];
    for base in bases.iter().filter(|b| b.join("bin/activate").is_file()) {
        let act = shell_quote(&base.join("bin/activate"));
        envs.push(PyEnv {
            name: "conda: base".into(),
            detail: tilde(base),
            setup: Setup::Before(format!("source {act}")),
            python: Some(base.join("bin/python")),
        });
        if let Ok(rd) = std::fs::read_dir(base.join("envs")) {
            let mut names: Vec<String> =
                rd.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            for n in names {
                envs.push(PyEnv {
                    name: format!("conda: {n}"),
                    detail: tilde(base),
                    setup: Setup::Before(format!("source {act} {}", shell_quote(Path::new(&n)))),
                    python: Some(base.join("envs").join(&n).join("bin/python")),
                });
            }
        }
    }
    envs
}

fn quote_value(v: &str) -> String {
    if !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+:@,=".contains(c)) {
        v.to_string()
    } else {
        format!("'{}'", v.replace('\'', "'\\''"))
    }
}

/// `$VAR`, `${VAR}` and `${VAR:-default}` in `v`, from `vars` (unknown: empty, like sh).
fn expand(v: &str, vars: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = v;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        if let Some(body) = after.strip_prefix('{') {
            let Some(end) = body.find('}') else {
                out.push_str(&rest[i..]);
                return out;
            };
            let inner = &body[..end];
            let (name, default) = match inner.split_once(":-") {
                Some((n, d)) => (n, Some(d)),
                None => (inner, None),
            };
            match (vars(name).filter(|x| !x.is_empty()), default) {
                (Some(x), _) => out.push_str(&x),
                (None, Some(d)) => out.push_str(&expand(d, vars)),
                (None, None) => {}
            }
            rest = &body[end + 1..];
        } else {
            let n = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(after.len());
            if n == 0 {
                out.push('$');
            } else {
                out.push_str(&vars(&after[..n]).unwrap_or_default());
            }
            rest = &after[n..];
        }
    }
    out.push_str(rest);
    out
}

/// The variables of a .env file, in order: `KEY=value`, `export KEY=value`,
/// "double quotes" (expanded, \n), 'single quotes' (as is), # comments.
/// Earlier ones (`known`, then the file's) are expanded in later values.
pub fn parse_env_file(text: &str, known: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let v = v.trim();
        let lookup = |n: &str| {
            out.iter().rev().chain(known.iter().rev()).find(|(k, _)| k == n).map(|(_, v)| v.clone())
        };
        let value = if let Some(q) = v.strip_prefix('\'') {
            q.split('\'').next().unwrap_or("").to_string()
        } else if let Some(q) = v.strip_prefix('"') {
            let body = q.rfind('"').map(|e| &q[..e]).unwrap_or(q);
            expand(&body.replace("\\n", "\n").replace("\\\"", "\""), &lookup)
        } else {
            let plain = match v.find(" #") {
                Some(i) => v[..i].trim_end(),
                None => v,
            };
            expand(plain, &lookup)
        };
        out.retain(|(x, _)| x != k);
        out.push((k.to_string(), value));
    }
    out
}

/// The variables the program gets: its env_files', then its `env` (which
/// can use them, and each other, as `${VAR}`). Missing files are skipped.
pub fn full_env(c: &RunConfig) -> Vec<(String, String)> {
    let mut vars: Vec<(String, String)> = Vec::new();
    for f in &c.env_file {
        let path = Path::new(f);
        match std::fs::read_to_string(path) {
            Ok(text) => {
                for (k, v) in parse_env_file(&text, &vars) {
                    vars.retain(|(x, _)| *x != k);
                    vars.push((k, v));
                }
            }
            Err(e) => log::warn!("env_file {}: {e}", path.display()),
        }
    }
    // `env` values may name each other in any order: resolve with a depth limit.
    fn resolve(name: &str, c: &RunConfig, vars: &[(String, String)], depth: u8) -> Option<String> {
        if let Some((_, v)) = c.env.iter().find(|(k, _)| k == name) {
            if depth > 8 {
                return Some(v.clone());
            }
            return Some(expand(v, &|n: &str| {
                if n == name { vars.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone()) } else { resolve(n, c, vars, depth + 1) }
            }));
        }
        vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }
    let own: Vec<(String, String)> = c.env.iter().map(|(k, _)| (k.clone(), resolve(k, c, &vars, 0).unwrap_or_default())).collect();
    vars.retain(|(k, _)| !own.iter().any(|(o, _)| o == k));
    vars.extend(own);
    vars
}

/// A configuration with env_file gets its variables from a file wicterm
/// writes (private to the user): `docker run --env-file` reads it as is, the
/// shell with `set -a; . file`. The typed line stays short and shows no
/// passwords. None without env_file.
fn write_env(c: &RunConfig, docker: bool) -> Option<PathBuf> {
    if c.env_file.is_empty() {
        return None;
    }
    let dir = crate::proto::runtime_dir().join("env");
    let _ = std::fs::create_dir_all(&dir);
    let mut h: u64 = 1469598103934665603;
    for b in c.id.bytes().chain(c.env_file.join("\0").bytes()) {
        h = (h ^ b as u64).wrapping_mul(1099511628211);
    }
    let path = dir.join(format!("{h:016x}.env"));
    let text: String = full_env(c)
        .into_iter()
        .map(|(k, v)| {
            if docker {
                // One line each, taken literally.
                format!("{k}={}\n", v.replace('\n', " "))
            } else {
                format!("{k}='{}'\n", v.replace('\'', "'\\''"))
            }
        })
        .collect();
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path).ok()?;
    std::io::Write::write_all(&mut f, text.as_bytes()).ok()?;
    Some(path)
}

/// The line typed into the terminal for a configuration.
pub(super) fn command_line(c: &RunConfig, env: Option<&PyEnv>) -> String {
    command_line_with(c, env, &[])
}

/// `command_line` with more `docker run` options (the debugger's volume).
pub(super) fn command_line_with(c: &RunConfig, env: Option<&PyEnv>, docker_args: &[String]) -> String {
    // A compound alone: nothing to type, its parts run in their own terminals.
    if c.command.trim().is_empty() {
        return String::new();
    }
    if let (true, Some(Setup::Docker(t))) = (c.python, env.map(|e| &e.setup)) {
        let mut extra = docker_args.to_vec();
        return match write_env(c, true) {
            Some(f) => {
                extra.push(format!("--env-file {}", shell_quote(&f)));
                super::docker::command_with(t, &c.cwd, &[], &c.command, &extra)
            }
            None => super::docker::command_with(t, &c.cwd, &c.env, &c.command, &extra),
        };
    }
    let mut parts = vec![format!("cd {}", shell_quote(&c.cwd))];
    let file = write_env(c, false);
    if let Some(f) = &file {
        parts.push(format!("set -a && . {} && set +a", shell_quote(f)));
    }
    let mut cmd = String::new();
    if c.python {
        match env.map(|e| &e.setup) {
            Some(Setup::Before(s)) => parts.push(s.clone()),
            Some(Setup::Prefix(p)) => {
                cmd.push_str(p);
                cmd.push(' ');
            }
            _ => {}
        }
    }
    let vars: String = if file.is_some() { String::new() } else { c.env.iter().map(|(k, v)| format!("{k}={} ", quote_value(v))).collect() };
    parts.push(format!("{vars}{cmd}{}", c.command));
    parts.join(" && ")
}

/// Current File: how to run the file open in the editor.
fn current_file_config(path: &Path) -> Option<RunConfig> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
    let q = shell_quote(Path::new(&name));
    let (kind, command, python) = match ext.as_str() {
        "py" => (Kind::Python, format!("python {q}"), true),
        "js" | "mjs" | "cjs" => (Kind::Node, format!("node {q}"), false),
        "ts" | "mts" => (Kind::Node, format!("npx tsx {q}"), false),
        "go" => (Kind::Go, format!("go run {q}"), false),
        "rs" => (Kind::Rust, "cargo run".into(), false),
        "sh" | "bash" => (Kind::Shell, format!("bash {q}"), false),
        "zsh" => (Kind::Shell, format!("zsh {q}"), false),
        "rb" => (Kind::Shell, format!("ruby {q}"), false),
        "lua" => (Kind::Shell, format!("lua {q}"), false),
        _ => return None,
    };
    Some(RunConfig {
        id: "current".into(),
        name: name.clone(),
        command,
        cwd: path.parent()?.to_path_buf(),
        env: Vec::new(),
        kind,
        python,
        detail: "Current File".into(),
        environment: None,
        depends_on: Vec::new(),
        compound: Vec::new(),
        ready: None,
        env_file: Vec::new(),
    })
}

impl App {
    /// The project the run menu works on.
    /// The wicterm project (nothing is detected outside one).
    fn run_root(&self) -> Option<PathBuf> {
        self.project.clone()
    }

    /// Look at the project again on the next refresh (its settings changed).
    pub(super) fn run_rescan(&mut self) {
        self.run.scanned = None;
    }

    /// Look at the project again if it changed or `force`; keep Current File current.
    pub(super) fn run_refresh(&mut self, force: bool) {
        let root = self.run_root();
        let changed = root != self.run.root;
        if changed || force || self.run.scanned.is_none() {
            if let Some(root) = &root {
                let shallow = Some(root.as_path()) == dirs::home_dir().as_deref() || root == Path::new("/");
                let auto = self.cfg.run.detect;
                let (user, other, envs, toml_env) = detect(root, shallow, auto);
                self.run.hide_detected = hide_detected(root);
                let err = toml_error(root);
                if err.is_some() && err != self.run.toml_error {
                    self.toast(format!(".wicterm/run.toml can't be read, {}", err.as_deref().unwrap_or("")));
                }
                self.run.toml_error = err;
                self.run.user = user;
                self.run.other = other;
                self.run.envs = envs;
                self.run.toml_env = toml_env;
                if !auto {
                    self.run.py.clear();
                    self.run.py_root = None;
                } else {
                    // What the index says now; the scan corrects it in the background.
                    if self.run.py_root.as_ref() != Some(root) {
                        self.run.py = cached_python(root);
                        self.run.py_root = Some(root.clone());
                    }
                    self.run_scan_python(root.clone(), shallow);
                }
            } else {
                self.run.user.clear();
                self.run.other.clear();
                self.run.py.clear();
                self.run.py_root = None;
                self.run.envs.clear();
            }
            self.run_compose();
            if changed {
                let saved = root.as_ref().and_then(|r| load_saved().projects.get(&r.display().to_string()).cloned());
                let (c, e) = saved.unwrap_or_default();
                self.run.want = (c.clone(), e.clone());
                self.run.config = c;
                self.run.env = e;
            }
            self.run.root = root;
            self.run.scanned = Some(Instant::now());
        }
        self.run_finish();
    }

    /// All configurations, in menu order: hand-written, Python, the rest.
    fn run_compose(&mut self) {
        let r = &mut self.run;
        r.configs = if r.hide_detected {
            r.user.clone()
        } else {
            r.user.iter().chain(&r.py).chain(&r.other).cloned().collect()
        };
    }

    /// The detected configurations (offered by the dialog's "+"), shown in
    /// the menu or not.
    pub(super) fn run_detected(&self) -> Vec<RunConfig> {
        self.run.py.iter().chain(&self.run.other).cloned().collect()
    }

    /// Look at the project's Python files on a background thread.
    fn run_scan_python(&mut self, root: PathBuf, shallow: bool) {
        if self.run.py_busy {
            self.run.py_again = true;
            return;
        }
        self.run.py_busy = true;
        self.run.py_again = false;
        let exclude = super::project::Exclude::new(&root, &self.cfg.files.exclude);
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let configs = scan_python(&root, shallow, &exclude);
            let _ = proxy.send_event(UserEvent::RunScan(Box::new((root, configs))));
        });
    }

    /// The background scan finished.
    pub(super) fn on_run_scan(&mut self, root: PathBuf, configs: Vec<RunConfig>) {
        self.run.py_busy = false;
        if self.run.py_again {
            if let Some(r) = self.run.root.clone() {
                self.run_scan_python(r, false);
            }
        }
        if self.run.root.as_ref() != Some(&root) || !self.cfg.run.detect {
            return;
        }
        self.run.py = configs;
        self.run.py_root = Some(root);
        self.run_compose();
        self.run_finish();
        // An open dialog offers the detected ones as templates.
        let templates = self.run_detected();
        if let Some(d) = &mut self.run_dialog {
            d.templates = templates;
        }
        self.redraw();
    }

    /// Current File, default selections, the language server's interpreter.
    fn run_finish(&mut self) {
        // Current File goes first among the detected ones.
        self.run.configs.retain(|c| c.id != "current");
        if !self.run.hide_detected
            && let Some(c) = self.files.get(self.active_file).filter(|f| f.untitled == 0).and_then(|f| current_file_config(&f.path)) {
            let at = self.run.configs.iter().position(|c| !c.id.starts_with("user:")).unwrap_or(self.run.configs.len());
            self.run.configs.insert(at, c);
        }
        // The user's choice, as soon as it is there (again).
        if let Some(w) = self.run.want.0.clone().filter(|w| self.run.configs.iter().any(|c| &c.id == w)) {
            self.run.config = Some(w);
        }
        if let Some(w) = self.run.want.1.clone().filter(|w| self.run.envs.iter().any(|e| &e.name == w)) {
            self.run.env = Some(w);
        }
        // Default selections.
        if self.run.config.as_ref().is_none_or(|id| !self.run.configs.iter().any(|c| &c.id == id)) {
            self.run.config = self.run.configs.iter().find(|c| c.id != "current").or(self.run.configs.first()).map(|c| c.id.clone());
        }
        if self.run.env.as_ref().is_none_or(|n| !self.run.envs.iter().any(|e| &e.name == n)) {
            let want = self.run.toml_env.clone();
            let pick = want
                .and_then(|w| self.run.envs.iter().find(|e| e.name == w.trim_end_matches('/')))
                .or_else(|| self.run.envs.iter().find(|e| matches!(e.setup, Setup::Before(_)) && !e.name.starts_with("conda")))
                .or_else(|| self.run.envs.iter().find(|e| matches!(e.setup, Setup::Prefix(_))))
                .or(self.run.envs.first());
            self.run.env = pick.map(|e| e.name.clone());
        }
        // Only when the project or its environment changed (this runs on every draw).
        let now = (self.run.root.clone(), self.run.env.clone());
        if self.run.applied.as_ref() != Some(&now) {
            self.run_apply_python();
        }
    }

    /// Tell the language server which interpreter / libraries the selected
    /// environment has (Docker: its copied libraries, copying them if needed).
    pub(super) fn run_apply_python(&mut self) {
        self.run.applied = Some((self.run.root.clone(), self.run.env.clone()));
        let Some(root) = self.run.root.clone() else { return };
        let env = self.run_env().cloned();
        let mut v = serde_json::json!({});
        let mut docker = None;
        match env.as_ref().map(|e| (&e.setup, &e.python)) {
            // The server runs in the container and finds its interpreter there.
            Some((Setup::Docker(t), _)) => docker = Some(t.clone()),
            Some((_, Some(py))) if py.exists() => v = serde_json::json!({"pythonPath": py}),
            _ => {}
        }
        let to_docker = docker.as_ref().map(|t| t.service.clone());
        self.lsp.set_python(&root, v);
        if self.lsp.set_docker(&root, docker) {
            if let Some(svc) = to_docker {
                self.toast(format!("Python language server: running in the \"{svc}\" container (the first start installs basedpyright there)"));
            }
            self.run_reopen_python(&root);
        }
    }

    /// Hand the open Python files of the project to its (new) language server.
    fn run_reopen_python(&mut self, root: &Path) {
        let open: Vec<(PathBuf, String, i32)> = self
            .files
            .iter()
            .filter(|ed| ed.path.starts_with(root) && super::editor::language_id(&ed.path) == "python")
            .map(|ed| (ed.path.clone(), ed.text(), ed.version))
            .collect();
        for (path, text, version) in open {
            self.lsp.did_open(&path, &text, version);
        }
    }

    fn run_save_selection(&self) {
        let Some(root) = &self.run.root else { return };
        let mut s = load_saved();
        s.projects.insert(root.display().to_string(), (self.run.config.clone(), self.run.env.clone()));
        if let Ok(text) = serde_json::to_string_pretty(&s) {
            let _ = std::fs::create_dir_all(crate::proto::runtime_dir());
            let _ = std::fs::write(saved_path(), text);
        }
    }

    /// Select a configuration by id and remember it.
    pub(super) fn run_select(&mut self, id: &str) {
        if self.run.configs.iter().any(|c| c.id == id) {
            self.run.config = Some(id.to_string());
            self.run.want.0 = Some(id.to_string());
            self.run_save_selection();
        }
    }

    pub(super) fn run_selected(&self) -> Option<&RunConfig> {
        let id = self.run.config.as_ref()?;
        self.run.configs.iter().find(|c| &c.id == id)
    }

    pub(super) fn run_env(&self) -> Option<&PyEnv> {
        let n = self.run.env.as_ref()?;
        self.run.envs.iter().find(|e| &e.name == n)
    }

    /// `id`'s run tab, if it is still open and still ours: idle at its shell,
    /// or running what ▶ typed there. A tab the user has since started
    /// something else in (claude, vim…) is left alone: ▶ opens a new one, ■
    /// doesn't touch it.
    pub(super) fn run_tab_of(&self, id: &str) -> Option<TabId> {
        let slot = self.run.slots.get(id)?;
        let t = slot.tab;
        let tab = self.session.as_ref()?.tabs.iter().find(|x| x.id == t && !x.exited)?;
        if super::watch::agent_of(tab.process.as_deref(), &tab.title).is_some() {
            return None;
        }
        let running = self.shell_block(t).filter(|b| b.exit.is_none());
        match running {
            Some(b) => {
                let (cmd, typed) = (b.command.trim(), slot.typed.as_deref().unwrap_or("").trim());
                (!cmd.is_empty() && !typed.is_empty() && (cmd == typed || typed.contains(cmd) || cmd.contains(typed))).then_some(t)
            }
            // Idle, or a program the shell integration didn't see start: ours
            // only if it is the shell itself.
            None => {
                let shell = tab.process.as_deref().is_none_or(|p| icons::is_shell(p.trim_start_matches('-')));
                (shell || slot.typed.is_some()).then_some(t)
            }
        }
    }

    /// The selected configuration's run tab (see `run_tab_of`).
    pub(super) fn run_tab_alive(&self) -> Option<TabId> {
        self.run_tab_of(self.run.config.as_deref()?)
    }

    /// `tab` is some configuration's run tab.
    pub(super) fn is_run_tab(&self, tab: TabId) -> bool {
        self.run.slots.values().any(|s| s.tab == tab)
    }

    /// The configuration (id) whose run tab `tab` is.
    pub(super) fn run_config_of_tab(&self, tab: TabId) -> Option<String> {
        self.run.slots.iter().find(|(_, s)| s.tab == tab).map(|(id, _)| id.clone())
    }

    /// Something runs in `tab` (a command the shell saw start, or a program).
    fn tab_running(&self, t: TabId) -> bool {
        let block = self.shell_block(t).is_some_and(|b| b.exit.is_none());
        let proc_ = self
            .session
            .as_ref()
            .and_then(|s| s.tabs.iter().find(|x| x.id == t))
            .and_then(|x| x.process.as_deref())
            .is_some_and(|p| !icons::is_shell(p.trim_start_matches('-')));
        block || proc_
    }

    /// How many configurations' run tabs have something running.
    pub(super) fn runs_running(&self) -> usize {
        self.run.slots.values().filter(|s| self.tab_running(s.tab)).count()
    }

    /// Something is running in the selected configuration's run tab.
    pub(super) fn run_running(&self) -> bool {
        self.run_tab_alive().is_some_and(|t| self.tab_running(t))
    }

    /// The environment `c` runs in: its own, else the selected one.
    pub(super) fn config_env(&self, c: &RunConfig) -> Option<PyEnv> {
        c.environment.as_ref().and_then(|n| self.run.envs.iter().find(|e| &e.name == n)).or(self.run_env()).cloned()
    }

    /// ▶: run the selected configuration (stopping the previous run first).
    pub(super) fn run_start(&mut self) {
        // Look again: run.toml may have just been edited.
        self.run_refresh(true);
        let Some(c) = self.run_selected().cloned() else {
            self.toast("nothing to run here: open a file or add a configuration (Run › Edit Configurations…)");
            return;
        };
        // pytest: shown in the tests view.
        if c.id.starts_with("user:") && super::testview::is_pytest(&c.command) {
            self.tests_run_config(c);
            return;
        }
        let env = c.environment.as_ref().and_then(|n| self.run.envs.iter().find(|e| &e.name == n)).or(self.run_env());
        let line = command_line(&c, env);
        // Its debug session ends with what ran in its tab.
        self.debug_stop_config(&c.id);
        self.run_line(&c, line, "Run");
    }

    /// Run `c` as `line`: after its dependencies and with its compound's
    /// parts (rundeps), if it has any. `what` names it in the toast ("Run", "Debug").
    pub(super) fn run_line(&mut self, c: &RunConfig, line: String, what: &str) {
        if !self.deps_start(c, &line, what) {
            self.run_line_now(c, line, what);
        }
    }

    /// Type `line` in `c`'s run tab (stopping what runs there first), or in a
    /// new tab if it has none. An empty line (a compound) only opens the tab.
    pub(super) fn run_line_now(&mut self, c: &RunConfig, line: String, what: &str) {
        if self.terminal_hidden && !self.files.is_empty() {
            self.toggle_terminal();
        }
        let id = c.id.clone();
        self.run.pending.retain(|p| p.config != id);
        if let Some(tab) = self.run_tab_of(&id) {
            // ▶ right after ■: keep the tab, it runs again.
            self.run.closing.retain(|(t, _)| *t != tab);
            self.send(ClientMsg::SelectTab { tab });
            self.send(ClientMsg::ScrollToBottom { tab });
            self.send(ClientMsg::SetTabName { tab, name: Some(c.name.clone()) });
            if line.is_empty() {
            } else if self.tab_running(tab) {
                self.send(ClientMsg::Input { tab, data: b"\x03".to_vec() });
                let name = c.name.clone();
                self.run.pending.push(Pending { config: id, name, line, tab: Some(tab), known: Vec::new(), at: Instant::now() + RERUN_DELAY, stopping: Some(Instant::now() + STOP_GRACE) });
            } else {
                self.send(ClientMsg::Input { tab, data: format!("{line}\r").into_bytes() });
                if let Some(s) = self.run.slots.get_mut(&id) {
                    s.typed = Some(line);
                }
            }
        } else {
            let known = self.session.as_ref().map(|s| s.tabs.iter().map(|t| t.id).collect()).unwrap_or_default();
            self.run.slots.remove(&id);
            let name = c.name.clone();
            self.run.pending.push(Pending { config: id, name, line, tab: None, known, at: Instant::now() + Duration::from_secs(10), stopping: None });
            self.send(ClientMsg::NewTab { cwd: Some(c.cwd.clone()) });
        }
        self.toast(format!("{what}: {}", c.name));
    }

    /// ■: interrupt what the selected configuration runs (its tab, and the
    /// terminals of its dependencies and compound).
    pub(super) fn run_stop(&mut self) {
        let id = self.run.config.clone().unwrap_or_default();
        self.run_stop_config(&id);
    }

    /// ■ for configuration `id` (the selected one, or the debug session shown).
    pub(super) fn run_stop_config(&mut self, id: &str) {
        let id = id.to_string();
        let debugging = self.debug.debugging(&id);
        self.debug_stop_config(&id);
        let deps = self.deps_stop(Some(&id));
        self.run.pending.retain(|p| p.config != id);
        match self.run_tab_of(&id) {
            Some(tab) => {
                // Ctrl-C lets the program shut down cleanly (docker compose
                // removes its container); the tab closes when it has exited.
                self.send(ClientMsg::Input { tab, data: b"\x03".to_vec() });
                self.run.closing.retain(|(t, _)| *t != tab);
                self.run.closing.push((tab, Instant::now() + STOP_GRACE));
            }
            None if debugging || deps => {}
            None => self.toast("nothing is running"),
        }
    }

    /// A new tab showed up: if a run asked for one, it is that run's tab.
    pub(super) fn run_session_update(&mut self) {
        self.deps_session_update();
        let Some(s) = &self.session else { return };
        let mut claimed: Vec<TabId> = self.run.slots.values().map(|x| x.tab).collect();
        claimed.extend(self.run.pending.iter().filter_map(|p| p.tab));
        claimed.extend(self.deps.running.iter().map(|d| d.tab));
        let mut named = Vec::new();
        for p in self.run.pending.iter_mut().filter(|p| p.tab.is_none()) {
            if let Some(t) = s.tabs.iter().map(|t| t.id).find(|t| !p.known.contains(t) && !claimed.contains(t)) {
                claimed.push(t);
                p.tab = Some(t);
                p.at = Instant::now() + NEW_TAB_DELAY;
                self.run.slots.insert(p.config.clone(), Slot { tab: t, typed: None });
                named.push((t, p.name.clone()));
            }
        }
        for (tab, name) in named {
            self.send(ClientMsg::SetTabName { tab, name: Some(name) });
        }
    }

    /// Type the waiting commands when their time comes. Returns when to look again.
    pub(super) fn run_tick(&mut self) -> Option<Instant> {
        let mut next = match (self.run_close_tick(), self.deps_tick()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let now = Instant::now();
        let mut typed = false;
        for p in std::mem::take(&mut self.run.pending) {
            if now < p.at {
                next = Some(next.map_or(p.at, |n| n.min(p.at)));
                self.run.pending.push(p);
                continue;
            }
            // Asked for a new tab that never showed up: give up.
            let Some(tab) = p.tab else { continue };
            // Typed while the old program still runs, the line would go to it.
            if p.stopping.is_some_and(|d| now < d) && self.tab_running(tab) {
                let again = now + Duration::from_millis(100);
                next = Some(next.map_or(again, |n| n.min(again)));
                self.run.pending.push(p);
                continue;
            }
            if !p.line.is_empty() {
                self.send(ClientMsg::Input { tab, data: format!("{}\r", p.line).into_bytes() });
            }
            if let Some(s) = self.run.slots.get_mut(&p.config) {
                s.typed = (!p.line.is_empty()).then_some(p.line);
            }
            typed = true;
        }
        if typed {
            self.redraw();
        }
        next
    }

    /// Close the stopped run tabs once nothing runs in them any more.
    fn run_close_tick(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut next = None;
        for (tab, deadline) in std::mem::take(&mut self.run.closing) {
            let open = self.session.as_ref().is_some_and(|s| s.tabs.iter().any(|t| t.id == tab && !t.exited));
            if !open || !self.is_run_tab(tab) {
                continue;
            }
            if self.tab_running(tab) && now < deadline {
                self.run.closing.push((tab, deadline));
                next = Some(now + Duration::from_millis(100));
                continue;
            }
            self.run.slots.retain(|_, s| s.tab != tab);
            self.send(ClientMsg::CloseTab { tab });
            self.redraw();
        }
        next
    }

    // ------------------------------------------------------------ agents

    /// Requests from coding agents (`wicterm mcp`'s run_* tools). `p["cwd"]`
    /// is the agent's folder: its project must be the one the window is on.
    pub(super) fn agent_run(&mut self, method: &str, p: &serde_json::Value) -> Result<serde_json::Value, String> {
        use serde_json::json;
        let want = p["cwd"].as_str().and_then(|c| super::project::root_of(Path::new(c)));
        let Some(root) = self.project.clone() else {
            return Err("the wicterm window is not on a project: switch to a terminal tab inside one".into());
        };
        if let Some(w) = want.filter(|w| *w != root) {
            return Err(format!(
                "the wicterm window is on project {}, not {}: switch to a terminal tab of {} first",
                root.display(),
                w.display(),
                w.display()
            ));
        }
        self.run_refresh(true);
        if let Some(e) = toml_error(&root) {
            return Err(format!(".wicterm/run.toml can't be read, {e}"));
        }
        let find = |this: &Self| -> Result<RunConfig, String> {
            let name = p["name"].as_str().unwrap_or("").trim();
            if name.is_empty() {
                return Err("name is required (see run_list)".into());
            }
            let cs = &this.run.configs;
            cs.iter()
                .find(|c| c.name == name)
                .or_else(|| cs.iter().find(|c| c.name.eq_ignore_ascii_case(name)))
                .or_else(|| cs.iter().find(|c| c.id == name))
                .cloned()
                .ok_or_else(|| {
                    let names: Vec<&str> = cs.iter().map(|c| c.name.as_str()).collect();
                    format!("no configuration \"{name}\"; there are: {}", names.join(", "))
                })
        };
        let state = |this: &Self, c: &RunConfig| {
            let tab = this.run_tab_of(&c.id);
            json!({"tab": tab, "running": tab.is_some_and(|t| this.tab_running(t))})
        };
        match method {
            "run_list" => {
                let configs: Vec<serde_json::Value> = self
                    .run
                    .configs
                    .iter()
                    .filter(|c| c.id != "current")
                    .map(|c| {
                        let mut v = json!({
                            "name": c.name,
                            "command": c.command,
                            "detail": c.detail,
                            "cwd": c.cwd,
                            "environment": c.environment.clone().or_else(|| c.python.then(|| self.run.env.clone()).flatten()),
                            "selected": self.run.config.as_deref() == Some(c.id.as_str()),
                        });
                        for (k, x) in [("depends_on", &c.depends_on), ("compound", &c.compound), ("env_file", &c.env_file)] {
                            if !x.is_empty() {
                                v[k] = json!(x);
                            }
                        }
                        if let serde_json::Value::Object(st) = state(self, c) {
                            v.as_object_mut().unwrap().extend(st);
                        }
                        v
                    })
                    .collect();
                let envs: Vec<&str> = self.run.envs.iter().map(|e| e.name.as_str()).collect();
                Ok(json!({
                    "project": root,
                    "environment": self.run.env,
                    "environments": envs,
                    "configurations": configs,
                    "debugging": self.debug_active(),
                }))
            }
            "run_start" => {
                let c = find(self)?;
                self.run_select(&c.id);
                let debug = p["debug"].as_bool().unwrap_or(false);
                if debug {
                    if super::debug::debug_command(&c.command, "x:0").is_none() {
                        return Err(format!("can't debug \"{}\": only Python commands (python …, uvicorn, flask, pytest)", c.name));
                    }
                    self.debug_start();
                } else {
                    self.run_start();
                }
                let mut msg = format!("{} \"{}\"", if debug { "debugging" } else { "started" }, c.name);
                if !c.depends_on.is_empty() {
                    msg.push_str(&format!(" after its dependencies ({})", c.depends_on.join(", ")));
                }
                if !c.compound.is_empty() {
                    msg.push_str(&format!(" with {}", c.compound.join(", ")));
                }
                msg.push_str(match self.run_tab_of(&c.id) {
                    Some(_) => ". Read its output with run_output.",
                    None => ". Its tab opens in a moment: read its output with run_output.",
                });
                Ok(json!(msg))
            }
            "run_stop" => {
                let c = find(self)?;
                let running = self.run_tab_of(&c.id).is_some_and(|t| self.tab_running(t));
                self.run_select(&c.id);
                self.run_stop();
                Ok(json!(match (running, c.depends_on.is_empty() && c.compound.is_empty()) {
                    (true, true) => format!("stopping \"{}\" (Ctrl-C)", c.name),
                    (_, false) => format!("stopping \"{}\" and what it started with it, if running", c.name),
                    (false, true) => format!("\"{}\" was not running", c.name),
                }))
            }
            "run_tab" => {
                let c = find(self)?;
                Ok(state(self, &c))
            }
            "run_tests_results" => {
                let tab = match p["name"].as_str().filter(|n| !n.trim().is_empty()) {
                    Some(_) => Some(find(self)?).and_then(|c| self.run_tab_of(&c.id)),
                    None => None,
                };
                self.agent_tests(tab)
            }
            other => Err(format!("unknown request {other}")),
        }
    }

    /// Open the configuration / environment menu under the selector.
    pub(super) fn run_menu(&mut self) {
        self.run_refresh(true);
        // Nothing to choose from: straight to the dialog ("Add Configuration…").
        if self.run.configs.is_empty() {
            self.run_dialog_open();
            return;
        }
        let mut items: Vec<(String, MenuAction)> = Vec::new();
        let check = |on: bool| if on { "✓ " } else { "   " };
        items.push(("CONFIGURATION".into(), MenuAction::Header));
        if self.run.configs.is_empty() {
            items.push(("   (nothing found)".into(), MenuAction::Header));
        }
        for (i, c) in self.run.configs.iter().enumerate().take(60) {
            let on = self.run.config.as_deref() == Some(c.id.as_str());
            let detail = c.detail.clone();
            items.push((format!("{}{}\t{detail}", check(on), c.name), MenuAction::Run(Pick::Config(i as u16))));
        }
        items.push(("PYTHON ENVIRONMENT".into(), MenuAction::Header));
        for (i, e) in self.run.envs.iter().enumerate() {
            let on = self.run.env.as_deref() == Some(e.name.as_str());
            items.push((format!("{}{}\t{}", check(on), e.name, e.detail), MenuAction::Run(Pick::Env(i as u16))));
        }
        if matches!(self.run_env().map(|e| &e.setup), Some(Setup::Docker(_))) {
            items.push(("   Restart Language Server\tin the container".into(), MenuAction::Run(Pick::LspRestart)));
        }
        items.push(("".into(), MenuAction::Header));
        items.push(("   Edit Configurations…".into(), MenuAction::Run(Pick::Edit)));
        let (x, y) = match self.run.button {
            Some(b) => (b.x, b.y + b.h + 4.0),
            None => {
                let w = self.r.as_ref().map(|r| r.width as f32).unwrap_or(800.0);
                (w / 3.0, self.titlebar_h * 2.0)
            }
        };
        self.menu = Some(ContextMenu::new(x, y, items));
        self.redraw();
    }

    pub(super) fn run_pick(&mut self, pick: Pick) {
        match pick {
            Pick::Config(i) => {
                if let Some(c) = self.run.configs.get(i as usize) {
                    self.run.config = Some(c.id.clone());
                    self.run.want.0 = Some(c.id.clone());
                }
                self.run_save_selection();
            }
            Pick::Env(i) => {
                if let Some(e) = self.run.envs.get(i as usize) {
                    self.run.env = Some(e.name.clone());
                    self.run.want.1 = Some(e.name.clone());
                }
                self.run_save_selection();
            }
            Pick::Edit => self.run_dialog_open(),
            Pick::DlgAdd(_) | Pick::DlgEnv(_) | Pick::DlgAddDocker(_) | Pick::DlgFile(_) | Pick::DlgDep(_) => {
                self.run_dialog_pick(pick)
            }
            Pick::LspRestart => {
                if let Some(root) = self.run.root.clone() {
                    // Library files copied out of the container may be stale.
                    if let Some(Setup::Docker(t)) = self.run_env().map(|e| e.setup.clone()) {
                        let _ = std::fs::remove_dir_all(super::docker::cache_dir(&t).join("files"));
                    }
                    self.lsp.restart("python", &root);
                    self.run_reopen_python(&root);
                    self.toast("Python language server restarted");
                }
            }
        }
        self.run_apply_python();
        self.redraw();
    }

    /// Open .wicterm/run.toml, writing a starting one if there is none.
    pub(super) fn run_edit(&mut self) {
        self.run_refresh(false);
        let Some(root) = self.run.root.clone().or_else(|| self.project_candidate()) else {
            self.toast("cd to the project's folder first: the home folder can't be a project");
            return;
        };
        // Writing run.toml makes the folder a project.
        if self.project.is_none() {
            let _ = super::project::create(&root);
        }
        let path = root.join(".wicterm/run.toml");
        if !path.exists() {
            let mut t = String::from(
                "# Run configurations for this project (wicterm).\n\
                 # They show first in the run menu of the title bar; ▶ runs the selected one\n\
                 # in a terminal tab of its own.\n\
                 #\n\
                 # environment = \".venv\"   # default Python environment (name as in the menu)\n\
                 #\n\
                 # [[run]]\n\
                 # name = \"API\"\n\
                 # command = \"uvicorn app.main:app --reload --port 8000\"\n\
                 # cwd = \"backend\"          # relative to the project root\n\
                 # env = { DEBUG = \"1\" }\n\
                 # python = true            # run inside the selected Python environment\n\
                 #\n\
                 # Docker environments: compose files and Dockerfiles in any folder are found;\n\
                 # list them here when they aren't (other names, contexts, services…).\n\
                 # detect_docker = true      # also look for them in the project\n\
                 #\n\
                 # [[docker]]\n\
                 # file = \"backend/compose.yaml\"   # a compose file or a Dockerfile\n\
                 # services = [\"api\"]              # compose: only these services\n\
                 # workdir = \"/code\"               # where the folder is mounted in the container\n\
                 # context = \".\"                   # Dockerfile: build context (default: its folder)\n\
                 # name = \"API\"                    # name in the environment menu\n",
            );
            let found: Vec<&RunConfig> = self.run.configs.iter().filter(|c| c.id != "current").take(8).collect();
            if !found.is_empty() {
                t.push_str("\n# Found in the project:\n");
                for c in found {
                    let cwd = rel(&root, &c.cwd);
                    t.push_str(&format!("#\n# [[run]]\n# name = {:?}\n# command = {:?}\n", c.name, c.command));
                    if !cwd.is_empty() {
                        t.push_str(&format!("# cwd = {cwd:?}\n"));
                    }
                }
            }
            let _ = std::fs::create_dir_all(root.join(".wicterm"));
            if let Err(e) = std::fs::write(&path, t) {
                self.toast(format!("{}: {e}", path.display()));
                return;
            }
        }
        if self.project.is_none() {
            self.project_update();
        }
        if self.open_file(&path) {
            self.focus_editor = true;
        }
        self.run.scanned = None;
    }

    /// Title bar (theme "wicterm"): [config ▾] [▶] [■], right-aligned at `right`.
    /// Returns the x where they start.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_run_bar(
        &mut self,
        r: &mut Renderer,
        l: &Layout,
        right: f32,
        py: f32,
        pill_h: f32,
        hits: &mut Vec<(Rect, Hit)>,
    ) -> f32 {
        // Cheap unless the project changed: keeps Current File in step.
        self.run_refresh(false);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (fg, muted) = (th.sb_fg, th.sb_muted);
        let (green, red) = (th.ansi[2], th.ansi[1]);
        let s = l.scale;
        let (mx, my) = self.mouse;
        let gap = (4.0 * s).round();
        let radius = (7.0 * s).round();
        let ty = py + ((pill_h - ch) / 2.0).round();
        let hover_bg = with_alpha(fg, 0.07);
        let ic = self.icons(r);
        let icon_w = if ic.nerd() { cw * 1.5 } else { cw };
        let sel = self.run.config.clone().unwrap_or_default();
        let running = self.run_running() || self.deps_active(&sel);
        let has = self.run_selected().is_some();

        // ■ stop (red while something runs).
        let stop = Rect { x: right - pill_h, y: py, w: pill_h, h: pill_h };
        let over = stop.contains(mx, my);
        if over && running {
            r.rrect(stop.x, stop.y, stop.w, stop.h, radius, hover_bg);
        }
        let glyph = ic.stop();
        let color = if running { red } else { with_alpha(muted, 0.4) };
        r.text(stop.x + (stop.w - icon_w) / 2.0, ty, glyph, color, false, 1);
        hits.push((stop, Hit::Action("run_stop")));

        // Debug (the bug).
        let dbg = Rect { x: stop.x - gap - pill_h, ..stop };
        let over = dbg.contains(mx, my);
        let debugging = self.debug_active();
        if over || debugging {
            r.rrect(dbg.x, dbg.y, dbg.w, dbg.h, radius, if debugging { with_alpha(green, 0.16) } else { hover_bg });
        }
        let glyph = ic.panel_debug();
        let python = self.run_selected().is_some_and(|c| super::debug::debug_command(&c.command, "x:0").is_some());
        r.text(dbg.x + (dbg.w - icon_w) / 2.0, ty, glyph, if python { green } else { with_alpha(muted, 0.5) }, false, 1);
        hits.push((dbg, Hit::Action("debug")));

        // ▶ run (↻ rerun while running).
        let run = Rect { x: dbg.x - gap - pill_h, ..stop };
        let over = run.contains(mx, my);
        if over {
            r.rrect(run.x, run.y, run.w, run.h, radius, hover_bg);
        }
        let glyph = if running { ic.rerun() } else { ic.play() };
        r.text(run.x + (run.w - icon_w) / 2.0, ty, glyph, if has { green } else { with_alpha(muted, 0.5) }, false, 1);
        hits.push((run, Hit::Action("run")));

        // Configuration selector.
        let (label, kind) = match self.run_selected() {
            Some(c) => (c.name.clone(), Some(c.kind)),
            None => ("Add Configuration…".to_string(), None),
        };
        let n = label.chars().map(char_width).sum::<usize>().clamp(4, 20);
        let w = ((n as f32 + if kind.is_some() { 6.0 } else { 4.0 }) * cw).round();
        let sel = Rect { x: run.x - gap - w, y: py, w, h: pill_h };
        let over = sel.contains(mx, my);
        r.rrect(sel.x, sel.y, sel.w, sel.h, radius, if over { hover_bg } else { with_alpha(fg, 0.045) });
        let mut tx = sel.x + cw;
        if let Some(k) = kind {
            let (g, gc) = ic.file(k.icon_name());
            r.text(tx, ty, g, gc.map(parse_color).unwrap_or(muted), false, 1);
            tx += cw * 2.2;
        }
        let room = ((sel.x + sel.w - tx) / cw - 2.0).max(1.0) as usize;
        r.text(tx, ty, &label, if over || kind.is_some() { fg } else { muted }, false, room);
        r.text(sel.x + sel.w - cw * 1.6, ty, "▾", muted, false, 1);
        hits.push((sel, Hit::Action("run_menu")));
        self.run.button = Some(sel);
        sel.x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_files_and_expansion() {
        let text = "# comment\nexport A=1\nB=\"two ${A}\"\nC='raw $A'\nD=x # note\nE=${MISSING:-def}\nbad line\n";
        let v = parse_env_file(text, &[]);
        let get = |k: &str| v.iter().find(|(x, _)| x == k).map(|(_, y)| y.as_str());
        assert_eq!((get("A"), get("B"), get("C"), get("D"), get("E")), (Some("1"), Some("two 1"), Some("raw $A"), Some("x"), Some("def")));

        // The env.sh of a cookiecutter-django project, as env_file + env.
        let root = std::env::temp_dir().join(format!("wicterm-envfile-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".envs/.local")).unwrap();
        std::fs::create_dir_all(root.join(".wicterm")).unwrap();
        std::fs::write(root.join(".envs/.local/.postgres"), "POSTGRES_HOST=postgres\nPOSTGRES_PORT=5432\nPOSTGRES_DB=backend\nPOSTGRES_USER=u\nPOSTGRES_PASSWORD=p\n").unwrap();
        std::fs::write(
            root.join(".wicterm/run.toml"),
            "[[run]]\nname = \"backend\"\ncommand = \"python manage.py runserver\"\nenv_file = [\".envs/.local/.postgres\", \".envs/.local/.missing\"]\n\
             [run.env]\nDATABASE_URL = \"postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@${POSTGRES_HOST}:${POSTGRES_PORT}/${POSTGRES_DB}\"\n\
             POSTGRES_HOST = \"host.docker.internal\"\nCELERY_BROKER_URL = \"$REDIS_URL\"\nREDIS_URL = \"redis://host.docker.internal:6379/0\"\n",
        )
        .unwrap();
        let (_, configs) = load_user(&root);
        let env = full_env(&configs[0]);
        let get = |k: &str| env.iter().find(|(x, _)| x == k).map(|(_, y)| y.clone());
        assert_eq!(get("DATABASE_URL").as_deref(), Some("postgres://u:p@host.docker.internal:5432/backend"));
        assert_eq!(get("POSTGRES_HOST").as_deref(), Some("host.docker.internal"));
        assert_eq!(get("CELERY_BROKER_URL").as_deref(), Some("redis://host.docker.internal:6379/0"));
        assert_eq!(env.iter().filter(|(k, _)| k == "POSTGRES_HOST").count(), 1);
        // The line shows the file, not the passwords.
        let line = command_line(&configs[0], None);
        assert!(line.contains("set -a && . ") && !line.contains("POSTGRES_PASSWORD"), "{line}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dependencies_example_loads() {
        let root = std::env::temp_dir().join(format!("wicterm-deps-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".wicterm")).unwrap();
        let example = "[[run]]\nname = \"Postgres\"\ncommand = \"docker compose up postgres\"\npython = false   # not Python\nready = \"port:5432\"\n\n[[run]]\nname = \"Django\"\ncommand = \"python manage.py runserver\"\nenvironment = \"Docker: django (docker/local.yml)\"\ndepends_on = [\"Postgres\", \"Redis\"]\n";
        std::fs::write(root.join(".wicterm/run.toml"), format!("detect_configurations = false\n{example}")).unwrap();
        let (_, configs) = load_user(&root);
        assert_eq!(configs.len(), 2, "{configs:?}");
        assert_eq!(configs[1].depends_on, vec!["Postgres".to_string(), "Redis".to_string()]);
        assert!(hide_detected(&root) && toml_error(&root).is_none());
        // Pasted with the Markdown fence: an error naming the line.
        std::fs::write(root.join(".wicterm/run.toml"), format!("```toml\n{example}```\n")).unwrap();
        assert!(toml_error(&root).is_some_and(|e| e.starts_with("line 1:")), "{:?}", toml_error(&root));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_fastapi_and_venv() {
        let root = std::env::temp_dir().join(format!("wicterm-run-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("backend/app")).unwrap();
        std::fs::create_dir_all(root.join(".venv/bin")).unwrap();
        std::fs::write(root.join(".venv/pyvenv.cfg"), "home = /usr/bin\nversion = 3.12.4\n").unwrap();
        std::fs::write(root.join(".venv/bin/activate"), "").unwrap();
        std::fs::write(root.join("backend/app/__init__.py"), "").unwrap();
        std::fs::write(root.join("backend/app/main.py"), "from fastapi import FastAPI\n\napp: FastAPI = FastAPI(title='x')\n").unwrap();
        std::fs::write(root.join("tool.py"), "def main(): pass\nif __name__ == \"__main__\":\n    main()\n").unwrap();
        let (_, _, envs, _) = detect(&root, false, true);
        let configs = scan_python(&root, false, &super::super::project::Exclude::default());
        let api = configs.iter().find(|c| c.detail.starts_with("FastAPI")).expect("fastapi found");
        assert_eq!(api.name, "app");
        assert_eq!(api.command, "python -m uvicorn app.main:app --reload");
        assert_eq!(api.cwd, root.join("backend"));
        assert!(configs.iter().any(|c| c.name == "tool.py"));
        let venv = envs.iter().find(|e| e.name == ".venv").expect("venv found");
        assert_eq!(venv.detail, "Python 3.12.4");
        let line = command_line(api, Some(venv));
        assert!(line.contains("&& source ") && line.ends_with("&& python -m uvicorn app.main:app --reload"), "{line}");
        let uv = PyEnv { name: "uv".into(), detail: String::new(), setup: Setup::Prefix("uv run".into()), python: None };
        assert!(command_line(api, Some(&uv)).ends_with("&& uv run python -m uvicorn app.main:app --reload"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fastapi_factory() {
        let f = "from fastapi import FastAPI\n\ndef create_app(settings: S | None = None) -> FastAPI:\n    app = FastAPI(title='x')\n    return app\n";
        assert_eq!(web_apps(f), vec![("create_app".to_string(), "FastAPI", true)]);
        let g = format!("{f}\napp = create_app()\n");
        assert_eq!(web_apps(&g), vec![("app".to_string(), "FastAPI", false)]);
        assert_eq!(web_apps("app = FastAPI()\n"), vec![("app".to_string(), "FastAPI", false)]);
    }
}
