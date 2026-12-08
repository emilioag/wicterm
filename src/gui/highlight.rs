//! Incremental syntax highlighting with syntect: parser state is cached at the
//! start of every line, so an edit only re-highlights from the edited line on,
//! and only as far as what is drawn.

use super::render::Rgba;
use ropey::Rope;
use std::sync::OnceLock;
use syntect::highlighting::{FontStyle, HighlightIterator, HighlightState, Highlighter, Theme, ThemeSet};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

pub fn syntaxes() -> &'static SyntaxSet {
    static S: OnceLock<SyntaxSet> = OnceLock::new();
    // bat's extended set: adds TOML, TypeScript, Dockerfile, Nix, Zig, …
    S.get_or_init(two_face::syntax::extra_newlines)
}

/// bat's themes (syntect's own included) and one built from the palette of
/// each colour scheme that has no bundled theme (Catppuccin, Tokyo Night…).
fn themes() -> &'static ThemeSet {
    static T: OnceLock<ThemeSet> = OnceLock::new();
    T.get_or_init(|| {
        let mut set = ThemeSet::from(&two_face::theme::extra());
        for (name, p) in crate::schemes::built() {
            set.themes.insert(name.to_string(), palette_theme(name, &p));
        }
        set
    })
}

fn color(hex: &str) -> syntect::highlighting::Color {
    let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0xff00ff);
    syntect::highlighting::Color { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8, a: 0xff }
}

/// A syntax theme from a scheme's palette, with the usual scope colours.
fn palette_theme(name: &str, p: &crate::schemes::SyntaxPalette) -> Theme {
    use std::str::FromStr;
    use syntect::highlighting::{ScopeSelectors, StyleModifier, ThemeItem, ThemeSettings};
    let rules: &[(&str, &str, FontStyle)] = &[
        ("comment, punctuation.definition.comment", p.comment, FontStyle::ITALIC),
        ("string, punctuation.definition.string, markup.inline.raw, markup.raw", p.string, FontStyle::empty()),
        ("constant.numeric, constant.character, constant.character.escape, string.regexp", p.number, FontStyle::empty()),
        ("constant.language, constant.other, support.constant, variable.other.constant", p.number, FontStyle::empty()),
        ("keyword, storage, storage.type, storage.modifier, keyword.control", p.keyword, FontStyle::empty()),
        ("keyword.operator, punctuation.separator.key-value, punctuation.accessor", p.operator, FontStyle::empty()),
        ("entity.name.function, support.function, variable.function, meta.function-call.generic", p.function, FontStyle::empty()),
        (
            "entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, entity.name.trait, \
             entity.name.interface, support.type, support.class, entity.other.inherited-class, storage.type.primitive",
            p.ty,
            FontStyle::empty(),
        ),
        ("variable.parameter, meta.function.parameters variable", p.parameter, FontStyle::empty()),
        ("entity.name.tag, markup.heading punctuation.definition.heading", p.tag, FontStyle::empty()),
        ("entity.other.attribute-name, meta.decorator, meta.annotation, punctuation.definition.decorator, entity.name.function.decorator", p.attribute, FontStyle::empty()),
        ("variable.language, support.function.builtin, support.type.builtin, invalid", p.special, FontStyle::empty()),
        ("markup.heading, entity.name.section", p.function, FontStyle::BOLD),
        ("markup.bold", p.fg, FontStyle::BOLD),
        ("markup.italic", p.fg, FontStyle::ITALIC),
        ("markup.underline.link, string.other.link", p.function, FontStyle::UNDERLINE),
    ];
    Theme {
        name: Some(name.to_string()),
        settings: ThemeSettings {
            foreground: Some(color(p.fg)),
            background: Some(color(p.bg)),
            caret: Some(color(p.fg)),
            ..ThemeSettings::default()
        },
        scopes: rules
            .iter()
            .filter_map(|(sel, c, style)| {
                Some(ThemeItem {
                    scope: ScopeSelectors::from_str(sel).ok()?,
                    style: StyleModifier { foreground: Some(color(c)), background: None, font_style: Some(*style) },
                })
            })
            .collect(),
        ..Theme::default()
    }
}

/// GitHub's code colours (Primer "prettylights"), light or dark.
pub fn github_theme(dark: bool) -> &'static Theme {
    static L: OnceLock<Theme> = OnceLock::new();
    static D: OnceLock<Theme> = OnceLock::new();
    use crate::schemes::SyntaxPalette;
    if dark {
        D.get_or_init(|| {
            palette_theme("github-dark", &SyntaxPalette {
                fg: "#f0f6fc", bg: "#151b23", comment: "#9198a1", keyword: "#ff7b72", string: "#a5d6ff",
                number: "#79c0ff", function: "#d2a8ff", ty: "#ffa657", operator: "#ff7b72", parameter: "#ffa657",
                tag: "#7ee787", attribute: "#79c0ff", special: "#ffa657",
            })
        })
    } else {
        L.get_or_init(|| {
            palette_theme("github-light", &SyntaxPalette {
                fg: "#1f2328", bg: "#f6f8fa", comment: "#59636e", keyword: "#cf222e", string: "#0a3069",
                number: "#0550ae", function: "#6639ba", ty: "#953800", operator: "#cf222e", parameter: "#953800",
                tag: "#116329", attribute: "#0550ae", special: "#953800",
            })
        })
    }
}

/// `code` highlighted as `lang` (a fence's info string: "rust", "py", "sh"…):
/// per line, runs of (text, colour, bold).
pub fn highlight_code(code: &str, lang: &str, theme: &'static Theme) -> Vec<Vec<(String, Rgba, bool)>> {
    let ss = syntaxes();
    let token = lang.split([' ', ',', '{']).next().unwrap_or("").trim().to_lowercase();
    let syn = (!token.is_empty())
        .then(|| ss.find_syntax_by_token(&token).or_else(|| Some(syntax_for(&format!("x.{token}"), ""))))
        .flatten()
        .unwrap_or_else(|| ss.find_syntax_plain_text());
    let fg = theme.settings.foreground.map(to_rgba).unwrap_or([0.5, 0.5, 0.5, 1.0]);
    let mut h = syntect::easy::HighlightLines::new(syn, theme);
    let mut out = Vec::new();
    for line in code.split('\n') {
        let text = format!("{line}\n");
        let plain = syn.name == "Plain Text" || text.len() > 5000;
        let runs = if plain { Err(()) } else { h.highlight_line(&text, ss).map_err(|_| ()) };
        out.push(match runs {
            Ok(v) => v
                .into_iter()
                .map(|(st, t)| (t.trim_end_matches('\n').to_string(), to_rgba(st.foreground), st.font_style.contains(FontStyle::BOLD)))
                .filter(|(t, _, _)| !t.is_empty())
                .collect(),
            Err(()) => vec![(line.to_string(), fg, false)],
        });
    }
    out
}

/// Names `[editor] theme` accepts.
pub fn theme_names() -> Vec<String> {
    let mut v: Vec<String> = themes().themes.keys().cloned().collect();
    v.sort_by_key(|n| n.to_lowercase());
    v
}

pub fn theme(name: &str) -> &'static Theme {
    let t = themes();
    t.themes.get(name).or_else(|| t.themes.get("base16-ocean.dark")).unwrap()
}

/// Syntax for a file name (extension, then first line), with fallbacks for
/// languages the default set lacks.
pub fn syntax_for(name: &str, first_line: &str) -> &'static SyntaxReference {
    let ss = syntaxes();
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
    let alias = match ext.as_str() {
        "ts" | "tsx" | "mts" | "cts" | "jsx" | "mjs" | "cjs" => "js",
        "toml" | "ini" | "cfg" | "conf" => "ini",
        "zsh" | "fish" | "bash" => "sh",
        "h" => "c",
        "hpp" | "hh" | "cc" | "cxx" => "cpp",
        "wgsl" | "glsl" | "metal" => "c",
        "kt" | "kts" | "swift" => "java",
        e => e,
    };
    ss.find_syntax_by_extension(&ext)
        .or_else(|| ss.find_syntax_by_extension(alias))
        .or_else(|| match name.to_lowercase().as_str() {
            "makefile" | "justfile" => ss.find_syntax_by_name("Makefile"),
            "dockerfile" => ss.find_syntax_by_name("Dockerfile").or_else(|| ss.find_syntax_by_extension("sh")),
            _ => None,
        })
        .or_else(|| ss.find_syntax_by_first_line(first_line))
        .unwrap_or_else(|| ss.find_syntax_plain_text())
}

/// A highlighted run within one line: char range and style.
#[derive(Debug, Clone, Copy)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub color: Rgba,
    pub bold: bool,
}

pub struct Highlight {
    syntax: &'static SyntaxReference,
    theme: &'static Theme,
    /// Parser state at the start of line i (valid for i < states.len()).
    states: Vec<(ParseState, HighlightState)>,
    /// Spans of line i (valid for i < spans.len()).
    spans: Vec<Vec<Span>>,
}

fn to_rgba(c: syntect::highlighting::Color) -> Rgba {
    [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0, c.a as f32 / 255.0]
}

impl Highlight {
    pub fn new(syntax: &'static SyntaxReference, theme: &'static Theme) -> Self {
        Highlight { syntax, theme, states: Vec::new(), spans: Vec::new() }
    }

    pub fn syntax_name(&self) -> &str {
        &self.syntax.name
    }

    pub fn theme(&self) -> &'static Theme {
        self.theme
    }

    pub fn set_theme(&mut self, theme: &'static Theme) {
        self.theme = theme;
        self.invalidate(0);
    }

    pub fn foreground(&self) -> Option<Rgba> {
        self.theme.settings.foreground.map(to_rgba)
    }

    /// Forget everything from line `line` on (call after an edit touching it).
    pub fn invalidate(&mut self, line: usize) {
        self.states.truncate(line + 1);
        self.spans.truncate(line);
    }

    /// Spans for `line`, highlighting every line before it that isn't cached yet.
    pub fn line(&mut self, rope: &Rope, line: usize) -> &[Span] {
        if line >= rope.len_lines() {
            return &[];
        }
        let hl = Highlighter::new(self.theme);
        if self.states.is_empty() {
            self.states.push((ParseState::new(self.syntax), HighlightState::new(&hl, ScopeStack::new())));
        }
        while self.spans.len() <= line {
            let i = self.spans.len();
            let (mut ps, mut hs) = self.states[i].clone();
            let mut text: String = rope.line(i).chars().collect();
            if !text.ends_with('\n') {
                text.push('\n');
            }
            // Very long lines (minified files) are drawn plain.
            let ops = if text.len() > 20_000 { Vec::new() } else { ps.parse_line(&text, syntaxes()).unwrap_or_default() };
            let mut spans = Vec::new();
            let mut pos = 0usize;
            for (style, piece) in HighlightIterator::new(&mut hs, &ops, &text, &hl) {
                let n = piece.trim_end_matches('\n').chars().count();
                if n > 0 {
                    spans.push(Span {
                        start: pos,
                        end: pos + n,
                        color: to_rgba(style.foreground),
                        bold: style.font_style.contains(FontStyle::BOLD),
                    });
                }
                pos += piece.chars().count();
            }
            self.spans.push(spans);
            if self.states.len() <= i + 1 {
                self.states.push((ps, hs));
            } else {
                self.states[i + 1] = (ps, hs);
            }
        }
        &self.spans[line]
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_scheme_has_its_syntax_theme() {
        for n in crate::schemes::names() {
            let t = crate::schemes::syntax_theme(n);
            assert!(themes().themes.contains_key(t), "{n}: {t}");
        }
        assert!(theme("catppuccin-mocha").scopes.len() >= 14);
    }

    use super::*;

    #[test]
    fn highlights_rust() {
        let rope = Rope::from_str("fn main() {\n    let x = 1;\n}\n");
        let syn = syntax_for("main.rs", "");
        assert_eq!(syn.name, "Rust");
        let mut h = Highlight::new(syn, theme("base16-ocean.dark"));
        let spans = h.line(&rope, 1).to_vec();
        assert!(spans.len() > 2);
        // "let" is a keyword: coloured differently from the identifier after it.
        let kw = spans.iter().find(|s| s.start == 4).unwrap();
        let id = spans.iter().find(|s| s.start <= 8 && s.end > 8).unwrap();
        assert_ne!(kw.color, id.color);
    }
}
