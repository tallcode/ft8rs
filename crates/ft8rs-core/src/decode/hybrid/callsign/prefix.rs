//! Load a complete local CTY file on explicit request only. Syntax reference:
//! WSJT-X cty.dat 967c85a6. No exact callsign overrides enter this table.
use std::{collections::HashSet, path::Path};
#[derive(Debug)]
pub(crate) struct Prefixes {
    items: HashSet<String>,
    max: usize,
}
fn zone(s: &str, max: u8) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<u8>().is_ok_and(|n| (1..=max).contains(&n))
}
fn coord(s: &str, max: f64) -> bool {
    s.parse::<f64>()
        .is_ok_and(|x| x.is_finite() && x.abs() <= max)
}
fn continent(s: &str) -> bool {
    matches!(s, "NA" | "SA" | "AF" | "EU" | "AS" | "OC" | "AN")
}
fn alias(s: &str) -> Option<(&str, bool)> {
    let exact = s.starts_with('=');
    let s = s.strip_prefix('=').unwrap_or(s);
    let (key, mut rest) = s.split_at(s.find(['(', '[', '{', '<', '~']).unwrap_or(s.len()));
    if !key
        .bytes()
        .any(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        || !key
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase() || b == b'/')
        || key.starts_with('/')
        || key.ends_with('/')
        || key.contains("//")
    {
        return None;
    }
    let mut seen = 0;
    while !rest.is_empty() {
        let (end, bit) = match rest.as_bytes()[0] {
            b'(' => (')', 1),
            b'[' => (']', 2),
            b'{' => ('}', 4),
            b'<' => ('>', 8),
            b'~' => ('~', 16),
            _ => return None,
        };
        let (v, tail) = rest[1..].split_once(end)?;
        let ok = match bit {
            1 => zone(v, 40),
            2 => zone(v, 90),
            4 => continent(v),
            8 => v
                .split_once('/')
                .is_some_and(|(a, b)| coord(a, 90.) && coord(b, 180.)),
            _ => coord(v, 24.),
        };
        if !ok || seen & bit != 0 {
            return None;
        }
        seen |= bit;
        rest = tail;
    }
    Some((key, exact))
}
impl Prefixes {
    fn open(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Err("cty.dat missing or not a regular file".into());
        }
        let data =
            std::fs::read_to_string(path).map_err(|e| format!("cty.dat unreadable ({e})"))?;
        Self::parse(&data)
    }
    pub(crate) fn local() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        Self::open(&exe.with_file_name("cty.dat"))
    }
    fn parse(data: &str) -> Result<Self, String> {
        let mut items = HashSet::new();
        let data = data.trim_start_matches('\u{feff}').trim();
        if !data.ends_with(';') {
            return Err("cty.dat empty or truncated".into());
        }
        for (n, entry) in data.split_terminator(';').enumerate() {
            let err = || format!("invalid cty.dat record {}", n + 1);
            let (head, body) = entry.trim().split_once('\n').ok_or_else(err)?;
            let parts: Vec<_> = head.split(':').map(str::trim).collect();
            let [name, cq, itu, ct, lat, lon, utc, primary, ""] = parts.as_slice() else {
                return Err(err());
            };
            let primary = primary.strip_prefix('*').unwrap_or(primary);
            if name.is_empty()
                || name.chars().any(char::is_control)
                || !zone(cq, 40)
                || !zone(itu, 90)
                || !continent(ct)
                || !coord(lat, 90.)
                || !coord(lon, 180.)
                || !coord(utc, 24.)
                || primary
                    .split('/')
                    .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_alphanumeric()))
            {
                return Err(err());
            }
            for token in body.split(',') {
                let (key, exact) = alias(token.trim()).ok_or_else(err)?;
                if !exact {
                    items.insert(key.to_owned());
                }
            }
        }
        let max = items
            .iter()
            .map(String::len)
            .max()
            .ok_or("cty.dat contains no prefixes")?;
        Ok(Self { items, max })
    }
    pub(super) fn longest(&self, key: &str) -> Option<&str> {
        if !key.is_ascii() {
            return None;
        }
        (1..=key.len().min(self.max))
            .rev()
            .find_map(|n| self.items.get(&key[..n]).map(String::as_str))
    }
    #[cfg(test)]
    pub(super) fn fixture() -> Self {
        Self::parse(include_str!("../../../../cty.dat")).unwrap()
    }
}

#[test]
fn bundled_table_excludes_exact_calls() {
    let p = Prefixes::fixture();
    assert_eq!(p.longest("CT3IQ"), Some("CT3"));
    assert_eq!(p.longest("B0A"), Some("B0"));
    assert!(!p.items.contains("VERSION"));
}
#[test]
fn all_or_nothing() {
    let header = "Test: 25: 45: AS: 30: -125: -8: *B:";
    let good = format!("\u{feff}{header}\r\n B,BD(24)[44]{{AS}}<10/-123>~-8~,=K1JT;");
    let p = Prefixes::parse(&good).unwrap();
    assert_eq!(p.longest("BD5A"), Some("BD"));
    assert_eq!(p.longest("K1JT"), None);
    assert!(Prefixes::open(Path::new("nonexistent/subdir/cty.dat")).is_err());
    for bad in [
        "",
        "<html>",
        "X;;",
        "junk;",
        "B",
        "=K1JT;",
        "B(41);",
        "B[91];",
        "B{XX};",
        "B<5/181>;",
        "B~,A;",
        "B,,Z;",
        "B@;",
        "B;bad;",
    ] {
        assert!(
            Prefixes::parse(&format!("{header}\n{bad}")).is_err(),
            "{bad}"
        );
    }
    for invalid in [
        good.replace("AS:", "??:"),
        good.replace("30:", "NaN:"),
        good.replace("-125:", "181:"),
        good.replace("25:", "0:"),
        good.replace("45:", "99:"),
    ] {
        assert!(Prefixes::parse(&invalid).is_err());
    }
}
