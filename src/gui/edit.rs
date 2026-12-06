//! Command-line editing helpers: positions are linear cell indices into a
//! frame (`row * cols + col`). The shell reports its line editor state
//! (`Frame::edit`), which tells exactly which cells hold the command being typed.

use crate::proto::{Frame, flags};

/// Cells of the command being edited: `[start, end)`. `exact` = reported by the
/// shell; otherwise a best guess (only good enough for click-to-move, where the
/// shell clamps the cursor itself).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Region {
    pub start: usize,
    pub end: usize,
    pub exact: bool,
}

fn len(f: &Frame) -> usize {
    f.cells.len()
}

fn spacer(f: &Frame, l: usize) -> bool {
    f.cells.get(l).is_some_and(|c| c.flags & flags::WIDE_SPACER != 0)
}

fn ch(f: &Frame, l: usize) -> char {
    f.cells.get(l).map(|c| c.c).unwrap_or(' ')
}

pub fn lin(f: &Frame, (col, row): (u16, u16)) -> usize {
    row as usize * f.cols as usize + col as usize
}

pub fn pos(f: &Frame, l: usize) -> (u16, u16) {
    let cols = f.cols.max(1) as usize;
    ((l % cols) as u16, (l / cols) as u16)
}

pub fn cursor(f: &Frame) -> usize {
    lin(f, f.cursor)
}

/// One character to the right (wide characters take two cells).
pub fn next(f: &Frame, l: usize) -> usize {
    let mut n = (l + 1).min(len(f));
    while n < len(f) && spacer(f, n) {
        n += 1;
    }
    n
}

/// One character to the left.
pub fn prev(f: &Frame, l: usize) -> usize {
    let mut p = l.saturating_sub(1);
    while p > 0 && spacer(f, p) {
        p -= 1;
    }
    p
}

/// Number of characters from `a` to `b` (negative when `b` is left of `a`).
pub fn chars_between(f: &Frame, a: usize, b: usize) -> i32 {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let n = (lo..hi.min(len(f))).filter(|&l| !spacer(f, l)).count() as i32;
    if a <= b { n } else { -n }
}

pub fn region(f: &Frame) -> Option<Region> {
    if f.display_offset != 0 {
        return None;
    }
    let cur = cursor(f);
    if let Some((c, l)) = f.edit {
        let mut start = cur;
        for _ in 0..c {
            if start == 0 {
                break;
            }
            start = prev(f, start);
        }
        let mut end = cur;
        for _ in c..l {
            end = next(f, end);
        }
        return Some(Region { start, end, exact: true });
    }
    // Guess: the rows after the last block boundary, up to the last non-blank cell.
    let cols = f.cols as usize;
    let cur_row = f.cursor.1;
    let start_row = f.marks.iter().filter(|m| m.row <= cur_row).map(|m| m.row as usize + 1).max().unwrap_or(0);
    let start = (start_row * cols).min(cur);
    let last = (start..len(f)).rev().find(|&l| !ch(f, l).is_whitespace()).map(|l| l + 1).unwrap_or(0);
    Some(Region { start, end: last.max(cur), exact: false })
}

fn is_word(c: char) -> bool {
    !c.is_whitespace() && !"\"'`()[]{}<>|;,".contains(c)
}

/// Start of the word left of `l` (not before `min`).
pub fn word_left(f: &Frame, l: usize, min: usize) -> usize {
    let mut p = l;
    while p > min && !is_word(ch(f, prev(f, p))) {
        p = prev(f, p);
    }
    while p > min && is_word(ch(f, prev(f, p))) {
        p = prev(f, p);
    }
    p.max(min)
}

/// End of the word right of `l` (not after `max`).
pub fn word_right(f: &Frame, l: usize, max: usize) -> usize {
    let mut n = l;
    while n < max && !is_word(ch(f, n)) {
        n = next(f, n);
    }
    while n < max && is_word(ch(f, n)) {
        n = next(f, n);
    }
    n.min(max)
}

/// Cells `[start, end)` of the word (or run of separators) under `l`.
pub fn word_at(f: &Frame, l: usize) -> (usize, usize) {
    let word = is_word(ch(f, l));
    let same = |c: char| if word { is_word(c) } else { c == ch(f, l) };
    let mut s = l;
    while s > 0 && same(ch(f, prev(f, s))) {
        s = prev(f, s);
    }
    let mut e = next(f, l);
    while e < len(f) && same(ch(f, e)) {
        e = next(f, e);
    }
    (s, e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{Cell, CursorShape, WColor};

    fn frame(text: &str, cols: u16, cursor: (u16, u16), edit: Option<(u32, u32)>) -> Frame {
        let rows = (text.chars().count() as u16).div_ceil(cols).max(1);
        let mut cells: Vec<Cell> = text
            .chars()
            .map(|c| Cell { c, fg: WColor::Fg, bg: WColor::Bg, flags: 0, extra: None })
            .collect();
        cells.resize((cols * rows) as usize, Cell { c: ' ', fg: WColor::Fg, bg: WColor::Bg, flags: 0, extra: None });
        Frame {
            tab: 0,
            cols,
            rows,
            cells,
            cursor,
            cursor_shape: CursorShape::Block,
            mode: 0,
            display_offset: 0,
            history: 0,
            marks: vec![],
            edit,
        }
    }

    #[test]
    fn region_from_edit_state() {
        // "~ $ git status", cursor after "git" (index 3 of a 10-char buffer).
        let f = frame("~ $ git status      ", 20, (7, 0), Some((3, 10)));
        let r = region(&f).unwrap();
        assert_eq!((r.start, r.end, r.exact), (4, 14, true));
    }

    #[test]
    fn region_wraps_rows() {
        let f = frame("$ abcdefghij", 6, (1, 1), Some((5, 10)));
        let r = region(&f).unwrap();
        assert_eq!((r.start, r.end), (2, 12));
    }

    #[test]
    fn words() {
        let f = frame("$ ls ~/a-b/c  foo", 20, (0, 0), None);
        assert_eq!(word_right(&f, 2, 17), 4);
        assert_eq!(word_right(&f, 4, 17), 12);
        assert_eq!(word_left(&f, 17, 2), 14);
        assert_eq!(word_left(&f, 14, 2), 5);
        assert_eq!(word_at(&f, 7), (5, 12));
        assert_eq!(chars_between(&f, 12, 5), -7);
    }
}
