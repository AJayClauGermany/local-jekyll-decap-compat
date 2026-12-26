//! Finds the site's theme the way GitHub Pages would, without Ruby.

use crate::value::Map;
use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Theme versions that GitHub Pages pins.
const PINNED: &[(&str, &str)] = &[
    ("minima", "2.5.1"),
    ("jekyll-swiss", "1.0.0"),
    ("jekyll-theme-primer", "0.6.0"),
    ("jekyll-theme-architect", "0.2.0"),
    ("jekyll-theme-cayman", "0.2.0"),
    ("jekyll-theme-dinky", "0.2.0"),
    ("jekyll-theme-hacker", "0.2.0"),
    ("jekyll-theme-leap-day", "0.2.0"),
    ("jekyll-theme-merlot", "0.2.0"),
    ("jekyll-theme-midnight", "0.2.0"),
    ("jekyll-theme-minimal", "0.2.0"),
    ("jekyll-theme-modernist", "0.2.0"),
    ("jekyll-theme-slate", "0.2.0"),
    ("jekyll-theme-tactile", "0.2.0"),
    ("jekyll-theme-time-machine", "0.2.0"),
];

pub fn pinned() -> &'static [(&'static str, &'static str)] {
    PINNED
}

/// Shared between sites: `~/.cache/jekyll-local/themes` or the platform equivalent.
fn cache_dir() -> PathBuf {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    var("JEKYLL_LOCAL_CACHE")
        .or_else(|| var("LOCALAPPDATA").map(|d| d.join("jekyll-local")))
        .or_else(|| var("XDG_CACHE_HOME").map(|d| d.join("jekyll-local")))
        .or_else(|| var("HOME").map(|h| if cfg!(target_os = "macos") { h.join("Library/Caches/jekyll-local") } else { h.join(".cache/jekyll-local") }))
        .unwrap_or_else(|| std::env::temp_dir().join("jekyll-local"))
        .join("themes")
}

/// Themes shipped inside the release bundle, so common sites work offline.
fn bundled(dir_name: &str) -> Option<PathBuf> {
    let dir = crate::own_dir()?.join("themes").join(dir_name);
    dir.is_dir().then_some(dir)
}

/// The theme directory for a site, or `None` when it uses only its own files.
pub fn resolve(source: &Path, config: &Map) -> Result<Option<PathBuf>> {
    let text = |k: &str| config.get(k).map(|v| v.to_s()).filter(|s| !s.is_empty());
    if let Some(remote) = text("remote_theme") {
        return remote_theme(&remote).map(Some);
    }
    let Some(name) = text("theme") else { return Ok(None) };
    if !Regex::new(r"^[A-Za-z0-9][\w.-]*$")?.is_match(&name) {
        bail!("'{name}' is not a valid theme name");
    }
    let lock = fs::read_to_string(source.join("Gemfile.lock")).unwrap_or_default();
    let locked = Regex::new(&format!(r"(?m)^    {} \(([\w.]+)\)", regex::escape(&name)))?.captures(&lock).map(|c| c[1].to_string());
    let version = locked.or_else(|| PINNED.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string()));
    gem(&name, version).map(Some)
}

fn gem(name: &str, version: Option<String>) -> Result<PathBuf> {
    let version = match version {
        Some(v) => v,
        None => {
            let existing = newest_cached(name);
            let latest = get(&format!("https://rubygems.org/api/v1/versions/{name}/latest.json"))
                .and_then(|b| Ok(serde_json::from_slice::<serde_json::Value>(&b)?));
            match (latest, existing) {
                (Ok(j), _) => match j["version"].as_str() {
                    Some(v) if v != "unknown" => v.to_string(),
                    _ => bail!("There is no Jekyll theme called '{name}'"),
                },
                (Err(_), Some(dir)) => return Ok(dir),
                (Err(e), None) => return Err(e).context(format!("could not look up the theme '{name}'")),
            }
        }
    };
    let dir_name = format!("{name}-{version}");
    if let Some(dir) = bundled(&dir_name) {
        return Ok(dir);
    }
    let dir = cache_dir().join(&dir_name);
    if !dir.is_dir() {
        crate::info(&format!("Downloading theme {name} {version} (first time only)"));
        let gem = get(&format!("https://rubygems.org/downloads/{dir_name}.gem"))?;
        let mut outer = tar::Archive::new(&gem[..]);
        for entry in outer.entries()? {
            let entry = entry?;
            if entry.path()?.as_ref() == Path::new("data.tar.gz") {
                unpack(entry, &dir, 0)?;
                return Ok(dir);
            }
        }
        bail!("{dir_name}.gem has no contents");
    }
    Ok(dir)
}

fn newest_cached(name: &str) -> Option<PathBuf> {
    let re = Regex::new(&format!(r"^{}-\d[\w.]*$", regex::escape(name))).ok()?;
    let mut dirs: Vec<PathBuf> = fs::read_dir(cache_dir())
        .ok()?
        .flatten()
        .filter(|e| re.is_match(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
    dirs.sort_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok());
    dirs.pop()
}

/// `owner/repo` or `owner/repo@ref`, optionally as a full GitHub URL.
fn remote_theme(spec: &str) -> Result<PathBuf> {
    let c = Regex::new(r"^(?:https?://github\.com/)?([\w.-]+)/([\w.-]+?)(?:\.git)?(?:@([\w./-]+))?/?$")?
        .captures(spec.trim())
        .ok_or_else(|| anyhow!("remote_theme should look like 'owner/name', not '{spec}'"))?;
    let (owner, repo) = (&c[1], &c[2]);
    let reference = c.get(3).map_or("HEAD", |m| m.as_str());
    let dir = cache_dir().join("github").join(format!("{owner}-{repo}-{}", reference.replace('/', "-")));
    // Unpinned themes move; refresh them daily but keep working offline.
    let fresh = |d: &Path| {
        let age = fs::metadata(d).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        reference != "HEAD" || age.is_some_and(|a| a.as_secs() < 86_400)
    };
    if dir.is_dir() && fresh(&dir) {
        return Ok(dir);
    }
    crate::info(&format!("Downloading theme {owner}/{repo}"));
    match get(&format!("https://codeload.github.com/{owner}/{repo}/tar.gz/{reference}")) {
        Ok(bytes) => {
            let _ = fs::remove_dir_all(&dir);
            unpack(&bytes[..], &dir, 1)?;
            Ok(dir)
        }
        Err(e) if dir.is_dir() => {
            crate::warn(&format!("Using the cached copy of {owner}/{repo}: {e:#}"));
            Ok(dir)
        }
        Err(e) => Err(e),
    }
}

/// Extract regular files only, never outside `dest`.
fn unpack(gz: impl Read, dest: &Path, strip: usize) -> Result<()> {
    // Unique, as another process may be fetching the same theme.
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    let staging = dest.with_file_name(format!(".{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    for entry in tar::Archive::new(flate2::read::GzDecoder::new(gz)).entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let parts: Vec<_> = path.components().filter(|c| !matches!(c, Component::CurDir)).skip(strip).collect();
        if parts.is_empty() || !parts.iter().all(|c| matches!(c, Component::Normal(_))) {
            continue;
        }
        let target = staging.join(parts.iter().collect::<PathBuf>());
        fs::create_dir_all(target.parent().unwrap())?;
        let mut data = vec![];
        entry.read_to_end(&mut data)?;
        fs::write(target, data)?;
    }
    if let Err(e) = fs::rename(&staging, dest) {
        let _ = fs::remove_dir_all(&staging);
        if !dest.is_dir() {
            return Err(e.into());
        }
    }
    Ok(())
}

fn get(url: &str) -> Result<Vec<u8>> {
    let mut builder = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(60)).user_agent("jekyll-local");
    if let Some(proxy) = ["HTTPS_PROXY", "https_proxy"].iter().find_map(|k| std::env::var(k).ok()).filter(|p| !p.is_empty()) {
        builder = builder.proxy(ureq::Proxy::new(proxy)?);
    }
    let response = builder.build().get(url).call().map_err(|e| match e {
        ureq::Error::Status(404, _) => anyhow!("not found: {url}"),
        e => anyhow!("download failed: {e}"),
    })?;
    let mut body = vec![];
    response.into_reader().take(200 << 20).read_to_end(&mut body)?;
    Ok(body)
}
