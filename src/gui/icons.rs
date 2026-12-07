//! Icons for the sidebar: Nerd Font glyphs when a Nerd Font is installed,
//! plain Unicode symbols otherwise.

/// (glyph, colour as "#rrggbb"; None = use the theme's default for the item).
pub type Icon = (&'static str, Option<&'static str>);

pub struct Icons {
    pub nerd: bool,
}

impl Icons {
    pub fn folder(&self, open: bool) -> &'static str {
        match (self.nerd, open) {
            (true, false) => "\u{f07b}",
            (true, true) => "\u{f07c}",
            (false, false) => "▪",
            (false, true) => "▫",
        }
    }

    pub fn chevron(&self, open: bool) -> &'static str {
        if open { "▾" } else { "▸" }
    }

    pub fn panel_files(&self) -> &'static str {
        if self.nerd { "\u{f0c5}" } else { "▤" }
    }

    pub fn panel_outline(&self) -> &'static str {
        if self.nerd { "\u{f03a}" } else { "≡" }
    }

    pub fn panel_history(&self) -> &'static str {
        if self.nerd { "\u{f1da}" } else { "↺" }
    }

    pub fn panel_git(&self) -> &'static str {
        if self.nerd { "\u{e725}" } else { "⎇" }
    }

    pub fn panel_review(&self) -> &'static str {
        if self.nerd { "\u{f407}" } else { "⇄" }
    }

    pub fn panel_usages(&self) -> &'static str {
        if self.nerd { "\u{eb36}" } else { "↳" }
    }

    pub fn settings(&self) -> &'static str {
        if self.nerd { "\u{f013}" } else { "⚙" }
    }

    /// Show / hide the sidebar (title bar button).
    /// Show / hide the terminal under the open files.
    pub fn terminal(&self) -> &'static str {
        if self.nerd { "\u{f120}" } else { "⊟" }
    }

    pub fn sidebar(&self) -> &'static str {
        if self.nerd { "\u{f0db}" } else { "\u{2261}" }
    }

    pub fn search(&self) -> &'static str {
        if self.nerd { "\u{f002}" } else { "" }
    }

    pub fn new_tab(&self) -> &'static str {
        if self.nerd { "\u{f067}" } else { "+" }
    }

    /// Icon for the foreground process of a tab (like a favicon in Arc).
    pub fn process(&self, name: Option<&str>) -> Icon {
        let n = name.unwrap_or("").trim_start_matches('-').to_lowercase();
        if !self.nerd {
            return (if is_shell(&n) { "›" } else { "◆" }, None);
        }
        match n.as_str() {
            s if is_shell(s) => ("\u{f489}", None),
            "nvim" | "vim" | "vi" => ("\u{e62b}", Some("#57a143")),
            "hx" | "helix" => ("\u{f0e7}", Some("#9a6bf2")),
            "emacs" => ("\u{e632}", Some("#a37acc")),
            "nano" | "micro" => ("\u{f044}", None),
            "ssh" | "mosh" | "mosh-client" => ("\u{f0c2}", Some("#4fc1ff")),
            "node" | "npm" | "pnpm" | "yarn" | "bun" | "deno" => ("\u{e718}", Some("#8cc84b")),
            "python" | "python3" | "ipython" | "uv" | "pip" => ("\u{e73c}", Some("#ffbc03")),
            "cargo" | "rustc" | "rust-analyzer" => ("\u{e7a8}", Some("#dea584")),
            "go" => ("\u{e724}", Some("#00add8")),
            "git" | "lazygit" | "tig" | "gh" => ("\u{e702}", Some("#f14e32")),
            "docker" | "lazydocker" | "docker-compose" => ("\u{e7b0}", Some("#2496ed")),
            "kubectl" | "k9s" => ("\u{e81d}", Some("#326ce5")),
            "htop" | "btop" | "top" | "btm" => ("\u{f0e4}", Some("#e5c07b")),
            "less" | "man" | "bat" | "more" => ("\u{f02d}", None),
            "make" | "just" | "cmake" | "ninja" => ("\u{f0ad}", None),
            "psql" | "mysql" | "sqlite3" | "redis-cli" => ("\u{f1c0}", Some("#dad8d8")),
            "claude" => ("\u{f0e7}", Some("#d97757")),
            _ => ("\u{f120}", None),
        }
    }

    /// Icon for a file, chosen by exact name first, then by extension.
    pub fn file(&self, name: &str) -> Icon {
        if !self.nerd {
            return ("·", None);
        }
        let lower = name.to_lowercase();
        let by_name: Option<Icon> = match lower.as_str() {
            "cargo.toml" | "cargo.lock" => Some(("\u{e7a8}", Some("#dea584"))),
            "dockerfile" | "docker-compose.yml" | "docker-compose.yaml" | "compose.yaml" => {
                Some(("\u{e7b0}", Some("#2496ed")))
            }
            ".gitignore" | ".gitattributes" | ".gitmodules" => Some(("\u{e702}", Some("#f14e32"))),
            "makefile" | "justfile" => Some(("\u{f489}", Some("#6d8086"))),
            "license" | "license.md" | "licence" => Some(("\u{f0219}", Some("#d0bf41"))),
            "readme.md" | "readme" => Some(("\u{f05a}", Some("#42a5f5"))),
            "package.json" | "package-lock.json" => Some(("\u{e71e}", Some("#e8274b"))),
            ".env" | ".envrc" => Some(("\u{f462}", Some("#faf743"))),
            _ => None,
        };
        if let Some(i) = by_name {
            return i;
        }
        let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
        match ext {
            "rs" => ("\u{e7a8}", Some("#dea584")),
            "py" | "pyi" => ("\u{e73c}", Some("#ffbc03")),
            "js" | "mjs" | "cjs" => ("\u{e74e}", Some("#f1e05a")),
            "ts" | "mts" | "cts" => ("\u{e628}", Some("#3178c6")),
            "jsx" | "tsx" => ("\u{e7ba}", Some("#20c2e3")),
            "go" => ("\u{e724}", Some("#00add8")),
            "c" | "h" => ("\u{e61e}", Some("#599eff")),
            "cpp" | "cc" | "cxx" | "hpp" | "hh" => ("\u{e61d}", Some("#f34b7d")),
            "swift" => ("\u{e755}", Some("#f05138")),
            "java" | "jar" => ("\u{e738}", Some("#cc3e44")),
            "kt" | "kts" => ("\u{e634}", Some("#7f52ff")),
            "rb" => ("\u{e739}", Some("#cc342d")),
            "lua" => ("\u{e620}", Some("#51a0cf")),
            "zig" => ("\u{e6a9}", Some("#f69a1b")),
            "php" => ("\u{e73d}", Some("#a074c4")),
            "html" | "htm" => ("\u{e736}", Some("#e44d26")),
            "css" | "scss" | "sass" | "less" => ("\u{e749}", Some("#42a5f5")),
            "vue" => ("\u{e6a0}", Some("#41b883")),
            "svelte" => ("\u{e697}", Some("#ff3e00")),
            "json" | "jsonc" | "json5" => ("\u{e60b}", Some("#cbcb41")),
            "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" | "plist" => ("\u{e615}", Some("#6d8086")),
            "xml" => ("\u{f05c0}", Some("#e37933")),
            "md" | "markdown" | "mdx" => ("\u{e73e}", Some("#dddddd")),
            "txt" | "rst" | "log" => ("\u{f0f6}", None),
            "sh" | "bash" | "zsh" | "fish" => ("\u{f489}", Some("#89e051")),
            "lock" => ("\u{f023}", Some("#bbbbbb")),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "heic" => {
                ("\u{f1c5}", Some("#a074c4"))
            }
            "mp4" | "mov" | "mkv" | "webm" | "avi" => ("\u{f1c8}", Some("#fd971f")),
            "mp3" | "wav" | "flac" | "ogg" | "m4a" => ("\u{f1c7}", Some("#66d9ef")),
            "pdf" => ("\u{f1c1}", Some("#e64a19")),
            "zip" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "7z" | "rar" | "dmg" => {
                ("\u{f1c6}", Some("#eca517"))
            }
            "sql" | "db" | "sqlite" | "sqlite3" => ("\u{f1c0}", Some("#dad8d8")),
            "wgsl" | "glsl" | "metal" | "hlsl" => ("\u{f1b2}", Some("#5586a6")),
            "stl" | "3mf" | "obj" | "step" | "stp" | "gcode" => ("\u{f1b2}", Some("#9aa6b2")),
            "csv" | "tsv" | "xlsx" | "xls" => ("\u{f1c3}", Some("#89e051")),
            "doc" | "docx" => ("\u{f1c2}", Some("#2b579a")),
            "ttf" | "otf" | "woff" | "woff2" => ("\u{f031}", Some("#ececec")),
            _ => ("\u{f016}", None),
        }
    }
}

pub fn is_shell(n: &str) -> bool {
    matches!(n, "zsh" | "bash" | "fish" | "sh" | "dash" | "nu" | "login" | "")
}
