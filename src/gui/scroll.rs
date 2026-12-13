//! A scrolled area for panels: any panel whose content can be taller than
//! the space it has (forms, lists, details) draws its body through a
//! [`Scroll`], so it never runs off the window.
//!
//! ```ignore
//! let mut y = st.scroll.begin(r, view, ch * 1.2);   // clip on, y of the content's top
//! let first = hits.len();
//! … draw rows from y down, push hits …
//! st.scroll.end(r, y, hits, first, bar_color);       // clip off, bar, hits cut to the view
//! // in the wheel handler:
//! if st.scroll.wheel(x, y, lines) { redraw; return true }
//! ```
//!
//! What is outside the view is cut by the renderer's clip, and the hits
//! outside it are dropped (those across its edge are cut to it).

use super::Rect;
use super::render::{Renderer, Rgba};

#[derive(Clone, Copy, Default)]
pub struct Scroll {
    /// How far the content is scrolled, px (0: its top shows).
    pub offset: f32,
    /// From the last frame: the view, the content's height, a wheel line.
    view: Rect,
    content: f32,
    step: f32,
    /// The clip there was before `begin`, put back by `end`.
    prev_clip: Option<[f32; 4]>,
}

impl Scroll {
    /// Start the scrolled body in `view`: clip to it and return the y the
    /// content's top is drawn at. `step` is one wheel line, px.
    pub fn begin(&mut self, r: &mut Renderer, view: Rect, step: f32) -> f32 {
        self.view = view;
        self.step = step.max(1.0);
        self.offset = self.offset.clamp(0.0, self.max());
        self.prev_clip = r.clip_to([view.x, view.y, view.x + view.w, view.y + view.h]);
        view.y - self.offset
    }

    /// End it: `bottom` is the y where the content ended (as drawn). Puts the
    /// clip back, draws the bar when it does not all fit, and cuts the hits
    /// pushed since `first` to the view.
    pub fn end<H>(&mut self, r: &mut Renderer, bottom: f32, hits: &mut Vec<(Rect, H)>, first: usize, bar: Rgba) {
        r.set_clip(self.prev_clip.take());
        self.content = (bottom + self.offset - self.view.y).max(0.0);
        self.offset = self.offset.clamp(0.0, self.max());
        clip_hits(hits, first, self.view);
        let max = self.max();
        if max > 0.0 {
            let v = self.view;
            let w = (self.step * 0.28).max(3.0);
            let track = v.h - w * 2.0;
            let h = (track * v.h / self.content).max(self.step * 1.5).min(track);
            let y = v.y + w + (track - h) * (self.offset / max);
            r.rrect(v.x + v.w - w * 1.6, y, w, h, w / 2.0, bar);
        }
    }

    /// The most it scrolls.
    pub fn max(&self) -> f32 {
        (self.content - self.view.h).max(0.0)
    }

    /// The wheel over (x, y), `lines` up (positive) or down: true if it was
    /// over the view (it takes the wheel even at an end).
    pub fn wheel(&mut self, x: f32, y: f32, lines: i32) -> bool {
        if !self.view.contains(x, y) {
            return false;
        }
        self.offset = (self.offset - lines as f32 * self.step).clamp(0.0, self.max());
        true
    }

    /// The content's y (from its top) of a y drawn this frame.
    pub fn content_y(&self, y: f32) -> f32 {
        y - self.view.y + self.offset
    }

    /// Scroll so that the content from `top` to `bottom` (content y) shows.
    pub fn reveal(&mut self, top: f32, bottom: f32) {
        let m = self.step;
        if top - m < self.offset {
            self.offset = (top - m).max(0.0);
        } else if bottom + m > self.offset + self.view.h {
            self.offset = (bottom + m - self.view.h).clamp(0.0, self.max());
        }
    }
}

/// Drop the hits after `first` that are outside `view`, cut the others to it.
pub fn clip_hits<H>(hits: &mut Vec<(Rect, H)>, first: usize, view: Rect) {
    let mut rest = hits.split_off(first.min(hits.len()));
    rest.retain_mut(|(rc, _)| {
        let x0 = rc.x.max(view.x);
        let y0 = rc.y.max(view.y);
        let x1 = (rc.x + rc.w).min(view.x + view.w);
        let y1 = (rc.y + rc.h).min(view.y + view.h);
        if x1 <= x0 || y1 <= y0 {
            return false;
        }
        *rc = Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
        true
    });
    hits.extend(rest);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_are_cut_to_the_view() {
        let view = Rect { x: 0.0, y: 100.0, w: 50.0, h: 100.0 };
        let mut hits = vec![
            (Rect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 }, 0), // before `first`: kept
            (Rect { x: 0.0, y: 50.0, w: 10.0, h: 20.0 }, 1), // above: dropped
            (Rect { x: 0.0, y: 90.0, w: 10.0, h: 20.0 }, 2), // across the top: cut
            (Rect { x: 0.0, y: 150.0, w: 10.0, h: 10.0 }, 3), // inside
            (Rect { x: 0.0, y: 200.0, w: 10.0, h: 10.0 }, 4), // below: dropped
        ];
        clip_hits(&mut hits, 1, view);
        let ids: Vec<i32> = hits.iter().map(|h| h.1).collect();
        assert_eq!(ids, vec![0, 2, 3]);
        assert_eq!((hits[1].0.y, hits[1].0.h), (100.0, 10.0));
    }

    #[test]
    fn wheel_and_reveal_stay_in_range() {
        let mut s = Scroll { view: Rect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 }, content: 300.0, step: 10.0, ..Default::default() };
        assert!(s.wheel(5.0, 5.0, -50));
        assert_eq!(s.offset, 200.0);
        assert!(s.wheel(5.0, 5.0, 3));
        assert_eq!(s.offset, 170.0);
        assert!(!s.wheel(500.0, 5.0, 3));
        s.reveal(20.0, 40.0);
        assert_eq!(s.offset, 10.0);
        s.reveal(250.0, 270.0);
        assert_eq!(s.offset, 180.0);
    }
}
