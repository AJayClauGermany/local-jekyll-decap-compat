//! The local preview: builds in memory, rebuilds on changes, serves on localhost.

use crate::engine::Renderer;
use crate::liquid::escape_html;
use crate::render::{self, Content, Output};
use crate::site::{decode, Options, Site};
use crate::http::{self, Request, Response};
use crate::{admin, info, warn};
use anyhow::{anyhow, Result};
use notify::{RecursiveMode, Watcher};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, RwLock};
use std::time::{Duration, Instant};

const RELOAD: &str = include_str!("assets/reload.js");

#[derive(Default)]
struct State {
    output: Output,
    baseurl: String,
    /// CMS settings files, relative to the output.
    configs: Vec<String>,
    pages: Vec<String>,
    version: u64,
}

struct Preview {
    source: PathBuf,
    root: PathBuf,
    port: u16,
    token: String,
    /// Differs between runs, so open pages notice a restart.
    run: u32,
    state: RwLock<State>,
}

pub struct Settings {
    pub source: PathBuf,
    pub port: u16,
    pub open: bool,
    pub options: Options,
}

pub fn run(settings: Settings, renderer: Renderer) -> Result<()> {
    // The next few ports will do as well, if something else has this one.
    let (listeners, port) = (0..20)
        .filter_map(|i| settings.port.checked_add(i))
        .find_map(|p| http::listen(p).ok().map(|l| (l, p)))
        .ok_or_else(|| anyhow!("Could not open port {}. Try another one with --port.", settings.port))?;
    let mut options = settings.options;
    options.url = Some(format!("http://localhost:{port}"));

    let root = admin::root(&settings.source);
    let preview = Arc::new(Preview {
        source: settings.source,
        root,
        port,
        token: format!("{:032x}", rand::random::<u128>()),
        run: rand::random(),
        state: Default::default(),
    });
    let (changed, changes) = mpsc::channel::<()>();
    let source = preview.source.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if !matches!(event.kind, notify::EventKind::Access(_)) && event.paths.iter().any(|p| matters(&source, p)) {
            let _ = changed.send(());
        }
    })?;
    // Watch before building, so nothing is missed in between.
    watcher.watch(&preview.source, RecursiveMode::Recursive)?;
    preview.rebuild(&options, &renderer);

    let answers = preview.clone();
    http::serve(listeners, Arc::new(move |request| answers.answer(&request)));
    let home = format!("http://localhost:{port}{}/", preview.state.read().unwrap().baseurl);
    info(&format!("\n  Your site:  {home}"));
    for page in &preview.state.read().unwrap().pages {
        info(&format!("  Editor:     {home}{}", page.strip_suffix("index.html").unwrap_or(page)));
    }
    info("\n  Changes show up by themselves. To stop, press Ctrl+C or close this window.\n");
    if settings.open {
        open(&home);
    }
    while changes.recv().is_ok() {
        // Editors and git touch many files at once; wait until they are done.
        while changes.recv_timeout(Duration::from_millis(150)).is_ok() {}
        preview.rebuild(&options, &renderer);
    }
    Ok(())
}

/// Whether a change to this file can change the site.
fn matters(source: &Path, path: &Path) -> bool {
    let rel = path.strip_prefix(source).unwrap_or(path);
    let ignored = |n: &str| matches!(n, ".git" | "_site" | "node_modules" | ".jekyll-cache" | ".sass-cache" | ".DS_Store");
    !rel.components().any(|c| ignored(&c.as_os_str().to_string_lossy())) && !rel.to_string_lossy().ends_with(".saving")
}

fn open(url: &str) {
    let mut command = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        std::process::Command::new("explorer")
    } else {
        std::process::Command::new("xdg-open")
    };
    let quiet = std::process::Stdio::null;
    // Without a desktop there is no browser, and the address is on screen.
    let _ = command.arg(url).stdout(quiet()).stderr(quiet()).spawn();
}

impl Preview {
    fn rebuild(&self, options: &Options, renderer: &Renderer) {
        let started = Instant::now();
        let built = Site::read(&self.source, options, renderer).and_then(|s| Ok((render::build(&s, renderer)?, s.config.baseurl())));
        let mut state = self.state.write().unwrap();
        state.version += 1;
        match built {
            Ok((output, baseurl)) => {
                output.warnings.iter().for_each(|w| warn(w));
                output.errors.iter().for_each(|e| info(&format!("Error: {e}")));
                info(&format!("Built {} files in {:.1}s", output.files.len(), started.elapsed().as_secs_f32()));
                (state.pages, state.configs) = admin::find(&output, &baseurl);
                state.baseurl = baseurl;
                state.output = output;
            }
            Err(e) => {
                // Keep showing the last good version, with the problem on top.
                let message = format!("{e:#}");
                info(&format!("Error: {message}"));
                state.output.errors = vec![message];
            }
        }
    }

    fn answer(&self, request: &Request) -> Response {
        self.respond(request).unwrap_or_else(|e| Response::new(500, "text/plain; charset=utf-8", format!("{e:#}")))
    }

    fn respond(&self, request: &Request) -> Result<Response> {
        // Other websites must not reach the preview through a domain of theirs.
        let ours = |host: &str| ["localhost", "127.0.0.1", "[::1]"].iter().any(|h| host == format!("{h}:{}", self.port));
        if !request.header("Host").is_some_and(ours) {
            return Ok(Response::new(403, "text/plain", format!("Open this site at http://localhost:{}", self.port)));
        }
        let (path, query) = request.url.split_once('?').unwrap_or((&request.url, ""));
        if let Some(op) = path.strip_prefix("/_local/fs/") {
            let origin = request.header("Origin").is_none_or(|o| o.strip_prefix("http://").is_some_and(ours));
            let token = request.header("X-Local-Token").is_some_and(|t| t == self.token);
            if request.method != "POST" || !origin || !token {
                return Ok(Response::new(403, "text/plain", "The preview was restarted. Reload this page to go on."));
            }
            let args: Vec<(String, String)> =
                query.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.to_string(), decode(v))).collect();
            let r = admin::files(&self.root, op, &|k| args.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()), &request.body);
            let response = Response::new(r.status, r.kind, r.body);
            return Ok(match r.modified {
                Some(m) => response.with("X-Modified", m),
                None => response,
            });
        }
        if path == "/_local/version" {
            return Ok(Response::new(200, "text/plain", format!("{}-{}", self.run, self.state.read().unwrap().version)));
        }
        if let Some(file) = path.strip_prefix("/_local/sveltia/") {
            return Ok(match admin::cms_file(file)? {
                Some(bytes) => Response::new(200, mime(file), bytes).with("Cache-Control", "max-age=3600"),
                None => Response::new(404, "text/plain", "Not found"),
            });
        }
        self.site(path)
    }

    fn site(&self, path: &str) -> Result<Response> {
        let state = self.state.read().unwrap();
        let path = decode(path);
        let Some(local) = path.strip_prefix(&state.baseurl).filter(|p| p.starts_with('/')) else {
            if path == "/" || path == state.baseurl {
                return Ok(redirect(&format!("{}/", state.baseurl)));
            }
            return self.missing(&state);
        };
        let local = local.trim_start_matches('/');
        let files = &state.output.files;
        // GitHub Pages also finds /about for about.html.
        let candidates =
            if local.is_empty() || local.ends_with('/') { vec![format!("{local}index.html")] } else { vec![local.to_string(), format!("{local}.html")] };
        for dest in candidates {
            if let Some(content) = files.get(&dest) {
                return self.send(200, &dest, content, &state);
            }
        }
        if files.contains_key(&format!("{local}/index.html")) {
            return Ok(redirect(&format!("{}/{}/", state.baseurl, crate::liquid::percent_encode(local, "-._~/"))));
        }
        self.missing(&state)
    }

    fn missing(&self, state: &State) -> Result<Response> {
        if let Some(content) = state.output.files.get("404.html") {
            return self.send(404, "404.html", content, state);
        }
        let home = format!("{}/", state.baseurl);
        let html = format!("<!DOCTYPE html><title>Not found</title><h1>Page not found</h1><p><a href=\"{home}\">Go to the start page</a></p>");
        self.send(404, "404.html", &Content::Bytes(html.into_bytes().into()), state)
    }

    fn send(&self, status: u16, dest: &str, content: &Content, state: &State) -> Result<Response> {
        let bytes = match content {
            Content::Bytes(b) => b.to_vec(),
            Content::Disk(p) => fs::read(p)?,
        };
        if state.configs.iter().any(|c| c == dest) {
            let text = admin::config(&String::from_utf8_lossy(&bytes), &self.source);
            return Ok(Response::new(status, "text/yaml; charset=utf-8", text));
        }
        if !dest.ends_with(".html") {
            return Ok(Response::new(status, mime(dest), bytes));
        }
        let html = String::from_utf8_lossy(&bytes);
        if state.pages.iter().any(|p| p == dest) {
            // No automatic reloads here: they would throw away unsaved work.
            return Ok(Response::new(status, mime(dest), admin::page(&html, &self.token, &self.root)));
        }
        let mut extra = format!("<script>{RELOAD}</script>");
        if !state.output.errors.is_empty() {
            extra.push_str(&banner(&state.output.errors));
        }
        let at = html.rfind("</body>").unwrap_or(html.len());
        Ok(Response::new(status, mime(dest), format!("{}{extra}{}", &html[..at], &html[at..])))
    }
}

fn banner(errors: &[String]) -> String {
    let list: String = errors.iter().map(|e| format!("<li>{}</li>", escape_html(e))).collect();
    format!(
        "<div style=\"position:fixed;z-index:2147483647;left:0;right:0;bottom:0;max-height:50vh;overflow:auto;padding:12px 20px;background:#900;color:#fff;font:15px/1.5 sans-serif;text-align:left\"><strong>GitHub Pages would not be able to build this site:</strong><ul style=\"margin:6px 0 0 20px;white-space:pre-wrap\">{list}</ul></div>"
    )
}

fn redirect(to: &str) -> Response {
    Response::new(302, "text/plain", "").with("Location", to)
}

pub fn mime(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" | "webmanifest" => "application/json; charset=utf-8",
        "xml" | "xsl" => "application/xml; charset=utf-8",
        "svg" => "image/svg+xml",
        "txt" | "md" | "markdown" | "yml" | "yaml" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "eot" => "application/vnd.ms-fontobject",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}
