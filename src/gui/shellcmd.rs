//! The `wicterm` command in the user's PATH. The app links
//! `/Applications/Wicterm.app/Contents/MacOS/wicterm` into a writable folder
//! of the login shell's PATH when it starts (and again after it moves or is
//! updated), so `wicterm` works in any terminal. A `wicterm` that is not a
//! link to an app bundle (cargo install, a script) is left alone.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What `ensure` did.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// `wicterm` already runs this app (or the user's own wicterm).
    Present(PathBuf),
    /// A link was created or fixed.
    Linked(PathBuf),
    /// Not running from an app bundle (a development build).
    NotBundled,
    /// No PATH folder is writable without an administrator password.
    NoWritableDir,
}

/// The running binary, if it is inside an app bundle.
fn bundled_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    exe.to_string_lossy().contains(".app/Contents/MacOS/").then_some(exe)
}

/// The login shell's PATH folders, in order (no guesses added).
fn shell_path() -> Vec<PathBuf> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let out = Command::new(shell)
        .args(["-l", "-c", "printf '%s' \"$PATH\""])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .filter(|s| s.contains('/'))
        .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default());
    let mut dirs: Vec<PathBuf> = Vec::new();
    for d in out.split(':').filter(|d| d.starts_with('/')) {
        let d = PathBuf::from(d);
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs
}

fn writable(dir: &Path) -> bool {
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()) else { return false };
    dir.is_dir() && unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0
}

/// A link wicterm made earlier (to some Wicterm.app), or one whose target is gone.
fn ours_or_dangling(target: &Path) -> bool {
    target.to_string_lossy().ends_with(".app/Contents/MacOS/wicterm") || !target.exists()
}

/// Decide, without touching anything, where the link should go.
/// `dirs` is the PATH in order; `exe` the app's binary.
fn plan(dirs: &[PathBuf], exe: &Path, can_write: impl Fn(&Path) -> bool) -> Result<Option<PathBuf>, Outcome> {
    // The first `wicterm` on the PATH is the one the shell runs.
    for d in dirs {
        let p = d.join("wicterm");
        match std::fs::read_link(&p) {
            Ok(t) => {
                let t = if t.is_absolute() { t } else { d.join(t) };
                if t.canonicalize().ok().as_deref() == Some(exe) {
                    return Err(Outcome::Present(p));
                }
                if ours_or_dangling(&t) && can_write(d) {
                    return Ok(Some(p));
                }
                return Err(Outcome::Present(p));
            }
            Err(_) if p.exists() => return Err(Outcome::Present(p)),
            Err(_) => {}
        }
    }
    // None yet: the preferred writable folder that is on the PATH.
    let home = dirs::home_dir().unwrap_or_default();
    let preferred = [
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        home.join(".local/bin"),
        home.join("bin"),
    ];
    let pick = preferred.iter().filter(|p| dirs.contains(p)).chain(dirs.iter().filter(|d| d.starts_with(&home))).find(|d| can_write(d));
    match pick {
        Some(d) => Ok(Some(d.join("wicterm"))),
        None => Err(Outcome::NoWritableDir),
    }
}

/// Make `wicterm` in the shell run this app, if it can be done without a password.
pub fn ensure() -> Outcome {
    let Some(exe) = bundled_exe() else { return Outcome::NotBundled };
    match plan(&shell_path(), &exe, writable) {
        Err(o) => o,
        Ok(None) => Outcome::NoWritableDir,
        Ok(Some(link)) => {
            let _ = std::fs::remove_file(&link);
            match std::os::unix::fs::symlink(&exe, &link) {
                Ok(()) => Outcome::Linked(link),
                Err(_) => Outcome::NoWritableDir,
            }
        }
    }
}

/// `ensure`, falling back to /usr/local/bin with the administrator password
/// (macOS asks for it). For the palette command; returns a message.
pub fn install() -> String {
    match ensure() {
        Outcome::Present(p) => format!("`wicterm` is already in PATH ({})", p.display()),
        Outcome::Linked(p) => format!("Installed `wicterm` in PATH ({})", p.display()),
        Outcome::NotBundled => "Only the installed Wicterm.app can install the `wicterm` command".into(),
        Outcome::NoWritableDir => {
            let Some(exe) = bundled_exe() else { return "Wicterm.app not found".into() };
            let sh = format!("mkdir -p /usr/local/bin && ln -sf '{}' /usr/local/bin/wicterm", exe.display().to_string().replace('\'', "'\\''"));
            let script = format!("do shell script \"{}\" with administrator privileges", sh.replace('\\', "\\\\").replace('"', "\\\""));
            match Command::new("osascript").args(["-e", &script]).stdin(Stdio::null()).stderr(Stdio::null()).status() {
                Ok(s) if s.success() => "Installed `wicterm` in PATH (/usr/local/bin/wicterm)".into(),
                _ => "`wicterm` was not installed in PATH".into(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wicterm-shellcmd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn links_into_first_writable_preferred_dir_and_respects_own_wicterm() {
        let root = tmp("plan");
        let app = root.join("Wicterm.app/Contents/MacOS");
        std::fs::create_dir_all(&app).unwrap();
        let exe = app.join("wicterm");
        std::fs::write(&exe, "").unwrap();
        let exe = exe.canonicalize().unwrap();
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let dirs = vec![a.clone(), b.clone()];
        let only_b = |d: &Path| d == b.as_path();
        // Nothing yet and no preferred folder: none of them are under home, so no pick.
        assert!(matches!(plan(&dirs, &exe, only_b), Err(Outcome::NoWritableDir)));
        // Our link elsewhere (an old app location) is replaced.
        std::os::unix::fs::symlink("/gone/Wicterm.app/Contents/MacOS/wicterm", b.join("wicterm")).unwrap();
        assert_eq!(plan(&dirs, &exe, only_b), Ok(Some(b.join("wicterm"))));
        // A link to this app: nothing to do.
        std::fs::remove_file(b.join("wicterm")).unwrap();
        std::os::unix::fs::symlink(&exe, b.join("wicterm")).unwrap();
        assert!(matches!(plan(&dirs, &exe, only_b), Err(Outcome::Present(_))));
        // The user's own wicterm earlier in PATH wins.
        std::fs::write(a.join("wicterm"), "#!/bin/sh").unwrap();
        assert_eq!(plan(&dirs, &exe, only_b), Err(Outcome::Present(a.join("wicterm"))));
        let _ = std::fs::remove_dir_all(&root);
    }
}
