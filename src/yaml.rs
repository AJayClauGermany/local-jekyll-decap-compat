//! YAML loading with Ruby (Psych, YAML 1.1) semantics.
//!
//! Old Jekyll sites rely on things a strict YAML 1.2 parser rejects or reads
//! differently: `yes`/`no` booleans, dates, duplicate keys, merge keys.

use crate::value::{Map, Value};
use anyhow::{anyhow, Result};
use chrono::{FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Utc};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;
use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser};
use yaml_rust2::scanner::{Marker, TScalarStyle};

enum Frame {
    Seq(Vec<Value>, usize),
    Map(Map, Option<String>, usize),
}

#[derive(Default)]
struct Builder {
    stack: Vec<Frame>,
    anchors: HashMap<usize, Value>,
    root: Option<Value>,
}

impl Builder {
    fn push(&mut self, value: Value, plain: bool) {
        match self.stack.last_mut() {
            None => self.root = self.root.take().or(Some(value)),
            Some(Frame::Seq(items, _)) => items.push(value),
            Some(Frame::Map(map, key, _)) => match key.take() {
                None => *key = Some(if value.is_nil() { String::new() } else { value.to_s() }),
                Some(k) if k == "<<" && !plain => {
                    for source in if value.as_object().is_some() { vec![value.clone()] } else { value.to_list() } {
                        for (k, v) in source.as_object().into_iter().flatten() {
                            map.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                    }
                }
                Some(k) => {
                    map.insert(k, value);
                }
            },
        }
    }

    fn close(&mut self) {
        let (value, anchor) = match self.stack.pop() {
            Some(Frame::Seq(items, a)) => (Value::from(items), a),
            Some(Frame::Map(map, _, a)) => (Value::from(map), a),
            None => return,
        };
        if anchor > 0 {
            self.anchors.insert(anchor, value.clone());
        }
        self.push(value, false);
    }
}

impl MarkedEventReceiver for Builder {
    fn on_event(&mut self, ev: Event, _: Marker) {
        match ev {
            Event::Scalar(text, style, anchor, tag) => {
                let forced_str = tag.is_some_and(|t| t.suffix == "str");
                let plain = style == TScalarStyle::Plain && !forced_str;
                let is_key = matches!(self.stack.last(), Some(Frame::Map(_, None, _)));
                let value = if plain && !is_key { resolve(&text) } else { Value::from(text) };
                if anchor > 0 {
                    self.anchors.insert(anchor, value.clone());
                }
                self.push(value, true);
            }
            Event::SequenceStart(a, _) => self.stack.push(Frame::Seq(vec![], a)),
            Event::MappingStart(a, _) => self.stack.push(Frame::Map(Map::new(), None, a)),
            Event::SequenceEnd | Event::MappingEnd => self.close(),
            Event::Alias(id) => {
                let v = self.anchors.get(&id).cloned().unwrap_or_default();
                self.push(v, false);
            }
            _ => {}
        }
    }
}

static INT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[-+]?(0|[1-9][\d_,]*)$").unwrap());
static FLOAT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[-+]?(\d[\d_,]*)?\.\d*([eE][-+]?\d+)?$|^[-+]?\d+[eE][-+]?\d+$").unwrap());
static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{1,2}-\d{1,2}$").unwrap());
static TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d{4}-\d{1,2}-\d{1,2})(?:[Tt]|\s+)(\d{1,2}:\d\d:\d\d)(?:\.\d*)?\s*(Z|[-+]\d{1,2}(?::?\d\d)?)?$").unwrap()
});

/// Resolve an unquoted scalar the way Ruby does.
fn resolve(s: &str) -> Value {
    match s {
        "" | "~" | "null" | "Null" | "NULL" => return Value::Nil,
        "true" | "True" | "TRUE" | "yes" | "Yes" | "YES" | "on" | "On" | "ON" => return Value::Bool(true),
        "false" | "False" | "FALSE" | "no" | "No" | "NO" | "off" | "Off" | "OFF" => return Value::Bool(false),
        _ => {}
    }
    let first = s.as_bytes()[0];
    if !(first.is_ascii_digit() || matches!(first, b'-' | b'+' | b'.')) {
        return s.into();
    }
    let digits = || s.replace(['_', ','], "");
    if INT.is_match(s) {
        if let Ok(i) = digits().parse() {
            return Value::Int(i);
        }
    }
    if s.len() > 1 && s.starts_with('0') && s.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return i64::from_str_radix(s, 8).map(Value::Int).unwrap_or_else(|_| s.into());
    }
    if s.len() > 1 && FLOAT.is_match(s) {
        if let Ok(f) = digits().parse() {
            return Value::Float(f);
        }
    }
    if DATE.is_match(s) {
        return NaiveDate::parse_from_str(s, "%Y-%m-%d").map(Value::Date).unwrap_or_else(|_| s.into());
    }
    parse_time(s).unwrap_or_else(|| s.into())
}

/// Parse a YAML timestamp. Without an offset the time is UTC, as in Ruby.
pub fn parse_time(s: &str) -> Option<Value> {
    let c = TIME.captures(s)?;
    let naive = NaiveDateTime::parse_from_str(&format!("{} {}", &c[1], &c[2]), "%Y-%m-%d %H:%M:%S").ok()?;
    let offset = match c.get(3).map(|m| m.as_str()) {
        None | Some("Z") => return Some(Value::Time(Utc.from_utc_datetime(&naive).fixed_offset())),
        Some(o) => {
            let digits: String = o[1..].chars().filter(char::is_ascii_digit).collect();
            let (h, m) = if digits.len() > 2 { digits.split_at(digits.len() - 2) } else { (digits.as_str(), "0") };
            let secs = h.parse::<i32>().ok()? * 3600 + m.parse::<i32>().ok()? * 60;
            FixedOffset::east_opt(if o.starts_with('-') { -secs } else { secs })?
        }
    };
    offset.from_local_datetime(&naive).single().map(Value::Time)
}

pub fn parse(text: &str) -> Result<Value> {
    let mut builder = Builder::default();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    Parser::new_from_str(text).load(&mut builder, false).map_err(|e| anyhow!("{e}"))?;
    Ok(builder.root.unwrap_or_default())
}

pub fn parse_map(text: &str) -> Result<Map> {
    match parse(text)? {
        Value::Object(o) => Ok(o.as_ref().clone()),
        Value::Nil => Ok(Map::new()),
        _ => Err(anyhow!("expected `key: value` pairs")),
    }
}

/// Split `---` front matter from the body. `None` when there is no front matter.
pub fn split_front_matter(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = text.strip_prefix("---")?;
    let nl = rest.find('\n')?;
    if !rest[..nl].trim().is_empty() {
        return None;
    }
    let rest = &rest[nl + 1..];
    let mut pos = 0;
    for line in rest.split_inclusive('\n') {
        if matches!(line.trim_end(), "---" | "...") {
            let mut body = &rest[pos + line.len()..];
            // Jekyll's regular expression also takes the blank lines that follow.
            while let Some((_, more)) = body.split_once('\n').filter(|(l, _)| l.trim().is_empty()) {
                body = more;
            }
            return Some((&rest[..pos], body));
        }
        pos += line.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruby_scalars() {
        let v = parse("a: yes\nb: 010\nc: 1.5\nd: 2020-01-02\ne: '2020-01-02'\nf: 2020-01-02 10:00:00 +0200\ng: v1.2\nh: 1_000").unwrap();
        assert!(matches!(v.get("a"), Value::Bool(true)));
        assert_eq!(v.get("b").to_s(), "8");
        assert_eq!(v.get("c").to_s(), "1.5");
        assert!(matches!(v.get("d"), Value::Date(_)));
        assert!(matches!(v.get("e"), Value::Str(_)));
        assert_eq!(v.get("f").to_s(), "2020-01-02 10:00:00 +0200");
        assert_eq!(v.get("g").to_s(), "v1.2");
        assert_eq!(v.get("h").to_s(), "1000");
    }

    #[test]
    fn duplicates_merge_keys_and_aliases() {
        let v = parse("x: &x {a: 1, b: 2}\ny:\n  <<: *x\n  b: 3\ny2: *x\ndup: 1\ndup: 2").unwrap();
        assert_eq!(v.get("y").get("a").to_s(), "1");
        assert_eq!(v.get("y").get("b").to_s(), "3");
        assert_eq!(v.get("y2").get("b").to_s(), "2");
        assert_eq!(v.get("dup").to_s(), "2");
    }

    #[test]
    fn front_matter() {
        assert_eq!(split_front_matter("---\na: 1\n---\nhi"), Some(("a: 1\n", "hi")));
        assert_eq!(split_front_matter("---\r\n---\r\nhi"), Some(("", "hi")));
        assert_eq!(split_front_matter("hi\n---\n"), None);
    }
}
