//! Right-click menu of the file tree: the apps that open a file ("Open With"),
//! the file clipboard (shared with Finder), and copy / move / rename / trash.

use std::path::{Path, PathBuf};

/// The app macOS opens `path` with, and every app that can open it
/// (the default first, then the rest by name).
pub fn apps_for(path: &Path) -> (Option<PathBuf>, Vec<PathBuf>) {
    let (default, mut all) = mac::apps_for(path);
    all.retain(|a| Some(a) != default.as_ref());
    all.sort_by_key(|a| app_name(a).to_lowercase());
    all.dedup_by_key(|a| app_name(a).to_lowercase());
    if let Some(d) = &default {
        all.retain(|a| app_name(a) != app_name(d));
        all.insert(0, d.clone());
    }
    (default, all)
}

/// "OrcaSlicer" for /Applications/OrcaSlicer.app.
pub fn app_name(app: &Path) -> String {
    app.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Open `path` with `app` (None: the default app).
pub fn open_with(path: &Path, app: Option<&Path>) -> std::io::Result<()> {
    let mut cmd = std::process::Command::new("open");
    if let Some(app) = app {
        cmd.arg("-a").arg(app);
    }
    cmd.arg(path).spawn().map(|_| ())
}

pub fn reveal(path: &Path) {
    let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
}

/// Put files on the system clipboard (Finder can paste them).
pub fn clipboard_set(paths: &[PathBuf]) {
    mac::pasteboard_set(paths);
}

/// Files on the system clipboard (copied here or in Finder).
pub fn clipboard_get() -> Vec<PathBuf> {
    mac::pasteboard_get()
}

/// Where `src` lands when pasted into `dir`: its own name, or Finder's
/// "name copy.ext", "name copy 2.ext"… when that is taken.
pub fn paste_dest(src: &Path, dir: &Path) -> PathBuf {
    let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let first = dir.join(&name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = split_ext(&name, src.is_dir());
    (1..)
        .map(|n| {
            let suffix = if n == 1 { " copy".to_string() } else { format!(" copy {n}") };
            dir.join(format!("{stem}{suffix}{ext}"))
        })
        .find(|p| !p.exists())
        .unwrap()
}

/// ("name", ".ext"); dotfiles and folders have no extension.
fn split_ext(name: &str, is_dir: bool) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// Copy a file or a whole folder (keeping attributes).
pub fn copy(src: &Path, dst: &Path) -> Result<(), String> {
    if dst.starts_with(src) {
        return Err("can't copy a folder into itself".into());
    }
    let out = std::process::Command::new("cp").arg("-Rp").arg(src).arg(dst).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Move a file or folder (across volumes too).
pub fn rename(src: &Path, dst: &Path) -> Result<(), String> {
    if dst.starts_with(src) && dst != src {
        return Err("can't move a folder into itself".into());
    }
    if dst.exists() {
        return Err(format!("{} already exists", dst.file_name().unwrap_or_default().to_string_lossy()));
    }
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let out = std::process::Command::new("mv").arg(src).arg(dst).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Move to the Trash (it can be put back from there).
pub fn trash(path: &Path) -> Result<(), String> {
    mac::trash(path)
}

/// A name typed for a new or renamed file: one path component.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

// ------------------------------------------------------------- the menu

use super::textfield::TextField;
use super::filetree::shell_quote;
use super::{App, ContextMenu, MenuAction};

pub const F_OPEN: u8 = 0;
pub const F_DEFAULT: u8 = 1;
pub const F_REVEAL: u8 = 2;
pub const F_TERMINAL: u8 = 3;
pub const F_CUT: u8 = 4;
pub const F_COPY: u8 = 5;
pub const F_PASTE: u8 = 6;
pub const F_DUPLICATE: u8 = 7;
pub const F_COPY_PATH: u8 = 8;
pub const F_COPY_REL: u8 = 9;
pub const F_COPY_NAME: u8 = 10;
pub const F_NEW_FILE: u8 = 11;
pub const F_NEW_FOLDER: u8 = 12;
pub const F_RENAME: u8 = 13;
pub const F_TRASH: u8 = 14;
pub const F_PROJECT: u8 = 15;
pub const F_PROJECT_SETTINGS: u8 = 16;
pub const F_TOGGLE_HIDDEN: u8 = 17;
pub const F_TOGGLE_IGNORED: u8 = 18;

/// "Choose Application…" in the Open With submenu.
pub const OPEN_WITH_OTHER: u8 = 255;

/// The right-clicked entry of the file tree.
pub struct FileTarget {
    pub path: PathBuf,
    pub is_dir: bool,
    /// Apps for "Open With", the default first.
    pub apps: Vec<PathBuf>,
}

pub enum EditKind {
    Rename(PathBuf),
    NewFile(PathBuf),
    NewFolder(PathBuf),
}

/// A name being typed in the file tree.
pub struct TreeEdit {
    pub kind: EditKind,
    pub field: TextField,
}

impl TreeEdit {
    /// The folder a new entry goes in, if this makes one.
    pub fn new_in(&self) -> Option<(&Path, bool)> {
        match &self.kind {
            EditKind::NewFile(d) => Some((d, false)),
            EditKind::NewFolder(d) => Some((d, true)),
            EditKind::Rename(_) => None,
        }
    }

    pub fn renaming(&self) -> Option<&Path> {
        match &self.kind {
            EditKind::Rename(p) => Some(p),
            _ => None,
        }
    }
}

impl App {
    pub(super) fn open_file_menu(&mut self, path: PathBuf, is_dir: bool, x: f32, y: f32) {
        let is_root = self.tree.root.as_deref() == Some(path.as_path());
        let (default, apps) = apps_for(&path);
        let mut items: Vec<(String, MenuAction)> = Vec::new();
        let mut push = |t: &str, a: MenuAction| items.push((t.to_string(), a));
        let sep = MenuAction::Header;
        if !is_dir {
            push("Open", MenuAction::File(F_OPEN));
        }
        if let Some(d) = &default {
            push(&format!("Open in {}", app_name(d)), MenuAction::File(F_DEFAULT));
        }
        push("Open With\t›", MenuAction::Sub(0));
        push("Reveal in Finder", MenuAction::File(F_REVEAL));
        push("Open in Terminal", MenuAction::File(F_TERMINAL));
        if is_dir {
            if path.join(".wicterm").is_dir() {
                push("Project Settings…", MenuAction::File(F_PROJECT_SETTINGS));
            } else if Some(path.as_path()) != dirs::home_dir().as_deref() {
                push("Open as Wicterm Project", MenuAction::File(F_PROJECT));
            }
        }
        push("", sep);
        push("New File…", MenuAction::File(F_NEW_FILE));
        push("New Folder…", MenuAction::File(F_NEW_FOLDER));
        push("", sep);
        if !is_root {
            push("Cut", MenuAction::File(F_CUT));
            push("Copy", MenuAction::File(F_COPY));
        }
        if !clipboard_get().is_empty() {
            push("Paste", MenuAction::File(F_PASTE));
        }
        if !is_root {
            push("Duplicate", MenuAction::File(F_DUPLICATE));
        }
        push("", sep);
        push("Copy Path", MenuAction::File(F_COPY_PATH));
        if !is_root {
            push("Copy Relative Path", MenuAction::File(F_COPY_REL));
        }
        push("Copy Name", MenuAction::File(F_COPY_NAME));
        if !is_root {
            push("", sep);
            push("Rename…", MenuAction::File(F_RENAME));
            push("Move to Trash", MenuAction::File(F_TRASH));
        }
        push("", sep);
        push(if self.tree.show_hidden { "Hide Hidden Files" } else { "Show Hidden Files" }, MenuAction::File(F_TOGGLE_HIDDEN));
        push(if self.tree.hide_ignored { "Show Ignored Files" } else { "Hide Ignored Files" }, MenuAction::File(F_TOGGLE_IGNORED));
        let mut sub: Vec<(String, MenuAction)> = apps
            .iter()
            .take(40)
            .enumerate()
            .map(|(i, a)| {
                let label = if Some(a) == default.as_ref() { format!("{}\tdefault", app_name(a)) } else { app_name(a) };
                (label, MenuAction::OpenWith(i as u8))
            })
            .collect();
        if !sub.is_empty() {
            sub.push((String::new(), MenuAction::Header));
        }
        sub.push(("Choose Application…".into(), MenuAction::OpenWith(OPEN_WITH_OTHER)));
        self.file_menu = Some(FileTarget { path, is_dir, apps });
        let mut menu = ContextMenu::new(x, y, items);
        menu.subs.push(sub);
        self.menu = Some(menu);
        self.redraw();
    }

    pub(super) fn file_open_with(&mut self, i: u8) {
        let Some(t) = self.file_menu.take() else { return };
        let app = if i == OPEN_WITH_OTHER {
            let Some(app) = rfd::FileDialog::new()
                .set_title("Choose Application")
                .set_directory("/Applications")
                .add_filter("Applications", &["app"])
                .pick_file()
            else {
                return;
            };
            app
        } else {
            let Some(app) = t.apps.get(i as usize) else { return };
            app.clone()
        };
        if let Err(e) = open_with(&t.path, Some(&app)) {
            self.toast(format!("can't open with {}: {e}", app_name(&app)));
        }
    }

    pub(super) fn file_action(&mut self, op: u8) {
        let Some(t) = self.file_menu.take() else { return };
        // Folder that new and pasted entries go in.
        let dir = if t.is_dir { t.path.clone() } else { t.path.parent().map(Path::to_path_buf).unwrap_or_default() };
        let copy_text = |s: String| {
            let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(s));
        };
        match op {
            F_TOGGLE_HIDDEN => {
                let v = !self.tree.show_hidden;
                self.tree.set_show_hidden(v);
                self.toast(if v { "showing hidden files" } else { "hiding hidden files" });
                self.save_state();
            }
            F_TOGGLE_IGNORED => {
                let v = !self.tree.hide_ignored;
                self.tree.set_hide_ignored(v);
                // The list comes with the next git snapshot.
                self.git_tick(true);
                self.toast(if v { "hiding files git ignores" } else { "showing files git ignores" });
                self.save_state();
            }
            F_OPEN => {
                self.open_file(&t.path);
            }
            F_DEFAULT => {
                if let Err(e) = open_with(&t.path, None) {
                    self.toast(format!("can't open: {e}"));
                }
            }
            F_REVEAL => reveal(&t.path),
            F_PROJECT => {
                self.make_project(&t.path);
            }
            F_PROJECT_SETTINGS => {
                if let Ok(p) = super::project::create(&t.path) {
                    self.open_file(&p);
                    self.focus_editor = true;
                }
            }
            F_TERMINAL => {
                self.focus_editor = false;
                self.type_text(&format!("cd {}\r", shell_quote(&dir)));
            }
            F_CUT | F_COPY => {
                clipboard_set(std::slice::from_ref(&t.path));
                self.file_clip = Some((vec![t.path.clone()], op == F_CUT));
                let name = t.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.toast(if op == F_CUT { format!("cut {name}: paste it in a folder to move it") } else { format!("copied {name}") });
            }
            F_PASTE => self.paste_files(&dir),
            F_DUPLICATE => {
                let parent = t.path.parent().unwrap_or(Path::new("/"));
                let dst = paste_dest(&t.path, parent);
                match copy(&t.path, &dst) {
                    Ok(()) => self.tree.invalidate(),
                    Err(e) => self.toast(format!("can't duplicate: {e}")),
                }
            }
            F_COPY_PATH => {
                copy_text(t.path.to_string_lossy().into_owned());
                self.toast("path copied");
            }
            F_COPY_REL => {
                let root = self.tree.root.clone().unwrap_or_default();
                let rel = t.path.strip_prefix(&root).unwrap_or(&t.path);
                copy_text(rel.to_string_lossy().into_owned());
                self.toast("relative path copied");
            }
            F_COPY_NAME => {
                copy_text(t.path.file_name().unwrap_or_default().to_string_lossy().into_owned());
                self.toast("name copied");
            }
            F_NEW_FILE | F_NEW_FOLDER => {
                if self.tree.root.as_deref() != Some(dir.as_path()) {
                    self.tree.expanded.insert(dir.clone());
                }
                self.tree.invalidate();
                let kind = if op == F_NEW_FILE { EditKind::NewFile(dir) } else { EditKind::NewFolder(dir) };
                self.tree_edit = Some(TreeEdit { kind, field: TextField::new("") });
            }
            F_RENAME => {
                let name = t.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                // The name selected without its extension, like Finder.
                let (stem, _) = split_ext(&name, t.is_dir);
                let mut field = TextField::selected(&name);
                field.select(0, stem.chars().count());
                self.tree_edit = Some(TreeEdit { kind: EditKind::Rename(t.path.clone()), field });
            }
            F_TRASH => {
                let name = t.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                match trash(&t.path) {
                    Ok(()) => {
                        self.tree.invalidate();
                        self.toast(format!("moved {name} to the Trash"));
                    }
                    Err(e) => self.toast(format!("can't move {name} to the Trash: {e}")),
                }
            }
            _ => {}
        }
        self.redraw();
    }

    /// Paste the files on the clipboard into `dir` (cut ones move there).
    fn paste_files(&mut self, dir: &Path) {
        let files = clipboard_get();
        if files.is_empty() {
            self.toast("nothing to paste");
            return;
        }
        let cut = self.file_clip.as_ref().is_some_and(|(p, cut)| *cut && *p == files);
        let mut moved = Vec::new();
        for src in &files {
            if cut && src.parent() == Some(dir) {
                continue; // already here
            }
            let dst = paste_dest(src, dir);
            let r = if cut { rename(src, &dst) } else { copy(src, &dst) };
            match r {
                Ok(()) => {
                    if cut {
                        self.retarget_editors(src, &dst);
                    }
                    moved.push(dst);
                }
                Err(e) => {
                    self.toast(format!("can't paste {}: {e}", src.file_name().unwrap_or_default().to_string_lossy()));
                    break;
                }
            }
        }
        if cut {
            // A cut pastes once; what's on the clipboard now is where it went.
            self.file_clip = None;
            if !moved.is_empty() {
                clipboard_set(&moved);
            }
        }
        if self.tree.root.as_deref() != Some(dir) {
            self.tree.expanded.insert(dir.to_path_buf());
        }
        self.tree.invalidate();
    }

    /// Open files under `from` now live under `to`.
    fn retarget_editors(&mut self, from: &Path, to: &Path) {
        for ed in self.files.iter_mut().chain(self.editor_stash.values_mut().flat_map(|s| s.files.iter_mut())) {
            if let Ok(rest) = ed.path.strip_prefix(from) {
                ed.path = if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) };
            }
        }
    }

    /// Enter / click elsewhere (commit) or Escape (cancel) on the name being typed.
    pub(super) fn end_tree_edit(&mut self, commit: bool) {
        let Some(edit) = self.tree_edit.take() else { return };
        self.redraw();
        let name = edit.field.text().trim().to_string();
        if !commit || name.is_empty() {
            return;
        }
        if !valid_name(&name) {
            self.toast(format!("invalid name: {name}"));
            return;
        }
        match edit.kind {
            EditKind::Rename(old) => {
                let Some(parent) = old.parent() else { return };
                let new = parent.join(&name);
                if new == old {
                    return;
                }
                match rename(&old, &new) {
                    Ok(()) => {
                        if self.tree.expanded.remove(&old) {
                            self.tree.expanded.insert(new.clone());
                        }
                        self.retarget_editors(&old, &new);
                    }
                    Err(e) => self.toast(format!("can't rename: {e}")),
                }
            }
            EditKind::NewFile(dir) => {
                let path = dir.join(&name);
                if path.exists() {
                    self.toast(format!("{name} already exists"));
                    return;
                }
                if let Some(p) = path.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                match std::fs::File::create_new(&path) {
                    Ok(_) => {
                        self.tree.invalidate();
                        self.open_file(&path);
                    }
                    Err(e) => self.toast(format!("can't create {name}: {e}")),
                }
            }
            EditKind::NewFolder(dir) => {
                let path = dir.join(&name);
                match std::fs::create_dir(&path) {
                    Ok(()) => {
                        self.tree.expanded.insert(path);
                    }
                    Err(e) => self.toast(format!("can't create {name}: {e}")),
                }
            }
        }
        self.tree.invalidate();
    }

    /// Enter / Escape while typing a name in the file tree.
    pub(super) fn tree_edit_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        use winit::keyboard::{Key, NamedKey};
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => self.end_tree_edit(true),
            Key::Named(NamedKey::Escape) => self.end_tree_edit(false),
            _ => return !self.mods.super_key(),
        }
        true
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardWriting, NSWorkspace};
    use objc2_foundation::{NSArray, NSFileManager, NSString, NSURL};
    use std::path::{Path, PathBuf};

    fn url(path: &Path) -> Retained<NSURL> {
        NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
    }

    fn url_path(u: &NSURL) -> Option<PathBuf> {
        u.path().map(|p| PathBuf::from(p.to_string()))
    }

    pub fn apps_for(path: &Path) -> (Option<PathBuf>, Vec<PathBuf>) {
        let ws = NSWorkspace::sharedWorkspace();
        let u = url(path);
        let default = ws.URLForApplicationToOpenURL(&u).and_then(|a| url_path(&a));
        let all = ws.URLsForApplicationsToOpenURL(&u).iter().filter_map(|a| url_path(&a)).collect();
        (default, all)
    }

    pub fn pasteboard_set(paths: &[PathBuf]) {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let objs: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
            paths.iter().map(|p| ProtocolObject::from_retained(url(p))).collect();
        pb.writeObjects(&NSArray::from_retained_slice(&objs));
    }

    pub fn pasteboard_get() -> Vec<PathBuf> {
        let pb = NSPasteboard::generalPasteboard();
        let Some(items) = pb.pasteboardItems() else { return Vec::new() };
        items
            .iter()
            .filter_map(|it| it.stringForType(unsafe { NSPasteboardTypeFileURL }))
            .filter_map(|s| NSURL::URLWithString(&s))
            .filter_map(|u| url_path(&u))
            .collect()
    }

    pub fn trash(path: &Path) -> Result<(), String> {
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url(path), None)
            .map_err(|e| e.localizedDescription().to_string())
    }
}

#[cfg(not(target_os = "macos"))]
mod mac {
    use std::path::{Path, PathBuf};
    pub fn apps_for(_: &Path) -> (Option<PathBuf>, Vec<PathBuf>) {
        (None, Vec::new())
    }
    pub fn pasteboard_set(_: &[PathBuf]) {}
    pub fn pasteboard_get() -> Vec<PathBuf> {
        Vec::new()
    }
    pub fn trash(path: &Path) -> Result<(), String> {
        if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_names_like_finder() {
        let dir = std::env::temp_dir().join(format!("wicterm-paste-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("part.stl");
        std::fs::write(&src, "x").unwrap();
        assert_eq!(paste_dest(&src, &dir), dir.join("part copy.stl"));
        std::fs::write(dir.join("part copy.stl"), "x").unwrap();
        assert_eq!(paste_dest(&src, &dir), dir.join("part copy 2.stl"));
        let other = std::env::temp_dir().join(format!("wicterm-paste-o-{}", std::process::id()));
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(paste_dest(&src, &other), other.join("part.stl"));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn names() {
        assert_eq!(split_ext(".zshrc", false), (".zshrc", ""));
        assert_eq!(split_ext("a.tar.gz", false), ("a.tar", ".gz"));
        assert_eq!(split_ext("dir.d", true), ("dir.d", ""));
        assert!(!valid_name("a/b"));
        assert!(valid_name("main.rs"));
        assert_eq!(app_name(Path::new("/Applications/OrcaSlicer.app")), "OrcaSlicer");
    }
}
