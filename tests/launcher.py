#!/usr/bin/env python3
"""Run the start scripts against a pretend release.

    launcher.py path/to/jekyll-local-<platform>.tar.gz

Checks the first download, a start without a network, an update, and that
damaged downloads are refused.
"""

import hashlib
import http.server
import os
import shutil
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


class Releases(http.server.BaseHTTPRequestHandler):
    """Behaves like the releases page on GitHub."""

    latest, archive, damaged, requests = "v1.0.0", None, False, []

    def do_GET(self):
        self.requests.append(self.path)
        name = self.path.rsplit("/", 1)[1]
        body = b"page"
        if self.path == "/latest":
            self.send_response(302)
            self.send_header("Location", f"/tag/{self.latest}")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if name == self.archive.name:
            body = self.archive.read_bytes()
        elif name == "SHA256SUMS":
            digest = hashlib.sha256(self.archive.read_bytes()).hexdigest()
            body = f"{'0' * 64 if self.damaged else digest}  {self.archive.name}\n".encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_HEAD = do_GET

    def log_message(self, *args):
        pass


def main():
    Releases.archive = Path(sys.argv[1]).resolve()
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Releases)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="with space ") as tmp:
        site = Path(tmp) / "my site"
        shutil.copytree(ROOT / "tests/site", site)
        shutil.copytree(ROOT / "_local", site / "_local")
        with open(site / "_config.yml", "a", encoding="utf-8") as f:
            f.write("theme: jekyll-theme-cayman\n")
        cache = Path(tmp) / "cache"
        script = [str(site / "_local/start.cmd")] if os.name == "nt" else ["sh", str(site / "_local/start.command")]

        def start(*args, online=True, cache=cache):
            Releases.requests.clear()
            address = f"http://127.0.0.1:{server.server_port if online else 9}"
            env = dict(os.environ, CI="1", JEKYLL_LOCAL_RELEASES=address, JEKYLL_LOCAL_CACHE=str(cache), NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
            r = subprocess.run([*script, *args], env=env, cwd=tmp, capture_output=True, text=True, encoding="utf-8", errors="replace", stdin=subprocess.DEVNULL)
            print(f"$ start {' '.join(args)}\n{r.stdout}{r.stderr}")
            return r

        out = Path(tmp) / "out dir"
        r = start("build", "--output", str(out))
        assert r.returncode == 0, "first start"
        assert "Downloading jekyll-local v1.0.0" in r.stdout
        assert "theme" not in r.stdout, "the theme should be in the bundle"
        assert (out / "index.html").is_file() and (out / "assets/css/style.css").is_file()
        assert not (out / "_local").exists(), "the start scripts should not end up on the website"

        r = start("doctor", online=False)
        assert r.returncode == 0 and "not found" not in r.stdout and "unpkg" not in r.stdout, "offline start"

        r = start("doctor")
        assert r.returncode == 0 and Releases.requests == ["/latest", "/tag/v1.0.0"], "nothing new, so nothing to download"

        Releases.latest = "v1.1.0"
        r = start("doctor")
        assert r.returncode == 0 and (cache / "app/v1.1.0").is_dir(), "update"

        Releases.latest, Releases.damaged = "v1.2.0", True
        r = start("doctor")
        assert r.returncode == 0 and "damaged" in r.stdout + r.stderr, "a damaged update should leave the old version running"
        assert not (cache / "app/v1.2.0").exists()
        r = start("doctor", cache=Path(tmp) / "other")
        assert r.returncode == 1 and "Check the internet connection" in r.stdout + r.stderr, "nothing to run"
    print("ok")


if __name__ == "__main__":
    main()
