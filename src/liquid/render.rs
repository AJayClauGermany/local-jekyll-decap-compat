use super::parse::*;
use crate::value::{pair, Map, Value};
use anyhow::{anyhow, bail, Result};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

/// What templates need from the site being built.
pub trait Host: Sync {
    fn include(&self, name: &str) -> Result<Arc<Template>>;
    fn include_relative(&self, page_path: &str, name: &str) -> Result<Arc<Template>>;
    fn markdown(&self, text: &str) -> String;
    fn sass(&self, text: &str, indented: bool) -> Result<String>;
    fn highlight(&self, code: &str, lang: &str, options: &str) -> String;
    /// Render a body-less tag such as `{% seo %}`.
    fn tag(&self, name: &str, args: &str, ctx: &mut Ctx) -> Result<String>;
    fn now(&self) -> Value;
}

enum Flow {
    Next,
    Break,
    Continue,
}

pub struct Ctx<'h> {
    pub host: &'h dyn Host,
    /// `site`, `page`, `layout`, `content`, `paginator`…
    pub globals: Map,
    assigns: HashMap<String, Value>,
    scopes: Vec<(String, Value)>,
    counters: HashMap<String, i64>,
    cycles: HashMap<String, usize>,
    offsets: HashMap<String, usize>,
    changed: HashMap<usize, String>,
    depth: usize,
}

impl<'h> Ctx<'h> {
    pub fn new(host: &'h dyn Host, globals: Map) -> Self {
        Ctx {
            host,
            globals,
            assigns: HashMap::new(),
            scopes: vec![],
            counters: HashMap::new(),
            cycles: HashMap::new(),
            offsets: HashMap::new(),
            changed: HashMap::new(),
            depth: 0,
        }
    }

    pub fn render(&mut self, template: &Template) -> Result<String> {
        let mut out = String::new();
        self.nodes(&template.nodes, &mut out)?;
        Ok(out)
    }

    /// Render with `name` bound, for `where_exp` style filters.
    pub fn with_var<T>(&mut self, name: &str, value: Value, f: impl FnOnce(&mut Self) -> T) -> T {
        self.scopes.push((name.to_string(), value));
        let r = f(self);
        self.scopes.pop();
        r
    }

    pub fn lookup(&self, name: &str) -> Value {
        if let Some((_, v)) = self.scopes.iter().rev().find(|(n, _)| n == name) {
            return v.clone();
        }
        self.assigns.get(name).or_else(|| self.globals.get(name)).cloned().unwrap_or_else(|| {
            self.counters.get(name).map(|i| Value::Int(*i)).unwrap_or_default()
        })
    }

    pub fn eval(&self, e: &Expr) -> Value {
        match e {
            Expr::Lit(v) => v.clone(),
            Expr::Empty | Expr::Blank => "".into(),
            Expr::Var(name) => self.lookup(name),
            Expr::Path(root, parts) => {
                let mut v = self.eval(root);
                for p in parts {
                    if v.is_nil() {
                        break;
                    }
                    v = v.index(&self.eval(p));
                }
                v
            }
            Expr::Range(a, b) => {
                let n = |e| super::filters::to_int(&self.eval(e));
                let (a, b) = (n(a), n(b));
                // Guard against runaway ranges such as (1..99999999999).
                (a..=b.min(a.saturating_add(1_000_000))).map(Value::Int).collect::<Vec<_>>().into()
            }
        }
    }

    pub fn eval_filtered(&mut self, f: &Filtered) -> Result<Value> {
        let mut v = self.eval(&f.expr);
        for call in &f.filters {
            let args: Vec<Value> = call.args.iter().map(|a| self.eval(a)).collect();
            let kwargs: Vec<(String, Value)> = call.kwargs.iter().map(|(k, a)| (k.clone(), self.eval(a))).collect();
            v = super::filters::apply(&call.name, v, &args, &kwargs, self)?;
        }
        Ok(v)
    }

    pub fn test(&self, c: &Cond) -> bool {
        match c {
            Cond::Truthy(e) => self.eval(e).truthy(),
            Cond::And(a, b) => self.test(a) && self.test(b),
            Cond::Or(a, b) => self.test(a) || self.test(b),
            Cond::Cmp(a, op, b) => {
                let equal = || match (a, b) {
                    (Expr::Empty, o) | (o, Expr::Empty) => self.eval(o).is_empty(),
                    (Expr::Blank, o) | (o, Expr::Blank) => self.eval(o).is_blank(),
                    _ => self.eval(a) == self.eval(b),
                };
                match op {
                    Op::Eq => equal(),
                    Op::Ne => !equal(),
                    Op::Contains => match (self.eval(a), self.eval(b)) {
                        (_, Value::Nil) => false,
                        (Value::Str(s), n) => s.contains(&n.to_s()),
                        (Value::Array(l), n) => l.iter().any(|v| *v == n),
                        (Value::Object(o), n) => o.contains_key(&n.to_s()),
                        _ => false,
                    },
                    _ => match (self.eval(a).compare(&self.eval(b)), op) {
                        (Some(o), Op::Lt) => o == Ordering::Less,
                        (Some(o), Op::Gt) => o == Ordering::Greater,
                        (Some(o), Op::Le) => o != Ordering::Greater,
                        (Some(o), Op::Ge) => o != Ordering::Less,
                        _ => false,
                    },
                }
            }
        }
    }

    fn capture(&mut self, nodes: &[Node]) -> Result<(String, Flow)> {
        let mut s = String::new();
        let flow = self.nodes(nodes, &mut s)?;
        Ok((s, flow))
    }

    fn nodes(&mut self, nodes: &[Node], out: &mut String) -> Result<Flow> {
        for node in nodes {
            match self.node(node, out)? {
                Flow::Next => {}
                flow => return Ok(flow),
            }
        }
        Ok(Flow::Next)
    }

    fn node(&mut self, node: &Node, out: &mut String) -> Result<Flow> {
        match node {
            Node::Text(t) => out.push_str(t),
            Node::Output(f) => match self.eval_filtered(f)? {
                Value::Str(s) => out.push_str(&s),
                v => out.push_str(&v.to_s()),
            },
            Node::Assign(name, f) => {
                let v = self.eval_filtered(f)?;
                self.assigns.insert(name.clone(), v);
            }
            Node::Capture(name, body) => {
                let (s, flow) = self.capture(body)?;
                self.assigns.insert(name.clone(), s.into());
                return Ok(flow);
            }
            Node::If(branches, otherwise) => {
                for (cond, body) in branches {
                    if self.test(cond) {
                        return self.nodes(body, out);
                    }
                }
                return self.nodes(otherwise, out);
            }
            Node::Case(subject, whens, otherwise) => {
                let v = self.eval(subject);
                let mut matched = false;
                for (values, body) in whens {
                    let hit = values.iter().any(|e| match e {
                        Expr::Empty => v.is_empty(),
                        Expr::Blank => v.is_blank(),
                        e => self.eval(e) == v,
                    });
                    if hit {
                        matched = true;
                        match self.nodes(body, out)? {
                            Flow::Next => {}
                            flow => return Ok(flow),
                        }
                    }
                }
                if !matched {
                    return self.nodes(otherwise, out);
                }
            }
            Node::Quiet(n) => return self.node(n, &mut String::new()),
            Node::For(l) => return self.for_loop(l, out),
            Node::TableRow(l) => self.table_row(l, out)?,
            Node::Cycle(group, values) => {
                let i = self.cycles.entry(group.clone()).or_insert(0);
                let current = *i;
                *i = (current + 1) % values.len().max(1);
                if let Some(e) = values.get(current) {
                    out.push_str(&self.eval(e).to_s());
                }
            }
            Node::Counter(name, step) => {
                let i = self.counters.entry(name.clone()).or_insert(0);
                if *step > 0 {
                    out.push_str(&i.to_string());
                    *i += 1;
                } else {
                    *i -= 1;
                    out.push_str(&i.to_string());
                }
            }
            Node::IfChanged(body, id) => {
                let (s, flow) = self.capture(body)?;
                if self.changed.get(id) != Some(&s) {
                    out.push_str(&s);
                    self.changed.insert(*id, s);
                }
                return Ok(flow);
            }
            Node::Include { name, params, relative } => self.include(name, params, *relative, out)?,
            Node::Highlight { lang, options, body } => {
                let (code, _) = self.capture(body)?;
                out.push_str(&self.host.highlight(&code, lang, options));
            }
            Node::Break => return Ok(Flow::Break),
            Node::Continue => return Ok(Flow::Continue),
            Node::Tag(name, args) => {
                let host = self.host;
                out.push_str(&host.tag(name, args, self)?);
            }
        }
        Ok(Flow::Next)
    }

    fn include(
        &mut self,
        parts: &[NamePart],
        params: &Option<Vec<(String, Expr)>>,
        relative: bool,
        out: &mut String,
    ) -> Result<()> {
        let mut name = String::new();
        for p in parts {
            match p {
                NamePart::Text(t) => name.push_str(t),
                NamePart::Expr(f) => name.push_str(&self.eval_filtered(f)?.to_s()),
            }
        }
        if self.depth > 90 {
            bail!("Nesting too deep: '{name}' probably includes itself");
        }
        let template = if relative {
            let path = self.lookup("page").get("path").to_s();
            self.host.include_relative(&path, &name)?
        } else {
            self.host.include(&name)?
        };
        let params = params.as_ref().map(|list| {
            // A bare name may also be a variable holding a map of parameters.
            Value::from(list.iter().map(|(k, e)| (k.clone(), self.eval(e))).collect::<Map>())
        });
        self.depth += 1;
        let scoped = params.is_some();
        if let Some(p) = params {
            self.scopes.push(("include".into(), p));
        }
        let result = self.nodes(&template.nodes, out);
        if scoped {
            self.scopes.pop();
        }
        self.depth -= 1;
        result.map(|_| ()).map_err(|e| {
            let msg = e.to_string();
            if msg.contains(" in _includes/") { anyhow!(msg) } else { anyhow!("{msg} in _includes/{name}") }
        })
    }

    fn items(&mut self, l: &Loop) -> Vec<Value> {
        let all = match self.eval(&l.coll) {
            Value::Array(a) => a.to_vec(),
            Value::Object(o) => o.iter().map(|(k, v)| pair(k, v)).collect(),
            Value::Str(s) if !s.is_empty() => vec![Value::Str(s)],
            _ => vec![],
        };
        let int = |e: &Option<Expr>| e.as_ref().map(|e| super::filters::to_int(&self.eval(e)).max(0) as usize);
        let offset =
            if l.resume { self.offsets.get(&l.name).copied().unwrap_or(0) } else { int(&l.offset).unwrap_or(0) };
        let limit = int(&l.limit).unwrap_or(usize::MAX);
        let mut items: Vec<Value> = all.into_iter().skip(offset).take(limit).collect();
        self.offsets.insert(l.name.clone(), offset + items.len());
        if l.reversed {
            items.reverse();
        }
        items
    }

    fn for_loop(&mut self, l: &Loop, out: &mut String) -> Result<Flow> {
        let items = self.items(l);
        if items.is_empty() {
            return self.nodes(&l.otherwise, out);
        }
        let len = items.len();
        let parent = self.scopes.iter().rev().find(|(n, _)| n == "forloop").map(|(_, v)| v.clone());
        for (i, item) in items.into_iter().enumerate() {
            let mut f = Map::new();
            f.insert("name".into(), l.name.as_str().into());
            f.insert("length".into(), len.into());
            f.insert("index".into(), (i + 1).into());
            f.insert("index0".into(), i.into());
            f.insert("rindex".into(), (len - i).into());
            f.insert("rindex0".into(), (len - i - 1).into());
            f.insert("first".into(), (i == 0).into());
            f.insert("last".into(), (i + 1 == len).into());
            f.insert("parentloop".into(), parent.clone().into());
            self.scopes.push(("forloop".into(), f.into()));
            self.scopes.push((l.var.clone(), item));
            let flow = self.nodes(&l.body, out);
            self.scopes.truncate(self.scopes.len() - 2);
            if let Flow::Break = flow? {
                break;
            }
        }
        Ok(Flow::Next)
    }

    fn table_row(&mut self, l: &Loop, out: &mut String) -> Result<()> {
        let items = self.items(l);
        let cols = l.cols.as_ref().map(|e| super::filters::to_int(&self.eval(e)).max(1) as usize);
        let cols = cols.unwrap_or(items.len().max(1));
        out.push_str("<tr class=\"row1\">\n");
        let len = items.len();
        for (i, item) in items.into_iter().enumerate() {
            let col = i % cols;
            out.push_str(&format!("<td class=\"col{}\">", col + 1));
            self.scopes.push((l.var.clone(), item));
            let r = self.nodes(&l.body, out);
            self.scopes.pop();
            r?;
            out.push_str("</td>");
            if col + 1 == cols && i + 1 != len {
                out.push_str(&format!("</tr>\n<tr class=\"row{}\">", i / cols + 2));
            }
        }
        out.push_str("</tr>\n");
        Ok(())
    }
}
