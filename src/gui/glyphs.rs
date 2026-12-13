//! Glyph rasterisation (cosmic-text + swash) into a shelf-packed texture atlas.

use cosmic_text::{
    Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Style, SwashCache, SwashContent, Weight,
};
use cosmic_text::fontdb;
use std::collections::{HashMap, HashSet};

pub const ATLAS_SIZE: u32 = 2048;

pub const STYLE_BOLD: u8 = 1;
pub const STYLE_ITALIC: u8 = 2;

#[derive(Clone, Copy, Debug)]
pub struct Piece {
    /// Offset from the cell's left edge / baseline, in physical px.
    pub dx: f32,
    pub dy: f32,
    pub w: f32,
    pub h: f32,
    pub uv: [f32; 2],
    pub color: bool,
}

/// Private Use Area: where Nerd Font icons live.
fn is_private_use(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

/// Text shaped in any font at any size, laid out on one line.
pub struct Run {
    /// Glyph, x offset from the run's start, y offset from the baseline (px).
    pub glyphs: Vec<(cosmic_text::CacheKey, i32, i32)>,
    pub width: f32,
}

/// Font of a proportional run: family, size in 1/64 px, weight, italic.
#[derive(Clone, PartialEq, Eq, Hash)]
struct RunKey(String, u32, u16, bool, String);

pub struct Upload {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

struct Shelf {
    x: u32,
    y: u32,
    row_h: u32,
}

/// One font slot: what an area of the window draws with.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceSpec {
    pub family: String,
    pub size_px: f32,
    pub line_height: f32,
}

#[derive(Clone, Debug)]
struct Face {
    spec: FaceSpec,
    line_px: f32,
    cell_w: f32,
    cell_h: f32,
    baseline: f32,
    /// Index of the first face with the same spec: glyphs are cached per slot.
    slot: u8,
}

pub struct Glyphs {
    fs: FontSystem,
    swash: SwashCache,
    /// Families tried, in order, for characters the primary font lacks.
    fallbacks: Vec<String>,
    family_ids: HashMap<String, HashSet<fontdb::ID>>,
    faces: Vec<Face>,
    pub cur: usize,
    /// Metrics of the selected face (see `select`).
    pub cell_w: f32,
    pub cell_h: f32,
    pub baseline: f32,
    buffer: Buffer,
    chars: HashMap<(u8, char, u8), Vec<Piece>>,
    clusters: HashMap<(u8, String, u8), Vec<Piece>>,
    /// Characters drawn bigger or smaller than the font (icons): key has the scale in ‰.
    scaled: HashMap<(u8, char, u32), Vec<Piece>>,
    shelf: Shelf,
    /// Proportional text (markdown preview): shaped runs and their glyphs.
    prop_buffer: Buffer,
    runs: HashMap<RunKey, std::rc::Rc<Run>>,
    prop: HashMap<cosmic_text::CacheKey, Option<Piece>>,
    /// Pictures copied into the atlas, by caller-chosen key.
    images: HashMap<(u64, u32, u32), Option<Piece>>,
    pub uploads: Vec<Upload>,
    /// Set when the atlas overflowed and was cleared; caller should redraw.
    pub reset: bool,
}

impl Glyphs {
    /// `faces[i]` is the font of face `i`; `select(i)` switches between them.
    pub fn new(faces: &[FaceSpec], fallbacks: &[String]) -> Self {
        let mut fs = FontSystem::new();
        // Default fallbacks: installed Nerd Fonts (powerline separators, icons).
        let fallbacks: Vec<String> = if fallbacks.is_empty() {
            let mut v: Vec<String> = fs
                .db()
                .faces()
                .flat_map(|f| f.families.iter().map(|(n, _)| n.clone()))
                .filter(|n| n.contains("Nerd Font") && !n.ends_with("Propo"))
                .collect();
            // Full-size icons first ("X Nerd Font"), cell-sized "Mono" variants last.
            v.sort_by_key(|n| (n.ends_with(" Mono"), n.clone()));
            v.dedup();
            v
        } else {
            fallbacks.to_vec()
        };
        let size = faces.first().map(|f| f.size_px).unwrap_or(14.0);
        let buffer = Buffer::new(&mut fs, Metrics::new(size, size * 1.25));
        let mut g = Self {
            fs,
            swash: SwashCache::new(),
            fallbacks,
            family_ids: HashMap::new(),
            faces: Vec::new(),
            cur: 0,
            cell_w: 8.0,
            cell_h: 16.0,
            baseline: 12.0,
            buffer,
            chars: HashMap::new(),
            clusters: HashMap::new(),
            scaled: HashMap::new(),
            shelf: Shelf { x: 1, y: 1, row_h: 0 },
            prop_buffer: Buffer::new_empty(Metrics::new(size, size * 1.25)),
            runs: HashMap::new(),
            prop: HashMap::new(),
            images: HashMap::new(),
            uploads: Vec::new(),
            reset: false,
        };
        g.set_fonts(faces);
        g
    }

    /// Replace every face's font; cached glyphs are dropped.
    pub fn set_fonts(&mut self, specs: &[FaceSpec]) {
        let mut faces: Vec<Face> = Vec::with_capacity(specs.len());
        for spec in specs {
            if let Some(same) = faces.iter().find(|f| f.spec == *spec) {
                faces.push(same.clone());
                continue;
            }
            let mut face = self.measure(spec);
            face.slot = faces.len() as u8;
            faces.push(face);
        }
        if faces.is_empty() {
            faces.push(self.measure(&FaceSpec { family: "Menlo".into(), size_px: 14.0, line_height: 1.25 }));
        }
        self.faces = faces;
        self.cur = self.cur.min(self.faces.len() - 1);
        self.clear();
        self.select(self.cur);
    }

    fn measure(&mut self, spec: &FaceSpec) -> Face {
        let size_px = spec.size_px.max(1.0);
        let line_px = (size_px * spec.line_height).round().max(1.0);
        self.buffer.set_metrics(Metrics::new(size_px, line_px));
        self.buffer.set_size(None, None);
        // Measure the cell from a reference glyph.
        let attrs = Attrs::new().family(Family::Name(&spec.family));
        self.buffer.set_text("M", &attrs, Shaping::Advanced, None);
        self.buffer.shape_until_scroll(&mut self.fs, false);
        let (mut w, mut base) = (size_px * 0.6, size_px);
        if let Some(run) = self.buffer.layout_runs().next() {
            if let Some(g) = run.glyphs.first() {
                w = g.w;
            }
            base = run.line_y;
        }
        if !self.has_family(&spec.family) {
            log::warn!("font family '{}' not found; using fallback", spec.family);
        }
        Face {
            spec: FaceSpec { size_px, ..spec.clone() },
            line_px,
            cell_w: w.round().max(1.0),
            cell_h: line_px,
            baseline: base.round(),
            slot: 0,
        }
    }

    /// Draw with face `i` from now on: `cell_w`, `cell_h` and `baseline` follow it.
    pub fn select(&mut self, i: usize) {
        let i = i.min(self.faces.len() - 1);
        self.cur = i;
        let f = &self.faces[i];
        self.cell_w = f.cell_w;
        self.cell_h = f.cell_h;
        self.baseline = f.baseline;
    }

    /// Font size (px) of the selected face.
    pub fn size_px(&self) -> f32 {
        self.faces[self.cur].spec.size_px
    }

    /// Cell width and height of face `i`, without selecting it.
    pub fn metrics(&self, i: usize) -> (f32, f32) {
        let f = &self.faces[i.min(self.faces.len() - 1)];
        (f.cell_w, f.cell_h)
    }

    fn has_family(&self, family: &str) -> bool {
        self.fs.db().faces().any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(family)))
    }

    fn clear(&mut self) {
        self.chars.clear();
        self.clusters.clear();
        self.scaled.clear();
        self.prop.clear();
        self.images.clear();
        self.shelf = Shelf { x: 1, y: 1, row_h: 0 };
        self.uploads.clear();
    }

    /// Installed monospaced font families, sorted.
    pub fn mono_families(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .fs
            .db()
            .faces()
            .filter(|f| f.monospaced)
            .filter_map(|f| f.families.first().map(|(n, _)| n.clone()))
            .filter(|n| !n.starts_with('.'))
            .collect();
        v.sort();
        v.dedup();
        v
    }

    /// Whether Nerd Font icons can be drawn (primary font or a fallback is a Nerd Font).
    pub fn has_nerd_font(&self) -> bool {
        self.faces[self.cur].spec.family.contains("Nerd") || self.fallbacks.iter().any(|f| f.contains("Nerd"))
    }

    pub fn get_char(&mut self, c: char, style: u8) -> Vec<Piece> {
        let slot = self.faces[self.cur].slot;
        if let Some(p) = self.chars.get(&(slot, c, style)) {
            return p.clone();
        }
        let mut tmp = [0u8; 4];
        let pieces = self.rasterize(c.encode_utf8(&mut tmp), style, 1.0);
        self.chars.insert((slot, c, style), pieces.clone());
        pieces
    }

    /// `c` at `scale` times the font's size (offsets as for that size: the
    /// caller places the pieces by their bounding box).
    pub fn get_scaled(&mut self, c: char, scale: f32) -> Vec<Piece> {
        let slot = self.faces[self.cur].slot;
        let key = (slot, c, (scale * 1000.0).round() as u32);
        if let Some(p) = self.scaled.get(&key) {
            return p.clone();
        }
        let mut tmp = [0u8; 4];
        let pieces = self.rasterize(c.encode_utf8(&mut tmp), 0, scale);
        self.scaled.insert(key, pieces.clone());
        pieces
    }

    pub fn get_cluster(&mut self, s: &str, style: u8) -> Vec<Piece> {
        let slot = self.faces[self.cur].slot;
        if let Some(p) = self.clusters.get(&(slot, s.to_string(), style)) {
            return p.clone();
        }
        let pieces = self.rasterize(s, style, 1.0);
        self.clusters.insert((slot, s.to_string(), style), pieces.clone());
        pieces
    }

    fn ids_of(&mut self, family: &str) -> HashSet<fontdb::ID> {
        if let Some(ids) = self.family_ids.get(family) {
            return ids.clone();
        }
        let ids: HashSet<fontdb::ID> = self
            .fs
            .db()
            .faces()
            .filter(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(family)))
            .map(|f| f.id)
            .collect();
        self.family_ids.insert(family.to_string(), ids.clone());
        ids
    }

    /// Shape `text` with `family` at `size` px; returns glyph keys, whether
    /// every glyph came from that family, and the advance width.
    fn shape(&mut self, family: &str, text: &str, style: u8, size: f32) -> (Vec<(cosmic_text::CacheKey, i32, i32)>, bool, f32) {
        let mut attrs = Attrs::new().family(Family::Name(family));
        if style & STYLE_BOLD != 0 {
            attrs = attrs.weight(Weight::BOLD);
        }
        if style & STYLE_ITALIC != 0 {
            attrs = attrs.style(Style::Italic);
        }
        let face = &self.faces[self.cur];
        self.buffer.set_metrics(Metrics::new(size, face.line_px));
        self.buffer.set_text(text, &attrs, Shaping::Advanced, None);
        self.buffer.shape_until_scroll(&mut self.fs, false);
        let mut keys = Vec::new();
        let mut font_ids = Vec::new();
        let mut advance = 0.0;
        for run in self.buffer.layout_runs() {
            for g in run.glyphs.iter() {
                advance += g.w;
                let phys = g.physical((0.0, 0.0), 1.0);
                keys.push((phys.cache_key, phys.x, phys.y + (run.line_y - self.baseline) as i32));
                font_ids.push(g.font_id);
            }
        }
        let ids = self.ids_of(family);
        let native = !keys.is_empty() && font_ids.iter().all(|id| ids.contains(id));
        (keys, native, advance)
    }

    fn rasterize(&mut self, text: &str, style: u8, scale: f32) -> Vec<Piece> {
        let mut one = text.chars();
        if let (Some(c), None) = (one.next(), one.next())
            && let Some((spec, sketch)) = super::nicons::spec(c)
        {
            return self.icon(spec, sketch, scale);
        }
        let family = self.faces[self.cur].spec.family.clone();
        let size = self.faces[self.cur].spec.size_px * scale;
        let (mut keys, native, mut advance) = self.shape(&family, text, style, size);
        let mut from = family;
        if !native && !text.trim().is_empty() {
            for fb in self.fallbacks.clone() {
                let (k, ok, adv) = self.shape(&fb, text, style, size);
                if ok {
                    (keys, advance, from) = (k, adv, fb);
                    break;
                }
            }
        }
        // A glyph from another font can be wider than this font's cells (⌘,
        // ●, ✓ in a narrow font like Ubuntu Mono): draw it smaller, centred,
        // so it does not run into the next character. Nerd Font icons keep
        // their size (the sidebar leaves room for them).
        let mut shift = 0;
        if !native && !text.chars().any(is_private_use) {
            let cells = text.chars().map(super::render::char_width).sum::<usize>().max(1) as f32;
            let room = cells * self.cell_w * scale;
            if advance > room + 0.5 {
                let (k, _, adv) = self.shape(&from, text, style, size * room / advance);
                keys = k;
                shift = ((room - adv) / 2.0).round().max(0.0) as i32;
            }
        }
        let mut pieces = Vec::new();
        for (key, gx, gy) in keys {
            let gx = gx + shift;
            let Some(img) = self.swash.get_image_uncached(&mut self.fs, key) else { continue };
            let (w, h) = (img.placement.width, img.placement.height);
            if w == 0 || h == 0 {
                continue;
            }
            let (rgba, color) = match img.content {
                SwashContent::Mask => {
                    let mut v = Vec::with_capacity((w * h * 4) as usize);
                    for a in &img.data {
                        v.extend_from_slice(&[255, 255, 255, *a]);
                    }
                    (v, false)
                }
                SwashContent::SubpixelMask => {
                    let mut v = Vec::with_capacity((w * h * 4) as usize);
                    for px in img.data.chunks(4) {
                        let a = ((px[0] as u32 + px[1] as u32 + px[2] as u32) / 3) as u8;
                        v.extend_from_slice(&[255, 255, 255, a]);
                    }
                    (v, false)
                }
                SwashContent::Color => (img.data.clone(), true),
            };
            let Some((ax, ay)) = self.alloc(w, h) else {
                // Atlas full: start over; the caller redraws next frame.
                self.clear();
                self.reset = true;
                return Vec::new();
            };
            self.uploads.push(Upload { x: ax, y: ay, w, h, rgba });
            pieces.push(Piece {
                dx: (gx + img.placement.left) as f32,
                dy: (gy - img.placement.top) as f32,
                w: w as f32,
                h: h as f32,
                uv: [ax as f32, ay as f32],
                color,
            });
        }
        pieces
    }

    /// A "nativo" icon, drawn here: a line icon is a mask (it takes the
    /// text colour), a badge a colour picture. Square, about the font's size,
    /// centred in 1.5 cells (where Nerd Font icons sit) and in the line.
    /// `sketch`: drawn by hand (the "boceto" set, `sketch`).
    fn icon(&mut self, spec: &super::nicons::Spec, sketch: bool, scale: f32) -> Vec<Piece> {
        use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};
        // Callers enlarge Nerd Font icons (`file_icon_scale`, the panel bar)
        // because those glyphs sit small in their em; these fill theirs, so
        // they grow at under half that rate.
        let grow = 1.0 + (scale - 1.0) * 0.45;
        let base = self.faces[self.cur].spec.size_px;
        let s = (base * 0.84 * grow).min(self.cell_h * 0.8 * grow).round().max(8.0) as u32;
        let sf = s as f32;
        let Some(mut pm) = Pixmap::new(s, s) else { return Vec::new() };
        let path = |d: &str| -> Option<tiny_skia::Path> {
            let mut pb = PathBuilder::new();
            let mut nums: Vec<f32> = Vec::new();
            let mut cmd = ' ';
            let flush = |pb: &mut PathBuilder, cmd: char, n: &[f32]| match (cmd, n.len()) {
                ('M', 2) => pb.move_to(n[0], n[1]),
                ('L', 2) => pb.line_to(n[0], n[1]),
                ('C', 6) => pb.cubic_to(n[0], n[1], n[2], n[3], n[4], n[5]),
                _ => {}
            };
            for tok in d.split(' ').filter(|t| !t.is_empty()) {
                let (head, rest) = tok.split_at(if tok.starts_with(|c: char| c.is_ascii_alphabetic()) { 1 } else { 0 });
                if let Some(c) = head.chars().next() {
                    flush(&mut pb, cmd, &nums);
                    nums.clear();
                    cmd = c;
                    if c == 'Z' {
                        pb.close();
                    }
                }
                if !rest.is_empty() {
                    nums.push(rest.parse().ok()?);
                }
            }
            flush(&mut pb, cmd, &nums);
            pb.finish()
        };
        let white = |a: u8| tiny_skia::Color::from_rgba8(255, 255, 255, a);
        let mut paint = Paint { anti_alias: true, ..Paint::default() };
        let seed = super::sketch::seed(spec.name);
        match spec.badge {
            None if sketch => {
                let k = sf / 24.0;
                super::sketch::lines(&mut pm, spec.d, seed, (255, 255, 255), k, (0.0, 0.0), (1.6 * k).max(1.15), None);
            }
            Some(rgb) if sketch => {
                let c = ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
                if spec.mono.is_empty() {
                    super::sketch::badge_symbol(&mut pm, spec.d, seed, c);
                } else {
                    let hand = self.pick_family(&["Chalkboard SE", "Noteworthy", "Marker Felt", ""]);
                    self.badge_text(&mut pm, spec.mono, c, (!hand.is_empty()).then_some(hand.as_str()));
                }
            }
            None => {
                let Some(p) = path(spec.d) else { return Vec::new() };
                let k = sf / 24.0;
                paint.set_color(white(255));
                let stroke = Stroke { width: (1.6 * k).max(1.15) / k, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
                pm.stroke_path(&p, &paint, &stroke, Transform::from_scale(k, k), None);
            }
            Some(rgb) => {
                let r = (sf * 7.0 / 28.0).max(2.0);
                let mut pb = PathBuilder::new();
                pb.move_to(r, 0.0);
                pb.line_to(sf - r, 0.0);
                pb.quad_to(sf, 0.0, sf, r);
                pb.line_to(sf, sf - r);
                pb.quad_to(sf, sf, sf - r, sf);
                pb.line_to(r, sf);
                pb.quad_to(0.0, sf, 0.0, sf - r);
                pb.line_to(0.0, r);
                pb.quad_to(0.0, 0.0, r, 0.0);
                pb.close();
                if let Some(bg) = pb.finish() {
                    paint.set_color_rgba8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255);
                    pm.fill_path(&bg, &paint, FillRule::Winding, Transform::identity(), None);
                }
                let ink = if spec.dark_ink { (29u8, 29u8, 31u8) } else { (255, 255, 255) };
                if spec.mono.is_empty() {
                    if let Some(p) = path(spec.d) {
                        let inner = sf * 0.66;
                        let k = inner / 24.0;
                        let off = (sf - inner) / 2.0;
                        paint.set_color_rgba8(ink.0, ink.1, ink.2, 255);
                        let stroke = Stroke { width: (2.1 * k).max(1.1) / k, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
                        pm.stroke_path(&p, &paint, &stroke, Transform::from_row(k, 0.0, 0.0, k, off, off), None);
                    }
                } else {
                    self.badge_text(&mut pm, spec.mono, ink, None);
                }
            }
        }
        // Straight alpha for the atlas (tiny-skia keeps it premultiplied).
        let color = spec.badge.is_some();
        let mut rgba = Vec::with_capacity((s * s * 4) as usize);
        for px in pm.pixels() {
            let c = px.demultiply();
            if color {
                rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
            } else {
                rgba.extend_from_slice(&[255, 255, 255, c.alpha()]);
            }
        }
        let Some((ax, ay)) = self.alloc(s, s) else {
            self.clear();
            self.reset = true;
            return Vec::new();
        };
        self.uploads.push(Upload { x: ax, y: ay, w: s, h: s, rgba });
        let room = 1.5 * self.cell_w;
        vec![Piece {
            dx: ((room - sf) / 2.0).max(0.0).round(),
            dy: ((self.cell_h - sf) / 2.0 - self.baseline).round(),
            w: sf,
            h: sf,
            uv: [ax as f32, ay as f32],
            color,
        }]
    }

    /// A badge's monogram (bold, in the cell font or `family`), centred by its ink.
    fn badge_text(&mut self, pm: &mut tiny_skia::Pixmap, text: &str, ink: (u8, u8, u8), family: Option<&str>) {
        let sf = pm.width() as f32;
        let n = text.chars().count();
        // A sketch's monogram has no square around it: it can be bigger.
        let big = if family.is_some() { 1.3 } else { 1.0 };
        let size = sf * big * if n > 2 { 0.36 } else if n == 2 { 0.44 } else { 0.56 };
        let family = family.map(str::to_string).unwrap_or_else(|| self.faces[self.cur].spec.family.clone());
        let (keys, _, _) = self.shape(&family, text, STYLE_BOLD, size);
        let mut imgs = Vec::new();
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for (key, gx, gy) in keys {
            let Some(img) = self.swash.get_image_uncached(&mut self.fs, key) else { continue };
            let (w, h) = (img.placement.width as i32, img.placement.height as i32);
            if w == 0 || h == 0 || !matches!(img.content, SwashContent::Mask) {
                continue;
            }
            let (x, y) = (gx + img.placement.left, gy - img.placement.top);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h));
            imgs.push((x, y, w, h, img.data));
        }
        if imgs.is_empty() {
            return;
        }
        let side = pm.width() as i32;
        let ox = (side - (x1 - x0)) / 2 - x0;
        let oy = (side - (y1 - y0)) / 2 - y0;
        let data = pm.data_mut();
        for (x, y, w, h, mask) in imgs {
            for j in 0..h {
                for i in 0..w {
                    let (px, py) = (x + i + ox, y + j + oy);
                    if px < 0 || py < 0 || px >= side || py >= side {
                        continue;
                    }
                    let a = mask[(j * w + i) as usize] as u32;
                    let o = ((py * side + px) * 4) as usize;
                    for (c, v) in [ink.0, ink.1, ink.2, 255].iter().enumerate() {
                        let d = data[o + c] as u32;
                        data[o + c] = ((*v as u32 * a + d * (255 - a)) / 255) as u8;
                    }
                }
            }
        }
    }

    /// The first of `families` that is installed (else the last one).
    pub fn pick_family(&self, families: &[&str]) -> String {
        families
            .iter()
            .find(|f| self.has_family(f))
            .or(families.last())
            .map(|f| f.to_string())
            .unwrap_or_default()
    }

    /// `text` shaped on one line in `family` at `size` px (cached). Characters
    /// the family lacks come from the system's fallback fonts.
    pub fn shape_run(&mut self, family: &str, size: f32, weight: u16, italic: bool, text: &str) -> std::rc::Rc<Run> {
        let key = RunKey(family.to_string(), (size * 64.0).round() as u32, weight, italic, text.to_string());
        if let Some(r) = self.runs.get(&key) {
            return r.clone();
        }
        if self.runs.len() > 50_000 {
            self.runs.clear();
        }
        let mut attrs = Attrs::new().family(Family::Name(family)).weight(Weight(weight));
        if italic {
            attrs = attrs.style(Style::Italic);
        }
        let b = &mut self.prop_buffer;
        b.set_metrics(Metrics::new(size, (size * 1.5).ceil()));
        b.set_size(None, None);
        b.set_text(text, &attrs, Shaping::Advanced, None);
        b.shape_until_scroll(&mut self.fs, false);
        let mut glyphs = Vec::new();
        let mut width = 0.0f32;
        for run in b.layout_runs() {
            for g in run.glyphs.iter() {
                let phys = g.physical((0.0, 0.0), 1.0);
                glyphs.push((phys.cache_key, phys.x, phys.y));
                width = width.max(g.x + g.w);
            }
        }
        let r = std::rc::Rc::new(Run { glyphs, width });
        self.runs.insert(key, r.clone());
        r
    }

    /// Atlas image of one glyph of a `Run` (None: nothing to draw, or the
    /// atlas overflowed and was cleared: `reset` is set).
    pub fn run_glyph(&mut self, key: cosmic_text::CacheKey) -> Option<Piece> {
        if let Some(p) = self.prop.get(&key) {
            return *p;
        }
        // Err: the atlas was just cleared; nothing is cached this time.
        let piece = self.raster_key(key, 0, 0).ok()?;
        self.prop.insert(key, piece);
        piece
    }

    /// Put an RGBA picture (straight alpha, `w`×`h`) in the atlas under `id`.
    pub fn image(&mut self, id: u64, w: u32, h: u32, rgba: impl FnOnce() -> Vec<u8>) -> Option<Piece> {
        if let Some(p) = self.images.get(&(id, w, h)) {
            return *p;
        }
        if w == 0 || h == 0 || w > ATLAS_SIZE / 2 || h > ATLAS_SIZE / 2 {
            return None;
        }
        let Some((ax, ay)) = self.alloc(w, h) else {
            self.clear();
            self.reset = true;
            return None;
        };
        self.uploads.push(Upload { x: ax, y: ay, w, h, rgba: rgba() });
        let p = Piece { dx: 0.0, dy: 0.0, w: w as f32, h: h as f32, uv: [ax as f32, ay as f32], color: true };
        self.images.insert((id, w, h), Some(p));
        Some(p)
    }

    /// Rasterise one glyph into the atlas; offsets relative to (gx, gy).
    fn raster_key(&mut self, key: cosmic_text::CacheKey, gx: i32, gy: i32) -> Result<Option<Piece>, ()> {
        let Some(img) = self.swash.get_image_uncached(&mut self.fs, key) else { return Ok(None) };
        let (w, h) = (img.placement.width, img.placement.height);
        if w == 0 || h == 0 {
            return Ok(None);
        }
        let (rgba, color) = match img.content {
            SwashContent::Mask => (img.data.iter().flat_map(|a| [255, 255, 255, *a]).collect(), false),
            SwashContent::SubpixelMask => (
                img.data
                    .chunks(4)
                    .flat_map(|px| [255, 255, 255, ((px[0] as u32 + px[1] as u32 + px[2] as u32) / 3) as u8])
                    .collect(),
                false,
            ),
            SwashContent::Color => (img.data.clone(), true),
        };
        let Some((ax, ay)) = self.alloc(w, h) else {
            self.clear();
            self.reset = true;
            return Err(());
        };
        self.uploads.push(Upload { x: ax, y: ay, w, h, rgba });
        Ok(Some(Piece {
            dx: (gx + img.placement.left) as f32,
            dy: (gy - img.placement.top) as f32,
            w: w as f32,
            h: h as f32,
            uv: [ax as f32, ay as f32],
            color,
        }))
    }

    fn alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        let s = &mut self.shelf;
        if s.x + w + 1 > ATLAS_SIZE {
            s.x = 1;
            s.y += s.row_h + 1;
            s.row_h = 0;
        }
        if s.y + h + 1 > ATLAS_SIZE || w + 2 > ATLAS_SIZE {
            return None;
        }
        let pos = (s.x, s.y);
        s.x += w + 1;
        s.row_h = s.row_h.max(h);
        Some(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powerline_glyph_has_full_height() {
        let spec = FaceSpec { family: "Menlo".into(), size_px: 28.0, line_height: 1.25 };
        let mut g = Glyphs::new(&[spec], &[]);
        let m = g.get_char('M', 0);
        let p = g.get_char('\u{e0b0}', 0);
        eprintln!("cell {}x{} base {} M={:?} pl={:?}", g.cell_w, g.cell_h, g.baseline, m, p);
        assert!(!p.is_empty());
        let e = g.get_char('\u{1f680}', 0);
        eprintln!("emoji={e:?}");
    }

    #[test]
    fn fallback_symbols_fit_their_cell() {
        // Narrow font without ⌘ ● ✓…: their fallback glyphs used to overlap the next cell.
        let family = ["UbuntuMono Nerd Font Mono", "Menlo"]
            .into_iter()
            .find(|f| FontSystem::new().db().faces().any(|x| x.families.iter().any(|(n, _)| n == f)))
            .unwrap();
        let spec = FaceSpec { family: family.into(), size_px: 28.0, line_height: 1.25 };
        let mut g = Glyphs::new(&[spec], &[]);
        for c in ['⌘', '⏺', '✻', '↑', '●', '⇧', '⌥', '✓', 'M'] {
            let p = g.get_char(c, 0);
            assert!(!p.is_empty(), "{c:?} not drawn");
            let left = p.iter().map(|p| p.dx).fold(f32::MAX, f32::min);
            let right = p.iter().map(|p| p.dx + p.w).fold(0.0f32, f32::max);
            assert!(left >= -1.0 && right <= g.cell_w + 1.0, "{c:?} spans {left}..{right}, cell {}", g.cell_w);
        }
    }

    #[test]
    fn scaled_icons_are_bigger() {
        let spec = FaceSpec { family: "UbuntuMono Nerd Font Mono".into(), size_px: 28.0, line_height: 1.25 };
        let mut g = Glyphs::new(&[spec], &[]);
        for c in ['\u{e606}', '\u{f07b}', 'M'] {
            let size = |p: &[Piece]| {
                let w = p.iter().map(|p| p.dx + p.w).fold(f32::MIN, f32::max) - p.iter().map(|p| p.dx).fold(f32::MAX, f32::min);
                let h = p.iter().map(|p| p.dy + p.h).fold(f32::MIN, f32::max) - p.iter().map(|p| p.dy).fold(f32::MAX, f32::min);
                (w, h)
            };
            let a = size(&g.get_char(c, 0));
            let b = size(&g.get_scaled(c, 1.5));
            eprintln!("{c:?}: {a:?} -> {b:?}");
            assert!(b.0 > a.0 * 1.3 && b.1 > a.1 * 1.3, "{c:?}: {a:?} -> {b:?}");
        }
    }

    #[test]
    fn faces_have_their_own_metrics() {
        let small = FaceSpec { family: "Menlo".into(), size_px: 12.0, line_height: 1.25 };
        let big = FaceSpec { family: "Menlo".into(), size_px: 24.0, line_height: 1.5 };
        let mut g = Glyphs::new(&[small.clone(), big, small], &[]);
        let (w0, h0) = g.metrics(0);
        let (w1, h1) = g.metrics(1);
        assert!(w1 > w0 && h1 > h0);
        assert_eq!(g.metrics(2), (w0, h0));
        g.select(1);
        assert_eq!((g.cell_w, g.cell_h), (w1, h1));
        // Same char, different face: rasterised separately.
        let a = g.get_char('M', 0);
        g.select(0);
        let b = g.get_char('M', 0);
        assert!(a[0].h > b[0].h);
        // Faces with the same spec share cached glyphs.
        g.select(2);
        let n = g.uploads.len();
        g.get_char('M', 0);
        assert_eq!(g.uploads.len(), n);
    }
}

