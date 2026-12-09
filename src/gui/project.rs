//! Wicterm projects, like VS Code workspaces: a folder with a `.wicterm/`
//! folder in it. `.wicterm/settings.toml` holds settings over the global
//! config (⌘,) for that project, such as files hidden from the file tree and
//! ⌘P (`[files] exclude`) or whether run configurations are detected
//! (`[run] detect`); `.wicterm/run.toml` its run configurations.
//!
//! The file tree shows the project's root while the terminal is anywhere in
//! it. Outside a project nothing is detected for the run menu.

use super::*;
use std::path::{Path, PathBuf};

/// What a new project's settings file starts as.
const TEMPLATE: &str = r#"# wicterm project settings (like VS Code's .vscode/settings.json).
# They apply over the global config (⌘,) while you work in this folder: any
# section of it can go here too ([editor], [font], [colors], [sidebar]…).
# Open it again with ⇧⌘P › Preferences: Open Project Settings.

[files]
# Hidden from the file tree and ⌘P. Glob patterns: one without "/" matches a
# name at any depth ("*.pyc", "__pycache__"), one with "/" a path from here
# ("docs/build"). Added to the global [files] exclude.
exclude = [".wicterm"]

[run]
# Detect what can run (FastAPI, Flask, Django, scripts, package.json…) for the
# run menu of the title bar. false: only the configurations in .wicterm/run.toml.
detect = true
"#;

/// The project `dir` is in: the nearest folder up from it with a `.wicterm`
/// folder (not the home folder itself, whose ~/.wicterm is something else).
pub fn root_of(dir: &Path) -> Option<PathBuf> {
    let home = dirs::home_dir();
    let mut d = Some(dir);
    while let Some(p) = d {
        if Some(p) != home.as_deref() && p != Path::new("/") && p.join(".wicterm").is_dir() {
            return Some(p.to_path_buf());
        }
        d = p.parent();
    }
    None
}

/// Make `dir` a project (its settings file, if it has none).
pub fn create(dir: &Path) -> std::io::Result<PathBuf> {
    let path = config::project_settings(dir);
    if !path.exists() {
        std::fs::create_dir_all(dir.join(".wicterm"))?;
        std::fs::write(&path, TEMPLATE)?;
    }
    Ok(path)
}

/// `pat` matches `s`: `*` any run of chars but "/", `**` anything, `?` one char.
fn glob(pat: &[char], s: &[char]) -> bool {
    match pat.first() {
        None => s.is_empty(),
        Some('*') if pat.get(1) == Some(&'*') => {
            // "**/" also matches no folder at all.
            let rest = if pat.get(2) == Some(&'/') { &pat[3..] } else { &pat[2..] };
            (0..=s.len()).filter(|&i| i == 0 || s[i - 1] == '/' || pat.get(2) != Some(&'/')).any(|i| glob(rest, &s[i..]))
        }
        Some('*') => (0..=s.len()).take_while(|&i| i == 0 || s[i - 1] != '/').any(|i| glob(&pat[1..], &s[i..])),
        Some('?') => s.first().is_some_and(|c| *c != '/') && glob(&pat[1..], &s[1..]),
        Some(c) => s.first() == Some(c) && glob(&pat[1..], &s[1..]),
    }
}

/// Files left out of the tree and ⌘P (`[files] exclude`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exclude {
    /// Patterns are relative to this folder.
    pub root: PathBuf,
    /// (pattern, it has a "/", folders only).
    pats: Vec<(Vec<char>, bool, bool)>,
}

impl Exclude {
    pub fn new(root: &Path, patterns: &[String]) -> Self {
        let pats = patterns
            .iter()
            .filter_map(|p| {
                let p = p.trim().trim_start_matches("./");
                let dir_only = p.ends_with('/');
                let p = p.trim_end_matches('/').trim_start_matches('/');
                (!p.is_empty()).then(|| (p.chars().collect(), p.contains('/'), dir_only))
            })
            .collect();
        Exclude { root: root.to_path_buf(), pats }
    }

    /// Whether `path` (named `name`) is hidden.
    pub fn hides(&self, path: &Path, name: &str, is_dir: bool) -> bool {
        if self.pats.is_empty() {
            return false;
        }
        let name: Vec<char> = name.chars().collect();
        let rel: Option<Vec<char>> = path.strip_prefix(&self.root).ok().map(|r| r.to_string_lossy().chars().collect());
        self.pats.iter().any(|(p, slash, dir_only)| {
            if *dir_only && !is_dir {
                return false;
            }
            if *slash { rel.as_ref().is_some_and(|r| glob(p, r)) } else { glob(p, &name) }
        })
    }
}

impl App {
    /// The project the terminal is in changed: show its root in the file tree
    /// and load its settings.
    pub(super) fn project_update(&mut self) {
        let cwd = self.active_cwd();
        let project = cwd.as_deref().and_then(root_of);
        if project != self.project {
            let entered = project.clone();
            self.project = project;
            // Settings of the new project (or none) over the global ones.
            self.reload_config(true);
            if let Some(p) = entered {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.toast(format!("project {name}"));
            }
        }
        // Inside a project: its root, the folders down to the terminal's open.
        let moved = cwd != self.tree_cwd;
        self.tree_cwd = cwd.clone();
        match (&self.project, &cwd) {
            (Some(root), Some(cwd)) => {
                self.tree.set_root(Some(root.clone()));
                if !moved {
                    self.apply_exclude();
                    return;
                }
                let mut d = cwd.as_path();
                while d != root.as_path() {
                    self.tree.expanded.insert(d.to_path_buf());
                    match d.parent() {
                        Some(p) => d = p,
                        None => break,
                    }
                }
            }
            _ => self.tree.set_root(cwd),
        }
        self.apply_exclude();
    }

    /// Give the file tree the hidden files of the config in force.
    pub(super) fn apply_exclude(&mut self) {
        let root = self.project.clone().or_else(|| self.tree.root.clone()).unwrap_or_default();
        let ex = Exclude::new(&root, &self.cfg.files.exclude);
        self.tree.set_exclude(ex);
        self.index_update();
    }

    /// Make `dir` a project and go there (cd in the terminal).
    pub(super) fn make_project(&mut self, dir: &Path) {
        match create(dir) {
            Ok(_) => {
                let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if self.active_cwd().as_deref() != Some(dir) {
                    self.focus_editor = false;
                    self.type_text(&format!("cd {}\r", shell_quote(dir)));
                }
                self.tree.invalidate();
                self.toast(format!("{name} is now a wicterm project (⇧⌘P › Open Project Settings)"));
            }
            Err(e) => self.toast(format!("couldn't make a project of {}: {e}", dir.display())),
        }
    }

    /// ⇧⌘P › Open Project Settings: the project's settings file (making the
    /// folder the terminal is in a project if it is in none).
    pub(super) fn open_project_settings(&mut self) {
        let dir = match self.project.clone() {
            Some(p) => p,
            None => match self.active_cwd().or_else(|| self.tree.root.clone()) {
                Some(d) if Some(d.as_path()) != dirs::home_dir().as_deref() => d,
                _ => {
                    self.toast("open a folder first (cd to it): the home folder can't be a project");
                    return;
                }
            },
        };
        match create(&dir) {
            Ok(path) => {
                if self.project.is_none() {
                    self.project_update();
                }
                if self.open_file(&path) {
                    self.focus_editor = true;
                }
            }
            Err(e) => self.toast(format!("{}: {e}", dir.display())),
        }
    }

    /// The folder that would become a project here: the terminal's (not home).
    pub(super) fn project_candidate(&self) -> Option<PathBuf> {
        self.active_cwd().or_else(|| self.tree.root.clone()).filter(|d| Some(d.as_path()) != dirs::home_dir().as_deref() && d != Path::new("/"))
    }

    /// ⇧⌘P › Make Current Folder a Project.
    pub(super) fn make_current_project(&mut self) {
        match self.active_cwd() {
            Some(d) if Some(d.as_path()) != dirs::home_dir().as_deref() => {
                self.make_project(&d);
                self.project_update();
            }
            _ => self.toast("cd to the project's folder first: the home folder can't be a project"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        let ex = Exclude::new(Path::new("/p"), &[".wicterm".into(), "*.pyc".into(), "docs/build".into(), "**/tmp_*".into(), "out/".into()]);
        assert!(ex.hides(Path::new("/p/.wicterm"), ".wicterm", true));
        assert!(ex.hides(Path::new("/p/a/b/x.pyc"), "x.pyc", false));
        assert!(!ex.hides(Path::new("/p/a/x.py"), "x.py", false));
        assert!(ex.hides(Path::new("/p/docs/build"), "build", true));
        assert!(!ex.hides(Path::new("/p/src/build"), "build", true));
        assert!(ex.hides(Path::new("/p/tmp_1"), "tmp_1", false));
        assert!(ex.hides(Path::new("/p/a/tmp_1"), "tmp_1", false));
        assert!(!ex.hides(Path::new("/p/xtmp_1"), "xtmp_1", false));
        assert!(ex.hides(Path::new("/p/out"), "out", true));
        assert!(!ex.hides(Path::new("/p/out"), "out", false));
    }

    #[test]
    fn project_root_is_the_folder_with_dot_wicterm() {
        let root = std::env::temp_dir().join(format!("wicterm-proj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        assert_eq!(root_of(&root.join("a/b")), None);
        create(&root).unwrap();
        assert_eq!(root_of(&root.join("a/b")), Some(root.clone()));
        assert!(std::fs::read_to_string(config::project_settings(&root)).unwrap().contains("exclude = [\".wicterm\"]"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
