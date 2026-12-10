//! "Run/Debug Configurations" dialog, IntelliJ style: the project's own run
//! configurations on the left (+ adds an empty one or a copy of a detected
//! one, − removes), the selected one's fields on the right; below them the
//! project's Docker environments (`[[docker]]`: a compose file or Dockerfile
//! anywhere, its services, container folder and build context) and whether
//! to look for more. OK / Apply write them to `.wicterm/run.toml`.

use super::docker::Spec;
use super::run::{self, Pick, PyEnv, RunConfig, Setup};
use super::*;
use std::path::{Path, PathBuf};

/// Text fields of a configuration, in Tab order.
const FIELDS: [&str; 7] = ["Name", "Command", "Working directory", "Environment variables", "Depends on", "Ready when", "Run together"];
/// Fields holding configuration names, with a ▾ to tick them.
const F_DEPS: usize = 4;
const F_COMPOUND: usize = 6;
/// Text fields of a Docker environment, in Tab order.
const DFIELDS: [&str; 5] = ["Name", "File", "Services", "Container folder", "Build context"];
const DHINTS: [&str; 5] = [
    "default: Docker: <service> (<folder>)",
    "compose.yaml or Dockerfile, relative to the project",
    "compose: api, worker (empty = those using Python)",
    "default: compose volume / WORKDIR / /app",
    "Dockerfile: default its own folder",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DlgHit {
    Item(usize),
    /// A Docker environment in the list.
    DockerItem(usize),
    Field(u8),
    /// The ▾ of the Docker File field: the project's Docker files.
    FileMenu,
    /// The ▾ of the Depends on field: the other configurations, to tick.
    /// The ▾ of a field of configuration names (F_DEPS, F_COMPOUND).
    DepsMenu(u8),
    /// "Detected configurations in the run menu".
    DetectConfigs,
    /// "Detect Docker files in the project".
    Detect,
    Add,
    Remove,
    PyEnv,
    Ok,
    Apply,
    Cancel,
    OpenToml,
    /// A click on the dialog that does nothing (keeps it from closing).
    Inside,
}

pub struct Entry {
    fields: [TextField; 7],
    /// Run inside a Python environment.
    python: bool,
    /// That environment (None = the project's).
    environment: Option<String>,
    /// env_file as in run.toml (not edited here, kept on save).
    env_file: Vec<String>,
}

impl Entry {
    fn text(&self, i: usize) -> String {
        self.fields[i].text().trim().to_string()
    }
}

/// A Docker environment of run.toml being edited.
pub struct DockerEntry {
    fields: [TextField; 5],
}

impl DockerEntry {
    fn text(&self, i: usize) -> String {
        self.fields[i].text().trim().to_string()
    }

    fn from_spec(s: &Spec) -> Self {
        DockerEntry {
            fields: [
                TextField::new(s.name.as_deref().unwrap_or("")),
                TextField::new(&s.file),
                TextField::new(&s.services.join(", ")),
                TextField::new(s.workdir.as_deref().unwrap_or("")),
                TextField::new(s.context.as_deref().unwrap_or("")),
            ],
        }
    }

    fn spec(&self) -> Spec {
        let opt = |i: usize| Some(self.text(i)).filter(|t| !t.is_empty());
        Spec {
            file: self.text(1),
            services: self.text(2).split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
            workdir: opt(3),
            context: opt(4),
            name: opt(0),
        }
    }
}

pub struct Dialog {
    root: PathBuf,
    entries: Vec<Entry>,
    /// Selected configuration (at most one of `sel` and `dsel` is set).
    sel: Option<usize>,
    docker: Vec<DockerEntry>,
    /// Selected Docker environment.
    dsel: Option<usize>,
    detect_docker: bool,
    /// Offer the detected configurations in the run menu (run.toml's
    /// `detect_configurations`).
    detect_configs: bool,
    /// What the Depends on / Run together menu offers, in its order, and
    /// which of the two fields it fills.
    dep_names: Vec<String>,
    dep_field: usize,
    /// Docker environments found in the project, offered by "+": (name, detail, entry).
    docker_templates: Vec<(String, String, Spec)>,
    /// The project's compose files and Dockerfiles (relative), for the File field.
    docker_files: Vec<String>,
    /// Field with the caret (None: no field).
    focus: Option<u8>,
    /// Detected configurations, offered by "+".
    pub(super) templates: Vec<RunConfig>,
    envs: Vec<PyEnv>,
    /// Project default environment written in run.toml.
    default_env: Option<String>,
    error: Option<String>,
}

/// run.toml with the dialog's environment and configurations, keeping
/// everything else written there by hand ([[docker]], detect_docker…).
fn merged_toml(path: &Path, doc: &OutToml) -> Result<String, String> {
    // A file that can't be read is never written over: what it says would be lost.
    let mut table: toml::Table = match std::fs::read_to_string(path) {
        Ok(t) => t.parse().map_err(|e: toml::de::Error| format!("run.toml can't be read ({}): fix it first", e.message().trim()))?,
        Err(_) => toml::Table::new(),
    };
    for k in ["environment", "run", "docker", "detect_docker", "detect_configurations"] {
        table.remove(k);
    }
    let ours: toml::Table = toml::Table::try_from(doc).map_err(|e| e.to_string())?;
    table.extend(ours);
    toml::to_string(&table).map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
struct OutToml {
    #[serde(skip_serializing_if = "Option::is_none")]
    environment: Option<String>,
    /// Written only when off (on is the default).
    #[serde(skip_serializing_if = "Option::is_none")]
    detect_docker: Option<bool>,
    /// Written only when off (on is the default).
    #[serde(skip_serializing_if = "Option::is_none")]
    detect_configurations: Option<bool>,
    run: Vec<OutConfig>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    docker: Vec<OutDocker>,
}

#[derive(serde::Serialize)]
struct OutDocker {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    file: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    services: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workdir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<String>,
}

impl From<Spec> for OutDocker {
    fn from(s: Spec) -> Self {
        OutDocker { name: s.name, file: s.file, services: s.services, workdir: s.workdir, context: s.context }
    }
}

#[derive(serde::Serialize)]
struct OutConfig {
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    python: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    env_file: Vec<String>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    env: std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    depends_on: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ready: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    compound: Vec<String>,
}

/// "A=1; B=two words" → pairs (also accepts newlines or spaces between simple pairs).
/// "DB, Redis" → names.
fn dep_list(s: &str) -> Vec<String> {
    s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

fn parse_env(s: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for part in s.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let Some((k, v)) = part.split_once('=') else { return Err(format!("“{part}” is not KEY=value")) };
        let k = k.trim();
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("“{k}” is not a valid variable name"));
        }
        out.push((k.to_string(), v.trim().to_string()));
    }
    Ok(out)
}

fn format_env(env: &[(String, String)]) -> String {
    env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")
}

fn rel_dir(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).map(|r| r.display().to_string()).unwrap_or_else(|_| p.display().to_string())
}

fn entry_from(root: &Path, c: &RunConfig) -> Entry {
    Entry {
        fields: [
            TextField::new(&c.name),
            TextField::new(&c.command),
            TextField::new(&rel_dir(root, &c.cwd)),
            TextField::new(&format_env(&c.env)),
            TextField::new(&c.depends_on.join(", ")),
            TextField::new(c.ready.as_deref().unwrap_or("")),
            TextField::new(&c.compound.join(", ")),
        ],
        python: c.python,
        environment: c.environment.clone(),
        env_file: c.env_file.iter().map(|f| rel_dir(root, Path::new(f))).collect(),
    }
}

impl App {
    /// Open the dialog with the project's own configurations.
    pub(super) fn run_dialog_open(&mut self) {
        self.run_refresh(true);
        // Outside a project: saving a configuration makes the terminal's folder one.
        let Some(root) = self.run.root.clone().or_else(|| self.project_candidate()) else {
            self.toast("cd to the project's folder first: the home folder can't be a project");
            return;
        };
        // Opening it on a file it can't read would show nothing, and OK would
        // write that over the file: open the file instead, to fix it.
        if let Some(err) = run::toml_error(&root) {
            self.toast(format!(".wicterm/run.toml can't be read, {err}: fix it here and open the dialog again"));
            self.open_file(&root.join(".wicterm/run.toml"));
            return;
        }
        let (default_env, user) = run::load_user(&root);
        let mut entries: Vec<Entry> = user.iter().map(|c| entry_from(&root, c)).collect();
        let templates = self.run_detected();
        // Selected config is a detected one: offer it ready to edit, like IntelliJ's
        // "Save configuration" of a temporary one.
        let mut sel = (!entries.is_empty()).then_some(0);
        if let Some(id) = &self.run.config {
            if let Some(k) = user.iter().position(|c| &c.id == id) {
                sel = Some(k);
            } else if entries.is_empty() {
                if let Some(c) = templates.iter().find(|c| &c.id == id) {
                    entries.push(entry_from(&root, c));
                    sel = Some(0);
                }
            }
        }
        let (specs, detect_docker) = run::docker_settings(&root);
        let detect_configs = !run::detected_hidden(&root);
        let docker_templates = self
            .run
            .envs
            .iter()
            .filter_map(|e| match &e.setup {
                Setup::Docker(t) => Some((e.name.clone(), e.detail.clone(), super::docker::spec_of(&root, t))),
                _ => None,
            })
            .collect();
        let (composes, dockerfiles) = super::docker::find_files(&root);
        let docker_files =
            composes.iter().chain(&dockerfiles).filter_map(|p| p.strip_prefix(&root).ok()).map(|p| p.display().to_string()).collect();
        self.run_dialog = Some(rundialog::Dialog {
            root,
            entries,
            sel,
            docker: specs.iter().map(DockerEntry::from_spec).collect(),
            dsel: None,
            detect_docker,
            detect_configs,
            dep_names: Vec::new(),
            dep_field: F_DEPS,
            docker_templates,
            docker_files,
            focus: sel.map(|_| 0),
            templates,
            envs: self.run.envs.clone(),
            default_env,
            error: None,
        });
        self.menu = None;
        self.redraw();
    }

    /// The dialog's field with the caret.
    pub(super) fn run_dialog_field(&mut self) -> Option<&mut TextField> {
        let d = self.run_dialog.as_mut()?;
        let f = d.focus? as usize;
        if let Some(k) = d.dsel {
            return d.docker.get_mut(k)?.fields.get_mut(f);
        }
        let e = d.entries.get_mut(d.sel?)?;
        e.fields.get_mut(f)
    }

    pub(super) fn run_dialog_key(&mut self, ev: &winit::event::KeyEvent) {
        if self.menu.is_some() {
            if matches!(ev.logical_key, Key::Named(NamedKey::Escape)) {
                self.menu = None;
            }
            self.redraw();
            return;
        }
        let shift = self.mods.shift_key();
        let Some(d) = &mut self.run_dialog else { return };
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => self.run_dialog = None,
            Key::Named(NamedKey::Enter) => self.run_dialog_click(DlgHit::Ok),
            Key::Named(NamedKey::Tab) => {
                if d.sel.is_some() || d.dsel.is_some() {
                    let n = if d.dsel.is_some() { DFIELDS.len() } else { FIELDS.len() } as u8;
                    d.focus = Some(match (d.focus, shift) {
                        (None, false) => 0,
                        (None, true) => n - 1,
                        (Some(f), false) => (f + 1) % n,
                        (Some(f), true) => (f + n - 1) % n,
                    });
                }
            }
            Key::Named(k @ (NamedKey::ArrowUp | NamedKey::ArrowDown)) if d.focus.is_none() => {
                // One list: the configurations, then the Docker environments.
                let (runs, n) = (d.entries.len(), d.entries.len() + d.docker.len());
                if n > 0 {
                    let cur = d.sel.or(d.dsel.map(|k| runs + k)).unwrap_or(0);
                    let next = if *k == NamedKey::ArrowUp { cur.saturating_sub(1) } else { (cur + 1).min(n - 1) };
                    (d.sel, d.dsel) = if next < runs { (Some(next), None) } else { (None, Some(next - runs)) };
                }
            }
            _ => {}
        }
        self.redraw();
    }

    pub(super) fn run_dialog_click(&mut self, h: DlgHit) {
        let anchor = self.mouse;
        let Some(d) = &mut self.run_dialog else { return };
        d.error = None;
        match h {
            DlgHit::Item(i) => {
                d.sel = Some(i);
                d.dsel = None;
                d.focus = None;
            }
            DlgHit::DockerItem(i) => {
                d.dsel = Some(i);
                d.sel = None;
                d.focus = None;
            }
            DlgHit::Field(f) => d.focus = Some(f),
            DlgHit::Inside => d.focus = None,
            DlgHit::Detect => d.detect_docker = !d.detect_docker,
            DlgHit::DetectConfigs => d.detect_configs = !d.detect_configs,
            DlgHit::DepsMenu(field) => {
                let Some(i) = d.sel else { return };
                let field = field as usize;
                let me = d.entries[i].text(0);
                let ticked: Vec<String> = dep_list(&d.entries[i].text(field));
                let mut names: Vec<String> = d.entries.iter().map(|e| e.text(0)).filter(|n| !n.is_empty() && *n != me).collect();
                for t in &d.templates {
                    if !names.contains(&t.name) && t.name != me {
                        names.push(t.name.clone());
                    }
                }
                if names.is_empty() {
                    d.error = Some(if field == F_COMPOUND {
                        "add the configurations to run together first (+)".into()
                    } else {
                        "add the configurations it depends on first (+)".into()
                    });
                    return;
                }
                let items = names
                    .iter()
                    .enumerate()
                    .take(80)
                    .map(|(k, n)| {
                        let mark = if ticked.contains(n) { "☑" } else { "☐" };
                        (format!("{mark} {n}"), MenuAction::Run(Pick::DlgDep(k as u16)))
                    })
                    .collect();
                d.dep_names = names;
                d.dep_field = field;
                self.menu = Some(ContextMenu::new(anchor.0, anchor.1 + 4.0, items));
            }
            DlgHit::FileMenu => {
                if d.docker_files.is_empty() {
                    d.error = Some("no compose files or Dockerfiles found in the project".into());
                } else {
                    let items = d
                        .docker_files
                        .iter()
                        .enumerate()
                        .take(60)
                        .map(|(i, f)| (f.clone(), MenuAction::Run(Pick::DlgFile(i as u16))))
                        .collect();
                    self.menu = Some(ContextMenu::new(anchor.0, anchor.1 + 4.0, items));
                }
            }
            DlgHit::Remove => {
                if let Some(i) = d.sel {
                    d.entries.remove(i);
                    d.sel = if d.entries.is_empty() { None } else { Some(i.min(d.entries.len() - 1)) };
                    d.focus = None;
                } else if let Some(i) = d.dsel {
                    d.docker.remove(i);
                    d.dsel = if d.docker.is_empty() { None } else { Some(i.min(d.docker.len() - 1)) };
                    d.focus = None;
                }
            }
            DlgHit::Add => {
                let mut items: Vec<(String, MenuAction)> =
                    vec![("Empty configuration".into(), MenuAction::Run(Pick::DlgAdd(0)))];
                if !d.templates.is_empty() {
                    items.push(("FROM THE PROJECT".into(), MenuAction::Header));
                    for (i, t) in d.templates.iter().enumerate().take(40) {
                        items.push((format!("{}\t{}", t.name, t.detail), MenuAction::Run(Pick::DlgAdd(i as u16 + 1))));
                    }
                }
                items.push(("DOCKER".into(), MenuAction::Header));
                items.push(("Docker environment\tcompose file or Dockerfile".into(), MenuAction::Run(Pick::DlgAddDocker(0))));
                for (i, (name, detail, _)) in d.docker_templates.iter().enumerate().take(30) {
                    items.push((format!("{name}\t{detail}"), MenuAction::Run(Pick::DlgAddDocker(i as u16 + 1))));
                }
                self.menu = Some(ContextMenu::new(anchor.0, anchor.1 + 4.0, items));
            }
            DlgHit::PyEnv => {
                let Some(e) = d.sel.and_then(|i| d.entries.get(i)) else { return };
                let mark = |on: bool| if on { "✓ " } else { "   " };
                let mut items = vec![(
                    format!("{}Project default", mark(e.python && e.environment.is_none())),
                    MenuAction::Run(Pick::DlgEnv(0)),
                )];
                for (i, env) in d.envs.iter().enumerate() {
                    let on = e.python && e.environment.as_deref() == Some(env.name.as_str());
                    items.push((format!("{}{}\t{}", mark(on), env.name, env.detail), MenuAction::Run(Pick::DlgEnv(i as u16 + 1))));
                }
                items.push((format!("{}Don't use one\tplain shell", mark(!e.python)), MenuAction::Run(Pick::DlgEnv(u16::MAX))));
                self.menu = Some(ContextMenu::new(anchor.0, anchor.1 + 4.0, items));
            }
            DlgHit::Cancel => self.run_dialog = None,
            DlgHit::Ok => {
                if self.run_dialog_save() {
                    self.run_dialog = None;
                }
            }
            DlgHit::Apply => {
                self.run_dialog_save();
            }
            DlgHit::OpenToml => {
                if self.run_dialog_save() {
                    self.run_dialog = None;
                    self.run_edit();
                }
            }
        }
        self.redraw();
    }

    /// Choices from the menus the dialog opens ("+" and the environment).
    pub(super) fn run_dialog_pick(&mut self, pick: Pick) {
        let Some(d) = &mut self.run_dialog else { return };
        match pick {
            Pick::DlgAdd(0) => {
                let n = d.entries.len() + 1;
                d.dsel = None;
                d.entries.push(Entry {
                    fields: [
                        TextField::selected(&format!("Unnamed{}", if n > 1 { format!(" {n}") } else { String::new() })),
                        TextField::new(""),
                        TextField::new(""),
                        TextField::new(""),
                        TextField::new(""),
                        TextField::new(""),
                        TextField::new(""),
                    ],
                    python: true,
                    environment: None,
                    env_file: Vec::new(),
                });
                d.sel = Some(d.entries.len() - 1);
                d.focus = Some(0);
            }
            Pick::DlgAdd(i) => {
                if let Some(t) = d.templates.get(i as usize - 1) {
                    let e = entry_from(&d.root, t);
                    d.dsel = None;
                    d.entries.push(e);
                    d.sel = Some(d.entries.len() - 1);
                    d.focus = Some(0);
                }
            }
            Pick::DlgAddDocker(i) => {
                let spec = match i {
                    0 => Spec::default(),
                    i => match d.docker_templates.get(i as usize - 1) {
                        Some((_, _, s)) => s.clone(),
                        None => return,
                    },
                };
                d.docker.push(DockerEntry::from_spec(&spec));
                d.sel = None;
                d.dsel = Some(d.docker.len() - 1);
                d.focus = Some(if i == 0 { 1 } else { 0 });
            }
            Pick::DlgDep(k) => {
                let name = d.dep_names.get(k as usize).cloned();
                if let (Some(n), Some(e)) = (name, d.sel.and_then(|s| d.entries.get_mut(s))) {
                    let f = d.dep_field;
                    let mut deps = dep_list(&e.fields[f].text());
                    match deps.iter().position(|x| *x == n) {
                        Some(i) => {
                            deps.remove(i);
                        }
                        None => deps.push(n),
                    }
                    e.fields[f] = TextField::new(&deps.join(", "));
                }
            }
            Pick::DlgFile(i) => {
                let file = d.docker_files.get(i as usize).cloned();
                if let (Some(k), Some(f)) = (d.dsel, file) {
                    if let Some(e) = d.docker.get_mut(k) {
                        e.fields[1] = TextField::new(&f);
                    }
                }
            }
            Pick::DlgEnv(i) => {
                let envs = d.envs.clone();
                if let Some(e) = d.sel.and_then(|s| d.entries.get_mut(s)) {
                    match i {
                        0 => {
                            e.python = true;
                            e.environment = None;
                        }
                        u16::MAX => {
                            e.python = false;
                            e.environment = None;
                        }
                        i => {
                            e.python = true;
                            e.environment = envs.get(i as usize - 1).map(|x| x.name.clone());
                        }
                    }
                }
            }
            _ => {}
        }
        self.redraw();
    }

    /// Write the entries to run.toml. False (with the reason shown) if one is wrong.
    fn run_dialog_save(&mut self) -> bool {
        let Some(d) = &mut self.run_dialog else { return false };
        let mut out = Vec::new();
        let mut names = std::collections::HashSet::new();
        for (i, e) in d.entries.iter().enumerate() {
            let mut name = e.text(0);
            if name.is_empty() {
                name = "Unnamed".into();
            }
            let base = name.clone();
            let mut k = 2;
            while !names.insert(name.clone()) {
                name = format!("{base} ({k})");
                k += 1;
            }
            let command = e.text(1);
            let compound = dep_list(&e.text(F_COMPOUND));
            if command.is_empty() && compound.is_empty() {
                d.sel = Some(i);
                d.focus = Some(1);
                d.error = Some(format!("“{name}” has no command (or configurations to run together)"));
                return false;
            }
            let env = match parse_env(&e.text(3)) {
                Ok(v) => v,
                Err(msg) => {
                    d.sel = Some(i);
                    d.focus = Some(3);
                    d.error = Some(msg);
                    return false;
                }
            };
            let ready = e.text(5);
            if !ready.is_empty() && super::rundeps::parse_ready(&ready).is_none() {
                d.sel = Some(i);
                d.focus = Some(5);
                d.error = Some(format!("“{ready}”: write port:5432 or a time like 5s"));
                return false;
            }
            let cwd = e.text(2);
            out.push(OutConfig {
                name,
                command,
                cwd: (!cwd.is_empty() && cwd != ".").then_some(cwd),
                environment: e.environment.clone().filter(|_| e.python),
                python: (!e.python).then_some(false),
                env_file: e.env_file.clone(),
                env: env.into_iter().collect(),
                depends_on: dep_list(&e.text(F_DEPS)),
                compound,
                ready: (!ready.is_empty()).then_some(ready),
            });
        }
        // Dependencies name configurations: these or detected ones, and not in a cycle.
        let configs: Vec<(String, Vec<String>)> = out
            .iter()
            .map(|c| (c.name.clone(), c.depends_on.iter().chain(&c.compound).cloned().collect()))
            .chain(d.templates.iter().map(|t| (t.name.clone(), Vec::new())))
            .collect();
        for (i, c) in out.iter().enumerate() {
            if let Err(msg) = super::rundeps::dependency_order(&c.name, &configs) {
                d.sel = Some(i);
                d.focus = Some(if c.compound.is_empty() { F_DEPS } else { F_COMPOUND } as u8);
                d.error = Some(msg);
                return false;
            }
        }
        let mut docker = Vec::new();
        for (i, e) in d.docker.iter().enumerate() {
            let spec = e.spec();
            let problem = if spec.file.is_empty() {
                Some("a Docker environment has no file".to_string())
            } else if !d.root.join(&spec.file).is_file() {
                Some(format!("{} not found", spec.file))
            } else if spec.context.as_ref().is_some_and(|c| !d.root.join(c).is_dir()) {
                Some(format!("build context {} not found", spec.context.as_deref().unwrap_or("")))
            } else {
                None
            };
            if let Some(msg) = problem {
                (d.sel, d.dsel) = (None, Some(i));
                d.focus = Some(if spec.file.is_empty() || msg.ends_with("no file") || !d.root.join(&spec.file).is_file() { 1 } else { 4 });
                d.error = Some(msg);
                return false;
            }
            docker.push(OutDocker::from(spec));
        }
        let sel_name = d.sel.and_then(|i| out.get(i)).map(|c| c.name.clone());
        let doc = OutToml {
            environment: d.default_env.clone(),
            detect_docker: (!d.detect_docker).then_some(false),
            detect_configurations: (!d.detect_configs).then_some(false),
            run: out,
            docker,
        };
        let text = match merged_toml(&d.root.join(".wicterm/run.toml"), &doc) {
            Ok(t) => format!(
                "# Run configurations for this project (wicterm).\n\
                 # Edit them in Run › Edit Configurations… or here by hand.\n\n{t}"
            ),
            Err(e) => {
                d.error = Some(e.to_string());
                return false;
            }
        };
        let path = d.root.join(".wicterm/run.toml");
        let new_project = self.project.is_none();
        let root = d.root.clone();
        if new_project {
            let _ = super::project::create(&root);
        }
        let _ = std::fs::create_dir_all(root.join(".wicterm"));
        // The previous version, in case the dialog dropped something.
        if let Ok(old) = std::fs::read_to_string(&path)
            && old != text
        {
            let _ = std::fs::write(root.join(".wicterm/run.toml.bak"), old);
        }
        if let Err(e) = std::fs::write(&path, text) {
            if let Some(d) = &mut self.run_dialog {
                d.error = Some(format!("{}: {e}", path.display()));
            }
            return false;
        }
        if new_project {
            self.project_update();
        }
        self.run_refresh(true);
        if let Some(n) = sel_name {
            self.run_select(&format!("user:{n}"));
        }
        self.toast("run configurations saved");
        true
    }

    pub(super) fn draw_run_dialog(&mut self, r: &mut Renderer, l: &Layout) {
        let Some(d) = &self.run_dialog else { return };
        r.font(FontArea::Ui);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let s = l.scale;
        let (mx, my) = if self.menu.is_some() { (-1e6, -1e6) } else { self.mouse };
        let (fg, muted, accent, bg) = (th.sb_fg, th.sb_muted, th.accent, th.sb_bg);
        let (win_w, win_h) = (r.width as f32, r.height as f32);
        let mut hits: Vec<(Rect, Hit)> = Vec::new();

        // Dim everything behind; the dialog itself.
        r.rect(0.0, 0.0, win_w, win_h, [0.0, 0.0, 0.0, 0.35]);
        hits.push((Rect { x: 0.0, y: 0.0, w: win_w, h: win_h }, Hit::RunDlg(DlgHit::Inside)));
        let w = (cw * 104.0).min(win_w - 4.0 * cw).max(cw * 60.0);
        let row = (ch * 1.9).round();
        let h = (row * 17.0).min(win_h - l.top - 2.0 * ch).max(row * 9.0);
        let x = ((win_w - w) / 2.0).round();
        let y = (l.top + (win_h - l.top - h) / 3.0).round().max(l.top + ch);
        let radius = (10.0 * s).round();
        r.shadow(x, y + 3.0 * s, w, h, radius, 14.0 * s, [0.0, 0.0, 0.0, 0.55]);
        r.rrect(x, y, w, h, radius, mix(bg, fg, 0.2));
        r.rrect(x + s, y + s, w - 2.0 * s, h - 2.0 * s, radius - s, bg);
        let pad = cw * 1.2;
        r.text(x + pad, y + (row - ch) / 2.0, "Run Configurations", fg, true, 40);
        let top = y + row;
        r.rect(x + s, top, w - 2.0 * s, s.max(1.0), mix(bg, fg, 0.1));
        let foot = y + h - row * 1.4;
        r.rect(x + s, foot, w - 2.0 * s, s.max(1.0), mix(bg, fg, 0.1));

        // Left: + − and the list.
        let lw = (w * 0.3).round();
        r.rect(x + s, top + s, lw - s, foot - top - s, mix(bg, [0.0, 0.0, 0.0, 1.0], 0.12));
        r.rect(x + lw, top, s.max(1.0), foot - top, mix(bg, fg, 0.1));
        let bsz = (ch * 1.5).round();
        let mut bx = x + cw * 0.6;
        let by = top + (cw * 0.5).round();
        for (glyph, hit, enabled) in [("+", DlgHit::Add, true), ("−", DlgHit::Remove, d.sel.is_some() || d.dsel.is_some())] {
            let b = Rect { x: bx, y: by, w: bsz, h: bsz };
            if enabled && b.contains(mx, my) {
                r.rrect(b.x, b.y, b.w, b.h, (5.0 * s).round(), with_alpha(fg, 0.1));
            }
            r.text(b.x + (b.w - cw) / 2.0, b.y + (bsz - ch) / 2.0, glyph, if enabled { fg } else { with_alpha(muted, 0.5) }, true, 1);
            hits.push((b, Hit::RunDlg(hit)));
            bx += bsz + cw * 0.3;
        }
        let item_h = (ch * 1.5).round();
        let mut iy = by + bsz + cw * 0.5;
        let ic = self.icons(r);
        let lcols = ((lw - cw * 4.0) / cw).max(4.0) as usize;
        // The bottom row is the Docker detection switch.
        let list_end = foot - 2.0 * item_h - cw * 0.5;
        if d.entries.is_empty() {
            r.text(x + cw, iy + (item_h - ch) / 2.0, "No configurations.", muted, false, lcols + 2);
            r.text(x + cw, iy + item_h + (item_h - ch) / 2.0, "Click + to add one.", muted, false, lcols + 2);
            iy += item_h * 2.0;
        }
        for (i, e) in d.entries.iter().enumerate() {
            if iy + item_h > list_end {
                break;
            }
            let rect = Rect { x: x + cw * 0.4, y: iy, w: lw - cw * 0.8, h: item_h };
            let on = d.sel == Some(i);
            if on {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * s).round(), if d.focus.is_none() { accent } else { th.sb_active });
            } else if rect.contains(mx, my) {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * s).round(), with_alpha(fg, 0.07));
            }
            let ty = iy + (item_h - ch) / 2.0;
            let (g, gc) = ic.file(if e.python { "x.py" } else { "x.sh" });
            let text_c = if on && d.focus.is_none() { bg } else { fg };
            r.text(rect.x + cw * 0.6, ty, g, if on && d.focus.is_none() { bg } else { gc.map(parse_color).unwrap_or(muted) }, false, 1);
            let name = e.text(0);
            r.text(rect.x + cw * 2.8, ty, if name.is_empty() { "Unnamed" } else { &name }, text_c, false, lcols);
            hits.push((rect, Hit::RunDlg(DlgHit::Item(i))));
            iy += item_h;
        }
        // Docker environments.
        iy += item_h * 0.4;
        if iy + item_h <= list_end {
            r.text(x + cw, iy + (item_h - ch) / 2.0, "Docker environments", muted, true, lcols + 2);
            iy += item_h;
        }
        if d.docker.is_empty() && iy + item_h <= list_end {
            r.text(x + cw, iy + (item_h - ch) / 2.0, "Found ones only (+ › Docker)", with_alpha(muted, 0.7), false, lcols + 2);
        }
        for (i, e) in d.docker.iter().enumerate() {
            if iy + item_h > list_end {
                break;
            }
            let rect = Rect { x: x + cw * 0.4, y: iy, w: lw - cw * 0.8, h: item_h };
            let on = d.dsel == Some(i);
            if on {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * s).round(), if d.focus.is_none() { accent } else { th.sb_active });
            } else if rect.contains(mx, my) {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * s).round(), with_alpha(fg, 0.07));
            }
            let ty = iy + (item_h - ch) / 2.0;
            let picked = on && d.focus.is_none();
            let (g, gc) = ic.file("Dockerfile");
            r.text(rect.x + cw * 0.6, ty, g, if picked { bg } else { gc.map(parse_color).unwrap_or(muted) }, false, 1);
            let label = match (e.text(0), e.text(1)) {
                (n, _) if !n.is_empty() => n,
                (_, f) if !f.is_empty() => f,
                _ => "(no file)".into(),
            };
            r.text(rect.x + cw * 2.8, ty, &label, if picked { bg } else { fg }, false, lcols);
            hits.push((rect, Hit::RunDlg(DlgHit::DockerItem(i))));
            iy += item_h;
        }
        {
            let rect = Rect { x: x + cw * 0.4, y: foot - item_h - cw * 0.3, w: lw - cw * 0.8, h: item_h };
            if rect.contains(mx, my) {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * s).round(), with_alpha(fg, 0.07));
            }
            let ty = rect.y + (item_h - ch) / 2.0;
            r.text(rect.x + cw * 0.6, ty, if d.detect_docker { "☑" } else { "☐" }, if d.detect_docker { accent } else { muted }, false, 1);
            r.text(rect.x + cw * 2.8, ty, "Detect Docker files", fg, false, lcols);
            hits.push((rect, Hit::RunDlg(DlgHit::Detect)));
        }
        {
            // Above it: whether the menu also lists what is found in the project.
            let rect = Rect { x: x + cw * 0.4, y: foot - 2.0 * item_h - cw * 0.3, w: lw - cw * 0.8, h: item_h };
            if rect.contains(mx, my) {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * s).round(), with_alpha(fg, 0.07));
            }
            let ty = rect.y + (item_h - ch) / 2.0;
            let on = d.detect_configs;
            r.text(rect.x + cw * 0.6, ty, if on { "☑" } else { "☐" }, if on { accent } else { muted }, false, 1);
            r.text(rect.x + cw * 2.8, ty, "Detected configurations", fg, false, lcols);
            hits.push((rect, Hit::RunDlg(DlgHit::DetectConfigs)));
        }

        // Right: the selected configuration's fields.
        let fx = x + lw + pad;
        let label_w = cw * 23.0;
        let box_x = fx + label_w;
        let box_w = x + w - pad - box_x;
        let box_cols = ((box_w - cw * 1.4) / cw).max(4.0) as usize;
        let field_h = (ch * 1.55).round();
        let mut fy = top + row * 0.5;
        if let Some(e) = d.sel.and_then(|i| d.entries.get(i)) {
            let hints = [
                "",
                "e.g. uvicorn app.main:app --reload",
                "relative to the project (empty = root)",
                "KEY=value; OTHER=value",
                "▾ to pick the configurations started first",
                "as a dependency: port:5432 or 5s (empty = at once)",
                "▾ configurations started with it, each in its own terminal",
            ];
            for (k, label) in FIELDS.iter().enumerate() {
                let ty = fy + (field_h - ch) / 2.0;
                r.text(fx, ty, label, muted, false, 22);
                let b = Rect { x: box_x, y: fy, w: box_w, h: field_h };
                let focused = d.focus == Some(k as u8);
                r.rrect(b.x, b.y, b.w, b.h, (5.0 * s).round(), if focused { accent } else { mix(bg, fg, 0.16) });
                r.rrect(b.x + s, b.y + s, b.w - 2.0 * s, b.h - 2.0 * s, (5.0 * s).round() - s, mix(bg, [0.0, 0.0, 0.0, 1.0], 0.2));
                let tx = b.x + cw * 0.7;
                // Depends on: a ▾ to tick configurations instead of typing names.
                let deps = k == F_DEPS || k == F_COMPOUND;
                let cols = if deps { box_cols.saturating_sub(3) } else { box_cols };
                if focused {
                    e.fields[k].draw(r, tx, ty, cols, fg, accent, false);
                } else {
                    let t = e.fields[k].text();
                    if t.is_empty() {
                        r.text(tx, ty, hints[k], with_alpha(muted, 0.6), false, cols);
                    } else {
                        r.text(tx, ty, &t, fg, false, cols);
                    }
                }
                hits.push((b, Hit::RunDlg(DlgHit::Field(k as u8))));
                if deps {
                    let bb = Rect { x: b.x + b.w - cw * 2.6, y: b.y, w: cw * 2.6, h: b.h };
                    if bb.contains(mx, my) {
                        r.rrect(bb.x, bb.y, bb.w, bb.h, (5.0 * s).round(), with_alpha(fg, 0.12));
                    }
                    r.text(bb.x + cw * 0.8, ty, "▾", fg, false, 1);
                    hits.push((bb, Hit::RunDlg(DlgHit::DepsMenu(k as u8))));
                }
                fy += field_h + ch * 0.6;
            }
            // Python environment: a drop-down.
            let ty = fy + (field_h - ch) / 2.0;
            r.text(fx, ty, "Python environment", muted, false, 22);
            let label = match (&e.environment, e.python) {
                (_, false) => "Don't use one".to_string(),
                (Some(n), true) => n.clone(),
                (None, true) => {
                    let def = self.run.env.clone().unwrap_or_else(|| "System".into());
                    format!("Project default ({def})")
                }
            };
            let b = Rect { x: box_x, y: fy, w: (cw * (label.chars().count() as f32 + 5.0)).min(box_w), h: field_h };
            let over = b.contains(mx, my);
            r.rrect(b.x, b.y, b.w, b.h, (5.0 * s).round(), if over { with_alpha(fg, 0.14) } else { with_alpha(fg, 0.08) });
            r.text(b.x + cw * 0.7, ty, &label, fg, false, box_cols);
            r.text(b.x + b.w - cw * 1.6, ty, "▾", muted, false, 1);
            hits.push((b, Hit::RunDlg(DlgHit::PyEnv)));
            fy += field_h + ch * 1.2;

            // What will be typed in the terminal.
            if let Some(c) = self.run_dialog_preview(e) {
                r.text(fx, fy, "Runs", muted, false, 22);
                let mut line = c;
                let mut ly = fy;
                let cols = ((x + w - pad - box_x) / cw) as usize;
                // Wrap the preview over up to three lines.
                for _ in 0..3 {
                    if line.is_empty() || ly + ch > foot - ch * 0.3 {
                        break;
                    }
                    let cut = line.char_indices().nth(cols).map(|(i, _)| i).unwrap_or(line.len());
                    r.text(box_x, ly, &line[..cut], mix(fg, muted, 0.4), false, cols);
                    line = line[cut..].to_string();
                    ly += ch * 1.15;
                }
            }
        } else if let Some(e) = d.dsel.and_then(|i| d.docker.get(i)) {
            for (k, label) in DFIELDS.iter().enumerate() {
                let ty = fy + (field_h - ch) / 2.0;
                r.text(fx, ty, label, muted, false, 22);
                let b = Rect { x: box_x, y: fy, w: box_w, h: field_h };
                let focused = d.focus == Some(k as u8);
                r.rrect(b.x, b.y, b.w, b.h, (5.0 * s).round(), if focused { accent } else { mix(bg, fg, 0.16) });
                r.rrect(b.x + s, b.y + s, b.w - 2.0 * s, b.h - 2.0 * s, (5.0 * s).round() - s, mix(bg, [0.0, 0.0, 0.0, 1.0], 0.2));
                let tx = b.x + cw * 0.7;
                // The File field keeps room for its ▾.
                let cols = if k == 1 { box_cols.saturating_sub(3) } else { box_cols };
                if focused {
                    e.fields[k].draw(r, tx, ty, cols, fg, accent, false);
                } else {
                    let t = e.fields[k].text();
                    if t.is_empty() {
                        r.text(tx, ty, DHINTS[k], with_alpha(muted, 0.6), false, cols);
                    } else {
                        r.text(tx, ty, &t, fg, false, cols);
                    }
                }
                hits.push((b, Hit::RunDlg(DlgHit::Field(k as u8))));
                if k == 1 {
                    let bb = Rect { x: b.x + b.w - cw * 2.6, y: b.y, w: cw * 2.6, h: b.h };
                    if bb.contains(mx, my) {
                        r.rrect(bb.x, bb.y, bb.w, bb.h, (5.0 * s).round(), with_alpha(fg, 0.12));
                    }
                    r.text(bb.x + cw * 0.8, ty, "▾", fg, false, 1);
                    hits.push((bb, Hit::RunDlg(DlgHit::FileMenu)));
                }
                fy += field_h + ch * 0.6;
            }
            fy += ch * 0.6;
            // What it gives: the environments and how they run.
            let spec = e.spec();
            let cols = ((x + w - pad - box_x) / cw) as usize;
            if !spec.file.is_empty() {
                let found = if d.root.join(&spec.file).is_file() { super::docker::detect(&d.root, &[spec], false) } else { Vec::new() };
                let offers = if !d.root.join(&e.text(1)).is_file() {
                    "file not found".to_string()
                } else if found.is_empty() {
                    "nothing: no service built from a Dockerfile (check Services)".to_string()
                } else {
                    found.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ")
                };
                r.text(fx, fy, "Offers", muted, false, 22);
                r.text(box_x, fy, &offers, if found.is_empty() { th.ansi[3] } else { fg }, false, cols);
                fy += ch * 1.6;
                if let Some(t) = found.first() {
                    r.text(fx, fy, "Runs", muted, false, 22);
                    let mut line = super::docker::command(t, &t.root, &[], "<command>");
                    let mut ly = fy;
                    for _ in 0..4 {
                        if line.is_empty() || ly + ch > foot - ch * 0.3 {
                            break;
                        }
                        let cut = line.char_indices().nth(cols).map(|(i, _)| i).unwrap_or(line.len());
                        r.text(box_x, ly, &line[..cut], mix(fg, muted, 0.4), false, cols);
                        line = line[cut..].to_string();
                        ly += ch * 1.15;
                    }
                }
            }
        } else {
            r.text(fx, fy, "Select a configuration, or add one with +.", muted, false, 60);
        }

        // Footer: error, run.toml, Cancel / Apply / OK.
        let bh = (ch * 1.6).round();
        let byy = foot + (y + h - foot - bh) / 2.0;
        let mut rx = x + w - pad;
        for (label, hit, primary) in [("OK", DlgHit::Ok, true), ("Apply", DlgHit::Apply, false), ("Cancel", DlgHit::Cancel, false)] {
            let bw = cw * (label.chars().count() as f32 + 4.0).max(9.0);
            let b = Rect { x: rx - bw, y: byy, w: bw, h: bh };
            let over = b.contains(mx, my);
            let fill = if primary { if over { mix(accent, fg, 0.15) } else { accent } } else if over { with_alpha(fg, 0.16) } else { with_alpha(fg, 0.09) };
            r.rrect(b.x, b.y, b.w, b.h, (6.0 * s).round(), fill);
            let tc = if primary { bg } else { fg };
            r.text(b.x + (b.w - cw * label.chars().count() as f32) / 2.0, byy + (bh - ch) / 2.0, label, tc, primary, 10);
            hits.push((b, Hit::RunDlg(hit)));
            rx = b.x - cw * 0.8;
        }
        let ty = byy + (bh - ch) / 2.0;
        if let Some(err) = &d.error {
            let room = ((rx - x - pad) / cw).max(4.0) as usize;
            r.text(x + pad, ty, err, th.ansi[1], false, room);
        } else {
            let label = "Edit run.toml…";
            let b = Rect { x: x + pad, y: byy, w: cw * (label.chars().count() as f32 + 1.0), h: bh };
            let over = b.contains(mx, my);
            r.text(b.x, ty, label, if over { fg } else { muted }, false, 20);
            hits.push((b, Hit::RunDlg(DlgHit::OpenToml)));
        }
        self.hits.extend(hits);
    }

    /// The command line an entry would type, with the environment it would use.
    fn run_dialog_preview(&self, e: &Entry) -> Option<String> {
        let d = self.run_dialog.as_ref()?;
        let command = e.text(1);
        if command.is_empty() {
            return None;
        }
        let cwd = e.text(2);
        let c = RunConfig {
            id: String::new(),
            name: e.text(0),
            command,
            cwd: if cwd.is_empty() { d.root.clone() } else { d.root.join(cwd) },
            env: parse_env(&e.text(3)).unwrap_or_default(),
            kind: run::Kind::Shell,
            python: e.python,
            detail: String::new(),
            environment: e.environment.clone(),
            depends_on: Vec::new(),
            compound: Vec::new(),
            ready: None,
            env_file: e.env_file.iter().map(|f| d.root.join(f).display().to_string()).collect(),
        };
        let env = c
            .environment
            .as_ref()
            .and_then(|n| d.envs.iter().find(|x| &x.name == n))
            .or_else(|| self.run.env.as_ref().and_then(|n| d.envs.iter().find(|x| &x.name == n)));
        Some(run::command_line(&c, env))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_parsing() {
        assert_eq!(parse_env("A=1; B = two words ;").unwrap(), vec![("A".into(), "1".into()), ("B".into(), "two words".into())]);
        assert!(parse_env("nope").is_err());
        assert!(parse_env("A-B=1").is_err());
    }

    #[test]
    fn saved_toml_loads_back() {
        let root = std::env::temp_dir().join(format!("wicterm-rundlg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".wicterm")).unwrap();
        let doc = OutToml {
            environment: Some(".venv".into()),
            detect_docker: Some(false),
            detect_configurations: None,
            docker: vec![OutDocker::from(Spec { file: "ops/compose.dev.yml".into(), services: vec!["api".into()], ..Default::default() })],
            run: vec![OutConfig {
                name: "api".into(),
                command: "uvicorn app.main:app --reload".into(),
                cwd: Some("backend".into()),
                environment: Some("uv".into()),
                python: None,
                env_file: vec![".envs/.local/.django".into()],
                env: [("PORT".to_string(), "8000".to_string())].into_iter().collect(),
                depends_on: vec!["DB".into()],
                ready: Some("port:8000".into()),
                compound: Vec::new(),
            }, OutConfig {
                name: "All".into(),
                command: String::new(),
                cwd: None,
                environment: None,
                python: None,
                env_file: Vec::new(),
                env: Default::default(),
                depends_on: Vec::new(),
                ready: None,
                compound: vec!["api".into(), "worker".into()],
            }],
        };
        let path = root.join(".wicterm/run.toml");
        // What the dialog doesn't edit stays.
        std::fs::write(&path, "detect_docker = false\nenvironment = \"old\"\n[[docker]]\nfile = \"backend/compose.yaml\"\n").unwrap();
        std::fs::write(&path, merged_toml(&path, &doc).unwrap()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        // The dialog owns environment, run, docker and detect_docker; the rest stays.
        assert!(text.contains("detect_docker = false") && text.contains("ops/compose.dev.yml") && !text.contains("backend/compose.yaml"), "{text}");
        assert_eq!(run::docker_settings(&root), (vec![Spec { file: "ops/compose.dev.yml".into(), services: vec!["api".into()], ..Default::default() }], false));
        let (env, configs) = run::load_user(&root);
        assert_eq!(env.as_deref(), Some(".venv"));
        let c = &configs[0];
        assert_eq!((c.name.as_str(), c.cwd.clone(), c.environment.as_deref()), ("api", root.join("backend"), Some("uv")));
        assert_eq!(c.env, vec![("PORT".to_string(), "8000".to_string())]);
        assert_eq!(c.env_file, vec![root.join(".envs/.local/.django").display().to_string()]);
        // The dialog writes it back as it was.
        assert_eq!(entry_from(&root, c).env_file, vec![".envs/.local/.django".to_string()]);
        assert!(c.python);
        assert_eq!((c.depends_on.clone(), c.ready.as_deref()), (vec!["DB".to_string()], Some("port:8000")));
        // A compound: no command, its parts.
        let all = &configs[1];
        assert_eq!((all.command.as_str(), all.compound.clone(), all.detail.as_str()), ("", vec!["api".to_string(), "worker".to_string()], "compound"));
        assert!(!text.contains("command = \"\""), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unreadable_toml_is_not_written_over() {
        let root = std::env::temp_dir().join(format!("wicterm-rundlg-bad-{}", std::process::id()));
        std::fs::create_dir_all(root.join(".wicterm")).unwrap();
        let path = root.join(".wicterm/run.toml");
        std::fs::write(&path, "```toml\n[[run]]\nname = \"x\"\n").unwrap();
        let doc = OutToml { environment: None, detect_docker: None, detect_configurations: Some(false), run: vec![], docker: vec![] };
        assert!(merged_toml(&path, &doc).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
