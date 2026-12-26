//! Reads a Jekyll site into memory: pages, posts, collections, data, theme.

use crate::config::Config;
use crate::liquid::time::{self, Time, Zone};
use crate::liquid::{percent_encode, slugify};
use crate::value::{deep_merge, Map, Value};
use crate::yaml;
use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use walkdir::WalkDir;

macro_rules! re {
    ($s:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).unwrap());
        &*RE
    }};
}

/// A page, or a document in a collection.
#[derive(Clone, Debug, Default)]
pub struct Item {
    /// Path relative to the source, with `/` separators.
    pub rel: String,
    pub collection: Option<String>,
    /// Including the dot, lower case.
    pub ext: String,
    pub data: Map,
    pub content: String,
    pub url: String,
    pub output_ext: String,
    pub paginator: Value,
    /// Collections may opt out of writing their documents.
    pub write: bool,
}

#[derive(Clone, Debug)]
pub struct StaticFile {
    pub rel: String,
    pub path: PathBuf,
    pub url: String,
    pub dest: String,
    pub modified: Value,
    pub collection: Option<String>,
    pub data: Map,
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub data: Map,
    pub content: String,
    pub path: String,
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub drafts: bool,
    pub future: Option<bool>,
    pub unpublished: bool,
    /// Overrides `url`, e.g. `http://localhost:4000` when serving.
    pub url: Option<String>,
    pub config_files: Vec<PathBuf>,
    pub production: bool,
}

pub struct Site {
    pub source: PathBuf,
    pub theme: Option<PathBuf>,
    pub config: Config,
    pub zone: Zone,
    pub now: Time,
    pub pages: Vec<Item>,
    /// Collection label to documents, oldest post first.
    pub docs: BTreeMap<String, Vec<Item>>,
    pub statics: Vec<StaticFile>,
    pub layouts: HashMap<String, Layout>,
    pub data: Map,
    pub production: bool,
    pub problems: Vec<String>,
    /// What would stop GitHub Pages from building the site.
    pub errors: Vec<String>,
}

impl StaticFile {
    pub fn to_value(&self) -> Value {
        let ext = ext_of(&self.rel);
        let mut m = self.data.clone();
        m.insert("basename".into(), stem(&self.rel).into());
        m.insert("name".into(), basename(&self.rel).into());
        m.insert("extname".into(), ext.into());
        m.insert("modified_time".into(), self.modified.clone());
        m.insert("path".into(), format!("/{}", self.rel).into());
        m.insert("collection".into(), self.collection.clone().into());
        m.into()
    }
}

pub fn slashed(p: &Path) -> String {
    p.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

fn ext_of(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    match base.rfind('.') {
        Some(i) if i > 0 => base[i..].to_lowercase(),
        _ => String::new(),
    }
}

pub fn dir_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(d, _)| d)
}

pub fn basename(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

pub fn stem(rel: &str) -> &str {
    let b = basename(rel);
    match b.rfind('.') {
        Some(i) if i > 0 => &b[..i],
        _ => b,
    }
}

/// Jekyll matches excludes and includes by glob or by plain prefix.
struct PathSet {
    globs: GlobSet,
    prefixes: Vec<String>,
}

impl PathSet {
    fn new(v: &Value) -> Self {
        let mut b = GlobSetBuilder::new();
        let mut prefixes = vec![];
        for p in v.to_list() {
            let p = p.to_s();
            let p = p.trim_start_matches("./").trim_start_matches('/');
            if p.is_empty() {
                continue;
            }
            if p.contains(['*', '?', '[']) {
                Glob::new(p).into_iter().for_each(|g| {
                    b.add(g);
                });
            } else {
                prefixes.push(p.to_string());
            }
        }
        PathSet { globs: b.build().unwrap_or_else(|_| GlobSet::empty()), prefixes }
    }

    fn matches(&self, rel: &str) -> bool {
        self.globs.is_match(rel)
            || self.prefixes.iter().any(|p| {
                let bare = p.trim_end_matches('/');
                rel == bare || rel.starts_with(&format!("{bare}/")) || (!p.ends_with('/') && rel.starts_with(p.as_str()))
            })
    }

    /// Whether something below this directory may match.
    fn leads_to(&self, dir: &str) -> bool {
        self.prefixes.iter().any(|p| p.starts_with(&format!("{dir}/")))
    }
}

/// `sanitize_url` + template expansion from Jekyll::URL.
fn expand(template: &str, get: impl Fn(&str) -> Option<String>) -> String {
    let filled = re!(r":([a-z_]+)").replace_all(template, |c: &regex::Captures| {
        let key = &c[1];
        let escape = |s: String| percent_encode(&s, "-._~:/?[]@!$&'()*+,;=%");
        if let Some(v) = get(key) {
            return escape(v);
        }
        match key.strip_suffix('_').and_then(&get) {
            Some(v) => escape(v) + "_",
            None => c[0].to_string(),
        }
    });
    let url = format!("/{filled}").replace("..", "/").replace("./", "");
    re!(r"/{2,}").replace_all(&url, "/").into_owned()
}

fn permalink_template(style: &str) -> String {
    match style {
        "pretty" => "/:categories/:year/:month/:day/:title/",
        "none" => "/:categories/:title:output_ext",
        "date" => "/:categories/:year/:month/:day/:title:output_ext",
        "ordinal" => "/:categories/:year/:y_day/:title:output_ext",
        "weekdate" => "/:categories/:year/W:week/:short_day/:title:output_ext",
        s => s,
    }
    .to_string()
}

fn with_suffix(template: &str, style: &str) -> String {
    let suffix = match style {
        "pretty" => "/",
        "date" | "ordinal" | "none" => ":output_ext",
        s if s.ends_with('/') => "/",
        s if s.ends_with(":output_ext") => ":output_ext",
        _ => "",
    };
    format!("{template}{suffix}")
}

impl Site {
    pub fn read(source: &Path, opts: &Options, renderer: &crate::engine::Renderer) -> Result<Site> {
        let mut config = Config::load(source, &opts.config_files, opts.production)?;
        if let Some(url) = &opts.url {
            config.map.insert("url".into(), url.into());
        }
        let zone = match config.str("timezone") {
            tz if tz.is_empty() => Zone::default(),
            tz => Zone(tz.parse().ok()),
        };
        let mut problems = vec![];
        let theme = match crate::theme::resolve(source, &config.map) {
            Ok(t) => t,
            Err(e) => {
                let own_layouts = source.join(config.str("layouts_dir")).is_dir();
                // The implicit default theme is not worth failing over.
                let implicit = config.str("theme") == "jekyll-theme-primer" && own_layouts;
                if !implicit {
                    problems.push(format!("Theme: {e:#}"));
                }
                None
            }
        };
        let mut site = Site {
            source: source.to_path_buf(),
            theme,
            zone,
            now: zone.localize(chrono::Utc::now().fixed_offset()),
            pages: vec![],
            docs: BTreeMap::new(),
            statics: vec![],
            layouts: HashMap::new(),
            data: Map::new(),
            production: opts.production,
            problems,
            errors: vec![],
            config,
        };
        site.read_layouts();
        site.read_data();
        site.read_files(opts)?;
        site.read_theme_assets();
        renderer.set_options(site.markdown_options());
        crate::plugins::generate(&mut site, renderer)?;
        Ok(site)
    }

    fn markdown_options(&self) -> crate::markdown::Options {
        let k = self.config.get("kramdown");
        let levels: Vec<u32> = re!(r"\d").find_iter(&k.get("toc_levels").to_s()).filter_map(|m| m.as_str().parse().ok()).collect();
        crate::markdown::Options {
            toc_levels: (levels.first().copied().unwrap_or(1), levels.last().copied().unwrap_or(6)),
            auto_ids: k.get("auto_ids").truthy(),
            modern: !self.config.github_pages,
            smart_quotes: k.get("smart_quotes").to_s().starts_with("lsquo"),
        }
    }

    pub fn is_markdown(&self, ext: &str) -> bool {
        self.config.markdown_exts().iter().any(|e| e == ext)
    }

    pub fn output_ext(&self, ext: &str) -> String {
        match ext {
            ".scss" | ".sass" => ".css".into(),
            ".coffee" => ".js".into(),
            e if self.is_markdown(e) => ".html".into(),
            e => e.into(),
        }
    }

    /// Own file first, then the theme's.
    pub fn find(&self, dir: &str, name: &str) -> Option<PathBuf> {
        let own = self.source.join(dir).join(name);
        if own.is_file() {
            return Some(own);
        }
        let theme_dir = format!("_{}", dir.trim_start_matches('_').rsplit('/').next().unwrap_or(dir));
        self.theme.as_ref().map(|t| t.join(theme_dir).join(name)).filter(|p| p.is_file())
    }

    fn read_layouts(&mut self) {
        let mut roots: Vec<PathBuf> = self.theme.iter().map(|t| t.join("_layouts")).collect();
        roots.push(self.source.join(self.config.str("layouts_dir")));
        for root in roots {
            for f in WalkDir::new(&root).sort_by_file_name().into_iter().flatten().filter(|f| f.file_type().is_file()) {
                let rel = slashed(f.path().strip_prefix(&root).unwrap());
                let Ok(text) = crate::read_text(f.path()) else { continue };
                let (data, content) = match yaml::split_front_matter(&text) {
                    Some((fm, body)) => (self.front_matter(fm, &format!("_layouts/{rel}")), body.to_string()),
                    None => (Map::new(), text),
                };
                let name = rel.strip_suffix(ext_of(&rel).as_str()).unwrap_or(&rel).to_string();
                self.layouts.insert(name, Layout { data, content, path: format!("_layouts/{rel}") });
            }
        }
    }

    fn front_matter(&mut self, text: &str, rel: &str) -> Map {
        yaml::parse_map(text).unwrap_or_else(|e| {
            self.problems.push(format!("{rel}: the settings between the --- lines have a formatting problem: {e:#}"));
            Map::new()
        })
    }

    fn read_data(&mut self) {
        let mut data = Map::new();
        // Jekyll 4.3+ also reads data from themes; GitHub Pages does not.
        if let Some(theme) = self.theme.clone().filter(|_| !self.config.github_pages) {
            data = self.data_dir(&theme.join("_data"));
        }
        let own = self.data_dir(&self.source.join(self.config.str("data_dir")));
        self.data = deep_merge(&data, &own);
    }

    fn data_dir(&mut self, dir: &Path) -> Map {
        let mut out = Map::new();
        let mut entries: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        entries.sort();
        for path in entries {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            // Jekyll strips anything outside this set from data keys.
            let key = |s: &str| re!(r"[^\w\s-]+|(\w)\s+($|\s*?\w)").replace_all(s, "$1$2").replace(char::is_whitespace, "_");
            if path.is_dir() {
                let sub = self.data_dir(&path);
                out.insert(key(&name), sub.into());
                continue;
            }
            let ext = ext_of(&name);
            let parsed = match ext.as_str() {
                ".yml" | ".yaml" => crate::read_text(&path).map_err(Into::into).and_then(|t| yaml::parse(&t)),
                ".json" => crate::read_text(&path)
                    .map_err(Into::into)
                    .and_then(|t| Ok(Value::from_json(&serde_json::from_str(t.trim_start_matches('\u{feff}'))?))),
                ".csv" | ".tsv" => read_csv(&path, if ext == ".tsv" { b'\t' } else { b',' }),
                _ => continue,
            };
            match parsed {
                Ok(v) => drop(out.insert(key(stem(&name)), v)),
                Err(e) => self.problems.push(format!("_data/{name}: {e:#}")),
            }
        }
        out
    }

    fn read_files(&mut self, opts: &Options) -> Result<()> {
        let include = PathSet::new(self.config.get("include"));
        let exclude = PathSet::new(self.config.get("exclude"));
        // On GitHub these do not exist, so Jekyll would not have to be told.
        let always = PathSet::new(&["node_modules/", "vendor/bundle/", ".git/", ".jekyll-local/"].map(Value::from).to_vec().into());
        let collections = self.config.get("collections").as_object().cloned().unwrap_or_default();
        let collections_dir = self.config.str("collections_dir");
        let collections_dir = collections_dir.trim_matches('/');
        let base = if collections_dir.is_empty() { String::new() } else { format!("{collections_dir}/") };
        let hidden = |rel: &str| {
            let b = basename(rel);
            b.starts_with(['.', '_', '#', '~']) || b.ends_with('~')
        };
        let root = self.source.clone();
        let mut walker = WalkDir::new(&root).follow_links(true).sort_by_file_name().into_iter();
        let mut files = vec![];
        while let Some(entry) = walker.next() {
            let Ok(entry) = entry else { continue };
            if entry.depth() == 0 {
                continue;
            }
            let rel = slashed(entry.path().strip_prefix(&root).unwrap());
            let is_dir = entry.file_type().is_dir();
            let special = rel.strip_prefix(&base).unwrap_or(&rel);
            let is_content = rel.split('/').any(|p| p == "_posts" || p == "_drafts")
                || collections.keys().any(|c| special == format!("_{c}") || special.starts_with(&format!("_{c}/")));
            let included = include.matches(&rel) || include.matches(basename(&rel));
            let skip = always.matches(&rel)
                || !included && (exclude.matches(&rel) || (hidden(&rel) && !(is_content && !basename(&rel).starts_with('.') && (is_dir || !hidden(&rel)))));
            if skip && !(is_dir && include.leads_to(&rel)) {
                if is_dir {
                    walker.skip_current_dir();
                }
                continue;
            }
            if !is_dir && !skip {
                files.push((rel, entry.path().to_path_buf()));
            }
        }

        let future = opts.future.unwrap_or(self.config.get("future").truthy());
        for (rel, path) in files {
            let local = rel.strip_prefix(&base).unwrap_or(&rel).to_string();
            let parts: Vec<&str> = local.split('/').collect();
            let label = if parts.contains(&"_posts") {
                Some(("posts".to_string(), false))
            } else if parts.contains(&"_drafts") {
                Some(("posts".to_string(), true))
            } else {
                parts[0].strip_prefix('_').filter(|l| collections.contains_key(*l)).map(|l| (l.to_string(), false))
            };
            if let Some((label, draft)) = label {
                if draft && !(opts.drafts || self.config.get("show_drafts").truthy()) {
                    continue;
                }
                self.read_doc(&local, &path, &label, draft, &collections[&label], opts, future)?;
            } else {
                self.read_page(&rel, &path, None);
            }
        }
        self.pages.sort_by(|a, b| basename(&a.rel).cmp(basename(&b.rel)));
        self.statics.sort_by(|a, b| a.rel.cmp(&b.rel));
        for (label, docs) in &mut self.docs {
            let sort_key = collections.get(label).map(|c| c.get("sort_by").to_s()).filter(|s| !s.is_empty());
            docs.sort_by(|a, b| {
                let key = sort_key.as_deref().unwrap_or("date");
                let by = |i: &Item| i.data.get(key).cloned().unwrap_or_default();
                let order = by(a).compare(&by(b)).unwrap_or(std::cmp::Ordering::Equal);
                order.then_with(|| a.rel.cmp(&b.rel))
            });
        }
        let limit = self.config.get("limit_posts").number().unwrap_or(0.0) as usize;
        if let Some(posts) = self.docs.get_mut("posts").filter(|p| limit > 0 && p.len() > limit) {
            posts.drain(..posts.len() - limit);
        }
        Ok(())
    }

    fn read_theme_assets(&mut self) {
        let Some(theme) = self.theme.clone() else { return };
        let own: HashSet<String> = self.pages.iter().map(|p| p.rel.clone()).chain(self.statics.iter().map(|s| s.rel.clone())).collect();
        for f in WalkDir::new(theme.join("assets")).sort_by_file_name().into_iter().flatten().filter(|f| f.file_type().is_file()) {
            let rel = slashed(f.path().strip_prefix(&theme).unwrap());
            if !own.contains(&rel) {
                self.read_page(&rel, f.path(), None);
            }
        }
    }

    pub fn static_file(&self, rel: &str, path: &Path) -> StaticFile {
        let modified = fs::metadata(path).and_then(|m| m.modified()).ok();
        let modified = modified.map(|m| Value::Time(self.zone.localize(chrono::DateTime::<chrono::Utc>::from(m).fixed_offset())));
        StaticFile {
            rel: rel.into(),
            path: path.into(),
            url: format!("/{rel}"),
            dest: rel.into(),
            modified: modified.into(),
            collection: None,
            data: self.defaults_for(rel, ""),
        }
    }

    /// Read a file as a page when it has front matter (or when `forced` is
    /// given, in which case it is always a page), otherwise as a static file.
    pub fn read_page(&mut self, rel: &str, path: &Path, forced: Option<Map>) {
        let bytes = fs::read(path).unwrap_or_default();
        let head = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let has_front_matter = head.starts_with(b"---\n") || head.starts_with(b"---\r\n") || head.starts_with(b"--- ");
        if !has_front_matter && forced.is_none() {
            let s = self.static_file(rel, path);
            self.statics.push(s);
            return;
        }
        let text = crate::text(head);
        let (front, content) = match yaml::split_front_matter(&text) {
            Some((fm, body)) => (self.front_matter(fm, rel), body.to_string()),
            None => (Map::new(), text),
        };
        if front.get("published").is_some_and(|v| matches!(v, Value::Bool(false))) {
            return;
        }
        let data = deep_merge(&self.defaults_for(rel, "pages"), &front);
        let data = deep_merge(&data, &forced.unwrap_or_default());
        let mut item = Item { rel: rel.into(), ext: ext_of(rel), data, content, write: true, ..Default::default() };
        self.set_page_url(&mut item);
        self.pages.push(item);
    }

    pub fn set_page_url(&self, item: &mut Item) {
        item.output_ext = self.output_ext(&item.ext);
        let html = matches!(item.output_ext.as_str(), ".html" | ".htm" | ".xhtml");
        let style = self.config.str("permalink");
        let base = stem(&item.rel).to_string();
        let own = item.data.get("permalink").filter(|v| !v.is_nil()).map(Value::to_s);
        let template = own.unwrap_or_else(|| match (html, base.as_str()) {
            (false, _) => "/:path/:basename:output_ext".into(),
            (_, "index") => "/:path/".into(),
            _ => with_suffix("/:path/:basename", &style),
        });
        let dir = dir_of(&item.rel).to_string();
        item.url = expand(&template, |k| match k {
            "path" => Some(dir.clone()),
            "basename" => Some(base.clone()),
            "output_ext" => Some(item.output_ext.clone()),
            _ => None,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn read_doc(&mut self, rel: &str, path: &Path, label: &str, draft: bool, meta: &Value, opts: &Options, future: bool) -> Result<()> {
        let dated = re!(r"^(\d{2,4}-\d{1,2}-\d{1,2})-(.*)(\.[^.]+)$").captures(basename(rel));
        let is_posts = label == "posts";
        if is_posts && !draft && dated.is_none() {
            return Ok(());
        }
        let bytes = fs::read(path).with_context(|| format!("could not read {rel}"))?;
        let ext = ext_of(rel);
        let head = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        if !head.starts_with(b"---") && !is_posts {
            let mut s = self.static_file(rel, path);
            s.collection = Some(label.into());
            let template = match meta.get("permalink") {
                Value::Nil => "/:collection/:path".to_string(),
                p => permalink_template(&p.to_s()),
            };
            let url = expand(&template, |k| match k {
                "collection" => Some(label.to_string()),
                "path" => Some(rel.trim_start_matches(&format!("_{label}")).to_string()),
                _ => Some(String::new()),
            });
            s.url = url.trim_end_matches('/').to_string();
            // Not where the URL says; but it is what Jekyll 3 does.
            let dir = if self.config.github_pages { dir_of(&s.url) } else { s.url.as_str() };
            s.dest = format!("{dir}/{}", basename(rel)).trim_start_matches('/').to_string();
            if meta.get("output").truthy() {
                self.statics.push(s);
            }
            return Ok(());
        }
        let text = crate::text(head);
        let (front, content) = match yaml::split_front_matter(&text) {
            Some((fm, body)) => (self.front_matter(fm, rel), body.to_string()),
            None if is_posts => return Ok(()),
            None => (Map::new(), text),
        };

        // Categories accumulate: directories, then defaults, then front matter.
        let mut categories: Vec<Value> = vec![];
        let marker = if draft { "_drafts".to_string() } else { format!("_{label}") };
        for d in rel.split('/').take_while(|p| *p != marker) {
            categories.push(d.into());
        }
        let defaults = self.defaults_for(rel, if draft { "drafts" } else { label });
        for source in [&defaults, &front] {
            for c in source.get("categories").map(Value::to_word_list).unwrap_or_default() {
                if !categories.contains(&c) {
                    categories.push(c);
                }
            }
        }
        let mut data = deep_merge(&defaults, &front);
        if let Some(c) = data.get("category").filter(|c| !c.is_nil()) {
            for c in c.to_list() {
                if !categories.iter().any(|x| x.to_s() == c.to_s()) {
                    categories.push(c);
                }
            }
        }
        let categories: Vec<Value> = categories.iter().map(|c| c.to_s().into()).collect();
        data.insert("categories".into(), categories.into());
        let tags = match data.get("tag").filter(|t| !t.is_nil()) {
            Some(t) => t.to_list(),
            None => data.get("tags").map(Value::to_word_list).unwrap_or_default(),
        };
        data.insert("tags".into(), tags.into());

        let (slug, file_date) = match &dated {
            Some(c) => (c[2].to_string(), Some(c[1].to_string())),
            None => (stem(rel).to_string(), None),
        };
        let given = data.get("date").filter(|d| !d.is_nil()).cloned().or(file_date.map(Value::from));
        let date = match given {
            Some(d) => match time::to_time(&d.to_s().as_str().into(), self.zone, self.now) {
                Some(t) => t,
                None => {
                    self.errors.push(if d.is_blank() {
                        format!("{rel}: the date is empty. Fill it in, or remove the date line.")
                    } else {
                        format!("{rel}: '{}' is not a valid date", d.to_s())
                    });
                    return Ok(());
                }
            },
            None if draft => fs::metadata(path)?.modified().map(|m| self.zone.localize(chrono::DateTime::<chrono::Utc>::from(m).fixed_offset()))?,
            None => self.now,
        };
        let unpublished = matches!(data.get("published"), Some(Value::Bool(false)));
        if unpublished && !opts.unpublished || is_posts && !future && date > self.now {
            return Ok(());
        }
        data.insert("date".into(), Value::Time(date));
        if data.get("title").is_none_or(Value::is_nil) {
            let title = slug.split('-').map(capitalize).collect::<Vec<_>>().join(" ");
            data.insert("title".into(), title.trim().into());
        }
        if data.get("slug").is_none_or(Value::is_nil) {
            data.insert("slug".into(), slug.as_str().into());
        }
        data.insert("ext".into(), ext.as_str().into());
        data.insert("draft".into(), draft.into());

        let mut item = Item {
            rel: rel.into(),
            collection: Some(label.into()),
            output_ext: self.output_ext(&ext),
            ext,
            data,
            content,
            write: meta.get("output").truthy(),
            ..Default::default()
        };
        self.set_doc_url(&mut item, meta, date);
        self.docs.entry(label.into()).or_default().push(item);
        Ok(())
    }

    fn set_doc_url(&self, item: &mut Item, meta: &Value, date: Time) {
        let label = item.collection.clone().unwrap();
        let own = item.data.get("permalink").filter(|v| !v.is_nil()).map(Value::to_s);
        let template = own.unwrap_or_else(|| match meta.get("permalink") {
            Value::Nil => with_suffix("/:collection/:path", &self.config.str("permalink")),
            p => permalink_template(&p.to_s()),
        });
        let slug = item.data["slug"].to_s();
        let without_ext = item.rel.strip_suffix(item.ext.as_str()).unwrap_or(&item.rel);
        let f = |fmt: &str| Some(time::strftime(&date, fmt));
        item.url = expand(&template, |k| match k {
            "collection" => Some(label.clone()),
            "output_ext" => Some(item.output_ext.clone()),
            "path" => Some(without_ext.replacen(&format!("_{label}"), "", 1)),
            "name" => Some(slugify(stem(&item.rel), "", false)),
            "title" => Some(slugify(&slug, "pretty", true)),
            "slug" => Some(slugify(&slug, "", false)),
            "categories" => {
                let mut seen: Vec<String> = vec![];
                for c in item.data["categories"].to_list() {
                    let c = c.to_s().to_lowercase();
                    if !seen.contains(&c) {
                        seen.push(c);
                    }
                }
                Some(seen.join("/"))
            }
            "year" => f("%Y"),
            "short_year" => f("%y"),
            "month" => f("%m"),
            "i_month" => f("%-m"),
            "short_month" => f("%b"),
            "long_month" => f("%B"),
            "day" => f("%d"),
            "i_day" => f("%-d"),
            "y_day" => f("%j"),
            "week" => f("%V"),
            "w_day" => f("%u"),
            "w_year" => f("%G"),
            "short_day" => f("%a"),
            "long_day" => f("%A"),
            "hour" => f("%H"),
            "minute" => f("%M"),
            "second" => f("%S"),
            _ => None,
        });
    }

    /// Front matter defaults for a path; more specific scopes win.
    pub fn defaults_for(&self, rel: &str, kind: &str) -> Map {
        let mut sets: Vec<(usize, bool, &Map)> = vec![];
        for set in self.config.get("defaults").as_array().into_iter().flatten() {
            let Some(values) = set.get("values").as_object() else { continue };
            let scope = set.get("scope");
            let kind_of = match scope.get("type").to_s().as_str() {
                "page" => "pages".to_string(),
                "post" => "posts".to_string(),
                "draft" => "drafts".to_string(),
                t => t.to_string(),
            };
            let kind_matches = kind_of.is_empty() || kind_of == kind || (kind == "drafts" && kind_of == "posts");
            let path = scope.get("path").to_s();
            let path = path.trim_matches('/').to_string();
            let path_matches = path.is_empty()
                || if path.contains('*') {
                    // A glob applies to whatever is at or below its matches.
                    Glob::new(&path).is_ok_and(|g| {
                        let m = g.compile_matcher();
                        Path::new(rel).ancestors().any(|a| m.is_match(a))
                    })
                } else {
                    rel == path || rel.starts_with(&format!("{path}/"))
                };
            if kind_matches && path_matches {
                sets.push((path.len(), !kind_of.is_empty(), values));
            }
        }
        sets.sort_by_key(|(len, typed, _)| (*len, *typed));
        let mut out = sets.into_iter().fold(Map::new(), |acc, (_, _, v)| deep_merge(&acc, v));
        if let Some(date) = out.get("date").cloned() {
            if let Some(t) = time::to_time(&date, self.zone, self.now) {
                out.insert("date".into(), Value::Time(t));
            }
        }
        out
    }

    pub fn all_urls(&self) -> impl Iterator<Item = (&str, &str)> {
        let docs = self.docs.values().flatten().filter(|d| d.write);
        self.pages
            .iter()
            .chain(docs)
            .map(|i| (i.rel.as_str(), i.url.as_str()))
            .chain(self.statics.iter().map(|s| (s.rel.as_str(), s.url.as_str())))
    }
}

fn capitalize(w: &str) -> String {
    let mut c = w.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default()
}

fn read_csv(path: &Path, delimiter: u8) -> Result<Value> {
    let mut reader = csv::ReaderBuilder::new().delimiter(delimiter).flexible(true).from_path(path)?;
    let headers: Vec<String> = reader.headers()?.iter().map(|h| h.trim_start_matches('\u{feff}').to_string()).collect();
    let mut rows = vec![];
    for r in reader.records() {
        let r = r?;
        rows.push(headers.iter().enumerate().map(|(i, h)| (h.clone(), r.get(i).filter(|s| !s.is_empty()).map(Value::from).into())).collect::<Map>().into());
    }
    Ok(rows.into())
}

/// Where a URL is written, relative to the destination.
pub fn destination(url: &str, output_ext: &str) -> String {
    let path = decode(url);
    let path = path.trim_start_matches('/');
    if url.ends_with('/') {
        format!("{path}index.html")
    } else if !output_ext.is_empty() && !path.ends_with(output_ext) {
        format!("{path}{output_ext}")
    } else {
        path.to_string()
    }
}

pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}
