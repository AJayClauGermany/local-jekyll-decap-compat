#!/usr/bin/env python3
"""Compare two built sites the way a browser would see them.

    compare.py reference-dir our-dir

HTML and XML are compared as a sequence of elements, attributes and text, with
whitespace collapsed. CSS is compared by selectors and declarations. Anything
else has to exist, and small text files have to match. Exit status 1 means
differences were found.
"""

import argparse
import difflib
import re
import sys
from html.parser import HTMLParser
from pathlib import Path

# HTML allows leaving these out, and some themes and plugins do.
OPTIONAL_END = {"li", "p", "dt", "dd", "tr", "td", "th", "option", "html", "head", "body", "thead", "tbody"}
VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"}


class Flat(HTMLParser):
    """Flattens a document into comparable lines."""

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.lines, self.text, self.raw, self.pre, self.tokens = [], [], None, 0, 0

    def flush(self):
        text = "".join(self.text)
        self.text = []
        if self.raw == "pre":
            text = text.strip("\n")
        elif self.raw == "style":
            self.lines += css_lines(text)
            return
        else:
            text = re.sub(r"\s+", " ", text).strip()
        if text:
            self.lines.append("  " + text)

    def handle_starttag(self, tag, attrs):
        # Syntax colouring is compared as text: token classes differ in detail.
        if tag == "span" and (self.raw == "pre" or re.fullmatch(r"[a-z]{1,2}\d?", dict(attrs).get("class") or "")):
            self.tokens += self.raw != "pre"
            return
        self.flush()
        if tag in ("pre", "style"):
            self.raw = tag
            self.pre += tag == "pre"
        values = []
        for k, v in sorted((k, v or "") for k, v in attrs):
            if k == "class":
                v = " ".join(sorted(v.split()))
            values.append(f'{k}="{re.sub(chr(92) + "s+", " ", v).strip()}"')
        self.lines.append(f"<{tag} {' '.join(values)}>".replace(" >", ">"))

    def handle_startendtag(self, tag, attrs):
        self.handle_starttag(tag, attrs)
        if tag not in VOID:
            self.handle_endtag(tag)

    def handle_endtag(self, tag):
        if tag == "span" and (self.raw == "pre" or self.tokens):
            self.tokens -= self.raw != "pre"
            return
        self.flush()
        if tag in ("pre", "style"):
            self.pre -= tag == "pre"
            self.raw = "pre" if self.pre > 0 else None
        if tag not in VOID and tag not in OPTIONAL_END:
            self.lines.append(f"</{tag}>")

    def handle_data(self, data):
        self.text.append(data)

    def unknown_decl(self, data):
        self.flush()
        self.lines += html_lines(re.sub(r"^CDATA\[", "", data))


def html_lines(text):
    p = Flat()
    p.feed(re.sub(r"<!--.*?-->", "", text, flags=re.S))
    p.close()
    p.flush()
    return p.lines


# Sass versions disagree on when to use names in compressed output.
COLORS = {"teal": "#008080", "purple": "#800080", "navy": "#000080", "maroon": "#800000", "red": "#f00", "gray": "#808080", "grey": "#808080", "silver": "#c0c0c0", "olive": "#808000", "green": "#008000", "tan": "#d2b48c", "white": "#fff", "black": "#000", "blue": "#00f", "orange": "#ffa500", "transparent": "rgba(0,0,0,0)", "dimgray": "#696969", "dimgrey": "#696969"}


def css_color(m):
    c = COLORS.get(m[0], m[0])
    return c[0] + c[1] + c[3] + c[5] if len(c) == 7 and c[1] == c[2] and c[3] == c[4] and c[5] == c[6] else c


def css_escape(m):
    return chr(int(m[1], 16))


def css_percent(m):
    parts = [p.strip() for p in m[1].split(",")]
    channels = [str(int(float(p[:-1]) * 2.55 + 0.5)) if p.endswith("%") else p for p in parts[:3]]
    if len(parts) == 3:
        return "#" + "".join(f"{int(c):02x}" for c in channels)
    return f"rgba({','.join(channels + parts[3:])})".replace(",0.", ",.")


def css_alpha(m):
    c = m[1]
    alpha = f"{int(c[6:], 16) / 255:.2f}".rstrip("0").lstrip("0")
    return f"rgba({int(c[:2], 16)},{int(c[2:4], 16)},{int(c[4:6], 16)},{alpha})"


def css_lines(text):
    text = re.sub(r"\\([0-9a-fA-F]{2,6}) ?", css_escape, text)
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.S).replace("\ufeff", "")
    text = re.sub(r"@charset [^;]+;", "", text)
    text = re.sub(r"\s+", " ", text).lower().replace("'", '"')
    text = re.sub(r"\s*([{}:;,>+~/])\s*", r"\1", text).replace(";}", "}")
    text = re.sub(r"[^{};]+\{\}", "", text)
    text = re.sub(r"(?<![\d.])0(\.\d)", r"\1", text)
    text = re.sub(r"(\.\d*?[1-9])0+(?=\D)|\.0+(?=\D)", r"\1", text)
    # Colours can be written in many ways.
    text = re.sub(r"#([0-9a-f]{8})\b", css_alpha, text)
    text = re.sub(r"rgba?\(((?:[\d.]+%?,){2,3}[\d.]+%?)\)", css_percent, text)
    text = re.sub(r"(?<=[:, (])(#[0-9a-f]{6}|" + "|".join(COLORS) + r")(?=[;}, )])", css_color, text)
    # Number formatting differs between Sass versions beyond three decimals.
    text = re.sub(r"\.(\d{2})\d+", r".\1", text)
    # Newer versions simplify nested calc() expressions.
    text = re.sub(r"\s+", " ", re.sub(r"calc\(|[()]", " ", text))
    text = re.sub(r"\s*([{}:;,>+~/])\s*", r"\1", text)
    text = re.sub(r'\[([\w-]+[~^$*|]?=)"([\w-]+)"\]', r"[\1\2]", text)
    lines = [l for l in re.split(r"(?<=[{};])", text.strip()) if l.strip()]
    # The order within a selector list has no meaning.
    return [",".join(sorted(l[:-1].split(","))) + "{" if l.endswith("{") and l[0] != "@" else l for l in lines]


def load(path):
    text = path.read_text("utf-8", "replace")
    # Build times are never equal.
    text = re.sub(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)", "TIME", text)
    suffix = path.suffix.lower()
    if suffix in (".html", ".xml", ".htm"):
        return html_lines(text)
    if suffix == ".css":
        return css_lines(text)
    return [re.sub(r"\s+", " ", l).strip() for l in text.splitlines() if l.strip()]


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("reference", type=Path)
    p.add_argument("ours", type=Path)
    p.add_argument("--max", type=int, default=30, help="lines to show per file")
    p.add_argument("--known", action="append", default=[], help="file that may differ")
    args = p.parse_args()
    ref, ours, limit = args.reference, args.ours, args.max
    names = lambda d: {p.relative_to(d).as_posix() for p in d.rglob("*") if p.is_file()}
    a, b = names(ref), names(ours)
    # Only of use when debugging a theme.
    a = {n for n in a if not n.endswith(".css.map")}
    bad = known = 0
    for n in sorted(a - b):
        print(f"MISSING  {n}")
        bad += 1
    for n in sorted(b - a):
        print(f"EXTRA    {n}")
        bad += 1
    unix = lambda f: f.read_bytes().replace(b"\r\n", b"\n")
    for n in sorted(a & b):
        if unix(ref / n) == unix(ours / n):
            continue
        if Path(n).suffix.lower() not in (".html", ".xml", ".css", ".js", ".json", ".txt", ".htm"):
            print(f"DIFFERS  {n}")
            bad += 1
            continue
        diff = list(difflib.unified_diff(load(ref / n), load(ours / n), "reference", "ours", lineterm="", n=1))
        if diff and n in args.known:
            known += 1
        elif diff:
            print(f"DIFFERS  {n}")
            print("\n".join("    " + d[:240] for d in diff[2 : 2 + limit]))
            bad += 1
    print(f"{len(a & b)} files compared, {bad} different" + (f", {known} with known differences" if known else ""))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
