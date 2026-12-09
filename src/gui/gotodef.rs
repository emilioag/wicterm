//! Go to definition without a language server (none installed, or it found
//! nothing): imports are followed to the file they name, and names are looked
//! up with the outline's text scan, first in the file, then in the module they
//! were imported from, then in the whole project.

use super::editor::language_id;
use super::outline::{self, Sym};
use std::path::{Path, PathBuf};

/// Where a definition is: file, line and char column.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub path: PathBuf,
    pub line: usize,
    pub col: usize,
}

impl Found {
    fn top(path: PathBuf) -> Self {
        Found { path, line: 0, col: 0 }
    }
}

/// What was clicked: `word` on line `line` of `path` (whose text is `text`),
/// starting at char column `col`. `root` is the project folder.
pub struct Query<'a> {
    pub path: &'a Path,
    pub text: &'a str,
    pub line: usize,
    pub col: usize,
    pub word: &'a str,
    pub root: &'a Path,
}

#[derive(Clone, Copy, PartialEq)]
enum Family {
    Python,
    Js,
    Other,
}

fn family(path: &Path) -> Family {
    match language_id(path) {
        "python" => Family::Python,
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" => Family::Js,
        _ => match path.extension().and_then(|e| e.to_str()) {
            Some("pyi") => Family::Python,
            Some("mjs" | "cjs" | "mts" | "cts" | "vue" | "svelte") => Family::Js,
            _ => Family::Other,
        },
    }
}

pub fn find(q: &Query) -> Option<Found> {
    if q.word.is_empty() || !q.word.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') {
        return None;
    }
    let fam = family(q.path);
    let imports = match fam {
        Family::Python => py_imports(q.text),
        Family::Js => js_imports(q.text),
        Family::Other => Vec::new(),
    };
    // On an import: the module, or the name in it.
    if let Some(imp) = imports.iter().find(|i| i.lines.0 <= q.line && q.line <= i.lines.1) {
        if let Some(f) = on_import(q, fam, imp) {
            return Some(f);
        }
    }
    let line_text = q.text.lines().nth(q.line).unwrap_or("");
    let before: String = line_text.chars().take(q.col).collect();
    let qualifier = qualifier(&before);
    // `module.name`: look in that module.
    if let Some(head) = qualifier.as_deref().and_then(|qf| qf.split('.').next()) {
        if head != "self" && head != "this" && head != "cls" {
            if let Some(file) = imports.iter().find_map(|i| i.module_file_for(head, fam, q)) {
                if let Some(f) = in_file(&file, q.word, 0) {
                    return Some(f);
                }
            }
        }
    }
    // Defined in this file.
    let syms = outline::scan(q.text, scan_lang(q.path));
    if let Some(s) = pick_here(&syms, q.word, q.line) {
        return Some(Found { path: q.path.to_path_buf(), line: s.line, col: s.col });
    }
    // Imported into this file.
    if qualifier.is_none() {
        for imp in &imports {
            if let Some(f) = imported(q, fam, imp, q.word, 0) {
                return Some(f);
            }
        }
    }
    project_search(q)
}

// ------------------------------------------------------------ imports

#[derive(Debug, Default)]
struct Import {
    /// The module as written: `a.b`, `..x` (Python), `./x`, `react` (JS).
    module: String,
    /// `from m import a as b` / `import { a as b } from "m"`: (a, b).
    names: Vec<(String, String)>,
    /// `import a.b as c` / `import * as c from "m"` / `import c from "m"`:
    /// the local name of the module itself.
    alias: Option<String>,
    /// Python `from … import`: the names are in the module.
    from: bool,
    /// JS default import: the local name of the module's default export.
    default: Option<String>,
    /// First and last line of the statement.
    lines: (usize, usize),
}

impl Import {
    /// `head` names this module (or a submodule imported by name): its file.
    fn module_file_for(&self, head: &str, fam: Family, q: &Query) -> Option<PathBuf> {
        match fam {
            Family::Python => {
                if self.alias.as_deref() == Some(head) {
                    return resolve_py(&self.module, q.path, q.root);
                }
                if !self.from && self.alias.is_none() && self.module.split('.').next() == Some(head) {
                    return resolve_py(head, q.path, q.root);
                }
                let (name, _) = self.names.iter().find(|(_, local)| local == head)?;
                resolve_py(&join_py(&self.module, name), q.path, q.root)
            }
            Family::Js => (self.alias.as_deref() == Some(head)).then(|| resolve_js(&self.module, q.path, q.root)).flatten(),
            Family::Other => None,
        }
    }
}

fn join_py(module: &str, name: &str) -> String {
    if module.ends_with('.') { format!("{module}{name}") } else { format!("{module}.{name}") }
}

/// Python import statements, `(…)` continuations joined.
fn py_imports(text: &str) -> Vec<Import> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        let first = i;
        let is_import = t.starts_with("import ") || (t.starts_with("from ") && t.contains(" import"));
        if !is_import {
            i += 1;
            continue;
        }
        let mut stmt = strip_comment(t).to_string();
        // Continued by brackets or a backslash.
        while (stmt.matches('(').count() > stmt.matches(')').count() || stmt.ends_with('\\')) && i + 1 < lines.len() {
            i += 1;
            stmt = stmt.trim_end_matches('\\').to_string();
            stmt.push(' ');
            stmt.push_str(strip_comment(lines[i].trim()));
        }
        let stmt = stmt.replace(['(', ')'], " ");
        let mut imp = Import { lines: (first, i), ..Default::default() };
        if let Some(rest) = stmt.strip_prefix("from ") {
            let Some((module, names)) = rest.split_once(" import ") else {
                i += 1;
                continue;
            };
            imp.module = module.trim().to_string();
            imp.from = true;
            imp.names = names
                .split(',')
                .filter_map(|n| {
                    let n = n.trim();
                    let (name, local) = n.split_once(" as ").map(|(a, b)| (a.trim(), b.trim())).unwrap_or((n, n));
                    (!name.is_empty() && name != "*").then(|| (name.to_string(), local.to_string()))
                })
                .collect();
            out.push(imp);
        } else if let Some(rest) = stmt.strip_prefix("import ") {
            for part in rest.split(',') {
                let part = part.trim();
                let (module, alias) = part.split_once(" as ").map(|(a, b)| (a.trim(), Some(b.trim()))).unwrap_or((part, None));
                out.push(Import {
                    module: module.to_string(),
                    alias: alias.map(String::from),
                    lines: (first, i),
                    ..Default::default()
                });
            }
        }
        i += 1;
    }
    out
}

fn strip_comment(s: &str) -> &str {
    s.split_once('#').map(|(a, _)| a).unwrap_or(s).trim_end()
}

/// JS/TS `import … from "m"`, `export … from "m"`, `require("m")`.
fn js_imports(text: &str) -> Vec<Import> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim();
        let first = i;
        let reexport = t.starts_with("export {") || t.starts_with("export *") || t.starts_with("export type {");
        if t.starts_with("import ") || t.starts_with("import{") || reexport {
            let mut stmt = t.to_string();
            while quoted(&stmt).is_none() && !stmt.contains(';') && i + 1 < lines.len() && i - first < 60 {
                i += 1;
                stmt.push(' ');
                stmt.push_str(lines[i].trim());
            }
            if let Some(module) = quoted(&stmt).filter(|_| stmt.contains(" from") || !reexport) {
                let head = stmt.split_once(" from").map(|(h, _)| h).unwrap_or("");
                let head = head.trim_start_matches("export").trim_start().trim_start_matches("import").trim();
                let head = head.trim_start_matches("type ").trim();
                let mut imp = Import { module, lines: (first, i), ..Default::default() };
                let (outside, inside) = match (head.find('{'), head.rfind('}')) {
                    (Some(a), Some(b)) if a < b => (format!("{} {}", &head[..a], &head[b + 1..]), &head[a + 1..b]),
                    _ => (head.to_string(), ""),
                };
                imp.names = inside
                    .split(',')
                    .filter_map(|n| {
                        let n = n.trim().trim_start_matches("type ").trim();
                        let (name, local) = n.split_once(" as ").map(|(a, b)| (a.trim(), b.trim())).unwrap_or((n, n));
                        (!name.is_empty()).then(|| (name.to_string(), local.to_string()))
                    })
                    .collect();
                for part in outside.split(',') {
                    let part = part.trim();
                    if let Some(ns) = part.strip_prefix("* as ") {
                        imp.alias = Some(ns.trim().to_string());
                    } else if !part.is_empty() && part != "*" {
                        imp.default = Some(part.to_string());
                    }
                }
                out.push(imp);
            }
        } else if let Some(at) = t.find("require(") {
            if let Some(module) = quoted(&t[at..]) {
                let head = t[..at].trim_end().trim_end_matches('=').trim();
                let head = head.trim_start_matches("const ").trim_start_matches("let ").trim_start_matches("var ").trim();
                let mut imp = Import { module, lines: (i, i), ..Default::default() };
                if let (Some(a), Some(b)) = (head.find('{'), head.rfind('}')) {
                    imp.names = head[a + 1..b]
                        .split(',')
                        .filter_map(|n| {
                            let n = n.trim();
                            let (name, local) = n.split_once(':').map(|(a, b)| (a.trim(), b.trim())).unwrap_or((n, n));
                            (!name.is_empty()).then(|| (name.to_string(), local.to_string()))
                        })
                        .collect();
                } else if !head.is_empty() {
                    imp.alias = Some(head.to_string());
                }
                out.push(imp);
            }
        }
        i += 1;
    }
    out
}

/// The first '…' or "…" string in `s`.
fn quoted(s: &str) -> Option<String> {
    let a = s.find(['"', '\''])?;
    let q = s[a..].chars().next()?;
    let b = s[a + 1..].find(q)?;
    Some(s[a + 1..a + 1 + b].to_string())
}

/// Clicked on an import statement.
fn on_import(q: &Query, fam: Family, imp: &Import) -> Option<Found> {
    let line_text = q.text.lines().nth(q.line).unwrap_or("");
    let byte_col: usize = line_text.chars().take(q.col).map(char::len_utf8).sum();
    match fam {
        Family::Python => {
            // Part of the module path: that module (`a.b` of `a.b.c`).
            let before = &line_text[..byte_col.min(line_text.len())];
            let in_module = if imp.from {
                !before.contains(" import ") && imp.lines.0 == q.line
            } else {
                // `import a.b as c`: c is the module too.
                imp.module.split('.').any(|p| p == q.word) || imp.alias.as_deref() == Some(q.word)
            };
            if in_module {
                let module = if imp.alias.as_deref() == Some(q.word) {
                    imp.module.clone()
                } else {
                    let mut upto = String::new();
                    let dots: String = imp.module.chars().take_while(|c| *c == '.').collect();
                    upto.push_str(&dots);
                    let mut first = true;
                    for part in imp.module[dots.len()..].split('.') {
                        if !first {
                            upto.push('.');
                        }
                        first = false;
                        upto.push_str(part);
                        if part == q.word {
                            break;
                        }
                    }
                    upto
                };
                return resolve_py(&module, q.path, q.root).map(Found::top);
            }
            imported(q, fam, imp, q.word, 0)
        }
        Family::Js => {
            // On the module string: open the module.
            let quote = line_text.find(['"', '\'']);
            if quote.is_some_and(|a| byte_col > a) && line_text.contains(&imp.module) {
                return resolve_js(&imp.module, q.path, q.root).map(Found::top);
            }
            imported(q, fam, imp, q.word, 0)
        }
        Family::Other => None,
    }
}

/// `local` was brought in by `imp`: where it is defined (following
/// re-exports a few modules deep).
fn imported(q: &Query, fam: Family, imp: &Import, local: &str, depth: usize) -> Option<Found> {
    if depth > 4 {
        return None;
    }
    match fam {
        Family::Python => {
            if !imp.from {
                let is_it = imp.alias.as_deref() == Some(local) || (imp.alias.is_none() && imp.module.split('.').next() == Some(local));
                if !is_it {
                    return None;
                }
                let module = if imp.alias.is_some() { imp.module.clone() } else { local.to_string() };
                return resolve_py(&module, q.path, q.root).map(Found::top);
            }
            let (name, _) = imp.names.iter().find(|(n, l)| l == local || n == local)?;
            // A submodule: `from pkg import mod`.
            let sub = resolve_py(&join_py(&imp.module, name), q.path, q.root);
            if let Some(file) = resolve_py(&imp.module, q.path, q.root) {
                if let Some(f) = in_file(&file, name, depth) {
                    return Some(f);
                }
                if sub.is_none() {
                    return Some(Found::top(file));
                }
            }
            sub.map(Found::top)
        }
        Family::Js => {
            let file = resolve_js(&imp.module, q.path, q.root);
            if imp.alias.as_deref() == Some(local) {
                return file.map(Found::top);
            }
            if imp.default.as_deref() == Some(local) {
                let file = file?;
                let text = std::fs::read_to_string(&file).ok()?;
                let line = text.lines().position(|l| l.trim_start().starts_with("export default")).unwrap_or(0);
                let col = text.lines().nth(line).map(|l| l.len() - l.trim_start().len()).unwrap_or(0);
                return Some(Found { path: file, line, col });
            }
            let (name, _) = imp.names.iter().find(|(n, l)| l == local || n == local)?;
            let file = file?;
            in_file(&file, name, depth).or(Some(Found::top(file)))
        }
        Family::Other => None,
    }
}

/// `name` defined at the top of `file`, or re-exported by it from another module.
fn in_file(file: &Path, name: &str, depth: usize) -> Option<Found> {
    let text = std::fs::read_to_string(file).ok()?;
    let syms = outline::scan(&text, scan_lang(file));
    let best = syms
        .iter()
        .filter(|s| s.name == name)
        .min_by_key(|s| (s.depth, !is_definition(s.kind) as u8, s.line));
    if let Some(s) = best {
        return Some(Found { path: file.to_path_buf(), line: s.line, col: s.col });
    }
    // Re-exported: `from .x import name` in a package's __init__.py, `export { name } from "./x"`.
    let fam = family(file);
    let imports = match fam {
        Family::Python => py_imports(&text),
        Family::Js => js_imports(&text),
        Family::Other => return None,
    };
    let q = Query { path: file, text: &text, line: usize::MAX, col: 0, word: name, root: Path::new("/") };
    let root = super::lsp::find_root(file);
    let q = Query { root: &root, ..q };
    imports.iter().find_map(|imp| imported(&q, fam, imp, name, depth + 1))
}

// ---------------------------------------------------------- resolution

/// The file of Python module `module` (`a.b`, `.x`, `..`) imported from `from`.
fn resolve_py(module: &str, from: &Path, root: &Path) -> Option<PathBuf> {
    let dots = module.chars().take_while(|c| *c == '.').count();
    let rest = &module[dots..];
    let parts: Vec<&str> = rest.split('.').filter(|p| !p.is_empty()).collect();
    let try_base = |base: &Path| -> Option<PathBuf> {
        let mut p = base.to_path_buf();
        for part in &parts {
            p.push(part);
        }
        if parts.is_empty() {
            return Some(p.join("__init__.py")).filter(|f| f.is_file());
        }
        for ext in ["py", "pyi"] {
            let f = p.with_extension(ext);
            if f.is_file() {
                return Some(f);
            }
        }
        ["__init__.py", "__init__.pyi"].iter().map(|i| p.join(i)).find(|f| f.is_file())
    };
    let dir = from.parent()?;
    if dots > 0 {
        let mut base = dir.to_path_buf();
        for _ in 1..dots {
            base = base.parent()?.to_path_buf();
        }
        return try_base(&base);
    }
    // The file's folders up to the project, its src/, then the virtualenv.
    let mut bases: Vec<PathBuf> = dir.ancestors().take_while(|d| d.starts_with(root)).map(Path::to_path_buf).collect();
    bases.push(root.join("src"));
    for venv in [".venv", "venv", "env"] {
        if let Ok(rd) = std::fs::read_dir(root.join(venv).join("lib")) {
            for e in rd.flatten() {
                bases.push(e.path().join("site-packages"));
            }
        }
    }
    bases.iter().find_map(|b| try_base(b))
}

const JS_EXTS: [&str; 10] = ["ts", "tsx", "d.ts", "js", "jsx", "mjs", "cjs", "mts", "vue", "svelte"];

/// The file of JS/TS module `module` imported from `from`.
fn resolve_js(module: &str, from: &Path, root: &Path) -> Option<PathBuf> {
    let try_path = |p: &Path| -> Option<PathBuf> {
        if p.is_file() {
            return Some(p.to_path_buf());
        }
        let s = p.as_os_str().to_string_lossy();
        for ext in JS_EXTS {
            let f = PathBuf::from(format!("{s}.{ext}"));
            if f.is_file() {
                return Some(f);
            }
        }
        for ext in JS_EXTS {
            let f = p.join(format!("index.{ext}"));
            if f.is_file() {
                return Some(f);
            }
        }
        None
    };
    let dir = from.parent()?;
    if module.starts_with('.') {
        return try_path(&normalize(&dir.join(module)));
    }
    if let Some(rest) = module.strip_prefix("@/").or_else(|| module.strip_prefix("~/")) {
        // The usual alias for the source folder, beside the nearest package.json.
        for d in dir.ancestors().take_while(|d| d.starts_with(root)) {
            if d.join("package.json").is_file() {
                if let Some(f) = try_path(&d.join("src").join(rest)) {
                    return Some(f);
                }
            }
        }
        return try_path(&root.join("src").join(rest));
    }
    // A package: its types, else its entry point.
    for d in dir.ancestors().take_while(|d| d.starts_with(root)) {
        let pkg = d.join("node_modules").join(module);
        if !pkg.exists() {
            continue;
        }
        if let Ok(json) = std::fs::read_to_string(pkg.join("package.json")) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&json) {
                for key in ["types", "typings", "module", "main"] {
                    if let Some(rel) = v[key].as_str() {
                        if let Some(f) = try_path(&pkg.join(rel)) {
                            return Some(f);
                        }
                    }
                }
            }
        }
        if let Some(f) = try_path(&pkg) {
            return Some(f);
        }
    }
    None
}

/// `a/b/../c` → `a/c`, without touching the disk.
fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

// ----------------------------------------------------------- lookup

/// LSP SymbolKinds that declare something callable or a type.
fn is_definition(kind: u32) -> bool {
    matches!(kind, 2 | 5 | 6 | 9 | 10 | 11 | 12 | 22 | 23 | 26)
}

/// The definition of `word` in this file, seen from `line`: the one on
/// that line, else the nearest one above, else the first.
fn pick_here<'a>(syms: &'a [Sym], word: &str, line: usize) -> Option<&'a Sym> {
    let same: Vec<&Sym> = syms.iter().filter(|s| s.name == word).collect();
    if let Some(s) = same.iter().find(|s| s.line == line) {
        return Some(s);
    }
    // Enclosing scopes first: a local above the click, inside the same function.
    let above = same
        .iter()
        .filter(|s| s.line < line)
        .filter(|s| s.depth == 0 || syms.iter().any(|p| p.depth + 1 == s.depth && p.first_line <= line && line <= p.end_line && p.first_line <= s.line && s.line <= p.end_line))
        .max_by_key(|s| s.line);
    above.or_else(|| same.iter().min_by_key(|s| (s.depth, !is_definition(s.kind) as u8, s.line))).copied()
}

/// `a.b.` right before the word: "a.b".
fn qualifier(before: &str) -> Option<String> {
    let t = before.strip_suffix('.')?;
    let start = t.rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.' || c == '$')).map(|i| i + 1).unwrap_or(0);
    let q = &t[start..];
    (!q.is_empty() && !q.starts_with('.')).then(|| q.to_string())
}

pub(super) fn scan_lang(path: &Path) -> &'static str {
    match family(path) {
        Family::Python => "python",
        Family::Js => match language_id(path) {
            "plaintext" => "typescript",
            l => l,
        },
        Family::Other => match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
            "java" => "java",
            "kt" | "kts" => "kotlin",
            "cs" => "csharp",
            "scala" => "scala",
            "dart" => "dart",
            "rb" | "rake" => "ruby",
            _ => language_id(path),
        },
    }
}

/// Folders never searched.
const SKIP: [&str; 14] = [
    ".git", "node_modules", "target", ".venv", "venv", "env", "__pycache__", "dist", "build", ".next", ".mypy_cache",
    ".pytest_cache", ".tox", ".cache",
];
const MAX_FILES: usize = 5000;
const MAX_SIZE: u64 = 1 << 20;

/// `p` is in the same language family as `origin` (searched along with it).
pub fn same_kind(origin: &Path, p: &Path) -> bool {
    match family(origin) {
        Family::Other => scan_lang(p) == scan_lang(origin),
        f => family(p) == f,
    }
}

/// Calls `f` with each text file of the project under `root` in the same
/// language family as `path` (`path` itself included), and its text.
/// Dependency, build and hidden folders are skipped; so are big files.
pub fn each_project_file(root: &Path, path: &Path, mut f: impl FnMut(&Path, &str)) {
    let same_kind = |p: &Path| same_kind(path, p);
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name();
            let name = name.to_string_lossy();
            if ft.is_dir() {
                if !SKIP.contains(&name.as_ref()) && !name.starts_with('.') {
                    stack.push(p);
                }
                continue;
            }
            if !ft.is_file() || !same_kind(&p) {
                continue;
            }
            seen += 1;
            if seen > MAX_FILES {
                return;
            }
            if e.metadata().map(|m| m.len() > MAX_SIZE).unwrap_or(true) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else { continue };
            f(&p, &text);
        }
    }
}

/// Every file of the project in the same language family that defines
/// `word`: the best one (a function or type at the top, nearest the file).
fn project_search(q: &Query) -> Option<Found> {
    let mut best: Option<((u8, usize, u8, usize), Found)> = None;
    // The project index knows every declaration: no file is read.
    if let Some(ix) = super::index::lookup(q.root).or_else(|| super::index::lookup(q.path)) {
        for d in ix.definitions(q.word) {
            if d.path == q.path || !d.path.starts_with(q.root) || !same_kind(q.path, &d.path) {
                continue;
            }
            let distance = distance(q.path, &d.path);
            let key = (!is_definition(d.kind) as u8, d.depth, (distance > 0) as u8, distance);
            if best.as_ref().is_none_or(|(k, _)| key < *k) {
                best = Some((key, Found { path: d.path, line: d.line, col: d.col }));
            }
        }
        return best.map(|(_, f)| f);
    }
    each_project_file(q.root, q.path, |p, text| {
        if p == q.path || !text.contains(q.word) {
            return;
        }
        let lang = scan_lang(p);
        for s in outline::scan(text, lang).iter().filter(|s| s.name == q.word) {
            let distance = distance(q.path, p);
            let key = (!is_definition(s.kind) as u8, s.depth, (distance > 0) as u8, distance);
            if best.as_ref().is_none_or(|(k, _)| key < *k) {
                best = Some((key, Found { path: p.to_path_buf(), line: s.line, col: s.col }));
            }
        }
    });
    best.map(|(_, f)| f)
}

/// Folders between two files (0: the same folder).
fn distance(a: &Path, b: &Path) -> usize {
    let (a, b) = (a.parent().unwrap_or(a), b.parent().unwrap_or(b));
    let common = a.components().zip(b.components()).take_while(|(x, y)| x == y).count();
    a.components().count() + b.components().count() - 2 * common
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wicterm-gotodef-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    fn at<'a>(path: &'a Path, text: &'a str, root: &'a Path, line: usize, word: &'a str) -> Query<'a> {
        let col = text.lines().nth(line).unwrap().find(word).unwrap();
        Query { path, text, line, col, word, root }
    }

    #[test]
    fn python_imports_and_names() {
        let root = tmp("py");
        write(&root, "pyproject.toml", "");
        let svc = write(&root, "apps/api/services.py", "import os\n\nclass Store:\n    pass\n\ndef make_store():\n    return Store()\n");
        write(&root, "apps/__init__.py", "");
        write(&root, "apps/api/__init__.py", "from .services import make_store\n");
        let main_text = "from apps.api.services import make_store, Store as S\nimport apps.api.services as svc\nfrom apps.api import make_store as ms\n\ndef run():\n    x = make_store()\n    y = svc.make_store()\n    return S, ms, x\n";
        let main = write(&root, "apps/api/main.py", main_text);
        let canon = |p: &Path| p.canonicalize().unwrap();
        let go = |line, word| find(&at(&main, main_text, &root, line, word)).map(|f| (canon(&f.path), f.line));
        // The module in the import line.
        assert_eq!(go(0, "services"), Some((canon(&svc), 0)));
        assert_eq!(go(0, "api"), Some((canon(&root.join("apps/api/__init__.py")), 0)));
        // A name in the import line, and aliased.
        assert_eq!(go(0, "make_store"), Some((canon(&svc), 5)));
        assert_eq!(go(0, "Store"), Some((canon(&svc), 2)));
        // Used in the code: imported, through a module alias, re-exported by a package.
        assert_eq!(go(5, "make_store"), Some((canon(&svc), 5)));
        let y_line = main_text.lines().nth(6).unwrap();
        let col = y_line.rfind("make_store").unwrap();
        let q = Query { path: &main, text: main_text, line: 6, col, word: "make_store", root: &root };
        assert_eq!(find(&q).map(|f| (canon(&f.path), f.line)), Some((canon(&svc), 5)));
        assert_eq!(go(2, "make_store"), Some((canon(&svc), 5)));
        // Defined in this file: a local variable.
        let ret = main_text.lines().nth(7).unwrap();
        let q = Query { path: &main, text: main_text, line: 7, col: ret.rfind('x').unwrap(), word: "x", root: &root };
        assert_eq!(find(&q).map(|f| f.line), Some(5));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn python_project_search() {
        let root = tmp("pysearch");
        let lib = write(&root, "pkg/util.py", "def helper(a):\n    return a\n");
        let text = "def run(m):\n    return m.helper(1)\n";
        let main = write(&root, "pkg/main.py", text);
        let f = find(&at(&main, text, &root, 1, "helper")).unwrap();
        assert_eq!((f.path, f.line), (lib, 0));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn js_imports() {
        let root = tmp("js");
        write(&root, "package.json", "{}");
        let api = write(&root, "src/lib/api.ts", "export const base = '/api';\n\nexport function fetchUser(id: string) {\n  return id;\n}\n");
        write(&root, "src/lib/index.ts", "export { fetchUser } from './api';\n");
        let page = write(&root, "src/components/Card.tsx", "export default function Card() {\n  return null;\n}\n");
        let text = "import { fetchUser, base as b } from '../lib/api';\nimport Card from '@/components/Card';\nimport * as lib from '../lib';\n\nfetchUser(b);\nlib.fetchUser('x');\n";
        let main = write(&root, "src/pages/home.ts", text);
        let go = |line, word| find(&at(&main, text, &root, line, word)).map(|f| (f.path, f.line));
        assert_eq!(go(4, "fetchUser"), Some((api.clone(), 2)));
        assert_eq!(go(0, "base"), Some((api.clone(), 0)));
        assert_eq!(go(0, "lib"), Some((api.clone(), 0)));
        assert_eq!(go(1, "Card"), Some((page, 0)));
        assert_eq!(go(5, "fetchUser"), Some((api, 2)));
        let _ = std::fs::remove_dir_all(&root);
    }
}
