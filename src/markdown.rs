//! Makes a plain CommonMark engine behave like kramdown, GitHub Pages' renderer.
//!
//! [`prepare`] replaces everything the engines disagree on (raw HTML, code,
//! math, attribute lists, footnotes, quotes, URLs…) with opaque one-character
//! "slots", so the engine only ever sees structure: paragraphs, lists,
//! emphasis, links, tables. [`finish`] puts the slots back in kramdown's markup.
//! The result is the same whichever engine ran in between.

use crate::liquid::{escape_html, strip_html};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

macro_rules! re {
    ($s:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).unwrap());
        &*RE
    }};
}

/// Punctuation on both sides, so emphasis next to a slot is recognised exactly
/// as it would be next to the `<` or `` ` `` that the slot replaces.
const EDGE: char = '\u{2E3B}';
const BASE: u32 = 0xF0000;
const TIGHT_OPEN: char = '\u{E000}';
const TIGHT_CLOSE: char = '\u{E001}';
/// Follows the text of a list item that has a blank line after it.
const SPACED: char = '\u{E002}';
/// Ends a heading that has no blank line after it.
const CLOSE_BY: char = '\u{E003}';

#[derive(Debug, Clone, Copy, PartialEq)]
enum Target {
    Previous,
    Next,
    Span,
    Heading,
}

#[derive(Debug)]
enum Slot {
    Inline(String),
    Block(String),
    Attrs(Attrs, Target),
}

#[derive(Debug, Default, Clone)]
struct Attrs {
    classes: Vec<String>,
    id: Option<String>,
    other: Vec<(String, String)>,
    toc: bool,
}

#[derive(Debug)]
struct Link {
    url: String,
    title: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub toc_levels: (u32, u32),
    pub auto_ids: bool,
    pub smart_quotes: bool,
    /// Jekyll 4 sites get a newer kramdown.
    pub modern: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { toc_levels: (1, 6), auto_ids: true, smart_quotes: true, modern: false }
    }
}

#[derive(Debug, Default)]
pub struct Prepared {
    pub source: String,
    slots: Vec<Slot>,
    links: Vec<Link>,
    opts: Options,
}

struct Prep {
    out: Prepared,
    alds: HashMap<String, String>,
    abbreviations: Vec<(String, String)>,
    notes: HashMap<String, String>,
    note_order: Vec<String>,
    note_refs: HashMap<String, usize>,
}

const BLOCK_TAGS: &[&str] = &[
    "address", "article", "aside", "applet", "body", "blockquote", "caption", "col", "colgroup", "dd", "details", "div",
    "dl", "dt", "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header",
    "hgroup", "hr", "html", "head", "iframe", "legend", "menu", "li", "main", "map", "nav", "ol", "optgroup", "p", "pre",
    "section", "summary", "table", "tbody", "td", "th", "thead", "tfoot", "tr", "ul", "script", "style", "math",
    "option", "select", "textarea", "noscript", "center",
];
const VOID_TAGS: &[&str] = &["hr", "col", "br", "img", "input", "source", "meta", "link", "wbr", "embed", "area", "track"];

pub fn prepare(text: &str, opts: &Options) -> Prepared {
    let text = text.replace("\r\n", "\n");
    let mut p = Prep {
        out: Prepared { opts: opts.clone(), ..Default::default() },
        alds: HashMap::new(),
        abbreviations: vec![],
        notes: HashMap::new(),
        note_order: vec![],
        note_refs: HashMap::new(),
    };
    let text = re!(r"(?s)\{::comment\}.*?\{:/(?:comment)?\}\n?").replace_all(&text, "");
    let text = re!(r"\{::options[^}]*/\}\n?").replace_all(&text, "");
    let lines: Vec<&str> = text.split('\n').collect();
    let lines = p.definitions(&lines);
    let mut source = String::new();
    p.blocks(&lines.iter().map(String::as_str).collect::<Vec<_>>(), &mut source);
    p.footnotes(&mut source);
    p.out.source = source;
    p.out
}

fn indent_of(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ' || *c == '\t').map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

fn dedent(line: &str, n: usize) -> &str {
    let mut left = n;
    for (i, c) in line.char_indices() {
        let w = match c {
            ' ' => 1,
            '\t' => 4,
            _ => 0,
        };
        if w == 0 || left == 0 {
            return &line[i..];
        }
        left = left.saturating_sub(w);
    }
    ""
}

/// Length of the raw HTML element that starts at the beginning of `s`.
fn element_len(s: &str, tag: &str) -> usize {
    let open_end = tag_end(s);
    if VOID_TAGS.contains(&tag) || s[..open_end].ends_with("/>") {
        return open_end;
    }
    let find = Regex::new(&format!(r"(?i)<(/?){}(?:[\s/>]|$)", regex::escape(tag))).unwrap();
    let raw_text = matches!(tag, "script" | "style" | "textarea" | "pre");
    let (mut depth, mut pos) = (1, open_end);
    while let Some(c) = find.captures_at(s, pos) {
        let start = c.get(0).unwrap().start();
        let end = start + tag_end(&s[start..]);
        if &c[1] == "/" {
            depth -= 1;
        } else if !raw_text && !s[start..end].ends_with("/>") {
            depth += 1;
        }
        pos = end.max(start + 1);
        if depth == 0 {
            return pos;
        }
    }
    s.len()
}

/// Index just past the `>` that closes the tag starting at 0, respecting quotes.
fn tag_end(s: &str) -> usize {
    let mut quote = None;
    for (i, c) in s.char_indices().skip(1) {
        match quote {
            Some(q) if q == c => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return i + 1,
            None => {}
        }
    }
    s.len()
}

pub fn code_block(code: &str, lang: Option<&str>) -> String {
    let lang = lang.filter(|l| !l.is_empty()).unwrap_or("plaintext");
    let body = crate::highlight::tokens(code, lang);
    format!(
        "<div class=\"language-{} highlighter-rouge\"><div class=\"highlight\"><pre class=\"highlight\"><code>{body}</code></pre></div></div>",
        escape_html(lang)
    )
}

impl Prep {
    fn slot(&mut self, s: Slot) -> String {
        let i = self.out.slots.len() as u32;
        self.out.slots.push(s);
        // Skip the two noncharacters at the end of plane 15.
        let c = char::from_u32(BASE + i + if i >= 0xFFFE { 2 } else { 0 }).unwrap_or(' ');
        format!("{EDGE}{c}{EDGE}")
    }

    fn inline(&mut self, html: impl Into<String>) -> String {
        self.slot(Slot::Inline(html.into()))
    }

    fn block(&mut self, html: impl Into<String>, prefix: &str, out: &mut String) {
        let s = self.slot(Slot::Block(html.into()));
        out.push_str(prefix);
        out.push_str(&s);
        out.push('\n');
    }

    /// A block marker that must stand alone rather than join a paragraph.
    fn fence_off(&mut self, slot: Slot, prefix: &str, out: &mut String) {
        let s = self.slot(slot);
        let blank = prefix.trim_end();
        out.push_str(&format!("{blank}\n{prefix}{s}\n{blank}\n"));
    }

    /// Pull out link, footnote and attribute list definitions.
    fn definitions(&mut self, lines: &[&str]) -> Vec<String> {
        let mut kept = vec![];
        let mut fence: Option<String> = None;
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i];
            i += 1;
            if let Some(f) = &fence {
                if line.trim_start().starts_with(f.as_str()) {
                    fence = None;
                }
                kept.push(line.to_string());
                continue;
            }
            if let Some(c) = re!(r"^\s*(`{3,}|~{3,})[^`]*$").captures(line) {
                fence = Some(c[1].to_string());
            } else if let Some(c) = re!(r"^ {0,3}\{:([\w-]+):\s*(.*)\}\s*$").captures(line) {
                self.alds.insert(c[1].into(), c[2].into());
                continue;
            } else if let Some(c) = re!(r"^ {0,3}\*\[([^\]]+)\]:[ \t]*(.*)$").captures(line) {
                self.abbreviations.push((c[1].into(), c[2].trim().into()));
                continue;
            } else if let Some(c) = re!(r"^ {0,3}\[\^([^\]]+)\]:\s*(.*)$").captures(line) {
                let mut body = c[2].to_string();
                while i < lines.len() {
                    let next = lines[i];
                    let more = lines[i..].iter().find(|l| !l.trim().is_empty()).is_some_and(|l| indent_of(l) >= 3);
                    let lazy = !next.trim().is_empty() && !lines[i - 1].trim().is_empty() && !next.starts_with('[');
                    if !(more || lazy) {
                        break;
                    }
                    body.push('\n');
                    body.push_str(dedent(next, 4));
                    i += 1;
                }
                self.notes.insert(c[1].to_lowercase(), body);
                continue;
            } else if let Some(c) = re!(r#"^ {0,3}\[([^\]\^][^\]]*)\]:\s*<?([^\s>]+)>?\s*(?:["'(](.*)["')])?\s*$"#).captures(line) {
                let id = self.link(&c[2], c.get(3).map(|m| m.as_str()));
                kept.push(format!("[{}]: {id}", &c[1]));
                continue;
            }
            kept.push(line.to_string());
        }
        kept
    }

    fn link(&mut self, url: &str, title: Option<&str>) -> String {
        self.out.links.push(Link { url: url.into(), title: title.map(Into::into) });
        format!("jkl{}lnk", self.out.links.len() - 1)
    }

    fn footnotes(&mut self, out: &mut String) {
        if self.note_order.is_empty() {
            return;
        }
        self.fence_off(Slot::Block("<div class=\"footnotes\" role=\"doc-endnotes\">\n<ol>".into()), "", out);
        let mut i = 0;
        while i < self.note_order.len() {
            let id = self.note_order[i].clone();
            let body = self.notes[&id].clone();
            let esc = escape_html(&id);
            let role = if self.out.opts.modern { "" } else { " role=\"doc-endnote\"" };
            self.fence_off(Slot::Block(format!("<li id=\"fn:{esc}\"{role}>")), "", out);
            let mut inner = String::new();
            self.blocks(&body.trim().split('\n').collect::<Vec<_>>(), &mut inner);
            let space = if self.out.opts.modern { "\u{a0}" } else { "&nbsp;" };
            let back = (0..self.note_refs[&id])
                .map(|n| {
                    let (suffix, sup) = if n == 0 { (String::new(), String::new()) } else { (format!(":{n}"), format!("<sup>{}</sup>", n + 1)) };
                    format!("<a href=\"#fnref:{esc}{suffix}\" class=\"reversefootnote\" role=\"doc-backlink\">&#8617;{sup}</a>")
                })
                .collect::<Vec<_>>()
                .join(space);
            let back = self.inline(format!("{space}{back}"));
            out.push_str(inner.trim_end());
            out.push_str(&back);
            out.push('\n');
            self.fence_off(Slot::Block("</li>".into()), "", out);
            i += 1;
        }
        self.fence_off(Slot::Block("</ol>\n</div>".into()), "", out);
    }

    fn blocks(&mut self, lines: &[&str], out: &mut String) {
        let mut i = 0;
        let mut in_list = false;
        let mut prev_blank = true;
        while i < lines.len() {
            let line = lines[i];
            if line.trim().is_empty() {
                out.push('\n');
                prev_blank = true;
                i += 1;
                continue;
            }
            let bare = re!(r"^[\s>]*").replace(line, "");
            if is_rule(&bare) && indent_of(line) < 4 && (prev_blank || !bare.starts_with('-')) {
                let lead = &line[..line.len() - bare.len()];
                out.push_str(&format!("{lead}***\n"));
                prev_blank = true;
                i += 1;
                continue;
            }
            // Container prefix: indentation, blockquote markers, a list marker.
            let head = re!(r"^((?:\s*>)*\s*)((?:[-*+]|\d+[.)])\s+)?").captures(line).unwrap();
            let prefix = head[1].to_string();
            let marker = head.get(2).map_or("", |m| m.as_str());
            let body = &line[head[0].len()..];
            let indent = indent_of(line);
            let quote = prefix.contains('>');
            if !marker.is_empty() && indent < 4 {
                in_list = true;
            } else if indent == 0 && prev_blank && !quote {
                in_list = false;
            }

            // Indented code
            if indent >= 4 && prev_blank && !in_list {
                let mut code = vec![];
                while i < lines.len() && (lines[i].trim().is_empty() || indent_of(lines[i]) >= 4) {
                    code.push(dedent(lines[i], 4));
                    i += 1;
                }
                let code = code.join("\n");
                let html = code_block(&format!("{}\n", code.trim_end().trim_start_matches('\n')), None);
                self.fence_off(Slot::Block(html), "", out);
                prev_blank = true;
                continue;
            }

            // Fenced code
            if let Some(c) = re!(r"^(`{3,}|~{3,})\s*([^`]*)$").captures(body) {
                let fence = c[1].to_string();
                let lang = c[2].trim().split(|c: char| c.is_whitespace() || c == '{').next().unwrap_or("").to_string();
                let strip = indent + marker.len();
                let mut code = String::new();
                i += 1;
                while i < lines.len() {
                    let l = if quote { re!(r"^\s*(?:> ?)+").replace(lines[i], "").into_owned() } else { lines[i].to_string() };
                    i += 1;
                    let t = l.trim();
                    if t.starts_with(&fence) && t.trim_start_matches(&fence[..1]).is_empty() {
                        break;
                    }
                    code.push_str(if quote { &l } else { dedent(&l, strip) });
                    code.push('\n');
                }
                let html = code_block(&code, Some(&lang));
                self.block(html, &format!("{prefix}{marker}"), out);
                prev_blank = false;
                continue;
            }

            // Block attribute list
            if let Some(c) = re!(r"^\{:\s*(.*?)\}\s*$").captures(body).filter(|_| marker.is_empty()) {
                let attrs = self.attrs(&c[1]);
                let target = if prev_blank { Target::Next } else { Target::Previous };
                self.fence_off(Slot::Attrs(attrs, target), &prefix, out);
                prev_blank = false;
                i += 1;
                continue;
            }

            // Display math
            if body.starts_with("$$") && prev_blank {
                let rest = lines[i..].join("\n");
                let start = rest.find("$$").unwrap() + 2;
                if let Some(end) = rest[start..].find("$$") {
                    let after = &rest[start + end + 2..];
                    if after.is_empty() || after.starts_with('\n') {
                        let math = escape_html(rest[start..start + end].trim()).replace("&#39;", "'").replace("&quot;", "\"");
                        self.block(format!("\\[{math}\\]"), &prefix, out);
                        i += rest[..start + end + 2].matches('\n').count() + 1;
                        prev_blank = false;
                        continue;
                    }
                }
            }

            // Raw HTML
            let comment = body.starts_with("<!--");
            let tag = re!(r"^<(/?)([A-Za-z][\w-]*)(?:[\s/>]|$)").captures(body);
            let name = tag.as_ref().map(|c| c[2].to_lowercase()).unwrap_or_default();
            if comment || BLOCK_TAGS.contains(&name.as_str()) {
                let rest = std::iter::once(body).chain(lines[i + 1..].iter().copied()).collect::<Vec<_>>().join("\n");
                let len = if comment {
                    rest.find("-->").map_or(rest.len(), |e| e + 3)
                } else if &tag.as_ref().unwrap()[1] == "/" {
                    tag_end(&rest)
                } else {
                    element_len(&rest, &name)
                };
                let full_prefix = format!("{prefix}{marker}");
                self.html(&rest[..len], &full_prefix, out);
                i += rest[..len].matches('\n').count() + 1;
                let tail = rest[len..].split('\n').next().unwrap_or("").trim();
                if !tail.is_empty() {
                    let tail = tail.to_string();
                    self.blocks(&[&tail], out);
                }
                prev_blank = false;
                continue;
            }

            if marker.is_empty() && !quote && prev_blank && !body.starts_with('#') {
                if let Some(next) = self.definition_list(lines, i, out).or_else(|| self.headless_table(lines, i, out)) {
                    i = next;
                    prev_blank = false;
                    continue;
                }
            }

            // Everything else is structure for the engine, with inline markup protected.
            let mut j = i + 1;
            while j < lines.len() && !interrupts(lines[j]) {
                j += 1;
            }
            let text = lines[i..j].join("\n");
            let inline = self.spans(&text[head[0].len()..]);
            out.push_str(&prefix);
            out.push_str(marker);
            out.push_str(inline.trim_end_matches('\n'));
            if !marker.is_empty() && lines.get(j).is_some_and(|l| l.trim().is_empty()) {
                out.push(SPACED);
            }
            if body.starts_with('#') && lines.get(j).is_some_and(|l| !l.trim().is_empty()) {
                out.push(CLOSE_BY);
            }
            out.push('\n');
            prev_blank = false;
            i = j;
        }
    }

    fn html(&mut self, raw: &str, prefix: &str, out: &mut String) {
        let Some(m) = re!(r#"(?i)<([a-z][\w-]*)[^<>]*?(\s+markdown\s*=\s*["']?(1|block|span)["']?)[^<>]*>"#).captures(raw) else {
            let raw = re!(r#"(?i)(<[a-z][\w-]*[^<>]*?)\s+markdown\s*=\s*["']?0["']?"#).replace_all(raw, "$1");
            self.block(raw, prefix, out);
            return;
        };
        let (whole, attr) = (m.get(0).unwrap(), m.get(2).unwrap());
        let (tag, tight) = (m[1].to_lowercase(), &m[3] == "span" || matches!(&m[1], "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"));
        let end = whole.start() + element_len(&raw[whole.start()..], &tag);
        let inner_end = raw[..end].rfind("</").filter(|e| *e >= whole.end()).unwrap_or(end);
        let open = format!("{}{}", &raw[..attr.start()], &raw[attr.end()..whole.end()]);
        let mark = |c: char| if tight { c.to_string() } else { String::new() };
        self.fence_off(Slot::Block(open + &mark(TIGHT_OPEN)), prefix, out);
        let inner = raw[whole.end()..inner_end].trim_matches('\n');
        let lines: Vec<&str> = inner.split('\n').collect();
        let cut = lines.iter().filter(|l| !l.trim().is_empty()).map(|l| indent_of(l)).min().unwrap_or(0);
        self.blocks(&lines.iter().map(|l| dedent(l, cut)).collect::<Vec<_>>(), out);
        self.fence_off(Slot::Block(mark(TIGHT_CLOSE) + &raw[inner_end..end]), prefix, out);
        if end < raw.len() {
            self.html(&raw[end..].to_string(), prefix, out);
        }
    }

    /// `term` / `: definition`
    fn definition_list(&mut self, lines: &[&str], start: usize, out: &mut String) -> Option<usize> {
        let is_def = |l: &str| re!(r"^ {0,3}:[ \t]+\S").is_match(l);
        let term_end = |i: usize| {
            let mut j = i;
            while j < lines.len() && !lines[j].trim().is_empty() && !is_def(lines[j]) {
                j += 1;
            }
            let def = if j < lines.len() && lines[j].trim().is_empty() { j + 1 } else { j };
            (j > i && def < lines.len() && is_def(lines[def])).then_some((j, def))
        };
        term_end(start)?;
        self.fence_off(Slot::Block("<dl>".into()), "", out);
        let mut i = start;
        while let Some((terms_end, def)) = term_end(i) {
            for term in &lines[i..terms_end] {
                self.fence_off(Slot::Block(format!("<dt>{TIGHT_OPEN}")), "", out);
                let t = self.spans(term.trim());
                out.push_str(&t);
                out.push('\n');
                self.fence_off(Slot::Block(format!("{TIGHT_CLOSE}</dt>")), "", out);
            }
            i = def;
            while i < lines.len() && is_def(lines[i]) {
                let first = lines[i].trim_start()[1..].trim_start();
                let mut body = vec![first];
                i += 1;
                while i < lines.len() && !is_def(lines[i]) {
                    let blank = lines[i].trim().is_empty();
                    let next_nonblank = lines[i..].iter().find(|l| !l.trim().is_empty());
                    if (blank && !next_nonblank.is_some_and(|l| indent_of(l) >= 2)) || term_end(i).is_some() && indent_of(lines[i]) < 2 {
                        break;
                    }
                    body.push(dedent(lines[i], 4));
                    i += 1;
                }
                let tight = !body.iter().any(|l| l.is_empty()) && !lines[i - 1].is_empty();
                let (a, b) = if tight { (TIGHT_OPEN.to_string(), TIGHT_CLOSE.to_string()) } else { Default::default() };
                self.fence_off(Slot::Block(format!("<dd>{a}")), "", out);
                self.blocks(&body, out);
                self.fence_off(Slot::Block(format!("{b}</dd>")), "", out);
                if i < lines.len() && lines[i].trim().is_empty() && lines.get(i + 1).is_some_and(|l| is_def(l)) {
                    i += 1;
                }
            }
            let next = if i < lines.len() && lines[i].trim().is_empty() { i + 1 } else { i };
            if term_end(next).is_none() {
                break;
            }
            i = next;
        }
        self.fence_off(Slot::Block("</dl>".into()), "", out);
        Some(i)
    }

    /// kramdown turns any paragraph whose lines all contain `|` into a table.
    fn headless_table(&mut self, lines: &[&str], start: usize, out: &mut String) -> Option<usize> {
        let mut end = start;
        while end < lines.len() && !lines[end].trim().is_empty() && !re!(r"^\s*\{:").is_match(lines[end]) {
            end += 1;
        }
        let rows = &lines[start..end];
        let separator = |l: &str| l.contains('-') && re!(r"^[\s|:+-]+$").is_match(l);
        let has_header = rows.len() > 1 && separator(rows[1]) && !separator(rows[0]);
        let piped = |l: &str| re!(r"^\s*\||[^\\]\|").is_match(&re!(r"`[^`]*`").replace_all(l, ""));
        if has_header || !rows.iter().all(|l| piped(l)) {
            return None;
        }
        self.fence_off(Slot::Block("<table>\n  <tbody>".into()), "", out);
        for row in rows.iter().filter(|r| !separator(r)) {
            self.fence_off(Slot::Block("    <tr>".into()), "", out);
            let row = row.trim().trim_start_matches('|');
            let row = row.strip_suffix('|').unwrap_or(row);
            let cells = self.spans(row);
            for cell in cells.split('|') {
                self.fence_off(Slot::Block(format!("      <td>{TIGHT_OPEN}")), "", out);
                out.push_str(cell.trim());
                out.push('\n');
                self.fence_off(Slot::Block(format!("{TIGHT_CLOSE}</td>")), "", out);
            }
            self.fence_off(Slot::Block("    </tr>".into()), "", out);
        }
        self.fence_off(Slot::Block("  </tbody>\n</table>".into()), "", out);
        Some(end)
    }

    fn attrs(&self, s: &str) -> Attrs {
        let mut a = Attrs::default();
        for c in re!(r#"([\w:@-]+)=("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[^\s"']+)|#([\w:.-]+)|\.([^\s.#]+)|([\w-]+)"#).captures_iter(s) {
            if let (Some(k), Some(v)) = (c.get(1), c.get(2)) {
                let v = v.as_str().trim_matches(['"', '\'']);
                match k.as_str() {
                    "class" => a.classes.extend(v.split_whitespace().map(Into::into)),
                    "id" => a.id = Some(v.into()),
                    k => a.other.push((k.into(), v.into())),
                }
            } else if let Some(id) = c.get(3) {
                a.id = Some(id.as_str().into());
            } else if let Some(class) = c.get(4) {
                a.classes.push(class.as_str().into());
            } else if &c[5] == "toc" {
                a.toc = true;
            } else if let Some(def) = self.alds.get(&c[5]) {
                let b = self.attrs(&def.clone());
                a.classes.extend(b.classes);
                a.id = b.id.or(a.id);
                a.other.extend(b.other);
                a.toc |= b.toc;
            }
        }
        a
    }

    /// Protect inline markup in a run of text.
    fn spans(&mut self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut i = 0;
        let mut prev: Option<char> = None;
        // Header lines may end in `{#id}`.
        while i < s.len() {
            let rest = &s[i..];
            let c = rest.chars().next().unwrap();
            let mut step = c.len_utf8();
            let mut replaced = None;
            let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
            if !self.abbreviations.is_empty() && !word(prev) {
                let found = self.abbreviations.iter().find(|(a, _)| rest.starts_with(a.as_str()) && !word(rest[a.len()..].chars().next()));
                if let Some((abbr, title)) = found.cloned() {
                    let title = if title.is_empty() { String::new() } else { format!(" title=\"{}\"", escape_html(&title)) };
                    let slot = self.inline(format!("<abbr{title}>{}</abbr>", escape_html(&abbr)));
                    out.push_str(&slot);
                    prev = abbr.chars().last();
                    i += abbr.len();
                    continue;
                }
            }
            match c {
                '\\' => {
                    if rest.starts_with("\\\\\n") || rest == "\\\\" {
                        replaced = Some("<br />".to_string());
                        step = 2;
                    } else if let Some(n) = rest[1..].chars().next() {
                        if matches!(n, '"' | '\'' | ':' | '|' | '$' | '-' | '.' | '<' | '>' | '&' | '{' | '}' | '~' | '^') {
                            replaced = Some(escape_html(&n.to_string()));
                            step = 1 + n.len_utf8();
                        } else if n.is_ascii_punctuation() {
                            out.push('\\');
                            out.push(n);
                            prev = Some(n);
                            i += 2;
                            continue;
                        }
                    }
                }
                '`' => {
                    let run = rest.bytes().take_while(|b| *b == b'`').count();
                    let close = re!(r"`+").find_iter(&rest[run..]).find(|m| m.len() == run);
                    if let Some(m) = close {
                        let mut code = rest[run..run + m.start()].replace('\n', " ");
                        if code.starts_with(' ') && code.ends_with(' ') && !code.trim().is_empty() {
                            code = code[1..code.len() - 1].to_string();
                        }
                        let code = escape_html(&code).replace("&quot;", "\"").replace("&#39;", "'");
                        replaced = Some(format!("<code class=\"language-plaintext highlighter-rouge\">{code}</code>"));
                        step = run + m.end();
                    } else {
                        out.push_str(&rest[..run]);
                        i += run;
                        prev = Some('`');
                        continue;
                    }
                }
                '<' => {
                    if let Some(m) = re!(r"^<((?:https?|ftp|mailto):[^\s<>]+)>").captures(rest) {
                        let url = escape_html(&m[1]);
                        replaced = Some(format!("<a href=\"{url}\">{url}</a>"));
                        step = m[0].len();
                    } else if let Some(m) = re!(r"^<([\w.+-]+@[\w-]+(?:\.[\w-]+)+)>").captures(rest) {
                        replaced = Some(format!("<a href=\"mailto:{0}\">{0}</a>", &m[1]));
                        step = m[0].len();
                    } else if rest.starts_with("<!--") {
                        step = rest.find("-->").map_or(rest.len(), |e| e + 3);
                        replaced = Some(rest[..step].to_string());
                    } else if re!(r"^</?[A-Za-z][\w:-]*(?:\s|/?>)").is_match(rest) {
                        step = tag_end(rest);
                        let tag = re!(r"^<([A-Za-z][\w-]*)").captures(rest).map(|c| c[1].to_lowercase()).unwrap_or_default();
                        if matches!(tag.as_str(), "script" | "style" | "svg" | "video" | "audio" | "code" | "kbd" | "math" | "object" | "button" | "select" | "textarea") {
                            step = element_len(rest, &tag);
                        }
                        replaced = Some(re!(r#"\s+markdown\s*=\s*["']?\w+["']?"#).replace(&rest[..step], "").into_owned());
                    } else {
                        replaced = Some("&lt;".into());
                    }
                }
                '>' if prev.is_some_and(|p| p != '\n') => replaced = Some("&gt;".into()),
                '&' => match re!(r"^&(?:[A-Za-z]\w*|#\d+|#[xX][0-9a-fA-F]+);").find(rest) {
                    Some(m) => {
                        replaced = Some(m.as_str().to_string());
                        step = m.len();
                    }
                    None => replaced = Some("&amp;".into()),
                },
                '$' if rest.starts_with("$$") => {
                    if let Some(end) = rest[2..].find("$$") {
                        replaced = Some(format!("\\({}\\)", escape_html(rest[2..2 + end].trim())));
                        step = end + 4;
                    }
                }
                '[' if rest.starts_with("[^") => {
                    if let Some(end) = rest.find(']') {
                        let id = rest[2..end].to_lowercase();
                        if self.notes.contains_key(&id) {
                            if !self.note_order.contains(&id) {
                                self.note_order.push(id.clone());
                            }
                            let number = self.note_order.iter().position(|n| *n == id).unwrap() + 1;
                            let count = self.note_refs.entry(id.clone()).or_insert(0);
                            let suffix = if *count == 0 { String::new() } else { format!(":{count}") };
                            *count += 1;
                            let id = escape_html(&id);
                            let role = " role=\"doc-noteref\"";
                            let (outer, inner) = if self.out.opts.modern { ("", role) } else { (role, "") };
                            replaced = Some(format!("<sup id=\"fnref:{id}{suffix}\"{outer}><a href=\"#fn:{id}\" class=\"footnote\" rel=\"footnote\"{inner}>{number}</a></sup>"));
                            step = end + 1;
                        }
                    }
                }
                ']' if rest.starts_with("](") => {
                    if let Some((url, title, len)) = destination(&rest[2..]) {
                        let id = self.link(&url, title.as_deref());
                        out.push_str(&format!("]({id})"));
                        i += 2 + len;
                        prev = Some(')');
                        continue;
                    }
                }
                '{' => {
                    if let Some(m) = re!(r"^\{:\s*([^}]*)\}").captures(rest) {
                        let attrs = self.attrs(&m[1]);
                        let s = self.slot(Slot::Attrs(attrs, Target::Span));
                        out.push_str(&s);
                        i += m[0].len();
                        continue;
                    }
                    if let Some(m) = re!(r"^\{#([\w:.-]+)\}[ \t]*(?:\n|$)").captures(rest) {
                        let attrs = Attrs { id: Some(m[1].into()), ..Default::default() };
                        let s = self.slot(Slot::Attrs(attrs, Target::Heading));
                        while out.ends_with(' ') {
                            out.pop();
                        }
                        out.push_str(&s);
                        i += m[1].len() + 3;
                        continue;
                    }
                    if rest.starts_with("{{") || rest.starts_with("{%") {
                        replaced = Some("{".into());
                    }
                }
                '"' | '\'' if self.out.opts.smart_quotes => replaced = Some(quote(c, prev, &rest[1..]).to_string()),
                '"' | '\'' => replaced = Some(escape_html(&c.to_string())),
                '-' if rest.starts_with("--") && !re!(r"^-+[ \t|:-]*(?:\n|$)").is_match(rest) || rest.starts_with("--") && prev.is_some_and(|p| p.is_alphanumeric()) => {
                    let n = rest.bytes().take_while(|b| *b == b'-').count();
                    let dash = match n {
                        2 => "–",
                        3 => "—",
                        _ => &rest[..n],
                    };
                    replaced = Some(dash.to_string());
                    step = n;
                }
                '.' if rest.starts_with("...") => {
                    replaced = Some("…".into());
                    step = 3;
                }
                ':' if rest.starts_with("://") => replaced = Some(":".into()),
                '@' | '^' => replaced = Some(c.to_string()),
                '.' if out.to_lowercase().ends_with("www") => replaced = Some(".".into()),
                '~' if !rest.starts_with("~~") && prev != Some('~') => replaced = Some("~".into()),
                _ => {}
            }
            match replaced {
                Some(html) => {
                    let slot = self.inline(html);
                    out.push_str(&slot);
                }
                None => out.push_str(&rest[..step]),
            }
            prev = s[..i + step].chars().next_back();
            i += step;
        }
        out
    }
}

/// Lines that start a block and so end the run of text before them.
/// `* * *`, `---`, `___`
fn is_rule(line: &str) -> bool {
    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3 && ["*", "-", "_"].iter().any(|c| compact.chars().all(|x| c.starts_with(x)))
}

fn interrupts(line: &str) -> bool {
    line.trim().is_empty()
        || re!(r"^(?:\s*>)*\s*(?:`{3,}|~{3,}|#{1,6}\s|(?:[-*+]|\d+[.)])\s|\{:)").is_match(line)
        || line.trim_start().starts_with('>')
        || re!(r"^\s*</?([A-Za-z][\w-]*)").captures(line).is_some_and(|c| BLOCK_TAGS.contains(&c[1].to_lowercase().as_str()))
}

/// Parse `url "title")`; returns the length including the closing parenthesis.
fn destination(s: &str) -> Option<(String, Option<String>, usize)> {
    let start = s.len() - s.trim_start().len();
    let (url, mut pos);
    if s[start..].starts_with('<') {
        let end = s.find('>')?;
        url = &s[start + 1..end];
        pos = end + 1;
    } else {
        let mut depth = 0;
        pos = s.len();
        for (i, c) in s[start..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' if depth == 0 => {
                    pos = start + i;
                    break;
                }
                ')' => depth -= 1,
                c if c.is_whitespace() => {
                    // kramdown allows spaces in URLs; only a title or `)` ends one.
                    let t = s[start + i..].trim_start();
                    if t.starts_with(['"', '\'', ')']) {
                        pos = start + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        url = &s[start..pos];
    }
    let rest = &s[pos..];
    let mut title = None;
    let c = re!(r#"(?s)^\s*(?:"(.*?)"|'(.*?)')?\s*\)"#).captures(rest)?;
    if let Some(t) = c.get(1).or(c.get(2)) {
        title = Some(t.as_str().to_string());
    }
    Some((url.trim().to_string(), title, pos + c[0].len()))
}

/// kramdown's SmartyPants rules for a single quote character.
fn quote(c: char, prev: Option<char>, next: &str) -> &'static str {
    let n = next.chars().next();
    let n2 = next.chars().nth(1);
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let left = if re!(r"^[_*]{1,2}\S").is_match(next) && prev.is_none_or(char::is_whitespace) {
        true
    } else if n.is_some_and(|c| c.is_ascii_punctuation()) && !next.starts_with("...") && !word(n2) {
        false
    } else if prev.is_none_or(char::is_whitespace) && word(n) {
        // '90s takes an apostrophe
        !(c == '\'' && re!(r"^\d\ds").is_match(next))
    } else if prev.is_some_and(|p| !p.is_whitespace() && !"\\[{(-".contains(p)) {
        false
    } else {
        !(n.is_none_or(char::is_whitespace) || re!(r"^s\b").is_match(next))
    };
    match (c, left) {
        ('"', true) => "“",
        ('"', false) => "”",
        (_, true) => "‘",
        (_, false) => "’",
    }
}

/// Jekyll's `smartify` filter: typographic characters only.
pub fn smartify(s: &str) -> String {
    let mut out = String::new();
    let mut prev = None;
    let mut it = s.char_indices();
    while let Some((i, c)) = it.next() {
        let rest = &s[i..];
        let (text, n) = match c {
            '"' | '\'' => (quote(c, prev, &rest[1..]), 1),
            '-' if rest.starts_with("---") => ("—", 3),
            '-' if rest.starts_with("--") => ("–", 2),
            '.' if rest.starts_with("...") => ("…", 3),
            '<' if rest.contains('>') => (&rest[..tag_end(rest)], tag_end(rest)),
            _ => (&rest[..c.len_utf8()], 1),
        };
        out.push_str(text);
        prev = text.chars().last();
        if n > 1 {
            while it.as_str().len() > s.len() - i - n {
                it.next();
            }
        }
    }
    out
}

#[derive(Clone)]
enum Tok {
    Text(String),
    Open { name: String, text: String, attrs: Attrs, void: bool },
    Close(String),
    Slot(usize),
}

fn slot_at(s: &str) -> Option<(usize, usize)> {
    let mut it = s.char_indices();
    if it.next()?.1 != EDGE {
        return None;
    }
    let i = (it.next()?.1 as u32).checked_sub(BASE)? as usize;
    let (at, edge) = it.next()?;
    (edge == EDGE).then_some((if i > 0xFFFE { i - 2 } else { i }, at + EDGE.len_utf8()))
}

/// Restore slots in the engine's HTML and apply kramdown's conventions.
pub fn finish(p: Prepared, html: &str) -> String {
    let Prepared { mut slots, links, opts, .. } = p;
    // Engine quirks: comrak heading anchors, list starts, table alignment.
    let html = re!(r##"<a [^>]*class="anchor"[^>]*></a>"##).replace_all(html, "");
    let html = re!(r#"<ol start="\d+">"#).replace_all(&html, "<ol>");
    let html = re!(r#"<(t[hd]) align="(\w+)""#).replace_all(&html, r#"<$1 style="text-align: $2""#);
    let html = re!(r"<(t[hd]) style=.text-align: ?(\w+);?.>").replace_all(&html, r#"<$1 style="text-align: $2">"#);
    // Cells on their own lines, or stripping the tags would join their words.
    let html = re!(r"\s*<(/?)(table|thead|tbody|tr|td|th)\b").replace_all(&html, |c: &regex::Captures| {
        let depth = match &c[2] {
            "table" => 0,
            "thead" | "tbody" => 2,
            "tr" => 4,
            _ if &c[1] == "/" => return c[0].trim_start().to_string(),
            _ => 6,
        };
        format!("\n{:depth$}<{}{}", "", &c[1], &c[2])
    });
    let html = re!(r"<(hr|br)\s*/?>").replace_all(&html, "<$1 />");
    // Neither block slots nor engine whitespace belong inside paragraphs.
    let is_block = |i: usize| match &slots[i] {
        Slot::Block(_) => true,
        Slot::Attrs(_, t) => matches!(t, Target::Previous | Target::Next),
        _ => false,
    };
    let html = re!(r"(?s)<p>(.*?)</p>").replace_all(&html, |c: &regex::Captures| {
        let inner = &c[1];
        let (mut out, mut text, mut i, mut split) = (String::new(), String::new(), 0, false);
        let flush = |text: &mut String, out: &mut String| {
            if !text.trim().is_empty() {
                out.push_str(&format!("<p>{}</p>\n", text.trim()));
            }
            text.clear();
        };
        while i < inner.len() {
            match slot_at(&inner[i..]) {
                Some((n, len)) if n < slots.len() && is_block(n) => {
                    flush(&mut text, &mut out);
                    out.push_str(&inner[i..i + len]);
                    out.push('\n');
                    split = true;
                    i += len;
                }
                Some((_, len)) => {
                    text.push_str(&inner[i..i + len]);
                    i += len;
                }
                None => {
                    let c = inner[i..].chars().next().unwrap();
                    text.push(c);
                    i += c.len_utf8();
                }
            }
        }
        if !split {
            return c[0].to_string();
        }
        flush(&mut text, &mut out);
        out.trim_end().to_string()
    });

    let mut toks = tokenize(&html, slots.len());
    apply_attrs(&mut toks, &mut slots);
    let mut toks = item_paragraphs(toks, &slots);
    heading_ids(&mut toks, &slots, &opts);
    let toc = build_toc(&toks, &slots, &opts);
    let toks = arrange(toks, &slots);
    let mut out = String::new();
    let mut skip: Option<(String, usize)> = None;
    for t in &toks {
        if let Some((name, depth)) = &mut skip {
            match t {
                Tok::Open { name: n, void: false, .. } if n == name => *depth += 1,
                Tok::Close(n) if n == name => *depth -= 1,
                _ => {}
            }
            if *depth == 0 {
                skip = None;
            }
            continue;
        }
        match t {
            Tok::Open { name, attrs, .. } if attrs.toc && matches!(name.as_str(), "ul" | "ol") => {
                out.push_str(&toc.replace("<LIST", &format!("<{name}")).replace("</LIST", &format!("</{name}")));
                skip = Some((name.clone(), 1));
            }
            t => emit(t, &slots, &mut out),
        }
    }
    let out = unwrap_tight(&out);
    let out = re!(r"jkl(\d+)lnk").replace_all(&out, |c: &regex::Captures| {
        let Some(l) = c[1].parse::<usize>().ok().and_then(|i| links.get(i)) else { return c[0].to_string() };
        let url = escape_html(&l.url).replace("&amp;amp;", "&amp;").replace("&#39;", "'");
        match &l.title {
            // The slot always sits at the end of a quoted attribute.
            Some(t) => format!("{url}\" title=\"{}", escape_html(t).replace("&#39;", "'")),
            None => url,
        }
    });
    let out = task_lists(&out);
    out.trim_end().to_string() + "\n"
}

fn task_lists(html: &str) -> String {
    let re = re!(r#"<li>(\s*(?:<p>)?)<input ([^>]*\btype="checkbox"[^>]*)>"#);
    if !re.is_match(html) {
        return html.to_string();
    }
    let html = re.replace_all(html, |c: &regex::Captures| {
        let on = if c[2].contains("checked=") { " checked=\"checked\"" } else { "" };
        format!("<li class=\"task-list-item\">{}<input type=\"checkbox\" class=\"task-list-item-checkbox\" disabled=\"disabled\"{on} />", &c[1])
    });
    re!(r#"<ul>(\s*<li class="task-list-item">)"#).replace_all(&html, r#"<ul class="task-list">$1"#).into_owned()
}

fn unwrap_tight(html: &str) -> String {
    if !html.contains(TIGHT_OPEN) {
        return html.to_string();
    }
    let re = re!("(?s)\u{E000}\\s*(.*?)\\s*\u{E001}");
    re.replace_all(html, |c: &regex::Captures| {
        let inner = &c[1];
        match inner.strip_prefix("<p>").and_then(|s| s.strip_suffix("</p>")) {
            Some(s) if !s.contains("<p>") => s.to_string(),
            _ => inner.to_string(),
        }
    })
    .into_owned()
}

fn tokenize(html: &str, count: usize) -> Vec<Tok> {
    let mut toks = vec![];
    let mut text = String::new();
    let mut i = 0;
    while i < html.len() {
        let rest = &html[i..];
        if let Some((n, len)) = slot_at(rest).filter(|(n, _)| *n < count) {
            if !text.is_empty() {
                toks.push(Tok::Text(std::mem::take(&mut text)));
            }
            toks.push(Tok::Slot(n));
            i += len;
            continue;
        }
        if let Some(c) = re!(r"^<(/?)([a-z][a-z0-9]*)").captures(rest) {
            if !text.is_empty() {
                toks.push(Tok::Text(std::mem::take(&mut text)));
            }
            let end = tag_end(rest);
            let name = c[2].to_string();
            toks.push(if &c[1] == "/" {
                Tok::Close(name)
            } else {
                let void = VOID_TAGS.contains(&name.as_str());
                Tok::Open { name, text: rest[..end].to_string(), attrs: Attrs::default(), void }
            });
            i += end;
            continue;
        }
        let c = rest.chars().next().unwrap();
        text.push(c);
        i += c.len_utf8();
    }
    if !text.is_empty() {
        toks.push(Tok::Text(text));
    }
    toks
}

fn merge(into: &mut Attrs, from: Attrs) {
    into.classes.extend(from.classes);
    into.id = from.id.or(into.id.take());
    into.other.extend(from.other);
    into.toc |= from.toc;
}

/// CommonMark decides per list whether items hold paragraphs; kramdown decides
/// per item, by whether a blank line follows its first paragraph.
fn item_paragraphs(toks: Vec<Tok>, slots: &[Slot]) -> Vec<Tok> {
    struct List {
        /// Whether all items so far start with a real paragraph.
        spaced: bool,
        items: usize,
    }
    let block = |t: &Tok| match t {
        Tok::Open { name, .. } | Tok::Close(name) => BLOCK_TAGS.contains(&name.as_str()),
        Tok::Slot(n) => matches!(slots[*n], Slot::Block(_)),
        Tok::Text(_) => false,
    };
    let is_blank = |t: &Tok| matches!(t, Tok::Text(s) if s.trim().is_empty());
    let mut lists: Vec<List> = vec![];
    let mut out: Vec<Tok> = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        match &toks[i] {
            Tok::Open { name, .. } if name == "ul" || name == "ol" => lists.push(List { spaced: true, items: 0 }),
            Tok::Close(name) if name == "ul" || name == "ol" => drop(lists.pop()),
            Tok::Open { name, .. } if name == "li" => {
                // Where the item ends, and whether it is the last one.
                let mut depth = 0;
                let mut end = i;
                while end < toks.len() {
                    match &toks[end] {
                        Tok::Open { name, .. } if name == "li" => depth += 1,
                        Tok::Close(name) if name == "li" => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    end += 1;
                }
                let next = (end + 1..toks.len()).find(|j| !is_blank(&toks[*j]));
                let last = next.is_none_or(|n| matches!(&toks[n], Tok::Close(_)));
                let start = (i + 1..end).find(|j| !is_blank(&toks[*j])).unwrap_or(end);
                let wrapped = matches!(&toks[start], Tok::Open { name, .. } if name == "p");
                let first = if wrapped { start + 1 } else { start };
                let stop = (first..end).find(|j| block(&toks[*j])).unwrap_or(end);
                let more = (stop + wrapped as usize..end).any(|j| !is_blank(&toks[j]));
                let Some(list) = lists.last_mut() else { break };
                list.items += 1;
                if stop > first {
                    let blank = toks[first..stop].iter().any(|t| matches!(t, Tok::Text(s) if s.contains(SPACED)));
                    let keep = if last { blank && more || list.items > 1 && list.spaced } else { blank };
                    list.spaced &= keep;
                    out.push(toks[i].clone());
                    if keep {
                        out.push(match &toks[start] {
                            p if wrapped => p.clone(),
                            _ => Tok::Open { name: "p".into(), text: "<p>".into(), attrs: Attrs::default(), void: false },
                        });
                    }
                    out.extend(toks[first..stop].iter().cloned());
                    if keep {
                        out.push(Tok::Close("p".into()));
                    }
                    i = stop + wrapped as usize;
                    continue;
                }
                list.spaced = false;
            }
            _ => {}
        }
        out.push(toks[i].clone());
        i += 1;
    }
    out.extend(toks[i.min(toks.len())..].iter().cloned());
    for t in &mut out {
        if let Tok::Text(s) = t {
            s.retain(|c| c != SPACED);
        }
    }
    out
}

fn apply_attrs(toks: &mut [Tok], slots: &mut [Slot]) {
    // For each open element: the index of the last sibling that closed.
    let mut last: Vec<Option<usize>> = vec![None];
    let mut open: Vec<usize> = vec![];
    let mut pending: Option<(usize, Attrs)> = None;
    for i in 0..toks.len() {
        let mut give: Option<(usize, Attrs)> = None;
        match &toks[i] {
            Tok::Open { void, .. } => {
                if pending.as_ref().is_some_and(|(d, _)| *d == open.len()) {
                    give = pending.take().map(|(_, a)| (i, a));
                }
                if *void {
                    *last.last_mut().unwrap() = Some(i);
                } else {
                    open.push(i);
                    last.push(None);
                }
            }
            Tok::Close(_) => {
                if let Some(o) = open.pop() {
                    last.pop();
                    *last.last_mut().unwrap() = Some(o);
                }
            }
            Tok::Slot(n) => match &slots[*n] {
                Slot::Attrs(a, Target::Next) => pending = Some((open.len(), a.clone())),
                Slot::Attrs(a, Target::Heading) => give = open.last().map(|t| (*t, a.clone())),
                Slot::Attrs(a, target) => {
                    // `# Title {: #id}` has no sibling, so it belongs to the heading itself.
                    let sibling = (*target == Target::Previous || !matches!(toks[i - 1], Tok::Text(_)))
                        .then(|| *last.last().unwrap())
                        .flatten();
                    give = sibling.or(open.last().copied()).map(|t| (t, a.clone()));
                }
                Slot::Block(_) if pending.as_ref().is_some_and(|(d, _)| *d == open.len()) => {
                    give = pending.take().map(|(_, a)| (i, a));
                }
                Slot::Block(_) | Slot::Inline(_) => *last.last_mut().unwrap() = Some(i),
            },
            Tok::Text(_) => {}
        }
        if let Some((t, a)) = give {
            match &mut toks[t] {
                Tok::Open { attrs, .. } => merge(attrs, a),
                Tok::Slot(n) => {
                    if let Slot::Block(html) | Slot::Inline(html) = &mut slots[*n] {
                        if html.starts_with('<') && !html.starts_with("</") && !html.starts_with("<!") {
                            let end = tag_end(html);
                            *html = with_attrs(&html[..end], &a) + &html[end..];
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Add attributes to an opening tag, merging `class` and replacing the rest.
fn with_attrs(tag: &str, a: &Attrs) -> String {
    let mut tag = tag.to_string();
    let mut set = |name: &str, value: &str, append: bool| {
        let value = escape_html(value).replace("&#39;", "'");
        let re = Regex::new(&format!(r#"\s{}="([^"]*)""#, regex::escape(name))).unwrap();
        if let Some(c) = re.captures(&tag) {
            let v = if append && !c[1].is_empty() { format!("{} {value}", &c[1]) } else { value };
            let r = c.get(0).unwrap().range();
            tag.replace_range(r, &format!(" {name}=\"{v}\""));
        } else {
            let at = if tag.ends_with("/>") { tag.trim_end_matches("/>").trim_end().len() } else { tag.len() - 1 };
            tag.insert_str(at, &format!(" {name}=\"{value}\""));
        }
    };
    for (k, v) in &a.other {
        set(k, v, false);
    }
    if !a.classes.is_empty() {
        set("class", &a.classes.join(" "), true);
    }
    if let Some(id) = &a.id {
        set("id", id, false);
    }
    tag
}

/// Lay blocks out with kramdown's line breaks and indentation. It cannot be
/// seen on the page, but themes count characters when they shorten excerpts.
fn arrange(toks: Vec<Tok>, slots: &[Slot]) -> Vec<Tok> {
    #[derive(Clone, Copy, PartialEq)]
    enum Prev {
        Start,
        Inside,
        Block,
        Inline,
    }
    const LEAF: &[&str] = &["p", "h1", "h2", "h3", "h4", "h5", "h6", "hr", "table"];
    const NEST: &[&str] = &["ul", "ol", "li", "blockquote"];
    let (mut prev, mut depth, mut near) = (Prev::Start, 0usize, false);
    let mut verbatim = 0;
    let mut out: Vec<Tok> = Vec::with_capacity(toks.len());
    let newline = |out: &mut Vec<Tok>, blank: bool, depth: usize| {
        if let Some(Tok::Text(s)) = out.last_mut() {
            s.truncate(s.trim_end().len());
        }
        out.push(Tok::Text(format!("{}{:2$}", if blank { "\n\n" } else { "\n" }, "", depth * 2)));
    };
    for t in toks {
        if verbatim > 0 {
            match &t {
                Tok::Open { name, .. } if name == "table" => verbatim += 1,
                Tok::Close(name) if name == "table" => verbatim -= 1,
                _ => {}
            }
            out.push(t);
            continue;
        }
        let gap = |out: &mut Vec<Tok>, near: &mut bool, close: bool| match prev {
            Prev::Start => {}
            Prev::Block => newline(out, !close && !std::mem::take(near), depth),
            _ => newline(out, false, depth),
        };
        match &t {
            Tok::Text(s) if s.trim().is_empty() && prev != Prev::Inline => continue,
            Tok::Text(s) => {
                near |= s.contains(CLOSE_BY);
                prev = Prev::Inline;
                let mut s = s.clone();
                s.retain(|c| c != CLOSE_BY);
                out.push(Tok::Text(s));
                continue;
            }
            Tok::Open { name, .. } if NEST.contains(&name.as_str()) => {
                gap(&mut out, &mut near, name == "li");
                depth += 1;
                prev = Prev::Inside;
            }
            Tok::Open { name, void, .. } if LEAF.contains(&name.as_str()) => {
                gap(&mut out, &mut near, false);
                verbatim = (name == "table") as usize;
                prev = if *void || name == "table" { Prev::Block } else { Prev::Inline };
            }
            Tok::Close(name) if NEST.contains(&name.as_str()) => {
                depth = depth.saturating_sub(1);
                if prev == Prev::Block {
                    newline(&mut out, false, depth);
                }
                prev = Prev::Block;
            }
            Tok::Close(name) if LEAF.contains(&name.as_str()) => prev = Prev::Block,
            Tok::Slot(n) => match &slots[*n] {
                Slot::Block(html) => {
                    let html = html.trim_start();
                    let close = html.starts_with("</");
                    gap(&mut out, &mut near, close);
                    prev = if !close && !html.contains("</") && !html.starts_with("<!") { Prev::Inside } else { Prev::Block };
                }
                Slot::Inline(_) => prev = Prev::Inline,
                Slot::Attrs(..) => {}
            },
            _ => prev = Prev::Inline,
        }
        out.push(t);
    }
    out
}

fn emit(t: &Tok, slots: &[Slot], out: &mut String) {
    match t {
        Tok::Text(s) => out.push_str(s),
        Tok::Open { text, attrs, .. } => out.push_str(&with_attrs(text, attrs)),
        Tok::Close(n) => out.push_str(&format!("</{n}>")),
        Tok::Slot(n) => match &slots[*n] {
            Slot::Inline(s) | Slot::Block(s) => out.push_str(s),
            Slot::Attrs(..) => {}
        },
    }
}

fn is_heading(name: &str) -> Option<u32> {
    name.strip_prefix('h').and_then(|n| n.parse().ok()).filter(|n| (1..=6).contains(n))
}

fn inner_html(toks: &[Tok], start: usize, slots: &[Slot]) -> String {
    let mut s = String::new();
    let mut depth = 0;
    for t in &toks[start + 1..] {
        match t {
            Tok::Close(_) if depth == 0 => break,
            Tok::Close(_) => depth -= 1,
            Tok::Open { void: false, .. } => depth += 1,
            _ => {}
        }
        emit(t, slots, &mut s);
    }
    s
}

pub fn decode_entities(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", "\u{a0}").replace("&amp;", "&")
}

/// GitHub-style heading ids, as produced by kramdown-parser-gfm.
fn heading_ids(toks: &mut [Tok], slots: &[Slot], opts: &Options) {
    if !opts.auto_ids {
        return;
    }
    let mut used: HashMap<String, usize> = HashMap::new();
    for i in 0..toks.len() {
        let Tok::Open { name, attrs, .. } = &toks[i] else { continue };
        if is_heading(name).is_none() || attrs.id.is_some() {
            continue;
        }
        let text = decode_entities(&strip_html(&inner_html(toks, i, slots))).to_lowercase();
        let base: String = re!(r"[^\p{L}\p{M}\p{N}\p{Pc}\- \t]").replace_all(text.trim(), "").replace([' ', '\t'], "-");
        let n = used.entry(base.clone()).or_insert(0);
        let id = if *n == 0 { base } else { format!("{base}-{n}") };
        *n += 1;
        if let Tok::Open { attrs, .. } = &mut toks[i] {
            attrs.id = Some(id);
        }
    }
}

fn build_toc(toks: &[Tok], slots: &[Slot], opts: &Options) -> String {
    if !toks.iter().any(|t| matches!(t, Tok::Open { attrs, .. } if attrs.toc)) {
        return String::new();
    }
    let mut out = String::from("<LIST id=\"markdown-toc\">");
    let mut stack: Vec<u32> = vec![];
    for (i, t) in toks.iter().enumerate() {
        let Tok::Open { name, attrs, .. } = t else { continue };
        let Some(level) = is_heading(name) else { continue };
        if level < opts.toc_levels.0 || level > opts.toc_levels.1 || attrs.classes.iter().any(|c| c == "no_toc") {
            continue;
        }
        let id = attrs.id.clone().unwrap_or_default();
        if stack.last().is_some_and(|l| level > *l) {
            out.push_str("\n<LIST>");
        } else {
            while stack.len() > 1 && stack.last().is_some_and(|l| level < *l) {
                stack.pop();
                out.push_str(if stack.last().is_some_and(|l| *l >= level) { "</li>\n</LIST>\n" } else { "" });
                if stack.last().is_some_and(|l| *l < level) {
                    stack.push(level);
                    break;
                }
            }
            if stack.pop().is_some() {
                out.push_str("</li>\n");
            }
        }
        stack.push(level);
        let text = re!(r"</?a\b[^>]*>").replace_all(&inner_html(toks, i, slots), "").into_owned();
        out.push_str(&format!("\n<li><a href=\"#{id}\" id=\"markdown-toc-{id}\">{text}</a>"));
    }
    for i in 0..stack.len() {
        out.push_str(if i + 1 == stack.len() { "</li>\n" } else { "</li>\n</LIST>" });
    }
    out + "</LIST>"
}
