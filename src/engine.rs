//! Drives the stock Rustyll and Cobalt binaries.
//!
//! Both are used unmodified, as subprocesses, on a tiny throwaway site that
//! holds one file per piece of Markdown. Neither is linked in or patched, so
//! either can be upgraded, swapped or dropped without touching the rest.

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use crate::markdown;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Kind {
    Rustyll,
    Cobalt,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Rustyll, Kind::Cobalt];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Rustyll => "rustyll",
            Kind::Cobalt => "cobalt",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Engine {
    pub kind: Kind,
    pub path: PathBuf,
}

/// Look next to our own executable first (the release bundle), then on `PATH`.
pub fn find(kind: Kind) -> Option<Engine> {
    let file = format!("{}{}", kind.name(), std::env::consts::EXE_SUFFIX);
    let mut dirs: Vec<PathBuf> = std::env::var_os("JEKYLL_LOCAL_ENGINES").iter().flat_map(std::env::split_paths).collect();
    if let Some(dir) = crate::own_dir() {
        dirs.push(dir);
    }
    dirs.extend(std::env::var_os("PATH").iter().flat_map(std::env::split_paths));
    dirs.into_iter().map(|d| d.join(&file)).find(|p| p.is_file()).map(|path| Engine { kind, path })
}

impl Engine {
    pub fn version(&self) -> String {
        let out = Command::new(&self.path).arg("--version").output();
        let text = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
        text.split_whitespace().last().unwrap_or("unknown").to_string()
    }

    /// Render each source to HTML. `None` marks sources the engine failed on.
    fn render(&self, sources: &[String], work: &Path) -> Result<Vec<Option<String>>> {
        let (src, out) = (work.join("src"), work.join("out"));
        for dir in [&src, &out] {
            if dir.exists() {
                fs::remove_dir_all(dir)?;
            }
        }
        fs::create_dir_all(&src)?;
        let mut cmd = Command::new(&self.path);
        // Rustyll also reads the settings in the current directory, whatever it is told.
        cmd.current_dir(&src);
        match self.kind {
            Kind::Rustyll => {
                fs::write(src.join("_config.yml"), "title: x\n")?;
                cmd.args(["build", "--quiet", "--source"]).arg(&src).arg("--destination").arg(&out);
            }
            Kind::Cobalt => {
                fs::write(src.join("_cobalt.yml"), "site:\n  title: x\nsyntax_highlight:\n  enabled: false\n")?;
                cmd.arg("build").arg("--destination").arg(&out);
            }
        }
        for (i, s) in sources.iter().enumerate() {
            let front = match self.kind {
                Kind::Rustyll => "layout: null\n".to_string(),
                Kind::Cobalt => format!("title: x\ntemplated: false\npermalink: /d{i}.html\n"),
            };
            fs::write(src.join(format!("d{i}.md")), format!("---\n{front}---\n{s}\n"))?;
        }
        let result = cmd.output().with_context(|| format!("could not start {}", self.path.display()))?;
        let pages: Vec<_> = (0..sources.len()).map(|i| fs::read_to_string(out.join(format!("d{i}.html"))).ok()).collect();
        // Ctrl+C can come at any time, so do not leave much behind.
        let _ = fs::remove_dir_all(&src).and(fs::remove_dir_all(&out));
        if pages.iter().all(Option::is_none) {
            let said = [result.stdout, result.stderr].concat();
            bail!("{} rendered nothing: {}", self.kind.name(), String::from_utf8_lossy(&said).trim());
        }
        Ok(pages)
    }
}

/// Renders Markdown through the preferred engine, falling back per document.
pub struct Renderer {
    engines: Vec<Engine>,
    /// Outside of the site: Rustyll leaves out what `.gitignore` lists.
    work: tempfile::TempDir,
    opts: Mutex<markdown::Options>,
    cache: Mutex<HashMap<String, String>>,
    lock: Mutex<()>,
}

impl Renderer {
    pub fn new(prefer: Option<Kind>) -> Result<Self> {
        let engines: Vec<Engine> = match prefer {
            Some(k) => find(k).into_iter().collect(),
            None => Kind::ALL.into_iter().filter_map(find).collect(),
        };
        if engines.is_empty() {
            let wanted = prefer.map_or("rustyll or cobalt".to_string(), |k| k.name().to_string());
            bail!("Could not find {wanted}. Use a release bundle, which includes both, or put one on your PATH.");
        }
        let work = tempfile::Builder::new().prefix("jekyll-local-").tempdir().context("could not create a temporary folder")?;
        Ok(Renderer { engines, work, opts: Default::default(), cache: Default::default(), lock: Mutex::new(()) })
    }

    pub fn set_options(&self, opts: markdown::Options) {
        let mut current = self.opts.lock().unwrap();
        if *current != opts {
            *current = opts;
            self.cache.lock().unwrap().clear();
        }
    }

    /// Cached HTML for `text`, if it has been rendered already.
    pub fn get(&self, text: &str) -> Option<String> {
        if text.trim().is_empty() {
            return Some(String::new());
        }
        self.cache.lock().unwrap().get(text).cloned()
    }

    /// Render everything in `texts` that is not cached yet, in one engine run.
    pub fn fill(&self, texts: impl IntoIterator<Item = String>) -> Result<()> {
        let _one_at_a_time = self.lock.lock().unwrap();
        let mut todo: Vec<String> = texts.into_iter().filter(|t| self.get(t).is_none()).collect();
        todo.sort();
        todo.dedup();
        if todo.is_empty() {
            return Ok(());
        }
        let opts = self.opts.lock().unwrap().clone();
        let prepared: Vec<_> = todo.iter().map(|t| markdown::prepare(t, &opts)).collect();
        let mut html: Vec<Option<String>> =
            prepared.iter().map(|p| p.source.trim().is_empty().then(String::new)).collect();
        let mut last_error = None;
        for engine in &self.engines {
            let missing: Vec<usize> = (0..html.len()).filter(|i| html[*i].is_none()).collect();
            if missing.is_empty() {
                break;
            }
            let sources: Vec<String> = missing.iter().map(|i| prepared[*i].source.clone()).collect();
            match engine.render(&sources, self.work.path()) {
                Ok(pages) => {
                    for (i, page) in missing.into_iter().zip(pages) {
                        // An engine that loses content is treated as having failed.
                        html[i] = page.filter(|p| !p.trim().is_empty());
                    }
                }
                Err(e) => {
                    crate::warn(&format!("{e:#}"));
                    last_error = Some(e);
                }
            }
        }
        let mut cache = self.cache.lock().unwrap();
        for ((text, p), html) in todo.into_iter().zip(prepared).zip(html) {
            let Some(html) = html else {
                if let Some(e) = last_error {
                    return Err(e);
                }
                bail!("No engine could render this Markdown:\n{}", text.chars().take(300).collect::<String>());
            };
            cache.insert(text, markdown::finish(p, &html));
        }
        Ok(())
    }
}
