//! Configuration loaded from a TOML dotfile.
//!
//! Lookup order:
//!   1. `$WICTERM_CONFIG`
//!   2. `$XDG_CONFIG_HOME/wicterm/config.toml`
//!   3. `~/.config/wicterm/config.toml`
//!   4. `~/.wicterm.toml`
//!
//! Every field is optional; missing values fall back to the defaults below.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub font: FontConfig,
    pub window: WindowConfig,
    pub sidebar: SidebarConfig,
    pub shell: ShellConfig,
    pub terminal: TerminalConfig,
    pub editor: EditorConfig,
    pub colors: ColorsConfig,
    pub updates: UpdatesConfig,
    pub ai: AiConfig,
    pub icons: IconsConfig,
    pub files: FilesConfig,
    pub run: RunSettings,
    /// Map of key chord ("cmd+t", "cmd+shift+]") to action name.
    /// Entries here are merged over the default bindings; use "none" to unbind.
    pub keybindings: HashMap<String, String>,
}

/// Files hidden from the file tree and ⌘P.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilesConfig {
    /// Glob patterns ("*.pyc", "node_modules", "docs/build"): one without "/"
    /// matches a name at any depth, one with "/" a path from the project root.
    pub exclude: Vec<String>,
}

/// Run / debug configurations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunSettings {
    /// In a wicterm project, detect what can run (FastAPI, Django, scripts,
    /// package.json…); false: only `.wicterm/run.toml` and Current File.
    /// Outside a project nothing is detected.
    pub detect: bool,
}

impl Default for RunSettings {
    fn default() -> Self {
        Self { detect: true }
    }
}

/// Which icons to draw (sidebar, file tree, tabs, title bar…).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum IconSet {
    /// Devicons if a Nerd Font is installed, else Unicode.
    #[default]
    Auto,
    /// Nerd Font: devicons and Font Awesome (language logos, filled).
    Devicons,
    /// Nerd Font: Material Design icons (as the Material Icon Theme).
    Material,
    /// Nerd Font: VS Code's Seti file icons and Codicons (outlined).
    Vscode,
    /// Nerd Font: wicterm's own, Material outline (rounded line icons, files
    /// drawn as a page with a symbol) with Material's language logos.
    Wicterm,
    /// Plain Unicode symbols, no Nerd Font needed.
    Unicode,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IconsConfig {
    pub set: IconSet,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontConfig {
    pub family: String,
    /// Families tried for glyphs the main font lacks. Empty = installed Nerd Fonts.
    pub fallback: Vec<String>,
    pub size: f32,
    /// Multiplier applied to the font size to get the cell height.
    pub line_height: f32,
    /// Per-area overrides of the font above; unset fields inherit it.
    pub terminal: FontOverride,
    pub editor: FontOverride,
    /// Tab list and panel switcher of the sidebar.
    pub sidebar: FontOverride,
    /// Sidebar panels: file tree, command history, git, PR review.
    pub files: FontOverride,
    /// Title bar, command palette, menus, overlays and toasts.
    pub ui: FontOverride,
}

/// Where a font is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontArea {
    Terminal,
    Editor,
    Sidebar,
    Files,
    Ui,
}

impl FontArea {
    pub const ALL: [FontArea; 5] =
        [FontArea::Terminal, FontArea::Editor, FontArea::Sidebar, FontArea::Files, FontArea::Ui];
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f32>,
}

impl FontConfig {
    fn area(&self, area: FontArea) -> &FontOverride {
        match area {
            FontArea::Terminal => &self.terminal,
            FontArea::Editor => &self.editor,
            FontArea::Sidebar => &self.sidebar,
            FontArea::Files => &self.files,
            FontArea::Ui => &self.ui,
        }
    }

    /// (family, size in points, line height) for `area`, falling back to `[font]`.
    pub fn resolve(&self, area: FontArea) -> (String, f32, f32) {
        let o = self.area(area);
        (
            o.family.clone().filter(|f| !f.trim().is_empty()).unwrap_or_else(|| self.family.clone()),
            o.size.filter(|s| *s > 0.0).unwrap_or(self.size),
            o.line_height.filter(|l| *l > 0.0).unwrap_or(self.line_height),
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowConfig {
    pub width: u32,
    pub height: u32,
    /// Padding around the terminal grid, in logical pixels.
    pub padding: f32,
    /// Treat Option as Alt/Meta (sends ESC-prefixed sequences).
    pub option_as_alt: bool,
    /// Dock icon: "<mountain>-<style>", mountains mulhacen, teide, aneto,
    /// cervino; styles alba, noche, minimo (`wicterm icon` lists them).
    pub icon: String,
    /// Look of the window: "wicterm" (graphite, file tabs in the title bar) or
    /// "classic" (blue-grey, file tabs above the editor). `[colors]` overrides the
    /// theme's colours one by one.
    pub theme: ThemeName,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeName {
    #[default]
    Wicterm,
    Classic,
}

impl ThemeName {
    /// Open files as pill tabs in the title bar (else above the editor).
    pub fn titlebar_tabs(self) -> bool {
        self == ThemeName::Wicterm
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidebarPosition {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SidebarPanel {
    Files,
    History,
    Git,
    /// Pull request review: branch / PR diffs with AI explanations.
    Review,
    /// Functions, types and variables of the open file.
    Outline,
    /// Where the symbol last searched for is used (find usages).
    Usages,
    /// The Python debugger: frames, variables and watches.
    Debug,
}

impl SidebarPanel {
    pub const DEFAULT_ORDER: [SidebarPanel; 7] = [
        SidebarPanel::Files,
        SidebarPanel::Outline,
        SidebarPanel::Usages,
        SidebarPanel::Debug,
        SidebarPanel::History,
        SidebarPanel::Git,
        SidebarPanel::Review,
    ];
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarConfig {
    pub visible: bool,
    pub position: SidebarPosition,
    /// Width in terminal cells.
    pub width: u16,
    /// Show the bottom panel (file tree or command history) below the tab list.
    pub show_files: bool,
    /// Which bottom panel to show: "files", "outline", "history", "git", "review", "usages" or "debug".
    pub panel: SidebarPanel,
    /// The panel buttons, in this order (a panel left out has no button; its
    /// shortcut still shows it).
    pub panels: Vec<SidebarPanel>,
    /// Show dotfiles in the file tree.
    pub show_hidden: bool,
    /// Size of the file and folder icons in the file tree, relative to its font.
    pub file_icon_scale: f32,
    /// Size of the panel buttons' icons (files, outline, git…), relative to the sidebar font.
    pub panel_icon_scale: f32,
    /// Fraction of the sidebar height given to the tab list when the file tree is shown.
    pub tabs_fraction: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    /// Program to run. Defaults to `$SHELL`, then `/bin/zsh`.
    pub program: Option<String>,
    pub args: Vec<String>,
    /// Extra environment variables for new shells.
    pub env: HashMap<String, String>,
    /// Inject shell integration (command blocks + history) into zsh/bash/fish.
    pub integration: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalConfig {
    pub scrollback: usize,
    /// Lines scrolled per mouse wheel notch.
    pub scroll_multiplier: f32,
    /// Vertical space around the separator between commands, in lines (0 = none).
    pub block_spacing: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorConfig {
    pub tab_width: usize,
    /// Fraction of the height the editor takes when files are open (rest: terminal).
    pub split: f32,
    /// Syntax theme: "auto" (the colour scheme's) or a theme by name
    /// (base16-ocean.dark, Monokai Extended, Dracula, Nord, Solarized (dark)…).
    pub theme: String,
    /// Use language servers (LSP) for completion and diagnostics.
    pub lsp: bool,
    /// Per-language server command, e.g. python = ["pylsp"]; [] disables that language.
    pub servers: HashMap<String, Vec<String>>,
    /// Suggest words from open files when no language server answers.
    pub word_completion: bool,
    /// Each session has its own open files (false: every session shows the same ones).
    pub files_per_session: bool,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            tab_width: 4,
            split: 0.6,
            theme: "auto".into(),
            lsp: true,
            servers: HashMap::new(),
            word_completion: true,
            files_per_session: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorsConfig {
    /// Colour scheme the colours start from ("auto": the window theme's).
    pub scheme: String,
    pub foreground: String,
    pub background: String,
    pub cursor: String,
    pub selection: String,
    pub sidebar_background: String,
    pub sidebar_foreground: String,
    pub sidebar_active: String,
    pub sidebar_muted: String,
    pub accent: String,
    pub normal: [String; 8],
    pub bright: [String; 8],
}

/// New versions from GitHub releases.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdatesConfig {
    /// Look for new versions at startup and every few hours.
    pub check: bool,
    /// Smallest kind of release to be told about: "patch" (every release),
    /// "minor" (minor and major) or "major" (major only).
    pub notify: crate::update::Level,
    /// GitHub repository the releases come from.
    pub repo: String,
}

/// The AI that explains changes in the PR review.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    /// "auto" (the first installed of claude, codex, gemini, opencode), one of
    /// those, or "none" to turn explanations off.
    pub agent: String,
    /// A custom command instead (run with `sh -c`): it gets the prompt on
    /// stdin and answers on stdout, e.g. "ollama run llama3.2".
    pub command: String,
    /// Language of the explanations; "auto" follows macOS's.
    pub language: String,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self { agent: "auto".into(), command: String::new(), language: "auto".into() }
    }
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self { check: true, notify: crate::update::Level::Patch, repo: "emilioag/wicterm".into() }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font: FontConfig::default(),
            window: WindowConfig::default(),
            sidebar: SidebarConfig::default(),
            shell: ShellConfig::default(),
            terminal: TerminalConfig::default(),
            editor: EditorConfig::default(),
            colors: ColorsConfig::default(),
            updates: UpdatesConfig::default(),
            ai: AiConfig::default(),
            icons: IconsConfig::default(),
            files: FilesConfig::default(),
            run: RunSettings::default(),
            keybindings: HashMap::new(),
        }
    }
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            family: "Menlo".into(),
            fallback: Vec::new(),
            size: 14.0,
            line_height: 1.25,
            terminal: FontOverride::default(),
            editor: FontOverride::default(),
            sidebar: FontOverride::default(),
            files: FontOverride::default(),
            ui: FontOverride::default(),
        }
    }
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            width: 1200,
            height: 760,
            padding: 6.0,
            option_as_alt: true,
            icon: crate::icon::DEFAULT.into(),
            theme: ThemeName::default(),
        }
    }
}

impl Default for SidebarConfig {
    fn default() -> Self {
        Self {
            visible: true,
            position: SidebarPosition::Left,
            width: 30,
            show_files: true,
            panel: SidebarPanel::Files,
            panels: SidebarPanel::DEFAULT_ORDER.to_vec(),
            show_hidden: false,
            file_icon_scale: 1.6,
            panel_icon_scale: 1.6,
            tabs_fraction: 0.4,
        }
    }
}

impl Default for ShellConfig {
    fn default() -> Self {
        // Login shell, like Terminal.app, so PATH is right when launched from Finder.
        Self { program: None, args: vec!["-l".into()], env: HashMap::new(), integration: true }
    }
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self { scrollback: 10_000, scroll_multiplier: 3.0, block_spacing: 0.8 }
    }
}

impl Default for ColorsConfig {
    fn default() -> Self {
        Self::for_theme(ThemeName::default())
    }
}

impl ColorsConfig {
    pub fn for_theme(theme: ThemeName) -> Self {
        match theme {
            ThemeName::Wicterm => Self::graphite(),
            ThemeName::Classic => Self::classic(),
        }
    }

    /// Neutral greys with near-white highlights (the "wicterm" theme).
    fn graphite() -> Self {
        let s = |v: &[&str; 8]| v.map(String::from);
        Self {
            scheme: "auto".into(),
            foreground: "#e4e4e7".into(),
            background: "#111112".into(),
            cursor: "#e4e4e7".into(),
            selection: "#3a3a40".into(),
            sidebar_background: "#18181a".into(),
            sidebar_foreground: "#d4d4d8".into(),
            sidebar_active: "#2a2a2e".into(),
            sidebar_muted: "#77777f".into(),
            accent: "#e4e4e7".into(),
            normal: s(&["#2a2a2e", "#ef6f6c", "#8fd18b", "#e8c46a", "#7ab0f5", "#c792ea", "#6fd0c8", "#d4d4d8"]),
            bright: s(&["#5a5a63", "#ff8b88", "#a8e6a3", "#f5d68a", "#9cc6ff", "#dcaeff", "#8fe3db", "#fafafa"]),
        }
    }

    /// The original blue-grey palette (the "classic" theme).
    fn classic() -> Self {
        let s = |v: &[&str; 8]| v.map(String::from);
        Self {
            scheme: "auto".into(),
            foreground: "#d4d7e0".into(),
            background: "#16181d".into(),
            cursor: "#f2c66d".into(),
            selection: "#3a4256".into(),
            sidebar_background: "#1c1f26".into(),
            sidebar_foreground: "#c3c8d4".into(),
            sidebar_active: "#2c3240".into(),
            sidebar_muted: "#6b7385".into(),
            accent: "#7aa2f7".into(),
            normal: s(&["#2a2e38", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#c8ccd4"]),
            bright: s(&["#5c6370", "#ff7a85", "#b5e890", "#ffd68a", "#82c4ff", "#de9bf0", "#7fd4df", "#ffffff"]),
        }
    }
}

impl Config {
    /// The editor's syntax theme: [editor] theme, or the colour scheme's when
    /// it is "auto" (or still the old default while a scheme is chosen).
    pub fn syntax_theme(&self) -> String {
        let scheme = self.colors.scheme.as_str();
        match self.editor.theme.as_str() {
            "auto" => crate::schemes::syntax_theme(scheme).to_string(),
            "base16-ocean.dark" if scheme != "auto" => crate::schemes::syntax_theme(scheme).to_string(),
            t => t.to_string(),
        }
    }

    pub fn path() -> PathBuf {
        if let Ok(p) = std::env::var("WICTERM_CONFIG") {
            return PathBuf::from(p);
        }
        let mut candidates = Vec::new();
        if let Ok(x) = std::env::var("XDG_CONFIG_HOME") {
            candidates.push(PathBuf::from(x).join("wicterm/config.toml"));
        }
        if let Some(home) = dirs::home_dir() {
            candidates.push(home.join(".config/wicterm/config.toml"));
            candidates.push(home.join(".wicterm.toml"));
        }
        candidates
            .iter()
            .find(|p| p.exists())
            .cloned()
            .or_else(|| candidates.into_iter().nth(0))
            .unwrap_or_else(|| PathBuf::from("wicterm.toml"))
    }

    /// Load the config, logging (but tolerating) parse errors.
    pub fn load() -> Self {
        match Self::try_load() {
            Ok(c) => c,
            Err(e) => {
                log::error!("config: {e:#}; using defaults");
                Self::default()
            }
        }
    }

    pub fn try_load() -> anyhow::Result<Self> {
        Self::try_load_for(None)
    }

    /// The global config with the settings of `project` (its
    /// `.wicterm/settings.toml`) over it, like VS Code's workspace settings.
    pub fn try_load_for(project: Option<&std::path::Path>) -> anyhow::Result<Self> {
        let path = Self::path();
        let text = if path.exists() { std::fs::read_to_string(&path)? } else { String::new() };
        let Some(ppath) = project.map(project_settings).filter(|p| p.exists()) else {
            return Self::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()));
        };
        let global: toml::Table = toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        let ptext = std::fs::read_to_string(&ppath)?;
        let local: toml::Table = toml::from_str(&ptext).map_err(|e| anyhow::anyhow!("{}: {e}", ppath.display()))?;
        let merged = merge_settings(global, local);
        Self::parse(&toml::to_string(&merged)?).map_err(|e| anyhow::anyhow!("{}: {e}", ppath.display()))
    }

    /// Parse a config file. Colours start from the theme's palette and each
    /// key in `[colors]` replaces one. Values equal to the classic palette
    /// (what older example configs spelled out) count as unset under another
    /// theme, so those configs get the new default look.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let mut cfg: Config = toml::from_str(text)?;
        let doc: toml::Table = toml::from_str(text)?;
        let theme = cfg.window.theme;
        let user = doc.get("colors").and_then(|v| v.as_table());
        let scheme = user.and_then(|u| u.get("scheme")).and_then(|v| v.as_str()).unwrap_or("auto");
        let base = match scheme {
            "auto" => ColorsConfig::for_theme(theme),
            s => crate::schemes::colors(s).ok_or_else(|| {
                anyhow::anyhow!("unknown colour scheme \"{s}\" (auto, {})", crate::schemes::names().join(", "))
            })?,
        };
        let mut colors = toml::Table::try_from(base)?;
        let classic = toml::Table::try_from(ColorsConfig::classic())?;
        if let Some(user) = user {
            for (k, v) in user {
                // Classic values copied from an old example do not pin the old
                // look (nor hide a scheme chosen later).
                if classic.get(k) == Some(v) && (scheme != "auto" || theme != ThemeName::Classic) {
                    continue;
                }
                colors.insert(k.clone(), v.clone());
            }
        }
        cfg.colors = colors.try_into()?;
        Ok(cfg)
    }

    pub fn shell_program(&self) -> String {
        self.shell
            .program
            .clone()
            .or_else(|| std::env::var("SHELL").ok())
            .unwrap_or_else(|| "/bin/zsh".into())
    }

    /// Default bindings merged with user overrides.
    pub fn bindings(&self) -> HashMap<String, String> {
        let mut map: HashMap<String, String> = [
            ("cmd+t", "new_tab"),
            ("cmd+w", "close_tab"),
            ("cmd+j", "toggle_editor_focus"),
            ("cmd+p", "open_file"),
            ("cmd+shift+p", "command_palette"),
            ("cmd+n", "new_file"),
            ("cmd+s", "save_file"),
            ("cmd+shift+s", "save_as"),
            ("cmd+f", "find"),
            ("cmd+alt+f", "replace"),
            ("cmd+g", "find_next"),
            ("cmd+shift+g", "find_prev"),
            ("f12", "goto_definition"),
            ("shift+f12", "find_usages"),
            ("alt+f7", "find_usages"),
            ("f4", "next_usage"),
            ("shift+f4", "prev_usage"),
            ("ctrl+-", "go_back"),
            ("cmd+shift+]", "next_tab"),
            ("cmd+shift+[", "prev_tab"),
            ("ctrl+tab", "next_tab"),
            ("ctrl+shift+tab", "prev_tab"),
            ("cmd+b", "toggle_sidebar"),
            ("cmd+y", "toggle_history"),
            ("cmd+alt+g", "toggle_git"),
            ("cmd+alt+r", "toggle_review"),
            ("cmd+alt+o", "toggle_outline"),
            ("cmd+alt+t", "toggle_terminal"),
            ("cmd+shift+r", "run"),
            ("cmd+f2", "run_stop"),
            ("shift+f9", "debug"),
            ("f9", "debug_resume"),
            ("f8", "debug_step_over"),
            ("f7", "debug_step_into"),
            ("shift+f8", "debug_step_out"),
            ("cmd+f8", "toggle_breakpoint"),
            ("cmd+alt+d", "toggle_debug"),
            ("ctrl+alt+r", "run_menu"),
            ("cmd+r", "history"),
            ("cmd+up", "prev_command"),
            ("cmd+down", "next_command"),
            ("cmd+shift+c", "copy_last_output"),
            ("cmd+e", "toggle_files"),
            ("cmd+shift+e", "toggle_sidebar_position"),
            ("cmd+o", "sessions"),
            ("cmd+shift+n", "new_session"),
            ("cmd+d", "detach"),
            ("cmd+c", "copy"),
            ("cmd+v", "paste"),
            ("cmd+k", "clear_scrollback"),
            ("cmd+=", "font_bigger"),
            ("cmd+-", "font_smaller"),
            ("cmd+0", "font_reset"),
            ("cmd+,", "open_config"),
            ("cmd+q", "quit"),
            ("cmd+h", "hide"),
            ("cmd+alt+h", "hide_others"),
            ("cmd+m", "minimize"),
            ("shift+pageup", "scroll_page_up"),
            ("shift+pagedown", "scroll_page_down"),
        ]
        .into_iter()
        .map(|(k, v)| (normalize_chord(k), v.to_string()))
        .collect();
        for i in 1..=9 {
            map.insert(format!("cmd+{i}"), format!("select_tab_{i}"));
        }
        for (k, v) in &self.keybindings {
            let k = normalize_chord(k);
            if v == "none" {
                map.remove(&k);
            } else {
                map.insert(k, v.clone());
            }
        }
        map
    }
}

/// Normalise a chord string so modifiers appear in a canonical order.
pub fn normalize_chord(s: &str) -> String {
    let lower = s.to_lowercase();
    let parts: Vec<&str> = lower.split('+').collect();
    // Handle chords whose key is "+" itself, e.g. "cmd++".
    let (mods, key) = if lower.ends_with("++") {
        (&parts[..parts.len() - 2], "+".to_string())
    } else {
        (&parts[..parts.len() - 1], parts[parts.len() - 1].to_string())
    };
    let has = |m: &[&str]| mods.iter().any(|x| m.contains(x));
    let mut out = String::new();
    if has(&["ctrl", "control"]) {
        out.push_str("ctrl+");
    }
    if has(&["alt", "opt", "option"]) {
        out.push_str("alt+");
    }
    if has(&["shift"]) {
        out.push_str("shift+");
    }
    if has(&["cmd", "super", "command", "meta"]) {
        out.push_str("cmd+");
    }
    out.push_str(&key);
    out
}

/// A project's settings file.
pub fn project_settings(root: &std::path::Path) -> PathBuf {
    root.join(".wicterm/settings.toml")
}

/// `local` over `global`, table by table; other values (arrays too) are
/// replaced, except `files.exclude`, which adds to the global list.
pub fn merge_settings(mut global: toml::Table, local: toml::Table) -> toml::Table {
    fn deep(dst: &mut toml::Table, src: toml::Table) {
        for (k, v) in src {
            match (dst.get_mut(&k), v) {
                (Some(toml::Value::Table(d)), toml::Value::Table(s)) => deep(d, s),
                (_, v) => {
                    dst.insert(k, v);
                }
            }
        }
    }
    let global_exclude = global.get("files").and_then(|f| f.get("exclude")).and_then(|e| e.as_array()).cloned();
    deep(&mut global, local);
    if let (Some(mut all), Some(files)) = (global_exclude, global.get_mut("files").and_then(|f| f.as_table_mut())) {
        if let Some(toml::Value::Array(mine)) = files.get("exclude") {
            for v in mine {
                if !all.contains(v) {
                    all.push(v.clone());
                }
            }
        }
        files.insert("exclude".into(), toml::Value::Array(all));
    }
    global
}

/// Parse "#rrggbb" (or "rrggbb") to linear-ish float RGBA in sRGB space.
pub fn parse_color(s: &str) -> [f32; 4] {
    let h = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(h, 16).unwrap_or(0xff00ff);
    let (r, g, b) = if h.len() == 3 {
        let r = (v >> 8) & 0xf;
        let g = (v >> 4) & 0xf;
        let b = v & 0xf;
        (r * 17, g * 17, b * 17)
    } else {
        ((v >> 16) & 0xff, (v >> 8) & 0xff, v & 0xff)
    };
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}

/// A setting the config file accepts, for completion in the editor.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownKey {
    /// "sidebar", "font.terminal"…
    pub section: String,
    pub key: String,
    /// Default value as written in TOML.
    pub value: String,
    /// What it does (the example's comment), may be empty.
    pub doc: String,
    /// Values it takes, as written in TOML (`"auto"`, `true`…), if known.
    pub values: Vec<String>,
}

/// A config section and what it is for.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownSection {
    pub name: String,
    pub doc: String,
}

fn is_key(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// "[a.b]  # doc" → ("a.b", "doc").
fn section_header(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix('[')?;
    if rest.starts_with('[') {
        return None;
    }
    let (name, after) = rest.split_once(']')?;
    let name = name.trim();
    if !name.split('.').all(is_key) {
        return None;
    }
    let doc = after.trim().strip_prefix('#').map(|d| d.trim().to_string()).unwrap_or_default();
    Some((name.to_string(), doc))
}

/// Split `value  # comment` at the first `#` outside quotes.
fn split_comment(s: &str) -> (&str, &str) {
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '#') => return (s[..i].trim(), s[i + 1..].trim()),
            _ => {}
        }
    }
    (s.trim(), "")
}

/// Values a setting takes: true/false for a boolean; for a string, the
/// default and the quoted words of its comment (`"left" | "right"`).
fn values_of(value: &str, doc: &str) -> Vec<String> {
    if value == "true" || value == "false" {
        return vec!["true".into(), "false".into()];
    }
    // A number, an array…: its default.
    if !value.starts_with('"') {
        return if value.is_empty() { Vec::new() } else { vec![value.to_string()] };
    }
    let mut out = vec![value.to_string()];
    // Odd pieces of a split at quotes are the quoted words.
    for q in doc.split('"').skip(1).step_by(2).filter(|q| !q.is_empty()) {
        let v = format!("\"{q}\"");
        if !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

fn toml_value(v: &toml::Value) -> String {
    match v {
        // Defaults are f32: print them as such (1.6, not 1.600000023841858).
        toml::Value::Float(f) => {
            let s = format!("{}", *f as f32);
            if s.contains('.') || s.contains('e') { s } else { format!("{s}.0") }
        }
        toml::Value::Array(a) => format!("[{}]", a.iter().map(toml_value).collect::<Vec<_>>().join(", ")),
        other => other.to_string(),
    }
}

/// Every section and setting of the config file: those of the commented
/// example (with its comments as docs, commented-out ones included), then
/// any other field the defaults have. Key bindings are free-form: not listed.
pub fn known_settings() -> (Vec<KnownSection>, Vec<KnownKey>) {
    let mut sections: Vec<KnownSection> = Vec::new();
    let mut keys: Vec<KnownKey> = Vec::new();
    let mut section = String::new();
    let mut doc_above: Vec<String> = Vec::new();
    for raw in EXAMPLE.lines() {
        let line = raw.trim();
        let commented = line.strip_prefix('#').map(str::trim);
        let body = commented.unwrap_or(line);
        if let Some((name, doc)) = section_header(body) {
            section = name.clone();
            if !sections.iter().any(|s| s.name == name) {
                sections.push(KnownSection { name, doc });
            }
            doc_above.clear();
            continue;
        }
        if let Some((k, v)) = body.split_once('=')
            && is_key(k.trim())
            && !section.is_empty()
            && section != "keybindings"
        {
            let (value, comment) = split_comment(v);
            let doc = if comment.is_empty() { doc_above.join(" ") } else { comment.to_string() };
            let key = k.trim().to_string();
            if !keys.iter().any(|x| x.section == section && x.key == key) {
                let values = values_of(value, &doc);
                keys.push(KnownKey { section: section.clone(), key, value: value.to_string(), doc, values });
            }
            doc_above.clear();
            continue;
        }
        match commented {
            Some(c) if !c.is_empty() => doc_above.push(c.to_string()),
            _ => doc_above.clear(),
        }
    }
    // Fields the example does not mention.
    fn walk(t: &toml::Table, path: &str, sections: &mut Vec<KnownSection>, keys: &mut Vec<KnownKey>) {
        for (k, v) in t {
            if path.is_empty() && k == "keybindings" {
                continue;
            }
            let full = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
            match v {
                toml::Value::Table(sub) => {
                    if !sections.iter().any(|s| s.name == full) {
                        sections.push(KnownSection { name: full.clone(), doc: String::new() });
                    }
                    walk(sub, &full, sections, keys);
                }
                _ if path.is_empty() => {}
                _ => {
                    if !keys.iter().any(|x| x.section == path && &x.key == k) {
                        let value = toml_value(v);
                        let values = values_of(&value, "");
                        keys.push(KnownKey { section: path.to_string(), key: k.clone(), value, doc: String::new(), values });
                    }
                }
            }
        }
    }
    if let Ok(t) = toml::Table::try_from(Config::default()) {
        walk(&t, "", &mut sections, &mut keys);
    }
    (sections, keys)
}

/// The commented example written by `wicterm config --init`.
pub const EXAMPLE: &str = r##"# wicterm configuration
# Location: ~/.config/wicterm/config.toml (or $WICTERM_CONFIG)
# Changes are picked up live by the GUI; shell settings apply to new tabs.

[font]
family = "Menlo"
# Fonts tried for missing glyphs (powerline, icons). Empty = any installed Nerd Font.
fallback = []
size = 14.0
line_height = 1.25
# Each area can use its own font: set any of family, size, line_height and the
# rest comes from [font] above. ⌘+ / ⌘- zoom every area by the same step.
# [font.terminal]
# family = "JetBrains Mono"
# size = 13.0
# [font.editor]        # open files, find bar, completion, PR diff view
# size = 13.0
# [font.sidebar]       # tab list and the panel switcher
# size = 13.0
# [font.files]         # sidebar panels: file tree, history, git, review
# family = "Menlo"
# size = 12.0
# line_height = 1.4
# [font.ui]            # title bar, command palette, menus, overlays

[window]
width = 1200
height = 760
padding = 6.0
option_as_alt = true
# Dock icon: "<mountain>-<style>". Mountains: mulhacen, teide, aneto, cervino.
# Styles: alba (dawn colours), noche (night, green terminal ridge), minimo
# (plain silhouette). See them with `wicterm icon`.
icon = "mulhacen-minimo"
theme = "wicterm"      # "wicterm" (graphite, open files as tabs in the title bar) | "classic"

[sidebar]
visible = true
position = "left"      # "left" | "right"
width = 30             # in cells; drag the sidebar edge to resize (double-click it: back to this)
show_files = true      # bottom panel below the tabs
panel = "files"        # "files" (tree of the active tab's cwd) | "history" (its commands) | "git" | "review" (PR review) | "outline" (symbols of the open file) | "usages" (find usages results) | "debug" (debugger)
# Panel buttons and their order; leave one out to hide its button.
panels = ["files", "outline", "usages", "debug", "history", "git", "review"]
show_hidden = false
file_icon_scale = 1.6  # size of the file tree icons, relative to its font
panel_icon_scale = 1.6 # size of the panel buttons' icons, relative to the sidebar font
tabs_fraction = 0.4

[shell]
# program = "/bin/zsh"
args = ["-l"]
# env = { EDITOR = "nvim" }
# Command blocks and history need shell integration (zsh, bash, fish).
integration = true

[terminal]
scrollback = 10000
scroll_multiplier = 3.0
block_spacing = 0.8    # space around the line between commands, in lines (0 = none)

[editor]               # files opened from the sidebar, in tabs above the terminal
tab_width = 4
split = 0.6            # editor height fraction (drag the divider to change it)
theme = "auto"         # "auto" (follows [colors] scheme) or a syntax theme: "base16-ocean.dark", "Monokai Extended", "Dracula", "Nord", "gruvbox-dark", "TwoDark", "Solarized (dark)"…
lsp = true             # completion + diagnostics from language servers on your PATH
word_completion = true # fall back to words from open files
files_per_session = true # each session has its own open files (false: shared by all)
# [editor.servers]     # override the server per language ([] = disable)
# python = ["pylsp"]
# rust = ["rust-analyzer"]

[updates]              # new versions from GitHub releases (⇧⌘P › Update, or `wicterm update`)
check = true           # look at startup and every 6 hours
notify = "patch"       # smallest release to be told about: "patch" (all), "minor", "major"
repo = "emilioag/wicterm"

[ai]                   # explains changes in the PR review (the "Explain" button)
agent = "auto"         # "auto" (first found: claude, codex, gemini, opencode), one of them, or "none"
command = ""           # or your own command: prompt on stdin, answer on stdout ("ollama run llama3.2")
language = "auto"      # language of the explanations ("auto" = the system's)

[icons]                # one set everywhere: file tree, tabs, panels, title bar
set = "auto"           # "auto" (devicons with a Nerd Font, else unicode) | "wicterm" (rounded line icons) | "devicons" | "material" | "vscode" | "unicode"

[files]                # what the file tree and ⌘P leave out (a project's .wicterm/settings.toml adds its own)
exclude = []           # glob patterns: "*.pyc", "__pycache__", "node_modules", "docs/build" (with "/": from the project root)

[run]                  # run / debug configurations (title bar), in wicterm projects (folders with .wicterm/)
detect = true          # detect what can run (FastAPI, Flask, Django, scripts, package.json…); false: only .wicterm/run.toml

[colors]               # overrides the theme's colours; uncomment what you want to change
scheme = "auto"        # "auto" (the window theme's) | "catppuccin-mocha" | "catppuccin-macchiato" | "catppuccin-frappe" | "catppuccin-latte" | "monokai" | "dracula" | "nord" | "gruvbox-dark" | "tokyo-night" | "one-dark" | "solarized-dark" | "rose-pine"
# foreground = "#e4e4e7"
# background = "#111112"
# cursor = "#e4e4e7"
# selection = "#3a3a40"
# sidebar_background = "#18181a"
# sidebar_foreground = "#d4d4d8"
# sidebar_active = "#2a2a2e"
# sidebar_muted = "#77777f"
# accent = "#e4e4e7"
# normal = ["#2a2a2e", "#ef6f6c", "#8fd18b", "#e8c46a", "#7ab0f5", "#c792ea", "#6fd0c8", "#d4d4d8"]
# bright = ["#5a5a63", "#ff8b88", "#a8e6a3", "#f5d68a", "#9cc6ff", "#dcaeff", "#8fe3db", "#fafafa"]

# Actions: new_tab close_tab next_tab prev_tab select_tab_N toggle_sidebar
# toggle_files toggle_history history prev_command next_command copy_last_output
# toggle_sidebar_position sessions new_session detach copy paste
# clear_scrollback font_bigger font_smaller font_reset open_config quit
# scroll_page_up scroll_page_down toggle_editor_focus open_file command_palette check_updates update_app close_file
# next_file prev_file new_file save_file save_as find replace find_next
# find_prev goto_definition go_back hide hide_others minimize none
[keybindings]
# "cmd+t" = "new_tab"
# "cmd+shift+b" = "toggle_sidebar_position"
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_and_color_overrides() {
        let c = Config::parse("").unwrap();
        assert_eq!(c.window.theme, ThemeName::Wicterm);
        assert_eq!(c.colors.background, "#111112");
        let c = Config::parse("[window]\ntheme = \"classic\"\n").unwrap();
        assert_eq!(c.colors.background, "#16181d");
        // A single override keeps the rest of the theme.
        let c = Config::parse("[colors]\naccent = \"#ff0000\"\n").unwrap();
        assert_eq!((c.colors.accent.as_str(), c.colors.background.as_str()), ("#ff0000", "#111112"));
        // Classic values copied from an old example config do not pin the old look...
        let c = Config::parse("[colors]\nbackground = \"#16181d\"\nforeground = \"#abcdef\"\n").unwrap();
        assert_eq!((c.colors.background.as_str(), c.colors.foreground.as_str()), ("#111112", "#abcdef"));
        // ...and the example itself parses to the default look.
        let c = Config::parse(EXAMPLE).unwrap();
        assert_eq!(c.colors.background, "#111112");
    }

    #[test]
    fn project_settings_over_global() {
        let g: toml::Table = toml::from_str("[editor]\ntab_width = 4\nlsp = true\n[files]\nexclude = [\"*.pyc\"]\n").unwrap();
        let l: toml::Table = toml::from_str("[editor]\ntab_width = 2\n[files]\nexclude = [\".wicterm\", \"*.pyc\"]\n[run]\ndetect = false\n").unwrap();
        let c = Config::parse(&toml::to_string(&merge_settings(g, l)).unwrap()).unwrap();
        assert_eq!(c.editor.tab_width, 2);
        assert!(c.editor.lsp);
        assert_eq!(c.files.exclude, ["*.pyc", ".wicterm"]);
        assert!(!c.run.detect);
    }

    #[test]
    fn known_settings_by_section() {
        let (sections, keys) = known_settings();
        let get = |sec: &str, k: &str| keys.iter().find(|x| x.section == sec && x.key == k).cloned();
        let f = get("sidebar", "file_icon_scale").unwrap();
        assert_eq!(f.value, "1.6");
        assert!(f.doc.contains("file tree icons"), "{f:?}");
        assert!(get("editor", "file_icon_scale").is_none());
        // Commented-out ones in the example, and fields it does not mention.
        assert!(get("font.terminal", "family").is_some());
        assert!(get("shell", "program").is_some());
        assert!(get("sidebar", "panels").is_some());
        assert!(keys.iter().all(|k| k.section != "keybindings" && !k.value.contains("00000")));
        assert!(sections.iter().any(|s| s.name == "font.files"));
        let set = get("icons", "set").unwrap();
        assert_eq!(set.values, ["\"auto\"", "\"wicterm\"", "\"devicons\"", "\"material\"", "\"vscode\"", "\"unicode\""]);
        assert_eq!(get("sidebar", "visible").unwrap().values, ["true", "false"]);
        assert_eq!(get("sidebar", "position").unwrap().values, ["\"left\"", "\"right\""]);
        assert!(get("sidebar", "panel").unwrap().values.contains(&"\"usages\"".to_string()));
        assert_eq!(get("sidebar", "width").unwrap().values, ["30"]);
        assert!(sections.iter().any(|s| s.name == "editor" && s.doc.contains("files opened")));
    }

    #[test]
    fn colour_schemes() {
        let c = Config::parse("[colors]\nscheme = \"catppuccin-mocha\"\n").unwrap();
        assert_eq!((c.colors.background.as_str(), c.colors.accent.as_str()), ("#1e1e2e", "#cba6f7"));
        assert_eq!(c.syntax_theme(), "catppuccin-mocha");
        // A colour set by hand still wins over the scheme.
        let c = Config::parse("[colors]\nscheme = \"dracula\"\naccent = \"#ff0000\"\n").unwrap();
        assert_eq!((c.colors.background.as_str(), c.colors.accent.as_str()), ("#282a36", "#ff0000"));
        assert_eq!(c.syntax_theme(), "Dracula");
        // The old default editor theme follows the scheme; another one is kept.
        let c = Config::parse("[editor]\ntheme = \"base16-ocean.dark\"\n[colors]\nscheme = \"nord\"\n").unwrap();
        assert_eq!(c.syntax_theme(), "Nord");
        let c = Config::parse("[editor]\ntheme = \"zenburn\"\n[colors]\nscheme = \"nord\"\n").unwrap();
        assert_eq!(c.syntax_theme(), "zenburn");
        assert_eq!(Config::parse("").unwrap().syntax_theme(), "base16-ocean.dark");
        assert!(Config::parse("[colors]\nscheme = \"nope\"\n").is_err());
        // An old config with the classic colours written out still gets the scheme.
        let c = Config::parse("[window]\ntheme = \"classic\"\n[colors]\nscheme = \"monokai\"\nbackground = \"#16181d\"\n").unwrap();
        assert_eq!(c.colors.background, "#272822");
    }

    #[test]
    fn font_areas_inherit_the_base_font() {
        let c = Config::parse(
            "[font]\nfamily = \"Menlo\"\nsize = 14.0\n[font.files]\nsize = 12.0\n\
             [font.terminal]\nfamily = \"Monaco\"\nline_height = 1.4\n",
        )
        .unwrap();
        assert_eq!(c.font.resolve(FontArea::Files), ("Menlo".into(), 12.0, 1.25));
        assert_eq!(c.font.resolve(FontArea::Terminal), ("Monaco".into(), 14.0, 1.4));
        assert_eq!(c.font.resolve(FontArea::Sidebar), ("Menlo".into(), 14.0, 1.25));
        // The commented example parses with no overrides.
        assert_eq!(Config::parse(EXAMPLE).unwrap().font, FontConfig::default());
    }

    #[test]
    fn default_bindings_are_normalized() {
        let b = Config::default().bindings();
        assert_eq!(b.get("shift+cmd+c").map(String::as_str), Some("copy_last_output"));
        assert_eq!(b.get("shift+cmd+]").map(String::as_str), Some("next_tab"));
        assert_eq!(b.get("cmd+up").map(String::as_str), Some("prev_command"));
        assert_eq!(normalize_chord("Cmd+Shift+T"), "shift+cmd+t");
    }
}
