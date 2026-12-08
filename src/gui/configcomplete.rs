//! Completion in wicterm's own config file: section names after `[`, the
//! settings of the section the cursor is in (those not set there yet), and
//! after a setting's `=` the values it takes: choices listed in the example
//! config, booleans, defaults, and lists from the system (installed fonts,
//! editor themes, app icons, shells, agents, actions for key bindings…).

use super::workspace::CItem;
use super::*;
use crate::config::{self, KnownKey};
use std::path::Path;

/// LSP CompletionItemKind: Property, Module, EnumMember.
const KIND_KEY: u32 = 10;
const KIND_SECTION: u32 = 9;
const KIND_VALUE: u32 = 20;

/// Section header of a (trimmed, uncommented) line: "[a.b]" → "a.b".
fn header(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('[')?;
    if rest.starts_with('[') {
        return None;
    }
    Some(rest.split_once(']')?.0.trim())
}

/// Key set on a line ("key = …", `"cmd+t" = …`), if any.
fn key_of(line: &str) -> Option<&str> {
    let (k, _) = line.split_once('=')?;
    let k = k.trim();
    (!k.is_empty() && !k.starts_with('#')).then_some(k)
}

fn quoted(s: &str) -> String {
    format!("\"{s}\"")
}

/// What can be typed where the cursor is.
#[derive(Debug, PartialEq)]
enum Spot {
    /// After `[` at the start of a line.
    Section,
    /// A key at the start of a line in this section ("" = top level);
    /// `true` after an opening quote (`"cmd+…` in [keybindings]).
    Key(String, bool),
    /// The value of (section, key), right after `=` (and an opening quote).
    Value(String, String),
    /// An element of the array value of (section, key); the elements already there.
    Item(String, String, Vec<String>),
    /// A value being typed, a comment…: nothing to offer.
    Other,
}

/// `lines` is the file, `line` the cursor's line, `before` the text left of
/// the word being typed and `after` the rest of the line.
fn spot(lines: &[&str], line: usize, before: &str, after: &str) -> Spot {
    let lead = before.trim_start();
    if let Some(rest) = lead.strip_prefix('[') {
        if !rest.starts_with('[') && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
            return Spot::Section;
        }
        return Spot::Other;
    }
    let section = || lines[..line].iter().rev().find_map(|l| header(l.trim())).unwrap_or("").to_string();
    if let Some((k, v)) = lead.split_once('=') {
        let k = k.trim();
        let v = v.trim_start();
        if k.is_empty() || k.starts_with('#') {
            return Spot::Other;
        }
        // `key = ` or `key = "`, nothing else typed yet but the word.
        if v.is_empty() || v == "\"" {
            return Spot::Value(section(), k.to_string());
        }
        // `key = [` / `key = ["a", ` / `key = ["a", "`: the next element.
        if let Some(inner) = v.strip_prefix('[') {
            let tail = inner.rsplit(',').next().unwrap_or("").trim();
            if (tail.is_empty() || tail == "\"") && !inner.contains(']') {
                let have = inner.split(',').map(|s| s.trim().trim_matches('"').to_string()).filter(|s| !s.is_empty()).collect();
                return Spot::Item(section(), k.to_string(), have);
            }
        }
        return Spot::Other;
    }
    if after.contains('=') {
        return Spot::Other;
    }
    match lead {
        "" => Spot::Key(section(), false),
        "\"" => Spot::Key(section(), true),
        _ => Spot::Other,
    }
}

/// Keys already set in `section` (the cursor's line, `skip`, not counted).
fn keys_in(lines: &[&str], section: &str, skip: usize) -> Vec<String> {
    let mut cur = "";
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let l = l.trim();
        if let Some(h) = header(l) {
            cur = h;
        } else if cur == section
            && i != skip
            && let Some(k) = key_of(l)
        {
            out.push(k.to_string());
        }
    }
    out
}

/// TOML for a list of words: `["a", "b"]`.
fn array(words: &[&str]) -> String {
    format!("[{}]", words.iter().map(|w| quoted(w)).collect::<Vec<_>>().join(", "))
}

/// Shells listed in /etc/shells.
fn shells() -> Vec<String> {
    std::fs::read_to_string("/etc/shells")
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with('/'))
        .map(String::from)
        .collect()
}

/// A completion item for the TOML literal `v` (`"auto"`, `true`, `30`…).
/// After an opening quote (`open`, string starting at char `start`) only the
/// rest is inserted, closed unless the line already has the closing quote.
fn value_item(i: usize, v: &str, open: Option<usize>, closed: bool, detail: Option<String>) -> CItem {
    let bare = v.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
    let (insert, start) = match (bare, open) {
        (Some(b), Some(s)) => (if closed { b.to_string() } else { format!("{b}\"") }, Some(s)),
        _ => (v.to_string(), None),
    };
    CItem {
        label: v.to_string(),
        detail,
        kind: KIND_VALUE,
        filter: bare.unwrap_or(v).to_string(),
        sort: format!("{i:04}"),
        insert,
        start,
    }
}

impl App {
    /// Whether `path` is the config file wicterm reads.
    fn is_config_file(&self, path: &Path) -> bool {
        let cfg = config::Config::path();
        // A project's settings take the same keys.
        if path.ends_with(".wicterm/settings.toml") {
            return true;
        }
        path == cfg || matches!((path.canonicalize(), cfg.canonicalize()), (Ok(a), Ok(b)) if a == b)
    }

    fn fonts(&self) -> Vec<String> {
        self.r.as_ref().map(|r| r.glyphs.mono_families()).unwrap_or_default()
    }

    /// Values (TOML literals) for `key` of `section`, beyond those the
    /// example config lists: lists that come from the system or the code.
    fn more_values(&self, section: &str, key: &str) -> Vec<String> {
        let q = |v: Vec<String>| v.into_iter().map(|s| quoted(&s)).collect::<Vec<_>>();
        match (section, key) {
            ("editor", "theme") => {
                let mut v = vec!["auto".to_string()];
                v.extend(highlight::theme_names());
                q(v)
            }
            ("colors", "scheme") => {
                let mut v = vec!["auto".to_string()];
                v.extend(crate::schemes::names().into_iter().map(String::from));
                q(v)
            }
            (s, "family") if s == "font" || s.starts_with("font.") => q(self.fonts()),
            ("window", "icon") => q(crate::icon::names()),
            ("ai", "agent") => {
                let mut v = vec!["auto".to_string()];
                v.extend(crate::agents::names().into_iter().map(String::from));
                v.push("none".into());
                q(v)
            }
            ("shell", "program") => q(shells()),
            ("keybindings", _) => q(palette::action_names()),
            ("editor.servers", lang) => {
                let mut v = vec!["[]".to_string()];
                if let Some(cmd) = lsp::default_command(lang) {
                    v.insert(0, array(&cmd));
                }
                v
            }
            _ => Vec::new(),
        }
    }

    /// Elements (TOML literals) for the array `key` of `section`.
    fn array_items(&self, section: &str, key: &str) -> Vec<String> {
        match (section, key) {
            ("sidebar", "panels") => config::SidebarPanel::DEFAULT_ORDER
                .iter()
                .filter_map(|p| serde_json::to_value(p).ok()?.as_str().map(quoted))
                .collect(),
            ("font", "fallback") => self.fonts().iter().map(|f| quoted(f)).collect(),
            ("shell", "args") => vec![quoted("-l"), quoted("-i")],
            _ => Vec::new(),
        }
    }

    /// Completions for the cursor in the config file; None for other files.
    pub(super) fn config_items(&self) -> Option<Vec<CItem>> {
        let ed = self.files.get(self.active_file)?;
        if ed.is_untitled() || !self.is_config_file(&ed.path) {
            return None;
        }
        let text = ed.text();
        let lines: Vec<&str> = text.lines().collect();
        let (pstart, _) = ed.prefix();
        let line = ed.line_of(ed.cursor);
        let ls = ed.line_start(line);
        let before = ed.rope.slice(ls..pstart).to_string();
        let after = ed.rope.slice(ed.cursor..ed.line_end(line)).to_string();
        // Typing inside quotes: where the string starts, and whether it is closed.
        let open = before.trim_end().ends_with('"').then(|| ls + before.chars().count());
        let closed = after.starts_with('"');
        let (sections, keys) = config::known_settings();
        let items = match spot(&lines, line, &before, &after) {
            Spot::Section => {
                // From just after the `[`, so dotted names ("font.terminal") replace whole.
                let start = ls + before.find('[').map(|i| before[..i].chars().count() + 1).unwrap_or(0);
                let close = if after.trim_start().starts_with(']') { "" } else { "]" };
                let have: Vec<&str> =
                    lines.iter().enumerate().filter(|(i, _)| *i != line).filter_map(|(_, l)| header(l.trim())).collect();
                sections
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| !have.contains(&s.name.as_str()))
                    .map(|(i, s)| CItem {
                        label: format!("[{}]", s.name),
                        detail: (!s.doc.is_empty()).then(|| s.doc.clone()),
                        kind: KIND_SECTION,
                        filter: s.name.clone(),
                        sort: format!("{i:04}"),
                        insert: format!("{}{close}", s.name),
                        start: Some(start),
                    })
                    .collect()
            }
            Spot::Key(section, in_quote) => {
                let set = keys_in(&lines, &section, line);
                match section.as_str() {
                    // Key chords, with what they do by default.
                    "keybindings" => {
                        let mut chords: Vec<(String, String)> = config::Config::default().bindings().into_iter().collect();
                        chords.sort();
                        chords
                            .into_iter()
                            .filter(|(c, _)| !set.contains(&quoted(c)))
                            .enumerate()
                            .map(|(i, (c, a))| CItem {
                                label: quoted(&c),
                                detail: Some(a.clone()),
                                kind: KIND_KEY,
                                filter: c.clone(),
                                sort: format!("{i:04}"),
                                insert: if in_quote { format!("{c}\" = \"{a}\"") } else { format!("\"{c}\" = \"{a}\"") },
                                start: open,
                            })
                            .collect()
                    }
                    // Languages, with their default server.
                    "editor.servers" if !in_quote => lsp::LANGUAGES
                        .iter()
                        .filter(|l| !set.iter().any(|s| s == *l))
                        .enumerate()
                        .map(|(i, l)| {
                            let cmd = array(&lsp::default_command(l).unwrap_or_default());
                            CItem {
                                label: l.to_string(),
                                detail: Some(format!("= {cmd}")),
                                kind: KIND_KEY,
                                filter: l.to_string(),
                                sort: format!("{i:04}"),
                                insert: format!("{l} = {cmd}"),
                                start: None,
                            }
                        })
                        .collect(),
                    _ if in_quote => Vec::new(),
                    _ => keys
                        .iter()
                        .filter(|k| k.section == section && !set.contains(&k.key))
                        .enumerate()
                        .map(|(i, k)| key_item(i, k))
                        .collect(),
                }
            }
            Spot::Value(section, key) => {
                let known = keys.iter().find(|k| k.section == section && k.key == key);
                let mut values: Vec<String> = known.map(|k| k.values.clone()).unwrap_or_default();
                for v in self.more_values(&section, &key) {
                    if !values.contains(&v) {
                        values.push(v);
                    }
                }
                let default = known.map(|k| k.value.as_str());
                values
                    .iter()
                    .enumerate()
                    .map(|(i, v)| value_item(i, v, open, closed, (Some(v.as_str()) == default).then(|| "default".to_string())))
                    .collect()
            }
            Spot::Item(section, key, have) => self
                .array_items(&section, &key)
                .iter()
                .filter(|v| !have.iter().any(|h| quoted(h) == **v))
                .enumerate()
                .map(|(i, v)| value_item(i, v, open, closed, None))
                .collect(),
            Spot::Other => Vec::new(),
        };
        Some(items)
    }
}

fn key_item(i: usize, k: &KnownKey) -> CItem {
    let detail = match (k.value.is_empty(), k.doc.is_empty()) {
        (false, false) => format!("= {}  {}", k.value, k.doc),
        (false, true) => format!("= {}", k.value),
        _ => k.doc.clone(),
    };
    let insert = if k.value.is_empty() { format!("{} = ", k.key) } else { format!("{} = {}", k.key, k.value) };
    CItem {
        label: k.key.clone(),
        detail: Some(detail),
        kind: KIND_KEY,
        filter: k.key.clone(),
        sort: format!("{i:04}"),
        insert,
        start: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_the_cursor_is() {
        let lines = ["[font]", "size = 14", "", "[sidebar]", "  fi", "panel = \"files\""];
        let sidebar = |k: &str| Spot::Value("sidebar".into(), k.into());
        assert_eq!(spot(&lines, 4, "  ", ""), Spot::Key("sidebar".into(), false));
        assert_eq!(spot(&lines, 1, "", " = 14"), Spot::Other);
        assert_eq!(spot(&lines, 5, "panel = \"", "\""), sidebar("panel"));
        assert_eq!(spot(&lines, 5, "panel = ", ""), sidebar("panel"));
        assert_eq!(spot(&lines, 5, "panel = \"files\" # ", ""), Spot::Other);
        assert_eq!(spot(&lines, 2, "[", ""), Spot::Section);
        assert_eq!(spot(&lines, 2, "[font.", "]"), Spot::Section);
        assert_eq!(spot(&lines, 2, "# ", ""), Spot::Other);
        assert_eq!(spot(&["x"], 0, "", ""), Spot::Key(String::new(), false));
        // Arrays: the next element.
        let item = |have: &[&str]| Spot::Item("sidebar".into(), "panels".into(), have.iter().map(|s| s.to_string()).collect());
        assert_eq!(spot(&lines, 5, "panels = [", "]"), item(&[]));
        assert_eq!(spot(&lines, 5, "panels = [\"files\", \"", "\"]"), item(&["files"]));
        assert_eq!(spot(&lines, 5, "panels = [\"files\"] ", ""), Spot::Other);
        // [keybindings]: quoted chords.
        let kb = ["[keybindings]", "\"cmd"];
        assert_eq!(spot(&kb, 1, "\"", ""), Spot::Key("keybindings".into(), true));
        assert_eq!(spot(&kb, 1, "\"cmd+t\" = \"", ""), Spot::Value("keybindings".into(), "\"cmd+t\"".into()));
    }

    #[test]
    fn keys_already_set_are_known() {
        let lines = ["[sidebar]", "width = 30", "fi", "[editor]", "tab_width = 2"];
        assert_eq!(keys_in(&lines, "sidebar", 2), vec!["width".to_string()]);
        assert_eq!(keys_in(&lines, "editor", 2), vec!["tab_width".to_string()]);
    }

    #[test]
    fn values_inside_and_outside_quotes() {
        let it = value_item(0, "\"vscode\"", None, false, None);
        assert_eq!((it.insert.as_str(), it.start, it.filter.as_str()), ("\"vscode\"", None, "vscode"));
        let it = value_item(0, "\"vscode\"", Some(7), false, None);
        assert_eq!((it.insert.as_str(), it.start), ("vscode\"", Some(7)));
        let it = value_item(0, "\"vscode\"", Some(7), true, None);
        assert_eq!(it.insert, "vscode");
        let it = value_item(0, "true", Some(7), false, None);
        assert_eq!((it.insert.as_str(), it.start), ("true", None));
    }
}
