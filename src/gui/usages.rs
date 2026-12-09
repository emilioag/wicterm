//! Find usages (⇧F12, ⌥F7, ⌘⇧-click, or ⌘-click on a declaration): every
//! place the symbol under the cursor is used, from the language server
//! (textDocument/references) or, without one, a whole-word search of the
//! project's files in the same language. Listed in the sidebar's Usages
//! panel, grouped by file; a click (or F4 / ⇧F4) goes there.

use super::gotodef;
use super::lsp::{self, LspPos};
use super::workspace::char_from_lsp;
use super::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Stop the text search after this many matches.
const MAX_MATCHES: usize = 5000;

/// Search counter, shared by every session (a late reply never lands in another's list).
static SEARCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub path: PathBuf,
    pub line: usize,
    /// Char column of the match and its length in chars.
    pub col: usize,
    pub len: usize,
    /// The line, tabs as spaces (match columns refer to it untrimmed).
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UsageHit {
    /// A file's header: fold / unfold its usages.
    File(PathBuf),
    /// A usage (index into the list).
    Item(usize),
}

/// A text search finished (`r#gen` matches `Usages::r#gen`).
#[derive(Debug)]
pub struct ScanDone {
    pub r#gen: u64,
    pub items: Vec<Usage>,
}

#[derive(Default)]
pub struct Usages {
    pub word: String,
    /// The file the search started from (listed first).
    pub origin: PathBuf,
    pub root: PathBuf,
    /// Grouped by file (origin first, then by path), in line order.
    pub items: Vec<Usage>,
    /// "pyright", "text search"… (shown under the list).
    pub source: String,
    /// Still searching.
    pub busy: bool,
    /// Pending server request.
    req: Option<i64>,
    /// Bumped on each search so a late text search is dropped.
    r#gen: u64,
    /// Usage last jumped to.
    pub sel: Option<usize>,
    pub collapsed: HashSet<PathBuf>,
    pub scroll: usize,
    /// Row of the selection the list last scrolled to.
    follow: Option<usize>,
}

/// A row of the panel.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    /// Header of the file of usage `first`, with `count` usages.
    File { first: usize, count: usize },
    Item(usize),
}

impl Usages {
    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut i = 0;
        while i < self.items.len() {
            let path = &self.items[i].path;
            let count = self.items[i..].iter().take_while(|u| &u.path == path).count();
            rows.push(Row::File { first: i, count });
            if !self.collapsed.contains(path) {
                rows.extend((i..i + count).map(Row::Item));
            }
            i += count;
        }
        rows
    }

    fn files(&self) -> usize {
        let mut n = 0;
        let mut last: Option<&Path> = None;
        for u in &self.items {
            if last != Some(u.path.as_path()) {
                n += 1;
                last = Some(&u.path);
            }
        }
        n
    }
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Char columns where `word` stands as a whole word in `line`.
fn word_matches(line: &str, word: &str) -> Vec<usize> {
    let mut out = Vec::new();
    if word.is_empty() {
        return out;
    }
    let mut from = 0;
    while let Some(i) = line[from..].find(word) {
        let s = from + i;
        let e = s + word.len();
        let before = line[..s].chars().next_back();
        let after = line[e..].chars().next();
        if !before.is_some_and(is_ident) && !after.is_some_and(is_ident) {
            out.push(line[..s].chars().count());
        }
        from = e;
    }
    out
}

/// A line as shown: tabs as single spaces (keeps char columns), no newline.
fn shown(line: &str) -> String {
    line.trim_end_matches(['\n', '\r']).replace('\t', " ")
}

/// Whole-word matches of `word` in the project's files of `origin`'s language.
/// `open` holds the text of files open in the editor (it may be unsaved).
pub fn text_search(root: &Path, origin: &Path, word: &str, open: &HashMap<PathBuf, String>) -> Vec<Usage> {
    let mut items = Vec::new();
    let mut scan = |p: &Path, text: &str| {
        if items.len() >= MAX_MATCHES || !text.contains(word) {
            return;
        }
        for (line, l) in text.lines().enumerate() {
            for col in word_matches(l, word) {
                items.push(Usage { path: p.to_path_buf(), line, col, len: word.chars().count(), text: shown(l) });
            }
        }
    };
    // With the project index, only the files that contain the word are read.
    if let Some(ix) = super::index::lookup(root) {
        let mut files: Vec<PathBuf> = ix
            .files_with_word(word)
            .into_iter()
            .filter(|p| p.starts_with(root) && gotodef::same_kind(origin, p))
            .collect();
        // Open buffers may have it unsaved.
        files.extend(open.keys().filter(|p| p.starts_with(root) && gotodef::same_kind(origin, p)).cloned());
        files.sort();
        files.dedup();
        for p in files {
            match open.get(&p) {
                Some(t) => scan(&p, t),
                None => {
                    if let Ok(t) = std::fs::read_to_string(&p) {
                        scan(&p, &t)
                    }
                }
            }
        }
    } else {
        gotodef::each_project_file(root, origin, |p, text| match open.get(p) {
            Some(t) => scan(p, t),
            None => scan(p, text),
        });
    }
    // Open files outside the project folder (or not of its kind) still count when it is the origin.
    if !origin.starts_with(root)
        && let Some(t) = open.get(origin)
    {
        scan(origin, t);
    }
    items
}

/// Origin first, then by path; in line order within a file. Duplicates dropped.
fn sort(items: &mut Vec<Usage>, origin: &Path) {
    items.sort_by(|a, b| {
        (a.path != origin, &a.path, a.line, a.col).cmp(&(b.path != origin, &b.path, b.line, b.col))
    });
    items.dedup_by(|a, b| a.path == b.path && a.line == b.line && a.col == b.col);
}

/// Char column for an LSP character offset in `line`.
fn col_from_lsp(line: &str, ch: u32, utf8: bool) -> usize {
    let mut acc = 0u32;
    let mut col = 0;
    for c in line.chars() {
        if acc >= ch {
            break;
        }
        acc += if utf8 { c.len_utf8() as u32 } else { c.len_utf16() as u32 };
        col += 1;
    }
    col
}

// ------------------------------------------------------------------ app

impl App {
    /// Find every use of the symbol at char `c` of the active file.
    pub(super) fn find_usages(&mut self, c: usize) {
        let Some(ed) = self.files.get(self.active_file) else { return };
        let (s, e) = ed.word_at(c);
        let word = ed.rope.slice(s..e).to_string();
        if word.is_empty() || !word.chars().all(is_ident) {
            self.toast("no symbol under the cursor");
            return;
        }
        let path = ed.path.clone();
        let untitled = ed.untitled;
        let pos = workspace::lsp_pos(ed, s, self.lsp.utf8(&path));
        let root = lsp::find_root(&path);
        let r#gen = SEARCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        self.usages = Usages {
            word,
            origin: path.clone(),
            root,
            busy: true,
            r#gen,
            ..Usages::default()
        };
        self.show_usages_panel();
        self.sync_lsp();
        let req = if untitled == 0 { self.lsp.references(&path, pos) } else { None };
        match req {
            Some(id) => {
                self.usages.req = Some(id);
                self.usages.source = self.lsp.server_name(&path).unwrap_or_else(|| "language server".into());
            }
            None => self.usages_text_search(),
        }
        self.redraw();
    }

    /// The window now shows session `new`: keep the usages listed for `old`
    /// and bring back `new`'s (none if it has not searched).
    pub(super) fn switch_usages_session(&mut self, old: Option<crate::proto::SessionId>, new: crate::proto::SessionId) {
        if old == Some(new) {
            return;
        }
        let mine = std::mem::take(&mut self.usages);
        // A search still running answers to the window, not to a session: drop it.
        if let Some(old) = old
            && !mine.busy
            && !mine.word.is_empty()
        {
            self.usages_stash.insert(old, mine);
        }
        self.usages = self.usages_stash.remove(&new).unwrap_or_default();
        self.redraw();
    }

    fn show_usages_panel(&mut self) {
        if !self.sidebar_visible {
            self.sidebar_visible = true;
            self.sync_size(false);
        }
        self.show_files = true;
        self.panel = SidebarPanel::Usages;
    }

    /// Search the project's text for the word, on a background thread.
    fn usages_text_search(&mut self) {
        let u = &mut self.usages;
        u.req = None;
        u.busy = true;
        u.source = "text search".into();
        let (root, origin, word, r#gen) = (u.root.clone(), u.origin.clone(), u.word.clone(), u.r#gen);
        let open: HashMap<PathBuf, String> =
            self.files.iter().filter(|f| f.untitled == 0 || f.path == origin).map(|f| (f.path.clone(), f.text())).collect();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let mut items = text_search(&root, &origin, &word, &open);
            sort(&mut items, &origin);
            let _ = proxy.send_event(UserEvent::Usages(ScanDone { r#gen, items }));
        });
    }

    pub(super) fn on_usages_scan(&mut self, done: ScanDone) {
        if done.r#gen != self.usages.r#gen || self.usages.req.is_some() {
            return;
        }
        self.usages.items = done.items;
        self.usages.busy = false;
        self.redraw();
    }

    pub(super) fn on_lsp_references(&mut self, id: i64, locs: Option<Vec<(PathBuf, LspPos, LspPos)>>, utf8: bool) {
        if self.usages.req != Some(id) {
            return;
        }
        self.usages.req = None;
        // No answer, or nothing (often a server still indexing): search the text.
        let Some(locs) = locs.filter(|l| !l.is_empty()) else {
            self.usages_text_search();
            return;
        };
        let mut disk: HashMap<PathBuf, Option<Vec<String>>> = HashMap::new();
        let mut items = Vec::new();
        for (path, start, end) in locs {
            let line = start.0 as usize;
            let (text, col, len) = if let Some(ed) = self.files.iter().find(|f| f.path == path) {
                let s = char_from_lsp(ed, start, utf8);
                let e = if end.0 == start.0 { char_from_lsp(ed, end, utf8) } else { s };
                let (l, col) = ed.line_col(s);
                (shown(&ed.rope.line(l).to_string()), col, e.saturating_sub(s))
            } else {
                let lines = disk
                    .entry(path.clone())
                    .or_insert_with(|| std::fs::read_to_string(&path).ok().map(|t| t.lines().map(String::from).collect()));
                let raw = lines.as_ref().and_then(|l| l.get(line)).cloned().unwrap_or_default();
                let col = col_from_lsp(&raw, start.1, utf8);
                let end = if end.0 == start.0 { col_from_lsp(&raw, end.1, utf8) } else { col };
                (shown(&raw), col, end.saturating_sub(col))
            };
            let len = if len == 0 { self.usages.word.chars().count() } else { len };
            items.push(Usage { path, line, col, len, text });
        }
        let origin = self.usages.origin.clone();
        sort(&mut items, &origin);
        self.usages.items = items;
        self.usages.busy = false;
        self.redraw();
    }

    /// Open usage `i`, its name selected.
    pub(super) fn usages_jump(&mut self, i: usize) {
        let Some(u) = self.usages.items.get(i).cloned() else { return };
        self.usages.sel = Some(i);
        let back = self.files.get(self.active_file).map(|e| (e.path.clone(), e.cursor));
        if !self.open_file(&u.path) {
            return;
        }
        if let Some(back) = back {
            self.nav_back.push(back);
            if self.nav_back.len() > 100 {
                self.nav_back.remove(0);
            }
        }
        let rows = self.editor_geom.map(|g| g.rows).unwrap_or(20);
        let ed = &mut self.files[self.active_file];
        let line = u.line.min(ed.rope.len_lines().saturating_sub(1));
        let s = ed.line_start(line) + u.col.min(ed.line_len(line));
        let e = ed.line_start(line) + (u.col + u.len).min(ed.line_len(line));
        ed.single();
        ed.set_cursor(s, false);
        ed.set_cursor(e, true);
        ed.center_cursor(rows);
        self.focus_editor = true;
        self.redraw();
    }

    /// F4 / ⇧F4: the next (previous) usage.
    pub(super) fn usages_step(&mut self, forward: bool) {
        let n = self.usages.items.len();
        if n == 0 {
            self.toast("no usages listed: ⇧F12 on a symbol finds them");
            return;
        }
        let i = match self.usages.sel {
            Some(i) if forward => (i + 1) % n,
            Some(i) => (i + n - 1) % n,
            None if forward => 0,
            None => n - 1,
        };
        self.usages.collapsed.remove(&self.usages.items[i].path.clone());
        self.usages_jump(i);
    }

    pub(super) fn usages_click(&mut self, hit: UsageHit) {
        match hit {
            UsageHit::File(p) => {
                if !self.usages.collapsed.remove(&p) {
                    self.usages.collapsed.insert(p);
                }
                self.redraw();
            }
            UsageHit::Item(i) => self.usages_jump(i),
        }
    }

    pub(super) fn draw_usages_panel(&mut self, r: &mut Renderer, l: &Layout, sb: Rect, y: f32) {
        r.font(FontArea::Files);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (sb_bg, sb_fg, sb_active, muted, accent) = (th.sb_bg, th.sb_fg, th.sb_active, th.sb_muted, th.accent);
        let x0 = sb.x + cw;
        let inner = ((sb.w - 2.0 * cw) / cw).floor().max(4.0) as usize;
        let (mx, my) = self.mouse;
        let u = &self.usages;
        let detail = if u.word.is_empty() { String::new() } else { u.word.clone() };
        self.panel_header(r, x0, y, inner, "USAGES", &detail);
        let top = y + ch * 1.35;
        let bottom = sb.h - ch * 1.6;
        self.files_rect = Rect { x: sb.x, y: top, w: sb.w, h: (bottom - top).max(0.0) };
        let visible = ((bottom - top) / ch).floor().max(0.0) as usize;
        let u = &self.usages;
        // Footer: how many, and where they come from.
        if !u.word.is_empty() {
            let footer = if u.busy {
                format!("searching… ({})", u.source)
            } else {
                let n = u.items.len();
                let f = u.files();
                format!(
                    "{n} usage{} in {f} file{} · {}",
                    if n == 1 { "" } else { "s" },
                    if f == 1 { "" } else { "s" },
                    u.source
                )
            };
            r.text(x0, bottom + ch * 0.3, &footer, with_alpha(muted, 0.8), false, inner);
        }
        let msg = if u.word.is_empty() {
            Some("⇧F12 or ⌘⇧-click on a symbol")
        } else if u.busy && u.items.is_empty() {
            Some("(searching…)")
        } else if u.items.is_empty() {
            Some("(no usages)")
        } else {
            None
        };
        if let Some(msg) = msg {
            r.text(x0, top, msg, muted, false, inner);
            return;
        }
        let rows = u.rows();
        let n = rows.len();
        let max_scroll = n.saturating_sub(visible);
        let mut scroll = u.scroll.min(max_scroll);
        let sel_row = u.sel.and_then(|s| rows.iter().position(|r| *r == Row::Item(s)));
        if let Some(c) = sel_row.filter(|_| sel_row != u.follow) {
            if c < scroll {
                scroll = c;
            } else if c >= scroll + visible {
                scroll = (c + 1).saturating_sub(visible);
            }
        }
        let root = u.root.clone();
        let ic = self.icons(r);
        let mut hits = Vec::new();
        let u = &self.usages;
        // Width of the line numbers in this list.
        let num_w = u.items.iter().map(|it| (it.line + 1).to_string().len()).max().unwrap_or(1);
        for (ri, row) in rows.iter().enumerate().skip(scroll).take(visible) {
            let ry = top + (ri - scroll) as f32 * ch;
            let rect = Rect { x: sb.x, y: ry, w: sb.w, h: ch };
            let (rx, rw) = (sb.x + l.scale * 4.0, sb.w - l.scale * 8.0);
            let selected = Some(ri) == sel_row;
            if selected {
                r.rect(rx, ry, rw, ch, sb_active);
                r.rect(rx, ry, (2.0 * l.scale).round(), ch, accent);
            } else if rect.contains(mx, my) {
                r.rect(rx, ry, rw, ch, mix(sb_bg, sb_active, 0.6));
            }
            match *row {
                Row::File { first, count } => {
                    let path = &u.items[first].path;
                    let open = !u.collapsed.contains(path);
                    r.text(x0, ry, ic.chevron(open), muted, false, 1);
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let dir = path
                        .parent()
                        .map(|d| d.strip_prefix(&root).unwrap_or(d))
                        .map(|d| d.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let badge = count.to_string();
                    let room = inner.saturating_sub(2 + badge.len() + 1);
                    let used = r.text(x0 + 2.0 * cw, ry, &name, sb_fg, true, room);
                    if !dir.is_empty() && used + 2 < room {
                        r.text(x0 + (2 + used + 1) as f32 * cw, ry, &dir, with_alpha(muted, 0.85), false, room - used - 1);
                    }
                    let bx = x0 + (inner - badge.len()) as f32 * cw;
                    r.text(bx, ry, &badge, muted, false, badge.len());
                    hits.push((rect, Hit::Usage(UsageHit::File(path.clone()))));
                }
                Row::Item(i) => {
                    let it = &u.items[i];
                    let x = x0 + 2.0 * cw;
                    let num = format!("{:>num_w$}", it.line + 1);
                    r.text(x, ry, &num, with_alpha(muted, 0.8), false, num_w);
                    // The line, leading blanks dropped, the match kept in view.
                    let room = inner.saturating_sub(2 + num_w + 1);
                    let indent = it.text.chars().take_while(|c| c.is_whitespace()).count();
                    let mut skip = indent.min(it.col);
                    if it.col + it.len > skip + room {
                        skip = (it.col + it.len + 4).saturating_sub(room).min(it.col);
                    }
                    let text: String = it.text.chars().skip(skip).collect();
                    let tx = x + (num_w + 1) as f32 * cw;
                    let mc = it.col - skip;
                    if mc < room {
                        let w = it.len.min(room - mc) as f32 * cw;
                        r.rect(tx + mc as f32 * cw, ry, w, ch, with_alpha(accent, 0.28));
                    }
                    let color = if selected { sb_fg } else { mix(sb_fg, muted, 0.25) };
                    r.text(tx, ry, &text, color, false, room);
                    hits.push((rect, Hit::Usage(UsageHit::Item(i))));
                }
            }
        }
        if max_scroll > 0 {
            let track = bottom - top;
            let thumb = (track * visible as f32 / n as f32).max(ch);
            let ty = top + (track - thumb) * scroll as f32 / max_scroll as f32;
            let sx = match self.sidebar_pos {
                SidebarPosition::Left => sb.x + sb.w - 5.0 * l.scale,
                SidebarPosition::Right => sb.x + 2.0 * l.scale,
            };
            r.rect(sx, ty, 3.0 * l.scale, thumb, with_alpha(muted, 0.6));
        }
        self.hits.extend(hits);
        self.usages.scroll = scroll;
        self.usages.follow = sel_row;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_words_only() {
        assert_eq!(word_matches("foo(foo_bar, foo) + afoo + foo", "foo"), vec![0, 13, 27]);
        assert_eq!(word_matches("$el = el + el2", "el"), vec![6]);
        assert_eq!(word_matches("ñame = ñame", "ñame"), vec![0, 7]);
        assert!(word_matches("anything", "").is_empty());
    }

    #[test]
    fn lsp_columns_to_chars() {
        // "é" is 2 bytes in UTF-8, 1 unit in UTF-16; "😀" is 4 / 2.
        let line = "é😀 x";
        assert_eq!(col_from_lsp(line, 3, false), 2);
        assert_eq!(col_from_lsp(line, 6, true), 2);
        assert_eq!(col_from_lsp(line, 99, false), 4);
    }

    #[test]
    fn origin_first_then_path_and_line() {
        let u = |p: &str, line| Usage { path: p.into(), line, col: 0, len: 1, text: String::new() };
        let mut v = vec![u("/a.py", 3), u("/z.py", 1), u("/a.py", 1), u("/z.py", 1), u("/b.py", 0)];
        sort(&mut v, Path::new("/z.py"));
        let got: Vec<_> = v.iter().map(|x| (x.path.to_string_lossy().into_owned(), x.line)).collect();
        assert_eq!(got, vec![("/z.py".into(), 1), ("/a.py".into(), 1), ("/a.py".into(), 3), ("/b.py".into(), 0)]);
    }

    #[test]
    fn text_search_finds_project_files() {
        let dir = std::env::temp_dir().join(format!("wicterm-usages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules")).unwrap();
        std::fs::write(dir.join("main.py"), "from pkg.m import Foo\n\nx = Foo()\n").unwrap();
        std::fs::write(dir.join("pkg/m.py"), "class Foo:\n    pass\n").unwrap();
        std::fs::write(dir.join("node_modules/x.py"), "Foo\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "Foo\n").unwrap();
        let origin = dir.join("main.py");
        let mut open = HashMap::new();
        // The open buffer wins over the file on disk.
        open.insert(origin.clone(), "from pkg.m import Foo\n\nx = Foo()\ny = Foo\n".to_string());
        let mut items = text_search(&dir, &origin, "Foo", &open);
        sort(&mut items, &origin);
        let got: Vec<_> = items.iter().map(|u| (u.path.strip_prefix(&dir).unwrap().to_string_lossy().into_owned(), u.line, u.col)).collect();
        assert_eq!(
            got,
            vec![("main.py".into(), 0, 18), ("main.py".into(), 2, 4), ("main.py".into(), 3, 4), ("pkg/m.py".into(), 0, 6)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
