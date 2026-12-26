#!/usr/bin/env python3
"""Put together everything a user needs in one folder.

    bundle.py --output DIR [--archive DIR] [--engines DIR] [--bin FILE]

The folder holds jekyll-local, unmodified builds of Rustyll and Cobalt,
Sveltia CMS and the themes GitHub Pages offers, so that it works without a
network connection. --archive also packs it for a release. --engines and
--bin reuse existing builds.
"""

import argparse
import base64
import hashlib
import io
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXE = ".exe" if os.name == "nt" else ""
CRATES = {"rustyll": ("rustyll", "RUSTYLL"), "cobalt": ("cobalt-bin", "COBALT")}


def versions():
    text = (ROOT / "versions.env").read_text("utf-8")
    return dict(re.findall(r"^(\w+)=(\S+)$", text, re.M))


def get(url):
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "jekyll-local-bundle"}), timeout=60) as r:
        return r.read()


def cargo(*args, **kw):
    subprocess.run(["cargo", *map(str, args)], check=True, **kw)


def platform_name():
    system = {"Darwin": "macos", "Windows": "windows"}.get(platform.system(), "linux")
    machine = platform.machine().lower()
    return f"{system}-{'arm64' if machine in ('arm64', 'aarch64') else 'x64'}"


def engines(where, pins):
    """Build the engines exactly as their authors published them."""
    built = {}
    for name, (crate, key) in CRATES.items():
        root = where / f"{name}-{pins[key]}"
        path = root / "bin" / (name + EXE)
        if not path.exists():
            try:
                cargo("install", "--locked", "--root", root, "--bin", name, f"{crate}@{pins[key]}")
            except subprocess.CalledProcessError:
                # One is enough, and the older one will stop building some day.
                print(f"::warning::{name} {pins[key]} could not be built, so it is left out", file=sys.stderr)
                continue
        built[name] = path
    if not built:
        sys.exit("No engine could be built")
    return built


def sveltia(out, version):
    meta = json.loads(get(f"https://registry.npmjs.org/@sveltia/cms/{version}"))
    data = get(meta["dist"]["tarball"])
    kind, _, wanted = meta["dist"]["integrity"].partition("-")
    if base64.b64encode(hashlib.new(kind, data).digest()).decode() != wanted:
        sys.exit("Sveltia CMS: the download is damaged")
    out.mkdir(parents=True)
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        for m in tar:
            name = m.name.removeprefix("package/")
            if not m.isfile() or name.endswith(".map"):
                continue
            if name.startswith("dist/"):
                target = out / name.removeprefix("dist/")
            elif name.upper().startswith("LICENSE"):
                target = out / "LICENSE.txt"
            else:
                continue
            if ".." in target.parts:
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(tar.extractfile(m).read())
    # Its fonts and icons come from a CDN; the editor should work offline too.
    fonts = {}

    def local(m):
        url = m[0]
        if url not in fonts:
            fonts[url] = re.sub(r"[^\w.-]+", "-", url.split("/fonts/", 1)[1])
            (out / "fonts").mkdir(exist_ok=True)
            (out / "fonts" / fonts[url]).write_bytes(get(url))
        return f"/_local/sveltia/fonts/{fonts[url]}"

    for script in out.rglob("*.js"):
        text = script.read_text("utf-8")
        new = re.sub(r"https://cdn\.jsdelivr\.net/fontsource/fonts/[\w:@./-]+\.woff2", local, text)
        if new != text:
            script.write_text(new, "utf-8", newline="")


def themes(out, binary):
    listing = subprocess.run([binary, "themes"], capture_output=True, text=True, check=True).stdout
    for line in listing.splitlines():
        name = line.replace(" ", "-")
        with tarfile.open(fileobj=io.BytesIO(get(f"https://rubygems.org/downloads/{name}.gem"))) as gem:
            with tarfile.open(fileobj=gem.extractfile("data.tar.gz")) as data:
                data.extractall(out / name, filter="data")


def licenses(out, pins):
    """The license texts of all Rust packages inside the three programs."""
    texts = {}

    def collect(manifest):
        meta = subprocess.run(
            ["cargo", "metadata", "--format-version=1", "--manifest-path", str(manifest)], capture_output=True, text=True, encoding="utf-8")
        if meta.returncode:
            sys.exit(meta.stderr)
        for p in json.loads(meta.stdout)["packages"]:
            files = [f for f in Path(p["manifest_path"]).parent.iterdir() if re.match(r"(?i)(licen[sc]e|copying|notice|unlicense)", f.name) and f.is_file()]
            body = "\n\n".join(f.read_text("utf-8", "replace").strip() for f in sorted(files)) or "(no license text in the package)"
            texts.setdefault(body, set()).add(f"{p['name']} {p['version']} ({p['license'] or 'see text'})")

    collect(ROOT / "Cargo.toml")
    for crate, key in CRATES.values():
        with tempfile.TemporaryDirectory() as tmp:
            data = get(f"https://static.crates.io/crates/{crate}/{crate}-{pins[key]}.crate")
            with tarfile.open(fileobj=io.BytesIO(data)) as tar:
                tar.extractall(tmp, filter="data")
            collect(Path(tmp) / f"{crate}-{pins[key]}" / "Cargo.toml")
    line = "=" * 78
    parts = [f"{line}\n" + "\n".join(sorted(who)) + f"\n{line}\n\n{body}\n" for body, who in sorted(texts.items(), key=lambda t: min(t[1]))]
    out.write_text("\n".join(parts), "utf-8")


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--archive", type=Path)
    p.add_argument("--engines", type=Path, default=ROOT / "target/engines")
    p.add_argument("--bin", type=Path)
    args = p.parse_args()
    pins, out = versions(), args.output.resolve()
    if out.exists() and any(out.iterdir()):
        sys.exit(f"{out} is not empty")
    out.mkdir(parents=True, exist_ok=True)
    binary = args.bin
    if not binary:
        cargo("build", "--release", "--locked", cwd=ROOT)
        binary = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release" / f"jekyll-local{EXE}"
    shutil.copy(binary, out / f"jekyll-local{EXE}")
    for name, path in engines(args.engines.resolve(), pins).items():
        shutil.copy(path, out / (name + EXE))
    sveltia(out / "sveltia", pins["SVELTIA"])
    themes(out / "themes", out / f"jekyll-local{EXE}")
    licenses(out / "LICENSES-RUST.txt", pins)
    for name in ("LICENSE", "NOTICE.md"):
        shutil.copy(ROOT / name, out / name)
    subprocess.run([out / f"jekyll-local{EXE}", "doctor"], check=True)
    if args.archive:
        args.archive.mkdir(parents=True, exist_ok=True)
        path = args.archive / f"jekyll-local-{platform_name()}.tar.gz"
        with tarfile.open(path, "w:gz") as tar:
            for f in sorted(out.iterdir()):
                tar.add(f, f.name)
        print(f"{path} {path.stat().st_size / 1e6:.1f} MB")


if __name__ == "__main__":
    main()
