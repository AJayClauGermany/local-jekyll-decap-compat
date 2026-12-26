# Local preview for Jekyll and Decap CMS sites

See and edit your GitHub Pages site on your own computer before you publish it. There is no Ruby to install, nothing to configure, and your website stays as it is: GitHub Pages keeps building it with Jekyll, and visitors and online editors keep using Decap CMS.

## Set up

1. Download `start-scripts.zip` from the [latest release](https://github.com/AJayClauGermany/local-jekyll-decap-compat/releases/latest) and unpack it.
2. Put the `_local` folder into the folder of your website, next to `_config.yml`. (Jekyll skips folders that start with `_`, so it does not show up on your website.)

## Use

| | |
|---|---|
| **Windows** | Double-click `start.cmd` in the `_local` folder |
| **Mac** | Double-click `start.command` in the `_local` folder |
| **Linux** | Run `sh _local/start.command` |

The first start downloads about 25 MB, once for all your sites. After that it works without internet, too.

Your browser opens with the site. Pages update by themselves when you save a file. If your site has a Decap CMS editor, its address is shown as well. There, click **Work with Local Repository**; no account is needed. What you save goes straight into the files on your computer, and you publish it with git or GitHub Desktop as usual.

If something would keep GitHub Pages from building your site, a red bar at the bottom of the page says what and where.

<details>
<summary>If your computer refuses to start it</summary>

- **Mac, "cannot be opened" or "not verified"**: open System Settings > Privacy & Security and choose *Open Anyway*.
- **Mac, "you do not have appropriate access privileges"**: the file lost its permission to run, which happens with uploads through GitHub's website. Open the Terminal app, type `sh ` with a space, drag `start.command` into the window and press Enter.
- **Windows, "Windows protected your PC"**: click *More info*, then *Run anyway*.
</details>

### Options

Add these to the start command, for example `sh _local/start.command --drafts`:

| | |
|---|---|
| `--drafts` | show posts from `_drafts` |
| `--future` | show posts with a date in the future |
| `--port 5000` | use another port than 4000 |
| `--engine cobalt` | use only this Markdown engine (`rustyll` or `cobalt`) |
| `build --output folder` | write the finished site to a folder |
| `doctor` | show the versions in use |

## What works

Every change is checked against the software GitHub Pages runs (github-pages 233 with Jekyll 3.10), with a test site that uses a bit of everything. The pages have to come out the same, with Rustyll and with Cobalt:

- all themes that GitHub Pages offers: Minima, Primer, Architect, Cayman, Dinky, Hacker, Leap Day, Merlot, Midnight, Minimal, Modernist, Slate, Tactile, Time Machine
- Minimal Mistakes, Beautiful Jekyll and Hydejack
- Just the Docs and Chirpy, compared with Jekyll 4, which they need

`theme`, `remote_theme` and themes copied into the site all work, as do the plugins GitHub Pages runs: feed, SEO tag, sitemap, redirects, pagination, mentions, emoji, avatars, gists, relative links, README as start page, titles from headings and `site.github`.

**Not supported**

- Plugins of your own in `_plugins`, and others that GitHub Pages does not run itself, such as jekyll-archives and jekyll-paginate-v2
- CoffeeScript and Sass source maps
- `octicon` tags come out empty
- `site.github` has what can be told from your files; details that only GitHub knows, such as the number of stars, are empty

Code is colored with the same classes as on GitHub Pages, but single words may get a different color.

## How it works

`jekyll-local` is a small program that does what is specific to Jekyll: settings, layouts, Liquid, Sass, collections, themes and plugins. Markdown goes to [Rustyll](https://crates.io/crates/rustyll), and to [Cobalt](https://cobalt-org.github.io/) where Rustyll fails or is missing.

Neither engine can take a Jekyll site as it is. Rustyll 0.8.4 leaves the pages of a new Jekyll site out without an error, and Cobalt 0.20.4 stops at the first theme. So both run unmodified, as separate programs behind the same small interface (`src/engine.rs`). Either one is enough. If Rustyll stops working one day, bundles are built without it and nothing changes for users.

The editor is [Sveltia CMS](https://sveltiacms.app/), which reads the same settings as Decap CMS and can work with local files. The preview only changes what it sends to your browser:

- the script tag for Decap CMS loads Sveltia CMS
- a backend that needs a server, such as `git-gateway`, is replaced
- fields left empty are not saved, as in Decap CMS

Sveltia CMS normally needs Chrome or Edge to open a local folder. The preview passes the files along itself, so Firefox and Safari work as well. (In a private Safari window, the image list shows icons instead of previews.) It only answers this computer, asks for a key that only the editor page has, and never touches the `.git` folder.

## For maintainers

| | |
|---|---|
| `cargo test` | unit tests |
| `python scripts/bundle.py --output bundle` | everything a user gets, in one folder (Python 3.12) |
| `python tests/compat.py --bin bundle/jekyll-local --work target/compat` | comparison with real Jekyll; see the file for the Ruby setup |
| `python tests/launcher.py FILE.tar.gz` | start scripts |
| `node tests/browser/admin.js bundle/jekyll-local` | editor |

CI runs all of these on Windows, macOS and Linux.

**Release:** set the version in `Cargo.toml` and run `cargo check`, which updates `Cargo.lock`. When that is in `main`, open *Actions > Release* on GitHub and click *Run workflow*. (Pushing a tag with the same number, such as `v0.1.0`, does the same.) The start scripts pick up the new release at the next start.

**Staying in sync:** `versions.env` lists the versions of Rustyll, Cobalt and Sveltia CMS. Every Monday a workflow looks for newer ones, tests them and opens a pull request. For that, allow workflows to create pull requests under *Settings > Actions > General*; otherwise it opens an issue. It also tells when an engine has had no release for a long time.

## License

[Apache 2.0](LICENSE). The bundle includes programs and themes under other licenses, among them Rustyll under the AGPL; see [NOTICE.md](NOTICE.md).
