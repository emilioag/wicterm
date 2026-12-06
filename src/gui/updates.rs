//! New versions in the window: a background check at startup and every six
//! hours (as `[updates]` in the config says), an "↑ 0.2.0" button in the
//! sidebar's icon bar when one is available, and the palette commands
//! "Check for Updates" / "Update to Latest Version".

use super::*;
use crate::update::{self, Release};

const EVERY: Duration = Duration::from_secs(6 * 3600);

#[derive(Debug)]
pub enum UpdateEvent {
    Checked { result: Result<Release, String>, manual: bool },
    Progress(String),
    Installed(Result<PathBuf, String>),
}

#[derive(Default)]
pub struct Updates {
    /// A newer release worth showing.
    pub available: Option<Release>,
    pub busy: bool,
    pub next_check: Option<Instant>,
    /// Version already announced with a toast (announce once).
    announced: Option<update::Version>,
    /// "Update" was asked before the check finished: install once it does.
    install_after_check: bool,
}

impl App {
    /// Called every second: start the periodic check when it is due.
    pub(super) fn update_tick(&mut self) {
        if !self.cfg.updates.check || self.updates.busy {
            return;
        }
        let now = Instant::now();
        let due = *self.updates.next_check.get_or_insert(now + Duration::from_secs(8));
        if now >= due {
            self.updates.next_check = Some(now + EVERY);
            self.check_updates(false);
        }
    }

    pub(super) fn check_updates(&mut self, manual: bool) {
        if self.updates.busy {
            return;
        }
        self.updates.busy = true;
        if manual {
            self.toast("checking for updates…");
        }
        let repo = self.cfg.updates.repo.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = update::latest(&repo).map_err(|e| format!("{e:#}"));
            let _ = proxy.send_event(UserEvent::Update(UpdateEvent::Checked { result, manual }));
        });
    }

    pub(super) fn on_update(&mut self, ev: UpdateEvent) {
        match ev {
            UpdateEvent::Checked { result, manual } => {
                self.updates.busy = false;
                match result {
                    Ok(rel) => {
                        let cur = update::current();
                        match update::level(cur, rel.version) {
                            Some(lvl) if manual || lvl >= self.cfg.updates.notify => {
                                let v = rel.version;
                                self.updates.available = Some(rel);
                                if manual || self.updates.announced != Some(v) {
                                    self.updates.announced = Some(v);
                                    self.toast(format!("Wicterm {} is available · click ↑ in the sidebar or ⇧⌘P › Update", update::fmt(v)));
                                }
                                if std::mem::take(&mut self.updates.install_after_check) {
                                    self.start_update();
                                }
                            }
                            Some(_) => self.updates.available = None, // below the notify level
                            None => {
                                self.updates.available = None;
                                if manual {
                                    self.toast(format!("Wicterm {} is up to date", update::fmt(cur)));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        log::warn!("update check: {e}");
                        if manual {
                            self.toast(format!("update check failed: {e}"));
                        }
                    }
                }
                self.updates.install_after_check = false;
            }
            UpdateEvent::Progress(s) => self.toast(s),
            UpdateEvent::Installed(res) => {
                self.updates.busy = false;
                match res {
                    Ok(bundle) => {
                        let v = self.updates.available.take().map(|r| update::fmt(r.version)).unwrap_or_default();
                        let restart = self.ask(
                            &format!("Wicterm {v} is installed"),
                            "Restart now to use it? Your sessions keep running.",
                            "Restart",
                            "Later",
                        );
                        if restart {
                            update::relaunch_after_exit(&bundle, std::process::id());
                            self.pending_action = Some("quit".into());
                        } else {
                            self.toast(format!("Wicterm {v} will start next time you open it"));
                        }
                    }
                    Err(e) => self.toast(format!("update failed: {e}")),
                }
            }
        }
        self.redraw();
    }

    /// Install the available release (asks first). Checks first if needed.
    pub(super) fn start_update(&mut self) {
        if self.updates.busy {
            self.toast("an update is already in progress");
            return;
        }
        let Some(rel) = self.updates.available.clone() else {
            self.updates.install_after_check = true;
            self.check_updates(true);
            return;
        };
        let v = update::fmt(rel.version);
        let Some(bundle) = update::bundle_path() else {
            self.toast(format!("this wicterm is not running from Wicterm.app · opening the {v} release page"));
            let _ = std::process::Command::new("open").arg(&rel.page).spawn();
            return;
        };
        let ok = self.ask(
            &format!("Update Wicterm to {v}?"),
            &format!(
                "It is downloaded from GitHub ({}), checked and installed in place of {}. You are on {}.",
                self.cfg.updates.repo,
                bundle.display(),
                update::fmt(update::current())
            ),
            "Update",
            "Cancel",
        );
        if !ok {
            return;
        }
        self.updates.busy = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let p = proxy.clone();
            let step = move |s: &str| {
                let _ = p.send_event(UserEvent::Update(UpdateEvent::Progress(s.to_string())));
            };
            let res = update::install(&rel, &bundle, &step).map(|_| bundle).map_err(|e| format!("{e:#}"));
            let _ = proxy.send_event(UserEvent::Update(UpdateEvent::Installed(res)));
        });
    }

    /// Native two-button alert. True for `ok`.
    fn ask(&mut self, title: &str, desc: &str, ok: &str, cancel: &str) -> bool {
        let mut d = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Info)
            .set_title(title)
            .set_description(desc)
            .set_buttons(rfd::MessageButtons::OkCancelCustom(ok.into(), cancel.into()));
        if let Some(w) = &self.window {
            d = d.set_parent(w.as_ref());
        }
        let r = d.show();
        self.mods = ModifiersState::empty();
        matches!(r, rfd::MessageDialogResult::Ok) || matches!(&r, rfd::MessageDialogResult::Custom(s) if s == ok)
    }
}
