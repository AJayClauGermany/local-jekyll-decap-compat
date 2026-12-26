//! The plugins GitHub Pages supports, reimplemented without Ruby.

use crate::engine::Renderer;
use crate::liquid::{absolute_url, escape_html, is_absolute, percent_encode, relative_url, strip_html, Ctx};
use crate::site::{basename, dir_of, stem, Item, Site};
use crate::value::{Map, Value};
use anyhow::{anyhow, bail, Result};
use regex::{Captures, Regex};
use std::collections::HashMap;
use std::sync::LazyLock;

macro_rules! re {
    ($s:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).unwrap());
        &*RE
    }};
}

const FEED: &str = include_str!("assets/plugins/feed.xml");
const SITEMAP: &str = include_str!("assets/plugins/sitemap.xml");
const SEO: &str = include_str!("assets/plugins/seo.html");
const REDIRECT: &str = include_str!("assets/plugins/redirect.html");

/// Files that are about a repository, not pages of a site.
const REPO_FILES: &[&str] =
    &["README", "LICENSE", "LICENCE", "COPYING", "CODE_OF_CONDUCT", "CONTRIBUTING", "ISSUE_TEMPLATE", "PULL_REQUEST_TEMPLATE"];

pub fn generate(site: &mut Site, renderer: &Renderer) -> Result<()> {
    let has = |site: &Site, name: &str| site.config.has_plugin(name);
    let enabled = |site: &Site, key: &str| !matches!(site.config.get(key).get("enabled"), Value::Bool(false));
    if has(site, "jekyll-optional-front-matter") && enabled(site, "optional_front_matter") {
        optional_front_matter(site);
    }
    if has(site, "jekyll-readme-index") && enabled(site, "readme_index") {
        readme_index(site);
    }
    if has(site, "jekyll-default-layout") {
        default_layout(site);
    }
    if has(site, "jekyll-relative-links") && enabled(site, "relative_links") {
        relative_links(site);
    }
    if has(site, "jekyll-titles-from-headings") && enabled(site, "titles_from_headings") {
        titles_from_headings(site, renderer)?;
    }
    if has(site, "jekyll-paginate") {
        paginate(site);
    }
    if has(site, "jekyll-paginate-v2") {
        site.problems.push("jekyll-paginate-v2 is not supported, so list pages are shown without pagination.".into());
    }
    if has(site, "jekyll-redirect-from") {
        redirects(site);
    }
    if has(site, "jekyll-feed") {
        feeds(site);
    }
    if has(site, "jekyll-sitemap") {
        sitemap(site);
    }
    Ok(())
}

fn blank(item: &Item, key: &str) -> bool {
    item.data.get(key).is_none_or(Value::is_nil)
}

fn optional_front_matter(site: &mut Site) {
    if site.config.get("require_front_matter").truthy() {
        return;
    }
    let include: Vec<String> = site.config.get("include").to_list().iter().map(Value::to_s).collect();
    let found: Vec<_> = site
        .statics
        .iter()
        .filter(|s| s.collection.is_none() && site.is_markdown(&ext(&s.rel)))
        .filter(|s| !REPO_FILES.contains(&stem(&s.rel).to_uppercase().as_str()) || include.iter().any(|i| *i == s.rel))
        .map(|s| (s.rel.clone(), s.path.clone()))
        .collect();
    for (rel, path) in &found {
        site.read_page(rel, path, Some(Map::new()));
    }
    if site.config.get("optional_front_matter").get("remove_originals").truthy() {
        site.statics.retain(|s| !found.iter().any(|(rel, _)| *rel == s.rel));
    }
}

fn ext(rel: &str) -> String {
    basename(rel).rfind('.').map(|i| basename(rel)[i..].to_lowercase()).unwrap_or_default()
}

/// `README.md` becomes the index of a directory that has none.
fn readme_index(site: &mut Site) {
    let has_index = |site: &Site, dir: &str| {
        let prefix = if dir.is_empty() { "/".to_string() } else { format!("/{dir}/") };
        let urls = site.pages.iter().map(|p| &p.url).chain(site.statics.iter().map(|s| &s.url));
        urls.filter_map(|u| u.strip_prefix(&prefix)).any(|r| re!(r"(?i)^(?:index\.(html?|xhtml|xml))?$").is_match(r))
    };
    let is_readme = |site: &Site, rel: &str| stem(rel).eq_ignore_ascii_case("readme") && site.is_markdown(&ext(rel));
    let permalink = |rel: &str| {
        let dir = dir_of(rel);
        let url = if dir.is_empty() { "/".to_string() } else { format!("/{dir}/") };
        Map::from_iter([("permalink".to_string(), Value::from(url))])
    };
    let readmes: Vec<_> =
        site.statics.iter().filter(|s| is_readme(site, &s.rel)).map(|s| (s.rel.clone(), s.path.clone())).collect();
    for (rel, path) in readmes {
        if !has_index(site, dir_of(&rel)) {
            site.read_page(&rel, &path, Some(permalink(&rel)));
            if site.config.get("readme_index").get("remove_originals").truthy() {
                site.statics.retain(|s| s.rel != rel);
            }
        }
    }
    if site.config.get("readme_index").get("with_frontmatter").truthy() {
        for i in 0..site.pages.len() {
            let mut page = site.pages[i].clone();
            if is_readme(site, &page.rel) && !has_index(site, dir_of(&page.rel)) {
                page.data.extend(permalink(&page.rel));
                site.set_page_url(&mut page);
                site.pages[i] = page;
            }
        }
    }
}

fn default_layout(site: &mut Site) {
    let exists = |l: &str| site.layouts.contains_key(l).then(|| Value::from(l));
    let (home, page, post, default) = (exists("home"), exists("page"), exists("post"), exists("default"));
    let exts = site.config.markdown_exts();
    for p in site.pages.iter_mut().filter(|p| exts.contains(&p.ext) && !p.data.contains_key("layout")) {
        let home = home.clone().filter(|_| p.url == "/");
        p.data.insert("layout".into(), home.or(page.clone()).or(default.clone()).into());
    }
    for p in site.docs.get_mut("posts").into_iter().flatten().filter(|p| exts.contains(&p.ext) && !p.data.contains_key("layout")) {
        p.data.insert("layout".into(), post.clone().or(default.clone()).into());
    }
}

/// Resolve `.` and `..` against a directory.
pub fn join(dir: &str, path: &str) -> String {
    let mut out: Vec<&str> = if path.starts_with('/') { vec![] } else { dir.split('/').filter(|p| !p.is_empty()).collect() };
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." => drop(out.pop()),
            p => out.push(p),
        }
    }
    out.join("/")
}

/// `[text](other.md)` works on github.com, and should on the site too.
fn relative_links(site: &mut Site) {
    let with_collections = site.config.get("relative_links").get("collections").truthy();
    let urls: HashMap<String, String> = {
        let mut m = HashMap::new();
        for (rel, url) in site.all_urls() {
            m.entry(rel.to_string()).or_insert_with(|| url.to_string());
        }
        m
    };
    let exts = site.config.markdown_exts();
    let config: Value = site.config.map.clone().into();
    let excluded: Vec<String> = site.config.get("relative_links").get("exclude").to_list().iter().map(Value::to_s).collect();
    let fix = |item: &mut Item| {
        if !exts.contains(&item.ext) || excluded.contains(&item.rel) {
            return;
        }
        let dir = dir_of(&item.rel).to_string();
        let target = |path: &str| {
            if path.starts_with('#') || is_absolute(path) {
                return None;
            }
            // Leading slashes are dropped before resolving, as the plugin does.
            urls.get(&join(&dir, path.trim_start_matches('/'))).map(|u| relative_url(&config, u))
        };
        let part = |c: &Captures, i: usize| c.get(i).map_or(String::new(), |m| m.as_str().to_string());
        let text = re!(r"\[(.*?)\]\(([^)]+?)(#[^)]+?)?\)").replace_all(&item.content, |c: &Captures| match target(&c[2]) {
            Some(url) => format!("[{}]({url}{})", &c[1], part(c, 3)),
            None => c[0].to_string(),
        });
        let text = re!(r"(?m)^([ \t]*\[(?:.*?)\]: )(\S+?)(#\S+?)?([ \t]*)$").replace_all(&text, |c: &Captures| match target(&c[2]) {
            Some(url) => format!("{}{url}{}{}", &c[1], part(c, 3), &c[4]),
            None => c[0].to_string(),
        });
        let text = text.into_owned();
        item.content = text;
    };
    site.pages.iter_mut().for_each(fix);
    if with_collections {
        site.docs.values_mut().flatten().filter(|d| d.write).for_each(fix);
    }
}

fn titles_from_headings(site: &mut Site, renderer: &Renderer) -> Result<()> {
    static HEADING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A\s*(?:#{1,3}[ \t]+(.*?)(?:[ \t]+#{1,3})?|(.*)\r?\n[-=]+[ \t]*)(?:\r?\n|\z)").unwrap());
    let options = site.config.get("titles_from_headings").clone();
    let exts = site.config.markdown_exts();
    let heading = |i: &Item| HEADING.captures(&i.content).and_then(|c| c.get(1).or(c.get(2)).map(|m| m.as_str().to_string()));
    let mut items: Vec<&mut Item> = site.pages.iter_mut().filter(|p| exts.contains(&p.ext) && blank(p, "title")).collect();
    let titles: Vec<Option<String>> = items.iter().map(|i| heading(i)).collect();
    renderer.fill(titles.iter().flatten().cloned())?;
    for (item, title) in items.iter_mut().zip(titles) {
        let Some(title) = title else { continue };
        let html = renderer.get(&title).unwrap_or_default();
        let text = strip_html(&html).split_whitespace().collect::<Vec<_>>().join(" ");
        item.data.insert("title".into(), re!(r"\[\^[^\]]*\]").replace_all(&text, "").into_owned().into());
        let strip = item.data.get("strip_title").unwrap_or(options.get("strip_title"));
        if matches!(strip, Value::Bool(true)) {
            item.content = HEADING.replace(&item.content, "").trim().to_string();
        }
    }
    Ok(())
}

fn paginate(site: &mut Site) {
    let Some(per_page) = site.config.get("paginate").number().map(|n| n as usize).filter(|n| *n > 0) else { return };
    let format = format!("/{}", site.config.str("paginate_path").trim_start_matches('/'));
    let base = dir_of(format.trim_start_matches('/')).to_string();
    let in_hierarchy = |dir: &str| dir.is_empty() || base == dir || base.starts_with(&format!("{dir}/"));
    let candidates = site.pages.iter().enumerate().filter(|(_, p)| basename(&p.rel) == "index.html" && in_hierarchy(dir_of(&p.rel)));
    let Some(template) = candidates.max_by_key(|(_, p)| p.rel.len()).map(|(i, _)| i) else {
        site.problems.push("Pagination is on, but there is no index.html page to list the posts. (index.md does not work.)".into());
        return;
    };
    let visible: Vec<usize> = site
        .docs
        .get("posts")
        .map(|p| (0..p.len()).rev().filter(|i| !p[*i].data.get("hidden").is_some_and(Value::truthy)).collect())
        .unwrap_or_default();
    let total = visible.len().div_ceil(per_page);
    let first = site.pages[template].url.clone();
    let path = |n: usize| if n == 1 { first.clone() } else { format.replacen(":num", &n.to_string(), 1) };
    let mut extra = vec![];
    for n in 1..=total {
        let link = |n: Option<usize>| -> [Value; 2] { [n.map(Value::from).into(), n.map(|n| Value::from(path(n))).into()] };
        let [prev, prev_path] = link((n > 1).then(|| n - 1));
        let [next, next_path] = link((n < total).then(|| n + 1));
        // Positions only; rendering swaps in the posts themselves.
        let posts: Vec<Value> = visible.iter().skip((n - 1) * per_page).take(per_page).map(|i| Value::from(*i)).collect();
        let pager = Map::from_iter([
            ("page".to_string(), n.into()),
            ("per_page".to_string(), per_page.into()),
            ("posts".to_string(), posts.into()),
            ("total_posts".to_string(), visible.len().into()),
            ("total_pages".to_string(), total.into()),
            ("previous_page".to_string(), prev),
            ("previous_page_path".to_string(), prev_path),
            ("next_page".to_string(), next),
            ("next_page_path".to_string(), next_path),
        ]);
        if n == 1 {
            site.pages[template].paginator = pager.into();
        } else {
            let mut page = site.pages[template].clone();
            page.url = format!("{}/", path(n).trim_end_matches('/'));
            page.rel = join("", &format!("{}/index.html", path(n)));
            page.paginator = pager.into();
            extra.push(page);
        }
    }
    site.pages.extend(extra);
}

fn virtual_page(rel: &str, content: String, data: Vec<(&str, Value)>) -> Item {
    let rel = rel.trim_start_matches('/');
    Item {
        rel: rel.into(),
        ext: ext(rel),
        output_ext: ext(rel),
        url: format!("/{rel}"),
        content,
        data: data.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        write: true,
        ..Default::default()
    }
}

fn redirects(site: &mut Site) {
    if !site.layouts.contains_key("redirect") {
        let layout = crate::site::Layout { data: Map::new(), content: REDIRECT.into(), path: "_layouts/redirect.html".into() };
        site.layouts.insert("redirect".into(), layout);
    }
    let config: Value = site.config.map.clone().into();
    let target = |to: &str| {
        let to = if to.starts_with("http://") || to.starts_with("https://") { to.to_string() } else { absolute_url(&config, to) };
        re!(r#"[\s"'<>\\`{}\x00-\x1F\x7F]"#)
            .replace_all(&to, |c: &Captures| c[0].bytes().map(|b| format!("%{b:02X}")).collect::<String>())
            .into_owned()
    };
    let data = |from: &str, to: &str| {
        let js = serde_json::Value::from(to).to_string().replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026");
        let redirect = Map::from_iter([("from".into(), from.into()), ("to".into(), to.into()), ("to_js".into(), js.into())]);
        vec![("sitemap", false.into()), ("layout", "redirect".into()), ("permalink", from.into()), ("redirect", redirect.into())]
    };
    let mut json = Map::new();
    let mut pages = vec![];
    let mut problems = vec![];
    let docs = site.docs.values_mut().flatten().filter(|d| d.write);
    for item in docs.chain(site.pages.iter_mut()) {
        for from in item.data.get("redirect_from").map(Value::to_list).unwrap_or_default() {
            let from = format!("/{}", from.to_s().trim_start_matches('/'));
            let to = target(&item.url);
            json.insert(from.clone(), to.as_str().into());
            let mut page = virtual_page("redirect.html", String::new(), data(&from, &to));
            page.url = from;
            pages.push(page);
        }
        let to = item.data.get("redirect_to").map(Value::to_list).and_then(|l| l.first().map(Value::to_s)).filter(|t| !t.is_empty());
        let Some(to) = to else { continue };
        let scheme = re!(r"^[\x00-\x20]*([A-Za-z][A-Za-z0-9+.-]*):").captures(&to).map(|c| c[1].to_lowercase());
        if scheme.is_some_and(|s| s != "http" && s != "https") {
            problems.push(format!("{}: redirect_to '{to}' is not a web address, so it was ignored", item.rel));
            continue;
        }
        let to = target(&to);
        json.insert(item.url.clone(), to.as_str().into());
        for (k, v) in data(&item.url.clone(), &to) {
            item.data.insert(k.into(), v);
        }
        item.content.clear();
    }
    site.pages.extend(pages);
    site.problems.extend(problems);
    let want_json = !matches!(site.config.get("redirect_from").get("json"), Value::Bool(false));
    if want_json && !site.source.join("redirects.json").exists() {
        let text = Value::from(json).to_json().to_string();
        site.pages.push(virtual_page("redirects.json", text, vec![("layout", Value::Nil)]));
    }
}

/// Remove whitespace that follows any of `behind`. Template indentation, that
/// is; it must go before rendering, or it would end up in attributes.
fn minify(s: &str, behind: &[&str], keep_before_dash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(c) = s[i..].chars().next() {
        if c.is_whitespace() && behind.iter().any(|b| s[..i].ends_with(b)) {
            let run = s[i..].len() - s[i..].trim_start().len();
            let end = if keep_before_dash && s[i + run..].starts_with('-') { i + run - 1 } else { i + run };
            if end > i {
                i = end;
                if i < s.len() && s[i..].starts_with(char::is_whitespace) {
                    out.push(' ');
                    i += 1;
                }
                continue;
            }
        }
        out.push(c);
        i += c.len_utf8();
    }
    out
}

fn feeds(site: &mut Site) {
    static TEMPLATE: LazyLock<String> = LazyLock::new(|| minify(FEED, &[">", "}"], false));
    let config = site.config.get("feed").clone();
    if config.get("disable_in_development").truthy() && !site.production {
        return;
    }
    let mut collections = match config.get("collections") {
        Value::Array(a) => a.iter().map(|c| (c.to_s(), Value::Nil)).collect(),
        Value::Object(o) => (**o).clone(),
        _ => Map::new(),
    };
    let mut posts = collections.get("posts").and_then(|p| p.as_object().cloned()).unwrap_or_default();
    for key in ["path", "categories"] {
        if posts.get(key).is_none_or(Value::is_nil) {
            posts.insert(key.into(), config.get(key).clone());
        }
    }
    collections.insert("posts".into(), posts.into());
    let xsl = site.source.join("feed.xslt.xml").exists();
    let mut add = |path: String, collection: &str, category: Value, tag: Value| {
        if !site.source.join(path.trim_start_matches('/')).exists() {
            let data = vec![
                ("layout", Value::Nil),
                ("sitemap", false.into()),
                ("xsl", xsl.into()),
                ("collection", collection.into()),
                ("category", category),
                ("tags", tag),
            ];
            site.pages.push(virtual_page(&path, TEMPLATE.clone(), data));
        }
    };
    for (name, meta) in &collections {
        let prefix = if name == "posts" { "/feed".to_string() } else { format!("/feed/{name}") };
        for category in meta.get("categories").to_list().into_iter().filter(|c| !c.is_nil()) {
            add(format!("{prefix}/{}.xml", category.to_s()), name, category, Value::Nil);
        }
        let path = meta.get("path").as_str().map_or(format!("{prefix}.xml"), String::from);
        add(path, name, Value::Nil, Value::Nil);
    }
    let tags = config.get("tags");
    if tags.truthy() {
        let except = tags.get("except").to_list();
        let dir = tags.get("path").as_str().unwrap_or("/feed/by_tag/").to_string();
        let mut names: Vec<Value> = tags.get("only").to_list();
        if tags.get("only").is_nil() {
            names = site.docs.get("posts").into_iter().flatten().flat_map(|p| p.data["tags"].to_list()).collect();
        }
        let mut seen = vec![];
        for tag in names {
            if !seen.contains(&tag) && !except.contains(&tag) && re!(r"^[A-Za-z0-9_]+$").is_match(&tag.to_s()) {
                let path = format!("{dir}{}.xml", tag.to_s());
                if !site.source.join(path.trim_start_matches('/')).exists() {
                    let data = vec![
                        ("layout", Value::Nil),
                        ("sitemap", false.into()),
                        ("collection", "posts".into()),
                        ("category", Value::Nil),
                        ("tags", tag.clone()),
                    ];
                    site.pages.push(virtual_page(&path, TEMPLATE.clone(), data));
                }
                seen.push(tag);
            }
        }
    }
}

fn sitemap(site: &mut Site) {
    let taken = |site: &Site, url: &str| site.all_urls().any(|(_, u)| u == url);
    if !taken(site, "/sitemap.xml") {
        let files: Vec<Value> = site
            .statics
            .iter()
            .filter(|s| matches!(ext(&s.rel).as_str(), ".htm" | ".html" | ".xhtml" | ".pdf"))
            .map(|s| s.to_value())
            .collect();
        let xsl = taken(site, "/sitemap.xsl");
        let data = vec![("layout", Value::Nil), ("static_files", files.into()), ("xsl", xsl.into())];
        site.pages.push(virtual_page("sitemap.xml", minify(SITEMAP, &[">\n", "}"], false), data));
    }
    if !taken(site, "/robots.txt") {
        let text = "Sitemap: {{ \"sitemap.xml\" | absolute_url }}\n".to_string();
        site.pages.push(virtual_page("robots.txt", text, vec![("layout", Value::Nil)]));
    }
}

// Tags ----------------------------------------------------------------------

/// Tags that need no more than the template context.
pub fn tag(name: &str, args: &str, ctx: &mut Ctx) -> Result<String> {
    let args = args.trim();
    match name {
        "seo" => seo(args, ctx),
        "feed_meta" => {
            let site = ctx.lookup("site");
            let path = site.get("feed").get("path").as_str().unwrap_or("feed.xml").to_string();
            let title = [site.get("title"), site.get("name")].into_iter().find(|t| t.truthy()).map(Value::to_s);
            let title = title.map(|t| format!(" title=\"{}\"", escape_html(&t).replace("&#39;", "'"))).unwrap_or_default();
            let href = absolute_url(&site, &path);
            Ok(format!("<link type=\"application/atom+xml\" rel=\"alternate\" href=\"{href}\"{title} />"))
        }
        "gist" => {
            let mut words = args.split_whitespace();
            let mut arg = || {
                words.next().map(|w| match ctx.lookup(w) {
                    Value::Nil => w.to_string(),
                    v => v.to_s(),
                })
            };
            let id = arg().ok_or_else(|| anyhow!("The gist tag needs a gist id"))?;
            let file = arg().map(|f| format!("?file={f}")).unwrap_or_default();
            Ok(format!("<script src=\"https://gist.github.com/{}.js{}\"> </script>", escape_html(&id), escape_html(&file)))
        }
        "avatar" => {
            let args = render_args(args, ctx)?;
            let size = re!(r"(?i)\bsize=(\d+)\b").captures(&args).map_or("40".into(), |c| c[1].to_string());
            let user = match re!(r"\buser=([\w.]+)\b").captures(&args) {
                Some(c) => match ctx.eval(&crate::liquid::parse::expr(&c[1])) {
                    Value::Nil => c[1].to_string(),
                    v => v.to_s(),
                },
                None => args.split(' ').next().unwrap_or("").trim_start_matches('@').to_string(),
            };
            let user = escape_html(&user);
            let px: usize = size.parse().unwrap_or(40);
            let url = |scale: usize| format!("https://avatars.githubusercontent.com/{user}?v=3&s={}", px * scale);
            let set = (1..5).map(|s| format!("{} {s}x", url(s))).collect::<Vec<_>>().join(", ");
            let class = if px < 48 { "avatar avatar-small" } else { "avatar" };
            Ok(format!(
                "<img class=\"{class}\" alt=\"{user}\" width=\"{size}\" height=\"{size}\" data-proofer-ignore=\"true\" src=\"{}\" srcset=\"{set}\" />",
                url(1)
            ))
        }
        "github_edit_link" => {
            let gh = ctx.lookup("site").get("github").clone();
            let text = re!(r#"^["'](.*)["']$"#).captures(args).map(|c| c[1].to_string());
            let source = gh.get("source");
            let dir = source.get("path").to_s();
            let path = join(dir.trim_matches('/'), &ctx.lookup("page").get("path").to_s());
            let url = format!("{}/edit/{}/{path}", gh.get("repository_url").to_s(), source.get("branch").to_s());
            Ok(text.map_or(url.clone(), |t| format!("<a href=\"{url}\">{t}</a>")))
        }
        "octicon" => Ok(String::new()),
        "jekyll_version" => Ok(ctx.lookup("jekyll").get("version").to_s()),
        _ => bail!("Unknown tag '{name}'"),
    }
}

/// Tag arguments may themselves contain `{{ }}`.
pub fn render_args(args: &str, ctx: &mut Ctx) -> Result<String> {
    if !args.contains("{{") {
        return Ok(args.to_string());
    }
    ctx.render(&crate::liquid::parse(args)?)
}

fn first<'a>(options: &[&'a Value]) -> &'a Value {
    static NIL: Value = Value::Nil;
    options.iter().find(|v| v.truthy()).copied().unwrap_or(&NIL)
}

fn seo(args: &str, ctx: &mut Ctx) -> Result<String> {
    static TEMPLATE: LazyLock<Result<crate::liquid::Template>> =
        LazyLock::new(|| crate::liquid::parse(&minify(SEO, &["{", "}", ">\n", ",\n"], true)));
    let (site, page, paginator) = (ctx.lookup("site"), ctx.lookup("page"), ctx.lookup("paginator"));
    let host = ctx.host;
    let format = |v: &Value| -> Option<String> {
        let s = v.to_s();
        if s.trim().is_empty() {
            return None;
        }
        let s = strip_html(&host.markdown(&s)).split_whitespace().collect::<Vec<_>>().join(" ");
        (!s.is_empty()).then(|| crate::liquid::escape_once(&s))
    };
    const SEP: &str = " | ";
    let site_title = format(first(&[site.get("title"), site.get("name")]));
    let site_description = format(site.get("description"));
    let tagline = format(site.get("tagline")).or(site_description.clone());
    let page_title = match (format(page.get("title")), format(page.get("title_category"))) {
        (Some(t), Some(c)) if t != c => Some(t + SEP + &c),
        (t, c) => t.or(c).or(site_title.clone()),
    };
    let mut title = match (&site_title, &page_title) {
        (Some(s), Some(p)) if p != s => Some(format!("{p}{SEP}{s}")),
        (Some(s), _) if site_description.is_some() => Some(format!("{s}{SEP}{}", tagline.unwrap_or_default())),
        _ => page_title.clone().or(site_title.clone()),
    };
    let current = paginator.get("page").number().unwrap_or(0.0) as i64;
    if let Some(t) = title.as_mut().filter(|_| current > 1) {
        let message = site.get("seo_paginator_message").as_str().unwrap_or("Page %<current>s of %<total>s for ").to_string();
        *t = message.replace("%<current>s", &current.to_string()).replace("%<total>s", &paginator.get("total_pages").to_s()) + t;
    }

    let url = page.get("url").to_s();
    let home = re!(r"^/(about/)?(index.html?)?$").is_match(&url);
    let social = site.get("social");
    let seo = page.get("seo");
    let name = format(seo.get("name")).or_else(|| if home { format(social.get("name")).or(site_title.clone()) } else { None });
    let words = page.get("seo_description_max_words").number().unwrap_or(100.0) as usize;
    let description = format(first(&[page.get("description"), page.get("excerpt")])).or(site_description).map(|d| {
        let all: Vec<&str> = d.split_whitespace().collect();
        if all.len() > words { all[..words].join(" ") + "…" } else { d.clone() }
    });

    let authors = page.get("authors").as_array().and_then(|a| a.first().cloned()).unwrap_or_default();
    let author = [page.get("author"), &authors, site.get("author")].into_iter().find(|a| !a.to_s().is_empty()).cloned().unwrap_or_default();
    let mut author = match &author {
        Value::Object(o) => (**o).clone(),
        Value::Str(s) => {
            let mut m = Map::from_iter([("name".to_string(), author.clone())]);
            m.extend(site.get("data").get("authors").get(s).as_object().cloned().unwrap_or_default());
            m
        }
        _ => Map::new(),
    };
    let twitter = author.get("twitter").or(author.get("name")).and_then(|t| t.as_str()).map(|t| t.trim_start_matches('@').to_string());
    author.insert("twitter".into(), twitter.map(Value::from).into());

    let escape_uri = |s: &str| percent_encode(s, "-._~:/?#[]@!$&'()*+,;=%");
    let mut image = match page.get("image") {
        Value::Object(o) => (**o).clone(),
        Value::Str(s) => Map::from_iter([("path".to_string(), Value::Str(s.clone()))]),
        _ => Map::new(),
    };
    let raw = ["path", "facebook", "twitter"].iter().find_map(|k| image.get(*k).filter(|v| v.truthy()).cloned());
    if let Some(raw) = raw {
        let raw = raw.to_s();
        let full = if is_absolute(&raw) {
            raw
        } else if raw.starts_with('/') {
            absolute_url(&site, &raw)
        } else {
            let dir = if url.ends_with('/') { url.trim_end_matches('/') } else { dir_of(&url) };
            absolute_url(&site, &format!("{dir}/{raw}"))
        };
        image.shift_insert(0, "path".into(), escape_uri(&full).into());
    } else {
        image.clear();
    }

    let zone = crate::liquid::time::Zone(site.get("timezone").as_str().and_then(|z| z.parse().ok()));
    let now = site.get("time").as_time();
    let date = |v: &Value| now.and_then(|now| crate::liquid::time::to_time(v, zone, now)).map(|t| crate::liquid::time::xmlschema(&t));
    let published = date(page.get("date"));
    let modified = date(first(&[seo.get("date_modified"), page.get("last_modified_at"), page.get("date")]));
    let kind = match seo.get("type") {
        Value::Nil if home => "WebSite".to_string(),
        Value::Nil if page.get("date").truthy() => "BlogPosting".to_string(),
        Value::Nil => "WebPage".to_string(),
        k => k.to_s(),
    };
    let logo = Some(site.get("logo")).filter(|l| l.truthy()).map(|l| escape_uri(&absolute_url(&site, &l.to_s())));
    let canonical = match page.get("canonical_url").to_s() {
        c if c.is_empty() => re!(r"/index\.html$").replace(&absolute_url(&site, &url), "/").into_owned(),
        c => c,
    };
    let locale = first(&[page.get("locale"), site.get("locale"), page.get("lang"), site.get("lang")]);
    let locale = if locale.is_nil() { "en_US".to_string() } else { locale.to_s().replace('-', "_") };
    let opt = |s: &Option<String>| Value::from(s.as_ref().map(|s| Value::from(s.as_str())));
    let map = |l: Vec<(&str, Value)>| Value::from(l.into_iter().filter(|(_, v)| !v.is_nil()).map(|(k, v)| (k.to_string(), v)).collect::<Map>());

    let author_name = author.get("name").cloned().unwrap_or_default();
    let author_type = author.get("type").cloned().unwrap_or_default();
    let valid_author = author_type.is_nil() || ["Organization", "Person"].contains(&author_type.to_s().as_str());
    let ld_author = if author_name.is_nil() || !valid_author {
        Value::Nil
    } else {
        let kind = if author_type.is_nil() { "Person".into() } else { author_type };
        map(vec![("@type", kind), ("name", author_name.clone()), ("url", author.get("url").cloned().unwrap_or_default())])
    };
    let ld_image = match image.len() {
        0 => Value::Nil,
        1 => image["path"].clone(),
        _ => {
            let mut m = image.clone();
            let path = m.shift_remove("path").unwrap_or_default();
            m.insert("url".into(), path);
            m.insert("@type".into(), "imageObject".into());
            m.into()
        }
    };
    let publisher = logo.map(|l| {
        map(vec![
            ("@type", "Organization".into()),
            ("logo", map(vec![("@type", "ImageObject".into()), ("url", l.into())])),
            ("name", author_name.clone()),
        ])
    });
    let main = ["BlogPosting", "CreativeWork"]
        .contains(&kind.as_str())
        .then(|| map(vec![("@type", "WebPage".into()), ("@id", canonical.as_str().into())]));
    let links = if seo.get("links").truthy() { seo.get("links").clone() } else if home { social.get("links").clone() } else { Value::Nil };
    let json_ld = map(vec![
        ("@context", "https://schema.org".into()),
        ("@type", kind.into()),
        ("author", ld_author),
        ("dateModified", opt(&modified)),
        ("datePublished", opt(&published)),
        ("description", opt(&description)),
        ("headline", opt(&page_title)),
        ("image", ld_image),
        ("mainEntityOfPage", main.into()),
        ("name", opt(&name)),
        ("publisher", publisher.into()),
        ("sameAs", links),
        ("url", canonical.as_str().into()),
    ]);

    let off = |what: &str| args.to_lowercase().contains(&format!("{what}=false"));
    let tag = map(vec![
        ("version", "2.9.1".into()),
        ("title?", (title.is_some() && !off("title")).into()),
        ("title", opt(&title)),
        ("page_title", opt(&page_title)),
        ("site_title", opt(&site_title)),
        ("name", opt(&name)),
        ("description", opt(&description)),
        ("author", author.into()),
        ("image", if image.is_empty() { Value::Nil } else { image.into() }),
        ("page_locale", locale.into()),
        ("canonical?", (!off("canonical")).into()),
        ("canonical_url", canonical.into()),
        ("date_published", opt(&published)),
        ("date_modified", opt(&modified)),
        ("json_ld", json_ld),
    ]);
    let template = TEMPLATE.as_ref().map_err(|e| anyhow!("{e}"))?;
    ctx.with_var("seo_tag", tag, |ctx| ctx.render(template))
}

// After rendering ------------------------------------------------------------

/// Apply `f` to the text nodes of the body, outside the given elements.
fn body_text(html: &str, skip: &[&str], f: impl Fn(&str) -> String) -> String {
    let start = re!(r"(?s)<body(.*?)>").find(html).map_or(0, |m| m.end());
    let end = html[start..].find("</body>").map_or(html.len(), |e| start + e);
    let mut out = html[..start].to_string();
    let (mut depth, mut at) = (0usize, start);
    for m in re!(r"(?s)<!--.*?-->|</?([A-Za-z][\w-]*)[^>]*>").captures_iter(&html[start..end]) {
        let tag = m.get(0).unwrap();
        let text = &html[at..start + tag.start()];
        out.push_str(&if depth == 0 { f(text) } else { text.to_string() });
        out.push_str(tag.as_str());
        at = start + tag.end();
        if m.get(1).is_some_and(|n| skip.contains(&n.as_str().to_lowercase().as_str())) {
            match tag.as_str().starts_with("</") {
                true => depth = depth.saturating_sub(1),
                false if !tag.as_str().ends_with("/>") => depth += 1,
                false => {}
            }
        }
    }
    out.push_str(&if depth == 0 { f(&html[at..end]) } else { html[at..end].to_string() });
    out + &html[end..]
}

pub fn post_render(site: &Site, item: &Item, html: String) -> String {
    let mut html = html;
    if site.config.has_plugin("jekyll-mentions") && !matches!(item.data.get("jekyll-mentions"), Some(Value::Bool(false))) && html.contains('@') {
        let setting = item.data.get("jekyll-mentions").unwrap_or(site.config.get("jekyll-mentions"));
        let base = setting.as_str().or(setting.get("base_url").as_str()).unwrap_or("https://github.com").trim_end_matches('/').to_string();
        html = body_text(&html, &["pre", "code", "a", "style", "script"], |t| {
            re!(r"(^|[^A-Za-z0-9_/`@.])@([\w][\w-]*)\b")
                .replace_all(t, |c: &Captures| format!("{}<a href=\"{base}/{}\" class=\"user-mention\">@{}</a>", &c[1], &c[2], &c[2]))
                .into_owned()
        });
    }
    if site.config.has_plugin("jemoji") && html.contains(':') {
        static EMOJI: LazyLock<HashMap<&str, &str>> =
            LazyLock::new(|| include_str!("assets/emoji.txt").lines().filter_map(|l| l.split_once(' ')).collect());
        let root = site.config.get("emoji").get("src").as_str().unwrap_or("https://github.githubassets.com/images/icons/");
        let root = root.trim_end_matches('/').to_string();
        html = body_text(&html, &["pre", "code", "tt", "script", "style"], |t| {
            re!(r":([\w+-]+):")
                .replace_all(t, |c: &Captures| match EMOJI.get(&c[1]) {
                    Some(hex) => format!(
                        "<img class=\"emoji\" title=\":{0}:\" alt=\":{0}:\" src=\"{root}/emoji/unicode/{hex}.png\" height=\"20\" width=\"20\">",
                        &c[1]
                    ),
                    None => c[0].to_string(),
                })
                .into_owned()
        });
    }
    html
}

/// `site.github`, as far as it can be known without calling GitHub.
pub fn github(site: &Site) -> Value {
    let repo = site.config.str("repository");
    let repo = if repo.is_empty() { site.config.str("github_repo") } else { repo };
    let remote = remote_repo(&site.source);
    let Some((owner, name)) = repo.split_once('/').map(|(o, n)| (o.to_string(), n.to_string())).or(remote) else {
        return Map::from_iter([("environment".to_string(), Value::from("development"))]).into();
    };
    let user_page = name.to_lowercase() == format!("{}.github.io", owner.to_lowercase());
    let repo_url = format!("https://github.com/{owner}/{name}");
    let host = format!("{}.github.io", owner.to_lowercase());
    let url = if user_page { format!("https://{host}") } else { format!("https://{host}/{name}") };
    let s = |s: String| Value::from(s);
    let entries: Vec<(&str, Value)> = vec![
        // A drop in Ruby, so themes that ask for its size get nothing.
        ("size", Value::Nil),
        ("environment", "development".into()),
        ("hostname", "github.com".into()),
        ("pages_hostname", "github.io".into()),
        ("owner_name", s(owner.clone())),
        ("owner_url", s(format!("https://github.com/{owner}"))),
        ("owner_gravatar_url", s(format!("https://github.com/{owner}.png"))),
        ("owner", Map::from_iter([("login".to_string(), s(owner.clone())), ("html_url".to_string(), s(format!("https://github.com/{owner}")))]).into()),
        ("repository_nwo", s(format!("{owner}/{name}"))),
        ("repository_name", s(name.clone())),
        ("repository_url", s(repo_url.clone())),
        ("project_title", s(name.clone())),
        ("project_tagline", site.config.get("description").clone()),
        ("clone_url", s(format!("{repo_url}.git"))),
        ("issues_url", s(format!("{repo_url}/issues"))),
        ("releases_url", s(format!("{repo_url}/releases"))),
        ("wiki_url", s(format!("{repo_url}/wiki"))),
        ("zip_url", s(format!("{repo_url}/zipball/gh-pages"))),
        ("tar_url", s(format!("{repo_url}/tarball/gh-pages"))),
        ("url", s(url)),
        ("is_user_page", user_page.into()),
        ("is_project_page", (!user_page).into()),
        ("show_downloads", true.into()),
        ("build_revision", s(revision(&site.source).unwrap_or_default())),
        ("source", Map::from_iter([("branch".to_string(), s(branch(&site.source))), ("path".to_string(), "/".into())]).into()),
        ("public_repositories", Vec::new().into()),
        ("organization_members", Vec::new().into()),
        ("contributors", Vec::new().into()),
        ("releases", Vec::new().into()),
    ];
    entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<Map>().into()
}

fn git_file(source: &std::path::Path, name: &str) -> Option<String> {
    // The site may live in a subdirectory, such as docs/.
    source.ancestors().map(|d| d.join(".git")).find(|d| d.is_dir()).and_then(|d| std::fs::read_to_string(d.join(name)).ok())
}

/// `owner, name` from the `origin` remote.
pub fn remote_repo(source: &std::path::Path) -> Option<(String, String)> {
    let config = git_file(source, "config")?;
    let origin = config.split("[remote \"origin\"]").nth(1)?;
    let url = re!(r"(?m)^\s*url\s*=\s*(\S+)").captures(origin)?[1].to_string();
    re!(r"github\.com[:/]([\w.-]+)/([\w.-]+?)(?:\.git)?/?$").captures(&url).map(|c| (c[1].to_string(), c[2].to_string()))
}

pub fn branch(source: &std::path::Path) -> String {
    let head = git_file(source, "HEAD").unwrap_or_default();
    head.trim().strip_prefix("ref: refs/heads/").unwrap_or("main").to_string()
}

fn revision(source: &std::path::Path) -> Option<String> {
    let head = git_file(source, "HEAD")?;
    match head.trim().strip_prefix("ref: ") {
        // Git moves branches that have not changed for a while into one file.
        Some(r) => git_file(source, r).map(|s| s.trim().to_string()).or_else(|| {
            let packed = git_file(source, "packed-refs")?;
            packed.lines().filter_map(|l| l.split_once(' ')).find(|(_, name)| *name == r).map(|(id, _)| id.to_string())
        }),
        None => Some(head.trim().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minifies_like_the_gems() {
        assert_eq!(minify("<a>\n  <b>\n", &[">\n", "}"], false), "<a>\n<b>\n");
        assert_eq!(minify("{% x %}\n  y", &["}"], false), "{% x %}y");
        assert_eq!(minify("}\n -y", &["}"], true), "} -y");
    }

    #[test]
    fn finds_the_last_commit() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join(".git");
        std::fs::create_dir_all(git.join("refs/heads")).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(revision(dir.path()), None);
        std::fs::write(git.join("packed-refs"), "# pack-refs with: peeled\n12 refs/heads/main-2\n34 refs/heads/main\n").unwrap();
        assert_eq!(revision(&dir.path().join("docs")).as_deref(), Some("34"));
        std::fs::write(git.join("refs/heads/main"), "56\n").unwrap();
        assert_eq!(revision(dir.path()).as_deref(), Some("56"));
    }

    #[test]
    fn resolves_paths() {
        assert_eq!(join("docs/a", "../b.md"), "docs/b.md");
        assert_eq!(join("docs", "/b.md"), "b.md");
        assert_eq!(join("", "../../b.md"), "b.md");
    }

    #[test]
    fn body_text_leaves_code_and_head_alone() {
        let up = |s: &str| s.to_uppercase();
        assert_eq!(
            body_text("<head>a</head><body>b<code>c</code>d</body>", &["code"], up),
            "<head>a</head><body>B<code>c</code>D</body>"
        );
    }
}
