//! Find / replace bar of the editor: ⌘F finds, ⌥⌘F also replaces.
//! Matching is literal and smart-case (case-sensitive once the query has an
//! uppercase letter).

use super::textfield::TextField;
use super::*;
use ropey::Rope;

pub struct Find {
    pub query: TextField,
    pub replace: TextField,
    pub show_replace: bool,
    /// 0: query field, 1: replace field, 2: the editor has the keyboard.
    pub focus: u8,
    /// Matches in the active file, as sorted char ranges.
    pub matches: Vec<(usize, usize)>,
    /// What `matches` was computed for: (path, untitled no., version, query).
    key: Option<(PathBuf, u32, i32, String)>,
}

const MAX_MATCHES: usize = 10_000;

/// Literal, smart-case search over the whole buffer.
pub fn search(rope: &Rope, query: &str) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    let text = rope.to_string();
    let case = query.chars().any(char::is_uppercase);
    // ASCII lowercasing keeps byte offsets valid.
    let (hay, needle) = if case { (text, query.to_string()) } else { (text.to_ascii_lowercase(), query.to_ascii_lowercase()) };
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = hay[from..].find(&needle) {
        let b = from + i;
        let e = b + needle.len();
        out.push((rope.byte_to_char(b), rope.byte_to_char(e)));
        if out.len() >= MAX_MATCHES {
            break;
        }
        from = e;
    }
    out
}

/// Clickable parts of the bar.
pub const F_QUERY: u8 = 0;
pub const F_REPLACE: u8 = 1;
pub const F_PREV: u8 = 2;
pub const F_NEXT: u8 = 3;
pub const F_CLOSE: u8 = 4;
pub const F_REPLACE_ONE: u8 = 5;
pub const F_REPLACE_ALL: u8 = 6;

impl App {
    /// ⌘F / ⌥⌘F. The selection (one line) becomes the query.
    pub(super) fn open_find(&mut self, replace: bool) {
        if self.files.is_empty() {
            self.toast("open a file first (⌘P)");
            return;
        }
        self.focus_editor = true;
        self.close_completion();
        let picked = self.files.get(self.active_file).and_then(|ed| {
            let (s, e) = ed.selection()?;
            let t = ed.rope.slice(s..e).to_string();
            (!t.contains('\n') && t.chars().count() <= 200).then_some(t)
        });
        match &mut self.find {
            Some(f) => {
                if let Some(t) = picked {
                    f.query = TextField::selected(&t);
                } else {
                    f.query = TextField::selected(&f.query.text());
                }
                f.show_replace |= replace;
                f.focus = F_QUERY;
            }
            None => {
                self.find = Some(Find {
                    query: TextField::selected(&picked.unwrap_or_default()),
                    replace: TextField::default(),
                    show_replace: replace,
                    focus: F_QUERY,
                    matches: Vec::new(),
                    key: None,
                });
            }
        }
        self.find_refresh();
        self.redraw();
    }

    pub(super) fn close_find(&mut self) {
        self.find = None;
        self.focus_editor = !self.files.is_empty();
        self.redraw();
    }

    /// The find bar has the keyboard (its fields get the keys).
    pub(super) fn find_focused(&self) -> bool {
        self.editor_focused() && self.find.as_ref().is_some_and(|f| f.focus < 2)
    }

    /// Recompute matches if the file, its text or the query changed.
    pub(super) fn find_refresh(&mut self) {
        let (Some(f), Some(ed)) = (&mut self.find, self.files.get(self.active_file)) else { return };
        let q = f.query.text();
        let key = (ed.path.clone(), ed.untitled, ed.version, q.clone());
        if f.key.as_ref() != Some(&key) {
            f.matches = search(&ed.rope, &q);
            f.key = Some(key);
        }
    }

    /// The query was edited: jump to the first match from where we are.
    pub(super) fn find_changed(&mut self) {
        if !self.find.as_ref().is_some_and(|f| f.focus == F_QUERY) {
            return;
        }
        self.find_refresh();
        let Some(ed) = self.files.get(self.active_file) else { return };
        let origin = ed.selection().map(|s| s.0).unwrap_or(ed.cursor);
        let m = &self.find.as_ref().unwrap().matches;
        if m.is_empty() {
            self.redraw();
            return;
        }
        let i = m.iter().position(|r| r.0 >= origin).unwrap_or(0);
        self.find_select(i);
    }

    fn find_select(&mut self, i: usize) {
        let Some(&(s, e)) = self.find.as_ref().and_then(|f| f.matches.get(i)) else { return };
        let (rows, cols) = self.editor_geom.map(|g| (g.rows, g.cols)).unwrap_or((20, 80));
        let Some(ed) = self.files.get_mut(self.active_file) else { return };
        ed.single();
        ed.anchor = Some(s);
        ed.cursor = e;
        ed.center_cursor(rows);
        ed.ensure_visible(rows, cols);
        self.redraw();
    }

    /// Index of the match the editor selection is on, if any.
    fn find_current(&self) -> Option<usize> {
        let sel = self.files.get(self.active_file)?.selection()?;
        self.find.as_ref()?.matches.binary_search(&sel).ok()
    }

    /// ⌘G / ⇧⌘G / Enter: next or previous match, wrapping around.
    pub(super) fn find_step(&mut self, forward: bool) {
        if self.find.is_none() {
            self.open_find(false);
            return;
        }
        self.find_refresh();
        let Some(ed) = self.files.get(self.active_file) else { return };
        let (start, at_match) = match self.find_current() {
            Some(i) => (self.find.as_ref().unwrap().matches[i].0, true),
            None => (ed.selection().map(|s| s.0).unwrap_or(ed.cursor), false),
        };
        let m = &self.find.as_ref().unwrap().matches;
        if m.is_empty() {
            return;
        }
        let i = if forward {
            m.iter().position(|r| if at_match { r.0 > start } else { r.0 >= start }).unwrap_or(0)
        } else {
            m.iter().rposition(|r| r.0 < start).unwrap_or(m.len() - 1)
        };
        self.find_select(i);
    }

    /// Replace the match under the selection, then go to the next one.
    pub(super) fn replace_one(&mut self) {
        self.find_refresh();
        let Some(i) = self.find_current() else {
            self.find_step(true);
            return;
        };
        let f = self.find.as_ref().unwrap();
        let (s, e) = f.matches[i];
        let rep = f.replace.text();
        let Some(ed) = self.files.get_mut(self.active_file) else { return };
        ed.replace_range(s, e, &rep);
        let after = s + rep.chars().count();
        self.sync_lsp();
        self.find_refresh();
        let m = &self.find.as_ref().unwrap().matches;
        if let Some(j) = m.iter().position(|r| r.0 >= after).or((!m.is_empty()).then_some(0)) {
            self.find_select(j);
        }
        self.redraw();
    }

    pub(super) fn replace_all(&mut self) {
        self.find_refresh();
        let Some(f) = &self.find else { return };
        let (matches, rep) = (f.matches.clone(), f.replace.text());
        let Some(ed) = self.files.get_mut(self.active_file) else { return };
        let n = ed.replace_all(&matches, &rep);
        self.sync_lsp();
        self.find_refresh();
        self.toast(match n {
            0 => "nothing to replace".to_string(),
            1 => "replaced 1 match".to_string(),
            n => format!("replaced {n} matches"),
        });
        self.redraw();
    }

    /// Keys the find bar's fields don't use themselves (Enter, Esc, Tab).
    pub(super) fn find_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        let Some(f) = &mut self.find else { return false };
        let (shift, cmd) = (self.mods.shift_key(), self.mods.super_key());
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => self.close_find(),
            Key::Named(NamedKey::Tab) => {
                if f.show_replace {
                    f.focus = if f.focus == F_QUERY { F_REPLACE } else { F_QUERY };
                }
                self.redraw();
            }
            Key::Named(NamedKey::Enter) if f.focus == F_REPLACE => {
                if cmd { self.replace_all() } else { self.replace_one() }
            }
            Key::Named(NamedKey::Enter) => self.find_step(!shift),
            _ => return false,
        }
        true
    }

    pub(super) fn click_find(&mut self, code: u8) {
        let Some(f) = &mut self.find else { return };
        self.focus_editor = true;
        match code {
            F_QUERY | F_REPLACE => f.focus = code,
            F_PREV => self.find_step(false),
            F_NEXT => self.find_step(true),
            F_CLOSE => self.close_find(),
            F_REPLACE_ONE => self.replace_one(),
            F_REPLACE_ALL => self.replace_all(),
            _ => {}
        }
        self.redraw();
    }

    pub(super) fn find_bar_height(&self, ch: f32) -> f32 {
        match &self.find {
            Some(f) => (ch * 1.7).round() * if f.show_replace { 2.0 } else { 1.0 } + (ch * 0.2).round(),
            None => 0.0,
        }
    }

    /// Draw the bar at (x, y), `w` wide.
    pub(super) fn draw_find(&mut self, r: &mut Renderer, l: &Layout, x: f32, y: f32, w: f32) {
        let Some(f) = &self.find else { return };
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let h = self.find_bar_height(ch);
        let rh = (ch * 1.7).round();
        let (mx, my) = self.mouse;
        let focused = self.editor_focused() && self.focused;
        r.rect(x, y, w, h, th.sb_bg);
        r.rect(x, y + h - l.scale, w, l.scale.max(1.0), mix(th.sb_bg, th.fg, 0.1));
        let total = (w / cw) as usize;
        let label_w = if f.show_replace { 9 } else { 6 };
        let field_cells = total.saturating_sub(label_w + 34).clamp(10, 48);
        let fx = x + (label_w as f32 + 1.0) * cw;
        let fw = field_cells as f32 * cw + cw;
        let mut hits = Vec::new();
        let n = f.matches.len();
        let cur = self.find_current();
        let f = self.find.as_ref().unwrap();
        let rows: Vec<(&str, &TextField, u8)> = if f.show_replace {
            vec![("Find", &f.query, F_QUERY), ("Replace", &f.replace, F_REPLACE)]
        } else {
            vec![("Find", &f.query, F_QUERY)]
        };
        for (k, (label, field, code)) in rows.into_iter().enumerate() {
            let ry = y + (ch * 0.1).round() + k as f32 * rh;
            let ty = ry + ((rh - ch) / 2.0).round();
            r.text(x + cw, ty, label, th.sb_muted, false, label_w);
            let has = focused && f.focus == code;
            let bx = Rect { x: fx - cw * 0.5, y: ry + rh * 0.12, w: fw, h: rh * 0.76 };
            let radius = (4.0 * l.scale).round();
            r.rrect(bx.x, bx.y, bx.w, bx.h, radius, if has { th.accent } else { mix(th.sb_bg, th.fg, 0.18) });
            r.rrect(bx.x + l.scale, bx.y + l.scale, bx.w - 2.0 * l.scale, bx.h - 2.0 * l.scale, radius - l.scale, th.bg);
            if has {
                field.draw(r, fx, ty, field_cells, th.fg, th.accent, false);
            } else {
                let t = field.text();
                r.text(fx, ty, &t, th.sb_fg, false, field_cells);
            }
            hits.push((bx, Hit::Find(code)));
            // Buttons after the field.
            let mut bxp = bx.x + bx.w + cw;
            let mut button = |r: &mut Renderer, bxp: &mut f32, text: &str, code: u8, color: Rgba| {
                let cells = text.chars().count();
                let rect = Rect { x: *bxp, y: bx.y, w: (cells as f32 + 1.0) * cw, h: bx.h };
                if rect.contains(mx, my) {
                    r.rrect(rect.x, rect.y, rect.w, rect.h, radius, mix(th.sb_bg, th.fg, 0.12));
                }
                r.text(rect.x + cw * 0.5, ty, text, color, false, cells);
                hits.push((rect, Hit::Find(code)));
                *bxp += rect.w + cw * 0.3;
            };
            if k == 0 {
                let count = if f.query.text().is_empty() {
                    String::new()
                } else if n == 0 {
                    "No results".into()
                } else {
                    let plus = if n >= MAX_MATCHES { "+" } else { "" };
                    match cur {
                        Some(i) => format!("{} of {n}{plus}", i + 1),
                        None => format!("{n}{plus} found"),
                    }
                };
                let cc = if n == 0 && !count.is_empty() { th.ansi[1] } else { th.sb_muted };
                let cells = 14usize;
                r.text(bxp, ty, &count, cc, false, cells);
                bxp += (cells as f32 + 1.0) * cw;
                button(r, &mut bxp, "↑", F_PREV, th.sb_fg);
                button(r, &mut bxp, "↓", F_NEXT, th.sb_fg);
            } else {
                button(r, &mut bxp, "Replace", F_REPLACE_ONE, th.sb_fg);
                button(r, &mut bxp, "All", F_REPLACE_ALL, th.sb_fg);
            }
        }
        // Close button at the right edge.
        let cr = Rect { x: x + w - cw * 3.0, y: y + (ch * 0.1).round() + rh * 0.12, w: cw * 2.0, h: rh * 0.76 };
        if cr.contains(mx, my) {
            r.rrect(cr.x, cr.y, cr.w, cr.h, (4.0 * l.scale).round(), mix(th.sb_bg, th.fg, 0.12));
        }
        r.text(cr.x + cw * 0.5, cr.y + (cr.h - ch) / 2.0, "×", th.sb_muted, false, 1);
        hits.push((cr, Hit::Find(F_CLOSE)));
        self.hits.extend(hits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_case_search() {
        let rope = Rope::from_str("Foo foo ñfoo\nFOO");
        assert_eq!(search(&rope, "foo"), vec![(0, 3), (4, 7), (9, 12), (13, 16)]);
        assert_eq!(search(&rope, "Foo"), vec![(0, 3)]);
        assert!(search(&rope, "").is_empty());
    }
}
