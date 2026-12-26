use crate::value::Value;
use anyhow::{anyhow, bail, Result};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Default)]
pub struct Template {
    pub nodes: Vec<Node>,
}

#[derive(Debug, Clone)]
pub enum Expr {
    Lit(Value),
    Empty,
    Blank,
    Range(Box<Expr>, Box<Expr>),
    Path(Box<Expr>, Vec<Expr>),
    Var(String),
}

#[derive(Debug, Clone)]
pub struct FilterCall {
    pub name: String,
    pub args: Vec<Expr>,
    pub kwargs: Vec<(String, Expr)>,
}

#[derive(Debug, Clone)]
pub struct Filtered {
    pub expr: Expr,
    pub filters: Vec<FilterCall>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    Contains,
}

#[derive(Debug, Clone)]
pub enum Cond {
    Truthy(Expr),
    Cmp(Expr, Op, Expr),
    And(Box<Cond>, Box<Cond>),
    Or(Box<Cond>, Box<Cond>),
}

/// The file name of an include: literal text mixed with `{{ }}` parts.
#[derive(Debug)]
pub enum NamePart {
    Text(String),
    Expr(Filtered),
}

#[derive(Debug)]
pub struct Loop {
    pub var: String,
    pub coll: Expr,
    pub name: String,
    pub limit: Option<Expr>,
    pub offset: Option<Expr>,
    pub cols: Option<Expr>,
    pub resume: bool,
    pub reversed: bool,
    pub body: Vec<Node>,
    pub otherwise: Vec<Node>,
}

#[derive(Debug)]
pub enum Node {
    Text(String),
    Output(Filtered),
    Assign(String, Filtered),
    Capture(String, Vec<Node>),
    If(Vec<(Cond, Vec<Node>)>, Vec<Node>),
    Case(Expr, Vec<(Vec<Expr>, Vec<Node>)>, Vec<Node>),
    For(Box<Loop>),
    TableRow(Box<Loop>),
    Cycle(String, Vec<Expr>),
    Counter(String, i64),
    IfChanged(Vec<Node>, usize),
    Include { name: Vec<NamePart>, params: Option<Vec<(String, Expr)>>, relative: bool },
    Highlight { lang: String, options: String, body: Vec<Node> },
    Break,
    Continue,
    /// A block that holds nothing but whitespace and assignments: it runs, but
    /// Liquid leaves its whitespace out.
    Quiet(Box<Node>),
    /// `link`, `post_url`, `seo`, `feed_meta`, `gist`… resolved by the host.
    Tag(String, String),
}

fn all_blank(nodes: &[Node]) -> bool {
    nodes.iter().all(|n| match n {
        Node::Text(t) => t.trim().is_empty(),
        Node::Assign(..) | Node::Capture(..) | Node::Quiet(_) => true,
        _ => false,
    })
}

fn is_quiet_block(node: &Node) -> bool {
    match node {
        Node::If(branches, otherwise) => branches.iter().all(|(_, b)| all_blank(b)) && all_blank(otherwise),
        Node::Case(_, whens, otherwise) => whens.iter().all(|(_, b)| all_blank(b)) && all_blank(otherwise),
        Node::For(l) => all_blank(&l.body) && all_blank(&l.otherwise),
        _ => false,
    }
}

/// Host-provided tags that take no body.
const HOST_TAGS: &[&str] = &[
    "link", "post_url", "seo", "feed_meta", "gist", "avatar", "octicon", "github_edit_link", "jekyll_version",
];

enum Token<'a> {
    Text(&'a str),
    Output(&'a str),
    Tag(&'a str, &'a str),
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    trim_next: bool,
    counter: usize,
}

pub fn parse(src: &str) -> Result<Template> {
    let mut p = Parser { src, pos: 0, trim_next: false, counter: 0 };
    let (nodes, end) = p.block(&[], "")?;
    if let Some((name, _)) = end {
        bail!("Liquid syntax error: unknown tag '{name}'");
    }
    Ok(Template { nodes })
}

type End<'a> = Option<(&'a str, &'a str)>;

impl<'a> Parser<'a> {
    fn line(&self) -> usize {
        self.src[..self.pos.min(self.src.len())].matches('\n').count() + 1
    }

    fn next(&mut self) -> Result<Option<Token<'a>>> {
        let rest = &self.src[self.pos..];
        if rest.is_empty() {
            return Ok(None);
        }
        let start = [rest.find("{{"), rest.find("{%")].into_iter().flatten().min().unwrap_or(rest.len());
        if start > 0 {
            let mut text = &rest[..start];
            if std::mem::take(&mut self.trim_next) {
                text = text.trim_start();
            }
            if rest[start..].len() > 2 && rest.as_bytes()[start + 2] == b'-' {
                text = text.trim_end();
            }
            self.pos += start;
            return Ok(Some(Token::Text(text)));
        }
        self.trim_next = false;
        let is_tag = rest.starts_with("{%");
        let close = if is_tag { "%}" } else { "}}" };
        let Some(end) = rest[2..].find(close) else {
            bail!("Liquid syntax error (line {}): '{}' was not properly terminated", self.line(), &rest[..2]);
        };
        let mut inner = &rest[2..2 + end];
        let mut len = end + 4;
        // `{{ "}}" }}` style literals and the `{{ x }}}` typo both keep extra braces.
        if !is_tag && rest[len..].starts_with('}') && inner.contains('{') {
            inner = &rest[2..3 + end];
            len += 1;
        }
        self.pos += len;
        if let Some(i) = inner.strip_suffix('-') {
            inner = i;
            self.trim_next = true;
        }
        inner = inner.strip_prefix('-').unwrap_or(inner).trim();
        if !is_tag {
            return Ok(Some(Token::Output(inner)));
        }
        let split = inner.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(inner.len());
        Ok(Some(Token::Tag(&inner[..split], inner[split..].trim())))
    }

    /// Skip to `{% end %}`, returning the raw text in between.
    fn raw_until(&mut self, end: &str) -> Result<&'a str> {
        let re = Regex::new(&format!(r"\{{%(-?)\s*{end}\s*(-?)%\}}"))?;
        let rest = &self.src[self.pos..];
        let c = re
            .captures(rest)
            .ok_or_else(|| anyhow!("Liquid syntax error (line {}): missing {{% {end} %}}", self.line()))?;
        let m = c.get(0).unwrap();
        let mut text = &rest[..m.start()];
        if std::mem::take(&mut self.trim_next) {
            text = text.trim_start();
        }
        if !c[1].is_empty() {
            text = text.trim_end();
        }
        self.trim_next = !c[2].is_empty();
        self.pos += m.end();
        Ok(text)
    }

    fn block(&mut self, until: &[&str], open: &str) -> Result<(Vec<Node>, End<'a>)> {
        let mut nodes = vec![];
        let opened = self.line();
        loop {
            let line = self.line();
            let Some(token) = self.next()? else {
                if until.is_empty() {
                    return Ok((nodes, None));
                }
                bail!("Liquid syntax error (line {opened}): '{open}' tag was never closed");
            };
            match token {
                Token::Text("") => {}
                Token::Text(t) => nodes.push(Node::Text(t.to_string())),
                Token::Output("") => {}
                Token::Output(m) => nodes.push(Node::Output(filtered(m))),
                Token::Tag(name, args) => {
                    if until.contains(&name) {
                        return Ok((nodes, Some((name, args))));
                    }
                    let node = self.tag(name, args).map_err(|e| {
                        let e = e.to_string();
                        if e.contains("(line") { anyhow!(e) } else { anyhow!("{e} (line {line})") }
                    })?;
                    nodes.extend(node.map(|n| if is_quiet_block(&n) { Node::Quiet(Box::new(n)) } else { n }));
                }
            }
        }
    }

    fn tag(&mut self, name: &'a str, args: &'a str) -> Result<Option<Node>> {
        Ok(Some(match name {
            "assign" => {
                let (var, value) =
                    args.split_once('=').ok_or_else(|| anyhow!("Liquid syntax error: invalid assign '{args}'"))?;
                Node::Assign(var.trim().to_string(), filtered(value))
            }
            "capture" => {
                let var = args.trim_matches(['"', '\'']).to_string();
                Node::Capture(var, self.block(&["endcapture"], name)?.0)
            }
            "if" | "unless" => {
                let mut branches = vec![];
                let mut otherwise = vec![];
                let end = if name == "if" { "endif" } else { "endunless" };
                let mut cond = Some(condition(args));
                if name == "unless" {
                    // `unless` runs its body when the condition is false; model it as an empty first branch.
                    let (body, mut next) = self.block(&["elsif", "else", end], name)?;
                    let mut rest_branches = vec![];
                    let mut rest_else = vec![];
                    while let Some((tag, a)) = next {
                        if tag == end {
                            break;
                        }
                        let (b, n) = self.block(&["elsif", "else", end], name)?;
                        if tag == "elsif" {
                            rest_branches.push((condition(a), b));
                        } else {
                            rest_else = b;
                        }
                        next = n;
                    }
                    if !rest_branches.is_empty() {
                        rest_else = vec![Node::If(rest_branches, rest_else)];
                    }
                    return Ok(Some(Node::If(vec![(cond.take().unwrap(), rest_else)], body)));
                }
                loop {
                    let (body, next) = self.block(&["elsif", "else", end], name)?;
                    match cond.take() {
                        Some(c) => branches.push((c, body)),
                        None => otherwise = body,
                    }
                    match next {
                        Some(("elsif", a)) => cond = Some(condition(a)),
                        Some(("else", _)) => {}
                        _ => break,
                    }
                }
                Node::If(branches, otherwise)
            }
            "case" => {
                let subject = expr(args);
                let (_, mut next) = self.block(&["when", "else", "endcase"], name)?;
                let mut whens = vec![];
                let mut otherwise = vec![];
                while let Some((tag, a)) = next {
                    if tag == "endcase" {
                        break;
                    }
                    let (body, n) = self.block(&["when", "else", "endcase"], name)?;
                    if tag == "when" {
                        let values = split_outside_quotes(a, ',')
                            .into_iter()
                            .flat_map(|s| words(s).split(|w| w == "or").map(|w| w.join("")).collect::<Vec<_>>())
                            .map(|s| expr(&s))
                            .collect();
                        whens.push((values, body));
                    } else {
                        otherwise = body;
                    }
                    next = n;
                }
                Node::Case(subject, whens, otherwise)
            }
            "for" => {
                let mut l = loop_header(args)?;
                let (body, next) = self.block(&["else", "endfor"], name)?;
                l.body = body;
                if matches!(next, Some(("else", _))) {
                    l.otherwise = self.block(&["endfor"], name)?.0;
                }
                Node::For(Box::new(l))
            }
            "tablerow" => {
                let mut l = loop_header(args)?;
                l.body = self.block(&["endtablerow"], name)?.0;
                Node::TableRow(Box::new(l))
            }
            "cycle" => {
                static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^("[^"]*"|'[^']*'|[\w.-]+)\s*:\s*(.*)$"#).unwrap());
                let (group, list) = match NAMED.captures(args) {
                    Some(c) => (c[1].to_string(), c.get(2).unwrap().as_str()),
                    None => (args.to_string(), args),
                };
                Node::Cycle(group, split_outside_quotes(list, ',').into_iter().map(expr).collect())
            }
            "increment" => Node::Counter(args.to_string(), 1),
            "decrement" => Node::Counter(args.to_string(), -1),
            "ifchanged" => {
                self.counter += 1;
                let id = self.counter;
                Node::IfChanged(self.block(&["endifchanged"], name)?.0, id)
            }
            "comment" => {
                self.raw_until("endcomment")?;
                return Ok(None);
            }
            "raw" => Node::Text(self.raw_until("endraw")?.to_string()),
            "highlight" => {
                let (lang, options) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
                if lang.is_empty() {
                    bail!("Syntax Error in tag 'highlight': a language is required");
                }
                Node::Highlight {
                    lang: lang.to_lowercase(),
                    options: options.to_string(),
                    body: self.block(&["endhighlight"], name)?.0,
                }
            }
            "include" | "include_cached" | "include_relative" => include(args, name == "include_relative")?,
            "break" => Node::Break,
            "continue" => Node::Continue,
            n if HOST_TAGS.contains(&n) => Node::Tag(n.to_string(), args.to_string()),
            _ => bail!("Liquid syntax error: Unknown tag '{name}'"),
        }))
    }
}

fn include(args: &str, relative: bool) -> Result<Node> {
    static PARAM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"([\w-]+)\s*=\s*("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[\w.\[\]"'-]+)"#).unwrap()
    });
    // The name ends at the first whitespace outside `{{ }}`.
    let (mut depth, mut end) = (0, args.len());
    let bytes = args.as_bytes();
    for i in 0..bytes.len() {
        if args.is_char_boundary(i) && args[i..].starts_with("{{") {
            depth += 1;
        } else if args.is_char_boundary(i) && args[i..].starts_with("}}") {
            depth -= 1;
        } else if depth <= 0 && bytes[i].is_ascii_whitespace() {
            end = i;
            break;
        }
    }
    let (mut name, params) = args.split_at(end);
    let mut parts = vec![];
    name = name.trim_matches(['"', '\'']);
    while let Some(i) = name.find("{{") {
        let close = name[i..].find("}}").ok_or_else(|| anyhow!("Invalid syntax for include tag: {args}"))? + i;
        if i > 0 {
            parts.push(NamePart::Text(name[..i].to_string()));
        }
        parts.push(NamePart::Expr(filtered(&name[i + 2..close])));
        name = &name[close + 2..];
    }
    if !name.is_empty() {
        parts.push(NamePart::Text(name.to_string()));
    }
    if parts.is_empty() {
        bail!("Invalid syntax for include tag: a file name is required");
    }
    let params = (!params.trim().is_empty()).then(|| {
        PARAM
            .captures_iter(params)
            .map(|c| {
                let raw = &c[2];
                let value = match raw.as_bytes()[0] {
                    q @ (b'"' | b'\'') => {
                        let q = (q as char).to_string();
                        Expr::Lit(raw[1..raw.len() - 1].replace(&format!("\\{q}"), &q).into())
                    }
                    _ => expr(raw),
                };
                (c[1].to_string(), value)
            })
            .collect()
    });
    Ok(Node::Include { name: parts, params, relative })
}

fn loop_header(args: &str) -> Result<Loop> {
    static HEAD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^([\w-]+)\s+in\s+(\([^)]*\)|(?:"[^"]*"|'[^']*'|[^\s"'])+)\s*(.*)$"#).unwrap());
    static ATTR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\w+)\s*:\s*([^\s,]+)").unwrap());
    let args = args.replace('\n', " ");
    let c = HEAD.captures(&args).ok_or_else(|| anyhow!("Liquid syntax error: invalid for loop '{args}'"))?;
    let rest = &c[3];
    let mut l = Loop {
        var: c[1].to_string(),
        coll: expr(&c[2]),
        name: format!("{}-{}", &c[1], &c[2]),
        limit: None,
        offset: None,
        cols: None,
        resume: false,
        reversed: words(rest).iter().any(|w| w == "reversed"),
        body: vec![],
        otherwise: vec![],
    };
    for a in ATTR.captures_iter(rest) {
        match &a[1] {
            "limit" => l.limit = Some(expr(&a[2])),
            "offset" if &a[2] == "continue" => l.resume = true,
            "offset" => l.offset = Some(expr(&a[2])),
            "cols" => l.cols = Some(expr(&a[2])),
            _ => {}
        }
    }
    Ok(l)
}

/// Split on `sep`, ignoring separators inside quotes.
fn split_outside_quotes(s: &str, sep: char) -> Vec<&str> {
    let (mut out, mut quote, mut start) = (vec![], None, 0);
    for (i, c) in s.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == sep => {
                out.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            None => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// Tokens of a condition: quoted strings, comparison operators and words.
fn words(s: &str) -> Vec<String> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"==|!=|<>|<=|>=|<|>|\([^)]*\)|(?:[^\s"'<>=!()\[]|\[[^\]]*\]|"[^"]*"|'[^']*')+|[=!()\["']"#).unwrap()
    });
    WORD.find_iter(s).map(|m| m.as_str().to_string()).collect()
}

pub fn filtered(s: &str) -> Filtered {
    let mut parts = split_outside_quotes(s, '|').into_iter();
    let expr_ = expr(parts.next().unwrap_or(""));
    let filters = parts
        .filter_map(|f| {
            let f = f.trim();
            let (name, args) = f.split_once(':').unwrap_or((f, ""));
            // Tolerate `| name arg` and trailing junk after the filter name.
            let name = name.split_whitespace().next()?.to_string();
            let mut call = FilterCall { name, args: vec![], kwargs: vec![] };
            for a in split_outside_quotes(args, ',') {
                let a = a.trim();
                static KW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Za-z_][\w-]*)\s*:\s*(.+)$").unwrap());
                if let Some(c) = KW.captures(a) {
                    call.kwargs.push((c[1].to_string(), expr(&c[2])));
                } else if !a.is_empty() {
                    call.args.push(expr(a));
                }
            }
            Some(call)
        })
        .collect();
    Filtered { expr: expr_, filters }
}

pub fn condition(s: &str) -> Cond {
    let tokens = words(s);
    // `and`/`or` have no precedence and associate to the right.
    if let Some(i) = tokens.iter().position(|t| t == "and" || t == "or") {
        let left = Box::new(comparison(&tokens[..i]));
        let right = Box::new(condition(&tokens[i + 1..].join(" ")));
        return if tokens[i] == "and" { Cond::And(left, right) } else { Cond::Or(left, right) };
    }
    comparison(&tokens)
}

fn comparison(tokens: &[String]) -> Cond {
    let op = |t: &str| {
        Some(match t {
            "==" => Op::Eq,
            "!=" | "<>" => Op::Ne,
            "<" => Op::Lt,
            ">" => Op::Gt,
            "<=" => Op::Le,
            ">=" => Op::Ge,
            "contains" => Op::Contains,
            _ => return None,
        })
    };
    match tokens {
        [a, o, b, ..] if op(o).is_some() => Cond::Cmp(expr(a), op(o).unwrap(), expr(b)),
        [a, ..] => Cond::Truthy(expr(a)),
        [] => Cond::Truthy(Expr::Lit(Value::Nil)),
    }
}

pub fn expr(s: &str) -> Expr {
    let s = s.trim();
    static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-?\d+(\.\d+)?$").unwrap());
    match s {
        "" | "nil" | "null" => return Expr::Lit(Value::Nil),
        "true" => return Expr::Lit(true.into()),
        "false" => return Expr::Lit(false.into()),
        "empty" => return Expr::Empty,
        "blank" => return Expr::Blank,
        _ => {}
    }
    let q = s.as_bytes()[0];
    if q == b'"' || q == b'\'' {
        let end = s[1..].find(q as char).map(|i| i + 1).unwrap_or(s.len());
        return Expr::Lit(s[1..end].into());
    }
    if let Some(c) = NUM.captures(s) {
        return Expr::Lit(match c.get(1) {
            Some(_) => Value::Float(s.parse().unwrap_or(0.0)),
            None => s.parse().map(Value::Int).unwrap_or_default(),
        });
    }
    if let Some((a, b)) = s.strip_prefix('(').and_then(|r| r.split_once("..")) {
        return Expr::Range(Box::new(expr(a)), Box::new(expr(b.trim_end_matches(')'))));
    }
    path(s)
}

fn path(s: &str) -> Expr {
    let ident = |s: &str| s.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '?'))).unwrap_or(s.len());
    let mut parts = vec![];
    let mut rest = s;
    let mut root = None;
    loop {
        rest = rest.trim_start_matches('.');
        if let Some(r) = rest.strip_prefix('[') {
            let (mut depth, mut end) = (1, r.len());
            for (i, c) in r.char_indices() {
                depth += match c {
                    '[' => 1,
                    ']' => -1,
                    _ => 0,
                };
                if depth == 0 {
                    end = i;
                    break;
                }
            }
            let inner = expr(&r[..end]);
            if root.is_none() {
                root = Some(match inner {
                    Expr::Lit(v) => Expr::Var(v.to_s()),
                    e => e,
                });
            } else {
                parts.push(inner);
            }
            rest = r.get(end + 1..).unwrap_or("");
            continue;
        }
        let n = ident(rest);
        if n == 0 {
            break;
        }
        let name = &rest[..n];
        if root.is_none() {
            root = Some(Expr::Var(name.to_string()));
        } else {
            parts.push(match name.parse::<i64>() {
                Ok(i) => Expr::Lit(Value::Int(i)),
                _ => Expr::Lit(name.into()),
            });
        }
        rest = &rest[n..];
    }
    match root {
        None => Expr::Lit(Value::Nil),
        Some(r) if parts.is_empty() => r,
        Some(r) => Expr::Path(Box::new(r), parts),
    }
}
