//! Files opened in the top tabs: opening/closing/saving, the editor pane,
//! completion (LSP + words) and quick open (⌘P).

use super::editor::{self, Action, Editor, is_ident};
use super::lsp::{LspEvent, LspPos};
use super::textfield::TextField;
use super::*;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct CItem {
    pub label: String,
    pub detail: Option<String>,
    pub kind: u32,
    pub filter: String,
    pub sort: String,
    pub insert: String,
    /// Char index where the replacement starts (from the server's range).
    pub start: Option<usize>,
}

pub struct Completion {
    pub all: Vec<CItem>,
    /// Indices into `all` matching the current prefix, best first.
    pub shown: Vec<usize>,
    pub sel: usize,
    /// Opened by a trigger character (`.`, `::`): show items even with no prefix.
    pub trigger: bool,
}

pub struct QuickOpen {
    pub query: TextField,
    pub root: PathBuf,
    pub files: Vec<String>,
    pub sel: usize,
    /// Files are listed on first need (the palette may never need them).
    pub loaded: bool,
    /// Picking the app icon (palette › Change App Icon…).
    pub icons: bool,
    /// Go to symbol (query starts with `#`): candidates from the project index.
    pub symbols: Vec<super::index::SymHit>,
}

/// A row of the quick-open box.
pub enum QuickItem {
    File(String),
    Symbol(super::index::SymHit),
    Cmd(super::palette::Entry),
}

pub enum SaveChoice {
    Save,
    Discard,
    Cancel,
}

/// Open files, remembered between runs (runtime dir / editor.json).
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct EditorState {
    files: Vec<FileState>,
    active: usize,
    split: f32,
    focus_editor: bool,
    #[serde(default)]
    terminal_hidden: bool,
    /// Sidebar width in cells, as last dragged (0: [sidebar] width).
    #[serde(default)]
    sidebar_width: f32,
    /// Open files of each session, by session name ([editor] files_per_session).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    sessions: std::collections::BTreeMap<String, SessionFiles>,
    /// File tree: hidden files shown or not, when it differs from
    /// [sidebar] show_hidden (right-click › Show/Hide Hidden Files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    show_hidden: Option<bool>,
    /// File tree: leave out what git ignores.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    hide_ignored: bool,
}

/// The open files of one session, as saved.
#[derive(serde::Serialize, serde::Deserialize, Default, Clone)]
pub struct SessionFiles {
    files: Vec<FileState>,
    active: usize,
    focus_editor: bool,
}

/// The open files of a session that is not the attached one.
pub struct EditorSet {
    pub files: Vec<super::editor::Editor>,
    active: usize,
    focus_editor: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct FileState {
    path: PathBuf,
    cursor: usize,
    scroll_y: usize,
    #[serde(default)]
    scroll_x: usize,
}

/// Popup shown while the mouse rests on a symbol.
pub struct Hover {
    /// Char the popup points at.
    pub at: usize,
    /// Chars over which the popup stays open.
    pub range: (usize, usize),
    pub diags: Vec<String>,
    pub text: String,
}

/// Resolved path (the file itself may not exist yet: then its folder is resolved).
pub(super) fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| match (p.parent(), p.file_name()) {
        (Some(d), Some(n)) => std::fs::canonicalize(d).map(|d| d.join(n)).unwrap_or_else(|_| p.to_path_buf()),
        _ => p.to_path_buf(),
    })
}

/// Wrap `s` at `width` cells (on spaces when possible).
fn wrap(s: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    let mut n = 0usize;
    for word in s.split_inclusive(' ') {
        let wn = word.chars().count();
        if n + wn > width && n > 0 {
            out.push(line.trim_end().to_string());
            line.clear();
            n = 0;
        }
        if wn > width {
            for c in word.chars() {
                if n >= width {
                    out.push(std::mem::take(&mut line));
                    n = 0;
                }
                line.push(c);
                n += 1;
            }
        } else {
            line.push_str(word);
            n += wn;
        }
    }
    if !line.is_empty() || out.is_empty() {
        out.push(line.trim_end().to_string());
    }
    out
}

/// Where the editor pane was drawn (for mouse hit-testing).
#[derive(Clone, Copy)]
pub struct EditorGeom {
    pub text: Rect,
    pub x0: f32,
    pub rows: usize,
    pub cols: usize,
}

pub(super) fn fuzzy(hay: &str, needle: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    let h = hay.to_lowercase();
    let n = needle.to_lowercase();
    if h.starts_with(&n) {
        return Some(1000 - hay.len() as i32);
    }
    if let Some(i) = h.find(&n) {
        return Some(500 - i as i32 - hay.len() as i32 / 4);
    }
    // Subsequence match.
    let mut it = h.chars();
    let mut gaps = 0;
    for c in n.chars() {
        let mut found = false;
        for hc in it.by_ref() {
            if hc == c {
                found = true;
                break;
            }
            gaps += 1;
        }
        if !found {
            return None;
        }
    }
    Some(100 - gaps)
}

fn units(c: char, utf8: bool) -> u32 {
    if utf8 { c.len_utf8() as u32 } else { c.len_utf16() as u32 }
}

pub fn lsp_pos(ed: &Editor, c: usize, utf8: bool) -> LspPos {
    let (line, col) = ed.line_col(c);
    let n: u32 = ed.rope.line(line).chars().take(col).map(|c| units(c, utf8)).sum();
    (line as u32, n)
}

pub fn char_from_lsp(ed: &Editor, (line, ch): LspPos, utf8: bool) -> usize {
    let line = (line as usize).min(ed.rope.len_lines().saturating_sub(1));
    let mut acc = 0u32;
    let mut col = 0usize;
    for c in ed.rope.line(line).chars().take(ed.line_len(line)) {
        if acc >= ch {
            break;
        }
        acc += units(c, utf8);
        col += 1;
    }
    ed.line_start(line) + col
}

fn kind_badge(kind: u32) -> (&'static str, usize) {
    // (letter, palette index)
    match kind {
        2 | 3 | 4 => ("ƒ", 5),
        5 | 10 => ("◆", 4),
        6 => ("v", 4),
        7 | 22 => ("S", 3),
        8 => ("I", 3),
        9 => ("m", 6),
        13 | 20 => ("E", 3),
        14 => ("k", 1),
        15 => ("s", 2),
        21 => ("c", 6),
        25 => ("T", 3),
        0 => ("w", 8),
        _ => ("·", 8),
    }
}

impl App {
    pub(super) fn active_editor(&mut self) -> Option<&mut Editor> {
        self.files.get_mut(self.active_file)
    }

    pub(super) fn editor_focused(&self) -> bool {
        self.focus_editor && !self.files.is_empty()
    }

    // ------------------------------------------------------------- files

    pub(super) fn open_file(&mut self, path: &Path) -> bool {
        // One tab per file, however it was reached (/tmp vs /private/tmp, symlinks).
        let real = canonical(path);
        let path = real.as_path();
        if let Some(i) = self.files.iter().position(|f| f.path == path) {
            self.active_file = i;
            self.focus_editor = true;
            self.completion = None;
            self.hover = None;
            self.redraw();
            return true;
        }
        let theme = highlight::theme(&self.cfg.syntax_theme());
        match Editor::open(path, self.cfg.editor.tab_width.clamp(1, 16), theme) {
            Ok(ed) => {
                let text = ed.text();
                self.lsp.did_open(&ed.path, &text, ed.version);
                self.push_editor(ed);
                true
            }
            Err(e) => {
                self.toast(format!("{}: {e}", path.display()));
                false
            }
        }
    }

    fn push_editor(&mut self, ed: Editor) {
        let was_empty = self.files.is_empty();
        self.files.push(ed);
        self.active_file = self.files.len() - 1;
        self.focus_editor = true;
        self.completion = None;
        self.hover = None;
        if was_empty {
            self.sync_size(false);
        }
        self.redraw();
    }

    /// ⌘N: a new empty file; it gets a name and folder when first saved.
    pub(super) fn new_file(&mut self) {
        let n = self.files.iter().map(|f| f.untitled).max().unwrap_or(0) + 1;
        let theme = highlight::theme(&self.cfg.syntax_theme());
        self.push_editor(Editor::new_untitled(n, self.cfg.editor.tab_width.clamp(1, 16), theme));
    }

    /// Native "Save changes?" alert for file `i`.
    fn ask_save(&mut self, i: usize) -> SaveChoice {
        self.active_file = i;
        let name = self.files[i].name();
        let mut d = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title(format!("Do you want to save the changes you made to “{name}”?"))
            .set_description("Your changes will be lost if you don't save them.")
            .set_buttons(rfd::MessageButtons::YesNoCancelCustom("Save".into(), "Don't Save".into(), "Cancel".into()));
        if let Some(w) = &self.window {
            d = d.set_parent(w.as_ref());
        }
        let r = d.show();
        log::debug!("save prompt for {name}: {r:?}");
        // The alert swallowed the key-up of ⌘: don't leave it stuck.
        self.mods = ModifiersState::empty();
        match r {
            rfd::MessageDialogResult::Custom(s) if s == "Save" => SaveChoice::Save,
            rfd::MessageDialogResult::Custom(s) if s == "Don't Save" => SaveChoice::Discard,
            rfd::MessageDialogResult::Yes => SaveChoice::Save,
            rfd::MessageDialogResult::No => SaveChoice::Discard,
            _ => SaveChoice::Cancel,
        }
    }

    /// Close file `i`, asking first if it has unsaved changes.
    /// Close every file but `keep`. A file with unsaved changes asks first
    /// (Cancel stops there); one with a proposal waiting for an answer stays.
    /// Changes the watcher showed are kept as they are.
    pub(super) fn close_files(&mut self, keep: Option<usize>) {
        use super::agent::Source;
        let keep = keep.and_then(|i| self.files.get(i)).map(|f| f.path.clone());
        let waiting: Vec<PathBuf> = self.reviews.iter().filter(|r| r.reply.is_some()).map(|r| r.path.clone()).collect();
        let stays = |p: &PathBuf| keep.as_ref() == Some(p) || waiting.contains(p);
        self.reviews.retain(|r| !(r.applied && r.source == Source::Agent) || stays(&r.path));
        let mut i = self.files.len();
        while i > 0 {
            i -= 1;
            if stays(&self.files[i].path) {
                continue;
            }
            let n = self.files.len();
            self.close_file(i);
            if self.files.len() == n {
                break; // Cancel on "save changes?"
            }
            i = i.min(self.files.len());
        }
        if let Some(k) = &keep {
            if let Some(j) = self.files.iter().position(|f| &f.path == k) {
                self.active_file = j;
            }
        }
        self.redraw();
    }

    pub(super) fn close_file(&mut self, i: usize) {
        let Some(ed) = self.files.get(i) else { return };
        if ed.dirty {
            match self.ask_save(i) {
                SaveChoice::Save => {
                    if !self.save_at(i, false) {
                        return;
                    }
                }
                SaveChoice::Discard => {}
                SaveChoice::Cancel => {
                    self.redraw();
                    return;
                }
            }
        }
        let ed = self.files.remove(i);
        self.lsp.did_close(&ed.path);
        if self.active_file >= self.files.len() {
            self.active_file = self.files.len().saturating_sub(1);
        } else if i < self.active_file {
            self.active_file -= 1;
        }
        self.completion = None;
        self.hover = None;
        if self.files.is_empty() {
            self.focus_editor = false;
            self.find = None;
            self.sync_size(false);
        }
        self.redraw();
    }

    /// ⌘S on the active file (a new file asks where to save it).
    pub(super) fn save_file(&mut self) {
        if !self.files.is_empty() {
            self.save_at(self.active_file, false);
        }
    }

    /// ⇧⌘S: save the active file under a new name.
    pub(super) fn save_file_as(&mut self) {
        if !self.files.is_empty() {
            self.save_at(self.active_file, true);
        }
    }

    /// Save file `i`; `choose` (or a file never saved) opens the save panel.
    /// Returns false if cancelled or failed.
    pub(super) fn save_at(&mut self, i: usize, choose: bool) -> bool {
        let Some(ed) = self.files.get(i) else { return false };
        let mut new_path = None;
        if choose || ed.is_untitled() {
            let dir = ed
                .path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .or_else(|| self.tree.root.clone())
                .or_else(|| self.active_cwd())
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| "/".into());
            let name = if ed.is_untitled() { "untitled".to_string() } else { ed.name() };
            let mut d = rfd::FileDialog::new().set_title("Save As").set_directory(&dir).set_file_name(name);
            if let Some(w) = &self.window {
                d = d.set_parent(w.as_ref());
            }
            let picked = d.save_file();
            self.mods = ModifiersState::empty();
            let Some(p) = picked else {
                self.redraw();
                return false;
            };
            let p = canonical(&p);
            if self.files.iter().enumerate().any(|(j, f)| j != i && f.path == p) {
                self.toast(format!("{} is already open in another tab", p.display()));
                return false;
            }
            new_path = Some(p);
        }
        let ed = &mut self.files[i];
        let old = ed.path.clone();
        if let Some(p) = &new_path {
            ed.set_path(p);
        }
        match ed.save() {
            Ok(()) => {
                let (path, name, text, version) = (ed.path.clone(), ed.name(), ed.text(), ed.version);
                self.note_written(&path, &text);
                if new_path.is_some() {
                    if !old.as_os_str().is_empty() {
                        self.lsp.did_close(&old);
                    }
                    self.lsp.did_open(&path, &text, version);
                    self.tree.invalidate();
                } else {
                    self.lsp.did_save(&path);
                }
                self.toast(format!("saved {name}"));
                if path == Config::path() {
                    self.check_config();
                }
                self.save_state();
                self.redraw();
                true
            }
            Err(e) => {
                if new_path.is_some() {
                    // Keep the old identity if the write failed.
                    if old.as_os_str().is_empty() {
                        let n = self.files.iter().map(|f| f.untitled).max().unwrap_or(0) + 1;
                        let ed = &mut self.files[i];
                        ed.path = old;
                        ed.untitled = n;
                    } else {
                        self.files[i].set_path(&old);
                    }
                }
                self.toast(format!("save failed: {e}"));
                self.redraw();
                false
            }
        }
    }

    /// Before quitting: ask about every file with unsaved changes.
    /// Returns false if the user cancelled.
    pub(super) fn resolve_unsaved(&mut self) -> bool {
        // Other sessions' files first, each shown in turn while it is asked about.
        let ids: Vec<_> = self.editor_stash.iter().filter(|(_, s)| s.files.iter().any(|f| f.dirty)).map(|(id, _)| *id).collect();
        for id in ids {
            let Some(mut set) = self.editor_stash.remove(&id) else { continue };
            self.swap_editor_set(&mut set);
            let ok = self.resolve_unsaved_here();
            self.swap_editor_set(&mut set);
            self.editor_stash.insert(id, set);
            if !ok {
                return false;
            }
        }
        self.resolve_unsaved_here()
    }

    fn resolve_unsaved_here(&mut self) -> bool {
        let mut i = 0;
        while i < self.files.len() {
            if self.files[i].dirty {
                self.redraw();
                match self.ask_save(i) {
                    SaveChoice::Save => {
                        if !self.save_at(i, false) {
                            return false;
                        }
                    }
                    SaveChoice::Discard => {
                        // Forget the edits so the restored session doesn't pretend they exist.
                        if self.files[i].is_untitled() {
                            self.files.remove(i);
                            self.active_file = self.active_file.min(self.files.len().saturating_sub(1));
                            continue;
                        }
                    }
                    SaveChoice::Cancel => {
                        self.redraw();
                        return false;
                    }
                }
            }
            i += 1;
        }
        true
    }

    // ------------------------------------------------- session persistence

    fn state_path() -> PathBuf {
        crate::proto::runtime_dir().join("editor.json")
    }

    /// The open files as saved, with the index of the active one.
    fn files_state(files: &[super::editor::Editor], active: usize, focus_editor: bool) -> SessionFiles {
        let list: Vec<FileState> = files
            .iter()
            .filter(|f| !f.is_untitled())
            .map(|f| FileState { path: f.path.clone(), cursor: f.cursor, scroll_y: f.scroll_y, scroll_x: f.scroll_x })
            .collect();
        let active = files.get(active).and_then(|a| list.iter().position(|f| f.path == a.path)).unwrap_or(0);
        SessionFiles { files: list, active, focus_editor }
    }

    fn session_name(&self, id: crate::proto::SessionId) -> Option<String> {
        if let Some(s) = self.session.as_ref().filter(|s| s.id == id) {
            return Some(s.name.clone());
        }
        self.sessions_cache.iter().find(|s| s.id == id).map(|s| s.name.clone())
    }

    fn state_json(&self) -> String {
        let here = Self::files_state(&self.files, self.active_file, self.focus_editor);
        let mut sessions = self.editor_saved.clone();
        let top = if self.cfg.editor.files_per_session {
            for (id, set) in &self.editor_stash {
                if let Some(name) = self.session_name(*id) {
                    sessions.insert(name, Self::files_state(&set.files, set.active, set.focus_editor));
                }
            }
            if let Some(name) = self.editor_session.and_then(|id| self.session_name(id)) {
                sessions.insert(name, here);
            }
            // Not handed to a session yet: keep it where it was.
            self.editor_legacy.clone().unwrap_or_default()
        } else {
            here
        };
        let st = EditorState {
            files: top.files,
            active: top.active,
            split: self.split,
            focus_editor: top.focus_editor,
            terminal_hidden: self.terminal_hidden,
            sidebar_width: if self.sidebar_width == self.cfg.sidebar.width as f32 { 0.0 } else { self.sidebar_width },
            sessions,
            show_hidden: (self.tree.show_hidden != self.cfg.sidebar.show_hidden).then_some(self.tree.show_hidden),
            hide_ignored: self.tree.hide_ignored,
        };
        serde_json::to_string_pretty(&st).unwrap_or_default()
    }

    /// Exchange the shown files with `set`.
    fn swap_editor_set(&mut self, set: &mut EditorSet) {
        std::mem::swap(&mut self.files, &mut set.files);
        std::mem::swap(&mut self.active_file, &mut set.active);
        std::mem::swap(&mut self.focus_editor, &mut set.focus_editor);
        self.completion = None;
        self.hover = None;
        self.find = None;
    }

    /// The window now shows session `id`: put the previous session's files
    /// aside and bring this one's back (or open the ones saved for it).
    pub(super) fn switch_editor_session(&mut self, id: crate::proto::SessionId, name: &str) {
        if !self.cfg.editor.files_per_session || !self.state_restored || self.editor_session == Some(id) {
            return;
        }
        let mut set = EditorSet { files: Vec::new(), active: 0, focus_editor: false };
        self.swap_editor_set(&mut set);
        if let Some(old) = self.editor_session
            && !set.files.is_empty()
        {
            self.editor_stash.insert(old, set);
        }
        self.editor_session = Some(id);
        if let Some(mut set) = self.editor_stash.remove(&id) {
            self.swap_editor_set(&mut set);
        } else if let Some(saved) = self.editor_saved.remove(name).or_else(|| self.editor_legacy.take()) {
            self.open_saved(&saved);
        }
        self.sync_size(false);
        self.redraw();
    }

    /// [editor] files_per_session turned off: every session's files, together.
    pub(super) fn merge_editor_sessions(&mut self) {
        for (_, set) in std::mem::take(&mut self.editor_stash) {
            for ed in set.files {
                if !self.files.iter().any(|f| f.path == ed.path && !f.is_untitled()) || ed.is_untitled() {
                    self.files.push(ed);
                }
            }
        }
        for saved in std::mem::take(&mut self.editor_saved).into_values().chain(self.editor_legacy.take()) {
            let keep = self.active_file;
            self.open_saved(&saved);
            self.active_file = keep.min(self.files.len().saturating_sub(1));
        }
        self.editor_session = None;
        self.sync_size(false);
    }

    /// Open saved files (those that still exist), with cursor and scroll.
    fn open_saved(&mut self, saved: &SessionFiles) {
        let mut active = None;
        for (k, f) in saved.files.iter().enumerate() {
            if !f.path.is_file() || !self.open_file(&f.path) {
                continue;
            }
            let Some(ed) = self.files.get_mut(self.active_file) else { continue };
            if ed.path != f.path {
                continue;
            }
            ed.cursor = f.cursor.min(ed.rope.len_chars());
            ed.scroll_y = f.scroll_y.min(ed.rope.len_lines().saturating_sub(1));
            ed.scroll_x = f.scroll_x;
            if k == saved.active {
                active = Some(self.active_file);
            }
        }
        if !self.files.is_empty() {
            if let Some(a) = active {
                self.active_file = a;
            }
            self.focus_editor = saved.focus_editor;
        }
    }

    /// Write the open files to disk if they changed since the last write.
    pub(super) fn save_state(&mut self) {
        if !self.state_restored {
            return; // don't overwrite the saved session before it is loaded
        }
        let json = self.state_json();
        if self.state_written.as_deref() == Some(json.as_str()) {
            return;
        }
        let path = Self::state_path();
        let tmp = path.with_extension("json.tmp");
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/")));
        if std::fs::write(&tmp, &json).and_then(|_| std::fs::rename(&tmp, &path)).is_ok() {
            self.state_written = Some(json);
        }
    }

    /// Reopen the files that were open last time (once, at startup).
    pub(super) fn restore_state(&mut self) {
        if self.state_restored {
            return;
        }
        self.state_restored = true;
        let Ok(text) = std::fs::read_to_string(Self::state_path()) else { return };
        let Ok(st) = serde_json::from_str::<EditorState>(&text) else { return };
        if st.split > 0.0 {
            self.split = st.split.clamp(0.15, 0.9);
        }
        self.terminal_hidden = st.terminal_hidden;
        if let Some(v) = st.show_hidden {
            self.tree.set_show_hidden(v);
        }
        self.tree.set_hide_ignored(st.hide_ignored);
        if st.sidebar_width > 0.0 {
            self.sidebar_width = st.sidebar_width.max(12.0);
        }
        let top = SessionFiles { files: st.files, active: st.active, focus_editor: st.focus_editor };
        self.editor_saved = st.sessions;
        if self.cfg.editor.files_per_session {
            // Opened when the window knows its session.
            self.editor_legacy = (!top.files.is_empty()).then_some(top);
            if let Some((id, name)) = self.session.as_ref().map(|s| (s.id, s.name.clone())) {
                self.switch_editor_session(id, &name);
            }
        } else {
            self.open_saved(&top);
        }
        self.state_written = Some(self.state_json());
        self.sync_size(false);
        self.redraw();
    }

    // ------------------------------------------- go to definition / hover

    /// F12 / ⌘-click: jump to where the symbol at char `c` is defined.
    pub(super) fn goto_definition(&mut self, c: usize) {
        let Some(ed) = self.files.get(self.active_file) else { return };
        let path = ed.path.clone();
        let utf8 = self.lsp.utf8(&path);
        let pos = lsp_pos(ed, c, utf8);
        self.sync_lsp();
        match self.lsp.definition(&path, pos) {
            Some(id) => {
                self.def_req = Some(id);
                self.def_from = Some((path, c));
            }
            None => self.goto_definition_scan(&path, c),
        }
    }

    /// Go to definition without a language server: imports and a text scan.
    fn goto_definition_scan(&mut self, path: &Path, c: usize) {
        let Some(ed) = self.files.iter().find(|f| f.path == path) else { return };
        let (s, e) = ed.word_at(c);
        let word = ed.rope.slice(s..e).to_string();
        let (line, col) = ed.line_col(s);
        let text = ed.text();
        let root = lsp::find_root(path);
        let q = gotodef::Query { path, text: &text, line, col, word: &word, root: &root };
        match gotodef::find(&q) {
            // Already on the declaration: show its usages.
            Some(f) if f.path == path && f.line == line && f.col == col => self.find_usages(s),
            Some(f) => self.jump_to(&f.path, (f.line as u32, f.col as u32), false),
            None => self.toast(format!("no definition found for `{word}`")),
        }
    }

    /// Ctrl+-: back to where the last jump started.
    pub(super) fn go_back(&mut self) {
        let Some((path, c)) = self.nav_back.pop() else {
            self.toast("nothing to go back to");
            return;
        };
        if self.open_file(&path) {
            let rows = self.editor_geom.map(|g| g.rows).unwrap_or(20);
            let ed = &mut self.files[self.active_file];
            ed.single();
            ed.set_cursor(c, false);
            ed.center_cursor(rows);
        }
        self.redraw();
    }

    pub(super) fn jump_to(&mut self, path: &Path, pos: LspPos, utf8: bool) {
        if let Some(ed) = self.files.get(self.active_file) {
            self.nav_back.push((ed.path.clone(), ed.cursor));
            if self.nav_back.len() > 100 {
                self.nav_back.remove(0);
            }
        }
        if !self.open_file(path) {
            self.nav_back.pop();
            return;
        }
        let rows = self.editor_geom.map(|g| g.rows).unwrap_or(20);
        let ed = &mut self.files[self.active_file];
        let c = char_from_lsp(ed, pos, utf8);
        ed.single();
        ed.set_cursor(c, false);
        ed.center_cursor(rows);
        let cols = self.editor_geom.map(|g| g.cols).unwrap_or(80);
        let ed = &mut self.files[self.active_file];
        let keep = ed.scroll_y;
        ed.ensure_visible(rows, cols);
        ed.scroll_y = keep;
        self.redraw();
    }

    /// The mouse moved over the editor text: restart the hover timer.
    pub(super) fn hover_moved(&mut self, x: f32, y: f32) {
        let over = self.editor_geom.is_some_and(|g| g.text.contains(x, y)) && self.mouse_buttons == 0;
        let c = if over { self.editor_char_under(x, y) } else { None };
        // Still over the same word: keep what is shown.
        if let (Some(c), Some(h)) = (c, &self.hover) {
            if c >= h.range.0 && c < h.range.1.max(h.range.0 + 1) {
                return;
            }
        }
        if self.hover.take().is_some() {
            self.redraw();
        }
        self.hover_req = None;
        self.hover_at = c.map(|c| (c, Instant::now(), false));
    }

    /// Char exactly under the mouse (None past the end of the line).
    fn editor_char_under(&self, x: f32, y: f32) -> Option<usize> {
        let g = self.editor_geom?;
        let r = self.r.as_ref()?;
        let (cw, ch) = r.cell(crate::config::FontArea::Editor);
        let ed = self.files.get(self.active_file)?;
        let line = ed.scroll_y + ((y - g.text.y) / ch).floor().max(0.0) as usize;
        if line >= ed.rope.len_lines() || x < g.x0 {
            return None;
        }
        let dcol = ed.scroll_x + ((x - g.x0) / cw).floor() as usize;
        let col = ed.col_for_display(line, dcol);
        (col < ed.line_len(line) && ed.display_col(line, col + 1) > dcol).then(|| ed.line_start(line) + col)
    }

    /// Called from about_to_wait: ask for hover info once the mouse rested.
    /// Returns when to check again.
    pub(super) fn hover_tick(&mut self) -> Option<Instant> {
        let (c, since, asked) = self.hover_at?;
        let due = since + Duration::from_millis(450);
        if asked {
            return None;
        }
        if Instant::now() < due {
            return Some(due);
        }
        self.hover_at = Some((c, since, true));
        if !self.focused || self.completion.is_some() || self.quick.is_some() || self.menu.is_some() {
            return None;
        }
        let ed = self.files.get(self.active_file)?;
        let (line, col) = ed.line_col(c);
        let word = ed.word_at(c);
        let range = if word.1 > word.0 { word } else { (c, c + 1) };
        // Problems under the mouse show right away, even with no server.
        let diags: Vec<String> = ed
            .diagnostics
            .iter()
            .filter(|d| (d.line, d.col) <= (line, col) && (line, col) < (d.end_line, d.end_col.max(d.col + 1)) || (d.line == line && d.end_line == line && d.col == d.end_col && d.col == col))
            .map(|d| {
                let kind = match d.severity { 1 => "error", 2 => "warning", 3 => "info", _ => "hint" };
                format!("{kind}: {}", d.message)
            })
            .collect();
        let path = ed.path.clone();
        let pos = lsp_pos(ed, c, self.lsp.utf8(&path));
        if !diags.is_empty() {
            self.hover = Some(Hover { at: c, range, diags: diags.clone(), text: String::new() });
            self.redraw();
        }
        if is_ident(ed.rope.char(c)) {
            self.hover_req = self.lsp.hover(&path, pos);
            if self.hover_req.is_some() && self.hover.is_none() {
                self.hover_pending = Some(Hover { at: c, range, diags, text: String::new() });
            }
        }
        None
    }

    pub(super) fn draw_hover(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(crate::config::FontArea::Editor);
        let (Some(h), Some(g)) = (&self.hover, self.editor_geom) else { return };
        let Some(ed) = self.files.get(self.active_file) else { return };
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (line, col) = ed.line_col(h.at);
        if line < ed.scroll_y || line >= ed.scroll_y + g.rows {
            return;
        }
        let max_w = ((r.width as f32 * 0.6 / cw) as usize).clamp(30, 90);
        // (text, colour index: 1 red, 3 yellow, 0 normal)
        let mut rows: Vec<(String, u8)> = Vec::new();
        for d in &h.diags {
            let c = if d.starts_with("error") { 1 } else if d.starts_with("warning") { 3 } else { 4 };
            for w in wrap(d, max_w) {
                rows.push((w, c));
            }
        }
        if !h.diags.is_empty() && !h.text.is_empty() {
            rows.push((String::new(), 0));
        }
        for t in h.text.lines() {
            for w in wrap(t, max_w) {
                rows.push((w, 0));
            }
        }
        rows.truncate(18);
        if rows.is_empty() {
            return;
        }
        let w_cells = rows.iter().map(|(t, _)| t.chars().count()).max().unwrap_or(10).min(max_w) + 2;
        let w = w_cells as f32 * cw;
        let pad = 6.0 * l.scale;
        let hgt = rows.len() as f32 * ch + pad * 2.0;
        let dcol = ed.display_col(line, col).saturating_sub(ed.scroll_x) as f32;
        let line_y = g.text.y + (line - ed.scroll_y) as f32 * ch;
        let mut y = line_y - hgt - 2.0 * l.scale;
        if y < l.top {
            y = line_y + ch + 2.0 * l.scale;
        }
        let x = (g.x0 + dcol * cw - cw).min(r.width as f32 - w - 4.0).max(4.0);
        let radius = (6.0 * l.scale).round();
        r.shadow(x, y + 2.0 * l.scale, w, hgt, radius, 8.0 * l.scale, [0.0, 0.0, 0.0, 0.45]);
        r.rrect(x, y, w, hgt, radius, mix(th.sb_bg, th.sb_fg, 0.18));
        r.rrect(x + l.scale, y + l.scale, w - 2.0 * l.scale, hgt - 2.0 * l.scale, radius - l.scale, th.sb_bg);
        for (k, (t, c)) in rows.iter().enumerate() {
            let color = if *c == 0 { th.sb_fg } else { th.ansi[*c as usize] };
            r.text(x + cw, y + pad + k as f32 * ch, t, color, false, w_cells - 2);
        }
    }

    /// Reload files changed on disk (polled once a second).
    pub(super) fn check_files(&mut self) {
        let mut changed = Vec::new();
        for ed in &mut self.files {
            if ed.reload_if_changed() {
                ed.take_changed();
                changed.push((ed.path.clone(), ed.text(), ed.version));
            }
        }
        for (p, t, v) in &changed {
            self.lsp.did_change(p, t, *v);
        }
        if !changed.is_empty() {
            self.redraw();
        }
    }

    pub(super) fn sync_lsp(&mut self) {
        let Some(ed) = self.files.get_mut(self.active_file) else { return };
        if ed.take_changed() {
            let (p, t, v) = (ed.path.clone(), ed.text(), ed.version);
            self.lsp.did_change(&p, &t, v);
        }
    }

    fn keep_cursor_visible(&mut self) {
        let (rows, cols) = self.editor_geom.map(|g| (g.rows, g.cols)).unwrap_or((20, 80));
        if let Some(ed) = self.active_editor() {
            ed.ensure_visible(rows, cols);
        }
    }

    // -------------------------------------------------------- completion

    fn word_items(&self, prefix: &str) -> Vec<CItem> {
        if !self.cfg.editor.word_completion || prefix.chars().count() < 2 {
            return Vec::new();
        }
        let mut words = std::collections::HashSet::new();
        for f in &self.files {
            f.words(&mut words);
        }
        words.remove(prefix);
        words
            .into_iter()
            .filter(|w| fuzzy(w, prefix).is_some())
            .take(400)
            .map(|w| CItem { filter: w.clone(), sort: w.clone(), insert: w.clone(), label: w, detail: None, kind: 0, start: None })
            .collect()
    }

    fn after_edit(&mut self, typed: Option<char>) {
        self.keep_cursor_visible();
        self.sync_lsp();
        let Some(ed) = self.files.get(self.active_file) else { return };
        let path = ed.path.clone();
        let (_, prefix) = ed.prefix();
        // wicterm's own config: its settings, per section, instead of words or a server.
        let settings = self.config_items();
        let in_config = settings.is_some();
        // In the config, `= `, an opening quote or `[` list the setting's values.
        let after_eq = ed.cursor >= 2 && ed.rope.char(ed.cursor - 2) == '=';
        let trigger = typed.filter(|c| match &settings {
            Some(items) => !items.is_empty() && (matches!(c, '"' | '[') || (*c == ' ' && after_eq)),
            None => !is_ident(*c) && self.lsp.is_trigger(&path, *c),
        });
        if typed.is_some_and(is_ident) || trigger.is_some() {
            self.want_completion = true;
            if self.completion.is_none() || trigger.is_some() {
                let all = match settings {
                    Some(items) => items,
                    None => self.word_items(&prefix),
                };
                self.completion = Some(Completion { all, shown: Vec::new(), sel: 0, trigger: trigger.is_some() });
                if in_config && self.completion.as_ref().is_some_and(|c| c.all.is_empty()) {
                    self.completion = None;
                    self.want_completion = false;
                    return;
                }
            }
            let ed = &self.files[self.active_file];
            let utf8 = self.lsp.utf8(&path);
            let pos = lsp_pos(ed, ed.cursor, utf8);
            self.completion_req =
                if in_config { None } else { self.lsp.completion(&path, pos, trigger) };
            self.refilter();
        } else if typed.is_none() && self.completion.is_some() {
            // Backspace: narrow/widen the list with the new prefix.
            if prefix.is_empty() && !self.completion.as_ref().is_some_and(|c| c.trigger) {
                self.close_completion();
            } else {
                self.refilter();
            }
        } else {
            self.close_completion();
        }
    }

    pub(super) fn close_completion(&mut self) {
        self.completion = None;
        self.want_completion = false;
    }

    fn refilter(&mut self) {
        let Some(ed) = self.files.get(self.active_file) else { return };
        let (_, prefix) = ed.prefix();
        let Some(c) = &mut self.completion else { return };
        let mut scored: Vec<(i32, usize)> =
            c.all.iter().enumerate().filter_map(|(i, it)| fuzzy(&it.filter, &prefix).map(|s| (s, i))).collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| c.all[a.1].sort.cmp(&c.all[b.1].sort)));
        c.shown = scored.into_iter().map(|(_, i)| i).take(200).collect();
        c.sel = c.sel.min(c.shown.len().saturating_sub(1));
        // Nothing to show: hide. After a trigger character (`.`) keep waiting,
        // invisibly, for the server's answer.
        if !c.trigger && (c.shown.is_empty() || prefix.is_empty()) {
            self.completion = None;
        }
    }

    fn accept_completion(&mut self) {
        let Some(c) = self.completion.take() else { return };
        self.want_completion = false;
        let Some(&i) = c.shown.get(c.sel) else { return };
        let item = c.all[i].clone();
        let Some(ed) = self.files.get_mut(self.active_file) else { return };
        let (pstart, _) = ed.prefix();
        let line = ed.line_of(ed.cursor);
        let start = item.start.filter(|s| *s <= ed.cursor && ed.line_of(*s) == line).unwrap_or(pstart);
        let cursor = ed.cursor;
        ed.replace_range(start, cursor, &item.insert);
        self.keep_cursor_visible();
        self.sync_lsp();
        self.redraw();
    }

    pub(super) fn on_lsp(&mut self, ev: LspEvent) {
        match ev {
            LspEvent::Completion { id, path, items, utf8 } => {
                // Only the answer to the latest request (older ones are for a stale prefix).
                if !self.want_completion || !self.editor_focused() || self.completion_req != Some(id) {
                    return;
                }
                let Some(ed) = self.files.get(self.active_file).filter(|e| e.path == path) else { return };
                let (_, prefix) = ed.prefix();
                let mut all: Vec<CItem> = items
                    .into_iter()
                    .map(|it| CItem {
                        start: it.range.map(|(s, _)| char_from_lsp(ed, s, utf8)),
                        label: it.label,
                        detail: it.detail,
                        kind: it.kind,
                        filter: it.filter,
                        sort: it.sort,
                        insert: it.insert,
                    })
                    .collect();
                if all.is_empty() {
                    all = self.word_items(&prefix);
                }
                let trigger = self.completion.as_ref().is_some_and(|c| c.trigger);
                self.completion = Some(Completion { all, shown: Vec::new(), sel: 0, trigger });
                self.refilter();
                self.redraw();
            }
            LspEvent::Diagnostics { path, diags, utf8 } => {
                let Some(ed) = self.files.iter_mut().find(|e| e.path == path) else { return };
                let mut out = Vec::new();
                for d in diags {
                    let s = char_from_lsp(ed, d.start, utf8);
                    let e = char_from_lsp(ed, d.end, utf8).max(s);
                    let (line, col) = ed.line_col(s);
                    let (end_line, end_col) = ed.line_col(e);
                    out.push(editor::Diagnostic { line, col, end_line, end_col, severity: d.severity, message: d.message });
                }
                ed.diagnostics = out;
                self.redraw();
            }
            LspEvent::Definition { id, target, utf8 } => {
                if self.def_req != Some(id) {
                    return;
                }
                self.def_req = None;
                let from = self.def_from.take();
                // Already on the declaration: show its usages (as JetBrains, VS Code and Zed do).
                if let (Some((tp, tpos)), Some((fp, fc))) = (&target, &from)
                    && tp == fp
                    && let Some(ed) = self.files.get(self.active_file).filter(|e| &e.path == fp)
                {
                    let (s, e) = ed.word_at(*fc);
                    let t = char_from_lsp(ed, *tpos, utf8);
                    if s < e && (s..=e).contains(&t) {
                        self.find_usages(*fc);
                        return;
                    }
                }
                match target {
                    Some((path, pos)) => self.jump_to(&path, pos, utf8),
                    None => match from {
                        Some((path, c)) => self.goto_definition_scan(&path, c),
                        None => self.toast("no definition found"),
                    },
                }
            }
            LspEvent::References { id, locs, utf8 } => self.on_lsp_references(id, locs, utf8),
            LspEvent::Hover { id, text } => {
                if self.hover_req != Some(id) {
                    return;
                }
                self.hover_req = None;
                let Some(mut h) = self.hover_pending.take().or_else(|| self.hover.take()) else { return };
                h.text = text;
                if !h.text.is_empty() || !h.diags.is_empty() {
                    self.hover = Some(h);
                }
                self.redraw();
            }
            LspEvent::Symbols { id, path, syms, utf8 } => self.on_outline_symbols(id, path, syms, utf8),
            LspEvent::Status(msg) => {
                let mut msg = msg;
                if msg.contains("Unknown binary 'rust-analyzer'") {
                    msg = "rust-analyzer is not installed: run `rustup component add rust-analyzer`".into();
                }
                self.toast(msg)
            }
        }
    }

    // --------------------------------------------------------------- keys

    /// Keys while the editor has focus. Returns true if used.
    pub(super) fn editor_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        if self.md_previewing() {
            return self.md_preview_key(ev);
        }
        let mods = self.mods;
        // ⇧⌘V on a markdown file before the editor reads it as a paste.
        if self.files.get(self.active_file).is_some_and(|e| super::markdown::is_markdown(&e.path))
            && super::input::chord(ev, mods).and_then(|c| self.bindings.get(&c)).is_some_and(|a| a == "toggle_markdown_preview")
        {
            self.toggle_md_preview();
            return true;
        }
        let plain = !mods.super_key() && !mods.control_key() && !mods.alt_key() && !mods.shift_key();
        // ⌘↵ in a .sql file: run the statement on its database connection.
        if mods.super_key() && !mods.shift_key() && matches!(ev.logical_key, Key::Named(NamedKey::Enter)) && self.db_run_editor() {
            return true;
        }
        if let Some(c) = &mut self.completion {
            let n = c.shown.len().max(1);
            match &ev.logical_key {
                Key::Named(NamedKey::ArrowDown) if plain => {
                    c.sel = (c.sel + 1) % n;
                    self.redraw();
                    return true;
                }
                Key::Named(NamedKey::ArrowUp) if plain => {
                    c.sel = (c.sel + n - 1) % n;
                    self.redraw();
                    return true;
                }
                Key::Named(NamedKey::Enter | NamedKey::Tab) if plain => {
                    self.accept_completion();
                    return true;
                }
                Key::Named(NamedKey::Escape) => {
                    self.close_completion();
                    self.redraw();
                    return true;
                }
                _ => {}
            }
        }
        self.hover = None;
        match &ev.logical_key {
            Key::Named(NamedKey::F12) if plain => {
                if let Some(c) = self.files.get(self.active_file).map(|e| e.cursor) {
                    self.goto_definition(c);
                }
                return true;
            }
            Key::Named(NamedKey::Escape) if self.find.is_some() => {
                self.close_find();
                return true;
            }
            _ => {}
        }
        let Some(ed) = self.files.get_mut(self.active_file) else { return false };
        match ed.key(ev, mods) {
            Action::Ignored => false,
            Action::Moved => {
                self.close_completion();
                self.keep_cursor_visible();
                self.redraw();
                true
            }
            Action::Changed { typed } => {
                self.after_edit(typed);
                self.redraw();
                true
            }
        }
    }

    /// An editor command from a menu (see `Editor::command`).
    pub(super) fn editor_command(&mut self, c: char) {
        if self.md_previewing() && c != 'c' {
            return;
        }
        self.focus_editor = true;
        let Some(ed) = self.files.get_mut(self.active_file) else { return };
        match ed.command(c) {
            Action::Ignored => {}
            Action::Moved => {
                self.close_completion();
                self.keep_cursor_visible();
                self.redraw();
            }
            Action::Changed { typed } => {
                self.after_edit(typed);
                self.redraw();
            }
        }
    }

    pub(super) fn editor_insert(&mut self, text: &str) {
        if self.md_previewing() {
            return;
        }
        if let Some(ed) = self.active_editor() {
            ed.insert_all(text);
        }
        let typed = if text.chars().count() == 1 { text.chars().next() } else { None };
        self.after_edit(typed);
        self.redraw();
    }

    // -------------------------------------------------------------- mouse

    /// (line, display column) under the mouse; the column may lie past the line's end.
    pub(super) fn editor_cell_at(&self, x: f32, y: f32) -> Option<(usize, usize)> {
        let g = self.editor_geom?;
        let r = self.r.as_ref()?;
        let (cw, ch) = r.cell(crate::config::FontArea::Editor);
        let ed = self.files.get(self.active_file)?;
        let last = ed.rope.len_lines().saturating_sub(1);
        let line = (ed.scroll_y as isize + ((y - g.text.y) / ch).floor() as isize).clamp(0, last as isize) as usize;
        let dcol = (ed.scroll_x as f32 + ((x - g.x0) / cw).round()).max(0.0) as usize;
        Some((line, dcol))
    }

    pub(super) fn editor_char_at(&self, x: f32, y: f32) -> Option<usize> {
        let g = self.editor_geom?;
        let r = self.r.as_ref()?;
        let (cw, ch) = r.cell(crate::config::FontArea::Editor);
        let ed = self.files.get(self.active_file)?;
        let last = ed.rope.len_lines().saturating_sub(1);
        let line = (ed.scroll_y as isize + ((y - g.text.y) / ch).floor() as isize).clamp(0, last as isize) as usize;
        let dcol = (ed.scroll_x as f32 + ((x - g.x0) / cw).round()).max(0.0) as usize;
        Some(ed.line_start(line) + ed.col_for_display(line, dcol))
    }

    pub(super) fn editor_press(&mut self, x: f32, y: f32) {
        self.focus_editor = true;
        if let Some(f) = &mut self.find {
            f.focus = 2;
        }
        self.close_completion();
        // The gutter: breakpoint on / off.
        if let (Some(g), Some(r)) = (self.editor_geom, self.r.as_ref()) {
            let (cw, ch) = r.cell(crate::config::FontArea::Editor);
            if x >= g.text.x && x < g.x0 - cw * 0.5 && !self.mods.super_key() {
                let hit = self.files.get(self.active_file).and_then(|ed| {
                    let line = ed.scroll_y + ((y - g.text.y) / ch).floor().max(0.0) as usize;
                    (line < ed.rope.len_lines()).then(|| (ed.path.clone(), line))
                });
                if let Some((path, line)) = hit {
                    self.toggle_breakpoint_at(&path, line);
                }
                return;
            }
        }
        let Some(c) = self.editor_char_at(x, y) else { return };
        let count = match self.editor_click {
            Some((t, p, n)) if t.elapsed() < Duration::from_millis(400) && p.abs_diff(c) <= 1 => n % 3 + 1,
            _ => 1,
        };
        self.editor_click = Some((Instant::now(), c, count));
        self.hover = None;
        self.editor_block = None;
        // ⌥-click / ⌥-drag: column selection, one cursor per line.
        if self.mods.alt_key() && !self.mods.super_key() {
            let cell = self.editor_cell_at(x, y);
            if let (Some(cell), Some(ed)) = (cell, self.active_editor()) {
                ed.block_select(cell, cell);
                self.editor_block = Some(cell);
                self.editor_selecting = true;
            }
            self.redraw();
            return;
        }
        if let Some(ed) = self.active_editor() {
            ed.single();
        }
        if self.mods.super_key() {
            if let Some(ed) = self.active_editor() {
                ed.set_cursor(c, false);
            }
            // ⌘⇧-click: find usages; ⌘-click: go to definition.
            if self.mods.shift_key() {
                self.find_usages(c);
            } else {
                self.goto_definition(c);
            }
            self.redraw();
            return;
        }
        let shift = self.mods.shift_key();
        let Some(ed) = self.active_editor() else { return };
        match count {
            2 => {
                let (s, e) = ed.word_at(c);
                ed.anchor = Some(s);
                ed.cursor = e;
            }
            3 => {
                let line = ed.line_of(c);
                ed.anchor = Some(ed.line_start(line));
                ed.cursor = ed.line_start(line + 1).max(ed.line_end(line));
            }
            _ => {
                ed.set_cursor(c, shift);
                self.editor_selecting = true;
            }
        }
        self.redraw();
    }

    pub(super) fn editor_drag(&mut self, x: f32, y: f32) {
        if let Some(from) = self.editor_block {
            let to = self.editor_cell_at(x, y);
            if let (Some(to), Some(ed)) = (to, self.active_editor()) {
                ed.block_select(from, to);
            }
            self.keep_cursor_visible();
            self.redraw();
            return;
        }
        let Some(c) = self.editor_char_at(x, y) else { return };
        if let Some(ed) = self.active_editor() {
            ed.set_cursor(c, true);
        }
        self.keep_cursor_visible();
        self.redraw();
    }

    pub(super) fn editor_scroll(&mut self, lines: i32, horizontal: bool) {
        self.hover = None;
        self.hover_at = None;
        if let Some(p) = self.files.get_mut(self.active_file).and_then(|e| e.preview.as_mut()) {
            if !horizontal {
                let ch = self.r.as_ref().map(|r| r.cell(crate::config::FontArea::Editor).1).unwrap_or(16.0);
                p.scroll_by(-(lines as f32) * ch);
                self.redraw();
            }
            return;
        }
        let Some(ed) = self.active_editor() else { return };
        if horizontal {
            ed.scroll_x = (ed.scroll_x as i32 - lines * 4).max(0) as usize;
        } else {
            let last = ed.rope.len_lines().saturating_sub(1) as i32;
            ed.scroll_y = (ed.scroll_y as i32 - lines).clamp(0, last) as usize;
        }
        self.redraw();
    }

    // ------------------------------------------------------------ drawing

    pub(super) fn draw_editor(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(crate::config::FontArea::Editor);
        let (Some(area), Some(div)) = (l.editor, l.divider) else {
            self.editor_geom = None;
            return;
        };
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (bg, fg, sb_bg, muted, accent) = (th.bg, th.fg, th.sb_bg, th.sb_muted, th.accent);
        let (mx, my) = self.mouse;
        let focused = self.editor_focused() && self.focused;
        r.rect(area.x, area.y, area.w, area.h, bg);

        // ---- tab bar
        // Theme "wicterm" shows the file tabs in the title bar instead.
        let in_titlebar = self.file_tabs_in_titlebar();
        let tb = if in_titlebar { 0.0 } else { (ch * 1.8).round() };
        if !in_titlebar {
            r.rect(area.x, area.y, area.w, tb, sb_bg);
            r.rect(area.x, area.y + tb - l.scale, area.w, l.scale.max(1.0), mix(sb_bg, fg, 0.1));
        }
        let ic = self.icons(r);
        let mut x = area.x;
        let ty = area.y + ((tb - ch) / 2.0).round();
        let names: Vec<(String, bool)> =
            if in_titlebar { Vec::new() } else { self.files.iter().map(|f| (f.name(), f.dirty)).collect() };
        let native = self.style.proportional;
        if native {
            // Theme "nativo": macOS-like tabs, the active one joined to the text.
            x += (cw * 0.6).round();
        }
        for (i, (name, dirty)) in names.iter().enumerate() {
            let label_cells = name.chars().count().min(24);
            let label_w = if native { r.ui_width(name, false).min(cw * 24.0) } else { label_cells as f32 * cw };
            let w = (label_w + 6.0 * cw).round();
            if x + w > area.x + area.w {
                break;
            }
            let rect = Rect { x, y: area.y, w, h: tb - l.scale };
            let active = i == self.active_file;
            let hover = rect.contains(mx, my);
            if active && native {
                let lw = l.scale.max(1.0);
                let top = area.y + (5.0 * l.scale).round();
                let rad = (7.0 * l.scale).round();
                let edge = if focused { with_alpha(accent, 0.55) } else { mix(sb_bg, fg, 0.14) };
                r.rrect_top(rect.x, top, rect.w, area.y + tb - top, rad, edge);
                r.rrect_top(rect.x + lw, top + lw, rect.w - 2.0 * lw, area.y + tb - top, (rad - lw).max(0.0), bg);
            } else if active {
                r.rect(rect.x, rect.y, rect.w, tb, bg);
                if focused {
                    r.rect(rect.x, rect.y, rect.w, (2.0 * l.scale).round(), accent);
                }
            } else if hover && native {
                let top = area.y + (5.0 * l.scale).round();
                r.rrect_top(rect.x, top, rect.w, area.y + tb - top - l.scale, (7.0 * l.scale).round(), mix(sb_bg, fg, 0.05));
            } else if hover {
                r.rect(rect.x, rect.y, rect.w, rect.h, mix(sb_bg, fg, 0.05));
            }
            let (glyph, color) = ic.file(name);
            let icon_color = color.map(parse_color).unwrap_or(muted);
            r.text(x + cw, ty, glyph, icon_color, false, 1);
            let name_color = if active { fg } else { muted };
            if native {
                r.ui_text(x + cw * 3.0, ty, name, name_color, false, label_w);
            } else {
                r.text(x + cw * 3.0, ty, name, name_color, false, label_cells);
            }
            let close = Rect { x: x + w - cw * 2.4, y: area.y + (tb - ch) / 2.0, w: cw * 1.8, h: ch };
            let over = close.contains(mx, my);
            if over {
                r.rrect(close.x, close.y, close.w, close.h, (4.0 * l.scale).round(), mix(sb_bg, fg, 0.12));
            }
            if *dirty && !over {
                r.text(close.x + (close.w - cw) / 2.0, ty, "●", fg, false, 1);
            } else if hover || active {
                r.text(close.x + (close.w - cw) / 2.0, ty, "×", if over { fg } else { muted }, false, 1);
            }
            self.hits.push((rect, Hit::FileTab(i)));
            self.hits.push((close, Hit::FileTabClose(i)));
            // Separator between inactive tabs.
            if !native {
                r.rect(x + w - l.scale, area.y + tb * 0.25, l.scale.max(1.0), tb * 0.5, mix(sb_bg, fg, 0.1));
            }
            x += w + if native { (2.0 * l.scale).round() } else { 0.0 };
        }

        // ---- footer (status of the file)
        let fh = (ch * 1.35).round();
        let footer = Rect { x: area.x, y: area.y + area.h - fh, w: area.w, h: fh };
        // ---- find bar
        let fb = self.find_bar_height(ch);
        if fb > 0.0 {
            self.find_refresh();
            self.draw_find(r, l, area.x, area.y + tb, area.w);
        }
        let marks: Vec<(usize, usize)> = self.find.as_ref().map(|f| f.matches.clone()).unwrap_or_default();
        // ---- text
        let top = tb + fb;
        let text = Rect { x: area.x, y: area.y + top + ch * 0.25, w: area.w, h: (footer.y - area.y - top - ch * 0.25).max(ch) };
        let rows = (text.h / ch).floor().max(1.0) as usize;
        if self.files.get(self.active_file).is_some_and(|e| e.preview.is_some()) {
            self.editor_geom = None;
            let view = Rect { x: area.x, y: area.y + top, w: area.w, h: footer.y - area.y - top };
            self.draw_md_preview(r, l, view, footer);
            self.draw_editor_divider(r, l, div);
            return;
        }
        // Breakpoints follow the lines that edits moved.
        if let Some(ed) = self.files.get_mut(self.active_file).filter(|ed| !ed.line_shifts.is_empty()) {
            let shifts = std::mem::take(&mut ed.line_shifts);
            let path = ed.path.clone();
            self.debug_shift_lines(&path, shifts);
        }
        let ed_path = match self.files.get(self.active_file) {
            Some(ed) => ed.path.clone(),
            None => return,
        };
        let bps = self.debug.lines(&ed_path).cloned().unwrap_or_default();
        let exec = self.debug.exec.as_ref().filter(|(p, _)| *p == ed_path).map(|(_, l)| *l);
        // Uncommitted changes (against HEAD), VS Code style.
        let sy = self.files.get(self.active_file).map(|e| e.scroll_y.min(e.rope.len_lines().saturating_sub(1))).unwrap_or(0);
        let gmarks = self.git_gutter(sy, sy + rows);
        let th = &self.theme;
        let Some(ed) = self.files.get_mut(self.active_file) else { return };
        let digits = ed.rope.len_lines().to_string().len().max(3);
        let gutter = (digits as f32 + 3.0) * cw;
        let x0 = text.x + gutter;
        let cols = ((text.w - gutter - cw) / cw).floor().max(4.0) as usize;
        ed.page = rows;
        self.editor_geom = Some(EditorGeom { text, x0, rows, cols });
        let ed = self.files.get_mut(self.active_file).unwrap();
        let (cur_line, cur_col) = ed.line_col(ed.cursor);
        let sel = ed.selection();
        let ranges = ed.ranges();
        let carets: Vec<usize> = ed.sels().iter().map(|s| s.cursor).collect();
        let default_fg = ed.hl.foreground().unwrap_or(fg);
        let sel_color = th.selection;
        let line_hl = mix(bg, fg, 0.045);
        let red = th.ansi[1];
        let yellow = th.ansi[3];
        let blue = th.ansi[4];
        let n_lines = ed.rope.len_lines();
        ed.scroll_y = ed.scroll_y.min(n_lines.saturating_sub(1));
        let inline = self.debug.inline_values(&ed.path, &ed.rope, ed.scroll_y, ed.scroll_y + rows);
        let gutter_hover = mx >= text.x && mx < x0 - cw * 0.5 && my >= text.y && my < text.y + text.h;
        let dot = (ch * 0.62).min(cw * 1.5).round();
        // An agent's proposed change is drawn instead of the text (agent.rs).
        let reviewing = self.reviews.iter().any(|rv| rv.path == ed.path);
        let rows_drawn = if reviewing { 0 } else { rows };
        for k in 0..rows_drawn {
            let line = ed.scroll_y + k;
            if line >= n_lines || (line == n_lines - 1 && ed.line_len(line) == 0 && line > 0 && line != cur_line) {
                break;
            }
            let y = text.y + k as f32 * ch;
            if line == cur_line && sel.is_none() {
                r.rect(text.x, y, text.w, ch, line_hl);
            }
            // Breakpoint line (faint red), line about to run (blue).
            if Some(line) == exec {
                r.rect(text.x, y, text.w, ch, with_alpha(blue, 0.24));
            } else if bps.contains(&line) {
                r.rect(x0 - cw * 0.5, y, text.w - (x0 - text.x) + cw * 0.5, ch, with_alpha(red, 0.10));
            }
            {
                let (dx, dy) = (x0 - cw * 0.55 - dot, y + ((ch - dot) / 2.0).round());
                if bps.contains(&line) {
                    r.rrect(dx, dy, dot, dot, dot / 2.0, red);
                } else if gutter_hover && my >= y && my < y + ch {
                    r.rrect(dx, dy, dot, dot, dot / 2.0, with_alpha(red, 0.35));
                }
                if Some(line) == exec {
                    let c = if bps.contains(&line) { fg } else { blue };
                    r.text(dx + (dot - cw) / 2.0, y, "▶", c, false, 1);
                }
            }
            // Change bar between the breakpoint dot and the text: green added,
            // blue modified, a red wedge where lines were deleted.
            if let Some(&m) = gmarks.get(k).filter(|&&m| m != 0) {
                let bw = (cw * 0.24).round().max(2.0 * l.scale).max(1.0);
                let bx = (x0 - cw * 0.45).round();
                if m & git::LINE_ADD != 0 {
                    r.rect(bx, y, bw, ch, th.ansi[2]);
                } else if m & git::LINE_MOD != 0 {
                    r.rect(bx, y, bw, ch, th.ansi[4]);
                }
                let dh = (ch * 0.2).round().max(2.0 * l.scale);
                let (dx, dw) = (bx - (cw * 0.12).round(), bw + (cw * 0.24).round());
                if m & git::LINE_DEL_ABOVE != 0 {
                    r.rect(dx, y - dh / 2.0, dw, dh, red);
                }
                if m & git::LINE_DEL_BELOW != 0 {
                    r.rect(dx, y + ch - dh / 2.0, dw, dh, red);
                }
            }
            // Line number (+ diagnostic marker).
            let num = (line + 1).to_string();
            let nc = if line == cur_line { fg } else { muted };
            r.text(text.x + (digits - num.len() + 1) as f32 * cw, y, &num, nc, false, num.len());
            let worst = ed.diagnostics.iter().filter(|d| d.line <= line && d.end_line >= line).map(|d| d.severity).min();
            if let Some(sev) = worst {
                let c = match sev { 1 => red, 2 => yellow, _ => blue };
                r.rrect(text.x + cw * 0.3, y + ch * 0.3, cw * 0.5, ch * 0.4, cw * 0.25, c);
            }
            let ls = ed.line_start(line);
            let len = ed.line_len(line);
            // Selections (one per cursor).
            for &(s, e) in &ranges {
                let le = ls + len;
                if s <= le && e > ls || (s <= ls && e > ls) {
                    let a = s.max(ls) - ls;
                    let b = e.min(le + 1).saturating_sub(ls);
                    let da = ed.display_col(line, a) as f32 - ed.scroll_x as f32;
                    let mut db = ed.display_col(line, b.min(len)) as f32 - ed.scroll_x as f32;
                    if e > le {
                        db += 1.0; // selected line break
                    }
                    let (da, db) = (da.max(0.0), db.min(cols as f32));
                    if db > da {
                        r.rect(x0 + da * cw, y, (db - da) * cw, ch, sel_color);
                    }
                }
            }
            // Find matches.
            let le = ls + len;
            let mut mi = marks.partition_point(|m| m.1 <= ls);
            while let Some(&(s, e)) = marks.get(mi) {
                if s > le {
                    break;
                }
                let a = ed.display_col(line, s.max(ls) - ls) as f32 - ed.scroll_x as f32;
                let b = ed.display_col(line, e.min(le) - ls) as f32 - ed.scroll_x as f32;
                let (a, b) = (a.max(0.0), b.min(cols as f32));
                if b > a {
                    r.rrect(x0 + a * cw, y, (b - a) * cw, ch, (2.0 * l.scale).round(), with_alpha(yellow, 0.28));
                }
                mi += 1;
            }
            // Text, coloured by syntax spans.
            let spans = ed.hl.line(&ed.rope, line).to_vec();
            let mut d = 0usize; // display column
            let mut run = String::new();
            let mut run_x = 0usize;
            let mut style: Option<(Rgba, bool)> = None;
            let mut si = 0;
            let flush = |r: &mut Renderer, run: &mut String, run_x: usize, style: Option<(Rgba, bool)>| {
                if !run.is_empty() {
                    let (c, b) = style.unwrap_or((default_fg, false));
                    let start = run_x.saturating_sub(ed.scroll_x);
                    r.text(x0 + start as f32 * cw, y, run, c, b, cols.saturating_sub(start));
                    run.clear();
                }
            };
            for (i, c) in ed.rope.line(line).chars().take(len).enumerate() {
                while si < spans.len() && spans[si].end <= i {
                    si += 1;
                }
                let st = spans.get(si).filter(|s| s.start <= i).map(|s| (s.color, s.bold)).unwrap_or((default_fg, false));
                let w = if c == '\t' { ed.tab_width - d % ed.tab_width } else { char_width(c).max(1) };
                if d + w <= ed.scroll_x {
                    d += w;
                    continue;
                }
                if d >= ed.scroll_x + cols {
                    break;
                }
                if style != Some(st) {
                    flush(r, &mut run, run_x, style);
                    style = Some(st);
                    run_x = d.max(ed.scroll_x);
                }
                if c == '\t' {
                    for _ in 0..w {
                        run.push(' ');
                    }
                } else {
                    run.push(c);
                }
                d += w;
            }
            flush(r, &mut run, run_x, style);
            // Debugger: values of the variables this line uses.
            if let Some(vals) = inline.get(&line) {
                let end = ed.display_col(line, len).saturating_sub(ed.scroll_x) + 3;
                if end + 4 < cols {
                    r.text(x0 + end as f32 * cw, y, vals, mix(muted, blue, 0.35), false, cols - end);
                }
            }
            // Diagnostic underlines.
            for diag in ed.diagnostics.iter().filter(|dg| dg.line <= line && dg.end_line >= line) {
                let a = if diag.line == line { diag.col } else { 0 };
                let mut b = if diag.end_line == line { diag.end_col } else { len };
                if b <= a {
                    b = (a + 1).min(len.max(a + 1));
                }
                let da = ed.display_col(line, a).saturating_sub(ed.scroll_x) as f32;
                let db = (ed.display_col(line, b.min(len)).max(ed.display_col(line, a) + 1)).saturating_sub(ed.scroll_x) as f32;
                let c = match diag.severity { 1 => red, 2 => yellow, _ => blue };
                r.rect_top(x0 + da * cw, y + ch - (2.0 * l.scale).round(), (db - da).max(1.0) * cw, (1.5 * l.scale).round().max(1.0), c);
            }
        }
        // Cursors.
        for &caret in carets.iter().filter(|_| !reviewing) {
            let (line, col) = ed.line_col(caret);
            if line < ed.scroll_y || line >= ed.scroll_y + rows {
                continue;
            }
            let dc = ed.display_col(line, col) as f32 - ed.scroll_x as f32;
            if dc >= 0.0 && (dc as usize) <= cols {
                let y = text.y + (line - ed.scroll_y) as f32 * ch;
                let c = if focused { th.cursor } else { with_alpha(muted, 0.6) };
                r.rect_top(x0 + dc * cw, y, (2.0 * l.scale).round(), ch, c);
                if caret == ed.cursor {
                    self.ime_spots.1 = Some((x0 + dc * cw, y, r.glyphs.cur));
                }
            }
        }
        // Footer: position, language, server, diagnostic under the cursor.
        r.rect(footer.x, footer.y, footer.w, footer.h, sb_bg);
        let fy = footer.y + ((fh - ch) / 2.0).round();
        let lang = ed.hl.syntax_name().to_string();
        let path = ed.path.clone();
        let msg = ed
            .diagnostics
            .iter()
            .filter(|d| d.line <= cur_line && d.end_line >= cur_line)
            .min_by_key(|d| d.severity)
            .map(|d| (d.severity, d.message.lines().next().unwrap_or("").to_string()));
        let mut pos = format!("Ln {}, Col {}", cur_line + 1, ed.display_col(cur_line, cur_col) + 1);
        if carets.len() > 1 {
            pos = format!("{} cursors · {pos}", carets.len());
        }
        let server = self.lsp.server_name(&path);
        let alive = server.is_some();
        let mut fx = footer.x + cw;
        let total = (footer.w / cw) as usize;
        fx += r.label(fx, fy, &pos, muted, false, 36) + 3.0 * cw;
        fx += r.label(fx, fy, &lang, muted, false, 20) + 3.0 * cw;
        let srv = match server {
            Some(s) => format!("● {s}"),
            None => "○ no language server".into(),
        };
        fx += r.label(fx, fy, &srv, if alive { th.ansi[2] } else { muted }, false, 28) + 3.0 * cw;
        if let Some((sev, m)) = msg {
            let c = match sev { 1 => red, 2 => yellow, _ => blue };
            let room = total.saturating_sub(((fx - footer.x) / cw) as usize + 1);
            r.label(fx, fy, &m, c, false, room);
        }
        self.draw_md_button(r, footer, false);
        self.draw_editor_divider(r, l, div);
    }

    /// The bar between editor and terminal (or the one that brings the terminal back).
    fn draw_editor_divider(&mut self, r: &mut Renderer, l: &Layout, div: Rect) {
        let th = &self.theme;
        let (sb_bg, fg, muted, accent) = (th.sb_bg, th.fg, th.sb_muted, th.accent);
        let (mx, my) = self.mouse;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        if l.term_hidden {
            // Terminal hidden: a bar that brings it back.
            let hover = div.contains(mx, my);
            r.rect(div.x, div.y, div.w, div.h, if hover { mix(sb_bg, fg, 0.08) } else { sb_bg });
            r.rect(div.x, div.y, div.w, l.scale.max(1.0), mix(sb_bg, fg, 0.15));
            let ty = div.y + ((div.h - ch) / 2.0).round();
            let label = "▸ Terminal";
            let c = if hover { fg } else { muted };
            let used = r.text(div.x + cw, ty, label, c, false, 20);
            let key = self.shortcut_for("toggle_terminal");
            if !key.is_empty() {
                r.text(div.x + (used as f32 + 2.0) * cw, ty, &key, with_alpha(muted, 0.7), false, 16);
            }
            self.hits.push((div, Hit::Divider));
            return;
        }
        // Divider to the terminal (drag to resize, double-click to hide it).
        let hover = div.contains(mx, my) || self.split_drag;
        r.rect(div.x, div.y, div.w, div.h, sb_bg);
        let lc = if hover { accent } else { mix(sb_bg, fg, 0.15) };
        r.rect(div.x, div.y + (div.h / 2.0).floor(), div.w, l.scale.max(1.0), lc);
        self.hits.push((div, Hit::Divider));
    }

    /// The active markdown file, rendered, with its footer.
    fn draw_md_preview(&mut self, r: &mut Renderer, l: &Layout, view: Rect, footer: Rect) {
        let bg = self.theme.bg;
        let mut hits = Vec::new();
        if let Some(Editor { preview: Some(p), rope, version, path, .. }) = self.files.get_mut(self.active_file) {
            let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
            p.draw(r, view, l.scale, bg, rope, *version, &dir, &mut hits);
        }
        self.hits.extend(hits);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        r.rect(footer.x, footer.y, footer.w, footer.h, th.sb_bg);
        let fy = footer.y + ((footer.h - ch) / 2.0).round();
        let mode = if super::markdown::is_dark(th.bg) { "Markdown preview · GitHub dark" } else { "Markdown preview · GitHub light" };
        r.text(footer.x + cw, fy, mode, th.sb_muted, false, 40);
        self.draw_md_button(r, footer, true);
    }

    /// "Preview" / "Source" switch at the right of a markdown file's footer.
    fn draw_md_button(&mut self, r: &mut Renderer, footer: Rect, previewing: bool) {
        let Some(ed) = self.files.get(self.active_file) else { return };
        if !super::markdown::is_markdown(&ed.path) {
            return;
        }
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let key = self.shortcut_for("toggle_markdown_preview");
        let label = if previewing { "Source" } else { "Preview" };
        let text = if key.is_empty() { label.to_string() } else { format!("{label}  {key}") };
        let n = text.chars().count();
        let w = (n as f32 + 2.0) * cw;
        let rect = Rect { x: footer.x + footer.w - w - cw, y: footer.y + 2.0, w, h: footer.h - 4.0 };
        let hover = rect.contains(self.mouse.0, self.mouse.1);
        let bgc = if hover { mix(th.sb_bg, th.fg, 0.14) } else { mix(th.sb_bg, th.fg, 0.07) };
        r.rrect(rect.x, rect.y, rect.w, rect.h, (rect.h / 2.0).round(), bgc);
        let fy = footer.y + ((footer.h - ch) / 2.0).round();
        let used = r.text(rect.x + cw, fy, label, th.accent, false, n);
        if !key.is_empty() {
            r.text(rect.x + (used as f32 + 3.0) * cw, fy, &key, th.sb_muted, false, n);
        }
        self.hits.push((rect, Hit::Action("toggle_markdown_preview")));
    }

    /// ⇧⌘V: show the active markdown file rendered, or as text again.
    pub(super) fn toggle_md_preview(&mut self) {
        let Some(ed) = self.files.get_mut(self.active_file) else { return };
        if !super::markdown::is_markdown(&ed.path) {
            self.toast("The preview is for markdown files (.md)");
            return;
        }
        if ed.preview.take().is_none() {
            ed.preview = Some(Box::default());
        }
        self.focus_editor = true;
        self.close_completion();
        self.redraw();
    }

    pub(super) fn md_previewing(&self) -> bool {
        self.files.get(self.active_file).is_some_and(|e| e.preview.is_some())
    }

    /// A link clicked in the preview: anchors scroll, web links open in the
    /// browser, relative paths open in the editor (markdown ones rendered).
    pub(super) fn md_open_link(&mut self, url: &str) {
        let url = url.trim();
        if let Some(anchor) = url.strip_prefix('#') {
            if let Some(p) = self.files.get_mut(self.active_file).and_then(|e| e.preview.as_mut()) {
                p.jump(anchor);
            }
            self.redraw();
            return;
        }
        if url.contains("://") || url.starts_with("mailto:") {
            let _ = std::process::Command::new("open").arg(url).spawn();
            return;
        }
        let Some(dir) = self.files.get(self.active_file).and_then(|e| e.path.parent().map(Path::to_path_buf)) else { return };
        let (file, anchor) = match url.split_once('#') {
            Some((f, a)) => (f, Some(a)),
            None => (url, None),
        };
        let path = if let Some(abs) = file.strip_prefix('/') {
            dir.ancestors().find(|d| d.join(".git").exists()).unwrap_or(&dir).join(abs)
        } else {
            dir.join(file)
        };
        if path.is_dir() {
            let _ = std::process::Command::new("open").arg(&path).spawn();
            return;
        }
        if !path.exists() {
            self.toast(format!("Not found: {}", path.display()));
            return;
        }
        if !super::markdown::is_markdown(&path) && !self.open_file(&path) {
            let _ = std::process::Command::new("open").arg(&path).spawn();
            return;
        }
        if super::markdown::is_markdown(&path) && self.open_file(&path) {
            if let Some(ed) = self.files.get_mut(self.active_file) {
                let p = ed.preview.get_or_insert_with(Default::default);
                if let Some(a) = anchor {
                    p.jump(a);
                }
            }
        }
        self.redraw();
    }

    /// Keys while the preview is shown: scrolling; nothing edits the text.
    fn md_preview_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        let mods = self.mods;
        if mods.super_key() || mods.control_key() {
            // Bound chords run (⇧⌘V back to the text…), except editing ones.
            let bound = super::input::chord(ev, mods).and_then(|c| self.bindings.get(&c).cloned());
            return !bound.is_some_and(|a| !matches!(a.as_str(), "paste" | "copy"));
        }
        let line = self.r.as_ref().map(|r| r.cell(crate::config::FontArea::Editor).1).unwrap_or(16.0) * 2.0;
        let Some(p) = self.files.get_mut(self.active_file).and_then(|e| e.preview.as_mut()) else { return false };
        let page = (p.page - line).max(line);
        match &ev.logical_key {
            Key::Named(NamedKey::ArrowDown) => p.scroll_by(line),
            Key::Named(NamedKey::ArrowUp) => p.scroll_by(-line),
            Key::Named(NamedKey::PageDown) => p.scroll_by(page),
            Key::Named(NamedKey::PageUp) => p.scroll_by(-page),
            Key::Named(NamedKey::Space) => p.scroll_by(if mods.shift_key() { -page } else { page }),
            Key::Named(NamedKey::Home) => p.scroll = 0.0,
            Key::Named(NamedKey::End) => p.scroll = f32::MAX,
            Key::Named(NamedKey::Escape) => return false,
            _ => return true,
        }
        self.redraw();
        true
    }

    pub(super) fn draw_completion(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(crate::config::FontArea::Editor);
        let (Some(c), Some(g)) = (&self.completion, self.editor_geom) else { return };
        if !self.editor_focused() || c.shown.is_empty() {
            return;
        }
        let Some(ed) = self.files.get(self.active_file) else { return };
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (pstart, _) = ed.prefix();
        let (line, col) = ed.line_col(pstart);
        if line < ed.scroll_y || line >= ed.scroll_y + g.rows {
            return;
        }
        let max_rows = 10usize;
        let first = c.sel.saturating_sub(max_rows - 1);
        let visible: Vec<usize> = c.shown.iter().skip(first).take(max_rows).copied().collect();
        let label_w = visible.iter().map(|&i| c.all[i].label.chars().count()).max().unwrap_or(4).clamp(8, 40);
        let detail_w = visible
            .iter()
            .filter_map(|&i| c.all[i].detail.as_ref().map(|d| d.chars().count()))
            .max()
            .unwrap_or(0)
            .min(30);
        let cols = 3 + label_w + if detail_w > 0 { detail_w + 2 } else { 0 } + 1;
        let w = cols as f32 * cw;
        let row_h = (ch * 1.15).round();
        let h = row_h * visible.len() as f32 + 8.0 * l.scale;
        let dcol = ed.display_col(line, col).saturating_sub(ed.scroll_x) as f32;
        let mut x = g.x0 + dcol * cw - 3.0 * cw;
        let line_y = g.text.y + (line - ed.scroll_y) as f32 * ch;
        let mut y = line_y + ch + 2.0 * l.scale;
        if y + h > r.height as f32 - 4.0 {
            y = line_y - h - 2.0 * l.scale;
        }
        x = x.min(r.width as f32 - w - 4.0).max(4.0);
        let radius = (6.0 * l.scale).round();
        r.shadow(x, y + 2.0 * l.scale, w, h, radius, 8.0 * l.scale, [0.0, 0.0, 0.0, 0.45]);
        r.rrect(x, y, w, h, radius, mix(th.sb_bg, th.sb_fg, 0.18));
        r.rrect(x + l.scale, y + l.scale, w - 2.0 * l.scale, h - 2.0 * l.scale, radius - l.scale, th.sb_bg);
        for (k, &i) in visible.iter().enumerate() {
            let it = &c.all[i];
            let ry = y + 4.0 * l.scale + k as f32 * row_h;
            let selected = first + k == c.sel;
            let rect = Rect { x: x + 3.0 * l.scale, y: ry, w: w - 6.0 * l.scale, h: row_h };
            if selected {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (4.0 * l.scale).round(), th.sb_active);
            }
            let ty = ry + ((row_h - ch) / 2.0).round();
            let (badge, ci) = kind_badge(it.kind);
            let bc = if ci == 8 { th.sb_muted } else { th.ansi[ci] };
            r.text(x + cw, ty, badge, bc, true, 1);
            r.text(x + 3.0 * cw, ty, &it.label, if selected { th.fg } else { th.sb_fg }, selected, label_w);
            if let (Some(d), true) = (&it.detail, detail_w > 0) {
                let n = d.chars().count().min(detail_w);
                r.text(x + (cols - 1 - n) as f32 * cw, ty, d, th.sb_muted, false, n);
            }
            self.hits.push((rect, Hit::CompletionItem(first + k)));
        }
    }

    pub(super) fn click_completion(&mut self, i: usize) {
        if let Some(c) = &mut self.completion {
            c.sel = i;
        }
        self.accept_completion();
    }

    // --------------------------------------------------------- quick open

    pub(super) fn open_quick(&mut self) {
        let root = self
            .tree
            .root
            .clone()
            .or_else(|| self.files.get(self.active_file).and_then(|f| f.path.parent().map(Path::to_path_buf)))
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| "/".into()));
        self.quick = Some(QuickOpen { query: TextField::default(), root, files: Vec::new(), sel: 0, loaded: false, icons: false, symbols: Vec::new() });
        self.ensure_quick_files();
        self.redraw();
    }

    /// True while the box lists project symbols (query starts with `#`).
    fn quick_is_symbols(q: &QuickOpen) -> bool {
        !q.icons && q.query.text().starts_with('#')
    }

    /// Go to symbol: ask the index for the query, on a background thread
    /// (a big project has millions of symbols; typing must not wait).
    fn quick_symbols(&mut self) {
        let Some(q) = &mut self.quick else { return };
        if !Self::quick_is_symbols(q) {
            return;
        }
        let query = q.query.text()[1..].trim().to_string();
        let Some(ix) = super::index::lookup(&q.root).filter(|_| !query.is_empty()) else {
            q.symbols.clear();
            return;
        };
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let hits = ix.symbols_like(&query, 5000);
            let _ = proxy.send_event(UserEvent::Symbols(query, hits));
        });
    }

    /// Symbols found for `query` (dropped if the box asks for something else now).
    pub(super) fn on_symbols(&mut self, query: String, hits: Vec<super::index::SymHit>) {
        let Some(q) = &mut self.quick else { return };
        if Self::quick_is_symbols(q) && q.query.text()[1..].trim() == query {
            q.symbols = hits;
            self.redraw();
        }
    }

    /// True while the box lists commands (query starts with `>`) or icons.
    fn quick_is_palette(q: &QuickOpen) -> bool {
        q.icons || q.query.text().starts_with('>')
    }

    /// List the files under the root the first time they are needed.
    fn ensure_quick_files(&mut self) {
        let Some(q) = &mut self.quick else { return };
        if q.loaded || Self::quick_is_palette(q) || Self::quick_is_symbols(q) {
            return;
        }
        q.loaded = true;
        let root = q.root.clone();
        // The project index has the list already.
        if let Some(ix) = super::index::lookup(&root) {
            q.files = ix.files_under(&root);
            return;
        }
        let exclude = self.tree.exclude().clone();
        let mut files = Vec::new();
        let mut stack = vec![root.clone()];
        const SKIP: &[&str] = &[".git", "target", "node_modules", ".venv", "venv", "__pycache__", "dist", "build", ".next", ".cache", "Library"];
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(ft) = e.file_type() else { continue };
                if exclude.hides(&e.path(), &name, ft.is_dir()) {
                    continue;
                }
                if ft.is_dir() {
                    if !SKIP.contains(&name.as_str()) && !(name.starts_with('.') && name != ".github") {
                        stack.push(e.path());
                    }
                } else if ft.is_file() {
                    if let Ok(rel) = e.path().strip_prefix(&root) {
                        files.push(rel.to_string_lossy().into_owned());
                    }
                }
            }
            if files.len() > 30_000 {
                break;
            }
        }
        files.sort();
        q.files = files;
    }

    pub(super) fn quick_matches(&self) -> Vec<QuickItem> {
        let Some(q) = &self.quick else { return vec![] };
        let text = q.query.text();
        if Self::quick_is_palette(q) {
            let query = if q.icons { text.trim() } else { text[1..].trim() };
            let mut scored: Vec<(i32, usize, super::palette::Entry)> = self
                .palette_entries()
                .into_iter()
                .enumerate()
                .filter_map(|(i, e)| {
                    // Match the words after "Category: " first, then the whole label.
                    let tail = e.label.split_once(": ").map(|(_, t)| t).unwrap_or(&e.label);
                    let s = fuzzy(tail, query).map(|s| s + 200).or_else(|| fuzzy(&e.label, query))?;
                    Some((s, i, e))
                })
                .collect();
            if !query.is_empty() {
                scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            }
            return scored.into_iter().map(|(_, _, e)| QuickItem::Cmd(e)).collect();
        }
        if Self::quick_is_symbols(q) {
            let query = text[1..].trim();
            let mut scored: Vec<(i32, &super::index::SymHit)> = q
                .symbols
                .iter()
                .filter_map(|s| {
                    let exact = if s.name == query { 1000 } else if s.name.eq_ignore_ascii_case(query) { 500 } else { 0 };
                    Some((fuzzy(&s.name, query)? + exact, s))
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.len().cmp(&b.1.name.len())).then_with(|| a.1.path.cmp(&b.1.path)));
            return scored.into_iter().take(200).map(|(_, s)| QuickItem::Symbol(s.clone())).collect();
        }
        let query = text;
        let mut scored: Vec<(i32, &String)> = q
            .files
            .iter()
            .filter_map(|f| {
                let base = f.rsplit('/').next().unwrap_or(f);
                let s = fuzzy(base, &query).map(|s| s + 200).or_else(|| fuzzy(f, &query))?;
                Some((s, f))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())));
        scored.into_iter().take(200).map(|(_, f)| QuickItem::File(f.clone())).collect()
    }

    pub(super) fn quick_key(&mut self, ev: &winit::event::KeyEvent) {
        let matches = self.quick_matches();
        let n = matches.len();
        let Some(q) = &mut self.quick else { return };
        let icons = q.icons;
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.quick = None;
                if icons {
                    self.apply_icon(); // drop the preview
                }
            }
            Key::Named(NamedKey::ArrowDown) | Key::Named(NamedKey::ArrowUp) => {
                q.sel = if matches!(ev.logical_key, Key::Named(NamedKey::ArrowDown)) {
                    (q.sel + 1).min(n.saturating_sub(1))
                } else {
                    q.sel.saturating_sub(1)
                };
                let sel = q.sel;
                if let Some(QuickItem::Cmd(e)) = matches.get(sel) {
                    self.palette_preview(Some(&e.cmd));
                }
            }
            Key::Named(NamedKey::Enter) => self.quick_open_selected(None),
            _ => {}
        }
        self.redraw();
    }

    pub(super) fn quick_open_selected(&mut self, i: Option<usize>) {
        let matches = self.quick_matches();
        let Some(q) = &self.quick else { return };
        let k = i.unwrap_or(q.sel);
        match matches.into_iter().nth(k) {
            Some(QuickItem::File(f)) => {
                let path = q.root.join(f);
                self.quick = None;
                self.open_file(&path);
            }
            Some(QuickItem::Symbol(s)) => {
                self.quick = None;
                if self.open_file(&s.path) {
                    self.jump_to(&s.path, (s.line as u32, s.col as u32), false);
                }
            }
            Some(QuickItem::Cmd(e)) => self.run_palette(e.cmd),
            None => {}
        }
        self.redraw();
    }

    pub(super) fn quick_query_changed(&mut self) {
        if let Some(q) = &mut self.quick {
            q.sel = 0;
        }
        self.ensure_quick_files();
        self.quick_symbols();
    }

    pub(super) fn draw_quick(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(crate::config::FontArea::Ui);
        if self.quick.is_none() {
            return;
        }
        let matches = self.quick_matches();
        let q = self.quick.as_ref().unwrap();
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let w = (r.width as f32 * 0.6).clamp(cw * 40.0, cw * 100.0);
        let cols = (w / cw) as usize - 2;
        let shown = 14usize;
        let x = (r.width as f32 - w) / 2.0;
        let y = l.top + ch * 2.0;
        let row_h = (ch * 1.3).round();
        let h = ch * 2.6 + row_h * shown.min(matches.len().max(1)) as f32 + ch * 0.5;
        let radius = (8.0 * l.scale).round();
        r.shadow(x, y + 2.0 * l.scale, w, h, radius, 10.0 * l.scale, [0.0, 0.0, 0.0, 0.5]);
        r.rrect(x, y, w, h, radius, mix(th.sb_bg, th.sb_fg, 0.2));
        r.rrect(x + l.scale, y + l.scale, w - 2.0 * l.scale, h - 2.0 * l.scale, radius - l.scale, th.sb_bg);
        let x0 = x + cw;
        let ty = y + ch * 0.6;
        let palette = Self::quick_is_palette(q);
        let title = if q.icons {
            "App Icon "
        } else if palette || Self::quick_is_symbols(q) {
            ""
        } else {
            "Open "
        };
        let used = r.text(x0, ty, title, th.sb_fg, true, cols);
        q.query.draw(r, x0 + used as f32 * cw, ty, cols.saturating_sub(used + 2), th.accent, th.accent, false);
        let mut ry = y + ch * 2.1;
        if matches.is_empty() {
            let msg = if palette {
                "no matching commands"
            } else if Self::quick_is_symbols(q) {
                if super::index::lookup(&q.root).is_none() {
                    "go to symbol needs a wicterm project (its index)"
                } else if q.query.text().len() < 2 {
                    "type a symbol name"
                } else {
                    "no matching symbols"
                }
            } else if q.files.is_empty() {
                "no files"
            } else {
                "no matches"
            };
            r.text(x0, ry, msg, th.sb_muted, false, cols);
        }
        let first = q.sel.saturating_sub(shown - 1);
        let ic = self.icons(r);
        let mut hits = Vec::new();
        for (k, item) in matches.iter().enumerate().skip(first).take(shown) {
            let rect = Rect { x: x + 4.0 * l.scale, y: ry, w: w - 8.0 * l.scale, h: row_h };
            if k == q.sel {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * l.scale).round(), th.sb_active);
            }
            let ty = ry + ((row_h - ch) / 2.0).round();
            let f = match item {
                QuickItem::Cmd(e) => {
                    let dn = e.detail.chars().count();
                    let room = cols.saturating_sub(dn + 3);
                    // "Category: " muted, the command itself in full colour.
                    let (cat, name) = match e.label.split_once(": ") {
                        Some((c, n)) => (format!("{c}: "), n.to_string()),
                        None => (String::new(), e.label.clone()),
                    };
                    let used = r.text(x0, ty, &cat, th.sb_muted, false, room);
                    r.text(x0 + used as f32 * cw, ty, &name, th.sb_fg, k == q.sel, room.saturating_sub(used));
                    if dn > 0 {
                        r.text(x0 + (cols - dn - 1) as f32 * cw, ty, &e.detail, th.sb_muted, false, dn);
                    }
                    hits.push((rect, Hit::Quick(k)));
                    ry += row_h;
                    continue;
                }
                QuickItem::Symbol(s) => {
                    let (b, ci) = super::outline::badge(s.kind);
                    r.text(x0, ty, b, if ci == 8 { th.sb_muted } else { th.ansi[ci] }, true, 1);
                    let rel = s.path.strip_prefix(&q.root).unwrap_or(&s.path).display().to_string();
                    let place = format!("{rel}:{}", s.line + 1);
                    let used = r.text(x0 + 2.0 * cw, ty, &s.name, th.sb_fg, k == q.sel, cols - 4);
                    let mut x = used + 3;
                    if !s.detail.is_empty() && x + 2 < cols {
                        x += r.text(x0 + x as f32 * cw, ty, &s.detail, th.sb_muted, false, (cols - x) / 2) + 2;
                    }
                    r.text(x0 + x as f32 * cw, ty, &place, th.sb_muted, false, cols.saturating_sub(x + 1));
                    hits.push((rect, Hit::Quick(k)));
                    ry += row_h;
                    continue;
                }
                QuickItem::File(f) => f,
            };
            let (base, dir) = match f.rsplit_once('/') {
                Some((d, b)) => (b, d),
                None => (f.as_str(), ""),
            };
            let (glyph, color) = ic.file(base);
            r.text(x0, ty, glyph, color.map(parse_color).unwrap_or(th.sb_muted), false, 1);
            let used = r.text(x0 + 2.0 * cw, ty, base, th.sb_fg, k == q.sel, cols - 4);
            r.text(x0 + (used + 4) as f32 * cw, ty, dir, th.sb_muted, false, cols.saturating_sub(used + 6));
            hits.push((rect, Hit::Quick(k)));
            ry += row_h;
        }
        self.hits.extend(hits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_state_old_and_per_session() {
        // Saved before files were per session: no "sessions".
        let old = r#"{"files":[{"path":"/p/a.rs","cursor":3,"scroll_y":0}],"active":0,"split":0.6,"focus_editor":true}"#;
        let st: EditorState = serde_json::from_str(old).unwrap();
        assert_eq!(st.files.len(), 1);
        assert!(st.sessions.is_empty());
        let mut st = st;
        st.sessions.insert("work".into(), SessionFiles { files: st.files.clone(), active: 0, focus_editor: true });
        st.files.clear();
        let back: EditorState = serde_json::from_str(&serde_json::to_string(&st).unwrap()).unwrap();
        assert!(back.files.is_empty());
        assert_eq!(back.sessions["work"].files[0].path, PathBuf::from("/p/a.rs"));
    }
}
