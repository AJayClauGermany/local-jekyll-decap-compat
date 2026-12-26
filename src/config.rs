//! `_config.yml` with Jekyll's and GitHub Pages' defaults applied.

use crate::value::{deep_merge, Map, Value};
use crate::yaml;
use anyhow::{Context, Result};
use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};

const DEFAULTS: &str = r#"
collections_dir: ""
plugins_dir: _plugins
layouts_dir: _layouts
data_dir: _data
includes_dir: _includes
collections: {}
safe: true
include: [.htaccess]
exclude: [Gemfile, Gemfile.lock, node_modules, vendor/bundle/, vendor/cache/, vendor/gems/, vendor/ruby/, CNAME]
keep_files: [.git, .svn]
encoding: utf-8
markdown_ext: markdown,mkdown,mkdn,mkd,md
limit_posts: 0
future: true
unpublished: false
plugins: []
markdown: kramdown
highlighter: rouge
excerpt_separator: "\n\n"
permalink: date
paginate_path: /page:num
defaults: []
port: "4000"
host: 127.0.0.1
kramdown:
  auto_ids: true
  toc_levels: 1..6
  smart_quotes: lsquo,rsquo,ldquo,rdquo
  input: GFM
"#;

/// Plugins GitHub Pages always enables.
const GITHUB_PAGES_PLUGINS: &[&str] = &[
    "jekyll-coffeescript",
    "jekyll-gist",
    "jekyll-github-metadata",
    "jekyll-paginate",
    "jekyll-relative-links",
    "jekyll-optional-front-matter",
    "jekyll-readme-index",
    "jekyll-default-layout",
    "jekyll-titles-from-headings",
];

const JEKYLL_4_EXCLUDES: &[&str] = &[
    ".sass-cache",
    ".jekyll-cache",
    "gemfiles",
    "Gemfile",
    "Gemfile.lock",
    "node_modules",
    "vendor/bundle/",
    "vendor/cache/",
    "vendor/gems/",
    "vendor/ruby/",
];

pub struct Config {
    pub map: Map,
    /// Built by GitHub Pages itself, rather than by a Jekyll 4 Actions workflow.
    pub github_pages: bool,
}

impl Config {
    pub fn load(source: &Path, files: &[PathBuf], production: bool) -> Result<Config> {
        let mut user = Map::new();
        let default = [source.join("_config.yml"), source.join("_config.yaml")];
        let files: Vec<PathBuf> = if files.is_empty() {
            default.iter().filter(|p| p.is_file()).take(1).cloned().collect()
        } else {
            files.iter().map(|f| source.join(f)).collect()
        };
        for f in &files {
            let text = crate::read_text(f).with_context(|| format!("could not read {}", f.display()))?;
            let map = yaml::parse_map(&text)
                .with_context(|| format!("{} has a formatting problem", f.file_name().unwrap_or_default().to_string_lossy()))?;
            user = deep_merge(&user, &map);
        }
        let gemfile = fs::read_to_string(source.join("Gemfile")).unwrap_or_default();
        let github_pages = !uses_jekyll_4(source, &gemfile);
        let mut map = deep_merge(&yaml::parse_map(DEFAULTS)?, &user);

        let mut plugins: Vec<Value> = user.get("plugins").or(user.get("gems")).map(Value::to_word_list).unwrap_or_default();
        let mut add = |name: &str| {
            if !plugins.iter().any(|p| p.as_str() == Some(name)) {
                plugins.push(name.into());
            }
        };
        if github_pages {
            let fixed = "{math_engine: mathjax, syntax_highlighter: rouge, template: ''}";
            let kramdown = map["kramdown"].as_object().cloned().unwrap_or_default();
            map.insert("kramdown".into(), deep_merge(&kramdown, &yaml::parse_map(fixed)?).into());
            map.entry("theme".into()).or_insert_with(|| "jekyll-theme-primer".into());
            if user.contains_key("theme") {
                map.insert("theme".into(), user["theme"].clone());
            }
            GITHUB_PAGES_PLUGINS.iter().for_each(|p| add(p));
            if production {
                let compressed = Map::from_iter([("style".to_string(), "compressed".into())]);
                let sass = user.get("sass").and_then(|s| s.as_object().cloned()).unwrap_or_default();
                map.insert("sass".into(), deep_merge(&compressed, &sass).into());
            }
        } else {
            // Actions builds load whatever the Gemfile lists.
            let gem = Regex::new(r#"(?m)^\s*gem\s+["']((?:jekyll-|jemoji)[\w-]*)["']"#)?;
            gem.captures_iter(&gemfile).for_each(|c| add(&c[1]));
            // Jekyll 4 adds a site's own list to this one, older versions replace it.
            let mut exclude = user.get("exclude").map(Value::to_list).unwrap_or_default();
            exclude.extend(JEKYLL_4_EXCLUDES.iter().map(|&e| e.into()));
            map.insert("exclude".into(), exclude.into());
            if !user.contains_key("future") {
                map.insert("future".into(), false.into());
            }
        }
        map.insert("plugins".into(), plugins.into());

        // `collections: [a, b]` is shorthand for `{a: {}, b: {}}`.
        let mut collections = match map.get("collections") {
            Some(Value::Array(a)) => a.iter().map(|n| (n.to_s(), Map::new().into())).collect(),
            Some(Value::Object(o)) => o.iter().map(|(k, v)| (k.clone(), if v.is_nil() { Map::new().into() } else { v.clone() })).collect(),
            _ => Map::new(),
        };
        let mut posts = collections.shift_remove("posts").and_then(|p| p.as_object().cloned()).unwrap_or_default();
        posts.insert("output".into(), true.into());
        if !posts.contains_key("permalink") {
            posts.insert("permalink".into(), map["permalink"].clone());
        }
        collections.shift_insert(0, "posts".into(), posts.into());
        map.insert("collections".into(), collections.into());
        Ok(Config { map, github_pages })
    }

    pub fn get(&self, key: &str) -> &Value {
        static NIL: Value = Value::Nil;
        self.map.get(key).unwrap_or(&NIL)
    }

    pub fn str(&self, key: &str) -> String {
        self.get(key).to_s()
    }

    pub fn has_plugin(&self, name: &str) -> bool {
        self.get("plugins").as_array().is_some_and(|a| a.iter().any(|p| p.as_str() == Some(name)))
    }

    /// `baseurl` as `""` or `/path`.
    pub fn baseurl(&self) -> String {
        let b = self.str("baseurl");
        let b = b.trim_matches('/');
        if b.is_empty() { String::new() } else { format!("/{b}") }
    }

    pub fn markdown_exts(&self) -> Vec<String> {
        self.str("markdown_ext").split(',').map(|e| format!(".{}", e.trim().to_lowercase())).collect()
    }
}

fn uses_jekyll_4(source: &Path, gemfile: &str) -> bool {
    if gemfile.contains("github-pages") && !gemfile.lines().any(|l| l.contains("github-pages") && l.trim_start().starts_with('#')) {
        return false;
    }
    let lock = fs::read_to_string(source.join("Gemfile.lock")).unwrap_or_default();
    let four = |re: &str, text: &str| Regex::new(re).unwrap().is_match(text);
    if four(r"(?m)^    jekyll \(4", &lock) {
        return builds_with_actions(source);
    }
    four(r#"(?m)^\s*gem\s+["']jekyll["'].*\b4\b"#, gemfile) && builds_with_actions(source)
}

/// A Gemfile only matters on GitHub when a workflow builds the site.
fn builds_with_actions(source: &Path) -> bool {
    let Ok(dir) = fs::read_dir(source.join(".github/workflows")) else { return false };
    dir.flatten().any(|f| fs::read_to_string(f.path()).is_ok_and(|t| t.contains("jekyll build")))
}
