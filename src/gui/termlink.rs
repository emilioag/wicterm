//! ⌘-click on the terminal: web links open in the browser, paths (with an
//! optional `:line:col`, as compilers and test runners print them) open in
//! the editor. The text is read from the screen, so a link wrapped over a
//! row's last column continues on the next row.

use super::*;
use std::path::Path;

/// Half a blink of the cursor, and how long it blinks after it last moved.
const BLINK: Duration = Duration::from_millis(530);
const BLINK_FOR: Duration = Duration::from_secs(30);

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

/// The OSC 8 link under `cell` and all its cells (a wrapped one included).
fn hyperlink_at(links: &[proto::Hyperlink], cell: (u16, u16)) -> Option<(Link, Vec<(u16, u16)>)> {
    let h = links.iter().find(|h| h.row == cell.1 && (h.start..h.end).contains(&cell.0))?;
    let cells = links.iter().filter(|o| o.group == h.group).flat_map(|o| (o.start..o.end).map(move |c| (c, o.row))).collect();
    Some((uri_link(&h.uri)?, cells))
}

/// A hyperlink's target: a file (file://host/path, as `ls --hyperlink`
/// prints them; a line after `:` or `#` as some tools add) or a URL.
fn uri_link(uri: &str) -> Option<Link> {
    let Some(rest) = uri.strip_prefix("file://") else {
        return (!uri.trim().is_empty()).then(|| Link::Url(uri.to_string()));
    };
    // The host part, then the path; only this machine's files.
    let path = &rest[rest.find('/')?..];
    let (path, line) = match path.rsplit_once('#').or_else(|| path.rsplit_once(':')) {
        Some((p, n)) if n.parse::<u32>().is_ok() => (p, n.parse().ok()),
        _ => (path, None),
    };
    Some(Link::Path(percent_decode(path), line, None))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("x"), 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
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
        // A link the program marked (OSC 8) wins over the text.
        if let Some((link, cells)) = self.frame_extra.as_ref().and_then(|x| hyperlink_at(&x.links, cell)) {
            return Some((link, cells));
        }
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

    /// Whether the cursor blinks: `[terminal] cursor_blink`, or the program
    /// asked for it. Decided here, so the setting applies at once, to every
    /// tab, whatever daemon runs them.
    fn cursor_blinks(&self) -> bool {
        self.focused && (self.cfg.terminal.cursor_blink || self.frame_extra.as_ref().is_some_and(|x| x.blink))
    }

    /// Whether the cursor shows now: always, unless it blinks (on 530 ms,
    /// off 530 ms from its last move; steady after a while still, and while
    /// the window is in the background).
    pub(super) fn cursor_blink_on(&self) -> bool {
        if !self.cursor_blinks() {
            return true;
        }
        let t = self.blink_from.elapsed();
        t >= BLINK_FOR || (t.as_millis() / BLINK.as_millis()) % 2 == 0
    }

    /// When the blinking cursor next changes (redrawing it if it did already).
    pub(super) fn blink_tick(&mut self) -> Option<Instant> {
        if !self.cursor_blinks() {
            return None;
        }
        if self.cursor_blink_on() != self.blink_shown {
            self.redraw();
        }
        let t = self.blink_from.elapsed();
        if t >= BLINK_FOR {
            return None;
        }
        let n = t.as_millis() / BLINK.as_millis() + 1;
        Some(self.blink_from + BLINK * n as u32)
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
    fn hyperlinks() {
        let h = |row, start, end, group, uri: &str| proto::Hyperlink { row, start, end, group, uri: uri.into() };
        let links = vec![h(0, 5, 10, 0, "https://ex.com"), h(1, 0, 3, 0, "https://ex.com"), h(1, 4, 6, 1, "file://mac.local/tmp/a%20b.rs#12")];
        let (l, cells) = hyperlink_at(&links, (1, 1)).unwrap();
        assert_eq!(l, Link::Url("https://ex.com".into()));
        assert_eq!(cells.len(), 8);
        assert_eq!(hyperlink_at(&links, (5, 1)).unwrap().0, Link::Path("/tmp/a b.rs".into(), Some(12), None));
        assert!(hyperlink_at(&links, (3, 1)).is_none());
        assert_eq!(uri_link("file:///Users/x/src"), Some(Link::Path("/Users/x/src".into(), None, None)));
        assert_eq!(percent_decode("%zz%41"), "%zzA");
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
