//! Read-only preflight of the JTDX database. The receiver owns its own cache.
use chrono::NaiveDate;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(in crate::app) enum CallDatabase {
    #[default]
    Missing,
    Unreadable,
    Empty,
    Ready {
        date: Option<String>,
    },
}

impl CallDatabase {
    pub(in crate::app) fn inspect() -> Self {
        // Same order as JTDX searchcalls. The last location is for workspace builds.
        let app = std::env::current_exe()
            .ok()
            .map(|p| p.with_file_name("ALLCALL7.TXT"));
        let cwd = std::env::current_dir().ok().map(|p| p.join("ALLCALL7.TXT"));
        let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ft8rs-core/ALLCALL7.TXT");
        Self::read([app, cwd, Some(dev)].into_iter().flatten())
    }

    fn read(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut status = Self::Missing;
        for path in paths {
            match std::fs::read_to_string(path) {
                Ok(text) => {
                    let mut date = None;
                    for line in text.lines().map(str::trim) {
                        if let Some(header) = line.strip_prefix("//") {
                            if let Some(stamp) = header.trim().strip_prefix("Updated on ") {
                                date = parse_date(stamp).map(|d| d.to_string());
                            }
                        } else if !line.trim_end_matches(',').is_empty() {
                            return Self::Ready { date };
                        }
                    }
                    // An empty but readable file shadows all later candidates.
                    return Self::Empty;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => status = Self::Unreadable,
            }
        }
        status
    }
}

// Use the supplier's update date. Package and copy timestamps are unrelated.
fn parse_date(stamp: &str) -> Option<NaiveDate> {
    let stamp = stamp.trim_end_matches('.');
    if let Ok(d) = NaiveDate::parse_from_str(stamp, "%Y-%m-%d") {
        return Some(d);
    }
    let (month, rest) = stamp.split_once(' ')?;
    let (ordinal, year) = rest.split_once(", ")?;
    let day = ordinal.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    NaiveDate::parse_from_str(&format!("{month} {day} {year}"), "%B %d %Y").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_readable_database_wins_and_dates_come_only_from_headers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ALLCALL7.TXT");
        let fallback = dir.path().join("fallback");
        let inspect = || CallDatabase::read([path.clone(), fallback.clone()]);
        assert!(matches!(inspect(), CallDatabase::Missing));
        std::fs::write(&path, [0xff]).unwrap();
        assert!(matches!(inspect(), CallDatabase::Unreadable));
        std::fs::write(
            &fallback,
            "// Updated on December 17th, 2025.\r\nK1ABC,\r\n",
        )
        .unwrap();
        assert!(matches!(inspect(), CallDatabase::Ready{date:Some(d)} if d == "2025-12-17"));
        std::fs::write(&path, "// no calls\n").unwrap();
        assert!(matches!(inspect(), CallDatabase::Empty));
        std::fs::write(&path, "K1ABC,\n").unwrap();
        assert!(matches!(inspect(), CallDatabase::Ready { date: None }));
    }
}
