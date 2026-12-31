//! Lazily-loaded file tree rooted at the active tab's working directory.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(2);
const MAX_ENTRIES_PER_DIR: usize = 2000;

#[derive(Clone)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

pub struct Row {
    pub depth: usize,
    pub entry: Entry,
    pub expanded: bool,
}

pub struct FileTree {
    pub root: Option<PathBuf>,
    pub expanded: HashSet<PathBuf>,
    cache: HashMap<PathBuf, (Instant, Vec<Entry>)>,
    pub show_hidden: bool,
    pub scroll: usize,
    /// Files left out ([files] exclude).
    exclude: super::project::Exclude,
    /// Leave out what git ignores (right-click › Hide Ignored Files).
    pub hide_ignored: bool,
    /// What git ignores under the root (folders stand for everything in them).
    ignored: HashSet<PathBuf>,
}

impl FileTree {
    pub fn new(show_hidden: bool) -> Self {
        Self {
            root: None,
            expanded: HashSet::new(),
            cache: HashMap::new(),
            show_hidden,
            scroll: 0,
            exclude: Default::default(),
            hide_ignored: false,
            ignored: HashSet::new(),
        }
    }

    pub fn set_root(&mut self, root: Option<PathBuf>) {
        if self.root != root {
            self.root = root;
            self.scroll = 0;
        }
    }

    pub fn set_show_hidden(&mut self, v: bool) {
        if self.show_hidden != v {
            self.show_hidden = v;
            self.cache.clear();
        }
    }

    pub fn set_hide_ignored(&mut self, v: bool) {
        if self.hide_ignored != v {
            self.hide_ignored = v;
            self.cache.clear();
        }
    }

    /// The ignored paths changed (from the git snapshot).
    pub fn set_ignored(&mut self, ignored: HashSet<PathBuf>) {
        if self.ignored != ignored {
            self.ignored = ignored;
            if self.hide_ignored {
                self.cache.clear();
            }
        }
    }

    /// Whether git ignores `path`: it, or a folder it is in, was listed.
    pub fn is_ignored(&self, path: &Path) -> bool {
        if self.ignored.is_empty() {
            return false;
        }
        let root = self.root.as_deref();
        path.ancestors().take_while(|a| Some(*a) != root).any(|a| self.ignored.contains(a))
    }

    pub fn set_exclude(&mut self, ex: super::project::Exclude) {
        if self.exclude != ex {
            self.exclude = ex;
            self.cache.clear();
        }
    }

    pub fn exclude(&self) -> &super::project::Exclude {
        &self.exclude
    }

    pub fn toggle(&mut self, path: &Path) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_path_buf());
            self.cache.remove(path);
        }
    }

    /// Forget cached listings (a file was just created).
    pub fn invalidate(&mut self) {
        self.cache.clear();
    }

    fn children(&mut self, dir: &Path) -> Vec<Entry> {
        if let Some((t, v)) = self.cache.get(dir) {
            if t.elapsed() < REFRESH {
                return v.clone();
            }
        }
        let mut v: Vec<Entry> = match std::fs::read_dir(dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok())
                .take(MAX_ENTRIES_PER_DIR)
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if !self.show_hidden && name.starts_with('.') {
                        return None;
                    }
                    let path = e.path();
                    // Follow symlinks for the dir check.
                    let is_dir = path.is_dir();
                    if self.exclude.hides(&path, &name, is_dir) || (self.hide_ignored && self.is_ignored(&path)) {
                        return None;
                    }
                    Some(Entry { name, path, is_dir })
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        v.sort_by(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        self.cache.insert(dir.to_path_buf(), (Instant::now(), v.clone()));
        v
    }

    /// Flatten visible rows (depth-first through expanded directories).
    pub fn rows(&mut self) -> Vec<Row> {
        let Some(root) = self.root.clone() else { return Vec::new() };
        let mut out = Vec::new();
        self.walk(&root, 0, &mut out);
        out
    }

    fn walk(&mut self, dir: &Path, depth: usize, out: &mut Vec<Row>) {
        if depth > 32 || out.len() > 20_000 {
            return;
        }
        for e in self.children(dir) {
            let expanded = e.is_dir && self.expanded.contains(&e.path);
            let path = e.path.clone();
            out.push(Row { depth, entry: e, expanded });
            if expanded {
                self.walk(&path, depth + 1, out);
            }
        }
    }
}

/// Display a path with `~` for the home directory.
pub fn tilde(p: &Path) -> String {
    if let Some(home) = dirs::home_dir() {
        if let Ok(rest) = p.strip_prefix(&home) {
            return if rest.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~/{}", rest.display())
            };
        }
    }
    p.display().to_string()
}

/// Quote a path for a POSIX shell.
pub fn shell_quote(p: &Path) -> String {
    let s = p.display().to_string();
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+~".contains(c)) {
        s
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}
