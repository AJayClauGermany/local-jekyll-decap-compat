#!/usr/bin/env python3
"""Look for new versions of Rustyll, Cobalt and Sveltia CMS.

    update.py [--write]

Prints what changed as Markdown. --write also updates versions.env. Exits
with status 2 when there is nothing new.
"""

import datetime
import json
import re
import sys
import urllib.request
from pathlib import Path

FILE = Path(__file__).resolve().parent.parent / "versions.env"
# Time without a release after which an engine counts as abandoned.
QUIET_DAYS = 540


def get(url):
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "jekyll-local-update"}), timeout=60) as r:
        return json.loads(r.read())


def crate(name):
    versions = get(f"https://crates.io/api/v1/crates/{name}")["versions"]
    stable = [v for v in versions if not v["yanked"] and "-" not in v["num"]]
    best = max(stable, key=lambda v: [int(n) for n in v["num"].split(".")])
    return best["num"], best["created_at"], f"https://crates.io/crates/{name}"


def npm(name):
    data = get(f"https://registry.npmjs.org/{name}")
    latest = data["dist-tags"]["latest"]
    return latest, data["time"][latest], f"https://www.npmjs.com/package/{name}"


def main():
    text = FILE.read_text("utf-8")
    changed = False
    print("| | in use | latest | released |\n|---|---|---|---|")
    notes = []
    for key, find, name in (("RUSTYLL", crate, "rustyll"), ("COBALT", crate, "cobalt-bin"), ("SVELTIA", npm, "@sveltia/cms")):
        current = re.search(rf"^{key}=(\S+)$", text, re.M)[1]
        latest, released, link = find(name)
        newer = latest != current
        changed |= newer
        print(f"| [{name}]({link}) | {current} | {f'**{latest}**' if newer else latest} | {released[:10]} |")
        text = re.sub(rf"^{key}=\S+$", f"{key}={latest}", text, flags=re.M)
        age = datetime.datetime.now(datetime.timezone.utc) - datetime.datetime.fromisoformat(released.replace("Z", "+00:00"))
        if age.days > QUIET_DAYS:
            notes.append(f"{name} has had no release for {age.days} days. If it no longer builds, bundles go on without it.")
    if notes:
        print("\n" + "\n".join(notes))
    if not changed:
        return 2
    if "--write" in sys.argv:
        FILE.write_text(text, "utf-8", newline="\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
