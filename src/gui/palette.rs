//! Command palette (⇧⌘P), VS Code style. It shares the quick-open box with
//! ⌘P: a query starting with `>` lists commands, anything else lists files.
//! "Change App Icon…" turns the box into an icon picker that previews each
//! icon in the Dock and saves the choice to the config file.

use super::*;

/// What a palette row does.
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    /// A binding action (see `App::action`).
    Action(&'static str),
    /// Switch the box to the icon picker.
    PickIcon,
    /// Save this icon in the config.
    Icon(String),
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub label: String,
    /// Right-aligned hint: the shortcut, or "current".
    pub detail: String,
    pub cmd: Cmd,
}

/// Every action a key binding can run (palette commands and default bindings).
pub fn action_names() -> Vec<String> {
    let mut v: Vec<String> = COMMANDS.iter().map(|(_, a)| a.to_string()).collect();
    v.extend(crate::config::Config::default().bindings().into_values());
    v.extend((1..=9).map(|n| format!("select_tab_{n}")));
    v.push("none".into());
    v.sort();
    v.dedup();
    v
}

/// (label, command) for every command in the palette.
const COMMANDS: &[(&str, &str)] = &[
    ("Preferences: Open User Settings (config.toml)", "open_config"),
    ("Preferences: Open Project Settings (.wicterm/settings.toml)", "open_project_settings"),
    ("Project: Make Current Folder a Wicterm Project", "make_project"),
    ("Preferences: Change App Icon…", "pick_icon"),
    ("Preferences: Toggle Sidebar Position", "toggle_sidebar_position"),
    ("Wicterm: Check for Updates", "check_updates"),
    ("Shell Command: Install 'wicterm' Command in PATH", "install_cli"),
    ("Wicterm: Update to Latest Version", "update_app"),
    ("Preferences: Increase Font Size", "font_bigger"),
    ("Preferences: Decrease Font Size", "font_smaller"),
    ("Preferences: Reset Font Size", "font_reset"),
    ("File: Open File…", "open_file"),
    ("Go to Symbol in Project…", "goto_symbol"),
    ("File: New File", "new_file"),
    ("File: Save", "save_file"),
    ("File: Save As…", "save_as"),
    ("File: Close File", "close_file"),
    ("File: Close All Files", "close_all_files"),
    ("File: Close Other Files", "close_other_files"),
    ("File: Next File", "next_file"),
    ("File: Previous File", "prev_file"),
    ("Edit: Find", "find"),
    ("Edit: Replace", "replace"),
    ("Edit: Find Next", "find_next"),
    ("Edit: Find Previous", "find_prev"),
    ("Edit: Copy", "copy"),
    ("Edit: Paste", "paste"),
    ("Go: Go to Definition", "goto_definition"),
    ("Go: Find Usages", "find_usages"),
    ("Go: Next Usage", "next_usage"),
    ("Go: Previous Usage", "prev_usage"),
    ("Go: Go Back", "go_back"),
    ("View: Toggle Sidebar", "toggle_sidebar"),
    ("View: Fold Sidebar to Icons / Unfold", "toggle_sidebar_rail"),
    ("View: Show Files", "toggle_files"),
    ("View: Show Cells (Command History)", "toggle_history"),
    ("View: Show Git", "toggle_git"),
    ("View: Show PR Review", "toggle_review"),
    ("View: Show Outline", "toggle_outline"),
    ("View: Show Usages", "toggle_usages"),
    ("View: Toggle Focus Between Editor and Terminal", "toggle_editor_focus"),
    ("View: Show / Hide Terminal", "toggle_terminal"),
    ("Markdown: Toggle Preview", "toggle_markdown_preview"),
    ("Logs: Show / Hide Logs of the Terminal Tab", "toggle_logs"),
    ("Tests: Show / Hide Test Results of the Terminal Tab", "toggle_tests"),
    ("Docker: Show / Hide Containers, Images, Volumes and Networks", "toggle_docker"),
    ("Databases: Show / Hide Connections, Tables and Query Results", "toggle_db"),
    ("Tests: Run Tests (the One Under the Cursor in a Test File)", "run_tests"),
    ("Run: Run Selected Configuration", "run"),
    ("Run: Stop", "run_stop"),
    ("Run: Select Configuration / Environment…", "run_menu"),
    ("Run: Edit Configurations…", "run_edit"),
    ("Debug: Debug Selected Configuration", "debug"),
    ("Debug: Resume", "debug_resume"),
    ("Debug: Pause", "debug_pause"),
    ("Debug: Step Over", "debug_step_over"),
    ("Debug: Step Into", "debug_step_into"),
    ("Debug: Step Out", "debug_step_out"),
    ("Debug: Stop", "debug_stop"),
    ("Debug: Toggle Breakpoint", "toggle_breakpoint"),
    ("Debug: Remove All Breakpoints", "clear_breakpoints"),
    ("View: Show Debug", "toggle_debug"),
    ("View: Show Make Targets", "toggle_make"),
    ("Terminal: New Tab", "new_tab"),
    ("Terminal: Close Tab", "close_tab"),
    ("Terminal: Split Right", "split_right"),
    ("Terminal: Split Down", "split_down"),
    ("Terminal: Focus Pane on the Left", "focus_pane_left"),
    ("Terminal: Focus Pane on the Right", "focus_pane_right"),
    ("Terminal: Focus Pane Above", "focus_pane_up"),
    ("Terminal: Focus Pane Below", "focus_pane_down"),
    ("Terminal: Next Tab", "next_tab"),
    ("Terminal: Previous Tab", "prev_tab"),
    ("Terminal: Clear Scrollback", "clear_scrollback"),
    ("Terminal: Search Command History", "history"),
    ("Terminal: Go to Previous Command", "prev_command"),
    ("Terminal: Go to Next Command", "next_command"),
    ("Terminal: Copy Output of Last Command", "copy_last_output"),
    ("Terminal: Scroll Page Up", "scroll_page_up"),
    ("Terminal: Scroll Page Down", "scroll_page_down"),
    ("Session: Show Sessions", "sessions"),
    ("Session: New Session", "new_session"),
    ("Session: Detach (keep running)", "detach"),
    ("Window: Hide Wicterm", "hide"),
    ("Window: Hide Others", "hide_others"),
    ("Window: Minimize", "minimize"),
    ("Window: Quit", "quit"),
];

/// "cmd+shift+p" → "⇧⌘P", in macOS modifier order.
pub fn chord_label(chord: &str) -> String {
    let parts: Vec<&str> = chord.split('+').collect();
    let (mods, key) = parts.split_at(parts.len().saturating_sub(1));
    let mut s = String::new();
    for (name, sym) in [("ctrl", "⌃"), ("alt", "⌥"), ("shift", "⇧"), ("cmd", "⌘")] {
        if mods.contains(&name) {
            s.push_str(sym);
        }
    }
    let key = key.first().copied().unwrap_or("");
    s.push_str(&match key {
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "enter" => "↩".into(),
        "escape" => "⎋".into(),
        "backspace" => "⌫".into(),
        "delete" => "⌦".into(),
        "tab" => "⇥".into(),
        "space" => "Space".into(),
        "pageup" => "PgUp".into(),
        "pagedown" => "PgDn".into(),
        k => k.to_uppercase(),
    });
    s
}

fn icon_label(name: &str) -> String {
    let (m, s) = name.split_once('-').unwrap_or((name, ""));
    let m = match m {
        "mulhacen" => "Mulhacén",
        "teide" => "Teide",
        "aneto" => "Aneto",
        "cervino" => "Cervino",
        m => m,
    };
    let s = match s {
        "alba" => "Alba",
        "noche" => "Noche",
        "minimo" => "Mínimo",
        s => s,
    };
    format!("{m} · {s}")
}

/// Set `key = value` (value already TOML) under `[section]` of a config text,
/// replacing an existing line (commented out or not) or adding one.
pub fn set_toml_value(text: &str, section: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let header = format!("[{section}]");
    let line = format!("{key} = {value}");
    let is_key = |l: &str| {
        let t = l.trim_start().trim_start_matches('#').trim_start();
        t.strip_prefix(key).is_some_and(|r| r.trim_start().starts_with('='))
    };
    if let Some(h) = lines.iter().position(|l| l.trim() == header) {
        let end = lines[h + 1..].iter().position(|l| l.trim_start().starts_with('[')).map_or(lines.len(), |i| h + 1 + i);
        // Prefer an active line, then a commented-out one.
        let active = (h + 1..end).find(|&i| is_key(&lines[i]) && !lines[i].trim_start().starts_with('#'));
        let any = active.or_else(|| (h + 1..end).find(|&i| is_key(&lines[i])));
        match any {
            Some(i) => lines[i] = line,
            None => {
                // After the section's last non-blank line.
                let mut at = end;
                while at > h + 1 && lines[at - 1].trim().is_empty() {
                    at -= 1;
                }
                lines.insert(at, line);
            }
        }
    } else {
        if lines.last().is_some_and(|l| !l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push(header);
        lines.push(line);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

impl App {
    /// Shortcut of an action, if one is bound (the shortest chord).
    pub(super) fn shortcut_for(&self, action: &str) -> String {
        self.bindings
            .iter()
            .filter(|(_, a)| a.as_str() == action)
            .map(|(c, _)| chord_label(c))
            .min_by_key(|s| (s.chars().count(), s.clone()))
            .unwrap_or_default()
    }

    /// Rows of the palette for the current mode, unfiltered.
    pub(super) fn palette_entries(&self) -> Vec<Entry> {
        let picking_icon = self.quick.as_ref().is_some_and(|q| q.icons);
        if picking_icon {
            let current = crate::icon::normalize(&self.cfg.window.icon).unwrap_or_else(|| crate::icon::DEFAULT.into());
            return crate::icon::names()
                .into_iter()
                .map(|n| Entry {
                    label: icon_label(&n),
                    detail: if n == current { "current".into() } else { String::new() },
                    cmd: Cmd::Icon(n),
                })
                .collect();
        }
        let mut out: Vec<Entry> = COMMANDS
            .iter()
            .map(|(label, a)| Entry {
                label: (*label).into(),
                detail: if *a == "pick_icon" { String::new() } else { self.shortcut_for(a) },
                cmd: if *a == "pick_icon" { Cmd::PickIcon } else { Cmd::Action(a) },
            })
            .collect();
        // Recently used first (newest first), like VS Code.
        out.sort_by_key(|e| match &e.cmd {
            Cmd::Action(a) => self.recent_cmds.iter().position(|r| r == a).unwrap_or(usize::MAX),
            Cmd::PickIcon => self.recent_cmds.iter().position(|r| r == "pick_icon").unwrap_or(usize::MAX),
            Cmd::Icon(_) => usize::MAX,
        });
        out
    }

    pub(super) fn open_palette(&mut self) {
        self.quick = None;
        self.open_quick();
        if let Some(q) = &mut self.quick {
            q.query = TextField::new(">");
        }
        self.redraw();
    }

    fn note_recent(&mut self, key: &str) {
        self.recent_cmds.retain(|r| r != key);
        self.recent_cmds.insert(0, key.to_string());
        self.recent_cmds.truncate(8);
    }

    /// Run the chosen palette row.
    pub(super) fn run_palette(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Action(a) => {
                self.note_recent(a);
                self.quick = None;
                // Actions need the event loop: run it when the loop is idle.
                self.pending_action = Some(a.to_string());
            }
            Cmd::PickIcon => {
                self.note_recent("pick_icon");
                if let Some(q) = &mut self.quick {
                    q.icons = true;
                    q.query = TextField::new("");
                    let current = crate::icon::normalize(&self.cfg.window.icon).unwrap_or_else(|| crate::icon::DEFAULT.into());
                    q.sel = crate::icon::names().iter().position(|n| *n == current).unwrap_or(0);
                }
            }
            Cmd::Icon(name) => {
                self.quick = None;
                self.save_icon(&name);
            }
        }
        self.redraw();
    }

    /// Preview the selected icon in the Dock while picking.
    pub(super) fn palette_preview(&mut self, cmd: Option<&Cmd>) {
        if let Some(Cmd::Icon(name)) = cmd {
            crate::icon::set_dock_icon(name);
        }
    }

    fn save_icon(&mut self, name: &str) {
        let path = Config::path();
        let text = std::fs::read_to_string(&path).unwrap_or_else(|_| config::EXAMPLE.to_string());
        let new = set_toml_value(&text, "window", "icon", &format!("\"{name}\""));
        if let Some(p) = path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        match std::fs::write(&path, new) {
            Ok(()) => {
                crate::icon::set_dock_icon(name);
                self.toast(format!("app icon: {} (saved in {})", icon_label(name), filetree::tilde(&path)));
                // The file watcher reloads the config within a second.
            }
            Err(e) => self.toast(format!("could not save the config: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_config_edit() {
        assert_eq!(chord_label("cmd+shift+p"), "⇧⌘P");
        assert_eq!(chord_label("ctrl+-"), "⌃-");
        assert_eq!(chord_label("cmd+up"), "⌘↑");
        let t = "[font]\nsize = 14\n\n[window]\nwidth = 1200\n# icon = \"x\"\n\n[sidebar]\nvisible = true\n";
        let o = set_toml_value(t, "window", "icon", "\"teide-alba\"");
        assert!(o.contains("[window]\nwidth = 1200\nicon = \"teide-alba\"\n\n[sidebar]"));
        let o = set_toml_value("[font]\nsize = 14\n", "window", "icon", "\"aneto-noche\"");
        assert!(o.ends_with("[font]\nsize = 14\n\n[window]\nicon = \"aneto-noche\"\n"));
        let o = set_toml_value("[window]\nwidth = 1\n", "window", "icon", "\"a\"");
        assert_eq!(o, "[window]\nwidth = 1\nicon = \"a\"\n");
    }
}
