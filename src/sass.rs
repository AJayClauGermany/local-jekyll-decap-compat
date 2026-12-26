//! Sass, with workarounds for what grass cannot do yet.

use anyhow::{anyhow, Result};
use regex::Regex;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub fn compile(text: &str, options: grass::Options) -> Result<String> {
    static MODULES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*@(use|forward)\b").unwrap());
    let shared_placeholders = MODULES.is_match(text);
    let mut text = plain_imports(text);
    if shared_placeholders {
        text = mark_placeholders(&text);
    }
    let files = SassFiles { shared_placeholders };
    let css = grass::from_string(text, &options.fs(&files).quiet(true).allows_charset(false)).map_err(|e| anyhow!("{e}"))?;
    Ok(if shared_placeholders { extend_placeholders(&css) } else { css })
}

/// Stands in for dots inside file names, which grass takes for extensions.
const DOT: &str = "-_dot_-";

/// grass only searches the load paths for imports without an extension, so
/// `"a/b.scss"` becomes `"a/b"`, and `"main.bundle"` keeps its dot in disguise.
fn plain_imports(scss: &str) -> String {
    static IMPORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@(import|use|forward)\b[^;{}\n]*").unwrap());
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(^|[\s,])(["'])([^"':]+)(["'])"#).unwrap());
    let name = |c: &regex::Captures| {
        if c[3].ends_with(".css") {
            return c[0].to_string();
        }
        let path = c[3].strip_suffix(".scss").or(c[3].strip_suffix(".sass")).unwrap_or(&c[3]);
        let (dir, file) = path.rfind('/').map_or(("", path), |i| path.split_at(i + 1));
        format!("{}{}{dir}{}{}", &c[1], &c[2], file.replace('.', DOT), &c[4])
    };
    IMPORT
        .replace_all(scss, |c: &regex::Captures| {
            // `@use` takes one file; later strings are settings.
            let limit = if &c[1] == "import" { 0 } else { 1 };
            NAME.replacen(&c[0], limit, name).into_owned()
        })
        .into_owned()
}

fn real_path(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().replace(DOT, "."))
}

#[derive(Debug)]
struct SassFiles {
    shared_placeholders: bool,
}

impl grass::Fs for SassFiles {
    fn is_dir(&self, path: &Path) -> bool {
        real_path(path).is_dir()
    }

    fn is_file(&self, path: &Path) -> bool {
        real_path(path).is_file()
    }

    /// Files reached by different routes are one module.
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        crate::real_path(&real_path(path))
    }

    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        let bytes = fs::read(real_path(path))?;
        if path.extension().is_some_and(|e| e == "css") {
            return Ok(bytes);
        }
        let text = plain_imports(&crate::text(&bytes));
        Ok(if self.shared_placeholders { mark_placeholders(&text) } else { text }.into_bytes())
    }
}

/// In grass, `@extend %name` only works within one file and its `@import`s,
/// not between files that `@use` each other. So placeholders are compiled as
/// ordinary classes and properties, which `extend_placeholders` puts together.
fn mark_placeholders(scss: &str) -> String {
    static EXTEND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@extend\s+%([\w-]+)(\s*!optional)?").unwrap());
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[\s,>+~&(])%(-?[A-Za-z_][\w-]*)([^;{}]*\{)").unwrap());
    let mut text = EXTEND.replace_all(scss, "--jl-extend: $1").into_owned();
    // One selector list can hold several.
    while NAME.is_match(&text) {
        text = NAME.replace_all(&text, "$1.jl-$2$3").into_owned();
    }
    text
}

/// The end of the block or string that starts at `i`.
fn skip(css: &str, i: usize) -> usize {
    let b = css.as_bytes();
    let (mut depth, mut j) = (0, i);
    while j < b.len() {
        match b[j] {
            b'\\' => j += 1,
            b'/' if b.get(j + 1) == Some(&b'*') => j = css[j..].find("*/").map_or(b.len(), |e| j + e + 1),
            q @ (b'"' | b'\'') => {
                j += 1;
                while j < b.len() && b[j] != q {
                    j += 1 + (b[j] == b'\\') as usize;
                }
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return j;
                }
            }
            _ => {}
        }
        j += 1;
    }
    b.len()
}

/// Calls `f` with the selector and body of each rule, and builds a new sheet
/// from what it returns.
fn each_rule(css: &str, f: &mut dyn FnMut(&str, &str) -> Option<(String, String)>) -> String {
    let (mut out, mut from, mut i) = (String::new(), 0, 0);
    let b = css.as_bytes();
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = css[i..].find("*/").map_or(b.len(), |e| i + e + 2);
                out.push_str(&css[from..i]);
                from = i;
            }
            b';' => {
                i += 1;
                out.push_str(&css[from..i]);
                from = i;
            }
            b'{' => {
                let end = skip(css, i);
                let (prelude, body) = (&css[from..i], &css[i + 1..end]);
                let head = prelude.trim_start();
                let space = &prelude[..prelude.len() - head.len()];
                if !head.starts_with('@') {
                    if let Some((head, body)) = f(head.trim_end(), body) {
                        out.push_str(&format!("{space}{head} {{{body}}}"));
                    }
                } else if ["@media", "@supports", "@layer", "@container"].iter().any(|a| head.starts_with(a)) {
                    out.push_str(&format!("{prelude}{{{}}}", each_rule(body, f)));
                } else {
                    out.push_str(&css[from..(end + 1).min(b.len())]);
                }
                i = (end + 1).min(b.len());
                from = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&css[from..]);
    out
}

/// Split at a character outside of brackets.
fn split_top(s: &str, by: fn(char) -> bool) -> Vec<&str> {
    let (mut depth, mut from, mut out) = (0, 0, vec![]);
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            c if depth == 0 && by(c) => {
                out.push(s[from..i].trim());
                from = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(s[from..].trim());
    out
}

fn extend_placeholders(css: &str) -> String {
    static EXTEND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*--jl-extend:\s*([\w-]+)\s*;?").unwrap());
    let mut extenders: HashMap<String, Vec<String>> = HashMap::new();
    let css = each_rule(css, &mut |selector, body| {
        for c in EXTEND.captures_iter(body) {
            extenders.entry(c[1].to_string()).or_default().extend(split_top(selector, |c| c == ',').iter().map(|s| s.to_string()));
        }
        let body = EXTEND.replace_all(body, "").into_owned();
        (!body.trim().is_empty()).then(|| (selector.to_string(), body))
    });
    each_rule(&css, &mut |selector, body| {
        if !selector.contains(".jl-") {
            return Some((selector.into(), body.into()));
        }
        let mut found = vec![];
        for s in split_top(selector, |c| c == ',') {
            fill_in(s, &extenders, 0, &mut found);
        }
        (!found.is_empty()).then(|| (found.join(", "), body.into()))
    })
}

fn fill_in(selector: &str, extenders: &HashMap<String, Vec<String>>, depth: usize, out: &mut Vec<String>) {
    static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.jl-([\w-]+)").unwrap());
    let Some(m) = MARK.captures(selector) else {
        if !out.iter().any(|s| s == selector) {
            out.push(selector.to_string());
        }
        return;
    };
    let whole = m.get(0).unwrap();
    // Take `before compound after` apart around the placeholder.
    let start = split_top(&selector[..whole.start()], |c| c == ' ').last().map_or(0, |l| whole.start() - l.len());
    let len = split_top(&selector[whole.end()..], |c| c == ' ')[0].len();
    let (before, after) = (&selector[..start], &selector[whole.end() + len..]);
    let rest = format!("{}{}", &selector[start..whole.start()], &selector[whole.end()..whole.end() + len]);
    if depth > 20 {
        return;
    }
    for e in extenders.get(&m[1]).into_iter().flatten() {
        let last = split_top(e, |c| c == ' ').last().map_or(0, |l| e.len() - l.len());
        let (outer, own) = e.split_at(last);
        let has_tag = |s: &str| s.starts_with(|c: char| c.is_alphabetic() || c == '*');
        let compound = match (has_tag(&rest), has_tag(own)) {
            (true, true) => continue,
            (true, false) => {
                let tag = rest.find(|c: char| !(c.is_alphanumeric() || c == '-')).unwrap_or(rest.len());
                format!("{}{own}{}", &rest[..tag], &rest[tag..])
            }
            _ => format!("{own}{rest}"),
        };
        // `#a %x` extended by `#a .b y` is about the same `#a`.
        let mut shared = 0;
        for (i, _) in before.match_indices(' ') {
            if outer.starts_with(&before[..=i]) {
                shared = i + 1;
            }
        }
        let (base, before, outer) = (&before[..shared], &before[shared..], &outer[shared..]);
        let fixed = |s: &str| s.trim_end().ends_with(['>', '+', '~']);
        if before.is_empty() || outer.is_empty() || !fixed(before) {
            fill_in(&format!("{base}{before}{outer}{compound}{after}"), extenders, depth + 1, out);
        }
        if !before.is_empty() && !outer.is_empty() && !fixed(outer) {
            fill_in(&format!("{base}{outer}{before}{compound}{after}"), extenders, depth + 1, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_across_modules() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("_ph.scss"), "%head { color: red; &:hover { top: 0 } }\n%-unused { a: b }\n.x %in, %head > i { left: 1px }\n%two { @extend %head; right: 0 }\n#s %in { top: 1px }").unwrap();
        fs::write(dir.path().join("_a.scss"), "@use 'ph';\nh1, .q h2 { @extend %head; }\n@media (min-width: 1px) { .m { margin: 10% } }\n.y b.c { @extend %in; width: 50% }\nem { @extend %two }\n#s > p { @extend %in }").unwrap();
        let css = compile("@use 'a';", grass::Options::default().load_path(dir.path())).unwrap();
        let css = Regex::new(r"\s+").unwrap().replace_all(&css, " ").into_owned();
        assert!(css.contains("em, h1, .q h2 { color: red; }"), "{css}");
        assert!(css.contains("em:hover, h1:hover, .q h2:hover {"), "{css}");
        assert!(css.contains(".x .y b.c, .y .x b.c, .x #s > p, em > i, h1 > i, .q h2 > i {"), "{css}");
        assert!(css.contains("#s .y b.c, .y #s b.c, #s > p {"), "{css}");
        assert!(css.contains(".y b.c { width: 50%; }") && css.contains("margin: 10%"), "{css}");
        assert!(!css.contains("jl-") && !css.contains("unused"), "{css}");
    }

    /// grass sometimes took equal rules for one, and extended only that.
    #[test]
    fn extends_every_rule() {
        let scss = format!("{}.b {{ @extend .a }}", ".a { top: 0 }\n".repeat(200));
        let css = compile(&scss, grass::Options::default()).unwrap();
        assert_eq!(css.matches(".a, .b {").count(), 200);
    }

    #[test]
    fn dots_in_file_names() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("_main.scss"), "a { b: wrong }").unwrap();
        fs::write(dir.path().join("_main.bundle.scss"), "a { b: right }").unwrap();
        let get = |s: &str| compile(s, grass::Options::default().load_path(dir.path())).unwrap();
        assert!(get("@use 'main.bundle';").contains("right"));
        assert!(get("@import \"main.scss\";").contains("wrong"));
        assert!(get("@import url(\"https://a.b/c.css\");").contains("https://a.b/c.css"));
    }
}
