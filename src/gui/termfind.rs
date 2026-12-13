//! Find in the terminal (⌘F while the terminal has the keyboard): a bar over
//! the terminal's top right corner. The daemon searches the scrollback and
//! the screen (ClientMsg::Search); matches are highlighted, and Enter /
//! ⇧Enter (or ⌘G / ⇧⌘G) go to the older / newer one, scrolling to it.

use super::textfield::TextField;
use super::*;
use crate::proto::SearchHit;

/// Codes of the bar's parts (Hit::TermFind).
pub(super) const TF_FIELD: u8 = 0;
const TF_OLDER: u8 = 1;
const TF_NEWER: u8 = 2;
const TF_CLOSE: u8 = 3;

/// How often the matches are looked for again while output comes.
const REFRESH: Duration = Duration::from_millis(400);

pub(super) struct TermFind {
    pub query: TextField,
    /// The field has the keyboard (a click on the terminal gives it back).
    pub focus: bool,
    tab: TabId,
    /// The query last sent, and when.
    asked: Option<String>,
    asked_at: Instant,
    /// The matches of `asked`, oldest first, and the history size then.
    hits: Vec<SearchHit>,
    history: u32,
    more: bool,
    /// The match shown (an index into `hits`).
    cur: Option<usize>,
    /// The bar where it was drawn (clicks on it are its own).
    pub rect: Rect,
}

/// The display offset that shows lines `first..=last` of the scrollback:
/// `off` when they show already, else one with them in the middle.
fn offset_showing(history: i64, off: i64, rows: i64, first: i64, last: i64) -> i64 {
    let top = history - off;
    if first >= top && last < top + rows {
        return off;
    }
    // The view's top line is history - offset.
    (history - (first - rows / 2)).clamp(0, history)
}

impl App {
    /// ⌘F with the terminal focused.
    pub(super) fn open_term_find(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        if !self.daemon_has_search {
            self.toast("Searching the terminal needs the newer session daemon: `wicterm kill-server` restarts it (this closes the sessions)");
            return;
        }
        // The selection, if one line, is what to look for.
        let picked = self.selection_text().filter(|t| !t.contains('\n') && !t.trim().is_empty() && t.chars().count() <= 200);
        match &mut self.tfind {
            Some(f) => {
                f.query = TextField::selected(&picked.unwrap_or_else(|| f.query.text()));
                f.focus = true;
            }
            None => {
                self.tfind = Some(TermFind {
                    query: TextField::selected(&picked.unwrap_or_default()),
                    focus: true,
                    tab,
                    asked: None,
                    asked_at: Instant::now(),
                    hits: Vec::new(),
                    history: 0,
                    more: false,
                    cur: None,
                    rect: Rect::default(),
                })
            }
        }
        self.term_find_ask();
        self.redraw();
    }

    pub(super) fn close_term_find(&mut self) {
        self.tfind = None;
        self.redraw();
    }

    /// Ask the daemon for the matches of the query (when it changed, or to
    /// refresh them).
    fn term_find_ask(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        let Some(f) = &mut self.tfind else { return };
        let query = f.query.text();
        if f.tab != tab {
            f.tab = tab;
            f.hits.clear();
            f.cur = None;
        }
        f.asked = Some(query.clone());
        f.asked_at = Instant::now();
        if query.is_empty() {
            f.hits.clear();
            f.cur = None;
            f.more = false;
            return;
        }
        self.send(ClientMsg::Search { tab, query });
    }

    /// The query was edited.
    pub(super) fn term_find_changed(&mut self) {
        if self.tfind.as_ref().is_some_and(|f| f.asked.as_deref() != Some(&f.query.text())) {
            if let Some(f) = &mut self.tfind {
                f.cur = None;
            }
            self.term_find_ask();
        }
    }

    pub(super) fn on_search_hits(&mut self, tab: TabId, query: String, history: u32, hits: Vec<SearchHit>, more: bool) {
        let Some(f) = &mut self.tfind else { return };
        if f.tab != tab || f.asked.as_deref() != Some(&query) {
            return;
        }
        // The match shown stays the same one (lines keep their number while
        // the history grows), else the newest one up to the end of the view.
        let keep = f.cur.and_then(|i| f.hits.get(i)).map(|h| h.start);
        f.hits = hits;
        f.history = history;
        f.more = more;
        f.cur = match keep {
            Some(p) => f.hits.iter().position(|h| h.start == p),
            None => None,
        };
        if f.cur.is_none() && !f.hits.is_empty() {
            let bottom = self.frame.as_ref().map(|fr| fr.history as i64 - fr.display_offset as i64 + fr.rows as i64 - 1).unwrap_or(i64::MAX);
            let f = self.tfind.as_mut().unwrap();
            let i = f.hits.iter().rposition(|h| h.start.1 <= bottom).unwrap_or(f.hits.len() - 1);
            f.cur = Some(i);
            self.term_find_reveal();
        }
        self.redraw();
    }

    /// Look again while output comes in (the history grew).
    pub(super) fn term_find_tick(&mut self) -> Option<Instant> {
        let f = self.tfind.as_ref()?;
        let history = self.frame.as_ref().map(|fr| fr.history)?;
        let changed = history != f.history || self.active_tab() != Some(f.tab);
        if !changed || f.query.text().is_empty() {
            return None;
        }
        let due = f.asked_at + REFRESH;
        if Instant::now() >= due {
            self.term_find_ask();
            return None;
        }
        Some(due)
    }

    /// Go to the older (up) or newer match.
    pub(super) fn term_find_step(&mut self, older: bool) {
        let Some(f) = &mut self.tfind else { return };
        let n = f.hits.len();
        if n == 0 {
            return;
        }
        f.cur = Some(match (f.cur, older) {
            (Some(i), true) => (i + n - 1) % n,
            (Some(i), false) => (i + 1) % n,
            (None, true) => n - 1,
            (None, false) => 0,
        });
        self.term_find_reveal();
        self.redraw();
    }

    /// Scroll so the current match shows (in the middle, when it was out of view).
    fn term_find_reveal(&mut self) {
        let (Some(f), Some(fr)) = (&self.tfind, &self.frame) else { return };
        let Some(h) = f.cur.and_then(|i| f.hits.get(i)) else { return };
        let (history, off, rows) = (fr.history as i64, fr.display_offset as i64, fr.rows as i64);
        let want = offset_showing(history, off, rows, h.start.1, h.end.1);
        let tab = fr.tab;
        if want != off {
            self.send(ClientMsg::Scroll { tab, delta: (want - off) as i32 });
        }
    }

    /// The matches on the view's rows: (row, first col, last col, current).
    pub(super) fn term_find_marks(&self, f: &proto::Frame) -> Vec<(u16, u16, u16, bool)> {
        let Some(tf) = &self.tfind else { return Vec::new() };
        if tf.tab != f.tab || tf.hits.is_empty() {
            return Vec::new();
        }
        let top = f.history as i64 - f.display_offset as i64;
        let bottom = top + f.rows as i64 - 1;
        let last_col = f.cols.saturating_sub(1);
        let from = tf.hits.partition_point(|h| h.end.1 < top);
        let mut out = Vec::new();
        for (i, h) in tf.hits.iter().enumerate().skip(from) {
            if h.start.1 > bottom {
                break;
            }
            for line in h.start.1.max(top)..=h.end.1.min(bottom) {
                let c0 = if line == h.start.1 { h.start.0 } else { 0 };
                let c1 = if line == h.end.1 { h.end.0 } else { last_col };
                out.push(((line - top) as u16, c0, c1, tf.cur == Some(i)));
            }
        }
        out
    }

    /// Keys while the bar is open (editing keys go to its field first).
    pub(super) fn term_find_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        if !self.tfind.as_ref().is_some_and(|f| f.focus) || self.editor_focused() {
            return false;
        }
        let shift = self.mods.shift_key();
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => self.term_find_step(!shift),
            Key::Named(NamedKey::ArrowUp) => self.term_find_step(true),
            Key::Named(NamedKey::ArrowDown) => self.term_find_step(false),
            Key::Named(NamedKey::Escape) => self.close_term_find(),
            _ => return false,
        }
        true
    }

    pub(super) fn click_term_find(&mut self, code: u8) {
        if let Some(f) = &mut self.tfind {
            f.focus = true;
        }
        match code {
            TF_OLDER => self.term_find_step(true),
            TF_NEWER => self.term_find_step(false),
            TF_CLOSE => self.close_term_find(),
            _ => {}
        }
        self.redraw();
    }

    /// The bar, over the terminal's top right corner.
    pub(super) fn draw_term_find(&mut self, r: &mut Renderer, l: &Layout) {
        let Some(f) = &self.tfind else { return };
        if l.term_hidden {
            return;
        }
        r.font(FontArea::Ui);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let s = l.scale;
        let rh = (ch * 1.8).round();
        let field_cells = 26usize;
        let count_cells = 12usize;
        let w = (field_cells + count_cells) as f32 * cw + cw * 10.0;
        let x = (l.term.x + l.term.w - w - cw * 1.5).max(l.term.x);
        // Below the scrollback indicator (↑ n/m) when scrolled up.
        let scrolled = self.frame.as_ref().is_some_and(|fr| fr.display_offset > 0);
        let y = l.grid_y + (ch * if scrolled { 1.4 } else { 0.3 }).round();
        let bar = Rect { x, y, w, h: rh };
        let (mx, my) = self.mouse;
        let radius = (6.0 * s).round();
        let panel = mix(th.bg, th.fg, 0.08);
        r.shadow(bar.x, bar.y, bar.w, bar.h, radius, 6.0 * s, [0.0, 0.0, 0.0, 0.35]);
        r.rrect(bar.x, bar.y, bar.w, bar.h, radius, mix(panel, th.fg, 0.12));
        r.rrect(bar.x + s, bar.y + s, bar.w - 2.0 * s, bar.h - 2.0 * s, radius - s, panel);
        let ty = y + ((rh - ch) / 2.0).round();
        let mut hits = Vec::new();
        // The field.
        let fx = x + cw;
        let field = Rect { x: x + cw * 0.4, y: y + rh * 0.14, w: (field_cells as f32 + 1.2) * cw, h: rh * 0.72 };
        r.rrect(field.x, field.y, field.w, field.h, (4.0 * s).round(), th.bg);
        if f.query.text().is_empty() {
            r.text(fx, ty, "Find in terminal", mix(th.bg, th.fg, 0.45), false, field_cells);
        }
        if f.focus && self.focused {
            f.query.draw(r, fx, ty, field_cells, th.fg, th.accent, false);
        } else {
            r.text(fx, ty, &f.query.text(), th.fg, false, field_cells);
        }
        hits.push((field, Hit::TermFind(TF_FIELD)));
        // The count.
        let n = f.hits.len();
        let count = if f.query.text().is_empty() {
            String::new()
        } else if n == 0 {
            if f.asked.as_deref() == Some(&f.query.text()) && f.asked_at.elapsed() > Duration::from_millis(150) { "No results".into() } else { String::new() }
        } else {
            let plus = if f.more { "+" } else { "" };
            match f.cur {
                Some(i) => format!("{} of {n}{plus}", i + 1),
                None => format!("{n}{plus}"),
            }
        };
        let mut bx = field.x + field.w + cw * 0.8;
        let cc = if n == 0 { th.ansi[1] } else { mix(th.bg, th.fg, 0.6) };
        r.text(bx, ty, &count, cc, false, count_cells);
        bx += count_cells as f32 * cw;
        for (label, code) in [("↑", TF_OLDER), ("↓", TF_NEWER), ("×", TF_CLOSE)] {
            let b = Rect { x: bx, y: field.y, w: cw * 2.2, h: field.h };
            if b.contains(mx, my) {
                r.rrect(b.x, b.y, b.w, b.h, (4.0 * s).round(), mix(panel, th.fg, 0.12));
            }
            r.text(b.x + cw * 0.6, ty, label, th.fg, false, 1);
            hits.push((b, Hit::TermFind(code)));
            bx += b.w + cw * 0.2;
        }
        if let Some(f) = &mut self.tfind {
            f.rect = bar;
        }
        // Clicks on the bar's background go nowhere else.
        self.hits.push((bar, Hit::TermFind(u8::MAX)));
        self.hits.extend(hits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_match_out_of_view_is_scrolled_to_the_middle() {
        // 100 lines of history, 20 rows, at the bottom: lines 100..=119 show.
        assert_eq!(offset_showing(100, 0, 20, 110, 110), 0);
        // Line 40: the top goes to 30, the offset to 70.
        assert_eq!(offset_showing(100, 0, 20, 40, 40), 70);
        // Near the end or the start of the history: clamped.
        assert_eq!(offset_showing(100, 50, 20, 118, 118), 0);
        assert_eq!(offset_showing(100, 0, 20, 2, 2), 100);
    }
}
