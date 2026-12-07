//! Colour schemes for `[colors] scheme`: terminal palette, interface colours
//! and the editor's syntax colours, from each scheme's published palette.
//! The editor uses a bundled syntax theme when there is a faithful one, and
//! otherwise one built here from the same palette.

use crate::config::ColorsConfig;

/// Syntax colours of a scheme without a bundled syntax theme.
#[derive(Debug, Clone, Copy)]
pub struct SyntaxPalette {
    pub fg: &'static str,
    pub bg: &'static str,
    pub comment: &'static str,
    pub keyword: &'static str,
    pub string: &'static str,
    pub number: &'static str,
    pub function: &'static str,
    pub ty: &'static str,
    pub operator: &'static str,
    pub parameter: &'static str,
    pub tag: &'static str,
    pub attribute: &'static str,
    /// self / this, builtins, invalid code.
    pub special: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub enum Syntax {
    /// A syntax theme bundled with the editor, by name.
    Bundled(&'static str),
    /// Built from this palette (named like the scheme).
    Palette(SyntaxPalette),
}

/// Interface and terminal colours.
struct Ui {
    fg: &'static str,
    bg: &'static str,
    cursor: &'static str,
    selection: &'static str,
    sidebar_bg: &'static str,
    sidebar_fg: &'static str,
    sidebar_active: &'static str,
    sidebar_muted: &'static str,
    accent: &'static str,
    normal: [&'static str; 8],
    bright: [&'static str; 8],
}

struct Scheme {
    name: &'static str,
    ui: Ui,
    syntax: Syntax,
}

/// The 26 colours of a Catppuccin flavour, in the order of its palette.
struct Catppuccin {
    rosewater: &'static str,
    pink: &'static str,
    mauve: &'static str,
    red: &'static str,
    maroon: &'static str,
    peach: &'static str,
    yellow: &'static str,
    green: &'static str,
    teal: &'static str,
    sky: &'static str,
    blue: &'static str,
    lavender: &'static str,
    text: &'static str,
    subtext1: &'static str,
    subtext0: &'static str,
    overlay2: &'static str,
    overlay0: &'static str,
    surface2: &'static str,
    surface1: &'static str,
    surface0: &'static str,
    base: &'static str,
    mantle: &'static str,
}

const fn catppuccin(name: &'static str, c: Catppuccin, light: bool) -> Scheme {
    Scheme {
        name,
        ui: Ui {
            fg: c.text,
            bg: c.base,
            cursor: c.rosewater,
            selection: c.surface1,
            sidebar_bg: c.mantle,
            sidebar_fg: c.subtext1,
            sidebar_active: c.surface0,
            sidebar_muted: c.overlay0,
            accent: c.mauve,
            normal: [
                if light { c.subtext1 } else { c.surface1 },
                c.red,
                c.green,
                c.yellow,
                c.blue,
                c.pink,
                c.teal,
                if light { c.surface2 } else { c.subtext1 },
            ],
            bright: [
                if light { c.subtext0 } else { c.surface2 },
                c.red,
                c.green,
                c.yellow,
                c.blue,
                c.pink,
                c.teal,
                if light { c.surface1 } else { c.subtext0 },
            ],
        },
        syntax: Syntax::Palette(SyntaxPalette {
            fg: c.text,
            bg: c.base,
            comment: c.overlay2,
            keyword: c.mauve,
            string: c.green,
            number: c.peach,
            function: c.blue,
            ty: c.yellow,
            operator: c.sky,
            parameter: c.maroon,
            tag: c.lavender,
            attribute: c.yellow,
            special: c.red,
        }),
    }
}

const SCHEMES: &[Scheme] = &[
    catppuccin(
        "catppuccin-mocha",
        Catppuccin {
            rosewater: "#f5e0dc",
            pink: "#f5c2e7",
            mauve: "#cba6f7",
            red: "#f38ba8",
            maroon: "#eba0ac",
            peach: "#fab387",
            yellow: "#f9e2af",
            green: "#a6e3a1",
            teal: "#94e2d5",
            sky: "#89dceb",
            blue: "#89b4fa",
            lavender: "#b4befe",
            text: "#cdd6f4",
            subtext1: "#bac2de",
            subtext0: "#a6adc8",
            overlay2: "#9399b2",
            overlay0: "#6c7086",
            surface2: "#585b70",
            surface1: "#45475a",
            surface0: "#313244",
            base: "#1e1e2e",
            mantle: "#181825",
        },
        false,
    ),
    catppuccin(
        "catppuccin-macchiato",
        Catppuccin {
            rosewater: "#f4dbd6",
            pink: "#f5bde6",
            mauve: "#c6a0f6",
            red: "#ed8796",
            maroon: "#ee99a0",
            peach: "#f5a97f",
            yellow: "#eed49f",
            green: "#a6da95",
            teal: "#8bd5ca",
            sky: "#91d7e3",
            blue: "#8aadf4",
            lavender: "#b7bdf8",
            text: "#cad3f5",
            subtext1: "#b8c0e0",
            subtext0: "#a5adcb",
            overlay2: "#939ab7",
            overlay0: "#6e738d",
            surface2: "#5b6078",
            surface1: "#494d64",
            surface0: "#363a4f",
            base: "#24273a",
            mantle: "#1e2030",
        },
        false,
    ),
    catppuccin(
        "catppuccin-frappe",
        Catppuccin {
            rosewater: "#f2d5cf",
            pink: "#f4b8e4",
            mauve: "#ca9ee6",
            red: "#e78284",
            maroon: "#ea999c",
            peach: "#ef9f76",
            yellow: "#e5c890",
            green: "#a6d189",
            teal: "#81c8be",
            sky: "#99d1db",
            blue: "#8caaee",
            lavender: "#babbf1",
            text: "#c6d0f5",
            subtext1: "#b5bfe2",
            subtext0: "#a5adce",
            overlay2: "#949cbb",
            overlay0: "#737994",
            surface2: "#626880",
            surface1: "#51576d",
            surface0: "#414559",
            base: "#303446",
            mantle: "#292c3c",
        },
        false,
    ),
    catppuccin(
        "catppuccin-latte",
        Catppuccin {
            rosewater: "#dc8a78",
            pink: "#ea76cb",
            mauve: "#8839ef",
            red: "#d20f39",
            maroon: "#e64553",
            peach: "#fe640b",
            yellow: "#df8e1d",
            green: "#40a02b",
            teal: "#179299",
            sky: "#04a5e5",
            blue: "#1e66f5",
            lavender: "#7287fd",
            text: "#4c4f69",
            subtext1: "#5c5f77",
            subtext0: "#6c6f85",
            overlay2: "#7c7f93",
            overlay0: "#9ca0b0",
            surface2: "#acb0be",
            surface1: "#bcc0cc",
            surface0: "#ccd0da",
            base: "#eff1f5",
            mantle: "#e6e9ef",
        },
        true,
    ),
    Scheme {
        name: "monokai",
        ui: Ui {
            fg: "#f8f8f2",
            bg: "#272822",
            cursor: "#f8f8f0",
            selection: "#49483e",
            sidebar_bg: "#1e1f1c",
            sidebar_fg: "#e6e6dc",
            sidebar_active: "#3e3d32",
            sidebar_muted: "#75715e",
            accent: "#a6e22e",
            normal: ["#3e3d32", "#f92672", "#a6e22e", "#f4bf75", "#66d9ef", "#ae81ff", "#a1efe4", "#f8f8f2"],
            bright: ["#75715e", "#f92672", "#a6e22e", "#e6db74", "#66d9ef", "#ae81ff", "#a1efe4", "#f9f8f5"],
        },
        syntax: Syntax::Bundled("Monokai Extended"),
    },
    Scheme {
        name: "dracula",
        ui: Ui {
            fg: "#f8f8f2",
            bg: "#282a36",
            cursor: "#f8f8f2",
            selection: "#44475a",
            sidebar_bg: "#21222c",
            sidebar_fg: "#e6e6e6",
            sidebar_active: "#44475a",
            sidebar_muted: "#6272a4",
            accent: "#bd93f9",
            normal: ["#21222c", "#ff5555", "#50fa7b", "#f1fa8c", "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2"],
            bright: ["#6272a4", "#ff6e6e", "#69ff94", "#ffffa5", "#d6acff", "#ff92df", "#a4ffff", "#ffffff"],
        },
        syntax: Syntax::Bundled("Dracula"),
    },
    Scheme {
        name: "nord",
        ui: Ui {
            fg: "#d8dee9",
            bg: "#2e3440",
            cursor: "#d8dee9",
            selection: "#434c5e",
            sidebar_bg: "#272c36",
            sidebar_fg: "#d8dee9",
            sidebar_active: "#3b4252",
            sidebar_muted: "#616e88",
            accent: "#88c0d0",
            normal: ["#3b4252", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#88c0d0", "#e5e9f0"],
            bright: ["#4c566a", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#8fbcbb", "#eceff4"],
        },
        syntax: Syntax::Bundled("Nord"),
    },
    Scheme {
        name: "gruvbox-dark",
        ui: Ui {
            fg: "#ebdbb2",
            bg: "#282828",
            cursor: "#ebdbb2",
            selection: "#504945",
            sidebar_bg: "#1d2021",
            sidebar_fg: "#d5c4a1",
            sidebar_active: "#3c3836",
            sidebar_muted: "#928374",
            accent: "#fe8019",
            normal: ["#282828", "#cc241d", "#98971a", "#d79921", "#458588", "#b16286", "#689d6a", "#a89984"],
            bright: ["#928374", "#fb4934", "#b8bb26", "#fabd2f", "#83a598", "#d3869b", "#8ec07c", "#ebdbb2"],
        },
        syntax: Syntax::Bundled("gruvbox-dark"),
    },
    Scheme {
        name: "tokyo-night",
        ui: Ui {
            fg: "#c0caf5",
            bg: "#1a1b26",
            cursor: "#c0caf5",
            selection: "#283457",
            sidebar_bg: "#16161e",
            sidebar_fg: "#a9b1d6",
            sidebar_active: "#292e42",
            sidebar_muted: "#565f89",
            accent: "#7aa2f7",
            normal: ["#15161e", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#a9b1d6"],
            bright: ["#414868", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#c0caf5"],
        },
        syntax: Syntax::Palette(SyntaxPalette {
            fg: "#c0caf5",
            bg: "#1a1b26",
            comment: "#565f89",
            keyword: "#bb9af7",
            string: "#9ece6a",
            number: "#ff9e64",
            function: "#7aa2f7",
            ty: "#2ac3de",
            operator: "#89ddff",
            parameter: "#e0af68",
            tag: "#f7768e",
            attribute: "#bb9af7",
            special: "#f7768e",
        }),
    },
    Scheme {
        name: "one-dark",
        ui: Ui {
            fg: "#abb2bf",
            bg: "#282c34",
            cursor: "#528bff",
            selection: "#3e4451",
            sidebar_bg: "#21252b",
            sidebar_fg: "#abb2bf",
            sidebar_active: "#2c313a",
            sidebar_muted: "#5c6370",
            accent: "#61afef",
            normal: ["#282c34", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#abb2bf"],
            bright: ["#5c6370", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#ffffff"],
        },
        syntax: Syntax::Bundled("TwoDark"),
    },
    Scheme {
        name: "solarized-dark",
        ui: Ui {
            fg: "#839496",
            bg: "#002b36",
            cursor: "#93a1a1",
            selection: "#073642",
            sidebar_bg: "#00212b",
            sidebar_fg: "#93a1a1",
            sidebar_active: "#073642",
            sidebar_muted: "#586e75",
            accent: "#268bd2",
            normal: ["#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198", "#eee8d5"],
            bright: ["#002b36", "#cb4b16", "#586e75", "#657b83", "#839496", "#6c71c4", "#93a1a1", "#fdf6e3"],
        },
        syntax: Syntax::Bundled("Solarized (dark)"),
    },
    Scheme {
        name: "rose-pine",
        ui: Ui {
            fg: "#e0def4",
            bg: "#191724",
            cursor: "#524f67",
            selection: "#403d52",
            sidebar_bg: "#1f1d2e",
            sidebar_fg: "#e0def4",
            sidebar_active: "#26233a",
            sidebar_muted: "#6e6a86",
            accent: "#ebbcba",
            normal: ["#26233a", "#eb6f92", "#31748f", "#f6c177", "#9ccfd8", "#c4a7e7", "#ebbcba", "#e0def4"],
            bright: ["#6e6a86", "#eb6f92", "#31748f", "#f6c177", "#9ccfd8", "#c4a7e7", "#ebbcba", "#e0def4"],
        },
        syntax: Syntax::Palette(SyntaxPalette {
            fg: "#e0def4",
            bg: "#191724",
            comment: "#6e6a86",
            keyword: "#31748f",
            string: "#f6c177",
            number: "#ebbcba",
            function: "#ebbcba",
            ty: "#9ccfd8",
            operator: "#908caa",
            parameter: "#c4a7e7",
            tag: "#9ccfd8",
            attribute: "#c4a7e7",
            special: "#eb6f92",
        }),
    },
];

/// Scheme names `[colors] scheme` accepts besides "auto".
pub fn names() -> Vec<&'static str> {
    SCHEMES.iter().map(|s| s.name).collect()
}

fn find(name: &str) -> Option<&'static Scheme> {
    SCHEMES.iter().find(|s| s.name == name)
}

/// The colours of scheme `name` (None: no such scheme).
pub fn colors(name: &str) -> Option<ColorsConfig> {
    let u = &find(name)?.ui;
    Some(ColorsConfig {
        scheme: name.to_string(),
        foreground: u.fg.into(),
        background: u.bg.into(),
        cursor: u.cursor.into(),
        selection: u.selection.into(),
        sidebar_background: u.sidebar_bg.into(),
        sidebar_foreground: u.sidebar_fg.into(),
        sidebar_active: u.sidebar_active.into(),
        sidebar_muted: u.sidebar_muted.into(),
        accent: u.accent.into(),
        normal: u.normal.map(String::from),
        bright: u.bright.map(String::from),
    })
}

/// Schemes whose syntax theme is built from their palette: (name, palette).
pub fn built() -> Vec<(&'static str, SyntaxPalette)> {
    SCHEMES
        .iter()
        .filter_map(|s| match s.syntax {
            Syntax::Palette(p) => Some((s.name, p)),
            Syntax::Bundled(_) => None,
        })
        .collect()
}

/// Name of the syntax theme for scheme `name` ("auto" or unknown: the default).
pub fn syntax_theme(name: &str) -> &'static str {
    match find(name) {
        Some(Scheme { syntax: Syntax::Bundled(t), .. }) => t,
        Some(s) => s.name,
        None => "base16-ocean.dark",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_hex() {
        let hex = |s: &str| s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit());
        for n in names() {
            let c = colors(n).unwrap();
            let all = [&c.foreground, &c.background, &c.cursor, &c.selection, &c.sidebar_background]
                .into_iter()
                .chain([&c.sidebar_foreground, &c.sidebar_active, &c.sidebar_muted, &c.accent])
                .chain(c.normal.iter())
                .chain(c.bright.iter());
            for v in all {
                assert!(hex(v), "{n}: {v}");
            }
        }
        for (n, p) in built() {
            for v in [p.fg, p.bg, p.comment, p.keyword, p.string, p.number, p.function, p.ty, p.operator, p.parameter, p.tag, p.attribute, p.special] {
                assert!(hex(v), "{n}: {v}");
            }
        }
        assert_eq!(syntax_theme("monokai"), "Monokai Extended");
        assert_eq!(syntax_theme("catppuccin-mocha"), "catppuccin-mocha");
        assert_eq!(syntax_theme("auto"), "base16-ocean.dark");
    }
}
