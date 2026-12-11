//! ⌘-click on the terminal: web links open in the browser, paths (with an
//! optional `:line:col`, as compilers and test runners print them) open in
//! the editor. The text is read from the screen, so a link wrapped over a
//! row's last column continues on the next row.

use super::*;
use std::path::Path;

/// What a ⌘-click on the terminal reaches.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Link {
    Url(String),
    /// A path as printed, with the line and column it names (1-based).
    Path(String, Option<u32>, Option<u32>),
}

/// The link under `cell` and the cells it covers.
pub(super) fn link_at(f: &proto::Frame, cell: (u16, u16)) -> Option<(Link, Vec<(u16, u16)>)> {
    let (cols, rows) = (f.cols as usize, f.rows as usize);
    if cols == 0 || cell.1 as usize >= rows {
        return None;
    }
    let at = |r: usize, c: usize| &f.cells[r * cols + c];
    let full = |r: usize| at(r, cols - 1).c != ' ';
    // Rows joined when one fills its last column (a soft wrap), a few at most.
    let mut first = cell.1 as usize;
    while first > 0 && full(first - 1) && cell.1 as usize - first < 4 {
        first -= 1;
    }
    let mut last = cell.1 as usize;
    while last + 1 < rows && full(last) && last - (cell.1 as usize) < 4 {
        last += 1;
    }
    let mut chars: Vec<char> = Vec::new();
    let mut pos: Vec<(u16, u16)> = Vec::new();
    let mut click = None;
    for r in first..=last {
        for c in 0..cols {
            let cl = at(r, c);
            if cl.flags & flags::WIDE_SPACER != 0 {
                continue;
            }
            if (r, c) == (cell.1 as usize, cell.0 as usize) {
                click = Some(chars.len());
            }
            chars.push(if cl.extra.is_some() { '\u{fffd}' } else { cl.c });
            pos.push((c as u16, r as u16));
        }
    }
    let (s, e) = token(&chars, click?)?;
    let text: String = chars[s..e].iter().collect();
    Some((classify(&text)?, pos[s..e].to_vec()))
}

/// The run of link characters around `i`, without the punctuation that
/// usually follows a link in prose.
fn token(chars: &[char], i: usize) -> Option<(usize, usize)> {
    let stop = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '|' | '│' | '\u{fffd}');
    if stop(*chars.get(i)?) {
        return None;
    }
    let mut s = i;
    while s > 0 && !stop(chars[s - 1]) {
        s -= 1;
    }
    let mut e = i + 1;
    while e < chars.len() && !stop(chars[e]) {
        e += 1;
    }
    // Leading brackets and trailing punctuation are not part of it; a closing
    // bracket stays when the link opened one (wikipedia/Foo_(bar)).
    while s < e && matches!(chars[s], '(' | '[' | '{') {
        s += 1;
    }
    loop {
        if e <= s {
            return None;
        }
        let c = chars[e - 1];
        let open = |o: char| chars[s..e].iter().filter(|&&x| x == o).count();
        let close = |x: char| chars[s..e].iter().filter(|&&y| y == x).count();
        let drop = match c {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => close(')') > open('('),
            ']' => close(']') > open('['),
            '}' => close('}') > open('{'),
            _ => false,
        };
        if !drop {
            break;
        }
        e -= 1;
    }
    (i >= s && i < e).then_some((s, e))
}

fn classify(t: &str) -> Option<Link> {
    for scheme in ["https://", "http://", "file://", "mailto:", "ftp://"] {
        if let Some(k) = t.find(scheme) {
            let url = &t[k..];
            return (url.len() > scheme.len()).then(|| Link::Url(url.to_string()));
        }
    }
    if let Some(rest) = t.strip_prefix("www.") {
        return rest.contains('.').then(|| Link::Url(format!("https://{t}")));
    }
    // path, path:line, path:line:col, path(line) — the line parts are digits.
    let (mut p, mut line, mut col) = (t, None, None);
    let mut parts: Vec<&str> = t.split(':').collect();
    let num = |s: &str| (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<u32>().ok()).flatten();
    if parts.len() >= 3 && num(parts[parts.len() - 1]).is_some() && num(parts[parts.len() - 2]).is_some() {
        col = num(parts.pop().unwrap());
        line = num(parts.pop().unwrap());
        p = &t[..parts.join(":").len()];
    } else if parts.len() >= 2 && num(parts[parts.len() - 1]).is_some() {
        line = num(parts.pop().unwrap());
        p = &t[..parts.join(":").len()];
    } else if let Some(open) = t.rfind('(')
        && t.ends_with(')')
        && let Some(n) = num(&t[open + 1..t.len() - 1])
    {
        line = Some(n);
        p = &t[..open];
    }
    if p.is_empty() || !p.chars().any(|c| c.is_alphanumeric()) {
        return None;
    }
    Some(Link::Path(p.to_string(), line, col))
}

impl App {
    /// The link under the mouse while ⌘ is held: what it is and its cells.
    pub(super) fn term_link_under_mouse(&self) -> Option<(Link, Vec<(u16, u16)>)> {
        if !self.mods.super_key() {
            return None;
        }
        let (x, y) = self.mouse;
        let cell = self.cell_at(x, y)?;
        let (link, cells) = link_at(self.frame.as_ref()?, cell)?;
        match &link {
            Link::Url(_) => Some((link, cells)),
            Link::Path(p, ..) => self.resolve_term_path(p).map(|_| (link, cells)),
        }
    }

    /// A printed path as a file or folder that exists: absolute, from `~`,
    /// from the tab's directory or from the project root.
    fn resolve_term_path(&self, p: &str) -> Option<PathBuf> {
        let p = p.strip_prefix("file://").unwrap_or(p);
        let path = if let Some(rest) = p.strip_prefix("~/") {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(rest))?
        } else {
            PathBuf::from(p)
        };
        if path.is_absolute() {
            return path.exists().then_some(path);
        }
        let mut bases = Vec::new();
        if let Some(c) = self.active_cwd() {
            bases.push(c);
        }
        bases.extend(self.tree.root.clone());
        // git diff prints a/… and b/… for the same file.
        let bare = path.strip_prefix("a").or_else(|_| path.strip_prefix("b")).ok().map(Path::to_path_buf);
        bases.iter().flat_map(|b| std::iter::once(b.join(&path)).chain(bare.iter().map(|q| b.join(q)))).find(|q| q.exists())
    }

    /// ⌘-click on the terminal: true when it opened a link.
    pub(super) fn term_open_link(&mut self) -> bool {
        let Some((link, _)) = self.term_link_under_mouse() else { return false };
        match link {
            Link::Url(u) => {
                let _ = std::process::Command::new("open").arg(&u).spawn();
            }
            Link::Path(p, line, col) => {
                let Some(path) = self.resolve_term_path(&p) else { return false };
                if path.is_dir() {
                    let _ = std::process::Command::new("open").arg(&path).spawn();
                } else if let Some(n) = line {
                    let pos = (n.saturating_sub(1), col.unwrap_or(1).saturating_sub(1));
                    self.jump_to(&path, pos, true);
                } else if !self.open_file(&path) {
                    let _ = std::process::Command::new("open").arg(&path).spawn();
                }
            }
        }
        self.redraw();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tok(s: &str, at: usize) -> Option<String> {
        let c: Vec<char> = s.chars().collect();
        token(&c, at).map(|(a, b)| c[a..b].iter().collect())
    }

    #[test]
    fn tokens() {
        assert_eq!(tok("see https://ex.com/a.", 8).as_deref(), Some("https://ex.com/a"));
        assert_eq!(tok("(https://en.wikipedia.org/wiki/Foo_(bar))", 5).as_deref(), Some("https://en.wikipedia.org/wiki/Foo_(bar)"));
        assert_eq!(tok("at src/main.rs:12:5:", 6).as_deref(), Some("src/main.rs:12:5"));
        assert_eq!(tok("a b", 1), None);
    }

    #[test]
    fn kinds() {
        assert_eq!(classify("https://ex.com"), Some(Link::Url("https://ex.com".into())));
        assert_eq!(classify("url=https://ex.com/x"), Some(Link::Url("https://ex.com/x".into())));
        assert_eq!(classify("www.ex.com"), Some(Link::Url("https://www.ex.com".into())));
        assert_eq!(classify("src/main.rs:12:5"), Some(Link::Path("src/main.rs".into(), Some(12), Some(5))));
        assert_eq!(classify("src/main.rs:12"), Some(Link::Path("src/main.rs".into(), Some(12), None)));
        assert_eq!(classify("foo.py(33)"), Some(Link::Path("foo.py".into(), Some(33), None)));
        assert_eq!(classify("Cargo.toml"), Some(Link::Path("Cargo.toml".into(), None, None)));
        assert_eq!(classify("---"), None);
    }
}
