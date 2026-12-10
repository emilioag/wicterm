//! Requests from coding agents (via `wicterm mcp`): each window listens on
//! `<runtime>/agents/<pid>.sock` (one JSON request per line, one reply line),
//! and answers about the editor. Proposed edits are shown as a diff the user
//! accepts (⌘↩) or rejects (Esc).

use super::editor::Editor;
use super::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::mpsc;

#[derive(Debug)]
pub struct AgentReq {
    pub method: String,
    pub params: Value,
    pub reply: mpsc::Sender<Value>,
}

/// Socket of this window; removed when the window goes away.
pub struct Listener {
    path: PathBuf,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn listen(proxy: EventLoopProxy<UserEvent>) -> Option<Listener> {
    let dir = crate::mcp::sockets_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(|e| log::warn!("agents socket: {e}")).ok()?;
    std::thread::Builder::new()
        .name("agents".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let proxy = proxy.clone();
                std::thread::spawn(move || {
                    let mut w = match stream.try_clone() {
                        Ok(w) => w,
                        Err(_) => return,
                    };
                    for line in BufReader::new(stream).lines().map_while(Result::ok) {
                        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                        let (tx, rx) = mpsc::channel();
                        let req = AgentReq {
                            method: v["method"].as_str().unwrap_or("").to_string(),
                            params: v["params"].clone(),
                            reply: tx,
                        };
                        if proxy.send_event(UserEvent::Agent(req)).is_err() {
                            return;
                        }
                        let answer = rx.recv().unwrap_or_else(|_| json!({"error": "the window closed"}));
                        if writeln!(w, "{answer}").is_err() {
                            return;
                        }
                    }
                });
            }
        })
        .ok()?;
    Some(Listener { path })
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Same,
    Add,
    Del,
    /// "… N unchanged lines".
    Gap,
}

/// What a diff shown over the editor is about.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Source {
    /// A coding agent's change (proposal or already written).
    Agent,
    /// Local changes of a file (git panel): Rollback or Close.
    GitWorking,
    /// A file in a past commit (git log): Close only.
    GitCommit,
}

pub struct Review {
    pub path: PathBuf,
    pub agent: String,
    pub note: Option<String>,
    /// Content before the change.
    pub old: String,
    pub new: String,
    pub lines: Vec<(Kind, String)>,
    pub added: usize,
    pub removed: usize,
    pub scroll: usize,
    /// The tab was created for this review (a new file): drop it on reject.
    pub created_tab: bool,
    /// The agent already wrote the file (seen by the watcher): the choice is
    /// keep or undo. Otherwise it is a proposal waiting to be applied.
    pub applied: bool,
    pub source: Source,
    /// Where to send the decision (proposals made through `wicterm mcp`).
    pub reply: Option<mpsc::Sender<Value>>,
}

/// Unified diff of two texts with 3 lines of context around each change.
pub fn diff_lines(old: &str, new: &str) -> (Vec<(Kind, String)>, usize, usize) {
    use similar::{ChangeTag, TextDiff};
    let d = TextDiff::from_lines(old, new);
    let mut out = Vec::new();
    let (mut added, mut removed) = (0, 0);
    let mut last_old = 0usize;
    for group in d.grouped_ops(3) {
        let first = group[0].old_range().start;
        if first > last_old {
            out.push((Kind::Gap, format!("⋯ {} unchanged lines", first - last_old)));
        }
        for op in &group {
            for ch in d.iter_changes(op) {
                let text = ch.value().trim_end_matches('\n').to_string();
                let kind = match ch.tag() {
                    ChangeTag::Equal => Kind::Same,
                    ChangeTag::Insert => {
                        added += 1;
                        Kind::Add
                    }
                    ChangeTag::Delete => {
                        removed += 1;
                        Kind::Del
                    }
                };
                out.push((kind, text));
            }
            last_old = op.old_range().end;
        }
    }
    let total = old.lines().count();
    if !out.is_empty() && total > last_old {
        out.push((Kind::Gap, format!("⋯ {} unchanged lines", total - last_old)));
    }
    (out, added, removed)
}

/// Clickable parts of the review banner.
pub const R_ACCEPT: u8 = 0;
pub const R_REJECT: u8 = 1;

fn pos_json(ed: &Editor, c: usize) -> Value {
    let (l, col) = ed.line_col(c);
    json!({"line": l + 1, "column": col + 1})
}

impl App {
    pub(super) fn on_agent(&mut self, req: AgentReq) {
        let p = &req.params;
        let path = p["path"].as_str().map(PathBuf::from);
        let agent = p["agent"].as_str().unwrap_or("agent").to_string();
        let result: Result<Value, String> = match req.method.as_str() {
            "info" => Ok(json!({
                "pid": std::process::id(),
                "session": self.session.as_ref().map(|s| s.name.clone()),
                "focus_age_ms": if self.focused { 0 } else { self.last_focus.elapsed().as_millis() as u64 },
            })),
            "state" => Ok(self.agent_state()),
            "open" => {
                let Some(path) = path else { return self.agent_reply(&req, Err("path is required".into())) };
                if !path.is_file() {
                    Err(format!("{} does not exist", path.display()))
                } else if self.open_file(&path) {
                    if let Some(line) = p["line"].as_u64() {
                        let rows = self.editor_geom.map(|g| g.rows).unwrap_or(20);
                        let ed = &mut self.files[self.active_file];
                        let l = (line.max(1) as usize - 1).min(ed.rope.len_lines().saturating_sub(1));
                        let col = (p["column"].as_u64().unwrap_or(1).max(1) as usize - 1).min(ed.line_len(l));
                        let c = ed.line_start(l) + col;
                        ed.set_cursor(c, false);
                        ed.center_cursor(rows);
                    }
                    self.toast(format!("{agent} opened {}", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()));
                    Ok(json!(format!("opened {}", path.display())))
                } else {
                    Err(format!("could not open {}", path.display()))
                }
            }
            "read" => {
                let Some(path) = path else { return self.agent_reply(&req, Err("path is required".into())) };
                match self.files.iter().find(|f| f.path == path) {
                    Some(ed) => Ok(json!(if ed.dirty { format!("[unsaved changes in the editor]\n{}", ed.text()) } else { ed.text() })),
                    None => std::fs::read_to_string(&path).map(Value::String).map_err(|e| format!("{}: {e}", path.display())),
                }
            }
            "diagnostics" => Ok(self.agent_diagnostics(path.as_deref())),
            m @ ("run_list" | "run_start" | "run_stop" | "run_tab" | "run_tests_results") => self.agent_run(m, p),
            "propose_edit" => match self.agent_propose(p, agent, req.reply.clone()) {
                // Answered later, when the user decides.
                Ok(()) => return,
                Err(e) => Err(e),
            },
            other => Err(format!("unknown request {other}")),
        };
        self.agent_reply(&req, result);
    }

    fn agent_reply(&mut self, req: &AgentReq, r: Result<Value, String>) {
        let v = match r {
            Ok(v) => json!({"result": v}),
            Err(e) => json!({"error": e}),
        };
        let _ = req.reply.send(v);
        self.redraw();
    }

    fn agent_state(&self) -> Value {
        let files: Vec<Value> = self
            .files
            .iter()
            .map(|f| json!({"path": f.path, "name": f.name(), "unsaved": f.dirty, "untitled": f.is_untitled(), "language": f.hl.syntax_name()}))
            .collect();
        let active = self.files.get(self.active_file);
        json!({
            "focus": if self.editor_focused() { "editor" } else { "terminal" },
            "open_files": files,
            "active_file": active.map(|f| f.path.clone()),
            "cursor": active.map(|f| pos_json(f, f.cursor)),
            "selection": active.and_then(|f| {
                let (s, e) = f.selection()?;
                Some(json!({"text": f.rope.slice(s..e).to_string(), "start": pos_json(f, s), "end": pos_json(f, e)}))
            }),
            "terminal_cwd": self.active_cwd(),
        })
    }

    fn agent_diagnostics(&self, only: Option<&Path>) -> Value {
        let mut out = Vec::new();
        for f in self.files.iter().filter(|f| only.is_none_or(|p| f.path == p)) {
            for d in &f.diagnostics {
                out.push(json!({
                    "path": f.path,
                    "line": d.line + 1, "column": d.col + 1,
                    "end_line": d.end_line + 1, "end_column": d.end_col + 1,
                    "severity": match d.severity { 1 => "error", 2 => "warning", 3 => "info", _ => "hint" },
                    "message": d.message,
                }));
            }
        }
        if out.is_empty() {
            json!("no diagnostics (only files open in the editor with a language server are checked)")
        } else {
            Value::Array(out)
        }
    }

    fn agent_propose(&mut self, p: &Value, agent: String, reply: mpsc::Sender<Value>) -> Result<(), String> {
        let path = PathBuf::from(p["path"].as_str().ok_or("path is required")?);
        let exists = path.is_file();
        if self.reviews.iter().any(|r| r.path == path) {
            return Err("there is already a pending proposal for this file".into());
        }
        let old = match self.files.iter().find(|f| f.path == path) {
            Some(ed) => ed.text(),
            None if exists => std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?,
            None => String::new(),
        };
        let new = if let Some(n) = p["new_content"].as_str() {
            n.to_string()
        } else {
            let (Some(a), Some(b)) = (p["old_text"].as_str(), p["new_text"].as_str()) else {
                return Err("give new_content, or old_text and new_text".into());
            };
            match old.matches(a).count() {
                0 => return Err("old_text was not found in the file".into()),
                1 => old.replacen(a, b, 1),
                n => return Err(format!("old_text appears {n} times; include more context so it is unique")),
            }
        };
        if new == old {
            return Err("the proposed content is identical to the file".into());
        }
        // Show the file: open it, or a new empty tab for a file to be created.
        let mut created_tab = false;
        if exists {
            if !self.open_file(&path) {
                return Err(format!("could not open {}", path.display()));
            }
        } else if let Some(i) = self.files.iter().position(|f| f.path == path) {
            self.active_file = i;
        } else {
            let theme = highlight::theme(&self.cfg.syntax_theme());
            let mut ed = Editor::new_untitled(1, self.cfg.editor.tab_width.clamp(1, 16), theme);
            ed.set_path(&path);
            let was_empty = self.files.is_empty();
            self.files.push(ed);
            self.active_file = self.files.len() - 1;
            created_tab = true;
            if was_empty {
                self.sync_size(false);
            }
        }
        self.focus_editor = true;
        self.close_completion();
        self.find = None;
        let (lines, added, removed) = diff_lines(&old, &new);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.toast(format!("{agent} proposes changes to {name} — ⌘↩ accept, Esc reject"));
        self.reviews.push_back(Review {
            path,
            agent,
            note: p["description"].as_str().map(String::from).filter(|s| !s.is_empty()),
            old,
            new,
            lines,
            added,
            removed,
            scroll: 0,
            created_tab,
            applied: false,
            source: Source::Agent,
            reply: Some(reply),
        });
        if !self.focused {
            if let Some(w) = &self.window {
                w.request_user_attention(Some(winit::window::UserAttentionType::Informational));
            }
        }
        self.redraw();
        Ok(())
    }

    /// The pending review of the file shown in the editor, if any.
    pub(super) fn review_index(&self) -> Option<usize> {
        let ed = self.files.get(self.active_file)?;
        self.reviews.iter().position(|r| r.path == ed.path)
    }

    pub(super) fn review_decide(&mut self, accept: bool) {
        let Some(k) = self.review_index() else { return };
        let r = self.reviews.remove(k).unwrap();
        let name = r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let i = self.active_file;
        if r.source != Source::Agent {
            // Git diffs: "accept" closes; "reject" is Rollback (asks first).
            if !accept && !self.git_rollback_path(&r.path) {
                self.reviews.insert(k, r);
            }
            self.redraw();
            return;
        }
        if r.applied {
            // The agent already wrote it: keep, or put the old content back.
            if accept {
                self.note_written(&r.path, &r.new);
                self.toast(format!("kept {}'s change to {name}", r.agent));
            } else {
                let res = if r.old.is_empty() {
                    std::fs::remove_file(&r.path)
                } else {
                    let tmp = r.path.with_file_name(format!(".{name}.wicterm-tmp"));
                    std::fs::write(&tmp, &r.old).and_then(|_| std::fs::rename(&tmp, &r.path))
                };
                match res {
                    Ok(()) => {
                        self.note_written(&r.path, &r.old);
                        if r.old.is_empty() {
                            // The file is gone: close its tab without asking.
                            if let Some(ed) = self.files.get_mut(i) {
                                ed.dirty = false;
                            }
                            self.close_file(i);
                        } else {
                            self.check_files();
                        }
                        self.toast(format!("undid {}'s change to {name}", r.agent));
                    }
                    Err(e) => self.toast(format!("could not undo: {e}")),
                }
            }
            self.redraw();
            return;
        }
        let reply = r.reply.clone();
        let send = move |v: Value| {
            if let Some(tx) = &reply {
                let _ = tx.send(v);
            }
        };
        if !accept {
            send(json!({"result": format!("The user rejected the change to {}. Nothing was written.", r.path.display())}));
            if r.created_tab {
                self.files.remove(i);
                self.active_file = self.active_file.min(self.files.len().saturating_sub(1));
                if self.files.is_empty() {
                    self.focus_editor = false;
                    self.sync_size(false);
                }
            }
            self.toast(format!("rejected {}'s change to {name}", r.agent));
            self.redraw();
            return;
        }
        if let Some(dir) = r.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let ed = &mut self.files[i];
        let len = ed.rope.len_chars();
        ed.replace_range(0, len, &r.new);
        ed.set_cursor(0, false);
        self.sync_lsp();
        self.note_written(&r.path, &r.new);
        let saved = self.save_at(i, false);
        let msg = if saved {
            format!("The user accepted the change; {} was saved.", r.path.display())
        } else {
            format!("The user accepted the change to {} but saving failed; it is unsaved in the editor.", r.path.display())
        };
        send(json!({"result": msg}));
        self.toast(format!("applied {}'s change to {name}", r.agent));
        self.redraw();
    }

    /// Keys while a review is shown. Returns true if used (typing is blocked).
    pub(super) fn review_key(&mut self, ev: &winit::event::KeyEvent) -> bool {
        let Some(k) = self.review_index() else { return false };
        let rows = self.editor_geom.map(|g| g.rows).unwrap_or(20);
        let cmd = self.mods.super_key();
        let git = self.reviews[k].source != Source::Agent;
        let r = &mut self.reviews[k];
        let max = r.lines.len().saturating_sub(1);
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) if cmd => self.review_decide(true),
            Key::Named(NamedKey::Escape) => self.review_decide(git),
            Key::Named(NamedKey::ArrowDown) => r.scroll = (r.scroll + 1).min(max),
            Key::Named(NamedKey::ArrowUp) => r.scroll = r.scroll.saturating_sub(1),
            Key::Named(NamedKey::PageDown | NamedKey::Space) => r.scroll = (r.scroll + rows).min(max),
            Key::Named(NamedKey::PageUp) => r.scroll = r.scroll.saturating_sub(rows),
            // Other ⌘ chords (switch file, close…) still work.
            _ if cmd => return false,
            _ => {}
        }
        self.redraw();
        true
    }

    pub(super) fn review_scroll(&mut self, lines: i32) -> bool {
        let Some(k) = self.review_index() else { return false };
        let r = &mut self.reviews[k];
        r.scroll = (r.scroll as i32 - lines).clamp(0, r.lines.len().saturating_sub(1) as i32) as usize;
        self.redraw();
        true
    }

    /// Draw the diff over the editor text area.
    pub(super) fn draw_review(&mut self, r: &mut Renderer, l: &Layout) {
        r.font(crate::config::FontArea::Editor);
        let (Some(k), Some(g)) = (self.review_index(), self.editor_geom) else { return };
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (mx, my) = self.mouse;
        let rv = &self.reviews[k];
        let area = g.text;
        // Cover the editor text (from just under the tab bar).
        let top = area.y - ch * 0.25;
        r.rect(area.x, top, area.w, area.h + ch * 0.25, th.bg);
        // ---- banner
        let bh = (ch * 1.9).round();
        r.rect(area.x, top, area.w, bh, mix(th.bg, th.accent, 0.16));
        r.rect(area.x, top + bh - l.scale, area.w, l.scale.max(1.0), mix(th.bg, th.accent, 0.4));
        let ty = top + ((bh - ch) / 2.0).round();
        let mut x = area.x + cw;
        let head = if rv.source != Source::Agent {
            rv.agent.clone()
        } else if rv.applied {
            format!("{} {} this file", rv.agent, if rv.old.is_empty() { "created" } else { "changed" })
        } else {
            format!("{} proposes changes", rv.agent)
        };
        x += (r.text(x, ty, "◆ ", th.accent, true, 2) as f32) * cw;
        x += (r.text(x, ty, &head, th.fg, true, 40) as f32 + 2.0) * cw;
        x += (r.text(x, ty, &format!("+{}", rv.added), th.ansi[2], false, 8) as f32 + 1.0) * cw;
        x += (r.text(x, ty, &format!("−{}", rv.removed), th.ansi[1], false, 8) as f32 + 2.0) * cw;
        let total = (area.w / cw) as usize;
        let mut hits = Vec::new();
        // Buttons at the right.
        let radius = (5.0 * l.scale).round();
        let mut bx = area.x + area.w - cw;
        let buttons: Vec<(&str, u8, Rgba)> = match (rv.source, rv.applied) {
            // Drawn right to left: Close ends up rightmost.
            (Source::GitWorking, _) => vec![("Close  Esc", R_ACCEPT, th.sb_muted), ("Rollback…", R_REJECT, th.ansi[1])],
            (Source::GitCommit, _) => vec![("Close  Esc", R_ACCEPT, th.sb_muted)],
            (_, true) => vec![("Undo  Esc", R_REJECT, th.ansi[1]), ("Keep  ⌘↩", R_ACCEPT, th.ansi[2])],
            _ => vec![("Reject  Esc", R_REJECT, th.ansi[1]), ("Accept  ⌘↩", R_ACCEPT, th.ansi[2])],
        };
        for (label, code, color) in buttons {
            let w = (label.chars().count() as f32 + 2.0) * cw;
            bx -= w;
            let rect = Rect { x: bx, y: top + bh * 0.15, w, h: bh * 0.7 };
            let hover = rect.contains(mx, my);
            r.rrect(rect.x, rect.y, rect.w, rect.h, radius, with_alpha(color, if hover { 0.45 } else { 0.25 }));
            r.text(rect.x + cw, ty, label, th.fg, code == R_ACCEPT, label.chars().count());
            hits.push((rect, Hit::Review(code)));
            bx -= cw;
        }
        if let Some(note) = &rv.note {
            let room = ((bx - x) / cw).max(0.0) as usize;
            r.text(x, ty, note, th.sb_muted, false, room);
        }
        // ---- diff lines
        let y0 = top + bh + ch * 0.25;
        let rows = ((area.y + area.h - y0) / ch).floor().max(1.0) as usize;
        let green = with_alpha(th.ansi[2], 0.16);
        let red = with_alpha(th.ansi[1], 0.18);
        for (n, (kind, text)) in rv.lines.iter().skip(rv.scroll).take(rows).enumerate() {
            let y = y0 + n as f32 * ch;
            let (bg, sign, fg) = match kind {
                Kind::Add => (Some(green), "+", th.fg),
                Kind::Del => (Some(red), "−", th.fg),
                Kind::Same => (None, " ", th.sb_fg),
                Kind::Gap => (Some(mix(th.bg, th.fg, 0.05)), " ", th.sb_muted),
            };
            if let Some(bg) = bg {
                r.rect(area.x, y, area.w, ch, bg);
            }
            let sc = match kind {
                Kind::Add => th.ansi[2],
                Kind::Del => th.ansi[1],
                _ => th.sb_muted,
            };
            r.text(area.x + cw, y, sign, sc, true, 1);
            let shown = text.replace('\t', "    ");
            r.text(area.x + cw * 3.0, y, &shown, fg, false, total.saturating_sub(4));
        }
        if rv.lines.len() > rows {
            let info = format!("{}–{} of {} · ↑↓ scroll", rv.scroll + 1, (rv.scroll + rows).min(rv.lines.len()), rv.lines.len());
            let w = info.chars().count();
            r.text(area.x + area.w - (w as f32 + 1.0) * cw, area.y + area.h - ch, &info, th.sb_muted, false, w);
        }
        let more = self.reviews.len() - 1;
        if more > 0 {
            let s = format!("{more} more change{} to review in other tabs", if more == 1 { "" } else { "s" });
            r.text(area.x + cw, area.y + area.h - ch, &s, th.accent, false, s.chars().count());
        }
        self.hits.extend(hits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_has_context_and_gaps() {
        let old: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let new = old.replace("line 10\n", "line ten\n");
        let (lines, added, removed) = diff_lines(&old, &new);
        assert_eq!((added, removed), (1, 1));
        assert!(matches!(lines[0].0, Kind::Gap));
        assert!(lines.iter().any(|(k, t)| *k == Kind::Add && t == "line ten"));
        assert!(matches!(lines.last().unwrap().0, Kind::Gap));
        let (lines, added, _) = diff_lines("", "a\nb\n");
        assert_eq!((lines.len(), added), (2, 2));
    }
}
