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

fn themes() -> &'static ThemeSet {
    static T: OnceLock<ThemeSet> = OnceLock::new();
    T.get_or_init(ThemeSet::load_defaults)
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
