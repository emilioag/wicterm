//! App icons: four mountains (Mulhacén, Teide, Aneto, Cervino) in three
//! styles (alba, noche, minimo). The sun rising behind the summit is the
//! terminal cursor. Drawn with tiny-skia from the same paths as the design
//! canvas, on the macOS icon grid (an 824/1024 rounded square with a shadow).
//!
//! `config.window.icon` picks the Dock icon at runtime; `wicterm icon` writes
//! PNGs (scripts/bundle.sh builds the bundle's .icns from the default).

use tiny_skia::{Color, FillRule, Mask, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

pub const DEFAULT: &str = "mulhacen-minimo";
pub const MOUNTAINS: [&str; 4] = ["mulhacen", "teide", "aneto", "cervino"];
pub const STYLES: [&str; 3] = ["alba", "noche", "minimo"];

struct Mountain {
    /// Cursor block (the "sun") top-left, in 0..100 design units.
    sun: (f32, f32),
    far: &'static str,
    body: &'static str,
    ridge: &'static str,
    shade: &'static str,
    snow: &'static str,
    front: &'static str,
}

struct Style {
    bg: &'static str,
    star: &'static str,
    cursor: &'static str,
    far: &'static str,
    lit: &'static str,
    shade: &'static str,
    snow: &'static str,
    ridge: &'static str,
    cloud: &'static str,
    /// Hairline around the rounded square: (r, g, b, alpha).
    edge: (u8, u8, u8, f32),
}

fn mountain(name: &str) -> Option<Mountain> {
    Some(match name {
        "mulhacen" => Mountain {
            sun: (74.0, 20.0),
            far: "M0 100 V64 L14 58 L24 61 L36 52 L46 57 L58 50 L72 55 L86 49 L100 54 V100 Z",
            body: "M0 100 V74 L10 68 L18 62 L26 56 L31 53 L35 55 L41 49 L48 41 L54 35 Q58 32 62 34 L68 39 L76 46 L84 53 L92 58 L100 61 V100 Z",
            ridge: "M0 74 L10 68 L18 62 L26 56 L31 53 L35 55 L41 49 L48 41 L54 35 Q58 32 62 34 L68 39 L76 46 L84 53 L92 58 L100 61",
            shade: "M58 33 Q60 32.4 62 34 L68 39 L76 46 L84 53 L92 58 L100 61 V100 H66 L62 70 L60 50 Z",
            snow: "M48 41 L54 35 Q58 32 62 34 L68 39 L66 41 L63 39 L61 43 L58 40 L55 44 L52 42 L49 46 Z M26 56 L31 53 L35 55 L33 57 L30 56 L28 58 Z",
            front: "",
        },
        "teide" => Mountain {
            sun: (16.0, 22.0),
            far: "",
            body: "M0 100 V80 L12 76 L20 70 L24 64 Q28 59 33 61 L38 58 L44 40 L46.5 31 L48 28.5 L52 28.5 L53.5 31 L56 40 L62 56 L72 66 L86 73 L100 77 V100 Z",
            ridge: "M0 80 L12 76 L20 70 L24 64 Q28 59 33 61 L38 58 L44 40 L46.5 31 L48 28.5 L52 28.5 L53.5 31 L56 40 L62 56 L72 66 L86 73 L100 77",
            shade: "M50 28.5 L52 28.5 L53.5 31 L56 40 L62 56 L72 66 L86 73 L100 77 V100 H60 L54 70 L51 45 Z",
            snow: "M45.6 34 L46.5 31 L48 28.5 L52 28.5 L53.5 31 L54.4 34 L52.6 33 L51 35.5 L49.5 33.2 L47.6 35.6 Z",
            front: "M0 100 V86 Q8 82 16 85 Q24 81 32 85 Q40 82 48 86 Q57 82 66 85 Q75 81 84 85 Q92 82 100 85 V100 Z",
        },
        "aneto" => Mountain {
            sun: (77.0, 17.0),
            far: "M0 100 V60 L12 54 L22 58 L34 48 L44 53 L58 46 L70 52 L84 45 L100 50 V100 Z",
            body: "M0 100 V68 L8 63 L14 65 L21 56 L26 59 L32 50 L36 52 L42 43 L45 45 L49 37 L51 38.5 L53 36 L56 39 L59 38 L63 45 L68 43 L74 51 L81 49 L88 56 L94 54 L100 58 V100 Z",
            ridge: "M0 68 L8 63 L14 65 L21 56 L26 59 L32 50 L36 52 L42 43 L45 45 L49 37 L51 38.5 L53 36 L56 39 L59 38 L63 45 L68 43 L74 51 L81 49 L88 56 L94 54 L100 58",
            shade: "M53 36 L56 39 L59 38 L63 45 L68 43 L74 51 L81 49 L88 56 L94 54 L100 58 V100 H70 L62 62 L55 48 Z",
            snow: "M26 59 L32 50 L36 52 L42 43 L45 45 L49 37 L51 38.5 L53 36 L56 39 L59 38 L63 45 L68 43 L74 51 L71 56 Q60 63 48 63 Q36 64 28 62 Z",
            front: "",
        },
        "cervino" => Mountain {
            sun: (71.0, 25.0),
            far: "M0 100 V70 L16 64 L28 68 L40 62 L52 68 L66 60 L80 65 L100 58 V100 Z",
            body: "M0 100 V84 L14 79 L26 73 L34 66 L39 56 L42 44 L44.5 32 L46 23 L48 17.5 L51 15.5 L54 17 L54.5 19.5 L53 22 L56 31 L59 41 L63 50 L70 58 L80 65 L92 70 L100 72 V100 Z",
            ridge: "M0 84 L14 79 L26 73 L34 66 L39 56 L42 44 L44.5 32 L46 23 L48 17.5 L51 15.5 L54 17 L54.5 19.5 L53 22 L56 31 L59 41 L63 50 L70 58 L80 65 L92 70 L100 72",
            shade: "M51 15.5 L54 17 L54.5 19.5 L53 22 L56 31 L59 41 L63 50 L70 58 L80 65 L92 70 L100 72 V100 H64 L56 70 L50 40 L49.5 22 Z",
            snow: "M48 17.5 L51 15.5 L54 17 L54.5 19.5 L53 22 L51 20 L49 21.5 L47.5 20 Z M53 22 L56 31 L59 41 L57 40 L55.5 33 L53.5 28 L51.5 24 Z M63 50 L70 58 L80 65 L74 64 L67 59 L62 54 Z",
            front: "",
        },
        _ => return None,
    })
}

fn style(name: &str) -> Option<Style> {
    Some(match name {
        "alba" => Style {
            bg: "#F6C39B", star: "none", cursor: "#E2553A", far: "#E0998A", lit: "#5D4169", shade: "#3F2B4C",
            snow: "#FFF3EA", ridge: "none", cloud: "#FFF6EF", edge: (0, 0, 0, 0.08),
        },
        "noche" => Style {
            bg: "#10131C", star: "#C9D3E6", cursor: "#7EE0A3", far: "#171C28", lit: "#222A3B", shade: "#1A2030",
            snow: "#C9D3E6", ridge: "#7EE0A3", cloud: "#2A3346", edge: (255, 255, 255, 0.10),
        },
        "minimo" => Style {
            bg: "#1E2230", star: "none", cursor: "#F2A65A", far: "none", lit: "#F4F1EA", shade: "#F4F1EA",
            snow: "#F4F1EA", ridge: "none", cloud: "none", edge: (255, 255, 255, 0.10),
        },
        _ => return None,
    })
}

/// All icon names, "mountain-style".
pub fn names() -> Vec<String> {
    MOUNTAINS.iter().flat_map(|m| STYLES.iter().map(move |s| format!("{m}-{s}"))).collect()
}

/// Accepts "mulhacen-minimo", "Mulhacén Mínimo", "matterhorn-noche"…; a bare
/// mountain gets the minimo style.
pub fn normalize(name: &str) -> Option<String> {
    let s: String = name
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' => 'u',
            ' ' | '_' | '/' => '-',
            c => c,
        })
        .collect();
    let (m, st) = s.split_once('-').unwrap_or((s.as_str(), "minimo"));
    let m = match m {
        "matterhorn" => "cervino",
        "mulacen" => "mulhacen",
        m => m,
    };
    let st = if st == "minimal" { "minimo" } else { st };
    (mountain(m).is_some() && style(st).is_some()).then(|| format!("{m}-{st}"))
}

fn color(hex: &str, alpha: f32) -> Option<Color> {
    let h = hex.strip_prefix('#')?;
    let v = u32::from_str_radix(h, 16).ok()?;
    let c = Color::from_rgba8((v >> 16) as u8, (v >> 8) as u8, v as u8, 255);
    let mut c = c;
    c.apply_opacity(alpha);
    Some(c)
}

/// SVG path data with absolute M L Q H V Z commands (all the icon uses).
fn parse_path(d: &str) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let mut nums: Vec<f32> = Vec::new();
    let mut cmd = ' ';
    let mut cur = (0.0f32, 0.0f32);
    let flush = |cmd: char, nums: &mut Vec<f32>, pb: &mut PathBuilder, cur: &mut (f32, f32)| {
        match cmd {
            'M' | 'L' => {
                for (i, p) in nums.chunks_exact(2).enumerate() {
                    *cur = (p[0], p[1]);
                    if cmd == 'M' && i == 0 { pb.move_to(p[0], p[1]) } else { pb.line_to(p[0], p[1]) }
                }
            }
            'Q' => {
                for p in nums.chunks_exact(4) {
                    pb.quad_to(p[0], p[1], p[2], p[3]);
                    *cur = (p[2], p[3]);
                }
            }
            'H' => {
                for &x in nums.iter() {
                    cur.0 = x;
                    pb.line_to(cur.0, cur.1);
                }
            }
            'V' => {
                for &y in nums.iter() {
                    cur.1 = y;
                    pb.line_to(cur.0, cur.1);
                }
            }
            _ => {}
        }
        nums.clear();
    };
    let mut token = String::new();
    for ch in d.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_alphabetic() {
            if !token.is_empty() {
                nums.push(token.parse().ok()?);
                token.clear();
            }
            flush(cmd, &mut nums, &mut pb, &mut cur);
            cmd = ch;
            if ch == 'Z' {
                pb.close();
            }
        } else if ch.is_ascii_digit() || ch == '.' || ch == '-' {
            token.push(ch);
        } else if !token.is_empty() {
            nums.push(token.parse().ok()?);
            token.clear();
        }
    }
    flush(cmd, &mut nums, &mut pb, &mut cur);
    pb.finish()
}

fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    // Continuous-ish corners: cubic arcs with a slightly longer handle than a circle.
    let k = 0.62 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

/// Render an icon as a square RGBA PNG of `size` pixels.
pub fn render_png(name: &str, size: u32) -> Option<Vec<u8>> {
    let name = normalize(name)?;
    let (m, s) = name.split_once('-')?;
    let (m, st) = (mountain(m)?, style(s)?);
    let size = size.max(16);
    let mut pm = Pixmap::new(size, size)?;
    let sz = size as f32;
    // macOS grid: 824/1024 body, centred, a little high to leave room for the shadow.
    let body = sz * 824.0 / 1024.0;
    let x0 = (sz - body) / 2.0;
    let y0 = x0 - sz * 0.006;
    let radius = body * 0.225;
    // Soft shadow under the body (stacked translucent layers; no blur in tiny-skia).
    if size >= 64 {
        for i in 0..8 {
            let grow = sz * 0.0035 * i as f32;
            if let Some(p) = rounded(x0 - grow, y0 + sz * 0.012 - grow + sz * 0.004 * i as f32, body + 2.0 * grow, body + 2.0 * grow, radius + grow) {
                pm.fill_path(&p, &paint(Color::from_rgba(0.0, 0.0, 0.0, 0.035).unwrap()), FillRule::Winding, Transform::identity(), None);
            }
        }
    }
    let shape = rounded(x0, y0, body, body, radius)?;
    let mut mask = Mask::new(size, size)?;
    mask.fill_path(&shape, FillRule::Winding, true, Transform::identity());
    let t = Transform::from_scale(body / 100.0, body / 100.0).post_translate(x0, y0);
    pm.fill_path(&shape, &paint(color(st.bg, 1.0)?), FillRule::Winding, Transform::identity(), None);
    scene(&mut pm, &m, &st, t, Some(&mask), true)?;
    let (r, g, b, a) = st.edge;
    let edge = Stroke { width: (sz / 512.0).max(0.5), ..Stroke::default() };
    pm.stroke_path(&shape, &paint(Color::from_rgba8(r, g, b, (a * 255.0) as u8)), &edge, Transform::identity(), None);
    pm.encode_png().ok()
}

/// The mountain, sun and snow (everything but the rounded square).
fn scene(pm: &mut Pixmap, m: &Mountain, st: &Style, t: Transform, mask: Option<&Mask>, stars: bool) -> Option<()> {
    let fill = |pm: &mut Pixmap, d: &str, c: &str| {
        if d.is_empty() || c == "none" {
            return;
        }
        if let (Some(p), Some(col)) = (parse_path(d), color(c, 1.0)) {
            pm.fill_path(&p, &paint(col), FillRule::Winding, t, mask);
        }
    };
    if stars && st.star != "none" {
        let sc = color(st.star, 1.0)?;
        for (cx, cy, r) in [(18.0, 16.0, 0.7), (31.0, 9.0, 0.5), (88.0, 12.0, 0.6), (62.0, 8.0, 0.45)] {
            if let Some(p) = PathBuilder::from_circle(cx, cy, r) {
                pm.fill_path(&p, &paint(sc), FillRule::Winding, t, mask);
            }
        }
    }
    if let Some(p) = rounded(m.sun.0, m.sun.1, 7.0, 11.0, 0.8) {
        pm.fill_path(&p, &paint(color(st.cursor, 1.0)?), FillRule::Winding, t, mask);
    }
    fill(pm, m.far, st.far);
    fill(pm, m.body, st.lit);
    fill(pm, m.shade, st.shade);
    fill(pm, m.snow, st.snow);
    if st.ridge != "none" {
        if let (Some(p), Some(c)) = (parse_path(m.ridge), color(st.ridge, 1.0)) {
            let stroke = Stroke { width: 1.6, line_join: tiny_skia::LineJoin::Round, line_cap: tiny_skia::LineCap::Round, ..Stroke::default() };
            pm.stroke_path(&p, &paint(c), &stroke, t, mask);
        }
    }
    fill(pm, m.front, st.cloud);
    Some(())
}

/// Name and height shown next to the banner.
fn caption(m: &str) -> &'static str {
    match m {
        "mulhacen" => "Mulhacén · 3479 m · Sierra Nevada",
        "teide" => "Teide · 3715 m · Tenerife",
        "aneto" => "Aneto · 3404 m · Pirineos",
        _ => "Cervino · 4478 m · Alpes",
    }
}

/// The icon's mountain drawn with coloured half blocks (two pixels per
/// cell), for the top of a new terminal tab; None if `cols` is too narrow.
pub fn banner(name: &str, cols: usize) -> Option<String> {
    const W: u32 = 34;
    const Y0: f32 = 14.0;
    const Y1: f32 = 80.0;
    if cols < W as usize + 4 {
        return None;
    }
    let name = normalize(name).unwrap_or_else(|| DEFAULT.into());
    let (mn, sn) = name.split_once('-')?;
    let (m, st) = (mountain(mn)?, style(sn)?);
    let k = W as f32 / 100.0;
    let h = ((Y1 - Y0) * k).ceil() as u32;
    let h = h + h % 2;
    let mut pm = Pixmap::new(W, h)?;
    scene(&mut pm, &m, &st, Transform::from_scale(k, k).post_translate(0.0, -Y0 * k), None, false)?;
    let px = |x: u32, y: u32| pm.pixel(x, y).map(|p| p.demultiply()).filter(|c| c.alpha() >= 128).map(|c| (c.red(), c.green(), c.blue()));
    let mut rows: Vec<String> = Vec::new();
    for r in 0..h / 2 {
        let mut line = String::from("  ");
        for x in 0..W {
            match (px(x, 2 * r), px(x, 2 * r + 1)) {
                (None, None) => line.push_str("\x1b[0m "),
                (Some((r, g, b)), None) => line.push_str(&format!("\x1b[0;38;2;{r};{g};{b}m▀")),
                (None, Some((r, g, b))) => line.push_str(&format!("\x1b[0;38;2;{r};{g};{b}m▄")),
                (Some((r, g, b)), Some((r2, g2, b2))) => line.push_str(&format!("\x1b[0;38;2;{r};{g};{b};48;2;{r2};{g2};{b2}m▀")),
            }
        }
        line.push_str("\x1b[0m");
        rows.push(line);
    }
    // Drop empty rows above and below the drawing.
    let empty = |l: &String| !l.contains('▀') && !l.contains('▄');
    while rows.first().is_some_and(empty) {
        rows.remove(0);
    }
    while rows.last().is_some_and(empty) {
        rows.pop();
    }
    let text = [
        format!("\x1b[1;38;2;{}m{}\x1b[0m", rgb(st.cursor), format!("wicterm {}", env!("CARGO_PKG_VERSION"))),
        format!("\x1b[2m{}\x1b[0m", caption(mn)),
    ];
    let cap_len = caption(mn).chars().count().max(16);
    if cols >= W as usize + 6 + cap_len && rows.len() >= 2 {
        let at = rows.len().saturating_sub(2) / 2;
        for (i, t) in text.iter().enumerate() {
            rows[at + i].push_str("    ");
            rows[at + i].push_str(t);
        }
    }
    let mut out = String::from("\r\n");
    for r in rows {
        out.push_str(&r);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    Some(out)
}

/// "#RRGGBB" as "r;g;b" for an SGR truecolor sequence.
fn rgb(hex: &str) -> String {
    let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0xffffff);
    format!("{};{};{}", v >> 16 & 255, v >> 8 & 255, v & 255)
}

/// `wicterm icon [list | <name> <size> <out.png>]`
pub fn cli(args: &[String]) -> anyhow::Result<()> {
    match args {
        [] => {
            println!("Icons (set `icon` under [window] in the config; default {DEFAULT}):");
            for n in names() {
                println!("  {n}");
            }
            println!("\nwicterm icon <name> <size> <out.png>   write one as PNG");
            Ok(())
        }
        [a] if a == "list" => {
            for n in names() {
                println!("{n}");
            }
            Ok(())
        }
        [name, size, out] => {
            let size: u32 = size.parse()?;
            let png = render_png(name, size).ok_or_else(|| anyhow::anyhow!("unknown icon `{name}` (see `wicterm icon list`)"))?;
            std::fs::write(out, png)?;
            Ok(())
        }
        [a] if a == "banner" => {
            let name = crate::config::Config::load().window.icon;
            print!("{}", banner(&name, 80).unwrap_or_default());
            Ok(())
        }
        [a, name] if a == "banner" => {
            print!("{}", banner(name, 80).ok_or_else(|| anyhow::anyhow!("unknown icon `{name}`"))?);
            Ok(())
        }
        _ => anyhow::bail!("usage: wicterm icon [list | banner [<name>] | <name> <size> <out.png>]"),
    }
}

/// Set the Dock icon of the running app (main thread only).
#[cfg(target_os = "macos")]
pub fn set_dock_icon(name: &str) -> bool {
    use objc2::{AllocAnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;
    let Some(png) = render_png(name, 512) else { return false };
    let Some(mtm) = MainThreadMarker::new() else { return false };
    let data = NSData::with_bytes(&png);
    let Some(img) = NSImage::initWithData(NSImage::alloc(), &data) else { return false };
    let app = NSApplication::sharedApplication(mtm);
    unsafe { app.setApplicationIconImage(Some(&img)) };
    true
}

#[cfg(not(target_os = "macos"))]
pub fn set_dock_icon(_name: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_render() {
        assert_eq!(names().len(), 12);
        assert_eq!(normalize("Mulhacén Mínimo").as_deref(), Some("mulhacen-minimo"));
        assert_eq!(normalize("matterhorn-noche").as_deref(), Some("cervino-noche"));
        assert_eq!(normalize("teide").as_deref(), Some("teide-minimo"));
        assert_eq!(normalize("everest"), None);
        for n in names() {
            let png = render_png(&n, 64).unwrap();
            assert_eq!(&png[1..4], b"PNG");
        }
    }
}

#[cfg(test)]
mod banner_tests {
    use super::*;

    #[test]
    fn banner_for_every_icon_and_none_when_narrow() {
        for n in names() {
            let b = banner(&n, 80).unwrap();
            assert!(b.contains('▀') && b.contains("wicterm"), "{n}");
        }
        assert!(banner("teide-alba", 20).is_none());
        // Without room for the caption, just the drawing.
        assert!(!banner("teide-alba", 40).unwrap().contains("Teide"));
    }
}
