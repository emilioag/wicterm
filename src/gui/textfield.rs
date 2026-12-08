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
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl TextField {
    pub fn new(s: &str) -> Self {
        let chars: Vec<char> = s.chars().collect();
        let cursor = chars.len();
        TextField { chars, cursor, anchor: None }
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
        let new: Vec<char> = s
            .chars()
            .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
            .filter(|c| !c.is_control())
            .collect();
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
        used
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
}
