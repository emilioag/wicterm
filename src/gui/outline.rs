//! Outline panel: the functions, types, variables… of the open file, from its
//! language server (documentSymbol) or, without one, from a scan of the text.

use super::editor::language_id;
use super::lsp::RawSym;
use super::workspace::char_from_lsp;
use super::*;
use std::path::{Path, PathBuf};

/// Wait this long after an edit before listing the symbols again.
const DEBOUNCE: Duration = Duration::from_millis(350);
/// Show the text scan if the server has not answered by then.
const LSP_PATIENCE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq)]
pub struct Sym {
    pub name: String,
    /// Signature or type, shown dimmed after the name.
    pub detail: String,
    /// LSP SymbolKind.
    pub kind: u32,
    pub depth: usize,
    /// Where the name is: the cursor goes there.
    pub line: usize,
    pub col: usize,
    /// Lines the symbol covers (to find the one around the cursor).
    pub first_line: usize,
    pub end_line: usize,
}

#[derive(Default)]
pub struct Outline {
    pub path: PathBuf,
    pub untitled: u32,
    pub syms: Vec<Sym>,
    /// The symbols came from the language server (else from the text scan).
    pub lsp: bool,
    /// Editor version the symbols were listed for.
    shown: Option<i32>,
    /// Version last asked for, and the pending server request.
    requested: Option<i32>,
    req: Option<i64>,
    req_at: Option<Instant>,
    /// Version last seen in the editor and when (for the debounce).
    seen: Option<i32>,
    seen_at: Option<Instant>,
    pub scroll: usize,
    /// Symbol the list last scrolled to follow the cursor.
    follow: Option<usize>,
}

impl Outline {
    /// Innermost symbol around `line`.
    pub fn current(&self, line: usize) -> Option<usize> {
        self.syms.iter().rposition(|s| s.first_line <= line && line <= s.end_line)
    }
}

/// (badge, colour: ANSI palette index, 8 = muted) for a SymbolKind.
pub(super) fn badge(kind: u32) -> (&'static str, usize) {
    match kind {
        2..=4 => ("M", 6),
        5 => ("C", 3),
        6 => ("m", 5),
        7 | 8 => ("p", 4),
        9 | 12 => ("ƒ", 5),
        10 => ("E", 3),
        11 => ("I", 3),
        13 => ("v", 4),
        14 => ("c", 6),
        15 => ("#", 4),
        19 => ("o", 2),
        20 => ("k", 6),
        22 => ("e", 2),
        23 => ("S", 3),
        26 => ("T", 3),
        _ => ("·", 8),
    }
}

// ------------------------------------------------------------- text scan

const MODIFIERS: &[&str] = &[
    "pub", "async", "unsafe", "export", "default", "private", "public", "protected", "internal", "abstract",
    "final", "override", "open", "inline", "virtual", "local", "readonly", "declare", "sealed", "suspend",
    "fileprivate", "mutating", "extern", "static", "partial", "synchronized", "noexport",
];

const NOT_FUNCTIONS: &[&str] = &[
    "if", "for", "while", "switch", "return", "catch", "else", "do", "new", "throw", "delete", "sizeof", "case",
    "when", "elif", "match", "using", "typeof", "await", "yield", "assert", "print", "super", "this",
];

fn ident_len(s: &str) -> usize {
    s.char_indices().find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$')).map(|(i, _)| i).unwrap_or(s.len())
}

/// Leading identifier of `s` and what follows it.
fn ident(s: &str) -> Option<(&str, &str)> {
    let n = ident_len(s);
    (n > 0 && !s.starts_with(|c: char| c.is_ascii_digit())).then(|| (&s[..n], &s[n..]))
}

/// `s` without leading modifiers (`pub(crate)`, `async`, `export default`, `extern "C"`…).
fn strip_modifiers(mut s: &str, keep_static: bool) -> &str {
    loop {
        let t = s.trim_start();
        if let Some(rest) = t.strip_prefix("pub(") {
            s = rest.split_once(')').map(|(_, r)| r).unwrap_or("");
            continue;
        }
        if let Some(rest) = t.strip_prefix('"') {
            // extern "C"
            s = rest.split_once('"').map(|(_, r)| r).unwrap_or("");
            continue;
        }
        match ident(t) {
            Some((w, rest))
                if MODIFIERS.contains(&w) && !(keep_static && w == "static") && rest.starts_with([' ', '\t']) =>
            {
                s = rest
            }
            _ => return t,
        }
    }
}

/// `after` (what follows a function name) as a short signature: the
/// parameter list and the return type, on one line.
fn signature(after: &str) -> String {
    let (params, tail) = split_signature(after);
    let tail = tail.split(" where ").next().unwrap_or("");
    let tail = tail.split('{').next().unwrap_or("").trim().trim_end_matches([':', ';']).trim();
    join_sig(&params, tail)
}

/// Python: the return annotation ends at the `:` that opens the body.
fn py_signature(after: &str) -> String {
    let (params, tail) = split_signature(after);
    let mut depth = 0i32;
    let end = code_chars(&tail)
        .into_iter()
        .find(|&(_, c)| {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
            c == ':' && depth == 0
        })
        .map(|(i, _)| i)
        .unwrap_or(tail.len());
    join_sig(&params, tail[..end].trim())
}

fn join_sig(params: &str, tail: &str) -> String {
    if tail.is_empty() { params.to_string() } else { format!("{params} {tail}") }
}

/// (parameter list up to its closing paren, the rest), whitespace collapsed.
fn split_signature(after: &str) -> (String, String) {
    let s = after.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s.replace("( ", "(").replace("[ ", "[").replace(", )", ")").replace(",)", ")").replace(" )", ")").replace(", ]", "]").replace(" ]", "]");
    let code = code_chars(&s);
    let Some(&(open, _)) = code.iter().find(|c| c.1 == '(') else { return (String::new(), s) };
    let mut depth = 0i32;
    for &(i, c) in code.iter().filter(|(i, _)| *i >= open) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return (s[..=i].to_string(), s[i + 1..].trim().to_string());
                }
            }
            _ => {}
        }
    }
    (s, String::new())
}

thread_local! {
    /// The scan is of Rust: `'` starts a lifetime or a char, not a string.
    static RUST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The chars of `s` outside string literals, with their byte offsets. In
/// Rust, '…' only counts when short (a char), so lifetimes are left alone.
fn code_chars(s: &str) -> Vec<(usize, char)> {
    let rust = RUST.with(|r| r.get());
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut out = Vec::with_capacity(chars.len());
    let mut k = 0;
    while k < chars.len() {
        let c = chars[k].1;
        let close = match c {
            '"' | '`' => close_quote(&chars[k + 1..], c),
            '\'' if !rust => close_quote(&chars[k + 1..], c),
            '\'' => {
                let escaped = chars.get(k + 1).is_some_and(|x| x.1 == '\\');
                let at = if escaped { k + 3 } else { k + 2 };
                chars.get(at).filter(|x| x.1 == '\'').map(|_| at - k - 1)
            }
            _ => None,
        };
        match close {
            Some(n) => k += n + 2,
            None => {
                out.push(chars[k]);
                k += 1;
            }
        }
    }
    out
}

/// Chars up to the closing `q` (escapes skipped), if it is there.
fn close_quote(rest: &[(usize, char)], q: char) -> Option<usize> {
    rest.iter()
        .scan(false, |esc, &(_, x)| {
            let end = !*esc && x == q;
            *esc = !*esc && x == '\\';
            Some(end)
        })
        .position(|e| e)
}

/// More `(` than `)`: a signature that goes on below.
fn unbalanced(s: &str) -> bool {
    let code = code_chars(s);
    code.iter().filter(|c| c.1 == '(').count() > code.iter().filter(|c| c.1 == ')').count()
}

/// For each line of Python: whether it starts inside a string or brackets
/// opened above (or after a `\`), so it only continues a statement.
fn py_continued(lines: &[&str]) -> Vec<bool> {
    let mut out = Vec::with_capacity(lines.len());
    let mut triple: Option<&[u8]> = None;
    let mut depth = 0i32;
    let mut backslash = false;
    for line in lines {
        out.push(triple.is_some() || depth > 0 || backslash);
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if let Some(q) = triple {
                if b[i..].starts_with(q) {
                    triple = None;
                    i += 3;
                } else {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                continue;
            }
            match b[i] {
                b'#' => break,
                q @ (b'"' | b'\'') => {
                    let three: &[u8] = if q == b'"' { b"\"\"\"" } else { b"'''" };
                    if b[i..].starts_with(three) {
                        triple = Some(three);
                        i += 3;
                        continue;
                    }
                    i += 1;
                    while i < b.len() && b[i] != q {
                        i += if b[i] == b'\\' { 2 } else { 1 };
                    }
                    i += 1;
                }
                b'(' | b'[' | b'{' => {
                    depth += 1;
                    i += 1;
                }
                b')' | b']' | b'}' => {
                    depth = (depth - 1).max(0);
                    i += 1;
                }
                _ => i += 1,
            }
        }
        backslash = triple.is_none() && line.trim_end().ends_with('\\');
    }
    out
}

/// Whether the Python def on line `i` is decorated as a property.
fn py_property(lines: &[&str], i: usize) -> bool {
    lines[..i].iter().rev().map(|l| l.trim()).take_while(|l| l.starts_with('@')).any(|d| {
        d.starts_with("@property")
            || d.contains("cached_property")
            || d.ends_with(".setter")
            || d.ends_with(".getter")
            || d.ends_with(".deleter")
    })
}

fn is_caps(name: &str) -> bool {
    name.chars().any(|c| c.is_ascii_uppercase()) && !name.chars().any(|c| c.is_lowercase())
}

/// What a line declares: (name, detail, kind).
type Decl = (String, String, u32);

/// Symbols of a file by its text, for files no language server describes:
/// declarations recognised line by line, nested by indentation.
pub fn scan(text: &str, lang: &str) -> Vec<Sym> {
    RUST.with(|r| r.set(lang == "rust"));
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<Sym> = Vec::new();
    // (indent, kind, index in `out`) of the enclosing symbols.
    let mut stack: Vec<(usize, u32, usize)> = Vec::new();
    // Variables already listed, per enclosing symbol: the first assignment counts.
    let mut seen: std::collections::HashSet<(usize, String)> = std::collections::HashSet::new();
    let mut in_block = false;
    let python = lang == "python";
    let continued = if python { py_continued(&lines) } else { Vec::new() };
    // Go: inside `var (` / `const (` / `type (`.
    let mut group: Option<u32> = None;
    let c_like = matches!(lang, "c" | "cpp" | "objective-c" | "java" | "csharp" | "kotlin" | "swift" | "scala" | "dart");
    for (i, raw) in lines.iter().enumerate() {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let indent: usize = raw.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum();
        // Comments, and lines that only continue a statement from above.
        if python {
            if continued[i] || t.starts_with('#') {
                continue;
            }
            // Indentation is the structure: a line further left ends blocks.
            while stack.last().is_some_and(|(ind, _, _)| *ind >= indent) {
                stack.pop();
            }
        } else if lang != "markdown" {
            if in_block {
                if t.contains("*/") {
                    in_block = false;
                }
                continue;
            }
            if t.starts_with("/*") {
                in_block = !t.contains("*/");
                continue;
            }
        }
        if t.starts_with("//") || t.starts_with("--") && lang == "lua" {
            continue;
        }
        if t.starts_with('#') && !matches!(lang, "markdown" | "c" | "cpp" | "objective-c") {
            continue;
        }
        let enclosing = stack.iter().rev().find(|(ind, _, _)| *ind < indent).copied();
        let in_type = matches!(enclosing, Some((_, 5 | 11 | 23 | 10, _)));
        let in_fn = matches!(enclosing, Some((_, 6 | 9 | 12, _)));
        let top = enclosing.is_none();

        if lang == "markdown" {
            let level = t.chars().take_while(|c| *c == '#').count();
            if (1..=6).contains(&level) && t[level..].starts_with(' ') {
                let name = t[level..].trim().to_string();
                out.push(Sym { name, detail: String::new(), kind: 15, depth: level - 1, line: i, col: 0, first_line: i, end_line: i });
            }
            continue;
        }
        let next = lines.get(i + 1).copied();
        let declare = |t: &str, group: &mut Option<u32>| -> Option<Decl> {
            if lang == "go" && group.is_some() {
                if t.starts_with(')') {
                    *group = None;
                    return None;
                }
                return ident(t).map(|(n, _)| (n.to_string(), String::new(), group.unwrap()));
            }
            match lang {
                "rust" => scan_rust(t, in_type),
                "python" => scan_python(t, in_type),
                "javascript" | "javascriptreact" | "typescript" | "typescriptreact" => scan_js(t, in_type, top || in_fn),
                "go" => scan_go(t, top || in_fn, group),
                "lua" => scan_lua(t),
                "shellscript" => scan_shell(t),
                "ruby" => scan_ruby(t, in_type),
                "zig" => scan_zig(t, top),
                "toml" => (t.starts_with('[') && indent == 0)
                    .then(|| (t.trim_matches(|c| c == '[' || c == ']').to_string(), String::new(), 19)),
                "yaml" => (indent == 0 && !t.starts_with('-'))
                    .then(|| t.split_once(':').map(|(k, _)| k.trim().trim_matches('"').to_string()))
                    .flatten()
                    .filter(|k| !k.is_empty() && !k.contains(' '))
                    .map(|k| (k, String::new(), 20)),
                _ if c_like => scan_c_like(t, next, in_type, lang),
                _ => None,
            }
        };
        let mut decl = declare(t, &mut group);
        // A function whose parameters go on over the next lines: read it whole.
        if decl.as_ref().is_some_and(|d| matches!(d.2, 6 | 9 | 12)) && unbalanced(t) {
            let mut whole = t.to_string();
            let comment = if python { "#" } else { "//" };
            for more in lines.iter().skip(i + 1).take(40) {
                // Drop a trailing comment (outside strings).
                let code = code_chars(more);
                let cut = code
                    .iter()
                    .find(|&&(b, _)| more[b..].starts_with(comment))
                    .map(|&(b, _)| b)
                    .unwrap_or(more.len());
                whole.push(' ');
                whole.push_str(more[..cut].trim());
                if !unbalanced(&whole) {
                    break;
                }
            }
            let mut g = group;
            if let Some(d) = declare(&whole, &mut g) {
                decl = Some(d);
            }
        }
        let from_def = decl.is_some();
        let decls: Vec<Decl> = match decl {
            Some(d) => vec![d],
            // Variables: module level, class bodies and inside functions.
            None if top || in_type || in_fn => {
                let field = in_type && !in_fn;
                // A statement can go on over the next lines (Python).
                let mut stmt = t.to_string();
                if python {
                    for (j, more) in lines.iter().enumerate().skip(i + 1) {
                        if !continued[j] {
                            break;
                        }
                        let code = code_chars(more);
                        let cut = code.iter().find(|c| c.1 == '#').map(|c| c.0).unwrap_or(more.len());
                        stmt = stmt.trim_end().trim_end_matches('\\').to_string();
                        stmt.push(' ');
                        stmt.push_str(more[..cut].trim());
                    }
                }
                variables(lang, &stmt)
                    .into_iter()
                    .map(|(n, ty)| {
                        let kind = if field { 8 } else if is_caps(&n) && !in_fn { 14 } else { 13 };
                        (n, ty, kind)
                    })
                    .collect()
            }
            None => Vec::new(),
        };
        if decls.is_empty() {
            continue;
        }
        while stack.last().is_some_and(|(ind, _, _)| *ind >= indent) {
            stack.pop();
        }
        let owner = stack.last().map(|e| e.2).unwrap_or(usize::MAX);
        for (name, detail, mut kind) in decls {
            // A property is shown as one, but its body is a function's.
            let mut holds = kind;
            if python && matches!(kind, 6 | 12) && py_property(&lines, i) {
                kind = 7;
                holds = 6;
            }
            let variable = !from_def || (matches!(kind, 7 | 8 | 13 | 14) && holds == kind);
            if variable && (name == "_" || !seen.insert((owner, name.clone()))) {
                continue;
            }
            let col = find_word(raw, &name).map(|b| raw[..b].chars().count()).unwrap_or(indent);
            // Decorators / attributes right above belong to the symbol.
            let first_line = if python { i - lines[..i].iter().rev().take_while(|l| l.trim().starts_with('@')).count() } else { i };
            out.push(Sym { name, detail, kind, depth: stack.len(), line: i, col, first_line, end_line: i });
            // Only what can hold other symbols encloses the lines below.
            if !variable {
                stack.push((indent, holds, out.len() - 1));
            }
        }
    }
    // A symbol runs until the next one at its level or above.
    let last = lines.len().saturating_sub(1);
    for i in 0..out.len() {
        let d = out[i].depth;
        out[i].end_line = out[i + 1..]
            .iter()
            .find(|s| s.depth <= d)
            .map(|s| s.first_line.saturating_sub(1).max(out[i].line))
            .unwrap_or(last);
    }
    // Python: a block ends before the next line that is not indented past it.
    if python {
        let indent_of = |l: &str| -> usize { l.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum() };
        for sym in &mut out {
            let own = indent_of(lines[sym.line]);
            let mut end = sym.line;
            for (j, l) in lines.iter().enumerate().skip(sym.line + 1) {
                let t = l.trim();
                if t.is_empty() || t.starts_with('#') || continued[j] {
                    if continued[j] {
                        end = j;
                    }
                    continue;
                }
                if indent_of(l) <= own {
                    break;
                }
                end = j;
            }
            sym.end_line = end;
        }
    }
    out
}

/// Byte offset of `word` in `s` as a whole word.
fn find_word(s: &str, word: &str) -> Option<usize> {
    let is_id = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    s.match_indices(word).map(|(b, _)| b).find(|&b| {
        !s[..b].chars().next_back().is_some_and(is_id) && !s[b + word.len()..].chars().next().is_some_and(is_id)
    })
}

/// Words that are never variable names.
const KEYWORDS: &[&str] = &[
    "if", "elif", "else", "while", "for", "try", "except", "finally", "return", "import", "from", "del", "pass",
    "raise", "assert", "global", "nonlocal", "yield", "await", "lambda", "not", "and", "or", "in",
    "is", "with", "as", "def", "class", "async", "None", "True", "False",
];

/// Plain names in a binding target: `a`, `a, b`, `(a, *rest)`, `[x, y]`, `{a, b: c}`.
fn target_names(s: &str) -> Vec<String> {
    let s = s.trim();
    // A whole target in brackets: `(a, b)`, `[x, y]`, `{a, b}`.
    let inner = if wrapped(s) { &s[1..s.len() - 1] } else { s };
    split_top(inner, ',')
        .into_iter()
        .flat_map(|part| {
            let part = part.trim();
            if part.starts_with(['(', '[', '{']) {
                // A nested tuple, if the brackets wrap it whole (else no names).
                return if wrapped(part) { target_names(part) } else { Vec::new() };
            }
            // JS `{key: alias = default}` binds `alias`.
            let part = split_top(part, '=').into_iter().next().unwrap_or("");
            let part = part.rsplit(':').next().unwrap_or("").trim();
            let part = part.trim_start_matches(['*', '.', '&']);
            let part = part.strip_prefix("mut ").or_else(|| part.strip_prefix("ref ")).unwrap_or(part).trim();
            // Attributes and subscripts (`self.x`, `d[k]`) are not new names.
            match ident(part) {
                Some((n, "")) if !KEYWORDS.contains(&n) => vec![n.to_string()],
                _ => Vec::new(),
            }
        })
        .collect()
}

/// Whether `s` is one bracketed group: its first bracket closes at its end.
fn wrapped(s: &str) -> bool {
    if !s.starts_with(['(', '[', '{']) || s.len() < 2 {
        return false;
    }
    let mut depth = 0i32;
    for (b, c) in code_chars(s) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return b == s.len() - 1;
                }
            }
            _ => {}
        }
    }
    false
}

/// `s` split at `sep` outside brackets and strings.
fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut from = 0;
    for (b, c) in code_chars(s) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ if c == sep && depth == 0 => {
                out.push(&s[from..b]);
                from = b + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[from..]);
    out
}

/// Positions of the plain `=` signs (assignments) of `t` outside brackets and
/// strings: not `==`, `<=`, `+=`, `:=`, `=>`…
fn assignments(t: &str) -> Vec<usize> {
    let code = code_chars(t);
    let mut depth = 0i32;
    let mut out = Vec::new();
    for (k, &(b, c)) in code.iter().enumerate() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '=' if depth == 0 => {
                let prev = k.checked_sub(1).map(|p| code[p].1);
                let next = code.get(k + 1).map(|x| x.1);
                let compound = prev.is_some_and(|p| "=!<>+-*/%&|^@:~.".contains(p));
                if !compound && next != Some('=') && next != Some('>') {
                    out.push(b);
                }
            }
            _ => {}
        }
    }
    out
}

/// `name: type` → (name, type); a bare target → its names with no type.
fn typed_targets(seg: &str, sep: char) -> Vec<(String, String)> {
    let code = code_chars(seg);
    let mut depth = 0i32;
    let colon = code.iter().find(|&&(_, c)| {
        match c {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth -= 1,
            _ => {}
        }
        c == sep && depth == 0
    });
    match colon {
        Some(&(b, _)) => {
            let ty = seg[b + 1..].trim().to_string();
            target_names(&seg[..b]).into_iter().map(|n| (n, ty.clone())).collect()
        }
        None => target_names(seg).into_iter().map(|n| (n, String::new())).collect(),
    }
}

/// Variables a statement binds: (name, type if written).
fn variables(lang: &str, t: &str) -> Vec<(String, String)> {
    match lang {
        "python" => {
            // Drop a comment; several statements on a line (`a = 1; b = 2`).
            let t = match code_chars(t).iter().find(|c| c.1 == '#') {
                Some(&(b, _)) => t[..b].trim_end(),
                None => t,
            };
            let parts = split_top(t, ';');
            if parts.len() > 1 {
                return parts.into_iter().flat_map(|p| variables(lang, p.trim())).collect();
            }
            let s = t.strip_prefix("async ").unwrap_or(t);
            // `if x: y = 1`: the header, then the statement after its colon.
            let headers = ["if ", "elif ", "else", "while ", "for ", "try", "except", "finally", "with "];
            if headers.iter().any(|h| s.starts_with(h)) {
                let mut depth = 0i32;
                let colon = code_chars(s).into_iter().find(|&(_, c)| {
                    match c {
                        '(' | '[' | '{' => depth += 1,
                        ')' | ']' | '}' => depth -= 1,
                        _ => {}
                    }
                    c == ':' && depth == 0
                });
                if let Some((c, _)) = colon {
                    let rest = s[c + 1..].trim();
                    if !rest.is_empty() && !s[..c].trim_start().starts_with("lambda") {
                        let mut out = variables(lang, &s[..=c]);
                        out.extend(variables(lang, rest));
                        return out;
                    }
                }
            }
            if s.starts_with('@') || s.starts_with("import ") || s.starts_with("from ") || s.starts_with("global ") {
                return Vec::new();
            }
            let except = s.strip_prefix("except").is_some_and(|r| r.is_empty() || r.starts_with([' ', ':', '(', '*']));
            if s.starts_with("with ") || except {
                // with open(p) as f, lock as (a, b):  /  except E as e:
                return s
                    .split(" as ")
                    .skip(1)
                    .flat_map(|part| {
                        let part = part.trim_end().trim_end_matches(':');
                        let end = if part.starts_with('(') { part.find(')').map(|e| e + 1) } else { part.find([',', ':', ')']) };
                        target_names(&part[..end.unwrap_or(part.len())])
                    })
                    .map(|n| (n, String::new()))
                    .collect();
            }
            if let Some(rest) = s.strip_prefix("for ") {
                let targets = rest.split(" in ").next().unwrap_or("");
                return target_names(targets).into_iter().map(|n| (n, String::new())).collect();
            }
            let eqs = assignments(t);
            if eqs.is_empty() {
                // A declaration without a value: `x: int`.
                let Some((n, after)) = ident(t) else { return Vec::new() };
                let after = after.trim_start();
                if KEYWORDS.contains(&n) || !after.starts_with(':') || t.ends_with(':') {
                    return Vec::new();
                }
                return vec![(n.to_string(), after[1..].trim().to_string())];
            }
            // a = b = …  /  x, y = …  /  name: type = …
            let mut out = Vec::new();
            let mut from = 0;
            for &e in &eqs {
                out.extend(typed_targets(&t[from..e], ':'));
                from = e + 1;
            }
            out
        }
        "rust" => {
            let Some(rest) = t.strip_prefix("let ") else { return Vec::new() };
            let end = assignments(rest).first().copied().unwrap_or(rest.trim_end_matches(';').len());
            let pat = rest[..end].trim();
            // `let Some(x) = …` and other enum / struct patterns are skipped.
            let head = pat.strip_prefix("mut ").unwrap_or(pat);
            let pattern = ident(head).is_some_and(|(n, after)| {
                after.trim_start().starts_with(['(', '{']) || after.starts_with("::") || n.starts_with(char::is_uppercase)
            });
            if pattern {
                return Vec::new();
            }
            typed_targets(pat, ':')
        }
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" => {
            let s = strip_modifiers(t, false);
            let Some(rest) = ["const ", "let ", "var "].iter().find_map(|k| s.strip_prefix(k)) else { return Vec::new() };
            let end = assignments(rest).first().copied().unwrap_or(rest.trim_end_matches(';').len());
            target_names(&rest[..end]).into_iter().map(|n| (n, String::new())).collect()
        }
        "go" => {
            // a, err := …
            let Some(at) = code_chars(t).iter().find(|&&(b, _)| t[b..].starts_with(":=")).map(|&(b, _)| b) else {
                return Vec::new();
            };
            let lhs = &t[..at];
            if ident(lhs.trim()).is_some_and(|(w, _)| ["if", "for", "switch", "select", "case"].contains(&w)) {
                return Vec::new();
            }
            target_names(lhs).into_iter().map(|n| (n, String::new())).collect()
        }
        _ => Vec::new(),
    }
}

fn scan_rust(t: &str, in_type: bool) -> Option<Decl> {
    if let Some(rest) = t.strip_prefix("macro_rules!") {
        return ident(rest.trim()).map(|(n, _)| (n.to_string(), String::new(), 12));
    }
    let s = strip_modifiers(t, true);
    let s = s.strip_prefix("const ").filter(|r| r.trim_start().starts_with("fn ")).unwrap_or(s);
    let (kw, rest) = ident(s)?;
    let rest = rest.trim_start();
    let named = |kind: u32| ident(rest).map(|(n, after)| (n.to_string(), after, kind));
    match kw {
        "fn" => named(if in_type { 6 } else { 12 }).map(|(n, a, k)| (n, signature(a), k)),
        "struct" | "union" => named(23).map(|(n, _, k)| (n, String::new(), k)),
        "enum" => named(10).map(|(n, _, k)| (n, String::new(), k)),
        "trait" => named(11).map(|(n, _, k)| (n, String::new(), k)),
        "type" => named(26).map(|(n, _, k)| (n, String::new(), k)),
        "mod" if !t.ends_with(';') => named(2).map(|(n, _, k)| (n, String::new(), k)),
        "const" => named(14).map(|(n, a, k)| (n, a.trim_start_matches(':').trim().trim_end_matches(';').to_string(), k)),
        "static" => {
            let rest = rest.strip_prefix("mut ").unwrap_or(rest);
            ident(rest).map(|(n, a)| (n.to_string(), a.trim_start_matches(':').trim().trim_end_matches(';').to_string(), 13))
        }
        "impl" => {
            let body = rest.trim_end_matches('{').trim();
            let body = body.split_once(" where").map(|(a, _)| a).unwrap_or(body);
            let body = if body.starts_with('<') {
                // impl<T: X> Foo<T>: drop the generics list.
                let mut depth = 0;
                let end = body.char_indices().find(|(_, c)| {
                    match c {
                        '<' => depth += 1,
                        '>' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                });
                end.map(|(i, _)| body[i + 1..].trim()).unwrap_or(body)
            } else {
                body
            };
            (!body.is_empty()).then(|| (format!("impl {body}"), String::new(), 5))
        }
        _ => None,
    }
}

fn scan_python(t: &str, in_class: bool) -> Option<Decl> {
    let s = t.strip_prefix("async ").unwrap_or(t);
    if let Some(rest) = s.strip_prefix("def ") {
        let (n, after) = ident(rest.trim_start())?;
        return Some((n.to_string(), py_signature(after), if in_class { 6 } else { 12 }));
    }
    if let Some(rest) = s.strip_prefix("class ") {
        let (n, _) = ident(rest.trim_start())?;
        return Some((n.to_string(), String::new(), 5));
    }
    None
}

fn scan_js(t: &str, in_type: bool, top: bool) -> Option<Decl> {
    let s = strip_modifiers(t, false);
    let (kw, rest) = ident(s)?;
    let rest = rest.trim_start();
    match kw {
        "function" => {
            let rest = rest.trim_start_matches('*').trim_start();
            let (n, after) = ident(rest)?;
            Some((n.to_string(), signature(after), 12))
        }
        "class" => ident(rest).map(|(n, _)| (n.to_string(), String::new(), 5)),
        "interface" => ident(rest).map(|(n, _)| (n.to_string(), String::new(), 11)),
        "enum" => ident(rest).map(|(n, _)| (n.to_string(), String::new(), 10)),
        "type" if rest.contains('=') => ident(rest).map(|(n, _)| (n.to_string(), String::new(), 26)),
        "namespace" | "module" => ident(rest).map(|(n, _)| (n.to_string(), String::new(), 2)),
        "const" | "let" | "var" if top => {
            let (n, after) = ident(rest)?;
            let after = after.trim_start();
            let is_fn = after.contains("=>") || after.contains("function");
            let kind = if is_fn { 12 } else if kw == "const" { 14 } else { 13 };
            Some((n.to_string(), String::new(), kind))
        }
        _ if in_type => {
            // Class / interface members: name(…) {, name = …, name: type.
            let s = s.strip_prefix("get ").or_else(|| s.strip_prefix("set ")).unwrap_or(s);
            let s = s.strip_prefix('#').unwrap_or(s);
            let (n, after) = ident(s)?;
            if NOT_FUNCTIONS.contains(&n) {
                return None;
            }
            let after = after.trim_start_matches('?').trim_start_matches('!').trim_start();
            if after.starts_with('(') || after.starts_with('<') {
                let kind = if n == "constructor" { 9 } else { 6 };
                Some((n.to_string(), signature(after), kind))
            } else if after.starts_with('=') || after.starts_with(':') {
                let ty = after.strip_prefix(':').map(|a| a.trim().trim_end_matches(';').trim_end_matches(',').to_string());
                Some((n.to_string(), ty.unwrap_or_default(), 7))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn scan_go(t: &str, top: bool, group: &mut Option<u32>) -> Option<Decl> {
    let (kw, rest) = ident(t)?;
    let rest = rest.trim_start();
    match kw {
        "func" => {
            if let Some(recv) = rest.strip_prefix('(') {
                let (recv, after) = recv.split_once(')')?;
                let (n, sig) = ident(after.trim_start())?;
                Some((n.to_string(), format!("({recv}) {}", signature(sig)), 6))
            } else {
                let (n, after) = ident(rest)?;
                Some((n.to_string(), signature(after), 12))
            }
        }
        "type" | "var" | "const" if top => {
            let kind = match kw {
                "var" => 13,
                "const" => 14,
                _ => 26,
            };
            if rest.starts_with('(') {
                *group = Some(kind);
                return None;
            }
            let (n, after) = ident(rest)?;
            let after = after.trim_start();
            let kind = if kw == "type" && after.starts_with("struct") {
                23
            } else if kw == "type" && after.starts_with("interface") {
                11
            } else {
                kind
            };
            Some((n.to_string(), String::new(), kind))
        }
        _ => None,
    }
}

fn scan_lua(t: &str) -> Option<Decl> {
    let s = t.strip_prefix("local ").unwrap_or(t);
    if let Some(rest) = s.strip_prefix("function ") {
        let name: String = rest.trim().chars().take_while(|c| *c != '(').collect();
        let after = &rest.trim()[name.len()..];
        return (!name.trim().is_empty()).then(|| (name.trim().to_string(), signature(after), 12));
    }
    let (n, after) = s.split_once('=')?;
    let n = n.trim();
    (after.trim_start().starts_with("function") && !n.is_empty() && !n.contains(' '))
        .then(|| (n.to_string(), signature(after.trim_start().trim_start_matches("function")), 12))
}

fn scan_shell(t: &str) -> Option<Decl> {
    if let Some(rest) = t.strip_prefix("function ") {
        let n: String = rest.trim().chars().take_while(|c| !c.is_whitespace() && *c != '(' && *c != '{').collect();
        return (!n.is_empty()).then(|| (n, String::new(), 12));
    }
    let (n, after) = t.split_once('(')?;
    let n = n.trim();
    (after.trim_start().starts_with(')') && !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || "_-:.".contains(c)))
        .then(|| (n.to_string(), String::new(), 12))
}

fn scan_ruby(t: &str, in_class: bool) -> Option<Decl> {
    let (kw, rest) = ident(t)?;
    let rest = rest.trim_start();
    let name: String = rest.chars().take_while(|c| !c.is_whitespace() && *c != '(' && *c != '<' && *c != ';').collect();
    if name.is_empty() {
        return None;
    }
    match kw {
        "def" => Some((name, String::new(), if in_class { 6 } else { 12 })),
        "class" => Some((name, String::new(), 5)),
        "module" => Some((name, String::new(), 2)),
        _ => None,
    }
}

fn scan_zig(t: &str, top: bool) -> Option<Decl> {
    let s = strip_modifiers(t, false);
    let (kw, rest) = ident(s)?;
    let (n, after) = ident(rest.trim_start())?;
    match kw {
        "fn" => Some((n.to_string(), signature(after), 12)),
        "const" | "var" if top || after.contains("struct") || after.contains("enum") => {
            let kind = if after.contains("struct") {
                23
            } else if after.contains("enum") || after.contains("union") {
                10
            } else if kw == "const" {
                14
            } else {
                13
            };
            Some((n.to_string(), String::new(), kind))
        }
        _ => None,
    }
}

fn scan_c_like(t: &str, next: Option<&str>, in_type: bool, lang: &str) -> Option<Decl> {
    if let Some(rest) = t.strip_prefix("#define ") {
        return ident(rest.trim()).map(|(n, _)| (n.to_string(), String::new(), 14));
    }
    if t.starts_with('#') || t.starts_with('@') && !t.starts_with("@interface") && !t.starts_with("@implementation") {
        return None;
    }
    let s = strip_modifiers(t, false);
    let s = s.strip_prefix("@").unwrap_or(s);
    let (kw, rest) = ident(s)?;
    let rest = rest.trim_start();
    let typed = |kind: u32| -> Option<Decl> {
        if t.ends_with(';') {
            return None; // forward declaration
        }
        let rest = rest.strip_prefix("class ").unwrap_or(rest); // enum class
        ident(rest).map(|(n, _)| (n.to_string(), String::new(), kind))
    };
    match kw {
        "class" | "record" | "object" | "implementation" | "extension" => return typed(5),
        "struct" | "union" => return typed(23),
        "enum" => return typed(10),
        "interface" | "protocol" | "trait" => return typed(11),
        "namespace" | "package" if !t.ends_with(';') => return typed(3),
        // Swift / Kotlin / Scala / Dart keywords.
        "func" | "fun" | "def" => {
            let (n, after) = ident(rest)?;
            return Some((n.to_string(), signature(after), if in_type { 6 } else { 12 }));
        }
        "init" if lang == "swift" => return Some(("init".into(), signature(rest), 9)),
        "var" | "let" | "val" => {
            let (n, after) = ident(rest)?;
            let ty = after.trim_start().strip_prefix(':').map(|a| a.split('=').next().unwrap_or("").trim().to_string());
            return Some((n.to_string(), ty.unwrap_or_default(), if in_type { 7 } else { 13 }));
        }
        _ => {}
    }
    // C / C++ / Java / C# function definitions: `type name(args) {`.
    if t.ends_with(';') || t.ends_with(',') {
        return None;
    }
    let paren = t.find('(')?;
    let head = t[..paren].trim_end();
    if head.contains('=') || head.contains('"') || head.contains('.') || head.contains("->") || head.contains('<') && !head.contains('>') {
        return None;
    }
    let opens = t.ends_with('{') || t.ends_with(')') && next.is_some_and(|n| n.trim_start().starts_with('{'));
    let opens = opens || t.ends_with("const") || t.contains(") {") || t.ends_with(") override {");
    if !opens {
        return None;
    }
    let words: Vec<&str> = head.split_whitespace().collect();
    let name = words.last()?.trim_start_matches(['*', '&']);
    let first = words.first().map(|w| w.trim_start_matches(['*', '&'])).unwrap_or("");
    if NOT_FUNCTIONS.contains(&first) || NOT_FUNCTIONS.contains(&name) || name.is_empty() {
        return None;
    }
    // A return type is needed, unless it is a constructor or Class::method.
    if words.len() < 2 && !name.contains("::") && !in_type {
        return None;
    }
    if !name.chars().all(|c| c.is_alphanumeric() || "_:~".contains(c)) {
        return None;
    }
    let kind = if in_type || name.contains("::") { 6 } else { 12 };
    Some((name.to_string(), signature(&t[paren..]), kind))
}

/// Language of `path` for the scan (a few more than the LSP ids).
fn scan_lang(path: &Path) -> &'static str {
    match language_id(path) {
        "plaintext" => match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
            "java" => "java",
            "kt" | "kts" => "kotlin",
            "cs" => "csharp",
            "scala" => "scala",
            "dart" => "dart",
            "rb" | "rake" => "ruby",
            _ => "plaintext",
        },
        l => l,
    }
}

// ------------------------------------------------------------------ app

impl App {
    fn outline_visible(&self) -> bool {
        self.sidebar_visible && self.show_files && self.panel == SidebarPanel::Outline
    }

    /// Keep the outline in step with the active file. Returns when to look again.
    pub(super) fn outline_tick(&mut self) -> Option<Instant> {
        if !self.outline_visible() {
            return None;
        }
        let Some(ed) = self.files.get(self.active_file) else {
            if self.outline.shown.is_some() || !self.outline.syms.is_empty() {
                self.outline = Outline::default();
                self.redraw();
            }
            return None;
        };
        let (path, untitled, version) = (ed.path.clone(), ed.untitled, ed.version);
        let now = Instant::now();
        let o = &mut self.outline;
        let same_file = o.path == path && o.untitled == untitled;
        if !same_file {
            *o = Outline { path: path.clone(), untitled, ..Outline::default() };
        }
        if o.seen != Some(version) {
            o.seen = Some(version);
            // A file just switched to is listed at once; edits wait a moment.
            o.seen_at = Some(if same_file && o.shown.is_some() { now } else { now - DEBOUNCE });
        }
        if o.requested == Some(version) {
            // Waiting for the server: meanwhile, show the scan.
            let at = o.req_at.unwrap_or(now) + LSP_PATIENCE;
            if o.shown != Some(version) && o.req.is_some() {
                if now >= at {
                    if !(o.lsp && same_file) {
                        self.outline_scan();
                    }
                    return None;
                }
                return Some(at);
            }
            return None;
        }
        let due = o.seen_at.unwrap_or(now) + DEBOUNCE;
        if now < due {
            return Some(due);
        }
        o.requested = Some(version);
        let id = if untitled == 0 { self.lsp.document_symbols(&path) } else { None };
        let o = &mut self.outline;
        match id {
            Some(id) => {
                o.req = Some(id);
                o.req_at = Some(now);
                Some(now + LSP_PATIENCE)
            }
            None => {
                o.req = None;
                self.outline_scan();
                None
            }
        }
    }

    /// List the active file's symbols from its text.
    fn outline_scan(&mut self) {
        let Some(ed) = self.files.get(self.active_file) else { return };
        let syms = scan(&ed.text(), scan_lang(&ed.path));
        let o = &mut self.outline;
        o.syms = syms;
        o.lsp = false;
        o.shown = Some(ed.version);
        self.redraw();
    }

    pub(super) fn on_outline_symbols(&mut self, id: i64, path: PathBuf, syms: Option<Vec<RawSym>>, utf8: bool) {
        if self.outline.req != Some(id) {
            return;
        }
        self.outline.req = None;
        let Some(ed) = self.files.get(self.active_file).filter(|e| e.path == path && self.outline.path == path) else {
            return;
        };
        let version = self.outline.requested;
        match syms {
            Some(raw) => {
                let syms = raw
                    .into_iter()
                    .map(|r| {
                        let (line, col) = ed.line_col(char_from_lsp(ed, r.at, utf8));
                        let first_line = ed.line_col(char_from_lsp(ed, r.start, utf8)).0.min(line);
                        let end_line = ed.line_col(char_from_lsp(ed, r.end, utf8)).0.max(line);
                        Sym { name: r.name, detail: r.detail, kind: r.kind, depth: r.depth, line, col, first_line, end_line }
                    })
                    .collect();
                let o = &mut self.outline;
                o.syms = syms;
                o.lsp = true;
                o.shown = version;
                self.redraw();
            }
            // The server could not answer (busy, or a file it does not know):
            // keep what it said last, else scan the text.
            None if self.outline.lsp => self.outline.shown = version,
            None => self.outline_scan(),
        }
    }

    /// Put the cursor on symbol `i` and focus the editor.
    pub(super) fn outline_jump(&mut self, i: usize) {
        let Some(sym) = self.outline.syms.get(i).cloned() else { return };
        let rows = self.editor_geom.map(|g| g.rows).unwrap_or(20);
        let Some(ed) = self.files.get_mut(self.active_file) else { return };
        if ed.path != self.outline.path {
            return;
        }
        let line = sym.line.min(ed.rope.len_lines().saturating_sub(1));
        let c = ed.line_start(line) + sym.col.min(ed.line_len(line));
        let back = (ed.path.clone(), ed.cursor);
        ed.single();
        ed.set_cursor(c, false);
        ed.center_cursor(rows);
        self.nav_back.push(back);
        if self.nav_back.len() > 100 {
            self.nav_back.remove(0);
        }
        self.focus_editor = true;
        self.redraw();
    }

    pub(super) fn draw_outline_panel(&mut self, r: &mut Renderer, l: &Layout, sb: Rect, y: f32) {
        r.font(FontArea::Files);
        let th = &self.theme;
        let (cw, ch) = (r.glyphs.cell_w, r.glyphs.cell_h);
        let (sb_bg, sb_fg, sb_active, muted, accent) = (th.sb_bg, th.sb_fg, th.sb_active, th.sb_muted, th.accent);
        let ansi = th.ansi;
        let x0 = sb.x + cw;
        let inner = ((sb.w - 2.0 * cw) / cw).floor().max(4.0) as usize;
        let (mx, my) = self.mouse;
        let path = self.files.get(self.active_file).map(|e| e.path.clone());
        let source = match (&path, self.outline.shown.is_some(), self.outline.lsp) {
            (Some(p), true, true) => self.lsp.server_name(p).unwrap_or_else(|| "language server".into()),
            (Some(_), true, false) => "text scan".into(),
            _ => String::new(),
        };
        let ed = self.files.get(self.active_file);
        let name = ed.map(|e| e.name()).unwrap_or_default();
        self.panel_header(r, x0, y, inner, "OUTLINE", &name);
        let top = y + ch * 1.35;
        let bottom = sb.h - ch * 1.6;
        self.files_rect = Rect { x: sb.x, y: top, w: sb.w, h: (bottom - top).max(0.0) };
        let visible = ((bottom - top) / ch).floor().max(0.0) as usize;
        // Footer: where the symbols come from.
        if !source.is_empty() {
            r.text(x0, bottom + ch * 0.3, &source, with_alpha(muted, 0.8), false, inner);
        }
        let o = &self.outline;
        let msg = if ed.is_none() {
            Some("(no file open)")
        } else if o.shown.is_none() {
            Some("(listing symbols…)")
        } else if o.syms.is_empty() {
            Some("(no symbols)")
        } else {
            None
        };
        if let Some(msg) = msg {
            r.text(x0, top, msg, muted, false, inner);
            return;
        }
        let cur_line = ed.map(|e| e.line_of(e.cursor)).unwrap_or(0);
        let current = o.current(cur_line);
        let n = o.syms.len();
        let max_scroll = n.saturating_sub(visible);
        let mut scroll = o.scroll.min(max_scroll);
        // Follow the cursor: bring its symbol into view when it changes.
        if let Some(c) = current.filter(|_| current != o.follow) {
            if c < scroll {
                scroll = c;
            } else if c >= scroll + visible {
                scroll = (c + 1).saturating_sub(visible);
            }
        }
        let guide = mix(sb_bg, sb_fg, 0.16);
        let lw = l.scale.max(1.0);
        const INDENT: usize = 2;
        let mut hits = Vec::new();
        for (i, s) in o.syms.iter().enumerate().skip(scroll).take(visible) {
            let ry = top + (i - scroll) as f32 * ch;
            let rect = Rect { x: sb.x, y: ry, w: sb.w, h: ch };
            let (rx, rw) = (sb.x + l.scale * 4.0, sb.w - l.scale * 8.0);
            if Some(i) == current {
                r.rect(rx, ry, rw, ch, sb_active);
                r.rect(rx, ry, (2.0 * l.scale).round(), ch, accent);
            } else if rect.contains(mx, my) {
                r.rect(rx, ry, rw, ch, mix(sb_bg, sb_active, 0.6));
            }
            let depth = s.depth.min(inner.saturating_sub(8) / INDENT);
            for d in 0..depth {
                let gx = (x0 + (d * INDENT) as f32 * cw + cw * 0.5).round();
                r.rect(gx, ry, lw, ch, guide);
            }
            let x = x0 + (depth * INDENT) as f32 * cw;
            let room = inner.saturating_sub(depth * INDENT + 2);
            let (b, ci) = badge(s.kind);
            let bc = if ci == 8 { muted } else { ansi[ci] };
            r.text(x, ry, b, bc, true, 1);
            let name_color = if Some(i) == current { sb_fg } else { mix(sb_fg, muted, 0.2) };
            let used = r.text(x + 2.0 * cw, ry, &s.name, name_color, false, room);
            if !s.detail.is_empty() && used + 2 < room {
                r.text(x + (2 + used + 1) as f32 * cw, ry, &s.detail, with_alpha(muted, 0.85), false, room - used - 1);
            }
            hits.push((rect, Hit::Symbol(i)));
        }
        if max_scroll > 0 {
            let track = bottom - top;
            let thumb = (track * visible as f32 / n as f32).max(ch);
            let ty = top + (track - thumb) * scroll as f32 / max_scroll as f32;
            let sx = match self.sidebar_pos {
                SidebarPosition::Left => sb.x + sb.w - 5.0 * l.scale,
                SidebarPosition::Right => sb.x + 2.0 * l.scale,
            };
            r.rect(sx, ty, 3.0 * l.scale, thumb, with_alpha(muted, 0.6));
        }
        self.hits.extend(hits);
        self.outline.scroll = scroll;
        self.outline.follow = current;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(syms: &[Sym]) -> Vec<(String, u32, usize)> {
        syms.iter().map(|s| (s.name.clone(), s.kind, s.depth)).collect()
    }

    fn n(name: &str, kind: u32, depth: usize) -> (String, u32, usize) {
        (name.to_string(), kind, depth)
    }

    #[test]
    fn scans_rust() {
        let src = "//! doc\nuse x;\n\npub(crate) const MAX: usize = 3;\n#[derive(Debug)]\npub struct Foo {\n    a: u8,\n}\n\nimpl<T: Clone> Bar<T> for Foo where T: Copy {\n    pub async fn new(x: u8) -> Self {\n        if x {}\n    }\n}\n\nfn main() {}\n/* fn hidden() {} \n*/\nmod tests;\nmod inner {\n    enum E { A }\n}\n";
        let s = scan(src, "rust");
        assert_eq!(
            names(&s),
            [n("MAX", 14, 0), n("Foo", 23, 0), n("impl Bar<T> for Foo", 5, 0), n("new", 6, 1), n("main", 12, 0), n("inner", 2, 0), n("E", 10, 1)]
        );
        assert_eq!(s[3].detail, "(x: u8) -> Self");
        assert_eq!((s[3].line, s[3].col), (10, 17));
        // Ranges: `impl` runs until `main`.
        assert_eq!((s[2].first_line, s[2].end_line), (9, 14));
    }

    #[test]
    fn scans_python() {
        let src = "\"\"\"Module.\n\ndef not_this():\n\"\"\"\nimport os\nMAX = 3\nname: str = 'x'\n\nclass A(B):\n    kind = 1\n    def f(self, x):\n        y = 2\n        def inner():\n            pass\n\nasync def main():\n    if x == 1:\n        pass\n";
        let s = scan(src, "python");
        assert_eq!(
            names(&s),
            [n("MAX", 14, 0), n("name", 13, 0), n("A", 5, 0), n("kind", 8, 1), n("f", 6, 1), n("y", 13, 2), n("inner", 12, 2), n("main", 12, 0)]
        );
        assert_eq!(s[4].detail, "(self, x)");
    }

    #[test]
    fn python_strings_signatures_and_blocks() {
        // A prefixed triple-quoted string used to swallow the rest of the file.
        let src = r#"class Specifier:
    _regex = r"""
        def not_this(): (
    """
    @property
    def version(self) -> str:
        return self._v

    async def fetch(
        self,  # the client
        url: str = "(",
    ) -> dict[str, Any]:
        def helper(x): ...
        result = f'''{url}
class Fake:
'''
        return result

    def stop(self): ...

if TYPE_CHECKING:
    X = 1
def main(): pass
"#;
        let s = scan(src, "python");
        assert_eq!(
            names(&s),
            [
                n("Specifier", 5, 0),
                n("_regex", 8, 1),
                n("version", 7, 1),
                n("fetch", 6, 1),
                n("helper", 12, 2),
                n("result", 13, 2),
                n("stop", 6, 1),
                n("X", 14, 0),
                n("main", 12, 0)
            ]
        );
        assert_eq!(s[3].detail, r#"(self, url: str = "(") -> dict[str, Any]"#);
        assert_eq!(s[6].detail, "(self)");
        // The decorator belongs to the property; `helper` ends on its own line.
        assert_eq!((s[2].first_line, s[2].end_line), (4, 6));
        assert_eq!((s[4].first_line, s[4].end_line), (12, 12));
        assert_eq!(s[3].end_line, 16);
    }

    #[test]
    fn local_variables() {
        let py = r#"def load(path: str, retries=3):
    data: dict[str, int] = {}
    total = count = 0
    first, *rest = path.split("/")
    self.cache = {}
    d["k"] = 1
    total += 1
    if retries == 2 and (n := 3):
        total = 5
        flag: bool
    for i, (k, v) in enumerate(items):
        pass
    with open(path) as f, lock as (a, b):
        text = f.read()
    try:
        pass
    except OSError as err:
        log(level=1, msg="x = y")
    result = [x for x in data]
    return result

class A:
    def m(self):
        y = 1
"#;
        let s = scan(py, "python");
        let got: Vec<(String, u32, usize)> = names(&s);
        let want = [
            n("load", 12, 0),
            n("data", 13, 1),
            n("total", 13, 1),
            n("count", 13, 1),
            n("first", 13, 1),
            n("rest", 13, 1),
            n("flag", 13, 1),
            n("i", 13, 1),
            n("k", 13, 1),
            n("v", 13, 1),
            n("f", 13, 1),
            n("a", 13, 1),
            n("b", 13, 1),
            n("text", 13, 1),
            n("err", 13, 1),
            n("result", 13, 1),
            n("A", 5, 0),
            n("m", 6, 1),
            n("y", 13, 2),
        ];
        assert_eq!(got, want);
        assert_eq!(s[1].detail, "dict[str, int]");
        // Columns point at the name, not at a word that contains it.
        assert_eq!(s[7].col, 8);

        // Tricky targets; `(a` once recursed forever.
        let py = r#"def g(self):
    for (fname, line), (cc, ns) in \
            self.stats.items():
        pass
    exceptions = []
    undefined = object()
    d[k, line2] = 1
    x = 1; y = 2  # z = 3
    if ok: flag = 'a=b'
    match = re.match(p, s)
    (a = 1
"#;
        let s = scan(py, "python");
        let got: Vec<String> = s.iter().skip(1).map(|x| x.name.clone()).collect();
        assert_eq!(got, ["fname", "line", "cc", "ns", "exceptions", "undefined", "x", "y", "flag", "match"]);

        let rs = "fn main() {\n    let mut count: usize = 0;\n    let (a, mut b) = pair();\n    let Some(x) = opt else { return };\n    let v = vec![1];\n}\n";
        let s = scan(rs, "rust");
        assert_eq!(names(&s), [n("main", 12, 0), n("count", 13, 1), n("a", 13, 1), n("b", 13, 1), n("v", 13, 1)]);
        assert_eq!(s[1].detail, "usize");

        let ts = "function run(): void {\n  const { a, b: alias } = obj;\n  let n = 1;\n  const inner = () => 2;\n}\n";
        let s = scan(ts, "typescript");
        assert_eq!(names(&s), [n("run", 12, 0), n("a", 13, 1), n("alias", 13, 1), n("n", 13, 1), n("inner", 12, 1)]);

        let go = "func main() {\n\tconn, err := dial()\n\tif v, ok := m[k]; ok {\n\t}\n\tvar buf bytes.Buffer\n}\n";
        let s = scan(go, "go");
        assert_eq!(names(&s), [n("main", 12, 0), n("conn", 13, 1), n("err", 13, 1), n("buf", 13, 1)]);
    }

    #[test]
    fn rust_signature_over_several_lines() {
        let src = "impl A {\n    pub fn draw(\n        &mut self,\n        r: &mut Renderer,\n    ) -> Option<usize> {\n    }\n}\n";
        let s = scan(src, "rust");
        assert_eq!(s[1].detail, "(&mut self, r: &mut Renderer) -> Option<usize>");
    }

    #[test]
    fn scans_typescript_and_go() {
        let src = "export default class Store {\n  private items: Item[] = [];\n  constructor(x: number) {}\n  async load(id: string): Promise<void> {\n    if (x) {}\n  }\n}\nexport const add = (a, b) => a + b;\nconst LIMIT = 10;\ninterface P { }\nfunction* gen() {}\n";
        let s = scan(src, "typescript");
        assert_eq!(
            names(&s),
            [n("Store", 5, 0), n("items", 7, 1), n("constructor", 9, 1), n("load", 6, 1), n("add", 12, 0), n("LIMIT", 14, 0), n("P", 11, 0), n("gen", 12, 0)]
        );
        let go = "package main\n\nconst (\n\tA = 1\n\tB = 2\n)\n\ntype Server struct {\n}\n\nfunc (s *Server) Run(ctx context.Context) error {\n}\n\nfunc main() {\n}\n";
        let s = scan(go, "go");
        assert_eq!(names(&s), [n("A", 14, 0), n("B", 14, 0), n("Server", 23, 0), n("Run", 6, 0), n("main", 12, 0)]);
        assert_eq!(s[3].detail, "(s *Server) (ctx context.Context) error");
    }

    #[test]
    fn scans_c_and_markdown() {
        let c = "#include <stdio.h>\n#define MAX 10\nstruct point;\nstruct point {\n  int x;\n};\nstatic int add(int a, int b)\n{\n  return a + b;\n}\nint main(void) {\n  if (x) {\n  }\n  foo(1);\n}\n";
        let s = scan(c, "c");
        assert_eq!(names(&s), [n("MAX", 14, 0), n("point", 23, 0), n("add", 12, 0), n("main", 12, 0)]);
        let md = "# Title\ntext\n## Part\n```\n# not a heading? still is\n```\n### Sub\n";
        let s = scan(md, "markdown");
        assert_eq!(s[0].name, "Title");
        assert_eq!((s[1].name.as_str(), s[1].depth), ("Part", 1));
    }

    #[test]
    fn current_symbol_is_the_innermost() {
        let s = scan("impl A {\n    fn f() {\n        x\n    }\n}\nfn g() {}\n", "rust");
        let o = Outline { syms: s, ..Outline::default() };
        assert_eq!(o.current(0), Some(0));
        assert_eq!(o.current(2), Some(1));
        assert_eq!(o.current(5), Some(2));
    }
}
