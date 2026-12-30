//! Text editor buffer for files opened in the top tabs: a rope with a cursor,
//! a selection, undo/redo and macOS-style editing keys.

use super::highlight::{self, Highlight};
use super::render::char_width;
use ropey::Rope;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};
use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    /// Not an editor key (bindings / caller handle it).
    Ignored,
    /// Cursor or selection moved.
    Moved,
    /// Text changed by typing `typed` (Some(c) for a single typed char).
    Changed { typed: Option<char> },
}

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub line: usize,
    pub col: usize,
    pub end_line: usize,
    pub end_col: usize,
    /// 1 error, 2 warning, 3 info, 4 hint.
    pub severity: u8,
    pub message: String,
}

#[derive(Clone)]
struct Snapshot {
    rope: Rope,
    cursor: usize,
    anchor: Option<usize>,
    others: Vec<Sel>,
}

/// Main cursor, its anchor and the other cursors.
type Cursors = (usize, Option<usize>, Vec<Sel>);

/// One extra cursor and its selection (multiple cursors, Sublime style).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sel {
    pub anchor: Option<usize>,
    pub cursor: usize,
    goal: Option<usize>,
}

impl Sel {
    pub fn start(&self) -> usize {
        self.anchor.map_or(self.cursor, |a| a.min(self.cursor))
    }
    pub fn end(&self) -> usize {
        self.anchor.map_or(self.cursor, |a| a.max(self.cursor))
    }
}

#[derive(PartialEq, Clone, Copy)]
enum EditKind {
    Type,
    Delete,
    Other,
}

pub struct Editor {
    /// Empty for a new file that was never saved (see `untitled`).
    pub path: PathBuf,
    /// Number of an unsaved new file ("Untitled 2"); 0 for files on disk.
    pub untitled: u32,
    pub rope: Rope,
    /// Char index of the cursor.
    pub cursor: usize,
    pub anchor: Option<usize>,
    /// Display column kept while moving up/down.
    goal_col: Option<usize>,
    pub scroll_y: usize,
    pub scroll_x: usize,
    /// Visible text rows (set when drawn; used for page up/down).
    pub page: usize,
    pub dirty: bool,
    /// LSP document version.
    pub version: i32,
    pub mtime: Option<SystemTime>,
    pub hl: Highlight,
    pub tab_width: usize,
    /// One indentation level ("    " or "\t"), detected from the file.
    pub indent: String,
    pub diagnostics: Vec<Diagnostic>,
    /// Text as last saved/loaded: undoing back to it clears `dirty`.
    saved: Rope,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_edit: Option<(EditKind, Instant)>,
    /// Smallest line touched since the last call to `take_changed_from`.
    changed_from: Option<usize>,
    /// Cursors besides the main one (`cursor` / `anchor`), in no order.
    pub others: Vec<Sel>,
    /// The word ⌘D picked from an empty cursor: later ⌘D only match whole words.
    word_pick: Option<(usize, usize)>,
    /// While one key is applied to every cursor: the state before it, for undo
    /// (Some(None) once the undo step was taken).
    batch: Option<Option<Cursors>>,
    /// How lines moved in edits since last taken (breakpoints follow them).
    pub line_shifts: Vec<super::debug::LineShift>,
    /// Markdown files: shown rendered (GitHub style) instead of as text.
    pub preview: Option<Box<super::markdown::Preview>>,
}

pub fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_word(c: char) -> bool {
    is_ident(c)
}

/// LSP language id for a file.
pub fn language_id(path: &Path) -> &'static str {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_string()).unwrap_or_default();
    match ext.as_str() {
        "rs" => "rust",
        "py" | "pyi" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "go" => "go",
        "c" | "h" => "c",
        "cpp" | "cc" | "cxx" | "hpp" | "hh" => "cpp",
        "m" => "objective-c",
        "swift" => "swift",
        "lua" => "lua",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" | "markdown" => "markdown",
        "sh" | "bash" | "zsh" => "shellscript",
        "html" | "htm" => "html",
        "css" | "scss" => "css",
        "zig" => "zig",
        _ => "plaintext",
    }
}

fn comment_token(path: &Path) -> Option<&'static str> {
    match language_id(path) {
        "rust" | "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "go" | "c" | "cpp"
        | "objective-c" | "swift" | "zig" | "jsonc" => Some("//"),
        "python" | "shellscript" | "toml" | "yaml" => Some("#"),
        "lua" => Some("--"),
        _ => match path.extension().and_then(|e| e.to_str()) {
            Some("wgsl" | "glsl" | "java" | "kt" | "scss") => Some("//"),
            Some("rb" | "conf" | "ini" | "cfg" | "fish" | "redis" | "opensearch") => Some("#"),
            Some("sql") => Some("--"),
            _ => None,
        },
    }
}

impl Editor {
    pub fn open(path: &Path, tab_width: usize, theme: &'static syntect::highlighting::Theme) -> std::io::Result<Self> {
        let meta = std::fs::metadata(path)?;
        if meta.len() > 20 * 1024 * 1024 {
            return Err(std::io::Error::other("file too large (> 20 MB)"));
        }
        let bytes = std::fs::read(path)?;
        if bytes.iter().take(8192).any(|&b| b == 0) {
            return Err(std::io::Error::other("binary file"));
        }
        let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
        let rope = Rope::from_str(&text);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let first = text.lines().next().unwrap_or("");
        let syn = highlight::syntax_for(&name, first);
        let indent = detect_indent(&text, tab_width);
        Ok(Editor {
            path: path.to_path_buf(),
            untitled: 0,
            rope: rope.clone(),
            cursor: 0,
            anchor: None,
            goal_col: None,
            scroll_y: 0,
            scroll_x: 0,
            page: 20,
            dirty: false,
            version: 1,
            mtime: meta.modified().ok(),
            hl: Highlight::new(syn, theme),
            tab_width,
            indent,
            diagnostics: Vec::new(),
            saved: rope.clone(),
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
            changed_from: None,
            others: Vec::new(),
            word_pick: None,
            batch: None,
            line_shifts: Vec::new(),
            preview: None,
        })
    }

    /// A new, empty file that has no path until it is saved.
    pub fn new_untitled(n: u32, tab_width: usize, theme: &'static syntect::highlighting::Theme) -> Self {
        Editor {
            path: PathBuf::new(),
            untitled: n.max(1),
            rope: Rope::new(),
            cursor: 0,
            anchor: None,
            goal_col: None,
            scroll_y: 0,
            scroll_x: 0,
            page: 20,
            dirty: false,
            version: 1,
            mtime: None,
            hl: Highlight::new(highlight::syntaxes().find_syntax_plain_text(), theme),
            tab_width,
            indent: " ".repeat(tab_width),
            diagnostics: Vec::new(),
            saved: Rope::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
            changed_from: None,
            others: Vec::new(),
            word_pick: None,
            batch: None,
            line_shifts: Vec::new(),
            preview: None,
        }
    }

    pub fn is_untitled(&self) -> bool {
        self.path.as_os_str().is_empty()
    }

    /// Give the buffer a (new) path: Save As. Syntax follows the new name.
    pub fn set_path(&mut self, path: &Path) {
        self.path = path.to_path_buf();
        self.untitled = 0;
        self.mtime = None;
        self.diagnostics.clear();
        let theme = self.hl.theme();
        let first: String = self.rope.line(0).chars().collect();
        self.hl = Highlight::new(highlight::syntax_for(&self.name(), &first), theme);
    }

    pub fn name(&self) -> String {
        if self.is_untitled() {
            return if self.untitled <= 1 { "Untitled".into() } else { format!("Untitled {}", self.untitled) };
        }
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn save(&mut self) -> std::io::Result<()> {
        if self.is_untitled() {
            return Err(std::io::Error::other("no file name"));
        }
        // Write next to the file and rename, so a crash never leaves it half-written.
        let tmp = self.path.with_file_name(format!(".{}.wicterm-tmp", self.name()));
        {
            let mut f = std::fs::File::create(&tmp)?;
            self.rope.write_to(&mut f)?;
            f.sync_all()?;
        }
        if let Ok(meta) = std::fs::metadata(&self.path) {
            let _ = std::fs::set_permissions(&tmp, meta.permissions());
        }
        std::fs::rename(&tmp, &self.path)?;
        self.dirty = false;
        self.saved = self.rope.clone();
        self.mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        Ok(())
    }

    /// Reload from disk if the file changed there and has no unsaved edits.
    pub fn reload_if_changed(&mut self) -> bool {
        let Ok(m) = std::fs::metadata(&self.path).and_then(|m| m.modified()) else { return false };
        if Some(m) == self.mtime || self.dirty {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(&self.path) else { return false };
        self.mtime = Some(m);
        self.snapshot(EditKind::Other);
        self.rope = Rope::from_str(&text.replace("\r\n", "\n"));
        self.cursor = self.cursor.min(self.rope.len_chars());
        self.anchor = None;
        self.mark_changed(0);
        self.dirty = false;
        self.saved = self.rope.clone();
        true
    }

    // ------------------------------------------------------------ positions

    pub fn line_of(&self, c: usize) -> usize {
        self.rope.char_to_line(c.min(self.rope.len_chars()))
    }

    pub fn line_start(&self, line: usize) -> usize {
        self.rope.line_to_char(line.min(self.rope.len_lines()))
    }

    /// Chars of `line` without its line break.
    pub fn line_len(&self, line: usize) -> usize {
        if line >= self.rope.len_lines() {
            return 0;
        }
        let l = self.rope.line(line);
        let mut n = l.len_chars();
        if n > 0 && l.char(n - 1) == '\n' {
            n -= 1;
        }
        n
    }

    pub fn line_end(&self, line: usize) -> usize {
        self.line_start(line) + self.line_len(line)
    }

    /// (line, char column) of a char index.
    pub fn line_col(&self, c: usize) -> (usize, usize) {
        let line = self.line_of(c);
        (line, c - self.line_start(line))
    }

    fn char_w(&self, c: char, col: usize) -> usize {
        if c == '\t' { self.tab_width - col % self.tab_width } else { char_width(c).max(1) }
    }

    /// Display column of char column `col` in `line` (tabs expanded, wide chars = 2).
    pub fn display_col(&self, line: usize, col: usize) -> usize {
        if line >= self.rope.len_lines() {
            return 0;
        }
        let mut d = 0;
        for c in self.rope.line(line).chars().take(col) {
            d += self.char_w(c, d);
        }
        d
    }

    /// Char column in `line` closest to display column `dcol`.
    pub fn col_for_display(&self, line: usize, dcol: usize) -> usize {
        let mut d = 0;
        for (i, c) in self.rope.line(line).chars().take(self.line_len(line)).enumerate() {
            let w = self.char_w(c, d);
            if d + w / 2 >= dcol && d + w > dcol || d >= dcol {
                return i;
            }
            d += w;
        }
        self.line_len(line)
    }

    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        (a != self.cursor).then(|| (a.min(self.cursor), a.max(self.cursor)))
    }

    // -------------------------------------------------------------- editing

    fn snapshot(&mut self, kind: EditKind) {
        // Consecutive typing (or deleting) within a second is one undo step.
        // Applying one key to several cursors: a single undo step, taken with
        // the cursors as they were before the key.
        let (cursor, anchor, others) = match &mut self.batch {
            Some(None) => return,
            Some(pre) => pre.take().unwrap(),
            None => (self.cursor, self.anchor, self.others.clone()),
        };
        let coalesce = matches!(self.last_edit, Some((k, t)) if k == kind && kind != EditKind::Other && t.elapsed().as_millis() < 1000);
        if !coalesce {
            self.undo.push(Snapshot { rope: self.rope.clone(), cursor, anchor, others });
            if self.undo.len() > 500 {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last_edit = Some((kind, Instant::now()));
    }

    fn mark_changed(&mut self, line: usize) {
        self.hl.invalidate(line);
        self.dirty = true;
        self.version += 1;
        self.goal_col = None;
        self.changed_from = Some(self.changed_from.map_or(line, |l| l.min(line)));
        // Diagnostics refer to the old text; drop the ones at or after the edit.
        self.diagnostics.retain(|d| d.end_line < line);
        // An edit made for the main cursor alone would leave the others stale.
        if self.batch.is_none() {
            self.single();
        }
    }

    pub fn take_changed(&mut self) -> bool {
        self.changed_from.take().is_some()
    }

    fn replace(&mut self, s: usize, e: usize, text: &str, kind: EditKind) {
        self.snapshot(kind);
        let line = self.line_of(s);
        self.note_shift(s, e, text);
        if e > s {
            self.rope.remove(s..e);
        }
        self.rope.insert(s, text);
        self.cursor = s + text.chars().count();
        self.anchor = None;
        self.mark_changed(line);
    }

    /// Record how replacing chars [s, e) with `text` moves the lines after it.
    fn note_shift(&mut self, s: usize, e: usize, text: &str) {
        let removed = if e > s { self.rope.slice(s..e).chars().filter(|c| *c == '\n').count() } else { 0 };
        let added = text.matches('\n').count();
        if removed == added {
            return;
        }
        let l0 = self.line_of(s);
        let at_start = s == self.line_start(l0);
        let delta = added as isize - removed as isize;
        let shift = if delta > 0 {
            // Enter at the start of a line pushes that line down too.
            let from = if at_start { l0 } else { l0 + 1 };
            super::debug::LineShift { remove: 0..0, from, delta }
        } else {
            let k = removed - added;
            let whole = at_start && e == self.line_start(self.line_of(e));
            if whole {
                super::debug::LineShift { remove: l0..l0 + k, from: l0 + k, delta }
            } else {
                super::debug::LineShift { remove: l0 + 1..l0 + 1 + k, from: l0 + 1 + k, delta }
            }
        };
        self.line_shifts.push(shift);
    }

    /// Width in chars of the blanks that start `line`.
    pub fn leading_ws_len(&self, line: usize) -> usize {
        self.rope.line(line).chars().take_while(|c| *c == ' ' || *c == '\t').count()
    }

    /// Insert text at the cursor, replacing the selection.
    pub fn insert(&mut self, text: &str) {
        let (s, e) = self.selection().unwrap_or((self.cursor, self.cursor));
        let kind = if text.chars().count() == 1 && !text.contains('\n') { EditKind::Type } else { EditKind::Other };
        self.replace(s, e, text, kind);
    }

    /// Replace every range (sorted, non-overlapping) with `text`, as one undo step.
    pub fn replace_all(&mut self, ranges: &[(usize, usize)], text: &str) -> usize {
        if ranges.is_empty() {
            return 0;
        }
        self.snapshot(EditKind::Other);
        let len = self.rope.len_chars();
        let n = text.chars().count() as isize;
        // The cursor shifts by the change in length of every range before it.
        let shift: isize = ranges.iter().filter(|r| r.1 <= self.cursor).map(|r| n - (r.1 - r.0) as isize).sum();
        for &(s, e) in ranges.iter().rev() {
            let (s, e) = (s.min(len), e.min(len));
            self.rope.remove(s..e);
            self.rope.insert(s, text);
        }
        let first = self.line_of(ranges[0].0);
        self.cursor = ((self.cursor as isize + shift).max(0) as usize).min(self.rope.len_chars());
        self.anchor = None;
        self.mark_changed(first);
        ranges.len()
    }

    /// Scroll so the cursor's line sits about a third down the view.
    pub fn center_cursor(&mut self, rows: usize) {
        let line = self.line_of(self.cursor);
        if line < self.scroll_y || line >= self.scroll_y + rows.max(1) {
            self.scroll_y = line.saturating_sub(rows / 3);
        }
    }

    /// Replace chars [s, e) with `text` (used by completions).
    pub fn replace_range(&mut self, s: usize, e: usize, text: &str) {
        let len = self.rope.len_chars();
        self.replace(s.min(len), e.min(len), text, EditKind::Other);
    }

    fn delete(&mut self, s: usize, e: usize) -> bool {
        let (s, e) = (s.min(e), e.max(s).min(self.rope.len_chars()));
        if s >= e {
            return false;
        }
        self.replace(s, e, "", EditKind::Delete);
        true
    }

    fn undo(&mut self) -> bool {
        let Some(snap) = self.undo.pop() else { return false };
        self.redo.push(Snapshot { rope: self.rope.clone(), cursor: self.cursor, anchor: self.anchor, others: self.others.clone() });
        self.restore(snap);
        true
    }

    fn redo(&mut self) -> bool {
        let Some(snap) = self.redo.pop() else { return false };
        self.undo.push(Snapshot { rope: self.rope.clone(), cursor: self.cursor, anchor: self.anchor, others: self.others.clone() });
        self.restore(snap);
        true
    }

    fn restore(&mut self, s: Snapshot) {
        self.rope = s.rope;
        self.cursor = s.cursor.min(self.rope.len_chars());
        self.anchor = s.anchor;
        self.last_edit = None;
        self.mark_changed(0);
        let len = self.rope.len_chars();
        self.others = s.others.into_iter().filter(|o| o.end() <= len).collect();
        self.dirty = self.rope != self.saved;
    }

    fn leading_ws(&self, line: usize) -> String {
        self.rope.line(line).chars().take_while(|c| *c == ' ' || *c == '\t').collect()
    }

    fn newline(&mut self) {
        let (line, col) = self.line_col(self.cursor);
        let ws = self.leading_ws(line);
        let before: String = self.rope.line(line).chars().take(col).collect();
        let after = self.rope.get_char(self.cursor).unwrap_or('\n');
        let opens = before.trim_end().ends_with(['{', '(', '[', ':']);
        let mut text = format!("\n{ws}");
        if opens {
            text.push_str(&self.indent.clone());
            if matches!(after, '}' | ')' | ']') {
                // Put the closing bracket on its own line, cursor in between.
                let pos = self.cursor;
                self.insert(&format!("{text}\n{ws}"));
                self.cursor = pos + text.chars().count();
                return;
            }
        }
        self.insert(&text);
    }

    /// Indent (or dedent) every line touched by the selection.
    fn indent_lines(&mut self, dedent: bool) {
        let (s, e) = self.selection().unwrap_or((self.cursor, self.cursor));
        let (l0, l1) = (self.line_of(s), self.line_of(e.saturating_sub((e > s) as usize)).max(self.line_of(s)));
        self.snapshot(EditKind::Other);
        let unit = self.indent.clone();
        let (mut cur, mut anc) = (self.cursor, self.anchor.unwrap_or(self.cursor));
        for line in l0..=l1 {
            let start = self.line_start(line);
            if dedent {
                let ws = self.leading_ws(line);
                let n = if ws.starts_with('\t') {
                    1
                } else {
                    ws.chars().take_while(|c| *c == ' ').count().min(self.tab_width)
                };
                if n > 0 {
                    self.rope.remove(start..start + n);
                    if cur > start {
                        cur -= n.min(cur - start);
                    }
                    if anc > start {
                        anc -= n.min(anc - start);
                    }
                }
            } else if self.line_len(line) > 0 || l0 == l1 {
                self.rope.insert(start, &unit);
                let n = unit.chars().count();
                if cur >= start {
                    cur += n;
                }
                if anc >= start {
                    anc += n;
                }
            }
        }
        self.cursor = cur;
        self.anchor = (anc != cur).then_some(anc);
        self.mark_changed(l0);
    }

    fn toggle_comment(&mut self) -> bool {
        let Some(tok) = comment_token(&self.path) else { return false };
        let (s, e) = self.selection().unwrap_or((self.cursor, self.cursor));
        let (l0, l1) = (self.line_of(s), self.line_of(e.saturating_sub((e > s) as usize)).max(self.line_of(s)));
        let lines: Vec<usize> = (l0..=l1).filter(|&l| self.rope.line(l).chars().any(|c| !c.is_whitespace())).collect();
        if lines.is_empty() {
            return false;
        }
        let commented = |ed: &Self, l: usize| {
            let t: String = ed.rope.line(l).chars().collect();
            t.trim_start().starts_with(tok)
        };
        let uncomment = lines.iter().all(|&l| commented(self, l));
        // Comment markers line up at the smallest indentation of the block.
        let col = lines.iter().map(|&l| self.leading_ws(l).chars().count()).min().unwrap_or(0);
        self.snapshot(EditKind::Other);
        let (mut cur, mut anc) = (self.cursor, self.anchor.unwrap_or(self.cursor));
        for &l in lines.iter().rev() {
            let start = self.line_start(l);
            let (at, removed, added) = if uncomment {
                let ws = self.leading_ws(l).chars().count();
                let t: String = self.rope.line(l).chars().skip(ws).take(tok.len() + 1).collect();
                let n = if t == format!("{tok} ") { tok.len() + 1 } else { tok.len() };
                self.rope.remove(start + ws..start + ws + n);
                (start + ws, n, 0)
            } else {
                self.rope.insert(start + col, &format!("{tok} "));
                (start + col, 0, tok.len() + 1)
            };
            for p in [&mut cur, &mut anc] {
                if *p > at {
                    *p = (*p + added).saturating_sub(removed.min(*p - at));
                }
            }
        }
        self.cursor = cur;
        self.anchor = (anc != cur).then_some(anc);
        self.mark_changed(l0);
        true
    }

    // ------------------------------------------------------ multiple cursors

    fn main_sel(&self) -> Sel {
        Sel { anchor: self.anchor, cursor: self.cursor, goal: self.goal_col }
    }

    fn set_main(&mut self, s: Sel) {
        self.anchor = s.anchor.filter(|a| *a != s.cursor);
        self.cursor = s.cursor;
        self.goal_col = s.goal;
    }

    /// Every cursor, the main one first.
    pub fn sels(&self) -> Vec<Sel> {
        std::iter::once(self.main_sel()).chain(self.others.iter().copied()).collect()
    }

    /// Selected ranges of every cursor (non-empty ones only).
    pub fn ranges(&self) -> Vec<(usize, usize)> {
        self.sels().iter().filter(|s| s.start() < s.end()).map(|s| (s.start(), s.end())).collect()
    }

    /// Back to the main cursor only.
    pub fn single(&mut self) {
        self.others.clear();
        self.word_pick = None;
    }

    /// Run `f` once per cursor, last in the text first so an edit never moves
    /// the cursors still to come; `f` gets the cursor's rank from the top.
    /// Edits made by `f` form one undo step.
    fn each(&mut self, mut f: impl FnMut(&mut Self, usize) -> Action) -> Action {
        let sels = self.sels();
        let mut order: Vec<usize> = (0..sels.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse((sels[i].start(), sels[i].end())));
        self.batch = Some(Some((self.cursor, self.anchor, self.others.clone())));
        let (mut main, mut any) = (Action::Ignored, Action::Ignored);
        let mut done: Vec<(usize, Sel)> = Vec::new();
        let n = order.len();
        for (k, &i) in order.iter().enumerate() {
            let len0 = self.rope.len_chars() as isize;
            self.set_main(sels[i]);
            let a = f(self, n - 1 - k);
            let delta = self.rope.len_chars() as isize - len0;
            if delta != 0 {
                let mv = |c: usize| (c as isize + delta).max(0) as usize;
                for (_, s) in done.iter_mut() {
                    s.cursor = mv(s.cursor);
                    s.anchor = s.anchor.map(mv);
                }
            }
            done.push((i, self.main_sel()));
            if i == 0 {
                main = a;
            }
            any = match (any, a) {
                (Action::Changed { .. }, _) => any,
                (_, Action::Changed { .. }) => Action::Changed { typed: None },
                (Action::Moved, _) | (_, Action::Moved) => Action::Moved,
                _ => Action::Ignored,
            };
        }
        self.batch = None;
        done.sort_by_key(|(i, _)| *i);
        self.set_main(done[0].1);
        self.others = done[1..].iter().map(|(_, s)| *s).collect();
        self.merge_sels();
        if matches!(any, Action::Changed { .. }) && matches!(main, Action::Changed { .. }) { main } else { any }
    }

    /// Fold cursors that touch or overlap into one.
    fn merge_sels(&mut self) {
        if self.others.is_empty() {
            return;
        }
        let mut all: Vec<(Sel, bool)> = std::iter::once((self.main_sel(), true)).chain(self.others.iter().map(|s| (*s, false))).collect();
        all.sort_by_key(|(s, _)| (s.start(), s.end()));
        let mut out: Vec<(Sel, bool)> = Vec::new();
        for (s, main) in all {
            if let Some((last, lm)) = out.last_mut() {
                let touch = s.start() < last.end()
                    || s.start() == last.start()
                    || (s.start() == last.end() && (s.start() == s.end() || last.start() == last.end()));
                if touch {
                    let (a, e) = (last.start(), s.end().max(last.end()));
                    *last = Sel { anchor: (a != e).then_some(a), cursor: e, goal: None };
                    *lm |= main;
                    continue;
                }
            }
            out.push((s, main));
        }
        let m = out.iter().position(|(_, main)| *main).unwrap_or(0);
        let (main, _) = out.remove(m);
        self.set_main(main);
        self.others = out.into_iter().map(|(s, _)| s).collect();
    }

    /// Type `text` at every cursor.
    pub fn insert_all(&mut self, text: &str) {
        self.each(|ed, _| {
            ed.insert(text);
            Action::Changed { typed: None }
        });
    }

    /// ⌘D: select the word under the cursor, then add the next occurrence of
    /// the selected text as another cursor (wrapping around the end).
    pub fn select_next(&mut self) -> bool {
        let Some((s, e)) = self.selection() else {
            let (s, e) = self.word_at(self.cursor);
            if s >= e || !is_word(self.rope.char(s)) {
                return false;
            }
            self.others.clear();
            self.anchor = Some(s);
            self.cursor = e;
            self.word_pick = Some((s, e));
            return true;
        };
        let whole = self.word_pick.is_some() && (!self.others.is_empty() || self.word_pick == Some((s, e)));
        if !whole {
            self.word_pick = None;
        }
        let needle = self.rope.slice(s..e).to_string();
        let text = self.rope.to_string();
        let taken: Vec<(usize, usize)> = self.sels().iter().map(|x| (x.start(), x.end())).collect();
        let from = self.rope.char_to_byte(e);
        let hits = text[from..].match_indices(&needle).map(|(b, _)| b + from).chain(text[..from].match_indices(&needle).map(|(b, _)| b));
        for b in hits {
            let ms = self.rope.byte_to_char(b);
            let me = ms + (e - s);
            if taken.iter().any(|&(ts, te)| ms < te && me > ts || ms == ts) {
                continue;
            }
            if whole && (ms > 0 && is_word(self.rope.char(ms - 1)) || me < self.rope.len_chars() && is_word(self.rope.char(me))) {
                continue;
            }
            let main = self.main_sel();
            self.others.push(main);
            self.anchor = Some(ms);
            self.cursor = me;
            self.goal_col = None;
            return true;
        }
        false
    }

    /// Column (box) selection from (line, display column) `from` to `to`:
    /// one cursor per line; with some width, lines too short are skipped.
    pub fn block_select(&mut self, from: (usize, usize), to: (usize, usize)) {
        let last = self.rope.len_lines().saturating_sub(1);
        let (l0, l1) = (from.0.min(to.0).min(last), from.0.max(to.0).min(last));
        let lo = from.1.min(to.1);
        let wide = from.1 != to.1;
        let mut sels = Vec::new();
        let mut main = 0;
        for line in l0..=l1 {
            let width = self.display_col(line, self.line_len(line));
            if wide && width < lo && line != to.0.min(last) {
                continue;
            }
            let ls = self.line_start(line);
            let (a, c) = (ls + self.col_for_display(line, from.1), ls + self.col_for_display(line, to.1));
            if line == to.0.min(last) {
                main = sels.len();
            }
            sels.push(Sel { anchor: (a != c).then_some(a), cursor: c, goal: Some(to.1) });
        }
        let m = sels.remove(main);
        self.set_main(m);
        self.others = sels;
        self.word_pick = None;
    }

    /// What ⌘`c` does, for menus: 'x' cut, 'c' copy, 'v' paste, 'a' select
    /// all, 'z' undo, 'Z' redo, '/' toggle comment.
    pub fn command(&mut self, c: char) -> Action {
        let changed = |b: bool| if b { Action::Changed { typed: None } } else { Action::Moved };
        match c {
            'x' => self.clip_all(true),
            'c' => self.clip_all(false),
            'v' => self.paste_all(),
            'a' => {
                self.single();
                self.anchor = Some(0);
                self.cursor = self.rope.len_chars();
                Action::Moved
            }
            'z' => changed(self.undo()),
            'Z' => changed(self.redo()),
            '/' => {
                self.single();
                changed(self.toggle_comment())
            }
            _ => Action::Ignored,
        }
    }

    /// Cut / copy every selection (or, without one, its whole line), joined by
    /// newlines; with `cut` also delete them.
    fn clip_all(&mut self, cut: bool) -> Action {
        let mut sels = self.sels();
        sels.sort_by_key(|s| s.start());
        let range = |ed: &Self, s: &Sel| {
            if s.start() < s.end() {
                (s.start(), s.end())
            } else {
                let line = ed.line_of(s.cursor);
                (ed.line_start(line), ed.line_start(line + 1).max(ed.line_end(line)))
            }
        };
        let parts: Vec<String> = sels.iter().map(|s| {
            let (a, b) = range(self, s);
            self.rope.slice(a..b).to_string()
        }).collect();
        let whole_lines = sels.iter().all(|s| s.start() == s.end());
        let text = if whole_lines { parts.concat() } else { parts.join("\n") };
        let _ = arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text));
        if !cut {
            return Action::Moved;
        }
        self.each(|ed, _| {
            let s = ed.main_sel();
            let (a, b) = range(ed, &s);
            if ed.delete(a, b) { Action::Changed { typed: None } } else { Action::Moved }
        })
    }

    /// Paste: one line per cursor when the clipboard has as many lines as
    /// there are cursors, else the whole text at each.
    fn paste_all(&mut self) -> Action {
        let text = arboard::Clipboard::new().and_then(|mut cb| cb.get_text()).unwrap_or_default().replace("\r\n", "\n");
        let n = self.others.len() + 1;
        let lines: Vec<&str> = text.strip_suffix('\n').unwrap_or(&text).split('\n').collect();
        let split = n > 1 && lines.len() == n;
        self.each(|ed, k| {
            ed.insert(if split { lines[k] } else { &text });
            Action::Changed { typed: None }
        })
    }

    // ------------------------------------------------------------- movement

    pub fn set_cursor(&mut self, c: usize, extend: bool) {
        if extend {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = c.min(self.rope.len_chars());
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    fn word_left(&self, mut i: usize) -> usize {
        while i > 0 && !is_word(self.rope.char(i - 1)) && self.rope.char(i - 1) != '\n' {
            i -= 1;
        }
        if i > 0 && self.rope.char(i - 1) == '\n' && !is_word(self.rope.char(i.saturating_sub(1))) {
            return i - 1;
        }
        while i > 0 && is_word(self.rope.char(i - 1)) {
            i -= 1;
        }
        i
    }

    fn word_right(&self, mut i: usize) -> usize {
        let n = self.rope.len_chars();
        if i < n && self.rope.char(i) == '\n' {
            return i + 1;
        }
        while i < n && !is_word(self.rope.char(i)) && self.rope.char(i) != '\n' {
            i += 1;
        }
        while i < n && is_word(self.rope.char(i)) {
            i += 1;
        }
        i
    }

    /// Word (identifier) around char `c`: [start, end).
    pub fn word_at(&self, c: usize) -> (usize, usize) {
        let n = self.rope.len_chars();
        let mut s = c.min(n);
        while s > 0 && is_word(self.rope.char(s - 1)) {
            s -= 1;
        }
        let mut e = c.min(n);
        while e < n && is_word(self.rope.char(e)) {
            e += 1;
        }
        if s == e && e < n {
            e += 1;
        }
        (s, e)
    }

    /// Identifier being typed before the cursor: (start char, text).
    pub fn prefix(&self) -> (usize, String) {
        let mut s = self.cursor;
        while s > 0 && is_ident(self.rope.char(s - 1)) {
            s -= 1;
        }
        (s, self.rope.slice(s..self.cursor).to_string())
    }

    fn vertical(&mut self, delta: isize, extend: bool) {
        let (line, col) = self.line_col(self.cursor);
        let goal = self.goal_col.unwrap_or_else(|| self.display_col(line, col));
        let last = self.rope.len_lines().saturating_sub(1);
        let target = (line as isize + delta).clamp(0, last as isize) as usize;
        let c = if target == line && delta < 0 {
            0
        } else if target == line && delta > 0 {
            self.line_len(line)
        } else {
            self.col_for_display(target, goal)
        };
        self.set_cursor(self.line_start(target) + c, extend);
        self.goal_col = Some(goal);
    }

    /// Smart home: first non-blank char, or column 0 if already there.
    fn home(&self) -> usize {
        let line = self.line_of(self.cursor);
        let start = self.line_start(line);
        let first = start + self.leading_ws(line).chars().count();
        if self.cursor == first { start } else { first }
    }

    /// Keep the cursor inside a viewport of `rows` x `cols` display cells.
    pub fn ensure_visible(&mut self, rows: usize, cols: usize) {
        let (line, col) = self.line_col(self.cursor);
        if line < self.scroll_y {
            self.scroll_y = line;
        } else if rows > 0 && line >= self.scroll_y + rows {
            self.scroll_y = line + 1 - rows;
        }
        let d = self.display_col(line, col);
        if d < self.scroll_x {
            self.scroll_x = d.saturating_sub(4);
        } else if cols > 4 && d >= self.scroll_x + cols - 1 {
            self.scroll_x = d + 4 - cols;
        }
    }

    // ----------------------------------------------------------------- keys

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Action {
        let (cmd, ctrl, shift) = (mods.super_key(), mods.control_key(), mods.shift_key());
        let letter = match ev.key_without_modifiers() {
            Key::Character(c) if cmd && !ctrl => c.to_lowercase(),
            _ => String::new(),
        };
        if letter == "d" && !shift {
            // Never falls through to ⌘D "detach" while typing in a file.
            self.select_next();
            return Action::Moved;
        }
        if self.others.is_empty() {
            if self.word_pick.is_some() && self.selection() != self.word_pick {
                self.word_pick = None;
            }
            return self.key_one(ev, mods);
        }
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.single();
                return Action::Moved;
            }
            Key::Named(NamedKey::Tab) if shift => {}
            Key::Named(NamedKey::Tab) if self.ranges().iter().any(|&(s, e)| self.line_of(s) != self.line_of(e)) => {}
            Key::Named(_) => return self.each(|ed, _| ed.key_one(ev, mods)),
            _ => {}
        }
        match letter.as_str() {
            "c" => return self.clip_all(false),
            "x" => return self.clip_all(true),
            "v" => return self.paste_all(),
            "z" => return self.key_one(ev, mods),
            // Line-wide commands (comment, indent, select all…) act on the main cursor.
            "a" | "/" | "[" | "]" | "l" => {
                self.single();
                return self.key_one(ev, mods);
            }
            "" if !cmd => return self.each(|ed, _| ed.key_one(ev, mods)),
            _ => {}
        }
        Action::Ignored
    }

    fn key_one(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Action {
        let (cmd, alt, shift, ctrl) = (mods.super_key(), mods.alt_key(), mods.shift_key(), mods.control_key());
        let len = self.rope.len_chars();
        let changed = |b: bool| if b { Action::Changed { typed: None } } else { Action::Moved };
        let keep_goal = matches!(
            ev.logical_key,
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown | NamedKey::PageUp | NamedKey::PageDown)
        );
        let result = match &ev.logical_key {
            Key::Named(k @ (NamedKey::ArrowLeft | NamedKey::ArrowRight)) => {
                let right = *k == NamedKey::ArrowRight;
                if !shift && !cmd && !alt {
                    if let Some((s, e)) = self.selection() {
                        self.set_cursor(if right { e } else { s }, false);
                        return Action::Moved;
                    }
                }
                let line = self.line_of(self.cursor);
                let target = match (cmd, alt, right) {
                    (true, _, false) => self.home(),
                    (true, _, true) => self.line_end(line),
                    (false, true, false) => self.word_left(self.cursor),
                    (false, true, true) => self.word_right(self.cursor),
                    (false, false, false) => self.cursor.saturating_sub(1),
                    (false, false, true) => (self.cursor + 1).min(len),
                };
                self.set_cursor(target, shift);
                Action::Moved
            }
            Key::Named(NamedKey::ArrowUp) if cmd => {
                self.set_cursor(0, shift);
                Action::Moved
            }
            Key::Named(NamedKey::ArrowDown) if cmd => {
                self.set_cursor(len, shift);
                Action::Moved
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.vertical(-1, shift);
                Action::Moved
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.vertical(1, shift);
                Action::Moved
            }
            Key::Named(NamedKey::PageUp) => {
                self.vertical(-(self.page.max(1) as isize), shift);
                self.scroll_y = self.scroll_y.saturating_sub(self.page);
                Action::Moved
            }
            Key::Named(NamedKey::PageDown) => {
                self.vertical(self.page.max(1) as isize, shift);
                self.scroll_y += self.page;
                Action::Moved
            }
            Key::Named(NamedKey::Home) => {
                let t = if cmd { 0 } else { self.home() };
                self.set_cursor(t, shift);
                Action::Moved
            }
            Key::Named(NamedKey::End) => {
                let t = if cmd { len } else { self.line_end(self.line_of(self.cursor)) };
                self.set_cursor(t, shift);
                Action::Moved
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some((s, e)) = self.selection() {
                    return changed(self.delete(s, e));
                }
                let line = self.line_of(self.cursor);
                let start = if cmd {
                    let ls = self.line_start(line);
                    if ls == self.cursor { self.cursor.saturating_sub(1) } else { ls }
                } else if alt || ctrl {
                    self.word_left(self.cursor)
                } else {
                    // In leading whitespace, delete back to the previous indent stop.
                    let ls = self.line_start(line);
                    let before: String = self.rope.slice(ls..self.cursor).to_string();
                    if !before.is_empty() && before.chars().all(|c| c == ' ') && !self.indent.starts_with('\t') {
                        let n = before.len();
                        let back = match n % self.tab_width { 0 => self.tab_width, r => r };
                        self.cursor - back.min(n)
                    } else {
                        self.cursor.saturating_sub(1)
                    }
                };
                changed(self.delete(start, self.cursor))
            }
            Key::Named(NamedKey::Delete) => {
                if let Some((s, e)) = self.selection() {
                    return changed(self.delete(s, e));
                }
                let line = self.line_of(self.cursor);
                let end = if cmd {
                    self.line_end(line).max(self.cursor + 1)
                } else if alt {
                    self.word_right(self.cursor)
                } else {
                    self.cursor + 1
                };
                changed(self.delete(self.cursor, end))
            }
            Key::Named(NamedKey::Enter) if !cmd && !ctrl => {
                self.newline();
                Action::Changed { typed: Some('\n') }
            }
            Key::Named(NamedKey::Tab) if !cmd && !ctrl => {
                let multiline = self.selection().is_some_and(|(s, e)| self.line_of(s) != self.line_of(e));
                if shift || multiline {
                    self.indent_lines(shift);
                } else if self.indent == "\t" {
                    self.insert("\t");
                } else {
                    let (line, col) = self.line_col(self.cursor);
                    let d = self.display_col(line, col);
                    let n = self.tab_width - d % self.tab_width;
                    self.insert(&" ".repeat(n));
                }
                Action::Changed { typed: None }
            }
            Key::Named(NamedKey::Space) if !cmd && !ctrl => {
                self.insert(" ");
                Action::Changed { typed: Some(' ') }
            }
            Key::Named(_) => Action::Ignored,
            _ if cmd && !ctrl => {
                let Key::Character(c) = ev.key_without_modifiers() else { return Action::Ignored };
                match c.to_lowercase().as_str() {
                    "a" => {
                        self.anchor = Some(0);
                        self.cursor = len;
                        Action::Moved
                    }
                    "c" | "x" => {
                        // Without a selection, copy/cut the whole line (like VS Code).
                        let (s, e) = self.selection().unwrap_or_else(|| {
                            let line = self.line_of(self.cursor);
                            (self.line_start(line), self.line_start(line + 1).max(self.line_end(line)))
                        });
                        let text = self.rope.slice(s..e).to_string();
                        let _ = arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text));
                        if c == "x" { changed(self.delete(s, e)) } else { Action::Moved }
                    }
                    "v" => {
                        let text = arboard::Clipboard::new().and_then(|mut cb| cb.get_text()).unwrap_or_default();
                        self.insert(&text.replace("\r\n", "\n"));
                        Action::Changed { typed: None }
                    }
                    "z" => changed(if shift { self.redo() } else { self.undo() }),
                    "/" => changed(self.toggle_comment()),
                    "]" => {
                        self.indent_lines(false);
                        Action::Changed { typed: None }
                    }
                    "[" => {
                        self.indent_lines(true);
                        Action::Changed { typed: None }
                    }
                    "l" => {
                        let line = self.line_of(self.cursor);
                        self.anchor = Some(self.line_start(line));
                        self.cursor = self.line_start(line + 1).max(self.line_end(line));
                        Action::Moved
                    }
                    _ => Action::Ignored,
                }
            }
            _ if ctrl && !cmd => {
                let Key::Character(c) = ev.key_without_modifiers() else { return Action::Ignored };
                let line = self.line_of(self.cursor);
                match c.as_str() {
                    "a" => self.set_cursor(self.line_start(line), shift),
                    "e" => self.set_cursor(self.line_end(line), shift),
                    "k" => return changed(self.delete(self.cursor, self.line_end(line).max(self.cursor + 1))),
                    _ => return Action::Ignored,
                }
                Action::Moved
            }
            _ => match &ev.text {
                Some(t) if !t.chars().any(|c| c.is_control()) => {
                    self.insert(t);
                    Action::Changed { typed: t.chars().last() }
                }
                _ => Action::Ignored,
            },
        };
        if !keep_goal && result != Action::Ignored {
            self.goal_col = None;
        }
        result
    }

    /// Distinct identifiers in the buffer (for word completion).
    pub fn words(&self, out: &mut std::collections::HashSet<String>) {
        if self.rope.len_chars() > 2_000_000 {
            return;
        }
        let mut cur = String::new();
        for c in self.rope.chars() {
            if is_ident(c) {
                cur.push(c);
            } else if !cur.is_empty() {
                if cur.chars().count() >= 3 && !cur.chars().next().unwrap().is_ascii_digit() {
                    out.insert(std::mem::take(&mut cur));
                } else {
                    cur.clear();
                }
            }
        }
    }
}

fn detect_indent(text: &str, tab_width: usize) -> String {
    let mut tabs = 0;
    let mut spaces = [0usize; 9];
    for line in text.lines().take(2000) {
        if line.starts_with('\t') {
            tabs += 1;
        } else {
            let n = line.chars().take_while(|c| *c == ' ').count();
            if n > 0 && n <= 8 && line.len() > n {
                spaces[n] += 1;
            }
        }
    }
    let space_lines: usize = spaces.iter().sum();
    if tabs > space_lines {
        return "\t".into();
    }
    // Smallest common indent among 2 and 4.
    if spaces[2] > spaces[4] / 2 && spaces[2] > 0 {
        return "  ".into();
    }
    " ".repeat(tab_width)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(text: &str) -> Editor {
        let dir = std::env::temp_dir().join(format!("wicterm-ed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = dir.join(format!("t{n}.rs"));
        std::fs::write(&p, text).unwrap();
        Editor::open(&p, 4, highlight::theme("base16-ocean.dark")).unwrap()
    }

    #[test]
    fn newline_indents_and_splits_brackets() {
        let mut e = ed("fn main() {}\n");
        e.cursor = 11; // between { and }
        e.newline();
        assert_eq!(e.text(), "fn main() {\n    \n}\n");
        assert_eq!(e.line_col(e.cursor), (1, 4));
    }

    #[test]
    fn comment_toggle_and_undo() {
        let mut e = ed("a();\n    b();\n");
        e.anchor = Some(0);
        e.cursor = e.rope.len_chars();
        assert!(e.toggle_comment());
        assert_eq!(e.text(), "// a();\n//     b();\n");
        assert!(e.toggle_comment());
        assert_eq!(e.text(), "a();\n    b();\n");
        assert!(e.undo());
        assert_eq!(e.text(), "// a();\n//     b();\n");
    }

    #[test]
    fn cmd_d_adds_whole_word_occurrences() {
        let mut e = ed("let foo = foobar;\nfoo(foo);\n");
        e.cursor = 5; // inside the first "foo"
        assert!(e.select_next());
        assert_eq!(e.ranges(), vec![(4, 7)]);
        // "foobar" is skipped: the pick came from a word, so only whole words.
        assert!(e.select_next());
        assert!(e.select_next());
        let mut r = e.ranges();
        r.sort();
        assert_eq!(r, vec![(4, 7), (18, 21), (22, 25)]);
        // Everything found: another ⌘D adds nothing.
        assert!(!e.select_next());
        e.insert_all("bar");
        assert_eq!(e.text(), "let bar = foobar;\nbar(bar);\n");
        assert_eq!(e.others.len(), 2);
        // One undo step brings back the text and the three selections.
        assert!(e.undo());
        assert_eq!(e.text(), "let foo = foobar;\nfoo(foo);\n");
        assert_eq!(e.ranges().len(), 3);
    }

    #[test]
    fn cmd_d_on_a_selection_matches_inside_words() {
        let mut e = ed("ab abc ab\n");
        e.anchor = Some(0);
        e.cursor = 2;
        assert!(e.select_next());
        assert!(e.select_next());
        let mut r = e.ranges();
        r.sort();
        assert_eq!(r, vec![(0, 2), (3, 5), (7, 9)]);
    }

    #[test]
    fn column_selection_one_cursor_per_line() {
        let mut e = ed("abcdef\nab\nx\nabcdef\n");
        e.block_select((0, 2), (3, 4));
        let mut r = e.ranges();
        r.sort();
        // "ab" reaches column 2 (an empty piece); "x" does not and is skipped.
        assert_eq!(r, vec![(2, 4), (14, 16)]);
        assert_eq!(e.others.len(), 2);
        assert_eq!(e.cursor, 16); // main cursor on the line the mouse is on
        e.insert_all("X");
        assert_eq!(e.text(), "abXef\nabX\nx\nabXef\n");
        // Zero width: a caret on every line, clamped to short ones.
        let mut e = ed("abcdef\nab\nabcdef\n");
        e.block_select((0, 4), (2, 4));
        e.insert_all("|");
        assert_eq!(e.text(), "abcd|ef\nab|\nabcd|ef\n");
    }

    #[test]
    fn touching_cursors_merge() {
        let mut e = ed("aaaa\n");
        e.block_select((0, 2), (0, 2));
        e.others.push(Sel { anchor: None, cursor: 2, goal: None });
        e.others.push(Sel { anchor: Some(1), cursor: 3, goal: None });
        e.merge_sels();
        assert!(e.others.is_empty());
        assert_eq!(e.selection(), Some((1, 3)));
    }

    #[test]
    fn display_columns_expand_tabs() {
        let e = ed("\tx = 1\n");
        assert_eq!(e.display_col(0, 1), 4);
        assert_eq!(e.col_for_display(0, 4), 1);
        assert_eq!(e.indent, "\t");
    }
}
