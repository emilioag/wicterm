//! Docker as a run environment, like IntelliJ's Docker / Compose interpreters.
//!
//! * Detection: services of compose.yaml built from a Dockerfile that uses
//!   Python, or a lone Dockerfile.
//! * Running: `docker compose run` (or build + `docker run`) with the project
//!   mounted over the image's WORKDIR (keeping the image's .venv), the
//!   configuration's folder as working dir, its ports published and servers
//!   told to listen on 0.0.0.0.
//! * Editor: the container's site-packages are copied to a local cache and
//!   handed to the language server, with a small interpreter shim that
//!   answers pyright's questions (Python version, sys.path) the way the
//!   container's interpreter would.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub root: PathBuf,
    /// A compose service (else a lone Dockerfile, built as `image`).
    pub compose: bool,
    pub service: String,
    pub image: String,
    pub dockerfile: PathBuf,
    /// Project folder inside the container.
    pub workdir: String,
    /// The project is not mounted by compose: mount it ourselves.
    pub mount: bool,
    /// The service publishes ports itself (compose `ports:`).
    pub has_ports: bool,
    /// Ports the image exposes (EXPOSE).
    pub expose: Vec<u16>,
}

#[derive(Default, Debug)]
struct Service {
    name: String,
    build: Option<PathBuf>,
    dockerfile: Option<String>,
    inline: Option<String>,
    workdir: Option<String>,
    ports: bool,
    /// Container path the project folder (".") is mounted at.
    mount: Option<String>,
}

fn indent(l: &str) -> usize {
    l.len() - l.trim_start().len()
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let s = match s.find(" #") {
        Some(i) => s[..i].trim(),
        None => s,
    };
    s.trim_matches(|c| c == '"' || c == '\'').to_string()
}

/// `["a", "b"]` → items.
fn inline_list(v: &str) -> Vec<String> {
    let v = v.trim();
    let v = v.split(" #").next().unwrap_or(v).trim();
    v.strip_prefix('[')
        .and_then(|x| x.strip_suffix(']'))
        .map(|x| x.split(',').map(unquote).filter(|x| !x.is_empty()).collect())
        .unwrap_or_default()
}

fn project_mount(volume: &str) -> Option<String> {
    let mut parts = volume.splitn(3, ':');
    let (host, cont) = (parts.next()?, parts.next()?);
    matches!(host, "." | "./" | "${PWD}" | "$PWD").then(|| cont.trim_end_matches('/').to_string())
}

/// Just enough YAML for compose files: services and the keys we need.
fn parse_compose(text: &str, dir: &Path) -> Vec<Service> {
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = lines.iter().position(|l| l.trim_end().starts_with("services:") && indent(l) == 0) else {
        return Vec::new();
    };
    let mut out: Vec<Service> = Vec::new();
    let (mut svc_ind, mut prop_ind) = (None, None);
    let mut key = String::new();
    let mut inline_ind: Option<usize> = None;
    for l in &lines[start + 1..] {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') {
            if inline_ind.is_some() {
                if let Some(s) = out.last_mut() {
                    s.inline.get_or_insert_with(String::new).push('\n');
                }
            }
            continue;
        }
        let ind = indent(l);
        if ind == 0 {
            break;
        }
        if let Some(k) = inline_ind {
            if ind > k {
                if let Some(s) = out.last_mut() {
                    let buf = s.inline.get_or_insert_with(String::new);
                    buf.push_str(t);
                    buf.push('\n');
                }
                continue;
            }
            inline_ind = None;
        }
        let si = *svc_ind.get_or_insert(ind);
        if ind == si {
            out.push(Service { name: unquote(t.trim_end_matches(':')), ..Default::default() });
            prop_ind = None;
            key.clear();
            continue;
        }
        let Some(s) = out.last_mut() else { continue };
        let pi = *prop_ind.get_or_insert(ind);
        let (k, v) = t.split_once(':').map(|(k, v)| (k.trim(), v.trim())).unwrap_or((t, ""));
        if ind == pi {
            key = k.to_string();
            match k {
                "build" => {
                    s.build = Some(if v.is_empty() { dir.to_path_buf() } else { dir.join(unquote(v)) });
                }
                "working_dir" => s.workdir = Some(unquote(v)),
                "ports" => s.ports = !v.is_empty() && v != "[]" || s.ports,
                "volumes" => {
                    if let Some(m) = inline_list(v).iter().find_map(|x| project_mount(x)) {
                        s.mount = Some(m);
                    }
                }
                _ => {}
            }
            continue;
        }
        match key.as_str() {
            "build" => match k {
                "context" => s.build = Some(dir.join(unquote(v))),
                "dockerfile" => s.dockerfile = Some(unquote(v)),
                "dockerfile_inline" => {
                    inline_ind = Some(ind);
                    if !v.starts_with('|') && !v.starts_with('>') && !v.is_empty() {
                        s.inline = Some(unquote(v));
                    }
                }
                _ => {}
            },
            "ports" if t.starts_with('-') => s.ports = true,
            "volumes" if t.starts_with('-') => {
                if let Some(m) = project_mount(&unquote(t.trim_start_matches('-'))) {
                    s.mount = Some(m);
                }
            }
            _ => {}
        }
    }
    out
}

/// (uses Python, last WORKDIR, EXPOSEd ports) of a Dockerfile.
fn dockerfile_info(text: &str) -> (bool, Option<String>, Vec<u16>) {
    let lower = text.to_lowercase();
    let python = lower.contains("python") || lower.contains("pip install") || lower.contains("uv sync");
    let mut workdir = None;
    let mut expose = Vec::new();
    for l in text.lines() {
        let t = l.trim();
        let (cmd, rest) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
        match cmd.to_uppercase().as_str() {
            "WORKDIR" => {
                let w = unquote(rest);
                workdir = Some(match (&workdir, w.starts_with('/')) {
                    (Some(prev), false) => format!("{}/{w}", String::from(prev).trim_end_matches('/')),
                    _ => w,
                });
            }
            "EXPOSE" => expose.extend(rest.split_whitespace().filter_map(|p| p.split('/').next()?.parse::<u16>().ok())),
            _ => {}
        }
    }
    (python, workdir, expose)
}

pub fn compose_file(root: &Path) -> Option<PathBuf> {
    ["compose.yaml", "compose.yml", "docker-compose.yml", "docker-compose.yaml"].iter().map(|n| root.join(n)).find(|p| p.is_file())
}

fn image_name(root: &Path) -> String {
    let base: String = root
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    format!("wicterm-{}:dev", if base.is_empty() { "project".into() } else { base })
}

/// Python environments offered by Docker in this project.
pub fn detect(root: &Path) -> Vec<Target> {
    let mut out = Vec::new();
    if let Some(file) = compose_file(root) {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        for s in parse_compose(&text, root) {
            let Some(ctx) = &s.build else { continue };
            let df = ctx.join(s.dockerfile.as_deref().unwrap_or("Dockerfile"));
            let text = s.inline.clone().unwrap_or_else(|| std::fs::read_to_string(&df).unwrap_or_default());
            let (python, wd, expose) = dockerfile_info(&text);
            if !python {
                continue;
            }
            let workdir = s.mount.clone().or(s.workdir.clone()).or(wd).unwrap_or_else(|| "/app".into());
            out.push(Target {
                root: root.to_path_buf(),
                compose: true,
                service: s.name.clone(),
                image: String::new(),
                dockerfile: df,
                workdir,
                mount: s.mount.is_none(),
                has_ports: s.ports,
                expose,
            });
        }
    }
    if out.is_empty() && compose_file(root).is_none() {
        let df = root.join("Dockerfile");
        if let Ok(text) = std::fs::read_to_string(&df) {
            let (python, wd, expose) = dockerfile_info(&text);
            if python {
                out.push(Target {
                    root: root.to_path_buf(),
                    compose: false,
                    service: "Dockerfile".into(),
                    image: image_name(root),
                    dockerfile: df,
                    workdir: wd.unwrap_or_else(|| "/app".into()),
                    mount: true,
                    has_ports: false,
                    expose,
                });
            }
        }
    }
    out
}

fn q(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+:@=,".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Servers in a container must listen on all interfaces to be reachable.
fn listen_everywhere(cmd: &str) -> (String, Option<u16>) {
    let has = |s: &str| cmd.split_whitespace().any(|w| w == s || w.starts_with(&format!("{s}=")));
    if cmd.contains("uvicorn") || cmd.contains("fastapi run") || cmd.contains("fastapi dev") {
        let port = port_flag(cmd).unwrap_or(8000);
        let c = if has("--host") { cmd.to_string() } else { format!("{cmd} --host 0.0.0.0") };
        return (c, Some(port));
    }
    if cmd.contains("flask") && cmd.contains(" run") {
        let port = port_flag(cmd).unwrap_or(5000);
        let c = if has("--host") || has("-h") { cmd.to_string() } else { format!("{cmd} --host 0.0.0.0") };
        return (c, Some(port));
    }
    if cmd.contains("manage.py runserver") {
        let addr = cmd.split("runserver").nth(1).map(str::trim).unwrap_or("");
        if addr.is_empty() {
            return (format!("{cmd} 0.0.0.0:8000"), Some(8000));
        }
        let port = addr.rsplit(':').next().and_then(|p| p.split_whitespace().next()?.parse().ok());
        return (cmd.to_string(), port.or(Some(8000)));
    }
    (cmd.to_string(), None)
}

fn port_flag(cmd: &str) -> Option<u16> {
    let words: Vec<&str> = cmd.split_whitespace().collect();
    words.iter().enumerate().find_map(|(i, w)| match w.strip_prefix("--port=") {
        Some(p) => p.parse().ok(),
        None if *w == "--port" || *w == "-p" => words.get(i + 1)?.parse().ok(),
        None => None,
    })
}

/// The line typed into the terminal to run `cmd` in the container.
pub fn command(t: &Target, cwd: &Path, env: &[(String, String)], cmd: &str) -> String {
    let wd = t.workdir.trim_end_matches('/');
    let sub = cwd.strip_prefix(&t.root).ok().map(|p| p.display().to_string()).unwrap_or_default();
    let inner_wd = if sub.is_empty() { wd.to_string() } else { format!("{wd}/{sub}") };
    let (cmd, port) = listen_everywhere(cmd);
    let mut args: Vec<String> = Vec::new();
    if t.has_ports {
        args.push("--service-ports".into());
    } else {
        let mut ports: Vec<u16> = t.expose.clone();
        if let Some(p) = port.filter(|p| !ports.contains(p)) {
            ports.push(p);
        }
        for p in ports {
            args.push(format!("-p {p}:{p}"));
        }
    }
    if t.mount {
        // The project over the image's copy; the image's own venv and node_modules stay.
        args.push(format!("-v {}:{wd}", q(&t.root.display().to_string())));
        args.push(format!("-v {wd}/.venv"));
        args.push(format!("-v {wd}/node_modules"));
    }
    args.push(format!("-w {}", q(&inner_wd)));
    for (k, v) in env {
        args.push(format!("-e {}", q(&format!("{k}={v}"))));
    }
    // The image's virtualenv (uv sync / python -m venv in the WORKDIR) comes first.
    let inner = format!("[ -d {wd}/.venv/bin ] && export PATH={wd}/.venv/bin:$PATH; {cmd}");
    let root = q(&t.root.display().to_string());
    if t.compose {
        format!("cd {root} && docker compose run --rm {} {} sh -c {}", args.join(" "), q(&t.service), q(&inner))
    } else {
        let df = t.dockerfile.strip_prefix(&t.root).map(|p| p.display().to_string()).unwrap_or_else(|_| "Dockerfile".into());
        format!(
            "cd {root} && docker build -q -t {img} -f {} . >/dev/null && docker run --rm -it {} {img} sh -c {}",
            q(&df),
            args.join(" "),
            q(&inner),
            img = t.image
        )
    }
}

// ------------------------------------------------------------------ editor

/// Where the container's libraries are copied for the editor.
pub fn cache_dir(t: &Target) -> PathBuf {
    let mut h: u64 = 1469598103934665603;
    for b in t.root.display().to_string().bytes() {
        h = (h ^ b as u64).wrapping_mul(1099511628211);
    }
    let name = t.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("wicterm/docker")
        .join(format!("{name}-{:08x}-{}", h as u32, t.service))
}

/// What a finished copy left: local import paths and the Python version.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Synced {
    pub paths: Vec<PathBuf>,
    pub version: Vec<serde_json::Value>,
    pub shim: PathBuf,
}

pub fn load_synced(t: &Target) -> Option<Synced> {
    let text = std::fs::read_to_string(cache_dir(t).join("synced.json")).ok()?;
    serde_json::from_str(&text).ok()
}

pub type SyncResult = Arc<Mutex<Option<Result<Synced, String>>>>;

/// Copy the container's libraries in the background; the result lands in the returned slot.
pub fn start_sync(t: &Target) -> SyncResult {
    let slot: SyncResult = Default::default();
    let (t, out) = (t.clone(), slot.clone());
    std::thread::spawn(move || {
        let r = sync(&t);
        *out.lock().unwrap() = Some(r);
    });
    slot
}

fn docker(t: &Target) -> Command {
    let mut c = Command::new("docker");
    c.current_dir(&t.root).env("PATH", super::lsp::login_path()).stdin(Stdio::null());
    c
}

/// `docker compose run --rm --no-deps -T --entrypoint <ep> <svc>` or `docker run --rm --entrypoint <ep> <image>`.
fn run_in(t: &Target, entrypoint: &str) -> Command {
    let mut c = docker(t);
    if t.compose {
        c.args(["compose", "run", "--rm", "--no-deps", "-T", "--entrypoint", entrypoint, &t.service]);
    } else {
        c.args(["run", "--rm", "-i", "--entrypoint", entrypoint, &t.image]);
    }
    c
}

fn last_line(b: &[u8]) -> String {
    String::from_utf8_lossy(b).lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string()
}

fn sync(t: &Target) -> Result<Synced, String> {
    if !t.compose {
        let df = t.dockerfile.display().to_string();
        let o = docker(t).args(["build", "-q", "-t", &t.image, "-f", &df, "."]).output().map_err(|e| format!("docker: {e}"))?;
        if !o.status.success() {
            return Err(format!("docker build: {}", last_line(&o.stderr)));
        }
    }
    let wd = t.workdir.trim_end_matches('/');
    let probe = format!(
        "P=python3; command -v python3 >/dev/null || P=python; [ -x {wd}/.venv/bin/python ] && P={wd}/.venv/bin/python; \
         \"$P\" -c 'import sys, json; print(json.dumps({{\"path\": sys.path, \"version\": list(sys.version_info)}}))'"
    );
    let o = run_in(t, "sh").args(["-c", &probe]).output().map_err(|e| format!("docker: {e}"))?;
    if !o.status.success() {
        return Err(format!("docker: {}", last_line(&o.stderr)));
    }
    let v: serde_json::Value = serde_json::from_str(&last_line(&o.stdout)).map_err(|_| "could not ask the container's Python".to_string())?;
    let libs: Vec<String> = v["path"]
        .as_array()
        .map(|a| a.iter().filter_map(|p| p.as_str()).filter(|p| p.contains("site-packages") || p.contains("dist-packages")).map(String::from).collect())
        .unwrap_or_default();
    if libs.is_empty() {
        return Err("the container's Python has no site-packages".into());
    }
    let dir = cache_dir(t);
    let files = dir.join("files");
    let _ = std::fs::remove_dir_all(&files);
    std::fs::create_dir_all(&files).map_err(|e| e.to_string())?;
    // Stream the folders out with tar (no container to clean up).
    let mut src = run_in(t, "tar");
    src.args(["-C", "/", "-cf", "-"]).args(libs.iter().map(|p| p.trim_start_matches('/'))).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = src.spawn().map_err(|e| format!("docker: {e}"))?;
    let stdout = child.stdout.take().ok_or("docker: no output")?;
    let untar = Command::new("tar")
        .args(["-xf", "-", "-C"])
        .arg(&files)
        .stdin(Stdio::from(stdout))
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("tar: {e}"))?;
    let _ = child.wait();
    if !untar.success() {
        return Err("could not copy the container's libraries".into());
    }
    let paths: Vec<PathBuf> = libs.iter().map(|p| files.join(p.trim_start_matches('/'))).filter(|p| p.is_dir()).collect();
    let version: Vec<serde_json::Value> = v["version"].as_array().cloned().unwrap_or_default();
    let shim = write_shim(&dir, &paths, &version).map_err(|e| e.to_string())?;
    let synced = Synced { paths, version, shim };
    let _ = std::fs::write(dir.join("synced.json"), serde_json::to_string_pretty(&synced).unwrap_or_default());
    Ok(synced)
}

/// A `python` for the language server: answers the version and sys.path
/// questions with the container's answers (local copies of its libraries),
/// anything else goes to the host's python3.
fn write_shim(dir: &Path, paths: &[PathBuf], version: &[serde_json::Value]) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let ver = serde_json::to_string(version).unwrap_or_else(|_| "[]".into());
    let sp = serde_json::to_string(&serde_json::json!({"path": paths, "prefix": "/usr/local"})).unwrap_or_default();
    let sq = |s: &str| s.replace('\'', "'\\''");
    let text = format!(
        "#!/bin/sh\n# wicterm: the Docker interpreter, as the language server sees it.\n\
         case \"$*\" in\n  *version_info*) printf '%s' '{}' ;;\n  *sys.path*) printf '%s' '{}' ;;\n  *) exec python3 \"$@\" ;;\nesac\n",
        sq(&ver),
        sq(&sp)
    );
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin)?;
    let p = bin.join("python");
    std::fs::write(&p, text)?;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPOSE: &str = r#"services:
  # comment
  web:
    build:
      context: .
      dockerfile_inline: |
        FROM nginx:1.30.8-alpine
        COPY nginx.conf /etc/nginx/conf.d/default.conf
    ports: ["80:80", "443:443"]
    volumes: ["./tls:/etc/nginx/tls:ro"]

  api:
    build: .
    environment:
      X: y

  dev:
    build:
      context: ./svc
    working_dir: /code
    volumes:
      - .:/code
    ports:
      - "9000:9000"

  redis:
    image: redis:8
"#;

    #[test]
    fn compose_services() {
        let s = parse_compose(COMPOSE, Path::new("/p"));
        let names: Vec<&str> = s.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["web", "api", "dev", "redis"]);
        assert!(s[0].inline.as_deref().unwrap().contains("FROM nginx"));
        assert!(s[0].ports && s[0].mount.is_none());
        assert_eq!(s[1].build.as_deref(), Some(Path::new("/p/.")));
        assert!(!s[1].ports);
        assert_eq!((s[2].workdir.as_deref(), s[2].mount.as_deref(), s[2].ports), (Some("/code"), Some("/code"), true));
        assert!(s[3].build.is_none());
    }

    #[test]
    fn run_line() {
        let (py, wd, ex) = dockerfile_info("FROM python:3.14-slim\nWORKDIR /app\nEXPOSE 8000\n");
        assert!(py);
        let t = Target {
            root: "/p".into(),
            compose: true,
            service: "api".into(),
            image: String::new(),
            dockerfile: "/p/Dockerfile".into(),
            workdir: wd.unwrap(),
            mount: true,
            has_ports: false,
            expose: ex,
        };
        let line = command(&t, Path::new("/p"), &[], "python -m uvicorn apps.api.main:create_app --factory --reload");
        assert_eq!(
            line,
            "cd /p && docker compose run --rm -p 8000:8000 -v /p:/app -v /app/.venv -v /app/node_modules -w /app api sh -c \
             '[ -d /app/.venv/bin ] && export PATH=/app/.venv/bin:$PATH; python -m uvicorn apps.api.main:create_app --factory --reload --host 0.0.0.0'"
        );
    }
}
