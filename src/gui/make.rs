//! The sidebar's Make panel: the targets of the project's Makefile (with the
//! `## description` after them, or the comment above), each run with a
//! click in a new tab of the session.

use super::scroll::Scroll;
use super::*;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The names make looks for, in its order.
const NAMES: [&str; 3] = ["GNUmakefile", "makefile", "Makefile"];

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub name: String,
    pub desc: String,
}

/// A target asked to run: waits for its new tab, then is typed there.
struct Pending {
    line: String,
    /// Press Enter after it (⌥-click: left to finish, `make x ENV=prod`).
    enter: bool,
    /// None: the new tab has not shown up yet; it is one not in `known`.
    tab: Option<TabId>,
    known: Vec<TabId>,
    at: Instant,
}

#[derive(Default)]
pub struct Make {
    /// The Makefile shown, and the modification times of it and its includes when read.
    file: Option<PathBuf>,
    stamps: Vec<(PathBuf, Option<SystemTime>)>,
    targets: Vec<Target>,
    /// The folder looked in (the project, else the active tab's).
    dir: Option<PathBuf>,
    checked: Option<Instant>,
    pending: Vec<Pending>,
    pub scroll: Scroll,
}

/// The targets a Makefile defines, in order: not the special ones (`.PHONY`),
/// pattern rules or names made of variables. A target's description is the
/// `## text` after its prerequisites, else a comment line anywhere that
/// starts with it in backquotes (`` # `test` — the full run ``), else the
/// first line of the comment just above it, else the first line of a comment
/// with a line that starts with `make <it>` (`# Usage: make exec ENV=dev`).
pub fn parse(text: &str) -> Vec<Target> {
    let mut out: Vec<Target> = Vec::new();
    let mut docs: Vec<(String, String)> = Vec::new();
    // Usage lines (`make <name>`): the first line of their comment.
    let mut usages: Vec<(String, String)> = Vec::new();
    // Targets described with `##`.
    let mut hashed: Vec<String> = Vec::new();
    // The comment block just above (its first line), while no other line came between.
    let mut block: Option<String> = None;
    let mut in_define = false;
    let mut continued = false;
    for raw in text.lines() {
        let was_continued = continued;
        continued = raw.ends_with('\\');
        if was_continued {
            continue;
        }
        let trimmed = raw.trim();
        if in_define {
            in_define = !(trimmed == "endef" || trimmed.starts_with("endef "));
            continue;
        }
        if raw.starts_with('\t') {
            block = None;
            continue;
        }
        if trimmed.starts_with("define ") || trimmed == "define" || trimmed.starts_with("override define ") {
            in_define = true;
            block = None;
            continue;
        }
        if let Some(c) = trimmed.strip_prefix('#') {
            let c = c.trim_start_matches('#').trim();
            if let Some((name, doc)) = backquoted(c) {
                docs.push((name.to_string(), doc.to_string()));
            }
            if block.is_none() && !c.is_empty() {
                block = Some(c.to_string());
            }
            let usage = c.strip_prefix("Usage:").unwrap_or(c).trim_start();
            if let (Some(name), Some(first)) = (usage.strip_prefix("make ").and_then(|u| u.split_whitespace().next()), &block) {
                if first != c {
                    usages.push((name.to_string(), first.clone()));
                }
            }
            continue;
        }
        let Some(colon) = trimmed.find(':') else {
            block = None;
            continue;
        };
        let (head, rest) = (&trimmed[..colon], &trimmed[colon + 1..]);
        // `A := b`, `A ::= b`, `A = b:c`: variables. `$(error x: y)`, `$(OUT): x`:
        // not names that can be typed.
        if head.contains(['=', '$', '(', '{', '\'', '"']) || rest.starts_with('=') || rest.starts_with(":=") || rest.starts_with(":::=") {
            block = None;
            continue;
        }
        let rest = rest.strip_prefix(':').unwrap_or(rest);
        let (deps, desc) = match rest.find("##") {
            Some(i) => (&rest[..i], rest[i + 2..].trim().to_string()),
            None => (rest.split('#').next().unwrap_or(""), String::new()),
        };
        // `target: VAR = value`: a target-specific variable; the comment
        // above is still the rule's that follows.
        if deps.contains('=') {
            continue;
        }
        let above = block.take().unwrap_or_default();
        for name in head.split_whitespace() {
            if name.starts_with('.') || name.contains('%') {
                continue;
            }
            if !desc.is_empty() && !hashed.iter().any(|h| h == name) {
                hashed.push(name.to_string());
            }
            let desc = if desc.is_empty() { above.clone() } else { desc.clone() };
            match out.iter_mut().find(|t| t.name == name) {
                Some(t) if t.desc.is_empty() => t.desc = desc,
                Some(_) => {}
                None => out.push(Target { name: name.to_string(), desc }),
            }
        }
    }
    // A backquoted line is about its target, wherever it is; `##` stays first.
    for t in &mut out {
        if let Some((_, d)) = docs.iter().find(|(n, _)| *n == t.name).filter(|_| !hashed.contains(&t.name)) {
            t.desc = d.clone();
        } else if t.desc.is_empty() {
            if let Some((_, d)) = usages.iter().find(|(n, _)| *n == t.name) {
                t.desc = d.clone();
            }
        }
    }
    out
}

/// A comment line that starts with a name in backquotes: the name and what
/// follows it (after a dash or colon).
fn backquoted(c: &str) -> Option<(&str, &str)> {
    let rest = c.strip_prefix('`')?;
    let (name, after) = rest.split_once('`')?;
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    let doc = after.trim_start().trim_start_matches(['—', '–', '-', ':']).trim();
    Some((name, doc))
}

/// The files a Makefile includes that can be read as they are (no variables
/// or wildcards), relative to `dir`.
fn includes(text: &str, dir: &Path) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|l| l.strip_prefix("-include ").or_else(|| l.strip_prefix("include ")).or_else(|| l.strip_prefix("sinclude ")))
        .flat_map(|l| l.split_whitespace().map(String::from).collect::<Vec<_>>())
        .filter(|f| !f.contains(['$', '*', '?', '[']))
        .map(|f| dir.join(f))
        .collect()
}

/// The Makefile of `dir` by its name as written (on a disk that ignores case,
/// `makefile` would find `Makefile` too).
fn makefile(dir: &Path) -> Option<PathBuf> {
    let names: Vec<String> = std::fs::read_dir(dir).ok()?.flatten().filter(|e| e.path().is_file()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    NAMES.iter().find(|n| names.iter().any(|x| x == *n)).map(|n| dir.join(n))
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// The Makefile of `dir`, the targets of it and of what it includes, and the
/// files read with their modification times.
fn load(dir: &Path) -> Option<(PathBuf, Vec<Target>, Vec<(PathBuf, Option<SystemTime>)>)> {
    let file = makefile(dir)?;
    let mut stamps = Vec::new();
    let mut targets: Vec<Target> = Vec::new();
    let mut queue = vec![file.clone()];
    while let Some(p) = queue.pop() {
        if stamps.iter().any(|(s, _)| *s == p) || stamps.len() > 32 {
            continue;
        }
        stamps.push((p.clone(), modified(&p)));
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        for t in parse(&text) {
            if !targets.iter().any(|x| x.name == t.name) {
                targets.push(t);
            }
        }
        let mut inc = includes(&text, dir);
        inc.reverse();
        queue.extend(inc);
    }
    Some((file, targets, stamps))
}

#[derive(Clone, Debug, PartialEq)]
pub enum MakeHit {
    Run(String),
}

impl App {
    /// Where the Makefile is looked for: the project, else the active tab's folder.
    fn make_dir(&self) -> Option<PathBuf> {
        self.project.clone().or_else(|| {
            let s = self.session.as_ref()?;
            s.tabs.iter().find(|t| Some(t.id) == s.active_tab).and_then(|t| t.cwd.clone())
        })
    }

    /// Read the Makefile again when the folder changed or a file of it did
    /// (looked at once a second at most).
    pub(super) fn make_refresh(&mut self) {
        let dir = self.make_dir();
        let m = &self.make;
        let moved = dir != m.dir;
        let stale = m.checked.is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
            && (m.stamps.iter().any(|(p, t)| modified(p) != *t) || (m.file.is_none() && dir.as_deref().is_some_and(|d| makefile(d).is_some())));
        if !moved && !stale && m.checked.is_some() {
            return;
        }
        let m = &mut self.make;
        m.checked = Some(Instant::now());
        match dir.as_deref().and_then(load) {
            Some((file, targets, stamps)) => {
                m.file = Some(file);
                m.targets = targets;
                m.stamps = stamps;
            }
            None => {
                m.file = None;
                m.targets.clear();
                m.stamps.clear();
            }
        }
        if moved {
            m.scroll.offset = 0.0;
        }
        m.dir = dir;
    }

    /// Run `make <target>` in a new tab of the session (`enter` false: only
    /// type it, to add variables before running it).
    pub(super) fn make_run(&mut self, target: &str, enter: bool) {
        let Some(dir) = self.make.file.as_ref().and_then(|f| f.parent()).map(Path::to_path_buf) else { return };
        if self.terminal_hidden && !self.files.is_empty() {
            self.toggle_terminal();
        }
        let known = self.session.as_ref().map(|s| s.tabs.iter().map(|t| t.id).collect()).unwrap_or_default();
        let line = format!("make {}", shell_quote(target));
        self.make.pending.push(Pending { line, enter, tab: None, known, at: Instant::now() + Duration::from_secs(10) });
        self.send(ClientMsg::NewTab { cwd: Some(dir) });
        self.toast(format!("make {target}"));
    }

    pub(super) fn make_click(&mut self, hit: MakeHit) {
        match hit {
            MakeHit::Run(t) => {
                let enter = !self.mods.alt_key();
                self.make_run(&t, enter)
            }
        }
    }

    /// Give each target waiting the new tab made for it, and type it there
    /// when the shell is up; a tab that never shows up is given up on.
    pub(super) fn make_timer(&mut self) -> Option<Instant> {
        if self.make.pending.is_empty() {
            return None;
        }
        let tabs: Vec<TabId> = self.session.as_ref().map(|s| s.tabs.iter().map(|t| t.id).collect()).unwrap_or_default();
        let mut claimed: Vec<TabId> = self.make.pending.iter().filter_map(|p| p.tab).collect();
        for p in self.make.pending.iter_mut().filter(|p| p.tab.is_none()) {
            if let Some(&t) = tabs.iter().find(|t| !p.known.contains(t) && !claimed.contains(t)) {
                p.tab = Some(t);
                p.at = Instant::now() + Duration::from_millis(300);
                claimed.push(t);
            }
        }
        let now = Instant::now();
        let (due, wait): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.make.pending).into_iter().partition(|p| now >= p.at);
        self.make.pending = wait;
        for p in due {
            if let Some(tab) = p.tab {
                self.send(ClientMsg::SetTabName { tab, name: Some(p.line.clone()) });
                let data = if p.enter { format!("{}\r", p.line) } else { p.line.clone() };
                self.send(ClientMsg::Input { tab, data: data.into_bytes() });
                self.redraw();
            }
        }
        self.make.pending.iter().map(|p| p.at.min(now + Duration::from_millis(200))).min()
    }

    pub(super) fn draw_make_panel(&mut self, r: &mut Renderer, l: &Layout, sb: Rect, y: f32) {
        self.make_refresh();
        r.font(FontArea::Files);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (sb_bg, sb_fg, sb_active, muted, accent) = (th.sb_bg, th.sb_fg, th.sb_active, th.sb_muted, th.accent);
        let x0 = sb.x + cw;
        let inner = ((sb.w - 2.0 * cw) / cw).floor().max(4.0) as usize;
        let (mx, my) = self.mouse;
        let detail = self.make.file.as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.panel_header(r, x0, y, inner, "MAKE", &detail);
        let top = y + ch * 1.35;
        let bottom = sb.h - ch * 1.6;
        let view = Rect { x: sb.x, y: top, w: sb.w, h: (bottom - top).max(0.0) };
        self.files_rect = view;
        let m = &self.make;
        if m.file.is_none() {
            let msg = if m.dir.is_some() { "(no Makefile here)" } else { "(no folder)" };
            r.text(x0, top, msg, muted, false, inner);
            return;
        }
        if m.targets.is_empty() {
            r.text(x0, top, "(no targets)", muted, false, inner);
            return;
        }
        let n = m.targets.len();
        r.text(x0, bottom + ch * 0.3, &format!("{n} target{} · click: run · ⌥-click: type", if n == 1 { "" } else { "s" }), with_alpha(muted, 0.8), false, inner);
        let targets = m.targets.clone();
        let ic = self.icons(r);
        let play = ic.nativo("play").unwrap_or("▶");
        let mut hits: Vec<(Rect, Hit)> = Vec::new();
        let mut scroll = self.make.scroll;
        let mut ry = scroll.begin(r, view, ch);
        let first = hits.len();
        for (i, t) in targets.iter().enumerate() {
            let h = if t.desc.is_empty() { ch * 1.2 } else { ch * 2.2 };
            let rect = Rect { x: sb.x, y: ry, w: sb.w, h };
            let (rx, rw) = (sb.x + l.scale * 4.0, sb.w - l.scale * 8.0);
            let over = rect.contains(mx, my) && view.contains(mx, my);
            if over {
                r.rect(rx, ry, rw, h, mix(sb_bg, sb_active, 0.6));
            }
            let ty = ry + ch * 0.1;
            let room = inner.saturating_sub(3);
            let used = r.text(x0, ty, &t.name, sb_fg, true, room);
            if i == 0 && used + 9 < room {
                r.text(x0 + (used + 1) as f32 * cw, ty, "default", with_alpha(muted, 0.8), false, 8);
            }
            if !t.desc.is_empty() {
                r.text(x0 + cw, ty + ch, &t.desc, muted, false, inner.saturating_sub(1));
            }
            if over {
                let px = sb.x + sb.w - cw * 2.6;
                if play.chars().count() == 1 && !play.chars().all(|c| c as u32 >= 0xf0000) {
                    r.text(px, ty, play, accent, false, 1);
                } else {
                    r.icon(px, ty, cw * 1.6, play, accent, 1.0);
                }
            }
            hits.push((rect, Hit::Make(MakeHit::Run(t.name.clone()))));
            ry += h;
        }
        scroll.end(r, ry, &mut hits, first, with_alpha(muted, 0.5));
        self.make.scroll = scroll;
        self.hits.extend(hits);
    }
}

/// `s` as one shell word.
fn shell_quote(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./+=:@".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_with_their_descriptions() {
        let mk = "\
SHELL := /bin/bash
PY ?= python3
.PHONY: up shell test

# Start everything
up: build ## Start the stack
\tdocker compose up

# Django shell on the server
shell:
\taws ssm start-session --target $(ID) \\
\t  --parameters 'command=[\"shell_plus\"]'

test lint: deps
\t$(PY) -m pytest

build:: ; docker build .

%.o: %.c
\tcc -c $<

$(OUT): x
\ttouch $@

deploy: ENV = prod
deploy: ## Ship it
\t./deploy.sh

define HELP
not: a target
endef

URL = http://x:8000
";
        let t = parse(mk);
        let names: Vec<&str> = t.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["up", "shell", "test", "lint", "build", "deploy"]);
        assert_eq!(t[0].desc, "Start the stack");
        assert_eq!(t[1].desc, "Django shell on the server");
        assert_eq!(t[2].desc, "");
        assert_eq!(t[5].desc, "Ship it");
    }

    #[test]
    fn descriptions_in_a_comment_block_and_lines_that_are_not_targets() {
        let mk = "\
NAME := $(shell basename x | tr 'A-Z' 'a-z')
ifneq ($(NAME),)
$(error invalid name '$(NAME)': only [a-z])
endif
WAIT := { [ -n x ] \\
    || { echo \"not running: run 'make up'\" >&2; exit 1; }; } && \\
    true &&

# Docker commands
# `build` retags the shared image.
build:
\tdocker build .

# Django commands
sh:
\tpython manage.py shell

# Tests
#
# `test`      — the full run: fresh container.
#               Heavy.
# `test-fast` — local iteration.
# `t`         - alias for test-fast.
test:
\tpytest

test-fast:
\tpytest --reuse-db

t: test-fast

# Remote shell — interactive, on a running task
# Usage: make exec ENV=dev
ENV ?= dev

exec: SERVICE = console
exec: CMD ?= bash
exec:
\t./exec.sh

exec-shell: CMD = python manage.py shell
exec-shell: exec ## Django shell remotely
";
        let t = parse(mk);
        let got: Vec<(&str, &str)> = t.iter().map(|t| (t.name.as_str(), t.desc.as_str())).collect();
        assert_eq!(
            got,
            [
                ("build", "retags the shared image."),
                ("sh", "Django commands"),
                ("test", "the full run: fresh container."),
                ("test-fast", "local iteration."),
                ("t", "alias for test-fast."),
                ("exec", "Remote shell — interactive, on a running task"),
                ("exec-shell", "Django shell remotely"),
            ]
        );
    }

    #[test]
    fn included_files_count_too() {
        let dir = std::env::temp_dir().join(format!("wicterm-make-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("mk")).unwrap();
        std::fs::write(dir.join("Makefile"), "include mk/db.mk\n-include $(LOCAL).mk\nall: ## Everything\n\ttrue\n").unwrap();
        std::fs::write(dir.join("mk/db.mk"), "migrate: ## Run migrations\n\ttrue\n").unwrap();
        let (file, t, stamps) = load(&dir).unwrap();
        assert_eq!(file, dir.join("Makefile"));
        assert_eq!(t.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["all", "migrate"]);
        assert_eq!(stamps.len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn odd_targets_are_quoted() {
        assert_eq!(shell_quote("db-shell"), "db-shell");
        assert_eq!(shell_quote("a b"), "'a b'");
    }
}
