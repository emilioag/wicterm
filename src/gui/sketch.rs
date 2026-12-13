//! The "boceto" icon set: the "nativo" icons (`nicons`) drawn as a hand-made
//! sketch, like a wireframe on paper. Each stroke is drawn twice, wobbling
//! a little off the path and running past its ends; badges lose their
//! square and keep only their symbol or monogram, in the badge's colour. The wobble comes
//! from a hash of the icon's name, so an icon looks the same every time.

use tiny_skia::{Color, LineCap, LineJoin, Mask, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

type Pt = (f32, f32);

/// A seed for the icon called `name` (FNV-1a).
pub fn seed(name: &str) -> u32 {
    name.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193))
}

/// A number in [-1, 1] from `seed` and `i`.
fn noise(seed: u32, i: u32) -> f32 {
    let mut x = seed ^ i.wrapping_mul(0x9e37_79b9);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
}

/// The subpaths of `d` (absolute M, L, C, Z) as polylines, and whether each
/// is closed.
fn polylines(d: &str) -> Vec<(Vec<Pt>, bool)> {
    let mut out: Vec<(Vec<Pt>, bool)> = Vec::new();
    let mut cur: Vec<Pt> = Vec::new();
    let mut nums: Vec<f32> = Vec::new();
    let mut cmd = ' ';
    let flush = |out: &mut Vec<(Vec<Pt>, bool)>, cur: &mut Vec<Pt>, cmd: char, n: &[f32]| match (cmd, n.len()) {
        ('M', 2) => {
            if cur.len() > 1 {
                out.push((std::mem::take(cur), false));
            }
            *cur = vec![(n[0], n[1])];
        }
        ('L', 2) => cur.push((n[0], n[1])),
        ('C', 6) => {
            let p0 = *cur.last().unwrap_or(&(n[0], n[1]));
            for k in 1..=10 {
                let t = k as f32 / 10.0;
                let u = 1.0 - t;
                let (a, b, c, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                cur.push((a * p0.0 + b * n[0] + c * n[2] + e * n[4], a * p0.1 + b * n[1] + c * n[3] + e * n[5]));
            }
        }
        _ => {}
    };
    for tok in d.split(' ').filter(|t| !t.is_empty()) {
        let (head, rest) = tok.split_at(if tok.starts_with(|c: char| c.is_ascii_alphabetic()) { 1 } else { 0 });
        if let Some(c) = head.chars().next() {
            flush(&mut out, &mut cur, cmd, &nums);
            nums.clear();
            cmd = c;
            if c == 'Z' && cur.len() > 1 {
                let start = cur[0];
                out.push((std::mem::take(&mut cur), true));
                cur = vec![start];
            }
        }
        if let Ok(v) = rest.parse() {
            nums.push(v);
        }
    }
    flush(&mut out, &mut cur, cmd, &nums);
    if cur.len() > 1 {
        out.push((cur, false));
    }
    out
}

fn dist(a: Pt, b: Pt) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// `poly` redrawn by hand: split into short pieces, each point nudged by up
/// to `amp`, the ends run past (or short of) where they should stop, and a
/// closed shape not quite closing on itself. `pass` picks another try.
fn rough(poly: &[Pt], closed: bool, seed: u32, pass: u32, amp: f32) -> Vec<Pt> {
    let s = seed.wrapping_add(pass.wrapping_mul(0x51ed_27));
    let mut pts: Vec<Pt> = Vec::new();
    let mut src: Vec<Pt> = poly.to_vec();
    if closed {
        if src.first() != src.last() {
            src.push(src[0]);
        }
        // Go on past the start, part of the way to the next point.
        if src.len() > 2 {
            let (a, b) = (src[0], src[1]);
            let f = 0.25 + 0.3 * noise(s, 7).abs();
            src.push((a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f));
        }
    }
    for (j, w) in src.windows(2).enumerate() {
        let l = dist(w[0], w[1]);
        let n = (l / 4.0).ceil().max(1.0) as usize;
        // A long straight piece bows a little, as a hand-drawn line does.
        let bow = if l > 6.0 { noise(s, 50 + j as u32) * l * 0.035 } else { 0.0 };
        let (nx, ny) = if l > 0.0 { (-(w[1].1 - w[0].1) / l, (w[1].0 - w[0].0) / l) } else { (0.0, 0.0) };
        for k in 0..n {
            let t = k as f32 / n as f32;
            let b = bow * 4.0 * t * (1.0 - t);
            pts.push((w[0].0 + (w[1].0 - w[0].0) * t + nx * b, w[0].1 + (w[1].1 - w[0].1) * t + ny * b));
        }
    }
    pts.push(*src.last().unwrap_or(&(0.0, 0.0)));
    // The whole stroke a bit off, and each point a bit more.
    let (sx, sy) = (noise(s, 1) * amp * 0.7, noise(s, 2) * amp * 0.7);
    let last = pts.len() - 1;
    for (i, p) in pts.iter_mut().enumerate() {
        let edge = if i == 0 || i == last { 0.6 } else { 1.0 };
        p.0 += sx + noise(s, 100 + 2 * i as u32) * amp * edge;
        p.1 += sy + noise(s, 101 + 2 * i as u32) * amp * edge;
    }
    if !closed && pts.len() > 1 && dist(pts[0], pts[last]) > 0.5 {
        let run = |a: Pt, b: Pt, by: f32| {
            let l = dist(a, b).max(0.001);
            (a.0 + (a.0 - b.0) / l * by, a.1 + (a.1 - b.1) / l * by)
        };
        pts[0] = run(pts[0], pts[1], 0.5 + 0.7 * noise(s, 3));
        pts[last] = run(pts[last], pts[last - 1], 0.5 + 0.7 * noise(s, 4));
    }
    pts
}

/// A path through `pts`, rounded between the points (as a pen would go).
fn smooth(pts: &[Pt]) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let (first, rest) = pts.split_first()?;
    pb.move_to(first.0, first.1);
    if rest.is_empty() {
        pb.line_to(first.0 + 0.01, first.1);
    }
    for i in 0..rest.len() {
        let p = rest[i];
        match rest.get(i + 1) {
            Some(q) => pb.quad_to(p.0, p.1, (p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0),
            None => pb.line_to(p.0, p.1),
        }
    }
    pb.finish()
}

fn paint(rgb: (u8, u8, u8), a: f32) -> Paint<'static> {
    let mut p = Paint { anti_alias: true, ..Paint::default() };
    p.set_color(Color::from_rgba8(rgb.0, rgb.1, rgb.2, (a * 255.0).round() as u8));
    p
}

fn pen(width: f32) -> Stroke {
    Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() }
}

/// Path `d` (24×24 grid) sketched into `pm` at `k` px a unit, moved by `off`,
/// in `rgb`; `width` is the main stroke's width in px.
pub fn lines(pm: &mut Pixmap, d: &str, seed: u32, rgb: (u8, u8, u8), k: f32, off: Pt, width: f32, mask: Option<&Mask>) {
    let tf = Transform::from_row(k, 0.0, 0.0, k, off.0, off.1);
    // About 0.7 px of wobble when small, up to a pixel and a half when big.
    let amp = (0.7 / k).max((1.5 / k).min(0.75)).min(1.2);
    for (i, (poly, closed)) in polylines(d).iter().enumerate() {
        let s = seed.wrapping_add(i as u32 * 7919);
        let len: f32 = poly.windows(2).map(|w| dist(w[0], w[1])).sum();
        if len < 0.2 {
            // A dot: one blob.
            if let Some(p) = smooth(&rough(poly, false, s, 0, amp * 0.3)) {
                pm.stroke_path(&p, &paint(rgb, 1.0), &pen(width * 1.25 / k), tf, mask);
            }
            continue;
        }
        for (pass, w, a) in [(0u32, width * 0.95, 1.0f32), (1, width * 0.6, 0.75)] {
            if let Some(p) = smooth(&rough(poly, *closed, s, pass, amp)) {
                pm.stroke_path(&p, &paint(rgb, a), &pen(w / k), tf, mask);
            }
        }
    }
}

/// A badge as a sketch: no square, only its symbol `d`, in the badge's
/// colour and nearly the full size of the icon.
pub fn badge_symbol(pm: &mut Pixmap, d: &str, seed: u32, rgb: (u8, u8, u8)) {
    let sf = pm.width() as f32;
    let inner = sf * 0.92;
    let k = inner / 24.0;
    let off = (sf - inner) / 2.0;
    lines(pm, d, seed, rgb, k, (off, off), (1.8 * k).max(1.2), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_sketches() {
        for spec in super::super::nicons::ICONS {
            if spec.d.is_empty() {
                continue;
            }
            assert!(!polylines(spec.d).is_empty(), "{}", spec.name);
            let mut pm = Pixmap::new(24, 24).unwrap();
            lines(&mut pm, spec.d, seed(spec.name), (255, 255, 255), 1.0, (0.0, 0.0), 1.5, None);
            assert!(pm.pixels().iter().any(|p| p.alpha() > 0), "{}", spec.name);
        }
        // Same name, same drawing.
        let r1 = rough(&[(0.0, 0.0), (10.0, 0.0)], false, seed("x"), 0, 0.5);
        assert_eq!(r1, rough(&[(0.0, 0.0), (10.0, 0.0)], false, seed("x"), 0, 0.5));
    }

    /// A sheet of every icon at a few sizes, light and dark:
    /// `WICTERM_SKETCH_PNG=/path/sheet.png cargo test sketch_sheet -- --ignored`.
    #[test]
    #[ignore]
    fn sketch_sheet() {
        let out = std::env::var("WICTERM_SKETCH_PNG").unwrap_or_else(|_| "sketch.png".into());
        let icons = super::super::nicons::ICONS;
        let sizes = [16u32, 22, 44];
        let cols = 16u32;
        let rows = icons.len() as u32 / cols + 1;
        let cell = |s: u32| s + s / 2 + 6;
        let block_w = cols * cell(44);
        let block_h: u32 = sizes.iter().map(|s| rows * cell(*s) + 12).sum();
        let mut sheet = Pixmap::new(block_w * 2, block_h).unwrap();
        for (half, bg, ink) in [(0u32, (250u8, 248u8, 242u8), (40u8, 40u8, 44u8)), (1, (30, 31, 34), (225, 225, 220))] {
            let mut p = Paint::default();
            p.set_color_rgba8(bg.0, bg.1, bg.2, 255);
            sheet.fill_rect(tiny_skia::Rect::from_xywh((half * block_w) as f32, 0.0, block_w as f32, block_h as f32).unwrap(), &p, Transform::identity(), None);
            let mut y0 = 6;
            for s in sizes {
                for (i, spec) in icons.iter().enumerate() {
                    let mut pm = Pixmap::new(s, s).unwrap();
                    let sd = seed(spec.name);
                    match spec.badge {
                        None => {
                            let k = s as f32 / 24.0;
                            lines(&mut pm, spec.d, sd, ink, k, (0.0, 0.0), (1.6 * k).max(1.15), None);
                        }
                        Some(rgb) => {
                            let c = ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
                            if !spec.d.is_empty() {
                                badge_symbol(&mut pm, spec.d, sd, c);
                            }
                        }
                    }
                    let (cx, cy) = (i as u32 % cols, i as u32 / cols);
                    let x = half * block_w + cx * cell(44) + 6;
                    let y = y0 + cy * cell(s);
                    sheet.draw_pixmap(x as i32, y as i32, pm.as_ref(), &tiny_skia::PixmapPaint::default(), Transform::identity(), None);
                }
                y0 += rows * cell(s) + 12;
            }
        }
        sheet.save_png(&out).unwrap();
    }
}
