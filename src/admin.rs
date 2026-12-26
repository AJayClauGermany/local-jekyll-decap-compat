//! Runs a site's Decap CMS admin page on Sveltia CMS, against local files.
//!
//! The site's own files stay as they are, so GitHub Pages keeps serving Decap.
//! Only what the preview sends to the browser is adjusted.

use crate::plugins;
use crate::render::{Content, Output};
use crate::site::{decode, dir_of};
use anyhow::Result;
use regex::Regex;
use serde_json::json;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const SHIM: &str = include_str!("assets/admin-shim.js");

/// The version releases come with.
pub fn sveltia_version() -> &'static str {
    include_str!("../versions.env").lines().find_map(|l| l.strip_prefix("SVELTIA=")).expect("versions.env lists Sveltia").trim()
}

static CMS_SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<script\b[^>]*\bsrc\s*=\s*["']?[^"'>]*(?:decap-cms|netlify-cms|sveltia-cms)[^"'>]*["']?[^>]*>\s*</script>"#).unwrap()
});
/// Netlify's login widget has nothing to log in to here.
static IDENTITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<script\b[^>]*\bsrc\s*=\s*["']?[^"'>]*netlify-identity[^"'>]*["']?[^>]*>\s*</script>"#).unwrap());
static CONFIG_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<link\b[^>]*\bcms-config-url\b[^>]*>"#).unwrap());

pub fn is_admin_page(html: &str) -> bool {
    CMS_SCRIPT.is_match(html)
}

/// The admin pages of a site, and the CMS settings each of them loads.
pub fn find(output: &Output, baseurl: &str) -> (Vec<String>, Vec<String>) {
    let (mut pages, mut configs) = (vec![], vec![]);
    for (dest, content) in output.files.iter().filter(|(d, _)| d.ends_with(".html")) {
        let html = match content {
            Content::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
            Content::Disk(p) => fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default(),
        };
        if !is_admin_page(&html) {
            continue;
        }
        pages.push(dest.clone());
        let href = CONFIG_LINK.find(&html).and_then(|l| {
            let href = Regex::new(r#"(?i)\bhref\s*=\s*["']?([^"'\s>]+)"#).unwrap();
            href.captures(l.as_str()).map(|c| c[1].to_string())
        });
        configs.push(match href {
            Some(h) => plugins::join(dir_of(dest), h.strip_prefix(baseurl).unwrap_or(&h)),
            None => plugins::join(dir_of(dest), "config.yml"),
        });
    }
    (pages, configs)
}

/// The directory that CMS paths start from: the repository, if there is one.
pub fn root(source: &Path) -> PathBuf {
    source.ancestors().find(|d| d.join(".git").exists()).unwrap_or(source).to_path_buf()
}

/// Sveltia CMS from the release bundle.
pub fn bundled() -> Option<PathBuf> {
    let beside = crate::own_dir().map(|d| d.join("sveltia"));
    let set = std::env::var_os("JEKYLL_LOCAL_CMS").map(PathBuf::from);
    set.into_iter().chain(beside).find(|d| d.join("sveltia-cms.js").is_file())
}

pub fn page(html: &str, token: &str, root: &Path) -> String {
    let name = root.file_name().map_or("site".into(), |n| n.to_string_lossy().into_owned());
    // `<` could end the script early.
    let settings = json!({ "token": token, "name": name }).to_string().replace('<', "\\u003c");
    let cms = match bundled() {
        Some(_) => "/_local/sveltia/sveltia-cms.js".to_string(),
        None => format!("https://unpkg.com/@sveltia/cms@{}/dist/sveltia-cms.js", sveltia_version()),
    };
    let scripts = format!("<script>window.jekyllLocal = {settings};\n{SHIM}</script>\n<script src=\"{cms}\"></script>");
    let html = IDENTITY.replace_all(html, "");
    let mut first = true;
    CMS_SCRIPT
        .replace_all(&html, |_: &regex::Captures| if std::mem::take(&mut first) { scripts.clone() } else { String::new() })
        .into_owned()
}

/// The CMS settings, adjusted for local editing with Sveltia.
pub fn config(text: &str, source: &Path) -> String {
    let mut text = backend(text, source);
    // Decap leaves empty fields out. Sveltia writes them down unless told
    // otherwise, and an empty date stops Jekyll.
    if !text.lines().any(|l| l.starts_with("output:")) {
        text.push_str("\noutput: {\"omit_empty_optional_fields\": true}\n");
    }
    text
}

/// Local editing needs a backend that Sveltia knows, even though it is never
/// contacted. Anything else, such as `git-gateway`, is swapped for one.
fn backend(text: &str, source: &Path) -> String {
    let backend = crate::yaml::parse_map(text).ok().and_then(|m| m.get("backend").cloned()).unwrap_or_default();
    let known = matches!(backend.get("name").to_s().as_str(), "github" | "gitlab" | "gitea") && backend.get("repo").truthy();
    if known {
        return text.to_string();
    }
    let repo = plugins::remote_repo(source).map_or("local/site".to_string(), |(o, r)| format!("{o}/{r}"));
    let branch = Some(backend.get("branch").to_s()).filter(|b| !b.is_empty()).unwrap_or_else(|| plugins::branch(source));
    let mut out = format!("backend: {}\n", json!({ "name": "github", "repo": repo, "branch": branch }));
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("backend:") {
            inside = true;
            continue;
        }
        if inside && !line.is_empty() && !line.starts_with([' ', '\t', '#']) {
            inside = false;
        }
        if !inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

pub struct Reply {
    pub status: u16,
    pub kind: &'static str,
    pub body: Vec<u8>,
    pub modified: Option<u128>,
}

fn reply(status: u16, kind: &'static str, body: impl Into<Vec<u8>>) -> Reply {
    Reply { status, kind, body: body.into(), modified: None }
}

fn from_io(e: io::Error, path: &str) -> Reply {
    match e.kind() {
        io::ErrorKind::NotFound => reply(404, "text/plain", format!("{path} does not exist")),
        _ => reply(500, "text/plain", format!("{path}: {e}")),
    }
}

/// Where a path from the browser points, or `None` when it is off limits:
/// anything outside the repository, and git's own files, since writing those
/// could make git run commands.
fn locate(root: &Path, path: &str) -> Option<PathBuf> {
    let mut out = root.to_path_buf();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        // Windows ignores case and trailing dots and spaces, and has short names.
        let plain = part.trim_end_matches(['.', ' ']).to_lowercase();
        let git = plain == ".git" || plain.starts_with("git~");
        if plain.is_empty() || git || part.contains(['\\', ':', '\0']) {
            return None;
        }
        out.push(part);
    }
    // Links must not lead out either.
    let real = out.ancestors().find(|a| a.exists())?.canonicalize().ok()?;
    let base = root.canonicalize().ok()?;
    let inner = real.strip_prefix(&base).ok()?;
    let in_git = inner.components().any(|c| c.as_os_str().eq_ignore_ascii_case(".git"));
    (!in_git).then_some(out)
}

/// One file operation from the shim.
pub fn files(root: &Path, op: &str, query: &dyn Fn(&str) -> Option<String>, body: &[u8]) -> Reply {
    let path = query("path").unwrap_or_default();
    let kind = query("kind").unwrap_or_default();
    // The CMS only wants to see that this is a repository.
    if op == "get" && path == ".git" && kind == "directory" {
        return reply(200, "text/plain", "");
    }
    let forbidden = || reply(403, "text/plain", format!("{path} cannot be changed from here"));
    let Some(target) = locate(root, &path) else { return forbidden() };
    let done = |r: io::Result<()>| r.map_or_else(|e| from_io(e, &path), |_| reply(200, "text/plain", ""));
    match op {
        "list" => match fs::read_dir(&target) {
            Ok(dir) => {
                let mut list: Vec<_> = dir
                    .flatten()
                    .filter(|e| !e.file_name().eq_ignore_ascii_case(".git"))
                    .map(|e| (e.file_name().to_string_lossy().into_owned(), if e.path().is_dir() { "directory" } else { "file" }))
                    .collect();
                list.sort();
                let list: Vec<_> = list.into_iter().map(|(name, kind)| json!({ "name": name, "kind": kind })).collect();
                reply(200, "application/json", serde_json::Value::from(list).to_string())
            }
            Err(e) => from_io(e, &path),
        },
        "get" => {
            let (is_dir, is_file) = (target.is_dir(), target.is_file());
            if (kind == "directory" && is_file) || (kind == "file" && is_dir) {
                return reply(409, "text/plain", format!("{path} is not a {kind}"));
            }
            if is_dir || is_file {
                return reply(200, "text/plain", "");
            }
            match (query("create").is_some(), kind.as_str()) {
                (false, _) => reply(404, "text/plain", format!("{path} does not exist")),
                (true, "directory") => done(fs::create_dir_all(&target)),
                (true, _) => done(fs::write(&target, "")),
            }
        }
        "read" => match fs::read(&target) {
            Ok(bytes) => {
                let modified = fs::metadata(&target).and_then(|m| m.modified()).ok();
                let modified = modified.and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis());
                Reply { status: 200, kind: crate::serve::mime(&path), body: bytes, modified }
            }
            Err(e) => from_io(e, &path),
        },
        "write" => done(save(&target, body)),
        "move" => match query("to").and_then(|to| locate(root, &to)) {
            Some(to) => done(fs::rename(&target, to)),
            None => forbidden(),
        },
        "remove" if target == root => forbidden(),
        "remove" if target.is_dir() && query("recursive").is_some() => done(fs::remove_dir_all(&target)),
        "remove" if target.is_dir() => done(fs::remove_dir(&target)),
        "remove" => done(fs::remove_file(&target)),
        _ => reply(404, "text/plain", "Unknown operation"),
    }
}

/// Write in one step, so nothing is lost if the computer stops half way.
fn save(target: &Path, body: &[u8]) -> io::Result<()> {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let temporary = target.with_file_name(format!(".{name}.saving"));
    fs::write(&temporary, body)?;
    fs::rename(&temporary, target).inspect_err(|_| drop(fs::remove_file(&temporary)))
}

/// Files of the CMS itself. It loads parts of itself on demand.
pub fn cms_file(path: &str) -> Result<Option<Vec<u8>>> {
    let Some(dir) = bundled() else { return Ok(None) };
    let file = dir.join(plugins::join("", &decode(path)));
    Ok(if file.is_file() { Some(fs::read(file)?) } else { None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_unsupported_backends_only() {
        let dir = tempfile::tempdir().unwrap();
        let text = "# note\nbackend:\n  name: git-gateway\n  branch: main\n\nmedia_folder: images\ncollections: []\n";
        let out = config(text, dir.path());
        assert!(out.starts_with("backend: {\"name\":\"github\",\"repo\":\"local/site\",\"branch\":\"main\"}\n"), "{out}");
        assert!(out.contains("\nmedia_folder: images\n") && !out.contains("git-gateway"), "{out}");
        let github = "backend:\n  name: github\n  repo: a/b\n";
        assert!(config(github, dir.path()).starts_with(github));
        assert_eq!(config("output: {}\nbackend: {name: gitlab, repo: x}", dir.path()).matches("output").count(), 1);
    }

    #[test]
    fn replaces_the_cms_script() {
        let html = r#"<script src="https://identity.netlify.com/v1/netlify-identity-widget.js"></script><script src="https://unpkg.com/decap-cms@^3.0.0/dist/decap-cms.js"></script><script>x</script>"#;
        assert!(is_admin_page(html));
        let out = page(html, "t<", Path::new("/a/b"));
        assert!(!out.contains("decap-cms") && !out.contains("netlify-identity") && out.contains("<script>x</script>"));
        assert!(out.contains(r#""token":"t\u003c""#));
    }

    #[test]
    fn keeps_to_the_repository() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(".git/hooks")).unwrap();
        for bad in ["../x", "a/../../x", ".git/config", ".GIT/hooks/x", ".git./x", "git~1/x", "a\\b", "C:/x", ".git::$INDEX_ALLOCATION/x"] {
            assert!(locate(root, bad).is_none(), "{bad}");
        }
        for good in ["_posts/a.md", ".gitignore", ".github/x.yml", ""] {
            assert!(locate(root, good).is_some(), "{good}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", root.join("out")).unwrap();
            std::os::unix::fs::symlink(root.join(".git"), root.join("inside")).unwrap();
            assert!(locate(root, "out/passwd").is_none());
            assert!(locate(root, "inside/config").is_none());
        }
    }

    #[test]
    fn file_operations() {
        let dir = tempfile::tempdir().unwrap();
        let run = |op: &str, args: &[(&str, &str)], body: &str| {
            let args: Vec<(String, String)> = args.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            files(dir.path(), op, &|k| args.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()), body.as_bytes())
        };
        assert_eq!(run("get", &[("path", "_posts"), ("kind", "directory")], "").status, 404);
        assert_eq!(run("get", &[("path", "_posts"), ("kind", "directory"), ("create", "1")], "").status, 200);
        assert_eq!(run("write", &[("path", "_posts/a.md")], "hi").status, 200);
        assert_eq!(run("read", &[("path", "_posts/a.md")], "").body, b"hi");
        assert_eq!(run("get", &[("path", "_posts/a.md"), ("kind", "directory")], "").status, 409);
        assert_eq!(run("move", &[("path", "_posts/a.md"), ("to", "_posts/b.md")], "").status, 200);
        assert_eq!(run("list", &[("path", "_posts")], "").body, br#"[{"name":"b.md","kind":"file"}]"#);
        assert_eq!(run("remove", &[("path", "")], "").status, 403);
        assert_eq!(run("remove", &[("path", "_posts/b.md")], "").status, 200);
        assert_eq!(run("write", &[("path", ".git/hooks/pre-commit")], "x").status, 403);
    }
}
