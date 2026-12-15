//! Icons for the sidebar, tabs and title bar, in the set chosen with
//! `[icons] set`: Nerd Font glyphs (devicons, Material Design, VS Code's
//! Seti + Codicons, or wicterm's own: Material outline, rounded line icons
//! with Material's language logos) when a Nerd Font is installed, plain
//! Unicode otherwise.
//! Every place asks for icons here, so one set is used everywhere.

use crate::config::IconSet;

/// (glyph, colour as "#rrggbb"; None = use the theme's default for the item).
pub type Icon = (&'static str, Option<&'static str>);

/// The set in use (`auto` resolved).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Set {
    Devicons,
    Material,
    Vscode,
    Wicterm,
    Unicode,
    Nativo,
    /// The "nativo" icons, sketched by hand.
    Boceto,
}

/// Glyph of each icon in the Nerd Font sets: [devicons, material, vscode, wicterm].
/// Code points checked against the Nerd Font's glyph names (in the comments).
const TABLE: &[(&str, [&str; 4])] = &[
    ("rust", ["\u{e7a8}", "\u{f1617}", "\u{e68b}", "\u{f1617}"]), // md-language_rust, seti-rust, md-language_rust
    ("python", ["\u{e73c}", "\u{f0320}", "\u{e606}", "\u{f0320}"]), // md-language_python, seti-python, md-language_python
    ("javascript", ["\u{e74e}", "\u{f031e}", "\u{e60c}", "\u{f031e}"]), // md-language_javascript, seti-javascript, md-language_javascript
    ("typescript", ["\u{e628}", "\u{f06e6}", "\u{e628}", "\u{f06e6}"]), // md-language_typescript, seti-typescript, md-language_typescript
    ("react", ["\u{e7ba}", "\u{f0708}", "\u{e625}", "\u{f0708}"]), // md-react, seti-react, md-react
    ("go", ["\u{e724}", "\u{f07d3}", "\u{e627}", "\u{f07d3}"]), // md-language_go, seti-go, md-language_go
    ("c", ["\u{e61e}", "\u{f0671}", "\u{e649}", "\u{f0671}"]), // md-language_c, seti-c, md-language_c
    ("cpp", ["\u{e61d}", "\u{f0672}", "\u{e646}", "\u{f0672}"]), // md-language_cpp, seti-cpp, md-language_cpp
    ("swift", ["\u{e755}", "\u{f06e5}", "\u{e699}", "\u{f06e5}"]), // md-language_swift, seti-swift, md-language_swift
    ("java", ["\u{e738}", "\u{f0b37}", "\u{e66d}", "\u{f0b37}"]), // md-language_java, seti-java, md-language_java
    ("kotlin", ["\u{e634}", "\u{f1219}", "\u{e634}", "\u{f1219}"]), // md-language_kotlin, seti-kotlin, md-language_kotlin
    ("ruby", ["\u{e739}", "\u{f0d2d}", "\u{e605}", "\u{f0d2d}"]), // md-language_ruby, seti-ruby, md-language_ruby
    ("lua", ["\u{e620}", "\u{f08b1}", "\u{e620}", "\u{f08b1}"]), // md-language_lua, seti-lua, md-language_lua
    ("zig", ["\u{e6a9}", "\u{f0169}", "\u{e6a9}", "\u{f0c36}"]), // md-code_braces, seti-zig, md-alpha_z_box_outline
    ("php", ["\u{e73d}", "\u{f031f}", "\u{e608}", "\u{f031f}"]), // md-language_php, seti-php, md-language_php
    ("html", ["\u{e736}", "\u{f031d}", "\u{e60e}", "\u{f031d}"]), // md-language_html5, seti-html, md-language_html5
    ("css", ["\u{e749}", "\u{f031c}", "\u{e614}", "\u{f031c}"]), // md-language_css3, seti-css, md-language_css3
    ("vue", ["\u{e6a0}", "\u{f0844}", "\u{e6a0}", "\u{f0844}"]), // md-vuejs, seti-vue, md-vuejs
    ("svelte", ["\u{e697}", "\u{f0b1a}", "\u{e697}", "\u{f0c21}"]), // md-alpha_s_box, seti-svelte, md-alpha_s_box_outline
    ("json", ["\u{e60b}", "\u{f0626}", "\u{eb0f}", "\u{f0626}"]), // md-code_json, cod-json, md-code_json
    ("config", ["\u{e615}", "\u{f0493}", "\u{e615}", "\u{f107c}"]), // md-cog, seti-config, md-file_cog_outline
    ("xml", ["\u{f05c0}", "\u{f05c0}", "\u{e619}", "\u{f102b}"]), // md-xml, seti-xml, md-file_code_outline
    ("markdown", ["\u{e73e}", "\u{f0354}", "\u{eb1d}", "\u{f0f5b}"]), // md-language_markdown, cod-markdown, md-language_markdown_outline
    ("text", ["\u{f0f6}", "\u{f09ee}", "\u{e64e}", "\u{f09ee}"]), // md-file_document_outline, seti-text, md-file_document_outline
    ("shell", ["\u{f489}", "\u{f018d}", "\u{e691}", "\u{f07b7}"]), // md-console, seti-shell, md-console_line
    ("lock", ["\u{f023}", "\u{f033e}", "\u{e672}", "\u{f1030}"]), // md-lock, seti-lock, md-file_lock_outline
    ("image", ["\u{f1c5}", "\u{f021f}", "\u{e60d}", "\u{f0eb0}"]), // md-file_image, seti-image, md-file_image_outline
    ("video", ["\u{f1c8}", "\u{f022b}", "\u{e69f}", "\u{f0e2c}"]), // md-file_video, seti-video, md-file_video_outline
    ("audio", ["\u{f1c7}", "\u{f0223}", "\u{e638}", "\u{f0e2a}"]), // md-file_music, seti-audio, md-file_music_outline
    ("pdf", ["\u{f1c1}", "\u{f0226}", "\u{e67d}", "\u{f09ee}"]), // md-file_pdf_box, seti-pdf, md-file_document_outline
    ("archive", ["\u{f1c6}", "\u{f05c4}", "\u{e6aa}", "\u{f0ffa}"]), // md-zip_box, seti-zip, md-zip_box_outline
    ("database", ["\u{f1c0}", "\u{f01bc}", "\u{e64d}", "\u{f1632}"]), // md-database, seti-db, md-database_outline
    ("shader", ["\u{f1b2}", "\u{f0832}", "\u{eb5c}", "\u{f0e0c}"]), // md-shape_outline, cod-symbol_color, md-palette_outline
    ("model", ["\u{f1b2}", "\u{f01a7}", "\u{eb29}", "\u{f01a7}"]), // md-cube_outline, cod-package, md-cube_outline
    ("table", ["\u{f1c3}", "\u{f021b}", "\u{e6a6}", "\u{f0c7f}"]), // md-file_excel, seti-xls, md-file_table_outline
    ("word", ["\u{f1c2}", "\u{f022c}", "\u{e6a5}", "\u{f103e}"]), // md-file_word, seti-word, md-file_word_outline
    ("font", ["\u{f031}", "\u{f06d6}", "\u{e659}", "\u{f06d6}"]), // md-format_font, seti-font, md-format_font
    ("docker", ["\u{e7b0}", "\u{f0868}", "\u{e650}", "\u{f0868}"]), // md-docker, seti-docker, md-docker
    ("git", ["\u{e702}", "\u{f02a2}", "\u{e65d}", "\u{f062c}"]), // md-git, seti-git_ignore, md-source_branch
    ("makefile", ["\u{f489}", "\u{f05b7}", "\u{e673}", "\u{f1323}"]), // md-wrench, seti-makefile, md-hammer_wrench
    ("license", ["\u{f0219}", "\u{f0fc3}", "\u{eb12}", "\u{f05d1}"]), // md-license, cod-law, md-scale_balance
    ("readme", ["\u{f05a}", "\u{f02fc}", "\u{e66a}", "\u{f02fd}"]), // md-information, seti-info, md-information_outline
    ("npm", ["\u{e71e}", "\u{f06f7}", "\u{e616}", "\u{f06f7}"]), // md-npm, seti-npm_ignored, md-npm
    ("env", ["\u{f462}", "\u{f0306}", "\u{eb11}", "\u{f1185}"]), // md-key, cod-key, md-file_key_outline
    ("file", ["\u{f016}", "\u{f0224}", "\u{ea7b}", "\u{f0224}"]), // md-file_outline, cod-file, md-file_outline
    ("proc_shell", ["\u{f489}", "\u{f018d}", "\u{ea85}", "\u{f07b7}"]), // md-console, cod-terminal, md-console_line
    ("proc_vim", ["\u{e62b}", "\u{f03eb}", "\u{ea73}", "\u{f0cb6}"]), // md-pencil, cod-edit, md-pencil_outline
    ("proc_helix", ["\u{f0e7}", "\u{f0684}", "\u{ea73}", "\u{f0cb6}"]), // md-dna, cod-edit, md-pencil_outline
    ("proc_emacs", ["\u{e632}", "\u{f03eb}", "\u{ea73}", "\u{f0cb6}"]), // md-pencil, cod-edit, md-pencil_outline
    ("proc_editor", ["\u{f044}", "\u{f03eb}", "\u{ea73}", "\u{f0cb6}"]), // md-pencil, cod-edit, md-pencil_outline
    ("proc_ssh", ["\u{f0c2}", "\u{f048d}", "\u{eb3a}", "\u{f048d}"]), // md-server_network, cod-remote, md-server_network
    ("proc_node", ["\u{e718}", "\u{f0399}", "\u{e60c}", "\u{f0399}"]), // md-nodejs, seti-javascript, md-nodejs
    ("proc_python", ["\u{e73c}", "\u{f0320}", "\u{e606}", "\u{f0320}"]), // md-language_python, seti-python, md-language_python
    ("proc_rust", ["\u{e7a8}", "\u{f1617}", "\u{e68b}", "\u{f1617}"]), // md-language_rust, seti-rust, md-language_rust
    ("proc_go", ["\u{e724}", "\u{f07d3}", "\u{e627}", "\u{f07d3}"]), // md-language_go, seti-go, md-language_go
    ("proc_git", ["\u{e702}", "\u{f02a2}", "\u{ea68}", "\u{f062c}"]), // md-git, cod-source_control, md-source_branch
    ("proc_docker", ["\u{e7b0}", "\u{f0868}", "\u{e650}", "\u{f0868}"]), // md-docker, seti-docker, md-docker
    ("proc_kube", ["\u{e81d}", "\u{f10fe}", "\u{ebaa}", "\u{f10fe}"]), // md-kubernetes, cod-cloud, md-kubernetes
    ("proc_monitor", ["\u{f0e4}", "\u{f029a}", "\u{eb31}", "\u{f029a}"]), // md-gauge, cod-pulse, md-gauge
    ("proc_pager", ["\u{f02d}", "\u{f14f7}", "\u{eaa4}", "\u{f0b63}"]), // md-book_open_variant, cod-book, md-book_open_outline
    ("proc_build", ["\u{f0ad}", "\u{f08ea}", "\u{eb6d}", "\u{f08ea}"]), // md-hammer, cod-tools, md-hammer
    ("proc_database", ["\u{f1c0}", "\u{f01bc}", "\u{e64d}", "\u{f1632}"]), // md-database, seti-db, md-database_outline
    ("proc_claude", ["\u{f0e7}", "\u{f0ae2}", "\u{ec10}", "\u{f0ae3}"]), // md-star_four_points, cod-sparkle, md-star_four_points_outline
    ("proc_other", ["\u{f120}", "\u{f018d}", "\u{ea85}", "\u{f07b7}"]), // md-console, cod-terminal, md-console_line
    ("folder", ["\u{f07b}", "\u{f024b}", "\u{ea83}", "\u{f0256}"]), // md-folder, cod-folder, md-folder_outline
    ("folder_open", ["\u{f07c}", "\u{f0770}", "\u{eaf7}", "\u{f0dcf}"]), // md-folder_open, cod-folder_opened, md-folder_open_outline
    ("panel_files", ["\u{f0c5}", "\u{f0222}", "\u{eaf0}", "\u{f1032}"]), // md-file_multiple, cod-files, md-file_multiple_outline
    ("panel_outline", ["\u{f03a}", "\u{f0279}", "\u{eb86}", "\u{f0279}"]), // md-format_list_bulleted, cod-list_tree, md-format_list_bulleted
    ("panel_history", ["\u{f00b}", "\u{f082e}", "\u{ebaf}", "\u{f0e9f}"]), // fa-th_list, md-notebook, cod-notebook, md-notebook_outline
    ("panel_git", ["\u{e725}", "\u{f062c}", "\u{ea68}", "\u{f062c}"]), // md-source_branch, cod-source_control, md-source_branch
    ("panel_review", ["\u{f407}", "\u{f04c2}", "\u{ea64}", "\u{f04c2}"]), // md-source_pull, cod-git_pull_request, md-source_pull
    ("panel_usages", ["\u{eb36}", "\u{f01a4}", "\u{eb36}", "\u{f01a3}"]), // md-crosshairs_gps, cod-references, md-crosshairs
    ("panel_debug", ["\u{f188}", "\u{f00e4}", "\u{ead8}", "\u{f0a2f}"]), // fa-bug, md-bug, cod-debug, md-bug_outline
    ("panel_make", ["\u{f489}", "\u{f05b7}", "\u{e673}", "\u{f1323}"]), // as "makefile"
    ("settings", ["\u{f013}", "\u{f0493}", "\u{eb51}", "\u{f08bb}"]), // md-cog, cod-settings_gear, md-cog_outline
    ("terminal", ["\u{f120}", "\u{f018d}", "\u{ea85}", "\u{f07b7}"]), // md-console, cod-terminal, md-console_line
    ("sidebar", ["\u{f0db}", "\u{f10aa}", "\u{ebf3}", "\u{f10aa}"]), // md-dock_left, cod-layout_sidebar_left, md-dock_left
    ("search", ["\u{f002}", "\u{f0349}", "\u{ea6d}", "\u{f0349}"]), // md-magnify, cod-search, md-magnify
    ("new_tab", ["\u{f067}", "\u{f0415}", "\u{ea60}", "\u{f0415}"]), // md-plus, cod-add, md-plus
    ("stop", ["\u{f04d}", "\u{f04db}", "\u{ead7}", "\u{f0667}"]), // md-stop, cod-debug_stop, md-stop_circle_outline
    ("play", ["\u{f04b}", "\u{f040a}", "\u{eb2c}", "\u{f040d}"]), // md-play, cod-play, md-play_circle_outline
    ("rerun", ["\u{f01e}", "\u{f0450}", "\u{eb37}", "\u{f0450}"]), // md-refresh, cod-refresh, md-refresh
];

#[derive(Clone, Copy)]
pub struct Icons {
    pub set: Set,
}

impl Icons {
    /// The set to draw with: `want`, or Unicode when no Nerd Font can draw it.
    /// `nativo_theme`: `auto` means the drawn "nativo" icons.
    pub fn new(want: IconSet, nerd_font: bool, nativo_theme: bool) -> Self {
        let set = match want {
            IconSet::Nativo => Set::Nativo,
            IconSet::Boceto => Set::Boceto,
            IconSet::Auto if nativo_theme => Set::Nativo,
            _ if !nerd_font => Set::Unicode,
            IconSet::Auto | IconSet::Devicons => Set::Devicons,
            IconSet::Material => Set::Material,
            IconSet::Vscode => Set::Vscode,
            IconSet::Wicterm => Set::Wicterm,
            IconSet::Unicode => Set::Unicode,
        };
        Icons { set }
    }

    /// Whether icons are Nerd Font glyphs (~1.5 cells wide) rather than Unicode.
    pub fn nerd(&self) -> bool {
        self.set != Set::Unicode
    }

    /// Whether the icons are drawn by wicterm ("nativo" or "boceto") rather
    /// than taken from a font.
    pub fn drawn(&self) -> bool {
        matches!(self.set, Set::Nativo | Set::Boceto)
    }

    /// The character of drawn icon `name` (`nicons`), plain or sketched.
    fn draw(&self, name: &str) -> Option<&'static str> {
        match self.set {
            Set::Nativo => super::nicons::glyph(name),
            Set::Boceto => super::nicons::sketch_glyph(name),
            _ => None,
        }
    }

    /// Icon `key` in this set; `plain` in the Unicode one.
    fn g(&self, key: &str, plain: &'static str) -> &'static str {
        let col = match self.set {
            Set::Nativo | Set::Boceto => return self.draw(nativo_name(key)).unwrap_or(plain),
            Set::Devicons => 0,
            Set::Material => 1,
            Set::Vscode => 2,
            Set::Wicterm => 3,
            Set::Unicode => return plain,
        };
        TABLE.iter().find(|(k, _)| *k == key).map(|(_, v)| v[col]).unwrap_or(plain)
    }

    pub fn folder(&self, open: bool) -> &'static str {
        if open { self.g("folder_open", "▫") } else { self.g("folder", "▪") }
    }

    pub fn chevron(&self, open: bool) -> &'static str {
        if open { "▾" } else { "▸" }
    }

    pub fn panel_files(&self) -> &'static str {
        self.g("panel_files", "▤")
    }

    pub fn panel_outline(&self) -> &'static str {
        self.g("panel_outline", "≡")
    }

    pub fn panel_history(&self) -> &'static str {
        self.g("panel_history", "▦")
    }

    pub fn panel_git(&self) -> &'static str {
        self.g("panel_git", "⎇")
    }

    pub fn panel_review(&self) -> &'static str {
        self.g("panel_review", "⇄")
    }

    pub fn panel_usages(&self) -> &'static str {
        self.g("panel_usages", "↳")
    }

    pub fn panel_debug(&self) -> &'static str {
        self.g("panel_debug", "✱")
    }

    pub fn panel_make(&self) -> &'static str {
        self.g("panel_make", "⚒")
    }

    pub fn settings(&self) -> &'static str {
        self.g("settings", "⚙")
    }

    /// Show / hide the terminal under the open files.
    pub fn terminal(&self) -> &'static str {
        self.g("terminal", "⊟")
    }

    /// The Docker view (title bar button).
    pub fn docker(&self) -> &'static str {
        self.g("docker", "◫")
    }

    /// The database view (title bar button).
    pub fn database(&self) -> &'static str {
        self.g("proc_database", "⛁")
    }

    /// Show / hide the sidebar (title bar button).
    pub fn sidebar(&self) -> &'static str {
        self.g("sidebar", "\u{2261}")
    }

    pub fn search(&self) -> &'static str {
        self.g("search", "")
    }

    pub fn new_tab(&self) -> &'static str {
        self.g("new_tab", "+")
    }

    /// Run bar: stop, run, and run again while running.
    pub fn stop(&self) -> &'static str {
        self.g("stop", "■")
    }

    pub fn play(&self) -> &'static str {
        self.g("play", "▶")
    }

    pub fn rerun(&self) -> &'static str {
        self.g("rerun", "↻")
    }

    /// Icon for the foreground process of a tab (like a favicon in Arc).
    pub fn process(&self, name: Option<&str>) -> Icon {
        let n = name.unwrap_or("").trim_start_matches('-').to_lowercase();
        if !self.nerd() {
            return (if is_shell(&n) { "›" } else { "◆" }, None);
        }
        if self.drawn() {
            // Monochrome line icons: the tab's colour, not the program's.
            let key = match n.as_str() {
                s if is_shell(s) => "proc_shell",
                "nvim" | "vim" | "vi" | "hx" | "helix" | "emacs" | "nano" | "micro" => "proc_editor",
                "ssh" | "mosh" | "mosh-client" => "proc_ssh",
                "node" | "npm" | "pnpm" | "yarn" | "bun" | "deno" | "python" | "python3" | "ipython" | "uv" | "pip" => "proc_python",
                "cargo" | "rustc" | "rust-analyzer" | "go" | "make" | "just" | "cmake" | "ninja" => "proc_build",
                "git" | "lazygit" | "tig" | "gh" => "proc_git",
                "docker" | "lazydocker" | "docker-compose" => "proc_docker",
                "kubectl" | "k9s" => "proc_kube",
                "htop" | "btop" | "top" | "btm" => "proc_monitor",
                "less" | "man" | "bat" | "more" => "proc_pager",
                "psql" | "mysql" | "sqlite3" | "redis-cli" => "proc_database",
                "claude" => "proc_claude",
                s if super::watch::is_version_name(s) => "proc_claude",
                _ => "proc_other",
            };
            return (self.g(key, "◆"), None);
        }
        let (key, color) = match n.as_str() {
            s if is_shell(s) => ("proc_shell", None),
            "nvim" | "vim" | "vi" => ("proc_vim", Some("#57a143")),
            "hx" | "helix" => ("proc_helix", Some("#9a6bf2")),
            "emacs" => ("proc_emacs", Some("#a37acc")),
            "nano" | "micro" => ("proc_editor", None),
            "ssh" | "mosh" | "mosh-client" => ("proc_ssh", Some("#4fc1ff")),
            "node" | "npm" | "pnpm" | "yarn" | "bun" | "deno" => ("proc_node", Some("#8cc84b")),
            "python" | "python3" | "ipython" | "uv" | "pip" => ("proc_python", Some("#ffbc03")),
            "cargo" | "rustc" | "rust-analyzer" => ("proc_rust", Some("#dea584")),
            "go" => ("proc_go", Some("#00add8")),
            "git" | "lazygit" | "tig" | "gh" => ("proc_git", Some("#f14e32")),
            "docker" | "lazydocker" | "docker-compose" => ("proc_docker", Some("#2496ed")),
            "kubectl" | "k9s" => ("proc_kube", Some("#326ce5")),
            "htop" | "btop" | "top" | "btm" => ("proc_monitor", Some("#e5c07b")),
            "less" | "man" | "bat" | "more" => ("proc_pager", None),
            "make" | "just" | "cmake" | "ninja" => ("proc_build", None),
            "psql" | "mysql" | "sqlite3" | "redis-cli" => ("proc_database", Some("#dad8d8")),
            "claude" => ("proc_claude", Some("#d97757")),
            s if super::watch::is_version_name(s) => ("proc_claude", Some("#d97757")),
            _ => ("proc_other", None),
        };
        (self.g(key, "◆"), color)
    }

    /// Icon for a file, chosen by exact name first, then by extension.
    pub fn file(&self, name: &str) -> Icon {
        if !self.nerd() {
            return ("·", None);
        }
        let (key, color) = file_kind(name);
        if self.drawn() {
            // A badge: it carries its own colour.
            let badge = self.draw(&format!("f_{key}")).or_else(|| self.draw("f_file"));
            return (badge.unwrap_or("·"), None);
        }
        (self.g(key, "·"), color)
    }

    /// The badge of a database object (relkind: r table, v view, m
    /// materialized view, p partitioned, f foreign); None outside "nativo".
    pub fn db_object(&self, kind: char) -> Option<&'static str> {
        if !self.drawn() {
            return None;
        }
        self.draw(match kind {
            'v' => "db_view",
            'm' => "db_matview",
            'p' => "db_partition",
            'f' => "db_foreign",
            _ => "db_table",
        })
    }

    /// The "nativo" icon of a button by its label, and the label to show
    /// after it (the leading symbol the label had for the other sets goes).
    pub fn for_label<'a>(&self, label: &'a str) -> Option<(&'static str, &'a str)> {
        if !self.drawn() {
            return None;
        }
        // A leading symbol replaced by the icon.
        const LEAD: &[(&str, &str)] = &[
            ("◂ ", "back"), ("› New query", "new_query"), ("› Console", "terminal"), ("↻", "refresh"), ("✕ ", "trash"),
            ("✕", "close"), ("+ Row", "add_row"), ("+ Key", "plus"), ("+ Add", "plus"), ("+ New", "plus"), ("▶", "play"),
            ("■", "stop"), ("❚❚", "pause"), ("≡ ", "logs"), ("›_ ", "terminal"), ("↗ ", "external"), ("▲ ", "up"),
            ("▼ ", "down"), ("⤓ ", "download"), ("✎ ", "editor"),
        ];
        if label == "‹" || label == "›" {
            return self.draw(if label == "‹" { "back" } else { "next" }).map(|g| (g, ""));
        }
        for (lead, name) in LEAD {
            if label.starts_with(lead) {
                let sym = lead.split(' ').next().unwrap_or(lead);
                let rest = label[sym.len()..].trim_start();
                return self.draw(name).map(|g| (g, rest));
            }
        }
        // A word: the icon goes before it.
        const WORD: &[(&str, &str)] = &[
            ("Delete", "trash"), ("Discard", "undo"), ("Commit", "check"), ("Apply", "check"), ("Copy", "copy"),
            ("Terminal", "terminal"), ("Rename", "editor"), ("TTL", "history"), ("Prune", "trash"), ("Kill", "close"),
            ("Force Remove", "trash"), ("Containers", "container"), ("Images", "layers"), ("Volumes", "volume"),
            ("Networks", "network"), ("Edit connection", "editor"), ("Retry", "refresh"),
        ];
        WORD.iter().find(|(w, _)| label.starts_with(w)).and_then(|(_, name)| self.draw(name)).map(|g| (g, label))
    }

    /// A drawn "nativo" icon by name (`nicons`), sketched in "boceto"; None
    /// in the other sets.
    pub fn nativo(&self, name: &str) -> Option<&'static str> {
        self.draw(name)
    }
}

/// The drawn icon standing for a key of `TABLE` in the "nativo" set.
fn nativo_name(key: &str) -> &'static str {
    match key {
        "folder" => "folder",
        "folder_open" => "folder_open",
        "panel_files" => "files",
        "panel_outline" => "outline",
        "panel_history" => "history",
        "panel_git" => "branch",
        "panel_review" => "review",
        "panel_usages" => "usages",
        "panel_debug" => "debug",
        "panel_make" => "play",
        "settings" => "settings",
        "terminal" => "terminal",
        "sidebar" => "sidebar",
        "search" => "search",
        "new_tab" => "plus",
        "stop" => "stop",
        "play" => "play",
        "rerun" => "refresh",
        "docker" | "proc_docker" => "container",
        "proc_database" => "database",
        "proc_shell" | "proc_other" => "shell",
        "proc_editor" | "proc_vim" | "proc_helix" | "proc_emacs" => "editor",
        "proc_ssh" => "remote",
        "proc_python" | "proc_node" => "repl",
        "proc_build" | "proc_rust" | "proc_go" => "play",
        "proc_git" => "branch",
        "proc_kube" => "network",
        "proc_monitor" => "gauge",
        "proc_pager" => "logs",
        "proc_claude" => "agent",
        _ => "more",
    }
}

/// What a file is (an icon of the table) and its colour.
fn file_kind(name: &str) -> (&'static str, Option<&'static str>) {
    let lower = name.to_lowercase();
    let by_name = match lower.as_str() {
        "cargo.toml" | "cargo.lock" => Some(("rust", Some("#dea584"))),
        "dockerfile" | "docker-compose.yml" | "docker-compose.yaml" | "compose.yaml" => Some(("docker", Some("#2496ed"))),
        ".gitignore" | ".gitattributes" | ".gitmodules" => Some(("git", Some("#f14e32"))),
        "makefile" | "justfile" => Some(("makefile", Some("#6d8086"))),
        "license" | "license.md" | "licence" => Some(("license", Some("#d0bf41"))),
        "readme.md" | "readme" => Some(("readme", Some("#42a5f5"))),
        "package.json" | "package-lock.json" => Some(("npm", Some("#e8274b"))),
        ".env" | ".envrc" => Some(("env", Some("#faf743"))),
        _ => None,
    };
    if let Some(k) = by_name {
        return k;
    }
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "rs" => ("rust", Some("#dea584")),
        "py" | "pyi" => ("python", Some("#ffbc03")),
        "js" | "mjs" | "cjs" => ("javascript", Some("#f1e05a")),
        "ts" | "mts" | "cts" => ("typescript", Some("#3178c6")),
        "jsx" | "tsx" => ("react", Some("#20c2e3")),
        "go" => ("go", Some("#00add8")),
        "c" | "h" => ("c", Some("#599eff")),
        "cpp" | "cc" | "cxx" | "hpp" | "hh" => ("cpp", Some("#f34b7d")),
        "swift" => ("swift", Some("#f05138")),
        "java" | "jar" => ("java", Some("#cc3e44")),
        "kt" | "kts" => ("kotlin", Some("#7f52ff")),
        "rb" => ("ruby", Some("#cc342d")),
        "lua" => ("lua", Some("#51a0cf")),
        "zig" => ("zig", Some("#f69a1b")),
        "php" => ("php", Some("#a074c4")),
        "html" | "htm" => ("html", Some("#e44d26")),
        "css" | "scss" | "sass" | "less" => ("css", Some("#42a5f5")),
        "vue" => ("vue", Some("#41b883")),
        "svelte" => ("svelte", Some("#ff3e00")),
        "json" | "jsonc" | "json5" => ("json", Some("#cbcb41")),
        "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" | "plist" => ("config", Some("#6d8086")),
        "xml" => ("xml", Some("#e37933")),
        "md" | "markdown" | "mdx" => ("markdown", Some("#dddddd")),
        "txt" | "rst" | "log" => ("text", None),
        "sh" | "bash" | "zsh" | "fish" => ("shell", Some("#89e051")),
        "lock" => ("lock", Some("#bbbbbb")),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "heic" => ("image", Some("#a074c4")),
        "mp4" | "mov" | "mkv" | "webm" | "avi" => ("video", Some("#fd971f")),
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => ("audio", Some("#66d9ef")),
        "pdf" => ("pdf", Some("#e64a19")),
        "zip" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "7z" | "rar" | "dmg" => ("archive", Some("#eca517")),
        "sql" | "db" | "sqlite" | "sqlite3" => ("database", Some("#dad8d8")),
        "wgsl" | "glsl" | "metal" | "hlsl" => ("shader", Some("#5586a6")),
        "stl" | "3mf" | "obj" | "step" | "stp" | "gcode" => ("model", Some("#9aa6b2")),
        "csv" | "tsv" | "xlsx" | "xls" => ("table", Some("#89e051")),
        "doc" | "docx" => ("word", Some("#2b579a")),
        "ttf" | "otf" | "woff" | "woff2" => ("font", Some("#ececec")),
        _ => ("file", None),
    }
}

/// Keys of `TABLE` that are only file kinds (no interface icon), and only
/// interface icons (no file kind), for the "nativo" test.
#[cfg(test)]
const TABLE_FILE_ONLY: &[&str] = &[
    "rust", "python", "javascript", "typescript", "react", "go", "c", "cpp", "swift", "java", "kotlin", "ruby", "lua", "zig", "php",
    "html", "css", "vue", "svelte", "json", "config", "xml", "markdown", "text", "shell", "lock", "image", "video", "audio", "pdf",
    "archive", "database", "shader", "model", "table", "word", "font", "git", "makefile", "license", "readme", "npm", "env", "file",
];
#[cfg(test)]
const TABLE_UI_ONLY: &[&str] = &["folder", "folder_open", "settings", "terminal", "sidebar", "search", "new_tab", "stop", "play", "rerun"];

pub fn is_shell(n: &str) -> bool {
    matches!(n, "zsh" | "bash" | "fish" | "sh" | "dash" | "nu" | "login" | "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_asked_for_is_in_the_table() {
        let keys: Vec<&str> = TABLE.iter().map(|(k, _)| *k).collect();
        let mut seen = std::collections::HashSet::new();
        assert!(keys.iter().all(|k| seen.insert(*k)), "duplicate keys");
        for name in ["a.rs", "b.py", "Dockerfile", "x.unknown", "LICENSE", "c.stl", "d.toml", ".env"] {
            assert!(keys.contains(&file_kind(name).0), "{name}");
        }
        let src = include_str!("icons.rs");
        for k in src.split("self.g(\"").skip(1).filter_map(|s| s.split('"').next()) {
            assert!(keys.contains(&k), "{k} not in TABLE");
        }
        for k in src.split("=> (\"proc_").skip(1).filter_map(|s| s.split('"').next()) {
            assert!(keys.contains(&format!("proc_{k}").as_str()), "proc_{k} not in TABLE");
        }
    }

    #[test]
    fn nativo_draws_every_icon() {
        for (key, _) in TABLE {
            if !TABLE_FILE_ONLY.contains(key) {
                assert!(nativo_name(key) != "more" && super::super::nicons::glyph(nativo_name(key)).is_some(), "{key}");
            }
        }
        for (key, _) in TABLE.iter().filter(|(k, _)| !k.starts_with("proc_") && !k.starts_with("panel_")) {
            if TABLE_UI_ONLY.contains(key) {
                continue;
            }
            assert!(super::super::nicons::glyph(&format!("f_{key}")).is_some(), "f_{key}");
        }
        let ic = Icons::new(IconSet::Auto, false, true);
        assert!(ic.nerd() && ic.db_object('v').is_some());
        assert_ne!(ic.file("a.rs").0, ic.file("b.py").0);
        assert!(Icons::new(IconSet::Auto, true, false).db_object('r').is_none());
        let sk = Icons::new(IconSet::Boceto, false, false);
        assert!(sk.drawn() && sk.db_object('v').is_some());
        assert_ne!(sk.file("a.rs").0, ic.file("a.rs").0);
        assert_ne!(sk.panel_git(), ic.panel_git());
        let c = sk.file("a.rs").0.chars().next().unwrap();
        assert!(matches!(super::super::nicons::spec(c), Some((s, true)) if s.name == "f_rust"));
    }

    #[test]
    fn sets_differ_and_fall_back_without_a_nerd_font() {
        let file = |set, nerd| Icons::new(set, nerd, false).file("main.py").0;
        assert_eq!(file(IconSet::Auto, true), "\u{e73c}");
        assert_ne!(file(IconSet::Material, true), file(IconSet::Vscode, true));
        assert_ne!(Icons::new(IconSet::Wicterm, true, false).folder(false), Icons::new(IconSet::Vscode, true, false).folder(false));
        assert_eq!(file(IconSet::Material, false), "·");
        assert_eq!(Icons::new(IconSet::Unicode, true, false).panel_git(), "⎇");
        assert!(!Icons::new(IconSet::Vscode, false, false).nerd());
    }
}
