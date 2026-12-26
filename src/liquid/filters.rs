//! Liquid's standard filters plus the ones Jekyll adds.

use super::parse::{condition, filtered};
use super::render::Ctx;
use super::time::{self, Zone};
use crate::value::{Map, Value};
use anyhow::{bail, Result};
use regex::Regex;
use std::cmp::Ordering;
use std::sync::LazyLock;

pub fn to_int(v: &Value) -> i64 {
    match v {
        Value::Int(i) => *i,
        Value::Float(f) => *f as i64,
        Value::Bool(b) => i64::from(*b),
        Value::Str(s) => {
            let s = s.trim();
            let end = s.char_indices().find(|(i, c)| !(c.is_ascii_digit() || (*i == 0 && *c == '-'))).map_or(s.len(), |(i, _)| i);
            s[..end].parse().unwrap_or(0)
        }
        _ => 0,
    }
}

/// Ruby Liquid's `to_number`: strings that look numeric count, others are 0.
fn to_num(v: &Value) -> Value {
    match v {
        Value::Int(_) | Value::Float(_) => v.clone(),
        Value::Str(s) => {
            let s = s.trim();
            if s.contains('.') { s.parse().map(Value::Float).unwrap_or(Value::Int(0)) } else { Value::Int(to_int(v)) }
        }
        _ => Value::Int(0),
    }
}

fn math(a: &Value, b: &Value, i: impl Fn(i64, i64) -> i64, f: impl Fn(f64, f64) -> f64) -> Value {
    match (to_num(a), to_num(b)) {
        (Value::Int(a), Value::Int(b)) => Value::Int(i(a, b)),
        (a, b) => {
            let r = f(a.number().unwrap_or(0.0), b.number().unwrap_or(0.0));
            // Ruby Liquid computes with BigDecimal; hide binary rounding noise.
            Value::Float((r * 1e12).round() / 1e12)
        }
    }
}

pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn escape_once(s: &str) -> String {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"["><']|&([a-zA-Z]+;|#\d+;|#[xX][0-9a-fA-F]+;)?"#).unwrap());
    RE.replace_all(s, |c: &regex::Captures| if c.get(1).is_some() { c[0].to_string() } else { escape_html(&c[0]) }).into_owned()
}

pub fn strip_html(s: &str) -> String {
    static BLOCKS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)<script.*?</script>|<!--.*?-->|<style.*?</style>").unwrap()
    });
    static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<.*?>").unwrap());
    TAGS.replace_all(&BLOCKS.replace_all(s, ""), "").into_owned()
}

fn squeeze(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Each letter, followed by what replaces it.
const LATIN: &str = "\
    ÀA ÁA ÂA ÃA ÄA ÅA ÆAE ÇC ÈE ÉE ÊE ËE ÌI ÍI ÎI ÏI ÐD ÑN ÒO ÓO ÔO ÕO ÖO ×x ØO ÙU ÚU ÛU ÜU ÝY ÞTh ßss ẞSS àa áa \
    âa ãa äa åa æae çc èe ée êe ëe ìi íi îi ïi ðd ñn òo óo ôo õo öo øo ùu úu ûu üu ýy þth ÿy ĀA āa ĂA ăa ĄA ąa ĆC \
    ćc ĈC ĉc ĊC ċc ČC čc ĎD ďd ĐD đd ĒE ēe ĔE ĕe ĖE ėe ĘE ęe ĚE ěe ĜG ĝg ĞG ğg ĠG ġg ĢG ģg ĤH ĥh ĦH ħh ĨI ĩi ĪI īi \
    ĬI ĭi ĮI įi İI ıi ĲIJ ĳij ĴJ ĵj ĶK ķk ĸk ĹL ĺl ĻL ļl ĽL ľl ĿL ŀl ŁL łl ŃN ńn ŅN ņn ŇN ňn ŉ'n ŊNG ŋng ŌO ōo ŎO \
    ŏo ŐO őo ŒOE œoe ŔR ŕr ŖR ŗr ŘR řr ŚS śs ŜS ŝs ŞS şs ŠS šs ŢT ţt ŤT ťt ŦT ŧt ŨU ũu ŪU ūu ŬU ŭu ŮU ůu ŰU űu ŲU \
    ųu ŴW ŵw ŶY ŷy ŸY ŹZ źz ŻZ żz ŽZ žz ǪO ǫo ǬO ǭo";

pub fn slugify(s: &str, mode: &str, cased: bool) -> String {
    static RAW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
    static DEFAULT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{M}\p{L}\p{Nd}]+").unwrap());
    static PRETTY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{M}\p{L}\p{Nd}._~!$&'()+,;=@]+").unwrap());
    static ASCII: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^A-Za-z0-9]+").unwrap());
    let re = match mode {
        "none" => return if cased { s.into() } else { s.to_lowercase() },
        "raw" => &RAW,
        "pretty" => &PRETTY,
        "ascii" => &ASCII,
        _ => &DEFAULT,
    };
    let latin: String;
    let mut s = s;
    if mode == "latin" {
        let ascii = |c: char| LATIN.split(' ').find_map(|p| p.strip_prefix(c)).map_or_else(|| "?".to_string(), String::from);
        latin = s.chars().map(|c| if c.is_ascii() { c.to_string() } else { ascii(c) }).collect();
        s = &latin;
    }
    let slug = re.replace_all(s, "-");
    let slug = slug.trim_matches('-');
    if cased { slug.into() } else { slug.to_lowercase() }
}

pub fn percent_encode(s: &str, keep: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || keep.contains(c) {
            out.push(c);
        } else {
            let mut buf = [0; 4];
            out.extend(c.encode_utf8(&mut buf).bytes().map(|b| format!("%{b:02X}")));
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(h) => {
                out.push(h);
                i += 3;
            }
            None => {
                out.push(if b[i] == b'+' { b' ' } else { b[i] });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Everything a URL may already contain; `%` is kept so escapes survive.
const URL_KEEP: &str = "-._~:/?#[]@!$&'()*+,;=%";

pub fn is_absolute(s: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*:").unwrap());
    RE.is_match(s)
}

/// Object values stand in for their `url`, like Jekyll documents do.
fn url_input(v: &Value) -> String {
    match v.get("url") {
        Value::Str(u) => u.to_string(),
        _ => v.to_s(),
    }
}

pub fn relative_url(site: &Value, input: &str) -> String {
    if is_absolute(input) {
        return input.into();
    }
    let slash = |s: &str| if s.is_empty() || s.starts_with('/') { s.to_string() } else { format!("/{s}") };
    let base = site.get("baseurl").to_s();
    percent_encode(&(slash(base.trim_end_matches('/')) + &slash(input)), URL_KEEP)
}

pub fn absolute_url(site: &Value, input: &str) -> String {
    if is_absolute(input) {
        return input.into();
    }
    let url = percent_encode(&(site.get("url").to_s() + &relative_url(site, input)), URL_KEEP);
    // URI normalisation gives a bare host a root path.
    let bare = url.split_once("://").is_some_and(|(_, r)| !r.is_empty() && !r.contains('/'));
    if bare { url + "/" } else { url }
}

/// `item.property`, with dotted paths.
fn property(item: &Value, name: &str) -> Value {
    name.split('.').fold(item.clone(), |v, k| v.index(&k.into()))
}

fn elements(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::Array(a) => Some(a.to_vec()),
        Value::Object(o) => Some(o.values().cloned().collect()),
        _ => None,
    }
}

fn flatten(v: &Value, out: &mut Vec<Value>) {
    match v {
        Value::Array(a) => a.iter().for_each(|v| flatten(v, out)),
        Value::Nil => {}
        v => out.push(v.clone()),
    }
}

/// How standard filters see their input: always a flat list.
fn list(v: &Value) -> Vec<Value> {
    let mut out = vec![];
    match v {
        Value::Array(a) => a.iter().for_each(|v| match v {
            Value::Array(_) => flatten(v, &mut out),
            v => out.push(v.clone()),
        }),
        v => flatten(v, &mut out),
    }
    out
}

fn sort_nil_last(a: &Value, b: &Value) -> Ordering {
    match (a.is_nil(), b.is_nil()) {
        (true, true) => Ordering::Equal,
        (true, _) => Ordering::Greater,
        (_, true) => Ordering::Less,
        _ => a.compare(b).unwrap_or(Ordering::Equal),
    }
}

fn group(items: Vec<(Value, Value)>) -> Value {
    let mut groups: indexmap::IndexMap<String, (Value, Vec<Value>)> = Default::default();
    for (k, v) in items {
        // 1 and "1" are different groups.
        groups.entry(k.to_json().to_string()).or_insert_with(|| (k, vec![])).1.push(v);
    }
    groups
        .into_values()
        .map(|(name, items)| {
            let mut m = Map::new();
            m.insert("name".into(), name);
            m.insert("size".into(), items.len().into());
            m.insert("items".into(), items.into());
            m.into()
        })
        .collect::<Vec<Value>>()
        .into()
}

fn take_n(args: &[Value], i: usize) -> usize {
    args.get(i).map_or(1, |v| to_int(v).max(0) as usize)
}

fn date_string(t: &time::Time, month: &str, args: &[Value]) -> String {
    if args.first().and_then(Value::as_str) != Some("ordinal") {
        return time::strftime(t, &format!("%d {month} %Y"));
    }
    let day: u32 = time::strftime(t, "%-d").parse().unwrap_or(1);
    let suffix = match (day % 100, day % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    let us = args.get(1).and_then(Value::as_str) == Some("US");
    let fmt = if us { format!("{month} {day}{suffix}, %Y") } else { format!("{day}{suffix} {month} %Y") };
    time::strftime(t, &fmt)
}

pub fn apply(name: &str, input: Value, args: &[Value], kwargs: &[(String, Value)], ctx: &mut Ctx) -> Result<Value> {
    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
    let text = || input.to_s();
    let site = || ctx.lookup("site");
    let zone = || Zone(ctx.lookup("site").get("timezone").as_str().and_then(|s| s.parse().ok()));
    let now = || match ctx.host.now() {
        Value::Time(t) => t,
        _ => chrono::Utc::now().fixed_offset(),
    };
    let as_time = |v: &Value| time::to_time(v, zone(), now());

    Ok(match name {
        // --- strings
        "append" => (text() + &arg(0).to_s()).into(),
        "prepend" => (arg(0).to_s() + &text()).into(),
        "capitalize" => {
            let s = text().to_lowercase();
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default().into()
        }
        "downcase" => text().to_lowercase().into(),
        "upcase" => text().to_uppercase().into(),
        "strip" => text().trim().into(),
        "lstrip" => text().trim_start().into(),
        "rstrip" => text().trim_end().into(),
        "strip_newlines" => text().replace("\r\n", "").replace('\n', "").into(),
        "newline_to_br" => text().replace('\n', "<br />\n").into(),
        "escape" | "h" if input.is_nil() => Value::Nil,
        "escape" | "h" => escape_html(&text()).into(),
        "escape_once" => escape_once(&text()).into(),
        "xml_escape" => xml_escape(&text()).into(),
        "strip_html" => strip_html(&text()).into(),
        "normalize_whitespace" => squeeze(&text()).into(),
        "replace" => text().replace(&arg(0).to_s(), &arg(1).to_s()).into(),
        "replace_first" => text().replacen(&arg(0).to_s(), &arg(1).to_s(), 1).into(),
        "remove" => text().replace(&arg(0).to_s(), "").into(),
        "remove_first" => text().replacen(&arg(0).to_s(), "", 1).into(),
        "split" => {
            let (s, sep) = (text(), arg(0).to_s());
            let mut parts: Vec<Value> = match sep.as_str() {
                "" => s.chars().map(|c| c.to_string().into()).collect(),
                " " => s.split_whitespace().map(Value::from).collect(),
                sep => s.split(sep).map(Value::from).collect(),
            };
            // Ruby drops trailing empty fields.
            while parts.last().is_some_and(Value::is_empty) {
                parts.pop();
            }
            parts.into()
        }
        "truncate" => {
            let s = text();
            let len = args.first().map_or(50, |v| to_int(v).max(0) as usize);
            let end = args.get(1).map_or("...".into(), Value::to_s);
            if s.chars().count() > len {
                let keep = len.saturating_sub(end.chars().count());
                (s.chars().take(keep).collect::<String>() + &end).into()
            } else {
                s.into()
            }
        }
        "truncatewords" => {
            if input.is_nil() {
                return Ok(Value::Nil);
            }
            let s = text();
            let n = args.first().map_or(15, |v| to_int(v).max(1) as usize);
            let end = args.get(1).map_or("...".into(), Value::to_s);
            let words: Vec<_> = s.split_whitespace().collect();
            if words.len() > n { (words[..n].join(" ") + &end).into() } else { s.into() }
        }
        "slice" => {
            let (off, len) = (to_int(&arg(0)), args.get(1).map_or(1, to_int).max(0) as usize);
            let start = |n: usize| if off < 0 { n as i64 + off } else { off };
            match &input {
                Value::Array(a) if start(a.len()) >= 0 => {
                    a.iter().skip(start(a.len()) as usize).take(len).cloned().collect::<Vec<_>>().into()
                }
                Value::Array(_) => vec![].into(),
                _ => {
                    let s = text();
                    let st = start(s.chars().count());
                    if st < 0 { "".into() } else { s.chars().skip(st as usize).take(len).collect::<String>().into() }
                }
            }
        }
        "url_encode" | "cgi_escape" => {
            if input.is_nil() {
                return Ok(Value::Nil);
            }
            percent_encode(&text(), "-._* ").replace(' ', "+").replace('*', "%2A").into()
        }
        "url_decode" => percent_decode(&text()).into(),
        "uri_escape" => percent_encode(&text(), URL_KEEP).into(),
        "slugify" if input.is_nil() => Value::Nil,
        "slugify" => slugify(&text(), &arg(0).to_s(), false).into(),
        "number_of_words" => text().split_whitespace().count().into(),
        "size" => match &input {
            Value::Str(s) => s.chars().count().into(),
            Value::Array(a) => a.len().into(),
            Value::Object(o) => o.len().into(),
            _ => Value::Int(0),
        },

        // --- numbers
        "plus" => math(&input, &arg(0), |a, b| a.wrapping_add(b), |a, b| a + b),
        "minus" => math(&input, &arg(0), |a, b| a.wrapping_sub(b), |a, b| a - b),
        "times" => math(&input, &arg(0), |a, b| a.wrapping_mul(b), |a, b| a * b),
        "divided_by" | "modulo" => {
            let d = to_num(&arg(0));
            if matches!(d, Value::Int(0)) {
                bail!("Liquid error: divided by 0");
            }
            if name == "modulo" {
                math(&input, &d, |a, b| (a % b + b) % b, |a, b| a - b * (a / b).floor())
            } else {
                math(&input, &d, |a, b| (a as f64 / b as f64).floor() as i64, |a, b| a / b)
            }
        }
        "abs" => match to_num(&input) {
            Value::Int(i) => Value::Int(i.abs()),
            v => Value::Float(v.number().unwrap_or(0.0).abs()),
        },
        "at_least" | "at_most" => {
            let (a, b) = (to_num(&input), to_num(&arg(0)));
            let pick_b = a.compare(&b) == Some(if name == "at_least" { Ordering::Less } else { Ordering::Greater });
            if pick_b { b } else { a }
        }
        "ceil" => Value::Int(to_num(&input).number().unwrap_or(0.0).ceil() as i64),
        "floor" => Value::Int(to_num(&input).number().unwrap_or(0.0).floor() as i64),
        "round" => {
            let places = args.first().map_or(0, to_int);
            let n = to_num(&input).number().unwrap_or(0.0);
            if places > 0 {
                let m = 10f64.powi(places as i32);
                Value::Float((n * m).round() / m)
            } else {
                Value::Int(n.round() as i64)
            }
        }
        "to_integer" => Value::Int(to_int(&input)),

        // --- arrays
        "join" => {
            let sep = args.first().map_or(" ".into(), Value::to_s);
            list(&input).iter().map(Value::to_s).collect::<Vec<_>>().join(&sep).into()
        }
        "first" => input.as_array().and_then(|a| a.first().cloned()).unwrap_or_else(|| match &input {
            Value::Object(_) => input.index(&"first".into()),
            _ => Value::Nil,
        }),
        "last" => input.as_array().and_then(|a| a.last().cloned()).unwrap_or_default(),
        "reverse" => list(&input).into_iter().rev().collect::<Vec<_>>().into(),
        "concat" => {
            let mut a = list(&input);
            a.extend(arg(0).to_list());
            a.into()
        }
        "compact" => {
            let key = args.first().map(Value::to_s);
            let keep = |v: &Value| !key.as_ref().map_or(v.clone(), |k| property(v, k)).is_nil();
            list(&input).into_iter().filter(keep).collect::<Vec<_>>().into()
        }
        "uniq" => {
            let key = args.first().map(Value::to_s);
            let mut seen: Vec<Value> = vec![];
            let mut out = vec![];
            for v in list(&input) {
                let k = key.as_ref().map_or(v.clone(), |k| property(&v, k));
                if !seen.contains(&k) {
                    seen.push(k);
                    out.push(v);
                }
            }
            out.into()
        }
        "map" => {
            let key = arg(0).to_s();
            let source = if input.as_object().is_some() { vec![input.clone()] } else { list(&input) };
            source.iter().map(|v| property(v, &key)).collect::<Vec<_>>().into()
        }
        "sort" => {
            let Some(mut a) = elements(&input) else { return Ok(input) };
            match args.first().filter(|v| !v.is_nil()) {
                None => a.sort_by(sort_nil_last),
                Some(key) => {
                    let (key, last) = (key.to_s(), arg(1).as_str() == Some("last"));
                    let mut keyed: Vec<_> = a.into_iter().map(|v| (property(&v, &key), v)).collect();
                    keyed.sort_by(|(a, _), (b, _)| {
                        let o = sort_nil_last(a, b);
                        if !last && a.is_nil() != b.is_nil() { o.reverse() } else { o }
                    });
                    a = keyed.into_iter().map(|(_, v)| v).collect();
                }
            }
            a.into()
        }
        "sort_natural" => {
            let key = args.first().map(Value::to_s);
            let mut a = list(&input);
            a.sort_by_cached_key(|v| key.as_ref().map_or(v.clone(), |k| property(v, k)).to_s().to_lowercase());
            a.into()
        }
        "where" => {
            let Some(a) = elements(&input) else { return Ok(input) };
            if args.len() < 2 || arg(0).is_nil() || arg(1).is_nil() {
                // `where: "key"` keeps truthy items; a nil target returns the input.
                return Ok(if args.len() == 1 {
                    let key = arg(0).to_s();
                    a.into_iter().filter(|v| property(v, &key).truthy()).collect::<Vec<_>>().into()
                } else {
                    input
                });
            }
            let (key, target) = (arg(0).to_s(), arg(1).to_s());
            a.into_iter()
                .filter(|v| property(v, &key).to_list().iter().any(|p| p.to_s() == target))
                .collect::<Vec<_>>()
                .into()
        }
        "find" => {
            let (key, target) = (arg(0).to_s(), arg(1).to_s());
            let a = elements(&input).unwrap_or_default();
            a.into_iter().find(|v| property(v, &key).to_list().iter().any(|p| p.to_s() == target)).into()
        }
        "where_exp" | "find_exp" => {
            let Some(a) = elements(&input) else { return Ok(input) };
            let (var, cond) = (arg(0).to_s(), condition(&arg(1).to_s()));
            let mut hits = a.into_iter().filter(|v| ctx.with_var(&var, v.clone(), |c| c.test(&cond)));
            if name == "find_exp" { hits.next().into() } else { hits.collect::<Vec<_>>().into() }
        }
        "group_by" => {
            let Some(a) = elements(&input) else { return Ok(input) };
            let key = arg(0).to_s();
            group(a.into_iter().map(|v| (property(&v, &key).to_s().into(), v)).collect())
        }
        "group_by_exp" => {
            let Some(a) = elements(&input) else { return Ok(input) };
            let (var, exp) = (arg(0).to_s(), filtered(&arg(1).to_s()));
            let keyed: Result<Vec<_>> = a
                .into_iter()
                .map(|v| Ok((ctx.with_var(&var, v.clone(), |c| c.eval_filtered(&exp))?, v)))
                .collect();
            group(keyed?)
        }
        "push" | "unshift" | "pop" | "shift" => {
            let Value::Array(a) = &input else { return Ok(input) };
            let mut a = a.to_vec();
            match name {
                "push" => a.push(arg(0)),
                "unshift" => a.insert(0, arg(0)),
                "pop" => a.truncate(a.len().saturating_sub(take_n(args, 0))),
                _ => drop(a.drain(..take_n(args, 0).min(a.len()))),
            }
            a.into()
        }
        "sample" => {
            use rand::seq::SliceRandom;
            let Value::Array(a) = &input else { return Ok(input) };
            let n = take_n(args, 0);
            let mut picks: Vec<Value> = a.choose_multiple(&mut rand::thread_rng(), n).cloned().collect();
            if n == 1 { picks.pop().into() } else { picks.into() }
        }
        "array_to_sentence_string" => {
            let words: Vec<String> = list(&input).iter().map(Value::to_s).collect();
            let and = args.first().map_or("and".into(), Value::to_s);
            match &words[..] {
                [] => "".into(),
                [a] => a.into(),
                [a, b] => format!("{a} {and} {b}").into(),
                [init @ .., last] => format!("{}, {and} {last}", init.join(", ")).into(),
            }
        }

        // --- dates
        "date" => {
            let fmt = arg(0).to_s();
            match as_time(&input) {
                Some(t) if !fmt.is_empty() => time::strftime(&t, &fmt).into(),
                _ => input,
            }
        }
        "date_to_string" | "date_to_long_string" | "date_to_xmlschema" | "date_to_rfc822" => {
            if input.to_s().is_empty() {
                return Ok(input);
            }
            let Some(t) = as_time(&input) else {
                bail!("Invalid Date: '{}' is not a valid datetime.", input.to_s());
            };
            match name {
                "date_to_string" => date_string(&t, "%b", args),
                "date_to_long_string" => date_string(&t, "%B", args),
                "date_to_xmlschema" => time::xmlschema(&t),
                _ => time::strftime(&t, "%a, %d %b %Y %H:%M:%S %z"),
            }
            .into()
        }

        // --- Jekyll
        "default" => {
            let allow_false = kwargs.iter().any(|(k, v)| k == "allow_false" && v.truthy());
            let missing = !input.truthy() && !(allow_false && matches!(input, Value::Bool(false)));
            if missing || input.is_empty() { arg(0) } else { input }
        }
        "relative_url" if input.is_nil() => Value::Nil,
        "relative_url" => relative_url(&site(), &url_input(&input)).into(),
        "absolute_url" if input.is_nil() => Value::Nil,
        "absolute_url" => absolute_url(&site(), &url_input(&input)).into(),
        "strip_index" => {
            let s = text();
            s.strip_suffix("/index.html").or(s.strip_suffix("/index.htm")).map(|s| format!("{s}/")).unwrap_or(s).into()
        }
        "jsonify" => input.to_json().to_string().into(),
        "seo_json_escape" => text().replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026").into(),
        "inspect" => xml_escape(&input.inspect()).into(),
        "markdownify" => ctx.host.markdown(&text()).into(),
        "smartify" => {
                static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(#?\w+;)?|</?[A-Za-z][^<>]*>|[<>]").unwrap());
                let escaped = BARE.replace_all(&text(), |c: &regex::Captures| match &c[0] {
                    "&" => "&amp;".to_string(),
                    "<" => "&lt;".to_string(),
                    ">" => "&gt;".to_string(),
                    whole => whole.to_string(),
                }).into_owned();
                crate::markdown::smartify(&escaped).into()
            }
        "scssify" | "sassify" => ctx.host.sass(&text(), name == "sassify")?.into(),
        // Unknown filters pass their input through, as in Jekyll's default mode.
        _ => input,
    })
}
