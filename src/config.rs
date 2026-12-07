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
    /// Map of key chord ("cmd+t", "cmd+shift+]") to action name.
    /// Entries here are merged over the default bindings; use "none" to unbind.
    pub keybindings: HashMap<String, String>,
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
}

impl SidebarPanel {
    pub const DEFAULT_ORDER: [SidebarPanel; 6] = [
        SidebarPanel::Files,
        SidebarPanel::Outline,
        SidebarPanel::Usages,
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
    /// Which bottom panel to show: "files", "outline", "history", "git", "review" or "usages".
    pub panel: SidebarPanel,
    /// The panel buttons, in this order (a panel left out has no button; its
    /// shortcut still shows it).
    pub panels: Vec<SidebarPanel>,
    /// Show dotfiles in the file tree.
    pub show_hidden: bool,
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
    /// Syntax theme (syntect built-ins: base16-ocean.dark, base16-eighties.dark,
    /// base16-mocha.dark, Solarized (dark), InspiredGitHub, …).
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
            theme: "base16-ocean.dark".into(),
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
        let path = Self::path();
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)?;
        Self::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
    }

    /// Parse a config file. Colours start from the theme's palette and each
    /// key in `[colors]` replaces one. Values equal to the classic palette
    /// (what older example configs spelled out) count as unset under another
    /// theme, so those configs get the new default look.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let mut cfg: Config = toml::from_str(text)?;
        let doc: toml::Table = toml::from_str(text)?;
        let theme = cfg.window.theme;
        let mut colors = toml::Table::try_from(ColorsConfig::for_theme(theme))?;
        let classic = toml::Table::try_from(ColorsConfig::classic())?;
        if let Some(user) = doc.get("colors").and_then(|v| v.as_table()) {
            for (k, v) in user {
                if theme != ThemeName::Classic && classic.get(k) == Some(v) {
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
width = 30             # in cells
show_files = true      # bottom panel below the tabs
panel = "files"        # "files" (tree of the active tab's cwd) | "history" (its commands) | "git" | "review" (PR review) | "outline" (symbols of the open file) | "usages" (find usages results)
# Panel buttons and their order; leave one out to hide its button.
panels = ["files", "outline", "usages", "history", "git", "review"]
show_hidden = false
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
theme = "base16-ocean.dark"   # also: base16-eighties.dark, base16-mocha.dark, "Solarized (dark)"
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

[colors]               # overrides the theme's colours; uncomment what you want to change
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
