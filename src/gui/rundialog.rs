//! "Run/Debug Configurations" dialog, IntelliJ style: the project's own run
//! configurations on the left (+ adds an empty one or a copy of a detected
//! one, − removes), the selected one's fields on the right. OK / Apply write
//! them to `.wicterm/run.toml`.

use super::run::{self, Pick, PyEnv, RunConfig};
use super::*;
use std::path::{Path, PathBuf};

/// Text fields of a configuration, in Tab order.
const FIELDS: [&str; 4] = ["Name", "Command", "Working directory", "Environment variables"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DlgHit {
    Item(usize),
    Field(u8),
    Add,
    Remove,
    PyEnv,
    Ok,
    Apply,
    Cancel,
    OpenToml,
    /// A click on the dialog that does nothing (keeps it from closing).
    Inside,
}

pub struct Entry {
    fields: [TextField; 4],
    /// Run inside a Python environment.
    python: bool,
    /// That environment (None = the project's).
    environment: Option<String>,
}

impl Entry {
    fn text(&self, i: usize) -> String {
        self.fields[i].text().trim().to_string()
    }
}

pub struct Dialog {
    root: PathBuf,
    entries: Vec<Entry>,
    sel: Option<usize>,
    /// Field with the caret (None: no field).
    focus: Option<u8>,
    /// Detected configurations, offered by "+".
    pub(super) templates: Vec<RunConfig>,
    envs: Vec<PyEnv>,
    /// Project default environment written in run.toml.
    default_env: Option<String>,
    error: Option<String>,
}

#[derive(serde::Serialize)]
struct OutToml {
    #[serde(skip_serializing_if = "Option::is_none")]
    environment: Option<String>,
    run: Vec<OutConfig>,
}

#[derive(serde::Serialize)]
struct OutConfig {
    name: String,
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    python: Option<bool>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    env: std::collections::BTreeMap<String, String>,
}

/// "A=1; B=two words" → pairs (also accepts newlines or spaces between simple pairs).
fn parse_env(s: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for part in s.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let Some((k, v)) = part.split_once('=') else { return Err(format!("“{part}” is not KEY=value")) };
        let k = k.trim();
        if k.is_empty() || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("“{k}” is not a valid variable name"));
        }
        out.push((k.to_string(), v.trim().to_string()));
    }
    Ok(out)
}

fn format_env(env: &[(String, String)]) -> String {
    env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")
}

fn rel_dir(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).map(|r| r.display().to_string()).unwrap_or_else(|_| p.display().to_string())
}

fn entry_from(root: &Path, c: &RunConfig) -> Entry {
    Entry {
        fields: [
            TextField::new(&c.name),
            TextField::new(&c.command),
            TextField::new(&rel_dir(root, &c.cwd)),
            TextField::new(&format_env(&c.env)),
        ],
        python: c.python,
        environment: c.environment.clone(),
    }
}

impl App {
    /// Open the dialog with the project's own configurations.
    pub(super) fn run_dialog_open(&mut self) {
        self.run_refresh(true);
        // Outside a project: saving a configuration makes the terminal's folder one.
        let Some(root) = self.run.root.clone().or_else(|| self.project_candidate()) else {
            self.toast("cd to the project's folder first: the home folder can't be a project");
            return;
        };
        let (default_env, user) = run::load_user(&root);
        let mut entries: Vec<Entry> = user.iter().map(|c| entry_from(&root, c)).collect();
        let templates: Vec<RunConfig> = self.run.configs.iter().filter(|c| !c.id.starts_with("user:")).cloned().collect();
        // Selected config is a detected one: offer it ready to edit, like IntelliJ's
        // "Save configuration" of a temporary one.
        let mut sel = (!entries.is_empty()).then_some(0);
        if let Some(id) = &self.run.config {
            if let Some(k) = user.iter().position(|c| &c.id == id) {
                sel = Some(k);
            } else if entries.is_empty() {
                if let Some(c) = templates.iter().find(|c| &c.id == id) {
                    entries.push(entry_from(&root, c));
                    sel = Some(0);
                }
            }
        }
        self.run_dialog = Some(rundialog::Dialog {
            root,
            entries,
            sel,
            focus: sel.map(|_| 0),
            templates,
            envs: self.run.envs.clone(),
            default_env,
            error: None,
        });
        self.menu = None;
        self.redraw();
    }

    /// The dialog's field with the caret.
    pub(super) fn run_dialog_field(&mut self) -> Option<&mut TextField> {
        let d = self.run_dialog.as_mut()?;
        let f = d.focus? as usize;
        let e = d.entries.get_mut(d.sel?)?;
        e.fields.get_mut(f)
    }

    pub(super) fn run_dialog_key(&mut self, ev: &winit::event::KeyEvent) {
        if self.menu.is_some() {
            if matches!(ev.logical_key, Key::Named(NamedKey::Escape)) {
                self.menu = None;
            }
            self.redraw();
            return;
        }
        let shift = self.mods.shift_key();
        let Some(d) = &mut self.run_dialog else { return };
        match &ev.logical_key {
            Key::Named(NamedKey::Escape) => self.run_dialog = None,
            Key::Named(NamedKey::Enter) => self.run_dialog_click(DlgHit::Ok),
            Key::Named(NamedKey::Tab) => {
                if d.sel.is_some() {
                    let n = FIELDS.len() as u8;
                    d.focus = Some(match (d.focus, shift) {
                        (None, false) => 0,
                        (None, true) => n - 1,
                        (Some(f), false) => (f + 1) % n,
                        (Some(f), true) => (f + n - 1) % n,
                    });
                }
            }
            Key::Named(k @ (NamedKey::ArrowUp | NamedKey::ArrowDown)) if d.focus.is_none() => {
                let n = d.entries.len();
                if n > 0 {
                    let cur = d.sel.unwrap_or(0);
                    d.sel = Some(if *k == NamedKey::ArrowUp { cur.saturating_sub(1) } else { (cur + 1).min(n - 1) });
                }
            }
            _ => {}
        }
        self.redraw();
    }

    pub(super) fn run_dialog_click(&mut self, h: DlgHit) {
        let anchor = self.mouse;
        let Some(d) = &mut self.run_dialog else { return };
        d.error = None;
        match h {
            DlgHit::Item(i) => {
                d.sel = Some(i);
                d.focus = None;
            }
            DlgHit::Field(f) => d.focus = Some(f),
            DlgHit::Inside => d.focus = None,
            DlgHit::Remove => {
                if let Some(i) = d.sel {
                    d.entries.remove(i);
                    d.sel = if d.entries.is_empty() { None } else { Some(i.min(d.entries.len() - 1)) };
                    d.focus = None;
                }
            }
            DlgHit::Add => {
                let mut items: Vec<(String, MenuAction)> =
                    vec![("Empty configuration".into(), MenuAction::Run(Pick::DlgAdd(0)))];
                if !d.templates.is_empty() {
                    items.push(("FROM THE PROJECT".into(), MenuAction::Header));
                    for (i, t) in d.templates.iter().enumerate().take(40) {
                        items.push((format!("{}\t{}", t.name, t.detail), MenuAction::Run(Pick::DlgAdd(i as u16 + 1))));
                    }
                }
                self.menu = Some(ContextMenu::new(anchor.0, anchor.1 + 4.0, items));
            }
            DlgHit::PyEnv => {
                let Some(e) = d.sel.and_then(|i| d.entries.get(i)) else { return };
                let mark = |on: bool| if on { "✓ " } else { "   " };
                let mut items = vec![(
                    format!("{}Project default", mark(e.python && e.environment.is_none())),
                    MenuAction::Run(Pick::DlgEnv(0)),
                )];
                for (i, env) in d.envs.iter().enumerate() {
                    let on = e.python && e.environment.as_deref() == Some(env.name.as_str());
                    items.push((format!("{}{}\t{}", mark(on), env.name, env.detail), MenuAction::Run(Pick::DlgEnv(i as u16 + 1))));
                }
                items.push((format!("{}Don't use one\tplain shell", mark(!e.python)), MenuAction::Run(Pick::DlgEnv(u16::MAX))));
                self.menu = Some(ContextMenu::new(anchor.0, anchor.1 + 4.0, items));
            }
            DlgHit::Cancel => self.run_dialog = None,
            DlgHit::Ok => {
                if self.run_dialog_save() {
                    self.run_dialog = None;
                }
            }
            DlgHit::Apply => {
                self.run_dialog_save();
            }
            DlgHit::OpenToml => {
                if self.run_dialog_save() {
                    self.run_dialog = None;
                    self.run_edit();
                }
            }
        }
        self.redraw();
    }

    /// Choices from the menus the dialog opens ("+" and the environment).
    pub(super) fn run_dialog_pick(&mut self, pick: Pick) {
        let Some(d) = &mut self.run_dialog else { return };
        match pick {
            Pick::DlgAdd(0) => {
                let n = d.entries.len() + 1;
                d.entries.push(Entry {
                    fields: [
                        TextField::selected(&format!("Unnamed{}", if n > 1 { format!(" {n}") } else { String::new() })),
                        TextField::new(""),
                        TextField::new(""),
                        TextField::new(""),
                    ],
                    python: true,
                    environment: None,
                });
                d.sel = Some(d.entries.len() - 1);
                d.focus = Some(0);
            }
            Pick::DlgAdd(i) => {
                if let Some(t) = d.templates.get(i as usize - 1) {
                    let e = entry_from(&d.root, t);
                    d.entries.push(e);
                    d.sel = Some(d.entries.len() - 1);
                    d.focus = Some(0);
                }
            }
            Pick::DlgEnv(i) => {
                let envs = d.envs.clone();
                if let Some(e) = d.sel.and_then(|s| d.entries.get_mut(s)) {
                    match i {
                        0 => {
                            e.python = true;
                            e.environment = None;
                        }
                        u16::MAX => {
                            e.python = false;
                            e.environment = None;
                        }
                        i => {
                            e.python = true;
                            e.environment = envs.get(i as usize - 1).map(|x| x.name.clone());
                        }
                    }
                }
            }
            _ => {}
        }
        self.redraw();
    }

    /// Write the entries to run.toml. False (with the reason shown) if one is wrong.
    fn run_dialog_save(&mut self) -> bool {
        let Some(d) = &mut self.run_dialog else { return false };
        let mut out = Vec::new();
        let mut names = std::collections::HashSet::new();
        for (i, e) in d.entries.iter().enumerate() {
            let mut name = e.text(0);
            if name.is_empty() {
                name = "Unnamed".into();
            }
            let base = name.clone();
            let mut k = 2;
            while !names.insert(name.clone()) {
                name = format!("{base} ({k})");
                k += 1;
            }
            let command = e.text(1);
            if command.is_empty() {
                d.sel = Some(i);
                d.focus = Some(1);
                d.error = Some(format!("“{name}” has no command"));
                return false;
            }
            let env = match parse_env(&e.text(3)) {
                Ok(v) => v,
                Err(msg) => {
                    d.sel = Some(i);
                    d.focus = Some(3);
                    d.error = Some(msg);
                    return false;
                }
            };
            let cwd = e.text(2);
            out.push(OutConfig {
                name,
                command,
                cwd: (!cwd.is_empty() && cwd != ".").then_some(cwd),
                environment: e.environment.clone().filter(|_| e.python),
                python: (!e.python).then_some(false),
                env: env.into_iter().collect(),
            });
        }
        let sel_name = d.sel.and_then(|i| out.get(i)).map(|c| c.name.clone());
        let doc = OutToml { environment: d.default_env.clone(), run: out };
        let text = match toml::to_string(&doc) {
            Ok(t) => format!(
                "# Run configurations for this project (wicterm).\n\
                 # Edit them in Run › Edit Configurations… or here by hand.\n\n{t}"
            ),
            Err(e) => {
                d.error = Some(e.to_string());
                return false;
            }
        };
        let path = d.root.join(".wicterm/run.toml");
        let new_project = self.project.is_none();
        let root = d.root.clone();
        if new_project {
            let _ = super::project::create(&root);
        }
        let _ = std::fs::create_dir_all(root.join(".wicterm"));
        if let Err(e) = std::fs::write(&path, text) {
            if let Some(d) = &mut self.run_dialog {
                d.error = Some(format!("{}: {e}", path.display()));
            }
            return false;
        }
        if new_project {
            self.project_update();
        }
        self.run_refresh(true);
        if let Some(n) = sel_name {
            self.run_select(&format!("user:{n}"));
        }
        self.toast("run configurations saved");
        true
    }

    pub(super) fn draw_run_dialog(&mut self, r: &mut Renderer, l: &Layout) {
        let Some(d) = &self.run_dialog else { return };
        r.font(FontArea::Ui);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let s = l.scale;
        let (mx, my) = if self.menu.is_some() { (-1e6, -1e6) } else { self.mouse };
        let (fg, muted, accent, bg) = (th.sb_fg, th.sb_muted, th.accent, th.sb_bg);
        let (win_w, win_h) = (r.width as f32, r.height as f32);
        let mut hits: Vec<(Rect, Hit)> = Vec::new();

        // Dim everything behind; the dialog itself.
        r.rect(0.0, 0.0, win_w, win_h, [0.0, 0.0, 0.0, 0.35]);
        hits.push((Rect { x: 0.0, y: 0.0, w: win_w, h: win_h }, Hit::RunDlg(DlgHit::Inside)));
        let w = (cw * 104.0).min(win_w - 4.0 * cw).max(cw * 60.0);
        let row = (ch * 1.9).round();
        let h = (row * 13.0).min(win_h - l.top - 2.0 * ch).max(row * 9.0);
        let x = ((win_w - w) / 2.0).round();
        let y = (l.top + (win_h - l.top - h) / 3.0).round().max(l.top + ch);
        let radius = (10.0 * s).round();
        r.shadow(x, y + 3.0 * s, w, h, radius, 14.0 * s, [0.0, 0.0, 0.0, 0.55]);
        r.rrect(x, y, w, h, radius, mix(bg, fg, 0.2));
        r.rrect(x + s, y + s, w - 2.0 * s, h - 2.0 * s, radius - s, bg);
        let pad = cw * 1.2;
        r.text(x + pad, y + (row - ch) / 2.0, "Run Configurations", fg, true, 40);
        let top = y + row;
        r.rect(x + s, top, w - 2.0 * s, s.max(1.0), mix(bg, fg, 0.1));
        let foot = y + h - row * 1.4;
        r.rect(x + s, foot, w - 2.0 * s, s.max(1.0), mix(bg, fg, 0.1));

        // Left: + − and the list.
        let lw = (w * 0.3).round();
        r.rect(x + s, top + s, lw - s, foot - top - s, mix(bg, [0.0, 0.0, 0.0, 1.0], 0.12));
        r.rect(x + lw, top, s.max(1.0), foot - top, mix(bg, fg, 0.1));
        let bsz = (ch * 1.5).round();
        let mut bx = x + cw * 0.6;
        let by = top + (cw * 0.5).round();
        for (glyph, hit, enabled) in [("+", DlgHit::Add, true), ("−", DlgHit::Remove, d.sel.is_some())] {
            let b = Rect { x: bx, y: by, w: bsz, h: bsz };
            if enabled && b.contains(mx, my) {
                r.rrect(b.x, b.y, b.w, b.h, (5.0 * s).round(), with_alpha(fg, 0.1));
            }
            r.text(b.x + (b.w - cw) / 2.0, b.y + (bsz - ch) / 2.0, glyph, if enabled { fg } else { with_alpha(muted, 0.5) }, true, 1);
            hits.push((b, Hit::RunDlg(hit)));
            bx += bsz + cw * 0.3;
        }
        let item_h = (ch * 1.5).round();
        let mut iy = by + bsz + cw * 0.5;
        let ic = self.icons(r);
        let lcols = ((lw - cw * 4.0) / cw).max(4.0) as usize;
        if d.entries.is_empty() {
            r.text(x + cw, iy + (item_h - ch) / 2.0, "No configurations.", muted, false, lcols + 2);
            r.text(x + cw, iy + item_h + (item_h - ch) / 2.0, "Click + to add one.", muted, false, lcols + 2);
        }
        for (i, e) in d.entries.iter().enumerate() {
            if iy + item_h > foot {
                break;
            }
            let rect = Rect { x: x + cw * 0.4, y: iy, w: lw - cw * 0.8, h: item_h };
            let on = d.sel == Some(i);
            if on {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * s).round(), if d.focus.is_none() { accent } else { th.sb_active });
            } else if rect.contains(mx, my) {
                r.rrect(rect.x, rect.y, rect.w, rect.h, (5.0 * s).round(), with_alpha(fg, 0.07));
            }
            let ty = iy + (item_h - ch) / 2.0;
            let (g, gc) = ic.file(if e.python { "x.py" } else { "x.sh" });
            let text_c = if on && d.focus.is_none() { bg } else { fg };
            r.text(rect.x + cw * 0.6, ty, g, if on && d.focus.is_none() { bg } else { gc.map(parse_color).unwrap_or(muted) }, false, 1);
            let name = e.text(0);
            r.text(rect.x + cw * 2.8, ty, if name.is_empty() { "Unnamed" } else { &name }, text_c, false, lcols);
            hits.push((rect, Hit::RunDlg(DlgHit::Item(i))));
            iy += item_h;
        }

        // Right: the selected configuration's fields.
        let fx = x + lw + pad;
        let label_w = cw * 23.0;
        let box_x = fx + label_w;
        let box_w = x + w - pad - box_x;
        let box_cols = ((box_w - cw * 1.4) / cw).max(4.0) as usize;
        let field_h = (ch * 1.55).round();
        let mut fy = top + row * 0.5;
        if let Some(e) = d.sel.and_then(|i| d.entries.get(i)) {
            let hints = ["", "e.g. uvicorn app.main:app --reload", "relative to the project (empty = root)", "KEY=value; OTHER=value"];
            for (k, label) in FIELDS.iter().enumerate() {
                let ty = fy + (field_h - ch) / 2.0;
                r.text(fx, ty, label, muted, false, 22);
                let b = Rect { x: box_x, y: fy, w: box_w, h: field_h };
                let focused = d.focus == Some(k as u8);
                r.rrect(b.x, b.y, b.w, b.h, (5.0 * s).round(), if focused { accent } else { mix(bg, fg, 0.16) });
                r.rrect(b.x + s, b.y + s, b.w - 2.0 * s, b.h - 2.0 * s, (5.0 * s).round() - s, mix(bg, [0.0, 0.0, 0.0, 1.0], 0.2));
                let tx = b.x + cw * 0.7;
                if focused {
                    e.fields[k].draw(r, tx, ty, box_cols, fg, accent, false);
                } else {
                    let t = e.fields[k].text();
                    if t.is_empty() {
                        r.text(tx, ty, hints[k], with_alpha(muted, 0.6), false, box_cols);
                    } else {
                        r.text(tx, ty, &t, fg, false, box_cols);
                    }
                }
                hits.push((b, Hit::RunDlg(DlgHit::Field(k as u8))));
                fy += field_h + ch * 0.6;
            }
            // Python environment: a drop-down.
            let ty = fy + (field_h - ch) / 2.0;
            r.text(fx, ty, "Python environment", muted, false, 22);
            let label = match (&e.environment, e.python) {
                (_, false) => "Don't use one".to_string(),
                (Some(n), true) => n.clone(),
                (None, true) => {
                    let def = self.run.env.clone().unwrap_or_else(|| "System".into());
                    format!("Project default ({def})")
                }
            };
            let b = Rect { x: box_x, y: fy, w: (cw * (label.chars().count() as f32 + 5.0)).min(box_w), h: field_h };
            let over = b.contains(mx, my);
            r.rrect(b.x, b.y, b.w, b.h, (5.0 * s).round(), if over { with_alpha(fg, 0.14) } else { with_alpha(fg, 0.08) });
            r.text(b.x + cw * 0.7, ty, &label, fg, false, box_cols);
            r.text(b.x + b.w - cw * 1.6, ty, "▾", muted, false, 1);
            hits.push((b, Hit::RunDlg(DlgHit::PyEnv)));
            fy += field_h + ch * 1.2;

            // What will be typed in the terminal.
            if let Some(c) = self.run_dialog_preview(e) {
                r.text(fx, fy, "Runs", muted, false, 22);
                let mut line = c;
                let mut ly = fy;
                let cols = ((x + w - pad - box_x) / cw) as usize;
                // Wrap the preview over up to three lines.
                for _ in 0..3 {
                    if line.is_empty() || ly + ch > foot - ch * 0.3 {
                        break;
                    }
                    let cut = line.char_indices().nth(cols).map(|(i, _)| i).unwrap_or(line.len());
                    r.text(box_x, ly, &line[..cut], mix(fg, muted, 0.4), false, cols);
                    line = line[cut..].to_string();
                    ly += ch * 1.15;
                }
            }
        } else {
            r.text(fx, fy, "Select a configuration, or add one with +.", muted, false, 60);
        }

        // Footer: error, run.toml, Cancel / Apply / OK.
        let bh = (ch * 1.6).round();
        let byy = foot + (y + h - foot - bh) / 2.0;
        let mut rx = x + w - pad;
        for (label, hit, primary) in [("OK", DlgHit::Ok, true), ("Apply", DlgHit::Apply, false), ("Cancel", DlgHit::Cancel, false)] {
            let bw = cw * (label.chars().count() as f32 + 4.0).max(9.0);
            let b = Rect { x: rx - bw, y: byy, w: bw, h: bh };
            let over = b.contains(mx, my);
            let fill = if primary { if over { mix(accent, fg, 0.15) } else { accent } } else if over { with_alpha(fg, 0.16) } else { with_alpha(fg, 0.09) };
            r.rrect(b.x, b.y, b.w, b.h, (6.0 * s).round(), fill);
            let tc = if primary { bg } else { fg };
            r.text(b.x + (b.w - cw * label.chars().count() as f32) / 2.0, byy + (bh - ch) / 2.0, label, tc, primary, 10);
            hits.push((b, Hit::RunDlg(hit)));
            rx = b.x - cw * 0.8;
        }
        let ty = byy + (bh - ch) / 2.0;
        if let Some(err) = &d.error {
            let room = ((rx - x - pad) / cw).max(4.0) as usize;
            r.text(x + pad, ty, err, th.ansi[1], false, room);
        } else {
            let label = "Edit run.toml…";
            let b = Rect { x: x + pad, y: byy, w: cw * (label.chars().count() as f32 + 1.0), h: bh };
            let over = b.contains(mx, my);
            r.text(b.x, ty, label, if over { fg } else { muted }, false, 20);
            hits.push((b, Hit::RunDlg(DlgHit::OpenToml)));
        }
        self.hits.extend(hits);
    }

    /// The command line an entry would type, with the environment it would use.
    fn run_dialog_preview(&self, e: &Entry) -> Option<String> {
        let d = self.run_dialog.as_ref()?;
        let command = e.text(1);
        if command.is_empty() {
            return None;
        }
        let cwd = e.text(2);
        let c = RunConfig {
            id: String::new(),
            name: e.text(0),
            command,
            cwd: if cwd.is_empty() { d.root.clone() } else { d.root.join(cwd) },
            env: parse_env(&e.text(3)).unwrap_or_default(),
            kind: run::Kind::Shell,
            python: e.python,
            detail: String::new(),
            environment: e.environment.clone(),
        };
        let env = c
            .environment
            .as_ref()
            .and_then(|n| d.envs.iter().find(|x| &x.name == n))
            .or_else(|| self.run.env.as_ref().and_then(|n| d.envs.iter().find(|x| &x.name == n)));
        Some(run::command_line(&c, env))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_parsing() {
        assert_eq!(parse_env("A=1; B = two words ;").unwrap(), vec![("A".into(), "1".into()), ("B".into(), "two words".into())]);
        assert!(parse_env("nope").is_err());
        assert!(parse_env("A-B=1").is_err());
    }

    #[test]
    fn saved_toml_loads_back() {
        let root = std::env::temp_dir().join(format!("wicterm-rundlg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".wicterm")).unwrap();
        let doc = OutToml {
            environment: Some(".venv".into()),
            run: vec![OutConfig {
                name: "api".into(),
                command: "uvicorn app.main:app --reload".into(),
                cwd: Some("backend".into()),
                environment: Some("uv".into()),
                python: None,
                env: [("PORT".to_string(), "8000".to_string())].into_iter().collect(),
            }],
        };
        std::fs::write(root.join(".wicterm/run.toml"), toml::to_string(&doc).unwrap()).unwrap();
        let (env, configs) = run::load_user(&root);
        assert_eq!(env.as_deref(), Some(".venv"));
        let c = &configs[0];
        assert_eq!((c.name.as_str(), c.cwd.clone(), c.environment.as_deref()), ("api", root.join("backend"), Some("uv")));
        assert_eq!(c.env, vec![("PORT".to_string(), "8000".to_string())]);
        assert!(c.python);
        let _ = std::fs::remove_dir_all(&root);
    }
}
