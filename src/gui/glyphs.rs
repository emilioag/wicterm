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

pub struct Glyphs {
    fs: FontSystem,
    swash: SwashCache,
    family: String,
    /// Families tried, in order, for characters the primary font lacks.
    fallbacks: Vec<String>,
    family_ids: HashMap<String, HashSet<fontdb::ID>>,
    pub size_px: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    pub baseline: f32,
    buffer: Buffer,
    chars: HashMap<(char, u8), Vec<Piece>>,
    clusters: HashMap<(String, u8), Vec<Piece>>,
    shelf: Shelf,
    pub uploads: Vec<Upload>,
    /// Set when the atlas overflowed and was cleared; caller should redraw.
    pub reset: bool,
}

impl Glyphs {
    pub fn new(family: &str, fallbacks: &[String], size_px: f32, line_height: f32) -> Self {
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
        let buffer = Buffer::new(&mut fs, Metrics::new(size_px, size_px * line_height));
        let mut g = Self {
            fs,
            swash: SwashCache::new(),
            family: family.to_string(),
            fallbacks,
            family_ids: HashMap::new(),
            size_px,
            cell_w: 8.0,
            cell_h: 16.0,
            baseline: 12.0,
            buffer,
            chars: HashMap::new(),
            clusters: HashMap::new(),
            shelf: Shelf { x: 1, y: 1, row_h: 0 },
            uploads: Vec::new(),
            reset: false,
        };
        g.set_font(family, size_px, line_height);
        g
    }

    pub fn set_font(&mut self, family: &str, size_px: f32, line_height: f32) {
        self.family = family.to_string();
        self.size_px = size_px;
        let line_px = (size_px * line_height).round().max(1.0);
        self.buffer.set_metrics(Metrics::new(size_px, line_px));
        self.buffer.set_size(None, None);
        self.cell_h = line_px;
        // Measure the cell from a reference glyph.
        let fam = self.family.clone();
        let attrs = Attrs::new().family(Family::Name(&fam));
        self.buffer.set_text("M", &attrs, Shaping::Advanced, None);
        self.buffer.shape_until_scroll(&mut self.fs, false);
        let (mut w, mut base) = (size_px * 0.6, size_px);
        if let Some(run) = self.buffer.layout_runs().next() {
            if let Some(g) = run.glyphs.first() {
                w = g.w;
            }
            base = run.line_y;
        }
        if !self.has_family(family) {
            log::warn!("font family '{family}' not found; using fallback");
        }
        self.cell_w = w.round().max(1.0);
        self.baseline = base.round();
        self.clear();
    }

    fn has_family(&self, family: &str) -> bool {
        self.fs.db().faces().any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(family)))
    }

    fn clear(&mut self) {
        self.chars.clear();
        self.clusters.clear();
        self.shelf = Shelf { x: 1, y: 1, row_h: 0 };
        self.uploads.clear();
    }

    /// Whether Nerd Font icons can be drawn (primary font or a fallback is a Nerd Font).
    pub fn has_nerd_font(&self) -> bool {
        self.family.contains("Nerd") || self.fallbacks.iter().any(|f| f.contains("Nerd"))
    }

    pub fn get_char(&mut self, c: char, style: u8) -> Vec<Piece> {
        if let Some(p) = self.chars.get(&(c, style)) {
            return p.clone();
        }
        let mut tmp = [0u8; 4];
        let pieces = self.rasterize(c.encode_utf8(&mut tmp), style);
        self.chars.insert((c, style), pieces.clone());
        pieces
    }

    pub fn get_cluster(&mut self, s: &str, style: u8) -> Vec<Piece> {
        if let Some(p) = self.clusters.get(&(s.to_string(), style)) {
            return p.clone();
        }
        let pieces = self.rasterize(s, style);
        self.clusters.insert((s.to_string(), style), pieces.clone());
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

    /// Shape `text` with `family`; returns glyph keys and whether every glyph came from that family.
    fn shape(&mut self, family: &str, text: &str, style: u8) -> (Vec<(cosmic_text::CacheKey, i32, i32)>, bool) {
        let mut attrs = Attrs::new().family(Family::Name(family));
        if style & STYLE_BOLD != 0 {
            attrs = attrs.weight(Weight::BOLD);
        }
        if style & STYLE_ITALIC != 0 {
            attrs = attrs.style(Style::Italic);
        }
        self.buffer.set_text(text, &attrs, Shaping::Advanced, None);
        self.buffer.shape_until_scroll(&mut self.fs, false);
        let mut keys = Vec::new();
        let mut font_ids = Vec::new();
        for run in self.buffer.layout_runs() {
            for g in run.glyphs.iter() {
                let phys = g.physical((0.0, 0.0), 1.0);
                keys.push((phys.cache_key, phys.x, phys.y + (run.line_y - self.baseline) as i32));
                font_ids.push(g.font_id);
            }
        }
        let ids = self.ids_of(family);
        let native = !keys.is_empty() && font_ids.iter().all(|id| ids.contains(id));
        (keys, native)
    }

    fn rasterize(&mut self, text: &str, style: u8) -> Vec<Piece> {
        let family = self.family.clone();
        let (mut keys, native) = self.shape(&family, text, style);
        if !native && !text.trim().is_empty() {
            for fb in self.fallbacks.clone() {
                let (k, ok) = self.shape(&fb, text, style);
                if ok {
                    keys = k;
                    break;
                }
            }
        }
        let mut pieces = Vec::new();
        for (key, gx, gy) in keys {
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
        let mut g = Glyphs::new("Menlo", &[], 28.0, 1.25);
        let m = g.get_char('M', 0);
        let p = g.get_char('\u{e0b0}', 0);
        eprintln!("cell {}x{} base {} M={:?} pl={:?}", g.cell_w, g.cell_h, g.baseline, m, p);
        assert!(!p.is_empty());
        let e = g.get_char('\u{1f680}', 0);
        eprintln!("emoji={e:?}");
    }
}

