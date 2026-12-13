//! Single-line text field with the usual macOS editing keys, used for every
//! place the GUI takes text (session rename, history search…).

use super::render::{Renderer, Rgba, char_width};
use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    /// Not an editing key: the caller handles it (Enter, Escape, ↑↓, other ⌘ chords).
    Ignored,
    /// Cursor/selection moved or text copied.
    Handled,
    /// The text changed.
    Changed,
}

#[derive(Debug, Clone, Default)]
pub struct TextField {
    chars: Vec<char>,
    cursor: usize,
    anchor: Option<usize>,
    /// Several lines: ↵ breaks the line, ↑↓ move between lines.
    multiline: bool,
    /// Where the caret was last drawn (the IME's text being composed goes there).
    caret_px: std::cell::Cell<Option<(f32, f32, usize)>>,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl TextField {
    /// Where the caret was last drawn, and in which font face.
    pub fn caret_px(&self) -> Option<(f32, f32, usize)> {
        self.caret_px.get()
    }

    pub fn new(s: &str) -> Self {
        let chars: Vec<char> = s.chars().collect();
        let cursor = chars.len();
        TextField { chars, cursor, anchor: None, multiline: false, caret_px: Default::default() }
    }

    /// A text area of several lines, the caret at the start.
    pub fn multiline(s: &str) -> Self {
        let mut f = Self::new(&s.replace("\r\n", "\n").replace('\t', "  "));
        f.multiline = true;
        f.cursor = 0;
        f
    }

    /// Start of the line holding char `i`.
    fn line_start(&self, i: usize) -> usize {
        let mut j = i.min(self.chars.len());
        while j > 0 && self.chars[j - 1] != '\n' {
            j -= 1;
        }
        j
    }

    /// End of the line holding char `i` (before its '\n').
    fn line_end(&self, i: usize) -> usize {
        let mut j = i.min(self.chars.len());
        while j < self.chars.len() && self.chars[j] != '\n' {
            j += 1;
        }
        j
    }

    /// The char at `col` of the line above (`up`) or below the cursor.
    fn vertical(&self, up: bool) -> usize {
        let start = self.line_start(self.cursor);
        let col = self.cursor - start;
        if up {
            if start == 0 {
                return 0;
            }
            let prev = self.line_start(start - 1);
            (prev + col).min(start - 1)
        } else {
            let end = self.line_end(self.cursor);
            if end >= self.chars.len() {
                return self.chars.len();
            }
            let next = end + 1;
            (next + col).min(self.line_end(next))
        }
    }

    /// Put the caret at a line and column (clamped).
    pub fn set_line_col(&mut self, line: usize, col: usize) {
        let mut i = 0;
        for _ in 0..line {
            let e = self.line_end(i);
            if e >= self.chars.len() {
                break;
            }
            i = e + 1;
        }
        self.cursor = (i + col).min(self.line_end(i));
        self.anchor = None;
    }

    /// Text with everything selected (typing replaces it), like macOS rename fields.
    pub fn selected(s: &str) -> Self {
        let mut f = Self::new(s);
        f.anchor = Some(0);
        f
    }

    /// Select chars `from..to` (the cursor at `to`).
    pub fn select(&mut self, from: usize, to: usize) {
        let n = self.chars.len();
        self.anchor = Some(from.min(n));
        self.cursor = to.min(n);
    }

    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        (a != self.cursor).then(|| (a.min(self.cursor), a.max(self.cursor)))
    }

    fn delete_range(&mut self, s: usize, e: usize) -> bool {
        let (s, e) = (s.min(self.chars.len()), e.min(self.chars.len()));
        self.anchor = None;
        if s >= e {
            return false;
        }
        self.chars.drain(s..e);
        self.cursor = s;
        true
    }

    fn delete_selection(&mut self) -> bool {
        match self.selection() {
            Some((s, e)) => self.delete_range(s, e),
            None => false,
        }
    }

    /// Insert text at the cursor, replacing the selection. Line breaks become spaces.
    pub fn insert(&mut self, s: &str) -> bool {
        let deleted = self.delete_selection();
        let new: Vec<char> = if self.multiline {
            s.replace("\r\n", "\n").replace('\t', "  ").chars().filter(|c| *c == '\n' || !c.is_control()).collect()
        } else {
            s.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }).filter(|c| !c.is_control()).collect()
        };
        let n = new.len();
        self.chars.splice(self.cursor..self.cursor, new);
        self.cursor += n;
        self.anchor = None;
        deleted || n > 0
    }

    fn word_left(&self, mut i: usize) -> usize {
        while i > 0 && !is_word(self.chars[i - 1]) {
            i -= 1;
        }
        while i > 0 && is_word(self.chars[i - 1]) {
            i -= 1;
        }
        i
    }

    fn word_right(&self, mut i: usize) -> usize {
        let n = self.chars.len();
        while i < n && !is_word(self.chars[i]) {
            i += 1;
        }
        while i < n && is_word(self.chars[i]) {
            i += 1;
        }
        i
    }

    fn move_to(&mut self, target: usize, extend: bool) {
        if extend {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = target.min(self.chars.len());
    }

    pub fn key(&mut self, ev: &KeyEvent, mods: ModifiersState) -> Outcome {
        let (cmd, alt, shift, ctrl) = (mods.super_key(), mods.alt_key(), mods.shift_key(), mods.control_key());
        let len = self.chars.len();
        let changed = |b: bool| if b { Outcome::Changed } else { Outcome::Handled };
        match &ev.logical_key {
            Key::Named(k @ (NamedKey::ArrowLeft | NamedKey::ArrowRight)) => {
                let right = *k == NamedKey::ArrowRight;
                if !shift && !cmd && !alt {
                    if let Some((s, e)) = self.selection() {
                        self.move_to(if right { e } else { s }, false);
                        return Outcome::Handled;
                    }
                }
                let target = match (cmd, alt, right) {
                    (true, _, false) if self.multiline => self.line_start(self.cursor),
                    (true, _, true) if self.multiline => self.line_end(self.cursor),
                    (true, _, false) => 0,
                    (true, _, true) => len,
                    (false, true, false) => self.word_left(self.cursor),
                    (false, true, true) => self.word_right(self.cursor),
                    (false, false, false) => self.cursor.saturating_sub(1),
                    (false, false, true) => (self.cursor + 1).min(len),
                };
                self.move_to(target, shift);
                Outcome::Handled
            }
            Key::Named(k @ (NamedKey::ArrowUp | NamedKey::ArrowDown)) if self.multiline => {
                let up = *k == NamedKey::ArrowUp;
                let target = match (cmd, up) {
                    (true, true) => 0,
                    (true, false) => len,
                    _ => self.vertical(up),
                };
                self.move_to(target, shift);
                Outcome::Handled
            }
            Key::Named(NamedKey::Enter) if self.multiline && !cmd && !ctrl && !alt => {
                // Keep the indentation of the line.
                let start = self.line_start(self.cursor);
                let indent: String = self.chars[start..self.cursor].iter().take_while(|c| **c == ' ').collect();
                changed(self.insert(&format!("\n{indent}")))
            }
            Key::Named(NamedKey::Tab) if self.multiline && !cmd && !ctrl => changed(self.insert("  ")),
            Key::Named(NamedKey::Home) if self.multiline => {
                self.move_to(self.line_start(self.cursor), shift);
                Outcome::Handled
            }
            Key::Named(NamedKey::End) if self.multiline => {
                self.move_to(self.line_end(self.cursor), shift);
                Outcome::Handled
            }
            Key::Named(NamedKey::Home) => {
                self.move_to(0, shift);
                Outcome::Handled
            }
            Key::Named(NamedKey::End) => {
                self.move_to(len, shift);
                Outcome::Handled
            }
            Key::Named(NamedKey::Backspace) => {
                if self.delete_selection() {
                    return Outcome::Changed;
                }
                let start = if cmd {
                    0
                } else if alt || ctrl {
                    self.word_left(self.cursor)
                } else {
                    self.cursor.saturating_sub(1)
                };
                changed(self.delete_range(start, self.cursor))
            }
            Key::Named(NamedKey::Delete) => {
                if self.delete_selection() {
                    return Outcome::Changed;
                }
                let end = if cmd {
                    len
                } else if alt {
                    self.word_right(self.cursor)
                } else {
                    self.cursor + 1
                };
                changed(self.delete_range(self.cursor, end))
            }
            Key::Named(NamedKey::Space) if !cmd && !ctrl => changed(self.insert(" ")),
            Key::Named(_) => Outcome::Ignored,
            _ if ctrl && !cmd => {
                // Emacs keys, as in the shell.
                let Key::Character(c) = ev.key_without_modifiers() else { return Outcome::Ignored };
                match c.as_str() {
                    "a" if self.multiline => self.move_to(self.line_start(self.cursor), shift),
                    "e" if self.multiline => self.move_to(self.line_end(self.cursor), shift),
                    "a" => self.move_to(0, shift),
                    "e" => self.move_to(len, shift),
                    "b" => self.move_to(self.cursor.saturating_sub(1), shift),
                    "f" => self.move_to(self.cursor + 1, shift),
                    "u" => return changed(self.delete_range(0, self.cursor)),
                    "k" => return changed(self.delete_range(self.cursor, len)),
                    "w" => return changed(self.delete_range(self.word_left(self.cursor), self.cursor)),
                    "h" => return changed(self.delete_range(self.cursor.saturating_sub(1), self.cursor)),
                    _ => return Outcome::Ignored,
                }
                Outcome::Handled
            }
            _ if cmd => {
                let Key::Character(c) = ev.key_without_modifiers() else { return Outcome::Ignored };
                match c.to_lowercase().as_str() {
                    "a" => {
                        self.anchor = Some(0);
                        self.cursor = len;
                        Outcome::Handled
                    }
                    "c" | "x" => {
                        let Some((s, e)) = self.selection() else { return Outcome::Handled };
                        let text: String = self.chars[s..e].iter().collect();
                        let _ = arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text));
                        if c == "x" { changed(self.delete_range(s, e)) } else { Outcome::Handled }
                    }
                    "v" => {
                        let text = arboard::Clipboard::new().and_then(|mut cb| cb.get_text()).unwrap_or_default();
                        changed(self.insert(&text))
                    }
                    _ => Outcome::Ignored,
                }
            }
            _ => match &ev.text {
                Some(t) if !t.chars().any(|c| c.is_control()) => changed(self.insert(t)),
                _ => Outcome::Ignored,
            },
        }
    }

    /// Draw at (x, y) within `max_cells`, scrolled so the caret is visible.
    /// Returns the cells used by the visible text.
    pub fn draw(&self, r: &mut Renderer, x: f32, y: f32, max_cells: usize, fg: Rgba, accent: Rgba, bold: bool) -> usize {
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let max_cells = max_cells.max(2);
        // Cell offset of every character boundary.
        let mut offs = Vec::with_capacity(self.chars.len() + 1);
        let mut acc = 0usize;
        for &c in &self.chars {
            offs.push(acc);
            acc += char_width(c).max(1);
        }
        offs.push(acc);
        let caret = offs[self.cursor];
        // First visible character: keep the caret inside the field.
        let mut first = 0;
        while caret - offs[first] > max_cells - 1 {
            first += 1;
        }
        let base = offs[first];
        if let Some((s, e)) = self.selection() {
            let sx = offs[s.max(first)].saturating_sub(base).min(max_cells);
            let ex = offs[e.max(first)].saturating_sub(base).min(max_cells);
            if ex > sx {
                let mut sel = accent;
                sel[3] = 0.35;
                r.rect(x + sx as f32 * cw, y, (ex - sx) as f32 * cw, ch, sel);
            }
        }
        let visible: String = self.chars[first..].iter().collect();
        let used = r.text(x, y, &visible, fg, bold, max_cells);
        let cx = x + (caret - base) as f32 * cw;
        r.rect_top(cx, y + ch * 0.1, (cw * 0.12).max(1.5).round(), ch * 0.8, accent);
        self.caret_px.set(Some((cx, y, r.glyphs.cur)));
        used
    }
}

impl TextField {
    /// Draw as a text area of `rows` lines from (x, y), `line_h` apart.
    /// `view` is (first line, first column) and is moved to keep the caret in sight.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_area(&self, r: &mut Renderer, x: f32, y: f32, cols: usize, rows: usize, line_h: f32, view: &mut (usize, usize), fg: Rgba, accent: Rgba) {
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (cols, rows) = (cols.max(2), rows.max(1));
        // Line starts.
        let mut starts = vec![0usize];
        for (i, c) in self.chars.iter().enumerate() {
            if *c == '\n' {
                starts.push(i + 1);
            }
        }
        let cline = starts.iter().rposition(|s| *s <= self.cursor).unwrap_or(0);
        let ccol = self.cursor - starts[cline];
        if cline < view.0 {
            view.0 = cline;
        } else if cline >= view.0 + rows {
            view.0 = cline + 1 - rows;
        }
        if ccol < view.1 {
            view.1 = ccol;
        } else if ccol >= view.1 + cols - 1 {
            view.1 = ccol + 2 - cols;
        }
        let sel = self.selection();
        let mut sel_col = accent;
        sel_col[3] = 0.35;
        for (k, li) in (view.0..starts.len()).take(rows).enumerate() {
            let s = starts[li];
            let e = starts.get(li + 1).map(|n| n - 1).unwrap_or(self.chars.len());
            let ly = y + k as f32 * line_h;
            if let Some((a, b)) = sel {
                // The selected part of this line (a line break selected shows as one cell).
                let (sa, sb) = (a.max(s), b.min(e + usize::from(b > e && e < self.chars.len())));
                if sb > sa {
                    let x0 = (sa - s).saturating_sub(view.1).min(cols);
                    let x1 = (sb - s).saturating_sub(view.1).min(cols);
                    if x1 > x0 {
                        r.rect(x + x0 as f32 * cw, ly, (x1 - x0) as f32 * cw, ch, sel_col);
                    }
                }
            }
            if e > s + view.1 {
                let text: String = self.chars[s + view.1..e].iter().collect();
                r.text(x, ly, &text, fg, false, cols);
            }
        }
        if cline >= view.0 && cline < view.0 + rows {
            let cx = x + (ccol - view.1) as f32 * cw;
            let cy = y + (cline - view.0) as f32 * line_h;
            r.rect_top(cx, cy + ch * 0.1, (cw * 0.12).max(1.5).round(), ch * 0.8, accent);
            self.caret_px.set(Some((cx, cy, r.glyphs.cur)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits() {
        let mut f = TextField::selected("main");
        assert!(f.insert("api"));
        assert_eq!(f.text(), "api");
        f.insert(" back-end");
        assert_eq!(f.word_left(f.cursor), 9);
        assert_eq!(f.word_left(9), 4);
        f.delete_range(f.word_left(f.cursor), f.cursor);
        assert_eq!(f.text(), "api back-");
        f.move_to(0, false);
        f.move_to(3, true);
        f.insert("x");
        assert_eq!(f.text(), "x back-");
    }

    #[test]
    fn lines() {
        let mut f = TextField::multiline("{\n  \"a\": 1,\n  \"bb\": 22\n}");
        assert_eq!(f.cursor, 0);
        f.set_line_col(1, 8);
        assert_eq!(f.chars[f.cursor - 1], '1');
        assert_eq!(f.vertical(false), f.line_start(f.cursor) + 10 + 8);
        f.cursor = f.vertical(true);
        assert_eq!(f.cursor, 1);
        // ↵ keeps the indentation; tabs and CRLF pasted become spaces and LF.
        f.set_line_col(1, 9);
        f.insert("\n  ");
        f.insert("\"c\":\t3,\r\n");
        assert!(f.text().contains("1,\n  \"c\":  3,\n"));
        let mut one = TextField::new("");
        one.insert("a\nb");
        assert_eq!(one.text(), "a b");
    }
}
