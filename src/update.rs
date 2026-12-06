//! Self-update from GitHub releases.
//!
//! Looks up the latest release of `updates.repo`, compares versions, and
//! replaces the running Wicterm.app with the release's .zip after checking it
//! against SHA256SUMS.txt. Uses `curl`, `shasum`, `ditto` and `plutil`, which
//! macOS ships. A token (GH_TOKEN, GITHUB_TOKEN or `gh auth token`) is sent to
//! api.github.com when available, so private repositories work too.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

pub type Version = (u64, u64, u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Patch,
    Minor,
    Major,
}

#[derive(Debug, Clone)]
pub struct Asset {
    pub name: String,
    /// API url: downloads with `Accept: application/octet-stream` (works for private repos).
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct Release {
    pub version: Version,
    pub tag: String,
    pub notes: String,
    pub page: String,
    pub zip: Option<Asset>,
    pub sums: Option<Asset>,
}

pub fn parse(s: &str) -> Option<Version> {
    let s = s.trim().trim_start_matches('v');
    let core = s.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((it.next()??, it.next().flatten().unwrap_or(0), it.next().flatten().unwrap_or(0)))
}

pub fn fmt(v: Version) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

/// The running version (WICTERM_UPDATE_CURRENT overrides it, for testing).
pub fn current() -> Version {
    std::env::var("WICTERM_UPDATE_CURRENT")
        .ok()
        .and_then(|v| parse(&v))
        .unwrap_or_else(|| parse(env!("CARGO_PKG_VERSION")).unwrap_or((0, 0, 0)))
}

/// How big a step `new` is from `cur`; None if it is not newer.
pub fn level(cur: Version, new: Version) -> Option<Level> {
    if new <= cur {
        None
    } else if new.0 != cur.0 {
        Some(Level::Major)
    } else if new.1 != cur.1 {
        Some(Level::Minor)
    } else {
        Some(Level::Patch)
    }
}

fn token() -> Option<String> {
    for k in ["WICTERM_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(t) = std::env::var(k) {
            if !t.trim().is_empty() {
                return Some(t.trim().to_string());
            }
        }
    }
    // A GUI app does not get the shell's PATH: look in the usual places too.
    for gh in ["gh", "/opt/homebrew/bin/gh", "/usr/local/bin/gh"] {
        if let Ok(out) = Command::new(gh).args(["auth", "token"]).output() {
            let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() && !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

fn curl(url: &str, accept: &str, out: Option<&Path>) -> Result<Vec<u8>> {
    let mut c = Command::new("curl");
    c.args(["-fsSL", "--retry", "2", "--max-time", "600", "-H", &format!("Accept: {accept}"), "-H", "User-Agent: wicterm-updater"]);
    c.args(["-H", "X-GitHub-Api-Version: 2022-11-28"]);
    if let Some(t) = token() {
        // curl drops this header when GitHub redirects the download to its CDN.
        c.args(["-H", &format!("Authorization: Bearer {t}")]);
    }
    if let Some(p) = out {
        c.arg("-o").arg(p);
    }
    c.arg(url);
    let o = c.output().context("running curl")?;
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
        if err.contains("404") {
            bail!("no release found at {url} (private repository without a GitHub token?)");
        }
        bail!("download failed: {err}");
    }
    Ok(o.stdout)
}

/// The latest published release of `repo` ("owner/name").
pub fn latest(repo: &str) -> Result<Release> {
    let body = curl(&format!("https://api.github.com/repos/{repo}/releases/latest"), "application/vnd.github+json", None)?;
    let v: Value = serde_json::from_slice(&body).context("reading GitHub's answer")?;
    let tag = v["tag_name"].as_str().ok_or_else(|| anyhow!("release without a tag"))?.to_string();
    let version = parse(&tag).ok_or_else(|| anyhow!("tag {tag} is not a version"))?;
    let assets: Vec<Asset> = v["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| Some(Asset { name: x["name"].as_str()?.to_string(), url: x["url"].as_str()?.to_string() }))
                .collect()
        })
        .unwrap_or_default();
    let zip = assets.iter().find(|a| a.name.starts_with("Wicterm-") && a.name.ends_with("-macos-universal.zip")).cloned();
    let sums = assets.iter().find(|a| a.name == "SHA256SUMS.txt").cloned();
    Ok(Release {
        version,
        tag,
        notes: v["body"].as_str().unwrap_or("").to_string(),
        page: v["html_url"].as_str().unwrap_or("").to_string(),
        zip,
        sums,
    })
}

/// The Wicterm.app the running binary belongs to, if any.
pub fn bundle_path() -> Option<PathBuf> {
    let exe = std::fs::canonicalize(std::env::current_exe().ok()?).ok()?;
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    (macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && app.extension()? == "app").then(|| app.to_path_buf())
}

fn sha256(p: &Path) -> Result<String> {
    let o = Command::new("shasum").args(["-a", "256"]).arg(p).output()?;
    let s = String::from_utf8_lossy(&o.stdout);
    s.split_whitespace().next().map(str::to_string).ok_or_else(|| anyhow!("shasum failed"))
}

/// Download `rel` and put it in place of `bundle`. `step` reports progress.
pub fn install(rel: &Release, bundle: &Path, step: &dyn Fn(&str)) -> Result<()> {
    let zip = rel.zip.as_ref().ok_or_else(|| anyhow!("release {} has no macOS .zip", rel.tag))?;
    let sums = rel.sums.as_ref().ok_or_else(|| anyhow!("release {} has no SHA256SUMS.txt", rel.tag))?;
    let parent = bundle.parent().ok_or_else(|| anyhow!("bad app path"))?;
    // Work next to the app (same volume), so the final swap is two renames.
    let tmp = parent.join(format!(".wicterm-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).with_context(|| format!("cannot write to {}", parent.display()))?;
    let res = (|| -> Result<()> {
        step(&format!("downloading {}…", fmt(rel.version)));
        let zpath = tmp.join(&zip.name);
        curl(&zip.url, "application/octet-stream", Some(&zpath))?;
        let sum_text = String::from_utf8(curl(&sums.url, "application/octet-stream", None)?)?;
        let want = sum_text
            .lines()
            .find(|l| l.split_whitespace().nth(1).map(|n| n.trim_start_matches('*')) == Some(zip.name.as_str()))
            .and_then(|l| l.split_whitespace().next())
            .ok_or_else(|| anyhow!("{} is not listed in SHA256SUMS.txt", zip.name))?;
        step("checking the download…");
        if sha256(&zpath)? != want {
            bail!("checksum mismatch for {}: the download is corrupt", zip.name);
        }
        let out = tmp.join("new");
        let st = Command::new("ditto").args(["-x", "-k"]).arg(&zpath).arg(&out).status()?;
        if !st.success() {
            bail!("could not unpack {}", zip.name);
        }
        let new_app = out.join("Wicterm.app");
        let plist = new_app.join("Contents/Info.plist");
        let o = Command::new("plutil").args(["-extract", "CFBundleShortVersionString", "raw"]).arg(&plist).output()?;
        let got = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if parse(&got) != Some(rel.version) {
            bail!("the downloaded app says version {got:?}, expected {}", fmt(rel.version));
        }
        let _ = Command::new("xattr").args(["-dr", "com.apple.quarantine"]).arg(&new_app).status();
        step("installing…");
        let old = tmp.join("old.app");
        std::fs::rename(bundle, &old).with_context(|| format!("cannot replace {}", bundle.display()))?;
        if let Err(e) = std::fs::rename(&new_app, bundle) {
            let _ = std::fs::rename(&old, bundle); // put the old one back
            return Err(e).with_context(|| format!("cannot install into {}", bundle.display()));
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    res
}

/// Start `bundle` once process `pid` has exited (gives up after two minutes).
pub fn relaunch_after_exit(bundle: &Path, pid: u32) {
    let script = format!(
        "for i in $(seq 1 600); do kill -0 {pid} 2>/dev/null || break; sleep 0.2; done; kill -0 {pid} 2>/dev/null || open \"$0\"",
    );
    let _ = Command::new("sh").arg("-c").arg(script).arg(bundle).spawn();
}

/// `wicterm update [--check]`
pub fn cli(args: &[String], repo: &str) -> Result<()> {
    let check_only = args.iter().any(|a| a == "--check" || a == "-c");
    let cur = current();
    println!("installed: {}", fmt(cur));
    let rel = latest(repo)?;
    println!("latest:    {} ({})", fmt(rel.version), rel.page);
    let Some(lvl) = level(cur, rel.version) else {
        println!("Wicterm is up to date.");
        return Ok(());
    };
    println!("A {} update is available.", format!("{lvl:?}").to_lowercase());
    let notes: Vec<&str> = rel.notes.lines().filter(|l| !l.trim().is_empty()).take(12).collect();
    if !notes.is_empty() {
        println!("\n{}\n", notes.join("\n"));
    }
    if check_only {
        return Ok(());
    }
    let Some(bundle) = bundle_path() else {
        bail!("this wicterm is not inside Wicterm.app; download the new version from {}", rel.page);
    };
    install(&rel, &bundle, &|s| println!("{s}"))?;
    println!("Updated {} to {}. Quit and reopen Wicterm to use it.", bundle.display(), fmt(rel.version));
    println!("Running sessions keep the old daemon until `wicterm kill-server` (which closes them).");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse("v0.1.1"), Some((0, 1, 1)));
        assert_eq!(parse("1.2"), Some((1, 2, 0)));
        assert_eq!(parse("v2.0.0-beta.1"), Some((2, 0, 0)));
        assert_eq!(parse("main"), None);
        assert_eq!(level((0, 1, 0), (0, 1, 1)), Some(Level::Patch));
        assert_eq!(level((0, 1, 9), (0, 2, 0)), Some(Level::Minor));
        assert_eq!(level((0, 9, 0), (1, 0, 0)), Some(Level::Major));
        assert_eq!(level((0, 1, 1), (0, 1, 1)), None);
        assert_eq!(level((0, 2, 0), (0, 1, 5)), None);
        assert!(Level::Patch < Level::Minor && Level::Minor < Level::Major);
    }
}
