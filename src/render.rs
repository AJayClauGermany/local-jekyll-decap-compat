//! Turns a [`Site`] into output files.

use crate::engine::Renderer;
use crate::liquid::{self, Ctx, Host, Template};
use crate::plugins;
use crate::site::{basename, destination, dir_of, stem, Item, Site};
use crate::value::{deep_merge, Map, Value};
use anyhow::{anyhow, Result};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const JEKYLL_VERSION: &str = "3.10.0";

#[derive(Clone, Debug)]
pub enum Content {
    Bytes(Arc<[u8]>),
    Disk(PathBuf),
}

#[derive(Default)]
pub struct Output {
    /// Destination path, relative to the output directory.
    pub files: BTreeMap<String, Content>,
    /// Real Jekyll would refuse to build because of these.
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

struct Shared<'s> {
    site: &'s Site,
    renderer: &'s Renderer,
    includes: Mutex<HashMap<String, Arc<Template>>>,
    /// `post_url` and `link` targets.
    links: HashMap<String, String>,
}

/// One rendering job. Markdown that is not rendered yet is noted down, so the
/// engine can do all of it in one go before the job is tried again.
struct Job<'s> {
    shared: &'s Shared<'s>,
    missing: Mutex<Vec<String>>,
}

impl Host for Job<'_> {
    fn include(&self, name: &str) -> Result<Arc<Template>> {
        let site = self.shared.site;
        let dir = site.config.str("includes_dir");
        let name = plugins::join("", name.trim());
        self.template(&format!("{dir}/{name}"), || read(site.find(&dir, &name), &name))
    }

    fn include_relative(&self, page_path: &str, name: &str) -> Result<Arc<Template>> {
        let rel = plugins::join(dir_of(page_path), name.trim());
        let path = self.shared.site.source.join(&rel);
        self.template(&rel, || read(path.is_file().then_some(path), name))
    }

    fn markdown(&self, text: &str) -> String {
        self.shared.renderer.get(text).unwrap_or_else(|| {
            self.missing.lock().unwrap().push(text.to_string());
            String::new()
        })
    }

    fn sass(&self, text: &str, indented: bool) -> Result<String> {
        let site = self.shared.site;
        let config = site.config.get("sass");
        let own = config.get("sass_dir").as_str().unwrap_or("_sass").trim_start_matches('/').to_string();
        let mut paths = vec![site.source.join(own)];
        paths.extend(site.theme.iter().map(|t| t.join("_sass")));
        if !site.config.github_pages {
            paths.extend(config.get("load_paths").to_list().iter().map(|p| site.source.join(p.to_s())));
        }
        let style = if config.get("style").to_s() == "compressed" { grass::OutputStyle::Compressed } else { grass::OutputStyle::Expanded };
        let syntax = if indented { grass::InputSyntax::Sass } else { grass::InputSyntax::Scss };
        crate::sass::compile(text, grass::Options::default().style(style).input_syntax(syntax).load_paths(&paths))
    }

    fn highlight(&self, code: &str, lang: &str, options: &str) -> String {
        crate::highlight::figure(code, lang, options)
    }

    fn tag(&self, name: &str, args: &str, ctx: &mut Ctx) -> Result<String> {
        if name != "link" && name != "post_url" {
            return plugins::tag(name, args, ctx);
        }
        let target = plugins::render_args(args, ctx)?;
        let target = target.trim().trim_matches(['"', '\'']).trim_start_matches('/');
        let url = if name == "link" {
            self.shared.links.get(target)
        } else {
            // "2020-01-01-name" or "sub/dir/2020-01-01-name"
            let (dir, file) = target.rsplit_once('/').map_or(("", target), |(d, f)| (d, f));
            let posts = self.shared.site.docs.get("posts");
            let found = posts.into_iter().flatten().find(|p| {
                let post_dir = p.rel.replace("_posts/", "/").replace("//", "/");
                stem(&p.rel) == file && (dir.is_empty() || dir_of(&post_dir).trim_matches('/').ends_with(dir))
            });
            return match found {
                Some(p) => Ok(self.page_url(&p.url)),
                None => Err(anyhow!("Could not find the post '{target}' used in a post_url tag")),
            };
        };
        url.map(|u| self.page_url(u)).ok_or_else(|| anyhow!("Could not find '{target}' used in a link tag"))
    }

    fn now(&self) -> Value {
        Value::Time(self.shared.site.now)
    }
}

fn read(path: Option<PathBuf>, name: &str) -> Result<String> {
    let path = path.ok_or_else(|| anyhow!("Could not find the include '{name}'"))?;
    Ok(crate::read_text(&path)?)
}

impl Job<'_> {
    fn template(&self, key: &str, text: impl FnOnce() -> Result<String>) -> Result<Arc<Template>> {
        if let Some(t) = self.shared.includes.lock().unwrap().get(key) {
            return Ok(t.clone());
        }
        let template = Arc::new(liquid::parse(text()?.trim_start_matches('\u{feff}')).map_err(|e| anyhow!("{e} in {key}"))?);
        self.shared.includes.lock().unwrap().insert(key.into(), template.clone());
        Ok(template)
    }

    /// Jekyll 4 adds `baseurl` in link tags; Jekyll 3 leaves that to authors.
    fn page_url(&self, url: &str) -> String {
        let site = self.shared.site;
        if site.config.github_pages { url.into() } else { liquid::relative_url(&Value::from(site.config.map.clone()), url) }
    }
}

/// Where rendering an item stops.
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Excerpt,
    Content,
    Layout,
}

/// Results so far, indexed like `Site::docs` (flattened) and `Site::pages`.
struct Rendered {
    excerpts: Vec<Option<String>>,
    docs: Vec<Option<String>>,
    pages: Vec<Option<String>>,
}

struct Builder<'s> {
    shared: &'s Shared<'s>,
    docs: Vec<&'s Item>,
    /// Flat index of the first document of each collection.
    offsets: HashMap<&'s str, usize>,
    config: Value,
    github: Value,
    data: Value,
    statics: Value,
}

/// Everything templates can see, for one stage of the build.
struct Payload {
    site: Map,
    docs: Vec<Value>,
    pages: Vec<Value>,
    /// Newest first.
    posts: Vec<Value>,
}

pub fn build(site: &Site, renderer: &Renderer) -> Result<Output> {
    let mut links = HashMap::new();
    for (rel, url) in site.all_urls() {
        links.entry(rel.to_string()).or_insert_with(|| url.to_string());
    }
    let shared = Shared { site, renderer, includes: Default::default(), links };
    let mut offsets = HashMap::new();
    let mut docs = vec![];
    for (label, list) in &site.docs {
        offsets.insert(label.as_str(), docs.len());
        docs.extend(list.iter());
    }
    let builder = Builder {
        shared: &shared,
        offsets,
        config: site.config.map.clone().into(),
        github: plugins::github(site),
        data: site.data.clone().into(),
        statics: site.statics.iter().map(|s| s.to_value()).collect::<Vec<_>>().into(),
        docs,
    };
    builder.run()
}

impl<'s> Builder<'s> {
    fn run(&self) -> Result<Output> {
        let site = self.shared.site;
        let mut out = Output { warnings: site.problems.clone(), errors: site.errors.clone(), ..Default::default() };
        let mut done =
            Rendered { excerpts: vec![None; self.docs.len()], docs: vec![None; self.docs.len()], pages: vec![None; site.pages.len()] };

        let docs: Vec<(usize, bool)> = (0..self.docs.len()).map(|i| (i, true)).collect();
        let with_excerpt: Vec<_> = docs.iter().copied().filter(|(i, _)| self.excerpt_source(self.docs[*i]).is_some()).collect();
        let payload = self.payload(&done);
        for ((i, _), html) in self.batch(&with_excerpt, Stage::Excerpt, &payload, &mut out)? {
            done.excerpts[i] = Some(html);
        }
        for ((i, _), html) in self.batch(&docs, Stage::Content, &self.payload(&done), &mut out)? {
            done.docs[i] = Some(html);
        }
        // Search indexes and the like read the rendered content of other
        // pages, so those go last.
        let late = |p: &Item| {
            (p.content.contains("site.pages") || p.content.contains("site.html_pages")) && p.content.contains("content")
        };
        let (last, first): (Vec<usize>, Vec<usize>) = (0..site.pages.len()).partition(|i| late(&site.pages[*i]));
        let first: Vec<_> = first.into_iter().map(|i| (i, false)).collect();
        for ((i, _), html) in self.batch(&first, Stage::Content, &self.payload(&done), &mut out)? {
            done.pages[i] = Some(html);
        }
        for i in last {
            // Jekyll renders in order, so pages further down still hold their source.
            let after = done.pages.split_off(i);
            done.pages.resize(site.pages.len(), None);
            let mut html = self.batch(&[(i, false)], Stage::Content, &self.payload(&done), &mut out)?;
            done.pages.truncate(i);
            done.pages.extend(after);
            done.pages[i] = html.pop().map(|h| h.1);
        }

        let payload = self.payload(&done);
        let all: Vec<(usize, bool)> = docs
            .into_iter()
            .filter(|(i, _)| self.docs[*i].write && done.docs[*i].is_some())
            .chain((0..site.pages.len()).filter(|i| done.pages[*i].is_some()).map(|i| (i, false)))
            .collect();
        let content = |id: &(usize, bool)| if id.1 { done.docs[id.0].as_ref() } else { done.pages[id.0].as_ref() };
        let (laid_out, plain): (Vec<_>, Vec<_>) = all.into_iter().partition(|id| self.layout_of(self.item(*id)).is_some());
        let mut finished: Vec<((usize, bool), String)> = plain.into_iter().map(|id| (id, content(&id).unwrap().clone())).collect();
        finished.extend(self.batch(&laid_out, Stage::Layout, &payload, &mut out)?);

        for s in &site.statics {
            out.files.insert(s.dest.clone(), Content::Disk(s.path.clone()));
        }
        finished.sort_by_key(|(id, _)| (!id.1, id.0));
        let written: Vec<_> = finished
            .into_par_iter()
            .map(|(id, html)| {
                let item = self.item(id);
                let html = if item.output_ext == ".html" { plugins::post_render(site, item, html) } else { html };
                (destination(&item.url, &item.output_ext), html)
            })
            .collect();
        for (dest, html) in written {
            // Never let a permalink escape the output directory.
            out.files.insert(plugins::join("", &dest), Content::Bytes(html.into_bytes().into()));
        }
        let missing: Vec<String> = site
            .pages
            .iter()
            .chain(self.docs.iter().copied().filter(|d| d.write))
            .filter_map(|i| {
                let l = i.data.get("layout").filter(|l| l.truthy()).map(Value::to_s)?;
                (l != "none" && !site.layouts.contains_key(&l)).then(|| format!("{}: the layout '{l}' does not exist", i.rel))
            })
            .collect();
        out.warnings.extend(missing);
        Ok(out)
    }

    fn item(&self, (i, doc): (usize, bool)) -> &'s Item {
        if doc { self.docs[i] } else { &self.shared.site.pages[i] }
    }

    /// Render many items, letting the engine catch up between attempts.
    #[allow(clippy::type_complexity)]
    fn batch(&self, ids: &[(usize, bool)], stage: Stage, payload: &Payload, out: &mut Output) -> Result<Vec<((usize, bool), String)>> {
        let mut todo: Vec<(usize, bool)> = ids.to_vec();
        let mut done = vec![];
        for round in 0.. {
            let results: Vec<_> = todo
                .par_iter()
                .map(|id| {
                    let job = Job { shared: self.shared, missing: Default::default() };
                    let html = self.render(*id, stage, payload, &job);
                    (*id, html, job.missing.into_inner().unwrap())
                })
                .collect();
            let mut texts = vec![];
            todo.clear();
            for (id, html, missing) in results {
                if !missing.is_empty() && round < 12 {
                    texts.extend(missing);
                    todo.push(id);
                    continue;
                }
                match html {
                    Ok(html) => done.push((id, html)),
                    Err(e) => {
                        let message = format!("{}: {e:#}", self.item(id).rel);
                        done.push((id, error_page(&message)));
                        if !out.errors.contains(&message) {
                            out.errors.push(message);
                        }
                    }
                }
            }
            if todo.is_empty() {
                break;
            }
            self.shared.renderer.fill(texts)?;
        }
        Ok(done)
    }

    fn render(&self, id: (usize, bool), stage: Stage, payload: &Payload, job: &Job) -> Result<String> {
        let item = self.item(id);
        let mut page = if id.1 { payload.docs[id.0].clone() } else { payload.pages[id.0].clone() };
        let mut site = payload.site.clone();
        if item.collection.as_deref() == Some("posts") {
            let others = payload.posts.iter().take(11).filter(|p| *p.get("url") != *page.get("url")).take(10).cloned().collect::<Vec<_>>();
            site.insert("related_posts".into(), others.into());
        }
        let mut paginator = Value::Nil;
        if let Some(pager) = item.paginator.as_object() {
            let mut pager = pager.clone();
            let base = self.offsets.get("posts").copied().unwrap_or(0);
            let posts: Vec<Value> =
                pager["posts"].to_list().iter().map(|i| payload.docs[base + i.number().unwrap_or(0.0) as usize].clone()).collect();
            pager.insert("posts".into(), posts.into());
            paginator = pager.into();
        }
        let version = if self.shared.site.config.github_pages { JEKYLL_VERSION } else { "4.4.1" };
        let environment = if self.shared.site.production { "production" } else { "development" };
        let jekyll = Map::from_iter([("version".into(), version.into()), ("environment".into(), environment.into())]);
        let layout = self.layout_of(item);
        let mut globals = Map::from_iter([
            ("site".to_string(), site.into()),
            ("jekyll".to_string(), jekyll.into()),
            ("paginator".to_string(), paginator),
        ]);
        let mut layout_data = layout.and_then(|l| self.shared.site.layouts.get(l)).map(|l| l.data.clone()).unwrap_or_default();

        if stage != Stage::Layout {
            let excerpt;
            let source = if stage == Stage::Excerpt {
                excerpt = self.excerpt_source(item).unwrap_or_default();
                &excerpt
            } else {
                &item.content
            };
            globals.insert("layout".into(), layout_data.into());
            if stage == Stage::Excerpt {
                // As in Jekyll, where an excerpt is a document of its own.
                let mut excerpt_page = page.as_object().cloned().unwrap_or_default();
                excerpt_page.insert("path".into(), format!("{}/#excerpt", item.rel).into());
                page = excerpt_page.into();
            }
            globals.insert("page".into(), page);
            return self.convert(item, source, globals, job);
        }

        let mut html = page.get("content").to_s();
        if !id.1 {
            // Layouts see a page's source as `page.content`, but a post's HTML.
            let mut raw = page.as_object().cloned().unwrap_or_default();
            raw.insert("content".into(), item.content.as_str().into());
            page = raw.into();
        }
        let mut name = layout.map(String::from);
        let mut seen: Vec<String> = vec![];
        while let Some(current) = name.take() {
            let Some(layout) = self.shared.site.layouts.get(&current) else { break };
            if seen.contains(&current) {
                break;
            }
            layout_data = deep_merge(&layout.data, &layout_data);
            let mut globals = globals.clone();
            globals.insert("layout".into(), layout_data.clone().into());
            globals.insert("content".into(), html.into());
            globals.insert("page".into(), page.clone());
            let template = job.template(&layout.path, || Ok(layout.content.clone()))?;
            html = Ctx::new(job, globals).render(&template).map_err(|e| anyhow!("{e} in {}", layout.path))?;
            name = layout.data.get("layout").filter(|l| l.truthy()).map(Value::to_s);
            seen.push(current);
        }
        Ok(html)
    }

    /// Liquid, then whatever the file extension asks for.
    fn convert(&self, item: &Item, source: &str, globals: Map, job: &Job) -> Result<String> {
        let site = self.shared.site;
        let yaml_file = matches!(item.ext.as_str(), ".yml" | ".yaml");
        let opted_out = !site.config.github_pages && matches!(item.data.get("render_with_liquid"), Some(Value::Bool(false)));
        let text = if yaml_file || opted_out || !(source.contains("{%") || source.contains("{{")) {
            source.to_string()
        } else {
            Ctx::new(job, globals).render(&liquid::parse(source)?)?
        };
        match item.ext.as_str() {
            ".scss" | ".sass" => {
                // Partials of a theme are compiled through the file that imports them.
                job.sass(&text, item.ext == ".sass")
            }
            e if site.is_markdown(e) => Ok(job.markdown(&text)),
            _ => Ok(text),
        }
    }

    fn layout_of(&self, item: &'s Item) -> Option<&'s str> {
        if matches!(item.ext.as_str(), ".scss" | ".sass" | ".coffee" | ".yml" | ".yaml") {
            return None;
        }
        let name = item.data.get("layout").filter(|l| l.truthy())?.as_str()?;
        self.shared.site.layouts.get_key_value(name).map(|(k, _)| k.as_str())
    }

    /// The opening paragraph, unless the front matter has its own excerpt.
    fn excerpt_source(&self, item: &Item) -> Option<String> {
        if item.data.get("excerpt").is_some_and(|e| !e.is_nil()) {
            return None;
        }
        let separator = item.data.get("excerpt_separator").unwrap_or(self.shared.site.config.get("excerpt_separator")).to_s();
        if separator.is_empty() {
            return None;
        }
        let Some((head, tail)) = item.content.split_once(&separator) else { return Some(item.content.clone()) };
        let mut text = close_blocks(head);
        let refs: Vec<&str> = tail
            .lines()
            .filter(|l| l.trim_start().starts_with('[') && l.len() - l.trim_start().len() <= 3 && l.contains("]:"))
            .collect();
        text.push_str("\n\n");
        text.push_str(&refs.join("\n"));
        Some(text)
    }

    fn doc_value(&self, i: usize, done: &Rendered) -> Map {
        let item = self.docs[i];
        let mut m = item.data.clone();
        let label = item.collection.clone().unwrap_or_default();
        let content = done.docs[i].clone().unwrap_or_else(|| item.content.clone());
        if let Some(e) = &done.excerpts[i] {
            m.insert("excerpt".into(), e.into());
        }
        // Everything up to the date and slug: /2020/01/01/hello
        let parent = item.url.trim_end_matches('/').rsplit_once('/').map_or("", |(d, _)| d);
        let id = format!("{parent}/{}", item.data["slug"].to_s());
        m.insert("output".into(), done.docs[i].clone().into());
        m.insert("content".into(), content.into());
        m.insert("path".into(), item.rel.as_str().into());
        m.insert("relative_path".into(), item.rel.as_str().into());
        m.insert("url".into(), item.url.as_str().into());
        m.insert("id".into(), id.into());
        m.insert("collection".into(), label.into());
        if !self.shared.site.config.github_pages {
            m.insert("name".into(), basename(&item.rel).into());
        }
        m
    }

    fn payload(&self, done: &Rendered) -> Payload {
        let site = self.shared.site;
        let shallow: Vec<Map> = (0..self.docs.len()).into_par_iter().map(|i| self.doc_value(i, done)).collect();
        let mut docs: Vec<Value> = vec![];
        let mut collections = vec![];
        let mut by_label = Map::new();
        for (label, list) in &site.docs {
            let start = docs.len();
            for i in 0..list.len() {
                let mut m = shallow[start + i].clone();
                let near = |j: Option<usize>| -> Value { j.and_then(|j| shallow.get(start + j)).cloned().map(Value::from).into() };
                m.insert("previous".into(), near(i.checked_sub(1)));
                m.insert("next".into(), near((i + 1 < list.len()).then_some(i + 1)));
                docs.push(m.into());
            }
            by_label.insert(label.clone(), docs[start..].to_vec().into());
        }
        for (label, meta) in site.config.get("collections").as_object().into_iter().flatten() {
            let list = by_label.entry(label.clone()).or_insert_with(|| Vec::new().into()).clone();
            let files: Vec<Value> = site.statics.iter().filter(|s| s.collection.as_ref() == Some(label)).map(|s| s.to_value()).collect();
            let mut m = meta.as_object().cloned().unwrap_or_default();
            m.insert("label".into(), label.into());
            m.insert("docs".into(), list);
            m.insert("files".into(), files.into());
            m.insert("relative_directory".into(), format!("_{label}").into());
            m.insert("directory".into(), site.source.join(format!("_{label}")).to_string_lossy().into_owned().into());
            m.entry("output".into()).or_insert(false.into());
            collections.push((label.clone(), Value::from(m)));
        }
        collections.sort_by(|a, b| a.0.cmp(&b.0));

        let pages: Vec<Value> = site
            .pages
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut m = p.data.clone();
                let dir = if p.url.ends_with('/') { p.url.clone() } else { format!("{}/", p.url.rsplit_once('/').map_or("", |(d, _)| d)) };
                m.insert("content".into(), done.pages[i].as_deref().unwrap_or(&p.content).into());
                m.insert("dir".into(), dir.into());
                m.insert("name".into(), basename(&p.rel).into());
                m.insert("path".into(), p.rel.as_str().into());
                m.insert("url".into(), p.url.as_str().into());
                m.into()
            })
            .collect();
        let html_pages: Vec<Value> = site
            .pages
            .iter()
            .zip(&pages)
            .filter(|(p, _)| matches!(p.output_ext.as_str(), ".html" | ".xhtml" | ".htm") || p.url.ends_with('/'))
            .map(|(_, v)| v.clone())
            .collect();

        let mut posts = by_label.get("posts").map(Value::to_list).unwrap_or_default();
        posts.reverse();
        let group = |key: &str| {
            let mut groups: indexmap::IndexMap<String, Vec<Value>> = Default::default();
            // Ruby keeps groups in the order the oldest posts introduced them.
            for p in posts.iter().rev() {
                for g in p.get(key).to_list() {
                    let list = groups.entry(g.to_s()).or_default();
                    if list.last().is_none_or(|l| l.get("url") != p.get("url")) {
                        list.push(p.clone());
                    }
                }
            }
            groups
                .into_iter()
                .map(|(k, mut v)| {
                    v.reverse();
                    (k, Value::from(v))
                })
                .collect::<Map>()
        };

        let mut m = self.config.as_object().cloned().unwrap_or_default();
        if let (Some(title), true) = (self.github.as_object().and_then(|g| g.get("project_title")), !m.contains_key("title")) {
            m.insert("title".into(), title.clone());
        }
        m.insert("time".into(), Value::Time(site.now));
        m.insert("data".into(), self.data.clone());
        m.insert("github".into(), self.github.clone());
        m.insert("static_files".into(), self.statics.clone());
        m.insert("pages".into(), pages.clone().into());
        m.insert("html_pages".into(), html_pages.into());
        m.insert("categories".into(), group("categories").into());
        m.insert("tags".into(), group("tags").into());
        let order = site.config.get("collections").as_object().cloned().unwrap_or_default();
        let documents: Vec<Value> = order.keys().flat_map(|l| by_label.get(l).map(Value::to_list).unwrap_or_default()).collect();
        m.insert("documents".into(), documents.into());
        for (label, list) in by_label {
            m.insert(label, list);
        }
        m.insert("posts".into(), posts.clone().into());
        m.insert("collections".into(), collections.into_iter().map(|c| c.1).collect::<Vec<_>>().into());
        Payload { site: m, docs, pages, posts }
    }
}

/// Close Liquid blocks that the excerpt cut in half.
fn close_blocks(head: &str) -> String {
    let mut open: Vec<&str> = vec![];
    let mut at = 0;
    while let Some(i) = head[at..].find("{%") {
        let start = at + i + 2;
        let Some(end) = head[start..].find("%}") else { break };
        let name = head[start..start + end].trim_matches(['-', ' ', '\n']).split_whitespace().next().unwrap_or("");
        const BLOCKS: &[&str] = &["if", "unless", "for", "case", "capture", "comment", "highlight", "raw", "tablerow"];
        if BLOCKS.contains(&name) {
            open.push(name);
        } else if let Some(n) = name.strip_prefix("end") {
            if open.last() == Some(&n) {
                open.pop();
            }
        }
        at = start + end + 2;
    }
    let mut out = head.to_string();
    for n in open.iter().rev() {
        out.push_str(&format!("\n{{% end{n} %}}"));
    }
    out
}

fn error_page(message: &str) -> String {
    format!(
        "<div style=\"margin:1em;padding:1em;border:3px solid #c00;background:#fff;color:#900;font:16px/1.5 sans-serif\"><strong>This page could not be built</strong><pre style=\"white-space:pre-wrap;background:none;color:inherit\">{}</pre></div>",
        liquid::escape_html(message)
    )
}
