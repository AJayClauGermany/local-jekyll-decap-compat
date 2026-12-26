//! The dynamic value type shared by YAML, Liquid and the site model.

use chrono::{DateTime, FixedOffset, NaiveDate};
use indexmap::IndexMap;
use std::cmp::Ordering;
use std::sync::Arc;

pub type Map = IndexMap<String, Value>;

/// Cheap to clone: containers and strings are reference counted.
#[derive(Clone, Debug, Default)]
pub enum Value {
    #[default]
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Arc<str>),
    Array(Arc<Vec<Value>>),
    Object(Arc<Map>),
    /// Ruby `Time`
    Time(DateTime<FixedOffset>),
    /// Ruby `Date`
    Date(NaiveDate),
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::Str(s.into())
    }
}
impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::Str(s.into())
    }
}
impl From<&String> for Value {
    fn from(s: &String) -> Self {
        Value::Str(s.as_str().into())
    }
}
impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Bool(b)
    }
}
impl From<i64> for Value {
    fn from(i: i64) -> Self {
        Value::Int(i)
    }
}
impl From<usize> for Value {
    fn from(i: usize) -> Self {
        Value::Int(i as i64)
    }
}
impl From<Vec<Value>> for Value {
    fn from(a: Vec<Value>) -> Self {
        Value::Array(Arc::new(a))
    }
}
impl From<Map> for Value {
    fn from(m: Map) -> Self {
        Value::Object(Arc::new(m))
    }
}
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(o: Option<T>) -> Self {
        o.map(Into::into).unwrap_or(Value::Nil)
    }
}

impl Value {
    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }

    /// Only `nil` and `false` are falsy in Liquid.
    pub fn truthy(&self) -> bool {
        !matches!(self, Value::Nil | Value::Bool(false))
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_time(&self) -> Option<DateTime<FixedOffset>> {
        match self {
            Value::Time(t) => Some(*t),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<Value>> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&Map> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Value::Str(s) => s.is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        }
    }

    pub fn is_blank(&self) -> bool {
        match self {
            Value::Nil | Value::Bool(false) => true,
            Value::Str(s) => s.trim().is_empty(),
            _ => self.is_empty(),
        }
    }

    /// Plain key lookup, without Liquid's `size`/`first`/`last` helpers.
    pub fn get(&self, key: &str) -> &Value {
        static NIL: Value = Value::Nil;
        self.as_object().and_then(|o| o.get(key)).unwrap_or(&NIL)
    }

    /// Liquid property lookup (`foo.bar`, `foo[0]`, `foo.size`).
    pub fn index(&self, key: &Value) -> Value {
        match self {
            Value::Array(a) => {
                if let Value::Int(i) = key {
                    let i = if *i < 0 { a.len() as i64 + i } else { *i };
                    return usize::try_from(i).ok().and_then(|i| a.get(i)).cloned().unwrap_or_default();
                }
                match key.as_str() {
                    Some("size") => a.len().into(),
                    Some("first") => a.first().cloned().unwrap_or_default(),
                    Some("last") => a.last().cloned().unwrap_or_default(),
                    _ => Value::Nil,
                }
            }
            Value::Object(o) => {
                let k = key.to_s();
                if let Some(v) = o.get(k.as_str()) {
                    return v.clone();
                }
                match k.as_str() {
                    "size" => o.len().into(),
                    "first" => o.iter().next().map(|(k, v)| pair(k, v)).unwrap_or_default(),
                    _ => Value::Nil,
                }
            }
            Value::Str(s) if key.as_str() == Some("size") => s.chars().count().into(),
            _ => Value::Nil,
        }
    }

    /// Ruby `to_s`, as used when Liquid prints a value.
    pub fn to_s(&self) -> String {
        match self {
            Value::Nil => String::new(),
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => float_to_s(*f),
            Value::Str(s) => s.to_string(),
            Value::Array(a) => a.iter().map(Value::to_s).collect(),
            Value::Object(_) => self.inspect(),
            Value::Time(t) => t.format("%Y-%m-%d %H:%M:%S %z").to_string(),
            Value::Date(d) => d.format("%Y-%m-%d").to_string(),
        }
    }

    pub fn inspect(&self) -> String {
        match self {
            Value::Nil => "nil".into(),
            Value::Str(s) => format!("{s:?}"),
            Value::Array(a) => format!("[{}]", a.iter().map(Value::inspect).collect::<Vec<_>>().join(", ")),
            Value::Object(o) => format!(
                "{{{}}}",
                o.iter().map(|(k, v)| format!("{k:?}=>{}", v.inspect())).collect::<Vec<_>>().join(", ")
            ),
            v => v.to_s(),
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::Value as J;
        match self {
            Value::Nil => J::Null,
            Value::Bool(b) => J::Bool(*b),
            Value::Int(i) => (*i).into(),
            Value::Float(f) => serde_json::Number::from_f64(*f).map(J::Number).unwrap_or(J::Null),
            Value::Array(a) => J::Array(a.iter().map(Value::to_json).collect()),
            Value::Object(o) => J::Object(o.iter().map(|(k, v)| (k.clone(), v.to_json())).collect()),
            v => J::String(v.to_s()),
        }
    }

    pub fn from_json(j: &serde_json::Value) -> Value {
        use serde_json::Value as J;
        match j {
            J::Null => Value::Nil,
            J::Bool(b) => Value::Bool(*b),
            J::Number(n) => n.as_i64().map(Value::Int).unwrap_or_else(|| Value::Float(n.as_f64().unwrap_or(0.0))),
            J::String(s) => s.as_str().into(),
            J::Array(a) => a.iter().map(Value::from_json).collect::<Vec<_>>().into(),
            J::Object(o) => o.iter().map(|(k, v)| (k.clone(), Value::from_json(v))).collect::<Map>().into(),
        }
    }

    /// Ruby `Array(value)`: nil becomes empty, scalars are wrapped.
    pub fn to_list(&self) -> Vec<Value> {
        match self {
            Value::Nil => vec![],
            Value::Array(a) => a.to_vec(),
            v => vec![v.clone()],
        }
    }

    /// Jekyll's `pluralized_array`: a list, or a whitespace separated string.
    pub fn to_word_list(&self) -> Vec<Value> {
        match self {
            Value::Str(s) => s.split_whitespace().map(Value::from).collect(),
            v => v.to_list().into_iter().filter(|v| !v.is_nil()).collect(),
        }
    }

    pub fn number(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn compare(&self, other: &Value) -> Option<Ordering> {
        match (self, other) {
            (Value::Str(a), Value::Str(b)) => Some(a.cmp(b)),
            (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
            (Value::Array(a), Value::Array(b)) => {
                for (x, y) in a.iter().zip(b.iter()) {
                    match x.compare(y)? {
                        Ordering::Equal => {}
                        o => return Some(o),
                    }
                }
                Some(a.len().cmp(&b.len()))
            }
            (Value::Time(a), Value::Time(b)) => Some(a.cmp(b)),
            (Value::Date(a), Value::Date(b)) => Some(a.cmp(b)),
            (Value::Time(a), Value::Date(b)) => Some(a.date_naive().cmp(b)),
            (Value::Date(a), Value::Time(b)) => Some(a.cmp(&b.date_naive())),
            _ => self.number()?.partial_cmp(&other.number()?),
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Nil, Value::Nil) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => Arc::ptr_eq(a, b) || a == b,
            (Value::Object(a), Value::Object(b)) => {
                if Arc::ptr_eq(a, b) {
                    return true;
                }
                // Documents are compared by identity, which also avoids deep walks.
                match (a.get("relative_path"), b.get("relative_path")) {
                    (Some(x), Some(y)) => x == y && a.get("url") == b.get("url"),
                    _ => a == b,
                }
            }
            _ => self.compare(other) == Some(Ordering::Equal),
        }
    }
}

pub fn pair(k: &str, v: &Value) -> Value {
    vec![Value::from(k), v.clone()].into()
}

pub fn float_to_s(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e16 {
        format!("{f:.1}")
    } else {
        f.to_string()
    }
}

/// Recursively merge `over` into `base`; scalars and arrays in `over` win.
pub fn deep_merge(base: &Map, over: &Map) -> Map {
    let mut out = base.clone();
    for (k, v) in over {
        let merged = match (out.get(k), v) {
            (Some(Value::Object(a)), Value::Object(b)) => deep_merge(a, b).into(),
            (Some(Value::Object(_)), Value::Nil) => continue,
            _ => v.clone(),
        };
        out.insert(k.clone(), merged);
    }
    out
}
