//! Ruby-flavoured date parsing and `strftime`.

use crate::value::Value;
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc};

pub type Time = DateTime<FixedOffset>;

/// The site time zone. GitHub Pages builds in UTC unless `timezone` is set.
#[derive(Clone, Copy, Debug, Default)]
pub struct Zone(pub Option<chrono_tz::Tz>);

impl Zone {
    pub fn localize(&self, t: Time) -> Time {
        match self.0 {
            Some(tz) => t.with_timezone(&tz).fixed_offset(),
            None => t.with_timezone(&Utc).fixed_offset(),
        }
    }

    pub fn from_naive(&self, n: NaiveDateTime) -> Time {
        match self.0 {
            Some(tz) => tz.from_local_datetime(&n).earliest().map(|t| t.fixed_offset()),
            None => None,
        }
        .unwrap_or_else(|| Utc.from_utc_datetime(&n).fixed_offset())
    }
}

/// Convert any date-like value to a time in the site's zone.
pub fn to_time(v: &Value, zone: Zone, now: Time) -> Option<Time> {
    match v {
        Value::Time(t) => Some(zone.localize(*t)),
        Value::Date(d) => Some(zone.from_naive(d.and_time(NaiveTime::MIN))),
        Value::Int(i) => Utc.timestamp_opt(*i, 0).single().map(|t| zone.localize(t.fixed_offset())),
        Value::Str(s) => parse(s.trim(), zone, now),
        _ => None,
    }
}

fn parse(s: &str, zone: Zone, now: Time) -> Option<Time> {
    match s.to_lowercase().as_str() {
        "" => return None,
        "now" | "today" => return Some(zone.localize(now)),
        _ => {}
    }
    if s.len() > 4 && s.bytes().all(|b| b.is_ascii_digit()) {
        return to_time(&Value::Int(s.parse().ok()?), zone, now);
    }
    if let Some(Value::Time(t)) = crate::yaml::parse_time(s) {
        // Without an explicit offset, Ruby's Time.parse assumes local time.
        let has_offset = s.ends_with('Z') || s.get(10..).is_some_and(|r| r.contains(['+', '-']));
        return Some(if has_offset { zone.localize(t) } else { zone.from_naive(t.naive_utc()) });
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(s).or_else(|_| DateTime::parse_from_rfc2822(s)) {
        return Some(zone.localize(t));
    }
    if let Ok(t) = DateTime::parse_from_str(s, "%Y-%m-%d %H:%M %z") {
        return Some(zone.localize(t));
    }
    for f in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%B %d, %Y %H:%M", "%d %B %Y %H:%M"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(s, f) {
            return Some(zone.from_naive(n));
        }
    }
    let day = |n: NaiveDate| Some(zone.from_naive(n.and_time(NaiveTime::MIN)));
    for f in ["%Y-%m-%d", "%Y/%m/%d", "%B %d, %Y", "%b %d, %Y", "%B %d %Y", "%d %B %Y", "%d %b %Y", "%a, %d %b %Y", "%A, %B %d, %Y", "%d-%m-%Y", "%d.%m.%Y", "%Y%m%d"] {
        if let Ok(n) = NaiveDate::parse_from_str(s, f) {
            return day(n);
        }
    }
    let parts: Vec<&str> = s.split(['-', ' ']).collect();
    if let [y, m] = parts[..] {
        if let (Ok(y), Ok(m)) = (y.parse::<i32>(), m.parse::<u32>()) {
            if y > 999 {
                return NaiveDate::from_ymd_opt(y, m, 1).and_then(day);
            }
        }
        if let Ok(n) = NaiveDate::parse_from_str(&format!("1 {m} {y}"), "%d %Y %B") {
            return day(n);
        }
    }
    None
}

pub fn xmlschema(t: &Time) -> String {
    t.format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

/// Ruby's `strftime`, including its `-`, `0`, `^`, `_` and width flags.
pub fn strftime(t: &Time, fmt: &str) -> String {
    let mut out = String::new();
    let mut it = fmt.chars().peekable();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut spec = String::from("%");
        let (mut pad, mut upper, mut colons, mut width) = (None, false, 0, String::new());
        let directive = loop {
            let Some(d) = it.next() else { break None };
            spec.push(d);
            match d {
                '-' | '_' => pad = Some(d),
                '0' if width.is_empty() => pad = Some('0'),
                '^' => upper = true,
                '#' => upper = true,
                ':' => colons += 1,
                '0'..='9' => width.push(d),
                d => break Some(d),
            }
        };
        let Some(d) = directive else {
            out.push_str(&spec);
            break;
        };
        let num = |v: i64, w: usize, default: char| {
            let w = width.parse().unwrap_or(w);
            match pad {
                Some('-') => v.to_string(),
                Some('_') => format!("{v:>w$}"),
                Some('0') => format!("{v:0>w$}"),
                _ if default == ' ' => format!("{v:>w$}"),
                _ => format!("{v:0>w$}"),
            }
        };
        let hour12 = |t: &Time| i64::from(t.hour12().1);
        let s = match d {
            'Y' => num(t.year().into(), 1, '0'),
            'C' => num((t.year() / 100).into(), 2, '0'),
            'y' => num((t.year() % 100).into(), 2, '0'),
            'm' => num(t.month().into(), 2, '0'),
            'd' => num(t.day().into(), 2, '0'),
            'e' => num(t.day().into(), 2, ' '),
            'j' => num(t.ordinal().into(), 3, '0'),
            'H' => num(t.hour().into(), 2, '0'),
            'k' => num(t.hour().into(), 2, ' '),
            'I' => num(hour12(t), 2, '0'),
            'l' => num(hour12(t), 2, ' '),
            'M' => num(t.minute().into(), 2, '0'),
            'S' => num(t.second().into(), 2, '0'),
            'L' => format!("{:03}", t.timestamp_subsec_millis()),
            'N' => format!("{:09}", t.timestamp_subsec_nanos()),
            's' => t.timestamp().to_string(),
            'u' => t.weekday().number_from_monday().to_string(),
            'w' => t.weekday().num_days_from_sunday().to_string(),
            'G' => t.iso_week().year().to_string(),
            'V' => num(t.iso_week().week().into(), 2, '0'),
            'P' => t.format("%P").to_string(),
            'p' => t.format("%p").to_string(),
            'z' if colons > 0 => t.format("%:z").to_string(),
            'Z' if t.offset().local_minus_utc() == 0 => "UTC".into(),
            'Z' => t.format("%z").to_string(),
            '%' => "%".into(),
            'n' => "\n".into(),
            't' => "\t".into(),
            'c' => t.format("%a %b %e %H:%M:%S %Y").to_string(),
            'x' | 'D' => t.format("%m/%d/%y").to_string(),
            'X' | 'T' => t.format("%H:%M:%S").to_string(),
            'A' | 'a' | 'B' | 'b' | 'h' | 'z' | 'F' | 'R' | 'r' | 'U' | 'W' | 'g' => {
                t.format(&format!("%{d}")).to_string()
            }
            _ => spec.clone(),
        };
        out.push_str(&if upper { s.to_uppercase() } else { s });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        let z = Zone::default();
        let now = z.from_naive(NaiveDate::from_ymd_opt(2024, 3, 5).unwrap().and_hms_opt(7, 8, 9).unwrap());
        assert_eq!(strftime(&now, "%b %-d, %Y %e|%^b|%-I:%M %p|%j"), "Mar 5, 2024  5|MAR|7:08 AM|065");
        assert_eq!(strftime(&now, "%Q 100%"), "%Q 100%");
        let t = |s: &str| to_time(&s.into(), z, now).map(|t| xmlschema(&t));
        assert_eq!(t("2020-01-02").as_deref(), Some("2020-01-02T00:00:00+00:00"));
        assert_eq!(t("2020-01-02 10:00:00 -0500").as_deref(), Some("2020-01-02T15:00:00+00:00"));
        assert_eq!(t("January 2, 2020").as_deref(), Some("2020-01-02T00:00:00+00:00"));
        assert_eq!(t("nonsense"), None);
    }
}
