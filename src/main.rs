//! Preview a Jekyll and Decap CMS site on your own computer, without Ruby.

mod admin;
mod config;
mod engine;
mod highlight;
mod http;
mod liquid;
mod markdown;
mod plugins;
mod render;
mod sass;
mod serve;
mod site;
mod theme;
mod value;
mod yaml;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use std::fs;
use std::path::{Path, PathBuf};

pub fn info(message: &str) {
    println!("{message}");
}

pub fn warn(message: &str) {
    eprintln!("Warning: {message}");
}

/// The real location of a file. Windows marks such paths with `\\\\?\\`, and
/// then no longer accepts `/` in them.
pub fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    let real = path.canonicalize()?;
    let text = real.to_string_lossy();
    Ok(match text.strip_prefix(r"\\?\") {
        Some(plain) if !plain.starts_with("UNC") => PathBuf::from(plain),
        _ => real,
    })
}

/// Our own folder, which in a release has everything else in it.
pub fn own_dir() -> Option<PathBuf> {
    real_path(&std::env::current_exe().ok()?).ok()?.parent().map(Path::to_path_buf)
}

/// Text as it is in the repository. Git on Windows changes the line endings.
pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

pub fn read_text(path: &Path) -> std::io::Result<String> {
    std::fs::read(path).map(|b| text(&b))
}

#[derive(Parser)]
#[command(version, about, args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    serve: Serve,
}

#[derive(Subcommand)]
enum Command {
    /// Show the site in the browser and update it on every change (the default)
    Serve(Serve),
    /// Write the finished site to a folder
    Build(Build),
    /// Show which parts are in use and where they are
    Doctor,
    /// List the bundled versions of GitHub Pages' themes, one `name version` per line
    #[command(hide = true)]
    Themes,
}

#[derive(Args)]
struct Common {
    /// The folder with the site
    #[arg(default_value = ".")]
    source: PathBuf,
    /// Markdown engine; by default Rustyll, with Cobalt stepping in where it fails
    #[arg(long, value_enum)]
    engine: Option<engine::Kind>,
    /// Include posts from _drafts
    #[arg(long, short = 'D')]
    drafts: bool,
    /// Include posts with a date in the future
    #[arg(long)]
    future: bool,
    /// Include posts marked `published: false`
    #[arg(long)]
    unpublished: bool,
    /// Settings files to use instead of _config.yml
    #[arg(long, value_delimiter = ',')]
    config: Vec<PathBuf>,
}

#[derive(Args)]
struct Serve {
    #[command(flatten)]
    common: Common,
    #[arg(long, short = 'P', default_value_t = 4000)]
    port: u16,
    /// Do not open the browser
    #[arg(long)]
    no_open: bool,
}

#[derive(Args)]
struct Build {
    #[command(flatten)]
    common: Common,
    /// Where to write the site [default: _site inside the source]
    #[arg(long, short)]
    output: Option<PathBuf>,
}

impl Common {
    fn prepare(self, production: bool) -> Result<(PathBuf, site::Options, engine::Renderer)> {
        let mut source = real_path(&self.source).with_context(|| format!("There is no folder {}", self.source.display()))?;
        // GitHub Pages can be set to publish the docs folder.
        if !source.join("_config.yml").is_file() && source.join("docs/_config.yml").is_file() {
            source.push("docs");
        }
        if !["_config.yml", "_config.yaml", "index.html", "index.md", "README.md"].iter().any(|f| source.join(f).is_file()) {
            bail!("{} does not look like a Jekyll site: it has no _config.yml", source.display());
        }
        let options = site::Options {
            drafts: self.drafts,
            future: self.future.then_some(true),
            unpublished: self.unpublished,
            url: None,
            config_files: self.config,
            production,
        };
        Ok((source, options, engine::Renderer::new(self.engine)?))
    }
}

fn build(args: Build) -> Result<()> {
    let output = args.output.clone();
    let (source, options, renderer) = args.common.prepare(true)?;
    let output = output.unwrap_or_else(|| source.join("_site"));
    let site = site::Site::read(&source, &options, &renderer)?;
    let result = render::build(&site, &renderer)?;
    result.warnings.iter().for_each(|w| warn(w));
    for (dest, content) in &result.files {
        let target = output.join(dest);
        fs::create_dir_all(target.parent().unwrap_or(Path::new(".")))?;
        match content {
            render::Content::Bytes(b) => fs::write(&target, b)?,
            render::Content::Disk(d) => drop(fs::copy(d, &target)?),
        }
    }
    if !result.errors.is_empty() {
        bail!("GitHub Pages would not be able to build this site:\n{}", result.errors.join("\n"));
    }
    info(&format!("Wrote {} files to {}", result.files.len(), output.display()));
    Ok(())
}

fn doctor() {
    info(&format!("jekyll-local {}", env!("CARGO_PKG_VERSION")));
    for kind in engine::Kind::ALL {
        match engine::find(kind) {
            Some(e) => info(&format!("{:12} {} ({})", kind.name(), e.version(), e.path.display())),
            None => info(&format!("{:12} not found", kind.name())),
        }
    }
    match admin::bundled() {
        Some(d) => info(&format!("{:12} {} ({})", "sveltia", admin::sveltia_version(), d.display())),
        None => info(&format!("{:12} {} (from unpkg.com, needs internet)", "sveltia", admin::sveltia_version())),
    }
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.command.unwrap_or(Command::Serve(cli.serve)) {
        Command::Serve(s) => s.common.prepare(false).and_then(|(source, options, renderer)| {
            serve::run(serve::Settings { source, port: s.port, open: !s.no_open, options }, renderer)
        }),
        Command::Build(b) => build(b),
        Command::Doctor => {
            doctor();
            Ok(())
        }
        Command::Themes => {
            theme::pinned().iter().for_each(|(name, version)| info(&format!("{name} {version}")));
            Ok(())
        }
    };
    if let Err(e) = result {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}
