#!/usr/bin/env python3
"""Build the fixture site with real Jekyll and with jekyll-local, and compare.

    compat.py --bin path/to/jekyll-local --work DIR [--theme NAME]... [--engine NAME]...

Real Jekyll comes from the Gemfiles in tests/reference: set BUNDLE_GEMFILE to
the one with github-pages and JEKYLL4_GEMFILE to the other. The engines are
looked up the way jekyll-local does.
"""

import argparse
import concurrent.futures
import io
import os
import re
import shutil
import subprocess
import sys
import tarfile
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
# GitHub Pages' own themes, by name.
OFFICIAL = ["minima"] + ["jekyll-theme-" + t for t in (
    "primer architect cayman dinky hacker leap-day merlot midnight minimal modernist slate tactile time-machine").split()]
# Popular themes, copied into the site the way people who start from a template have them.
TEMPLATES = {
    "minimal-mistakes-jekyll": "4.28.1",
    "just-the-docs": "0.12.0",
    "beautiful-jekyll-theme": "6.0.1",
    "jekyll-theme-hydejack": "9.2.1",
    "jekyll-theme-chirpy": "7.6.0",
}
# These need Jekyll 4, which GitHub only runs through a GitHub Actions workflow.
JEKYLL4 = {"jekyll-theme-chirpy", "just-the-docs"}
# Differences we know of and accept.
KNOWN = {
    "jekyll-theme-chirpy": {
        # Newer Sass keeps `h2 { main & {…} font-size: … }` in the written order. No visible effect.
        "assets/css/jekyll-theme-chirpy.css": "order of nested rules",
        # Jekyll 4 shows the Liquid source of posts it has not reached yet in "related posts"; we show the text.
        "notes/2024/kramdown/index.html": "text of related posts",
    },
}
THEMES = OFFICIAL + list(TEMPLATES) + ["none"]


def template(name, work):
    """The files of a theme gem from rubygems.org."""
    out = work / "gems" / name
    if not out.exists():
        gem = f"{name}-{TEMPLATES[name]}.gem"
        with urllib.request.urlopen(f"https://rubygems.org/downloads/{gem}") as r:
            data = io.BytesIO(r.read())
        with tarfile.open(fileobj=data) as outer, tarfile.open(fileobj=outer.extractfile("data.tar.gz")) as inner:
            inner.extractall(out, filter="data")
    return out


def fixture(theme, dest, work):
    shutil.copytree(HERE / "site", dest)
    config = dest / "_config.yml"
    text = config.read_text("utf-8")
    if theme in TEMPLATES:
        files = template(theme, work)
        for d in ("_layouts", "_includes", "_sass", "_data", "assets"):
            if (files / d).is_dir():
                shutil.copytree(files / d, dest / d, dirs_exist_ok=True)
        own = files / "_config.yml"
        if own.exists():
            # Ours comes last: the later of two equal keys wins.
            text = own.read_text("utf-8").replace("\ntheme:", "\n# theme:") + "\n" + text
        text += "theme: null\n"
        layouts = {p.stem for p in (dest / "_layouts").iterdir()}
        if "post" not in layouts:
            text = text.replace("layout: post", "layout: single")
    elif theme != "none":
        text += f"theme: {theme}\n"
    # Jekyll only loads the gem's settings when it finds a Gemfile in the current directory.
    shutil.copy(HERE / "reference" / ("jekyll4.gemfile" if theme in JEKYLL4 else "Gemfile"), dest / "Gemfile")
    if theme in JEKYLL4:
        (dest / ".github/workflows").mkdir(parents=True)
        (dest / ".github/workflows/pages.yml").write_text("run: bundle exec jekyll build\n", "utf-8")
    config.write_text(text, "utf-8")
    # Themes put the id of the last commit into addresses; the same one everywhere.
    who = {f"GIT_{r}_{k}": v for r in ("AUTHOR", "COMMITTER") for k, v in (("NAME", "t"), ("EMAIL", "t@example.com"), ("DATE", "2024-01-01T00:00:00Z"))}
    for cmd in (["init", "-q", "-b", "main"], ["commit", "-q", "--allow-empty", "--no-gpg-sign", "-m", "Site"]):
        subprocess.run(["git", *cmd], cwd=dest, env=dict(os.environ, **who), check=True)
    return dest


def run(cmd, log, **kw):
    r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, **kw)
    log.write_text(r.stdout, "utf-8")
    return r.returncode


def reference(theme, work):
    """Real Jekyll's output for a theme, reused when it is there already."""
    out = work / "ref" / theme
    if not out.exists():
        shutil.rmtree(work / "ref-src" / theme, ignore_errors=True)
        site = fixture(theme, work / "ref-src" / theme, work)
        env = dict(os.environ, JEKYLL_ENV="production", LANG="C.UTF-8", TZ="UTC")
        # The fixture's repository does not exist, so never ask GitHub about it.
        env.update(PAGES_API_URL="http://127.0.0.1:9", no_proxy="127.0.0.1", NO_NETRC="1")
        cmd = ["bundle", "exec", "jekyll", "build", "-s", str(site), "-d", str(out)]
        env["BUNDLE_GEMFILE"] = str(Path(os.environ["JEKYLL4_GEMFILE" if theme in JEKYLL4 else "BUNDLE_GEMFILE"]).resolve())
        if run(cmd, work / f"ref-{theme}.log", env=env, cwd=site):
            shutil.rmtree(out, ignore_errors=True)
            return None
    return out


def check(theme, engine, args):
    ref = args.work / "ref" / theme
    if not ref.exists():
        return theme, engine, 1, f"Real Jekyll failed, see ref-{theme}.log\n"
    name = f"{theme}-{engine}"
    site = fixture(theme, args.work / "src" / name, args.work)
    if args.crlf:
        for f in site.rglob("*"):
            if f.is_file() and ".git" not in f.relative_to(site).parts and b"\0" not in f.read_bytes():
                f.write_bytes(f.read_bytes().replace(b"\r\n", b"\n").replace(b"\n", b"\r\n"))
    out, log = args.work / "out" / name, args.work / f"{name}.log"
    code = run([args.bin, "build", str(site), "--output", str(out), "--engine", engine], log)
    if code:
        return theme, engine, code, log.read_text("utf-8")
    known = [arg for file in KNOWN.get(theme, ()) for arg in ("--known", file)]
    r = subprocess.run([sys.executable, "-I", str(HERE / "compare.py"), str(ref), str(out), *known], capture_output=True, text=True)
    return theme, engine, r.returncode, r.stdout + r.stderr


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--bin", type=lambda s: str(Path(s).resolve()), required=True)
    p.add_argument("--work", type=lambda s: Path(s).resolve(), required=True)
    p.add_argument("--theme", action="append")
    p.add_argument("--engine", action="append")
    p.add_argument("--crlf", action="store_true", help="give our side Windows line endings, as git does there")
    args = p.parse_args()
    for d in ("src", "out"):
        shutil.rmtree(args.work / d, ignore_errors=True)
    args.work.mkdir(parents=True, exist_ok=True)
    themes, engines = args.theme or THEMES, args.engine or ["rustyll", "cobalt"]
    failed = 0
    with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        list(pool.map(lambda t: reference(t, args.work), themes))
        for theme, engine, code, text in pool.map(lambda j: check(*j, args), [(t, e) for t in themes for e in engines]):
            print(f"{'FAIL' if code else 'ok':4} {theme} with {engine}: {text.strip().splitlines()[-1] if text.strip() else ''}")
            if code:
                failed += 1
                print(re.sub(r"^", "    ", text, flags=re.M))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
