//! Split panes: tabs of the session shown together (⌘⌥V side by side,
//! ⌘⌥S one above the other). The daemon keeps the layout (`PaneTree`, one
//! per group of tabs) and sizes each tab to its pane; the window draws the
//! group of the active tab. The active tab is the focused pane: its frame is
//! `self.frame` and `Layout`'s grid is its pane, so selection, find, links
//! and the cursor work as with one terminal. The other panes are drawn from
//! their last frames, dimmed, and a click gives one the focus.

use super::*;
use crate::proto::{CellRect, Divider, PaneTree, SessionId};

#[derive(Default)]
pub(super) struct Panes {
    /// The attached session's groups.
    pub groups: Vec<PaneTree>,
    /// The last frame of each visible pane but the focused one.
    pub frames: HashMap<TabId, Frame>,
    /// The divider being dragged.
    pub drag: Option<Divider>,
    /// Drawing a pane without the focus (no selection, cursor outlined).
    pub inactive: bool,
}

impl App {
    /// The group of the active tab, when it is split.
    pub(super) fn pane_group(&self) -> Option<&PaneTree> {
        let a = self.active_tab()?;
        self.panes.groups.iter().find(|g| g.contains(a))
    }

    /// The visible panes, in cells of the whole terminal grid.
    pub(super) fn pane_rects(&self, l: &Layout) -> Vec<(TabId, CellRect)> {
        match self.pane_group() {
            Some(g) => g.rects((0, 0, l.full.2, l.full.3)),
            None => Vec::new(),
        }
    }

    /// A rectangle of cells of the whole grid, in pixels.
    fn cells_px(l: &Layout, (x, y, w, h): CellRect) -> Rect {
        let (cw, ch) = l.cell;
        Rect { x: l.full.0 + x as f32 * cw, y: l.full.1 + y as f32 * ch, w: w as f32 * cw, h: h as f32 * ch }
    }

    /// The pane under (x, y).
    pub(super) fn pane_at(&self, l: &Layout, x: f32, y: f32) -> Option<TabId> {
        self.pane_rects(l).into_iter().find(|(_, c)| Self::cells_px(l, *c).contains(x, y)).map(|(t, _)| t)
    }

    /// The divider under (x, y), with a few pixels of slack.
    fn divider_at(&self, l: &Layout, x: f32, y: f32) -> Option<Divider> {
        let g = self.pane_group()?;
        let slack = 3.0 * l.scale;
        g.dividers((0, 0, l.full.2, l.full.3)).into_iter().find(|d| {
            let r = Self::cells_px(l, d.at);
            Rect { x: r.x - slack, y: r.y - slack, w: r.w + 2.0 * slack, h: r.h + 2.0 * slack }.contains(x, y)
        })
    }

    /// Whether (x, y) is over a divider (the pointer shows resize arrows).
    pub(super) fn over_pane_divider(&self, x: f32, y: f32) -> Option<bool> {
        if let Some(d) = &self.panes.drag {
            return Some(d.vertical);
        }
        let l = self.layout()?;
        self.divider_at(&l, x, y).map(|d| d.vertical)
    }

    /// The other panes, then the dividers (the focused pane is drawn by
    /// `draw_terminal` itself).
    pub(super) fn draw_other_panes(&mut self, r: &mut Renderer, l: &Layout) {
        let Some(active) = self.active_tab() else { return };
        let rects = self.pane_rects(l);
        if rects.is_empty() {
            return;
        }
        let saved_ys = std::mem::take(&mut self.row_ys);
        let saved_ime = self.ime_spots.0;
        let blink = self.blink_shown;
        for (tab, cells) in &rects {
            if *tab == active {
                continue;
            }
            let px = Self::cells_px(l, *cells);
            let Some(f) = self.panes.frames.remove(tab) else { continue };
            let pl = Layout {
                grid_x: px.x,
                grid_y: px.y,
                cols: cells.2,
                rows: cells.3,
                right: px.x + px.w,
                ..l.clone()
            };
            let mine = self.frame.replace(f);
            self.panes.inactive = true;
            self.draw_frame(r, &pl);
            self.panes.inactive = false;
            if let Some(f) = std::mem::replace(&mut self.frame, mine) {
                self.panes.frames.insert(*tab, f);
            }
            // Dimmed: the focus is elsewhere.
            let mut dim = self.theme.bg;
            dim[3] = 0.28;
            r.rect(px.x, px.y, px.w, px.h, dim);
        }
        self.row_ys = saved_ys;
        self.ime_spots.0 = saved_ime;
        self.blink_shown = blink;
        // Dividers: a hairline in the middle of their cells.
        let Some(g) = self.pane_group() else { return };
        let line = l.scale.round().max(1.0);
        let color = mix(self.theme.fg, self.theme.bg, 0.75);
        for d in g.dividers((0, 0, l.full.2, l.full.3)) {
            let px = Self::cells_px(l, d.at);
            if d.vertical {
                r.rect(px.x + (px.w - line) / 2.0, px.y, line, px.h, color);
            } else {
                r.rect(px.x, px.y + (px.h - line) / 2.0, px.w, line, color);
            }
        }
    }

    /// A press in the terminal: on a divider starts dragging it, on another
    /// pane gives it the focus. True when it was one of those.
    pub(super) fn pane_press(&mut self, x: f32, y: f32) -> bool {
        let Some(l) = self.layout() else { return false };
        if let Some(d) = self.divider_at(&l, x, y) {
            self.panes.drag = Some(d);
            return true;
        }
        match self.pane_at(&l, x, y) {
            Some(t) if Some(t) != self.active_tab() => {
                self.focus_editor = false;
                self.select_pane(t);
                true
            }
            _ => false,
        }
    }

    /// Dragging a divider: the split's ratio follows the pointer.
    pub(super) fn pane_drag_to(&mut self, x: f32, y: f32) {
        let (Some(d), Some(l)) = (self.panes.drag.clone(), self.layout()) else { return };
        let area = Self::cells_px(&l, d.area);
        let ratio = if d.vertical { (x - area.x) / area.w.max(1.0) } else { (y - area.y) / area.h.max(1.0) };
        let ratio = (ratio * 1000.0).round().clamp(50.0, 950.0) as u16;
        let Some(a) = self.active_tab() else { return };
        let Some(g) = self.panes.groups.iter_mut().find(|g| g.contains(a)) else { return };
        let before = g.clone();
        g.set_ratio(&d.path, ratio);
        if *g != before {
            let tree = g.clone();
            // A new divider position only once it moves a whole cell.
            if before.rects((0, 0, l.full.2, l.full.3)) != tree.rects((0, 0, l.full.2, l.full.3)) {
                self.send(ClientMsg::SetLayout { tree });
            }
            self.redraw();
        }
    }

    /// The end of a divider drag.
    pub(super) fn pane_release(&mut self) -> bool {
        if self.panes.drag.take().is_none() {
            return false;
        }
        if let Some(tree) = self.pane_group().cloned() {
            self.send(ClientMsg::SetLayout { tree });
        }
        self.redraw();
        true
    }

    /// Give the focus to `tab`'s pane right away (its last frame is shown
    /// until the daemon sends the next).
    pub(super) fn select_pane(&mut self, tab: TabId) {
        self.send(ClientMsg::SelectTab { tab });
        if let Some(s) = &mut self.session {
            s.active_tab = Some(tab);
        }
        self.pane_focus_changed();
        self.redraw();
    }

    /// Split the active tab's pane with a new tab (⌘⌥V / ⌘⌥S).
    pub(super) fn split_pane(&mut self, vertical: bool) {
        if self.daemon_version < 6 {
            self.toast("Split panes need this version's daemon: run `wicterm kill-server` (closes the shells) and reopen");
            return;
        }
        if let Some(tab) = self.active_tab() {
            self.focus_editor = false;
            self.send(ClientMsg::SplitTab { tab, vertical });
        }
    }

    /// Move the focus to the pane next to this one (⌘⌥←→↑↓).
    pub(super) fn focus_pane(&mut self, dx: i32, dy: i32) {
        let (Some(l), Some(a)) = (self.layout(), self.active_tab()) else { return };
        let rects = self.pane_rects(&l);
        let Some(&(_, (x, y, w, h))) = rects.iter().find(|(t, _)| *t == a) else { return };
        let (x, y, w, h) = (x as i32, y as i32, w as i32, h as i32);
        // Panes past this one's edge in that direction that face it; the
        // nearest, then the one most in line.
        let best = rects
            .iter()
            .filter(|(t, _)| *t != a)
            .filter_map(|&(t, (ox, oy, ow, oh))| {
                let (ox, oy, ow, oh) = (ox as i32, oy as i32, ow as i32, oh as i32);
                let (gap, overlap, offset) = if dx != 0 {
                    let gap = if dx > 0 { ox - (x + w) } else { x - (ox + ow) };
                    (gap, oy < y + h && oy + oh > y, (oy - y).abs())
                } else {
                    let gap = if dy > 0 { oy - (y + h) } else { y - (oy + oh) };
                    (gap, ox < x + w && ox + ow > x, (ox - x).abs())
                };
                (gap >= 0 && overlap).then_some((gap, offset, t))
            })
            .min();
        if let Some((_, _, t)) = best {
            self.select_pane(t);
        }
    }

    /// The session's groups changed.
    pub(super) fn on_layout(&mut self, session: SessionId, groups: Vec<PaneTree>) {
        if self.session.as_ref().is_none_or(|s| s.id != session) {
            return;
        }
        if self.panes.drag.is_none() {
            self.panes.groups = groups;
        }
        self.keep_visible_pane_frames();
        self.redraw();
    }

    /// A frame of a tab that is not the active one: kept if it is on screen.
    pub(super) fn pane_frame(&mut self, f: Frame) {
        if self.pane_group().is_some_and(|g| g.contains(f.tab)) {
            self.panes.frames.insert(f.tab, f);
            self.redraw();
        }
    }

    /// The focus moved to another pane: its last frame becomes `self.frame`
    /// (and the one before goes back to the panes).
    pub(super) fn pane_focus_changed(&mut self) {
        let Some(a) = self.active_tab() else { return };
        if self.frame.as_ref().is_some_and(|f| f.tab == a) {
            return;
        }
        if let Some(f) = self.panes.frames.remove(&a) {
            self.selection = None;
            if let Some(old) = self.frame.replace(f) {
                self.panes.frames.insert(old.tab, old);
            }
            self.frame_extra = None;
            self.blink_from = Instant::now();
        }
        self.keep_visible_pane_frames();
    }

    /// Forget the frames of panes no longer on screen.
    fn keep_visible_pane_frames(&mut self) {
        let vis: Vec<TabId> = self.pane_group().map(|g| g.tabs()).unwrap_or_default();
        let a = self.active_tab();
        self.panes.frames.retain(|t, _| vis.contains(t) && Some(*t) != a);
    }
}
