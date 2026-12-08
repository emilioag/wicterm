//! Markdown preview, drawn the way GitHub renders a README: Primer's light or
//! dark colours (after the window's theme), its type scale and spacing, GFM
//! (tables, task lists, strikethrough, alerts) and the HTML READMEs use
//! (`<p align>`, `<img>`, `<table>`, `<sub>`, `<details>`…).
//!
//! Source → `Block`s (parse) → positioned `Item`s for a width (layout) → quads.

use super::glyphs::{Glyphs, Run};
use super::render::{Renderer, Rgba};
use super::{Hit, Rect};
use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

// ------------------------------------------------------------------ model

#[derive(Clone, Copy, PartialEq, Default, Debug)]
enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Default, PartialEq, Debug)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    sub: bool,
    sup: bool,
    small: bool,
    link: Option<Rc<str>>,
}

#[derive(Debug)]
enum Inline {
    Text(String, Style),
    Break,
    Image { src: String, alt: String, w: Option<f32>, h: Option<f32>, link: Option<Rc<str>> },
}

#[derive(Debug)]
enum Block {
    /// `tight`: text of a tight list item or HTML (no margins of its own).
    Para { inl: Vec<Inline>, align: Align, tight: bool },
    Heading { level: u8, inl: Vec<Inline>, align: Align, anchor: String },
    Code { lang: String, text: String },
    Quote { alert: Option<BlockQuoteKind>, blocks: Vec<Block> },
    List { start: Option<u64>, items: Vec<ListItem> },
    Table { align: Align, rows: Vec<Row> },
    Div { blocks: Vec<Block> },
    Details { id: u32, summary: Vec<Inline>, blocks: Vec<Block> },
    Rule,
}

#[derive(Debug)]
struct ListItem {
    task: Option<bool>,
    blocks: Vec<Block>,
}

#[derive(Debug, Default)]
struct Row {
    head: bool,
    cells: Vec<Cell>,
}

#[derive(Debug)]
struct Cell {
    align: Align,
    inl: Vec<Inline>,
}

// ------------------------------------------------------------------ parse

enum Frame {
    Root(Vec<Block>),
    Quote(Option<BlockQuoteKind>, Vec<Block>),
    List(Option<u64>, Vec<ListItem>),
    Item(Option<bool>, Vec<Block>),
    /// HTML `<div>` / `<center>` (tag name), with its alignment.
    Div(Align, Vec<Block>, &'static str),
    Details(u32, Vec<Inline>, Vec<Block>),
    Table { align: Align, aligns: Vec<Align>, rows: Vec<Row>, row: Option<Row>, cell: Option<Align>, head: bool },
}

#[derive(Default)]
struct Builder {
    stack: Vec<Frame>,
    inl: Vec<Inline>,
    bold: u32,
    italic: u32,
    strike: u32,
    code: u32,
    sub: u32,
    sup: u32,
    small: u32,
    links: Vec<Rc<str>>,
    heading: Option<(u8, Option<String>)>,
    palign: Option<Align>,
    explicit: bool,
    code_block: Option<(String, String)>,
    image: Option<(String, String)>,
    pre: Option<String>,
    summary: bool,
    meta: bool,
    details: u32,
    slugs: HashMap<String, usize>,
    /// Footnote label, put before the definition's first paragraph.
    prefix: Option<String>,
}

fn parse(src: &str) -> Vec<Block> {
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM
        | Options::ENABLE_HEADING_ATTRIBUTES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut b = Builder { stack: vec![Frame::Root(Vec::new())], ..Default::default() };
    for ev in Parser::new_ext(src, opts) {
        b.event(ev);
    }
    b.flush();
    while b.stack.len() > 1 {
        b.pop();
    }
    match b.stack.pop() {
        Some(Frame::Root(v)) => v,
        _ => Vec::new(),
    }
}

fn align_attr(attrs: &[(String, String)]) -> Option<Align> {
    let v = attrs.iter().find(|(k, _)| k == "align")?.1.to_lowercase();
    Some(match v.as_str() {
        "center" | "middle" => Align::Center,
        "right" => Align::Right,
        _ => Align::Left,
    })
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// GitHub's heading anchor: lower case, punctuation dropped, spaces → "-".
fn slug(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

fn plain(inl: &[Inline]) -> String {
    let mut s = String::new();
    for i in inl {
        match i {
            Inline::Text(t, _) => s.push_str(t),
            Inline::Break => s.push(' '),
            Inline::Image { alt, .. } => s.push_str(alt),
        }
    }
    s
}

impl Builder {
    fn style(&self) -> Style {
        Style {
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code: self.code > 0,
            sub: self.sub > 0,
            sup: self.sup > 0,
            small: self.small > 0,
            link: self.links.last().filter(|l| !l.is_empty()).cloned(),
        }
    }

    fn text(&mut self, t: &str) {
        if self.meta {
            return;
        }
        if let Some((_, buf)) = &mut self.code_block {
            buf.push_str(t);
            return;
        }
        if let Some(buf) = &mut self.pre {
            buf.push_str(t);
            return;
        }
        if let Some((_, alt)) = &mut self.image {
            alt.push_str(t);
            return;
        }
        let st = self.style();
        self.text_styled(t, st);
    }

    fn text_styled(&mut self, t: &str, st: Style) {
        if let Some(Inline::Text(prev, ps)) = self.inl.last_mut() {
            if *ps == st {
                prev.push_str(t);
                return;
            }
        }
        self.inl.push(Inline::Text(t.to_string(), st));
    }

    fn in_cell(&self) -> bool {
        matches!(self.stack.last(), Some(Frame::Table { cell: Some(_), .. }))
    }

    fn cur_align(&self) -> Align {
        for f in self.stack.iter().rev() {
            match f {
                Frame::Div(a, _, _) => return *a,
                Frame::Root(_) | Frame::Quote(..) | Frame::Item(..) | Frame::Details(..) => return Align::Left,
                _ => {}
            }
        }
        Align::Left
    }

    /// Turn the pending inline content into a paragraph (or heading).
    fn flush(&mut self) {
        if self.in_cell() || self.summary {
            return;
        }
        let inl = std::mem::take(&mut self.inl);
        let has = inl.iter().any(|i| match i {
            Inline::Text(t, _) => !t.trim().is_empty(),
            Inline::Image { .. } => true,
            Inline::Break => false,
        });
        let align = self.palign.take().unwrap_or_else(|| self.cur_align());
        let tight = !std::mem::take(&mut self.explicit);
        if let Some((level, id)) = self.heading.take() {
            if has {
                let base = id.unwrap_or_else(|| slug(&plain(&inl)));
                let n = self.slugs.entry(base.clone()).or_insert(0);
                let anchor = if *n == 0 { base.clone() } else { format!("{base}-{n}") };
                *n += 1;
                self.push(Block::Heading { level, inl, align, anchor });
            }
        } else if has {
            self.push(Block::Para { inl, align, tight });
        }
    }

    fn push(&mut self, b: Block) {
        match self.stack.last_mut() {
            Some(
                Frame::Root(v) | Frame::Quote(_, v) | Frame::Item(_, v) | Frame::Div(_, v, _) | Frame::Details(_, _, v),
            ) => v.push(b),
            Some(Frame::List(_, items)) => items.push(ListItem { task: None, blocks: vec![b] }),
            Some(Frame::Table { .. }) | None => {}
        }
    }

    fn open(&mut self, f: Frame) {
        self.flush();
        self.stack.push(f);
    }

    /// Close the innermost frame `is` matches (and any left open inside it).
    fn close(&mut self, is: impl Fn(&Frame) -> bool) {
        self.flush();
        let Some(pos) = self.stack.iter().rposition(&is) else { return };
        if pos == 0 {
            return;
        }
        while self.stack.len() > pos {
            self.pop();
        }
    }

    fn pop(&mut self) {
        self.flush();
        let Some(f) = self.stack.pop() else { return };
        let block = match f {
            Frame::Root(v) => {
                self.stack.push(Frame::Root(v));
                return;
            }
            Frame::Quote(alert, blocks) => Block::Quote { alert, blocks },
            Frame::List(start, items) => Block::List { start, items },
            Frame::Item(task, blocks) => {
                if let Some(Frame::List(_, items)) = self.stack.last_mut() {
                    items.push(ListItem { task, blocks });
                    return;
                }
                Block::Div { blocks }
            }
            Frame::Div(_, blocks, _) => Block::Div { blocks },
            Frame::Details(id, summary, blocks) => Block::Details { id, summary, blocks },
            Frame::Table { align, mut rows, row, .. } => {
                rows.extend(row.filter(|r| !r.cells.is_empty()));
                Block::Table { align, rows }
            }
        };
        self.push(block);
    }

    fn table(&mut self) -> Option<(&mut Option<Row>, &mut Option<Align>, &mut Vec<Row>, &mut bool, &Vec<Align>)> {
        match self.stack.last_mut() {
            Some(Frame::Table { row, cell, rows, head, aligns, .. }) => Some((row, cell, rows, head, aligns)),
            _ => None,
        }
    }

    fn start_row(&mut self, is_head: bool) {
        self.end_row();
        if let Some((row, _, _, head, _)) = self.table() {
            *row = Some(Row { head: is_head || *head, cells: Vec::new() });
        }
    }

    fn end_row(&mut self) {
        self.end_cell();
        if let Some((row, _, rows, _, _)) = self.table() {
            if let Some(r) = row.take().filter(|r| !r.cells.is_empty()) {
                rows.push(r);
            }
        }
    }

    fn start_cell(&mut self, align: Option<Align>, th: bool) {
        self.end_cell();
        self.inl.clear();
        if let Some((row, cell, _, head, aligns)) = self.table() {
            let r = row.get_or_insert_with(|| Row { head: *head, cells: Vec::new() });
            r.head |= th;
            let a = align.or_else(|| aligns.get(r.cells.len()).copied()).unwrap_or_default();
            *cell = Some(a);
        }
    }

    fn end_cell(&mut self) {
        let inl = std::mem::take(&mut self.inl);
        if let Some((row, cell, _, head, _)) = self.table() {
            if let Some(align) = cell.take() {
                row.get_or_insert_with(|| Row { head: *head, cells: Vec::new() }).cells.push(Cell { align, inl });
            }
        } else {
            self.inl = inl;
        }
    }

    fn image(&mut self, src: String, alt: String, w: Option<f32>, h: Option<f32>) {
        let link = self.links.last().filter(|l| !l.is_empty()).cloned();
        self.inl.push(Inline::Image { src, alt, w, h, link });
    }

    fn event(&mut self, ev: Event) {
        match ev {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => self.text(&t),
            Event::Code(t) => {
                let st = Style { code: true, ..self.style() };
                self.text_styled(&t, st);
            }
            Event::InlineMath(t) | Event::DisplayMath(t) => {
                let st = Style { code: true, ..self.style() };
                self.text_styled(&t, st);
            }
            Event::Html(h) | Event::InlineHtml(h) => self.html(&h),
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.inl.push(Inline::Break),
            Event::Rule => {
                self.flush();
                self.push(Block::Rule);
            }
            Event::FootnoteReference(l) => {
                let st = Style { sup: true, link: Some(format!("#fn-{l}").into()), ..self.style() };
                self.text_styled(&format!("[{l}]"), st);
            }
            Event::TaskListMarker(done) => {
                if let Some(Frame::Item(task, _)) = self.stack.last_mut() {
                    *task = Some(done);
                }
            }
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => {
                if self.in_cell() {
                    if !self.inl.is_empty() {
                        self.inl.push(Inline::Break);
                    }
                    return;
                }
                self.flush();
                self.explicit = true;
                if let Some(l) = self.prefix.take() {
                    self.text_styled(&format!("{l}. "), Style { bold: true, ..Style::default() });
                }
            }
            Tag::Heading { level, id, .. } => {
                self.flush();
                let n = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                self.heading = Some((n, id.map(|s| s.to_string())));
            }
            Tag::BlockQuote(kind) => self.open(Frame::Quote(kind, Vec::new())),
            Tag::CodeBlock(kind) => {
                self.flush();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code_block = Some((lang, String::new()));
            }
            Tag::List(start) => self.open(Frame::List(start, Vec::new())),
            Tag::Item => self.open(Frame::Item(None, Vec::new())),
            Tag::FootnoteDefinition(l) => {
                self.open(Frame::Div(Align::Left, Vec::new(), "footnote"));
                self.prefix = Some(l.to_string());
            }
            Tag::Table(aligns) => {
                let aligns = aligns
                    .iter()
                    .map(|a| match a {
                        pulldown_cmark::Alignment::Center => Align::Center,
                        pulldown_cmark::Alignment::Right => Align::Right,
                        _ => Align::Left,
                    })
                    .collect();
                self.open(Frame::Table { align: Align::Left, aligns, rows: Vec::new(), row: None, cell: None, head: false });
            }
            Tag::TableHead => self.start_row(true),
            Tag::TableRow => self.start_row(false),
            Tag::TableCell => self.start_cell(None, false),
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Superscript => self.sup += 1,
            Tag::Subscript => self.sub += 1,
            Tag::Link { dest_url, .. } => self.links.push(Rc::from(dest_url.as_ref())),
            Tag::Image { dest_url, .. } => self.image = Some((dest_url.to_string(), String::new())),
            Tag::MetadataBlock(_) => self.meta = true,
            Tag::HtmlBlock => {}
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.flush(),
            TagEnd::BlockQuote(_) => self.close(|f| matches!(f, Frame::Quote(..))),
            TagEnd::CodeBlock => {
                if let Some((lang, mut text)) = self.code_block.take() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    self.push(Block::Code { lang, text });
                }
            }
            TagEnd::List(_) => self.close(|f| matches!(f, Frame::List(..))),
            TagEnd::Item => self.close(|f| matches!(f, Frame::Item(..))),
            TagEnd::FootnoteDefinition => self.close(|f| matches!(f, Frame::Div(_, _, "footnote"))),
            TagEnd::Table => {
                self.end_row();
                self.close(|f| matches!(f, Frame::Table { .. }));
            }
            TagEnd::TableHead | TagEnd::TableRow => self.end_row(),
            TagEnd::TableCell => self.end_cell(),
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Superscript => self.sup = self.sup.saturating_sub(1),
            TagEnd::Subscript => self.sub = self.sub.saturating_sub(1),
            TagEnd::Link => {
                self.links.pop();
            }
            TagEnd::Image => {
                if let Some((src, alt)) = self.image.take() {
                    self.image(src, alt, None, None);
                }
            }
            TagEnd::MetadataBlock(_) => self.meta = false,
            _ => {}
        }
    }

    // ---- the HTML GitHub keeps

    fn html(&mut self, h: &str) {
        for tok in html_tokens(h) {
            match tok {
                Tok::Text(t) => {
                    if self.summary || !t.trim().is_empty() || !self.inl.is_empty() {
                        self.text(&t);
                    }
                }
                Tok::Open(name, attrs) => self.html_open(&name, &attrs),
                Tok::Close(name) => self.html_close(&name),
            }
        }
    }

    fn html_open(&mut self, name: &str, attrs: &[(String, String)]) {
        let px = |k: &str| attr(attrs, k).and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok());
        match name {
            "p" => {
                if self.in_cell() {
                    if !self.inl.is_empty() {
                        self.inl.push(Inline::Break);
                    }
                    return;
                }
                self.flush();
                self.palign = align_attr(attrs);
                self.explicit = true;
            }
            "div" => self.open(Frame::Div(align_attr(attrs).unwrap_or_else(|| self.cur_align()), Vec::new(), "div")),
            "center" => self.open(Frame::Div(Align::Center, Vec::new(), "center")),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush();
                let level = name[1..].parse().unwrap_or(1);
                self.heading = Some((level, attr(attrs, "id").map(str::to_string)));
                self.palign = align_attr(attrs);
            }
            "br" => self.inl.push(Inline::Break),
            "img" => {
                let src = attr(attrs, "src").unwrap_or("").to_string();
                let alt = attr(attrs, "alt").unwrap_or("").to_string();
                self.image(src, alt, px("width"), px("height"));
            }
            "a" => self.links.push(Rc::from(attr(attrs, "href").unwrap_or(""))),
            "b" | "strong" => self.bold += 1,
            "i" | "em" => self.italic += 1,
            "s" | "del" | "strike" => self.strike += 1,
            "code" | "kbd" | "tt" | "samp" => self.code += 1,
            "sub" => self.sub += 1,
            "sup" => self.sup += 1,
            "small" => self.small += 1,
            "hr" => {
                self.flush();
                self.push(Block::Rule);
            }
            "table" => self.open(Frame::Table {
                align: align_attr(attrs).unwrap_or_else(|| self.cur_align()),
                aligns: Vec::new(),
                rows: Vec::new(),
                row: None,
                cell: None,
                head: false,
            }),
            "thead" => {
                if let Some((_, _, _, head, _)) = self.table() {
                    *head = true;
                }
            }
            "tbody" | "tfoot" => {
                if let Some((_, _, _, head, _)) = self.table() {
                    *head = false;
                }
            }
            "tr" => self.start_row(false),
            "td" | "th" => self.start_cell(align_attr(attrs), name == "th"),
            "ul" => self.open(Frame::List(None, Vec::new())),
            "ol" => self.open(Frame::List(Some(attr(attrs, "start").and_then(|s| s.parse().ok()).unwrap_or(1)), Vec::new())),
            "li" => {
                if matches!(self.stack.last(), Some(Frame::Item(..))) {
                    self.pop();
                }
                self.open(Frame::Item(None, Vec::new()));
            }
            "blockquote" => self.open(Frame::Quote(None, Vec::new())),
            "details" => {
                self.details += 1;
                self.open(Frame::Details(self.details, Vec::new(), Vec::new()));
            }
            "summary" => {
                self.flush();
                self.summary = true;
            }
            "pre" => {
                self.flush();
                self.pre = Some(String::new());
            }
            _ => {}
        }
    }

    fn html_close(&mut self, name: &str) {
        match name {
            "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.flush(),
            "div" => self.close(|f| matches!(f, Frame::Div(_, _, "div"))),
            "center" => self.close(|f| matches!(f, Frame::Div(_, _, "center"))),
            "a" => {
                self.links.pop();
            }
            "b" | "strong" => self.bold = self.bold.saturating_sub(1),
            "i" | "em" => self.italic = self.italic.saturating_sub(1),
            "s" | "del" | "strike" => self.strike = self.strike.saturating_sub(1),
            "code" | "kbd" | "tt" | "samp" => self.code = self.code.saturating_sub(1),
            "sub" => self.sub = self.sub.saturating_sub(1),
            "sup" => self.sup = self.sup.saturating_sub(1),
            "small" => self.small = self.small.saturating_sub(1),
            "table" => {
                self.end_row();
                self.close(|f| matches!(f, Frame::Table { .. }));
            }
            "tr" => self.end_row(),
            "td" | "th" => self.end_cell(),
            "ul" | "ol" => self.close(|f| matches!(f, Frame::List(..))),
            "li" => self.close(|f| matches!(f, Frame::Item(..))),
            "blockquote" => self.close(|f| matches!(f, Frame::Quote(..))),
            "summary" => {
                if self.summary {
                    self.summary = false;
                    let inl = std::mem::take(&mut self.inl);
                    if let Some(Frame::Details(_, s, _)) = self.stack.last_mut() {
                        *s = inl;
                    }
                }
            }
            "details" => self.close(|f| matches!(f, Frame::Details(..))),
            "pre" => {
                if let Some(text) = self.pre.take() {
                    let text = text.trim_matches('\n').to_string();
                    self.push(Block::Code { lang: String::new(), text });
                }
            }
            _ => {}
        }
    }
}

enum Tok {
    Open(String, Vec<(String, String)>),
    Close(String),
    Text(String),
}

fn entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.find(';').filter(|&e| e <= 10);
        let decoded = end.and_then(|e| {
            let name = &rest[1..e];
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                "copy" => Some('©'),
                "reg" => Some('®'),
                "middot" => Some('·'),
                "mdash" => Some('—'),
                "ndash" => Some('–'),
                "hellip" => Some('…'),
                "rarr" => Some('→'),
                "larr" => Some('←'),
                "times" => Some('×'),
                n if n.starts_with("#x") || n.starts_with("#X") => u32::from_str_radix(&n[2..], 16).ok().and_then(char::from_u32),
                n if n.starts_with('#') => n[1..].parse().ok().and_then(char::from_u32),
                _ => None,
            }?;
            Some((c, e))
        });
        match decoded {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Tags and text of an HTML fragment (comments dropped, names lower-cased).
fn html_tokens(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    let mut text = String::new();
    while i < b.len() {
        if b[i] == b'<' {
            if s[i..].starts_with("<!--") {
                i = s[i..].find("-->").map(|e| i + e + 3).unwrap_or(b.len());
                continue;
            }
            let close = b.get(i + 1) == Some(&b'/');
            let start = if close { i + 2 } else { i + 1 };
            if b.get(start).is_some_and(|c| c.is_ascii_alphabetic()) {
                // Find the end of the tag, skipping quoted attribute values.
                let mut j = start;
                let mut quote = 0u8;
                while j < b.len() {
                    match b[j] {
                        q @ (b'"' | b'\'') if quote == 0 => quote = q,
                        q if q == quote => quote = 0,
                        b'>' if quote == 0 => break,
                        _ => {}
                    }
                    j += 1;
                }
                if !text.is_empty() {
                    out.push(Tok::Text(entities(&std::mem::take(&mut text))));
                }
                let inner = s[start..j.min(b.len())].trim_end_matches('/');
                let name_end = inner.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(inner.len());
                let name = inner[..name_end].to_lowercase();
                if close {
                    out.push(Tok::Close(name));
                } else {
                    out.push(Tok::Open(name, html_attrs(&inner[name_end..])));
                }
                i = j + 1;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        text.push(ch);
        i += ch.len_utf8();
    }
    if !text.is_empty() {
        out.push(Tok::Text(entities(&text)));
    }
    out
}

fn html_attrs(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut it = s.char_indices().peekable();
    while let Some(&(i, c)) = it.peek() {
        if c.is_whitespace() || c == '/' {
            it.next();
            continue;
        }
        let mut end = i;
        while let Some(&(j, c)) = it.peek() {
            if c.is_whitespace() || c == '=' {
                break;
            }
            end = j + c.len_utf8();
            it.next();
        }
        let key = s[i..end].to_lowercase();
        while it.peek().is_some_and(|(_, c)| c.is_whitespace()) {
            it.next();
        }
        let mut val = String::new();
        if it.peek().is_some_and(|(_, c)| *c == '=') {
            it.next();
            while it.peek().is_some_and(|(_, c)| c.is_whitespace()) {
                it.next();
            }
            match it.peek().map(|(_, c)| *c) {
                Some(q @ ('"' | '\'')) => {
                    it.next();
                    for (_, c) in it.by_ref() {
                        if c == q {
                            break;
                        }
                        val.push(c);
                    }
                }
                _ => {
                    while let Some(&(_, c)) = it.peek() {
                        if c.is_whitespace() {
                            break;
                        }
                        val.push(c);
                        it.next();
                    }
                }
            }
        }
        if !key.is_empty() {
            out.push((key, entities(&val)));
        }
    }
    out
}

// ---------------------------------------------------------------- colours

fn hex(s: &str) -> Rgba {
    let s = s.trim_start_matches('#');
    let v = u32::from_str_radix(s, 16).unwrap_or(0);
    let (rgb, a) = if s.len() == 8 { (v >> 8, (v & 0xff) as f32 / 255.0) } else { (v, 1.0) };
    [((rgb >> 16) & 0xff) as f32 / 255.0, ((rgb >> 8) & 0xff) as f32 / 255.0, (rgb & 0xff) as f32 / 255.0, a]
}

/// Primer's colours for markdown (github.com, light or dark default).
#[derive(Clone, Copy)]
struct Pal {
    dark: bool,
    canvas: Rgba,
    fg: Rgba,
    muted: Rgba,
    accent: Rgba,
    border: Rgba,
    border_muted: Rgba,
    subtle: Rgba,
    code_bg: Rgba,
    /// note, tip, important, warning, caution
    alerts: [Rgba; 5],
    check: Rgba,
}

impl Pal {
    fn new(dark: bool) -> Self {
        if dark {
            Pal {
                dark,
                canvas: hex("#0d1117"),
                fg: hex("#f0f6fc"),
                muted: hex("#9198a1"),
                accent: hex("#4493f8"),
                border: hex("#3d444d"),
                border_muted: hex("#3d444db3"),
                subtle: hex("#151b23"),
                code_bg: hex("#656c7633"),
                alerts: [hex("#4493f8"), hex("#3fb950"), hex("#ab7df8"), hex("#d29922"), hex("#f85149")],
                check: hex("#1f6feb"),
            }
        } else {
            Pal {
                dark,
                canvas: hex("#ffffff"),
                fg: hex("#1f2328"),
                muted: hex("#59636e"),
                accent: hex("#0969da"),
                border: hex("#d1d9e0"),
                border_muted: hex("#d1d9e0b3"),
                subtle: hex("#f6f8fa"),
                code_bg: hex("#818b981f"),
                alerts: [hex("#0969da"), hex("#1a7f37"), hex("#8250df"), hex("#9a6700"), hex("#d1242f")],
                check: hex("#0969da"),
            }
        }
    }
}

// ----------------------------------------------------------------- layout

/// A decoded picture (straight-alpha RGBA, premultiplied by tiny-skia).
pub struct Img {
    id: u64,
    pix: tiny_skia::Pixmap,
}

enum Item {
    Rect { x: f32, y: f32, w: f32, h: f32, r: f32, color: Rgba },
    Text { x: f32, y: f32, run: Rc<Run>, color: Rgba, clip: Option<[f32; 4]> },
    Image { x: f32, y: f32, w: f32, h: f32, img: Rc<Img> },
}

#[derive(Default)]
struct Layout {
    items: Vec<Item>,
    height: f32,
    links: Vec<([f32; 4], Rc<str>)>,
    details: Vec<([f32; 4], u32)>,
    anchors: HashMap<String, f32>,
}

#[derive(Clone)]
struct Fonts {
    sans: String,
    mono: String,
}

/// Base font of a run of inline content.
#[derive(Clone, Copy)]
struct Base {
    size: f32,
    weight: u16,
    color: Rgba,
    lh: f32,
}

enum AKind {
    Word { run: Rc<Run>, color: Rgba, size: f32, rise: f32, strike: bool, code: Option<u32>, pad_l: f32 },
    Image { img: Option<Rc<Img>>, alt: String },
    Break,
}

struct Atom {
    kind: AKind,
    w: f32,
    h: f32,
    /// Width of the space after it (0: none).
    space: f32,
    asc: f32,
    desc: f32,
    link: Option<Rc<str>>,
}

/// Ascent / descent of the font's glyph box, as a share of its size.
const ASC: f32 = 0.93;
const DESC: f32 = 0.24;

struct Lx<'a> {
    g: &'a mut Glyphs,
    pal: Pal,
    /// Physical px per CSS px.
    s: f32,
    fonts: Fonts,
    out: Layout,
    open: &'a HashSet<u32>,
    images: &'a mut HashMap<String, Option<Rc<Img>>>,
    dir: PathBuf,
    first_base: Option<f32>,
    code_groups: u32,
}

fn load_image(path: &Path) -> Option<Img> {
    let pix = tiny_skia::Pixmap::load_png(path).ok()?;
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    Some(Img { id: h.finish(), pix })
}

impl Lx<'_> {
    fn image(&mut self, src: &str) -> Option<Rc<Img>> {
        if let Some(i) = self.images.get(src) {
            return i.clone();
        }
        let local = !src.contains("://") && !src.starts_with("data:") && !src.is_empty();
        let img = local
            .then(|| {
                let p = src.split(['?', '#']).next().unwrap_or(src);
                let p = percent_decode(p);
                let p = p.trim_start_matches("./");
                let path = if let Some(abs) = p.strip_prefix('/') { repo_root(&self.dir).join(abs) } else { self.dir.join(p) };
                load_image(&path).map(Rc::new)
            })
            .flatten();
        self.images.insert(src.to_string(), img.clone());
        img
    }

    fn space_w(&mut self, family: &str, size: f32, weight: u16, italic: bool) -> f32 {
        self.g.shape_run(family, size, weight, italic, " ").width
    }

    /// Break inline content into words, codes and pictures.
    fn atoms(&mut self, inl: &[Inline], base: Base, max_w: f32) -> Vec<Atom> {
        let s = self.s;
        let mut out: Vec<Atom> = Vec::new();
        let mut pending_space = 0.0f32;
        let mut prev_code = false;
        for i in inl {
            match i {
                Inline::Break => {
                    out.push(Atom { kind: AKind::Break, w: 0.0, h: 0.0, space: 0.0, asc: 0.0, desc: 0.0, link: None });
                    pending_space = 0.0;
                    prev_code = false;
                }
                Inline::Image { src, alt, w, h, link } => {
                    if pending_space > 0.0 {
                        if let Some(a) = out.last_mut() {
                            a.space = pending_space;
                        }
                        pending_space = 0.0;
                    }
                    let img = self.image(src);
                    let (iw, ih) = match &img {
                        Some(im) => {
                            let (nw, nh) = (im.pix.width() as f32, im.pix.height() as f32);
                            let (cw, chh) = match (w, h) {
                                (Some(w), Some(h)) => (*w, *h),
                                (Some(w), None) => (*w, w * nh / nw),
                                (None, Some(h)) => (h * nw / nh, *h),
                                (None, None) => (nw, nh),
                            };
                            let (mut pw, mut ph) = (cw * s, chh * s);
                            if pw > max_w && max_w > 0.0 {
                                ph *= max_w / pw;
                                pw = max_w;
                            }
                            (pw.round(), ph.round())
                        }
                        None => {
                            // Not drawable here (remote, SVG…): a badge with its alt text.
                            let label = if alt.is_empty() { "image" } else { alt.as_str() };
                            let tw = self.g.shape_run(&self.fonts.sans, 11.0 * s, 500, false, label).width;
                            ((tw + 12.0 * s).round(), (20.0 * s).round())
                        }
                    };
                    let alt = if alt.is_empty() { "image".to_string() } else { alt.clone() };
                    out.push(Atom { kind: AKind::Image { img, alt }, w: iw, h: ih, space: 0.0, asc: ih, desc: 0.0, link: link.clone() });
                    prev_code = false;
                }
                Inline::Text(t, st) => {
                    let mut size = base.size;
                    if st.code {
                        size *= 0.85;
                    }
                    if st.sub || st.sup {
                        size *= 0.75;
                    } else if st.small {
                        size *= 0.85;
                    }
                    let family = if st.code { self.fonts.mono.clone() } else { self.fonts.sans.clone() };
                    let weight = if st.bold { 600.max(base.weight) } else { base.weight };
                    let italic = st.italic && !st.code;
                    let color = if st.link.is_some() { self.pal.accent } else { base.color };
                    let rise = if st.sub { -0.25 * size } else if st.sup { 0.5 * size } else { 0.0 };
                    // sub / sup do not change the line's height (line-height: 0).
                    let (asc, desc) = if st.sub || st.sup {
                        (0.0, 0.0)
                    } else {
                        let lead = (base.lh * size - (ASC + DESC) * size) / 2.0;
                        (ASC * size + lead, DESC * size + lead)
                    };
                    let sp = self.space_w(&family, size, weight, italic);
                    if !(st.code && prev_code) {
                        self.code_groups += 1;
                    }
                    let group = self.code_groups;
                    for (k, word) in t.split(|c: char| c.is_whitespace() && c != '\u{a0}').enumerate() {
                        if k > 0 {
                            pending_space = pending_space.max(sp);
                        }
                        if word.is_empty() {
                            continue;
                        }
                        if pending_space > 0.0 {
                            if let Some(a) = out.last_mut() {
                                if !matches!(a.kind, AKind::Break) {
                                    a.space = pending_space;
                                }
                            }
                            pending_space = 0.0;
                        }
                        let run = self.g.shape_run(&family, size, weight, italic, word);
                        let auto = st.link.is_none() && (word.starts_with("https://") || word.starts_with("http://"));
                        let link = if auto {
                            Some(Rc::from(word.trim_end_matches(['.', ',', ')', ';', ':'])))
                        } else {
                            st.link.clone()
                        };
                        let color = if auto { self.pal.accent } else { color };
                        let w = run.width;
                        out.push(Atom {
                            kind: AKind::Word { run, color, size, rise, strike: st.strike, code: st.code.then_some(group), pad_l: 0.0 },
                            w,
                            h: 0.0,
                            space: 0.0,
                            asc,
                            desc,
                            link,
                        });
                    }
                    prev_code = st.code;
                }
            }
        }
        // Inline code is padded by .4em left and right of each span.
        let group = |a: Option<&Atom>| match a.map(|a| &a.kind) {
            Some(AKind::Word { code: Some(g), .. }) => Some(*g),
            _ => None,
        };
        for i in 0..out.len() {
            let Some(g) = group(out.get(i)) else { continue };
            let AKind::Word { size, .. } = out[i].kind else { continue };
            let pad = (0.4 * size).round();
            if i == 0 || group(out.get(i - 1)) != Some(g) {
                if let AKind::Word { pad_l, .. } = &mut out[i].kind {
                    *pad_l = pad;
                }
                out[i].w += pad;
            }
            if group(out.get(i + 1)) != Some(g) {
                out[i].w += pad;
            }
        }
        out
    }

    /// Narrowest and widest width the content can take.
    fn measure(atoms: &[Atom]) -> (f32, f32) {
        let (mut min, mut max, mut line) = (0.0f32, 0.0f32, 0.0f32);
        for a in atoms {
            if matches!(a.kind, AKind::Break) {
                max = max.max(line);
                line = 0.0;
                continue;
            }
            min = min.max(a.w);
            line += a.w + a.space;
        }
        (min, max.max(line))
    }

    /// Lay out atoms in lines of width `w` from (x, y); returns the bottom.
    fn place(&mut self, atoms: Vec<Atom>, x: f32, w: f32, y: f32, align: Align, base: Base) -> f32 {
        let s = self.s;
        let strut_lead = (base.lh * base.size - (ASC + DESC) * base.size) / 2.0;
        let (strut_a, strut_d) = (ASC * base.size + strut_lead, DESC * base.size + strut_lead);
        // Split long words that cannot fit a line on their own.
        // Lines break at spaces (or, for a run with none, wherever it must).
        let mut lines: Vec<Vec<Atom>> = vec![Vec::new()];
        let mut lw = 0.0f32;
        for a in atoms {
            if matches!(a.kind, AKind::Break) {
                lines.push(Vec::new());
                lw = 0.0;
                continue;
            }
            let line = lines.last_mut().unwrap();
            let gap = line.last().map(|p| p.space).unwrap_or(0.0);
            if !line.is_empty() && lw + gap + a.w > w + 0.5 {
                // Carry the atoms glued to this one (no space between) along.
                let cut = line.iter().rposition(|p| p.space > 0.0).map(|i| i + 1).filter(|&i| i < line.len() || gap > 0.0);
                let carry: Vec<Atom> = match cut {
                    Some(i) => line.drain(i..).collect(),
                    None => Vec::new(),
                };
                lw = carry.iter().map(|p| p.w + p.space).sum::<f32>();
                lines.push(carry);
            } else {
                lw += gap;
            }
            lw += a.w;
            lines.last_mut().unwrap().push(a);
        }
        // Drop the trailing empty line a final <br> leaves.
        if lines.len() > 1 && lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        let mut y = y;
        for line in lines {
            let asc = line.iter().map(|a| a.asc).fold(strut_a, f32::max);
            let desc = line.iter().map(|a| a.desc).fold(strut_d, f32::max);
            let base_y = (y + asc).round();
            let width: f32 = line.iter().map(|a| a.w).sum::<f32>()
                + line.iter().take(line.len().saturating_sub(1)).map(|a| a.space).sum::<f32>();
            let mut cx = match align {
                Align::Left => x,
                Align::Center => x + ((w - width) / 2.0).max(0.0),
                Align::Right => x + (w - width).max(0.0),
            }
            .round();
            if self.first_base.is_none() {
                self.first_base = Some(base_y);
            }
            // Inline code backgrounds: one box per group on the line.
            let mut gx: Option<(u32, f32, f32, f32)> = None; // group, x0, x1, size
            let n = line.len();
            for (k, a) in line.into_iter().enumerate() {
                let last = k + 1 == n;
                match a.kind {
                    AKind::Word { run, color, size, rise, strike, code, pad_l } => {
                        if let Some(g) = code {
                            match &mut gx {
                                Some((cur, _, x1, _)) if *cur == g => *x1 = cx + a.w,
                                _ => {
                                    if let Some((_, x0, x1, sz)) = gx.take() {
                                        self.code_bg(x0, x1, base_y, sz);
                                    }
                                    gx = Some((g, cx, cx + a.w, size));
                                }
                            }
                        } else if let Some((_, x0, x1, sz)) = gx.take() {
                            self.code_bg(x0, x1, base_y, sz);
                        }
                        let ty = base_y - rise.round();
                        if strike {
                            let t = s.max(1.0).round();
                            self.rect(cx, (ty - size * 0.3).round(), a.w, t, 0.0, color);
                        }
                        if let Some(l) = &a.link {
                            self.out.links.push(([cx, ty - size * ASC, a.w + if last { 0.0 } else { a.space }, size * (ASC + DESC)], l.clone()));
                        }
                        self.out.items.push(Item::Text { x: cx + pad_l, y: ty, run, color, clip: None });
                    }
                    AKind::Image { img, alt } => {
                        if let Some((_, x0, x1, sz)) = gx.take() {
                            self.code_bg(x0, x1, base_y, sz);
                        }
                        let top = base_y - a.h;
                        match img {
                            Some(img) => self.out.items.push(Item::Image { x: cx, y: top, w: a.w, h: a.h, img }),
                            None => {
                                let r = (3.0 * s).round();
                                self.rect(cx, top, a.w, a.h, r, self.pal.border);
                                self.rect(cx + s, top + s, a.w - 2.0 * s, a.h - 2.0 * s, r - s, self.pal.subtle);
                                let run = self.g.shape_run(&self.fonts.sans, 11.0 * s, 500, false, &alt);
                                let tx = cx + ((a.w - run.width) / 2.0).round();
                                let color = if a.link.is_some() { self.pal.accent } else { self.pal.muted };
                                self.out.items.push(Item::Text { x: tx, y: (top + a.h * 0.5 + 11.0 * s * 0.35).round(), run, color, clip: None });
                            }
                        }
                        if let Some(l) = &a.link {
                            self.out.links.push(([cx, top, a.w, a.h], l.clone()));
                        }
                    }
                    AKind::Break => {}
                }
                cx += a.w + if last { 0.0 } else { a.space };
            }
            if let Some((_, x0, x1, sz)) = gx.take() {
                self.code_bg(x0, x1, base_y, sz);
            }
            y = base_y + desc;
        }
        y
    }

    fn code_bg(&mut self, x0: f32, x1: f32, base_y: f32, size: f32) {
        let top = (base_y - size * (ASC + 0.2)).round();
        let bottom = (base_y + size * (DESC + 0.2)).round();
        self.rect(x0, top, x1 - x0, bottom - top, (6.0 * self.s).round(), self.pal.code_bg);
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: Rgba) {
        self.out.items.push(Item::Rect { x, y, w, h, r, color });
    }

    fn inline(&mut self, inl: &[Inline], x: f32, w: f32, y: f32, align: Align, base: Base) -> f32 {
        let atoms = self.atoms(inl, base, w);
        self.place(atoms, x, w, y, align, base)
    }

    fn margins(b: &Block, nested: bool) -> (f32, f32) {
        match b {
            Block::Para { tight: true, .. } | Block::Div { .. } => (0.0, 0.0),
            Block::Heading { .. } => (24.0, 16.0),
            Block::Rule => (24.0, 24.0),
            Block::List { .. } if nested => (0.0, 0.0),
            _ => (0.0, 16.0),
        }
    }

    /// Lay out blocks in a column; the first's top margin and the last's
    /// bottom margin are dropped (GitHub's `> :first-child` rules).
    fn blocks(&mut self, bl: &[Block], x: f32, w: f32, mut y: f32, color: Rgba, depth: usize) -> f32 {
        let mut pending: Option<f32> = None;
        for b in bl {
            let (mt, mb) = Self::margins(b, depth > 0);
            if let Some(p) = pending {
                y += p.max(mt * self.s).round();
            }
            let y0 = y;
            y = self.block(b, x, w, y, color, depth);
            // A Div's own children carry the margins: treat it like a paragraph.
            let mb = if matches!(b, Block::Div { .. }) && y > y0 { 16.0 } else { mb };
            pending = Some(mb * self.s);
        }
        y
    }

    fn block(&mut self, b: &Block, x: f32, w: f32, y: f32, color: Rgba, depth: usize) -> f32 {
        let s = self.s;
        let body = Base { size: 16.0 * s, weight: 400, color, lh: 1.5 };
        match b {
            Block::Para { inl, align, .. } => self.inline(inl, x, w, y, *align, body),
            Block::Heading { level, inl, align, anchor } => {
                self.out.anchors.insert(anchor.clone(), y);
                let size = [32.0, 24.0, 20.0, 16.0, 14.0, 13.6][(*level as usize).clamp(1, 6) - 1] * s;
                let c = if *level == 6 { self.pal.muted } else { color };
                let base = Base { size, weight: 600, color: c, lh: 1.25 };
                let mut y = self.inline(inl, x, w, y, *align, base);
                if *level <= 2 {
                    y += (0.3 * size).round();
                    self.rect(x, y, w, s.max(1.0).round(), 0.0, self.pal.border_muted);
                    y += s.max(1.0).round();
                }
                y
            }
            Block::Code { lang, text } => self.code_block(lang, text, x, w, y),
            Block::Rule => {
                let h = (4.0 * s).round();
                self.rect(x, y, w, h, 0.0, self.pal.border);
                y + h
            }
            Block::Quote { alert, blocks } => {
                let bar = (4.0 * s).round();
                match alert {
                    None => {
                        let pad = 16.0 * s;
                        let start = self.out.items.len();
                        let end = self.blocks(blocks, x + bar + pad, w - bar - pad, y, self.pal.muted, depth + 1);
                        self.out.items.insert(start, Item::Rect { x, y, w: bar, h: end - y, r: 0.0, color: self.pal.border });
                        end
                    }
                    Some(k) => {
                        let (i, label) = match k {
                            BlockQuoteKind::Note => (0, "Note"),
                            BlockQuoteKind::Tip => (1, "Tip"),
                            BlockQuoteKind::Important => (2, "Important"),
                            BlockQuoteKind::Warning => (3, "Warning"),
                            BlockQuoteKind::Caution => (4, "Caution"),
                        };
                        let ac = self.pal.alerts[i];
                        let (px, py) = (16.0 * s, 8.0 * s);
                        let start = self.out.items.len();
                        // Title: icon and name in the alert's colour, line-height 1.
                        let size = 16.0 * s;
                        let ty = (y + py + size * ASC).round();
                        let tx = x + bar + px;
                        self.alert_icon(*k, tx, (ty - size * 0.8).round(), (16.0 * s).round(), ac);
                        let tx = tx + (24.0 * s).round();
                        let run = self.g.shape_run(&self.fonts.sans, size, 500, false, label);
                        self.out.items.push(Item::Text { x: tx, y: ty, run, color: ac, clip: None });
                        let top = y + py + size + 4.0 * s;
                        let end = self.blocks(blocks, x + bar + px, w - bar - 2.0 * px, top, color, depth + 1) + py;
                        self.out.items.insert(start, Item::Rect { x, y, w: bar, h: end - y, r: 0.0, color: ac });
                        end
                    }
                }
            }
            Block::List { start, items } => {
                let indent = 32.0 * s;
                let task_list = items.iter().any(|i| i.task.is_some());
                let mut y = y;
                for (k, it) in items.iter().enumerate() {
                    if k > 0 {
                        y += (4.0 * s).round();
                    }
                    let saved = self.first_base.take();
                    let ix = x + indent;
                    let end = self.blocks(&it.blocks, ix, w - indent, y, color, depth + 1);
                    let base_y = self.first_base.unwrap_or((y + body.size * 1.1).round());
                    self.first_base = saved.or(Some(base_y));
                    let size = body.size;
                    if let Some(done) = it.task {
                        let b = (13.0 * s).round();
                        let bx = (ix - 22.4 * s).round();
                        let by = (base_y - size * 0.72).round();
                        let r = (3.0 * s).round();
                        if done {
                            self.rect(bx, by, b, b, r, self.pal.check);
                            let run = self.g.shape_run(&self.fonts.sans, 11.0 * s, 700, false, "✓");
                            let cx = bx + ((b - run.width) / 2.0).round();
                            self.out.items.push(Item::Text { x: cx, y: by + (b * 0.8).round(), run, color: [1.0; 4], clip: None });
                        } else {
                            self.rect(bx, by, b, b, r, if self.pal.dark { hex("#848d97") } else { hex("#6e7781") });
                            self.rect(bx + s, by + s, b - 2.0 * s, b - 2.0 * s, (r - s).max(0.0), self.pal.canvas);
                        }
                    } else if task_list {
                    } else if let Some(n0) = start {
                        let n = n0 + k as u64;
                        let label = match depth % 3 {
                            1 => roman(n),
                            2 => alpha(n),
                            _ => n.to_string(),
                        } + ".";
                        let run = self.g.shape_run(&self.fonts.sans, size, 400, false, &label);
                        let lx = (ix - 6.0 * s - run.width).round();
                        self.out.items.push(Item::Text { x: lx, y: base_y, run, color, clip: None });
                    } else {
                        let d = (6.0 * s).round();
                        let cx = (ix - 16.0 * s).round();
                        let cy = (base_y - size * 0.33 - d / 2.0).round();
                        match depth % 3 {
                            0 => self.rect(cx, cy, d, d, d / 2.0, color),
                            1 => {
                                self.rect(cx, cy, d, d, d / 2.0, color);
                                let t = s.max(1.0).round();
                                self.rect(cx + t, cy + t, d - 2.0 * t, d - 2.0 * t, d / 2.0 - t, self.pal.canvas);
                            }
                            _ => self.rect(cx, cy, d, d, 0.0, color),
                        }
                    }
                    y = end;
                }
                y
            }
            Block::Table { align, rows } => self.table(rows, *align, x, w, y, color),
            Block::Div { blocks } => self.blocks(blocks, x, w, y, color, depth),
            Block::Details { id, summary, blocks } => {
                let open = self.open.contains(id);
                let size = body.size;
                let tri = if open { "▼" } else { "▶" };
                let run = self.g.shape_run(&self.fonts.sans, size * 0.6, 400, false, tri);
                let tw = (size * 1.1).round();
                let mut atoms = self.atoms(summary, body, w - tw);
                if atoms.is_empty() {
                    atoms = self.atoms(&[Inline::Text("Details".into(), Style::default())], body, w);
                }
                let saved = self.first_base.take();
                let end = self.place(atoms, x + tw, w - tw, y, Align::Left, body);
                let base_y = self.first_base.unwrap_or(y + size);
                self.first_base = saved.or(Some(base_y));
                self.out.items.push(Item::Text { x, y: (base_y - size * 0.1).round(), run, color, clip: None });
                self.out.details.push(([x, y, w, end - y], *id));
                if open && !blocks.is_empty() {
                    self.blocks(blocks, x, w, end + 16.0 * s, color, depth)
                } else {
                    end
                }
            }
        }
    }

    /// Octicon-like mark of an alert, `d` px square at (x, y).
    fn alert_icon(&mut self, kind: BlockQuoteKind, x: f32, y: f32, d: f32, c: Rgba) {
        let s = self.s;
        let t = (1.5 * s).round().max(1.0);
        let bg = self.pal.canvas;
        let (mark, round) = match kind {
            BlockQuoteKind::Note => ("i", true),
            BlockQuoteKind::Tip => ("✓", true),
            BlockQuoteKind::Important => ("!", false),
            BlockQuoteKind::Warning => ("!", false),
            BlockQuoteKind::Caution => ("!", true),
        };
        if kind == BlockQuoteKind::Warning {
            // A triangle: the geometric shape glyph, mark cut out of it.
            let run = self.g.shape_run(&self.fonts.sans, d * 1.05, 400, false, "▲");
            let gx = x + ((d - run.width) / 2.0).round();
            self.out.items.push(Item::Text { x: gx, y: y + (d * 0.92).round(), run, color: c, clip: None });
            let run = self.g.shape_run(&self.fonts.sans, d * 0.6, 700, false, "!");
            let mx = x + ((d - run.width) / 2.0).round();
            self.out.items.push(Item::Text { x: mx, y: y + (d * 0.9).round(), run, color: bg, clip: None });
            return;
        }
        let r = if round { d / 2.0 } else { (3.0 * s).round() };
        self.rect(x, y, d, d, r, c);
        self.rect(x + t, y + t, d - 2.0 * t, d - 2.0 * t, (r - t).max(0.5), bg);
        let run = self.g.shape_run(&self.fonts.sans, d * 0.62, 700, false, mark);
        let mx = x + ((d - run.width) / 2.0).round();
        self.out.items.push(Item::Text { x: mx, y: y + (d * 0.73).round(), run, color: c, clip: None });
    }

    fn code_block(&mut self, lang: &str, text: &str, x: f32, w: f32, y: f32) -> f32 {
        let s = self.s;
        let pad = 16.0 * s;
        let size = 13.6 * s;
        let lh = (size * 1.45).round();
        let theme = super::highlight::github_theme(self.pal.dark);
        let lines = super::highlight::highlight_code(text, lang, theme);
        let h = (lines.len() as f32 * lh + 2.0 * pad).round();
        self.rect(x, y, w, h, (6.0 * s).round(), self.pal.subtle);
        let clip = [x + pad, y, x + w - pad, y + h];
        let mono = self.fonts.mono.clone();
        for (i, line) in lines.iter().enumerate() {
            let base_y = (y + pad + i as f32 * lh + (lh - size * (ASC + DESC)) / 2.0 + size * ASC).round();
            let mut cx = x + pad;
            for (t, c, bold) in line {
                let t = t.replace('\t', "    ");
                let run = self.g.shape_run(&mono, size, if *bold { 600 } else { 400 }, false, &t);
                let adv = run.width;
                if cx < clip[2] {
                    self.out.items.push(Item::Text { x: cx.round(), y: base_y, run, color: *c, clip: Some(clip) });
                }
                cx += adv;
            }
        }
        y + h
    }

    fn table(&mut self, rows: &[Row], align: Align, x: f32, w: f32, y: f32, color: Rgba) -> f32 {
        let s = self.s;
        let (px, py) = ((13.0 * s).round(), (6.0 * s).round());
        let line = s.max(1.0).round();
        let ncol = rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
        if ncol == 0 {
            return y;
        }
        let base_of = |head: bool| Base { size: 16.0 * s, weight: if head { 600 } else { 400 }, color, lh: 1.5 };
        // Column widths: natural widths, squeezed toward the minimum to fit.
        let mut min = vec![0.0f32; ncol];
        let mut max = vec![0.0f32; ncol];
        for r in rows {
            for (c, cell) in r.cells.iter().enumerate() {
                let atoms = self.atoms(&cell.inl, base_of(r.head), w);
                let (a, b) = Self::measure(&atoms);
                min[c] = min[c].max(a.ceil());
                max[c] = max[c].max(b.ceil());
            }
        }
        let extra = 2.0 * px + line;
        let total_max: f32 = max.iter().map(|m| m + extra).sum::<f32>() + line;
        let widths: Vec<f32> = if total_max <= w {
            max.iter().map(|m| m + extra).collect()
        } else {
            let total_min: f32 = min.iter().map(|m| m + extra).sum::<f32>() + line;
            let room = (w - total_min).max(0.0);
            let flex: f32 = max.iter().zip(&min).map(|(a, b)| a - b).sum::<f32>().max(1.0);
            max.iter().zip(&min).map(|(a, b)| b + extra + room * (a - b) / flex).collect()
        };
        let tw: f32 = widths.iter().sum::<f32>() + line;
        let x0 = match align {
            Align::Left => x,
            Align::Center => x + ((w - tw) / 2.0).max(0.0),
            Align::Right => x + (w - tw).max(0.0),
        }
        .round();
        let mut y = y;
        let mut body_row = 0usize;
        for r in rows {
            let mark = self.out.items.len();
            let link_mark = self.out.links.len();
            let mut cells = Vec::new();
            let mut cx = x0;
            let mut row_h = 0.0f32;
            for (c, wcol) in widths.iter().enumerate() {
                let start = self.out.items.len();
                let lstart = self.out.links.len();
                let (h, al) = match r.cells.get(c) {
                    Some(cell) => {
                        let saved = self.first_base;
                        let end = self.inline(&cell.inl, cx + line + px, wcol - extra, y + line + py, cell.align, base_of(r.head));
                        self.first_base = saved;
                        (end - (y + line + py), cell.align)
                    }
                    None => (0.0, Align::Left),
                };
                let _ = al;
                cells.push((start, self.out.items.len(), lstart, self.out.links.len(), h));
                row_h = row_h.max(h);
                cx += wcol;
            }
            // Centre every cell's content vertically in the row.
            for &(a, b, la, lb, h) in &cells {
                let dy = ((row_h - h) / 2.0).round();
                if dy > 0.0 {
                    shift(&mut self.out.items[a..b], dy);
                    for l in &mut self.out.links[la..lb] {
                        l.0[1] += dy;
                    }
                }
            }
            let _ = link_mark;
            let rh = (row_h + 2.0 * py + line).round();
            // Row background and cell borders, under the cells' content.
            let mut bg = Vec::new();
            let striped = !r.head && body_row % 2 == 1;
            if !r.head {
                body_row += 1;
            }
            bg.push(Item::Rect { x: x0, y, w: tw, h: rh + line, r: 0.0, color: self.pal.border });
            let mut cx = x0;
            for wcol in &widths {
                let fill = if striped { self.pal.subtle } else { self.pal.canvas };
                bg.push(Item::Rect { x: cx + line, y: y + line, w: wcol - line, h: rh - line, r: 0.0, color: fill });
                cx += wcol;
            }
            self.out.items.splice(mark..mark, bg);
            y += rh;
        }
        y + line
    }
}

fn shift(items: &mut [Item], dy: f32) {
    for it in items {
        match it {
            Item::Rect { y, .. } | Item::Text { y, .. } | Item::Image { y, .. } => *y += dy,
        }
    }
}

fn roman(mut n: u64) -> String {
    let t = [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")];
    let mut s = String::new();
    for (v, r) in t {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}

fn alpha(n: u64) -> String {
    let mut n = n.max(1);
    let mut s = Vec::new();
    while n > 0 {
        n -= 1;
        s.push((b'a' + (n % 26) as u8) as char);
        n /= 26;
    }
    s.iter().rev().collect()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn repo_root(dir: &Path) -> PathBuf {
    dir.ancestors().find(|d| d.join(".git").exists()).unwrap_or(dir).to_path_buf()
}

// ---------------------------------------------------------------- preview

#[derive(PartialEq, Clone, Copy)]
struct Key {
    width: u32,
    scale: u32,
    dark: bool,
    version: i32,
    len: usize,
    open: u64,
}

/// The rendered view of a markdown file (kept by its editor tab).
pub struct Preview {
    pub scroll: f32,
    doc: Option<((i32, usize), Vec<Block>)>,
    layout: Option<(Key, Layout)>,
    open: HashSet<u32>,
    images: HashMap<String, Option<Rc<Img>>>,
    fonts: Option<Fonts>,
    /// Height of the visible area at the last draw (for paging).
    pub page: f32,
    /// Anchor to scroll to once laid out.
    pending_anchor: Option<String>,
    /// Scroll bar at the last draw: track top, track height, thumb height, max scroll.
    bar: Option<(f32, f32, f32, f32)>,
    /// While the thumb is dragged: where it was grabbed, from its top.
    pub drag: Option<f32>,
}

impl Default for Preview {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether `path` is a file the preview shows.
pub fn is_markdown(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref(),
        Some("md" | "markdown" | "mdown" | "mkd" | "mdx")
    )
}

/// Whether the theme's background is dark (then GitHub's dark colours).
pub fn is_dark(bg: Rgba) -> bool {
    0.2126 * bg[0] + 0.7152 * bg[1] + 0.0722 * bg[2] < 0.5
}

impl Preview {
    pub fn new() -> Self {
        Preview {
            scroll: 0.0,
            doc: None,
            layout: None,
            open: HashSet::new(),
            images: HashMap::new(),
            fonts: None,
            page: 0.0,
            pending_anchor: None,
            bar: None,
            drag: None,
        }
    }

    pub fn scroll_by(&mut self, dy: f32) {
        self.scroll = (self.scroll + dy).max(0.0);
    }

    /// Press on the scroll bar at `y`: grab the thumb, or jump there and grab it.
    pub fn bar_press(&mut self, y: f32) {
        let Some((ty, th, thumb, max)) = self.bar else { return };
        let top = ty + (th - thumb) * (self.scroll / max.max(1.0));
        let grab = if y >= top && y < top + thumb { y - top } else { thumb / 2.0 };
        self.drag = Some(grab);
        self.bar_drag(y);
    }

    /// The thumb dragged to `y`.
    pub fn bar_drag(&mut self, y: f32) {
        let (Some((ty, th, thumb, max)), Some(grab)) = (self.bar, self.drag) else { return };
        let room = (th - thumb).max(1.0);
        self.scroll = ((y - grab - ty) / room).clamp(0.0, 1.0) * max;
    }

    pub fn toggle_details(&mut self, id: u32) {
        if !self.open.remove(&id) {
            self.open.insert(id);
        }
    }

    /// Scroll to the heading with this anchor (from "#anchor" links).
    pub fn jump(&mut self, anchor: &str) {
        let a = percent_decode(anchor.trim_start_matches('#')).to_lowercase();
        if let Some((_, l)) = &self.layout {
            if let Some(y) = l.anchors.get(&a) {
                self.scroll = *y;
                return;
            }
        }
        self.pending_anchor = Some(a);
    }

    /// Draw `src` in `area`; links and `<details>` go into `hits`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(&mut self, r: &mut Renderer, area: Rect, scale: f32, theme_bg: Rgba, src: &ropey::Rope, version: i32, dir: &Path, hits: &mut Vec<(Rect, Hit)>) {
        let dark = is_dark(theme_bg);
        let pal = Pal::new(dark);
        r.rect(area.x, area.y, area.w, area.h, pal.canvas);
        let len = src.len_chars();
        if self.doc.as_ref().is_none_or(|(k, _)| *k != (version, len)) {
            self.doc = Some(((version, len), parse(&src.to_string())));
        }
        let fonts = self
            .fonts
            .get_or_insert_with(|| Fonts {
                sans: r.glyphs.pick_family(&["SF Pro Text", "SF Pro", "System Font", ".SF NS", "Helvetica Neue", "Helvetica"]),
                mono: r.glyphs.pick_family(&["SF Mono", "SFMono-Regular", ".SF NS Mono", "Menlo"]),
            })
            .clone();
        let pad = if area.w > 600.0 * scale { 32.0 * scale } else { 16.0 * scale };
        let cw = (area.w - 2.0 * pad).min(980.0 * scale).max(100.0).floor();
        let mut opened: Vec<u32> = self.open.iter().copied().collect();
        opened.sort();
        use std::hash::{Hash, Hasher};
        let mut hs = std::collections::hash_map::DefaultHasher::new();
        opened.hash(&mut hs);
        let key = Key { width: cw as u32, scale: (scale * 100.0) as u32, dark, version, len, open: hs.finish() };
        if self.layout.as_ref().is_none_or(|(k, _)| *k != key) {
            let blocks = &self.doc.as_ref().unwrap().1;
            let mut lx = Lx {
                g: &mut r.glyphs,
                pal,
                s: scale,
                fonts,
                out: Layout::default(),
                open: &self.open,
                images: &mut self.images,
                dir: dir.to_path_buf(),
                first_base: None,
                code_groups: 0,
            };
            let h = lx.blocks(blocks, 0.0, cw, 0.0, pal.fg, 0);
            let mut out = lx.out;
            out.height = h;
            self.layout = Some((key, out));
        }
        let layout = &self.layout.as_ref().unwrap().1;
        if let Some(a) = self.pending_anchor.take() {
            if let Some(y) = layout.anchors.get(&a) {
                self.scroll = *y;
            }
        }
        let ox = (area.x + (area.w - cw) / 2.0).round();
        let top_pad = pad;
        self.page = area.h;
        let max_scroll = (layout.height + 2.0 * top_pad - area.h).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max_scroll).round();
        let oy = area.y + top_pad - self.scroll;
        let clip = [area.x, area.y, area.x + area.w, area.y + area.h];
        for it in &layout.items {
            match it {
                Item::Rect { x, y, w, h, r: rad, color } => {
                    let (x0, y0) = ((ox + x).max(clip[0]), (oy + y).max(clip[1]));
                    let (x1, y1) = ((ox + x + w).min(clip[2]), (oy + y + h).min(clip[3]));
                    if x1 > x0 && y1 > y0 {
                        if *rad > 0.0 {
                            r.rrect(x0, y0, x1 - x0, y1 - y0, *rad, *color);
                        } else {
                            r.rect(x0, y0, x1 - x0, y1 - y0, *color);
                        }
                    }
                }
                Item::Text { x, y, run, color, clip: c } => {
                    let by = oy + y;
                    if by < clip[1] - 200.0 || by > clip[3] + 200.0 {
                        continue;
                    }
                    let cl = match c {
                        Some(c) => [clip[0].max(ox + c[0]), clip[1].max(oy + c[1]), clip[2].min(ox + c[2]), clip[3].min(oy + c[3])],
                        None => clip,
                    };
                    let bx = (ox + x).round();
                    for &(key, gx, gy) in &run.glyphs {
                        if let Some(p) = r.glyphs.run_glyph(key) {
                            let (px, py) = (bx + gx as f32 + p.dx, by + gy as f32 + p.dy);
                            r.piece(px, py, p.w, p.h, &p, *color, cl);
                        }
                    }
                }
                Item::Image { x, y, w, h, img } => {
                    let (px, py) = (ox + x, oy + y);
                    if py + h < clip[1] || py > clip[3] {
                        continue;
                    }
                    // Big pictures go into the atlas smaller and are stretched.
                    let k = (768.0 / w.max(*h)).min(1.0);
                    let (aw, ah) = ((w * k).round().max(1.0) as u32, (h * k).round().max(1.0) as u32);
                    let pix = &img.pix;
                    let piece = r.glyphs.image(img.id, aw, ah, || scaled_rgba(pix, aw, ah));
                    if let Some(p) = piece {
                        r.piece(px, py, *w, *h, &p, [1.0; 4], clip);
                    }
                }
            }
        }
        let to_rect = |b: &[f32; 4]| {
            let y0 = (oy + b[1]).max(area.y);
            let y1 = (oy + b[1] + b[3]).min(area.y + area.h);
            Rect { x: ox + b[0], y: y0, w: b[2], h: (y1 - y0).max(0.0) }
        };
        for (b, id) in &layout.details {
            let rc = to_rect(b);
            if rc.h > 0.0 {
                hits.push((rc, Hit::MdDetails(*id)));
            }
        }
        for (b, url) in &layout.links {
            let rc = to_rect(b);
            if rc.h > 0.0 {
                hits.push((rc, Hit::MdLink(url.to_string())));
            }
        }
        // Scroll bar (drag the thumb, or click the track to jump).
        self.bar = None;
        if max_scroll > 0.0 {
            let total = layout.height + 2.0 * top_pad;
            let th = (area.h * area.h / total).max(24.0 * scale);
            let ty = area.y + (area.h - th) * (self.scroll / max_scroll);
            let strip = (14.0 * scale).round();
            let strip_rect = Rect { x: area.x + area.w - strip, y: area.y, w: strip, h: area.h };
            let active = self.drag.is_some();
            let bw = if active { (8.0 * scale).round() } else { (6.0 * scale).round() };
            let alpha = if active { 0.35 } else { 0.18 };
            let c = if dark { [1.0, 1.0, 1.0, alpha] } else { [0.0, 0.0, 0.0, alpha] };
            r.rrect(area.x + area.w - bw - 3.0 * scale, ty, bw, th, bw / 2.0, c);
            self.bar = Some((area.y, area.h, th, max_scroll));
            hits.push((strip_rect, Hit::MdScrollbar));
        }
    }
}

/// `pix` resized to `w`×`h`, as straight-alpha RGBA.
fn scaled_rgba(pix: &tiny_skia::Pixmap, w: u32, h: u32) -> Vec<u8> {
    let Some(mut dst) = tiny_skia::Pixmap::new(w, h) else { return vec![0; (w * h * 4) as usize] };
    let t = tiny_skia::Transform::from_scale(w as f32 / pix.width() as f32, h as f32 / pix.height() as f32);
    let paint = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
    dst.draw_pixmap(0, 0, pix.as_ref(), &paint, t, None);
    dst.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(inl: &[Inline]) -> String {
        plain(inl)
    }

    #[test]
    fn parses_gfm() {
        let b = parse("# Title\n\nSome *em* and `code`.\n\n- [x] done\n- [ ] todo\n\n| a | b |\n|:-|-:|\n| 1 | 2 |\n\n> [!NOTE]\n> hi\n");
        assert!(matches!(&b[0], Block::Heading { level: 1, anchor, .. } if anchor == "title"));
        assert!(matches!(&b[1], Block::Para { tight: false, .. }));
        match &b[2] {
            Block::List { items, .. } => {
                assert_eq!(items[0].task, Some(true));
                assert_eq!(items[1].task, Some(false));
            }
            other => panic!("{other:?}"),
        }
        match &b[3] {
            Block::Table { rows, .. } => {
                assert_eq!(rows.len(), 2);
                assert!(rows[0].head);
                assert_eq!(rows[0].cells[1].align, Align::Right);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(&b[4], Block::Quote { alert: Some(BlockQuoteKind::Note), .. }));
    }

    #[test]
    fn parses_readme_html() {
        let src = "<p align=\"center\">\n  <img src=\"a.png\" alt=\"Logo\" width=\"128\">\n</p>\n\n<h1 align=\"center\">Wicterm</h1>\n\n<p align=\"center\">\n  Hello &amp; bye,<br>\n  <a href=\"#acerca-de\">Acerca de</a>\n</p>\n\n<table align=\"center\">\n  <tr>\n    <td align=\"center\"><img src=\"b.png\" width=\"84\" alt=\"B\"></td>\n  </tr>\n  <tr><td><sub><b>M</b><br>3.479 m</sub></td></tr>\n</table>\n\n## Características\n";
        let b = parse(src);
        match &b[0] {
            Block::Para { inl, align: Align::Center, .. } => {
                assert!(matches!(&inl.iter().find(|i| matches!(i, Inline::Image { .. })), Some(Inline::Image { w: Some(w), .. }) if *w == 128.0));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(&b[1], Block::Heading { level: 1, align: Align::Center, .. }));
        match &b[2] {
            Block::Para { inl, align: Align::Center, .. } => {
                assert!(texts(inl).contains("Hello & bye,"));
                assert!(inl.iter().any(|i| matches!(i, Inline::Text(t, st) if t == "Acerca de" && st.link.as_deref() == Some("#acerca-de"))));
            }
            other => panic!("{other:?}"),
        }
        match &b[3] {
            Block::Table { align: Align::Center, rows } => {
                assert_eq!(rows.len(), 2);
                assert_eq!(rows[0].cells[0].align, Align::Center);
                assert!(rows[1].cells[0].inl.iter().any(|i| matches!(i, Inline::Text(t, st) if t == "M" && st.bold && st.sub)));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(&b[4], Block::Heading { anchor, .. } if anchor == "características"));
    }

    #[test]
    fn slugs_like_github() {
        assert_eq!(slug("Atajos por defecto"), "atajos-por-defecto");
        assert_eq!(slug("What's new? (0.2)"), "whats-new-02");
        let b = parse("# A\n\n# A\n");
        assert!(matches!(&b[1], Block::Heading { anchor, .. } if anchor == "a-1"));
    }

    #[test]
    fn numbering() {
        assert_eq!(roman(4), "iv");
        assert_eq!(alpha(28), "ab");
    }

    #[test]
    fn lays_out_readme() {
        let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")).unwrap();
        let spec = super::super::glyphs::FaceSpec { family: "Menlo".into(), size_px: 14.0, line_height: 1.25 };
        let mut g = Glyphs::new(&[spec], &[]);
        let fonts = Fonts {
            sans: g.pick_family(&["SF Pro Text", "SF Pro", "System Font", ".SF NS", "Helvetica Neue", "Helvetica"]),
            mono: g.pick_family(&["SF Mono", "SFMono-Regular", ".SF NS Mono", "Menlo"]),
        };
        eprintln!("fonts: {} / {}", fonts.sans, fonts.mono);
        let open = HashSet::new();
        let mut images = HashMap::new();
        let mut lx = Lx {
            g: &mut g,
            pal: Pal::new(true),
            s: 2.0,
            fonts,
            out: Layout::default(),
            open: &open,
            images: &mut images,
            dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            first_base: None,
            code_groups: 0,
        };
        let blocks = parse(&src);
        let h = lx.blocks(&blocks, 0.0, 1800.0, 0.0, [1.0; 4], 0);
        assert!(h > 2000.0, "height {h}");
        assert!(lx.out.anchors.contains_key("acerca-de"));
        assert!(images.values().any(|i| i.is_some()), "README icons load");
    }

    /// Renders a markdown file to a PNG on the CPU, to look at the layout:
    /// MD_SRC=README.md MD_OUT=/tmp/x.png MD_DARK=1 cargo test render_png -- --ignored
    #[test]
    #[ignore]
    fn render_png() {
        let src_path = std::env::var("MD_SRC").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/README.md").into());
        let out = std::env::var("MD_OUT").unwrap_or_else(|_| "/tmp/md.png".into());
        let dark = std::env::var("MD_DARK").is_ok_and(|v| v == "1");
        let skip: f32 = std::env::var("MD_SKIP").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
        let src = std::fs::read_to_string(&src_path).unwrap();
        let spec = super::super::glyphs::FaceSpec { family: "Menlo".into(), size_px: 14.0, line_height: 1.25 };
        let mut g = Glyphs::new(&[spec], &[]);
        let fonts = Fonts {
            sans: g.pick_family(&["SF Pro Text", "SF Pro", "System Font", ".SF NS", "Helvetica Neue", "Helvetica"]),
            mono: g.pick_family(&["SF Mono", "SFMono-Regular", ".SF NS Mono", "Menlo"]),
        };
        let (s, cw) = (2.0f32, 1700.0f32);
        let pal = Pal::new(dark);
        let open = HashSet::new();
        let mut images = HashMap::new();
        let dir = Path::new(&src_path).parent().unwrap().to_path_buf();
        let mut lx = Lx { g: &mut g, pal, s, fonts, out: Layout::default(), open: &open, images: &mut images, dir, first_base: None, code_groups: 0 };
        let blocks = parse(&src);
        let h = lx.blocks(&blocks, 0.0, cw, 0.0, pal.fg, 0);
        let layout = std::mem::take(&mut lx.out);
        let (pad, w) = (64.0f32, (cw + 128.0) as u32);
        let max_h: f32 = std::env::var("MD_H").ok().and_then(|v| v.parse().ok()).unwrap_or(2400.0);
        let hh = ((h + 128.0 - skip).min(max_h)).max(10.0) as u32;
        let mut img = tiny_skia::Pixmap::new(w, hh).unwrap();
        let c = |c: Rgba| tiny_skia::Color::from_rgba(c[0], c[1], c[2], c[3]).unwrap();
        img.fill(c(pal.canvas));
        let mut atlas = vec![0u8; (super::super::glyphs::ATLAS_SIZE * super::super::glyphs::ATLAS_SIZE * 4) as usize];
        let asz = super::super::glyphs::ATLAS_SIZE as usize;
        let oy = pad - skip;
        let blit = |img: &mut tiny_skia::Pixmap, atlas: &[u8], x: f32, y: f32, p: &super::super::glyphs::Piece, color: Rgba, dw: f32, dh: f32| {
            let (iw, ih) = (img.width() as i32, img.height() as i32);
            let data = img.data_mut();
            for yy in 0..dh as i32 {
                for xx in 0..dw as i32 {
                    let (dx, dy) = (x as i32 + xx, y as i32 + yy);
                    if dx < 0 || dy < 0 || dx >= iw || dy >= ih { continue; }
                    let sx = p.uv[0] as usize + (xx as f32 * p.w / dw) as usize;
                    let sy = p.uv[1] as usize + (yy as f32 * p.h / dh) as usize;
                    let a = &atlas[(sy * asz + sx) * 4..(sy * asz + sx) * 4 + 4];
                    let (r, g, b, al) = if p.color { (a[0] as f32 / 255.0, a[1] as f32 / 255.0, a[2] as f32 / 255.0, a[3] as f32 / 255.0) } else { (color[0], color[1], color[2], color[3] * a[3] as f32 / 255.0) };
                    let o = ((dy * iw + dx) * 4) as usize;
                    for (k, v) in [r, g, b].iter().enumerate() {
                        data[o + k] = (data[o + k] as f32 * (1.0 - al) + v * 255.0 * al) as u8;
                    }
                    data[o + 3] = 255;
                }
            }
        };
        let apply = |g: &mut Glyphs, atlas: &mut Vec<u8>| {
            for up in g.uploads.drain(..) {
                for row in 0..up.h as usize {
                    let d = ((up.y as usize + row) * asz + up.x as usize) * 4;
                    let sidx = row * up.w as usize * 4;
                    atlas[d..d + up.w as usize * 4].copy_from_slice(&up.rgba[sidx..sidx + up.w as usize * 4]);
                }
            }
        };
        for it in &layout.items {
            match it {
                Item::Rect { x, y, w, h, r, color } => {
                    let rect = tiny_skia::Rect::from_xywh(pad + x, oy + y, *w, *h);
                    if let Some(rect) = rect {
                        let mut paint = tiny_skia::Paint::default();
                        paint.set_color(c(*color));
                        paint.anti_alias = true;
                        let path = if *r > 0.0 {
                            let mut pb = tiny_skia::PathBuilder::new();
                            let (x0, y0, x1, y1, r) = (rect.left(), rect.top(), rect.right(), rect.bottom(), r.min(w / 2.0).min(h / 2.0));
                            pb.move_to(x0 + r, y0); pb.line_to(x1 - r, y0); pb.quad_to(x1, y0, x1, y0 + r); pb.line_to(x1, y1 - r); pb.quad_to(x1, y1, x1 - r, y1); pb.line_to(x0 + r, y1); pb.quad_to(x0, y1, x0, y1 - r); pb.line_to(x0, y0 + r); pb.quad_to(x0, y0, x0 + r, y0); pb.close();
                            pb.finish().unwrap()
                        } else { tiny_skia::PathBuilder::from_rect(rect) };
                        img.fill_path(&path, &paint, tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), None);
                    }
                }
                Item::Text { x, y, run, color, .. } => {
                    for &(key, gx, gy) in &run.glyphs {
                        if let Some(p) = g.run_glyph(key) {
                            apply(&mut g, &mut atlas);
                            blit(&mut img, &atlas, pad + x.round() + gx as f32 + p.dx, oy + y + gy as f32 + p.dy, &p, *color, p.w, p.h);
                        }
                    }
                }
                Item::Image { x, y, w, h, img: im } => {
                    let (aw, ah) = (*w as u32, *h as u32);
                    if let Some(p) = g.image(im.id, aw, ah, || scaled_rgba(&im.pix, aw, ah)) {
                        apply(&mut g, &mut atlas);
                        blit(&mut img, &atlas, pad + x, oy + y, &p, [1.0; 4], *w, *h);
                    }
                }
            }
        }
        img.save_png(&out).unwrap();
        eprintln!("wrote {out} ({w}x{hh}, doc height {h})");
    }
}
