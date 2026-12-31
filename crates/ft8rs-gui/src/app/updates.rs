//! Session-only update checks for the stable ft8.rs application release.
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use chrono::{Local, NaiveDate};
use semver::Version;

const MANIFEST_URL: &str = "https://ft8.rs/latest.json";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Error {
    Network,
    Timeout,
    InvalidManifest,
    Worker,
}

impl From<ureq::Error> for Error {
    fn from(error: ureq::Error) -> Self {
        match error {
            ureq::Error::Timeout(_) => Self::Timeout,
            ureq::Error::BodyExceedsLimit(_) => Self::InvalidManifest,
            _ => Self::Network,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Status {
    Available,
    Current,
    Ahead,
}

fn compare(local: &str, latest: &Version) -> Status {
    // Only ordinary X.Y.Z builds participate in version ordering. A local build
    // may use a placeholder version unrelated to its source revision.
    let Ok(current) = Version::parse(local) else {
        return Status::Available;
    };
    if !current.pre.is_empty() || !current.build.is_empty() {
        return Status::Available;
    }
    match current.cmp_precedence(latest) {
        std::cmp::Ordering::Less => Status::Available,
        std::cmp::Ordering::Equal => Status::Current,
        std::cmp::Ordering::Greater => Status::Ahead,
    }
}

fn parse_manifest(bytes: &[u8]) -> Result<Version, Error> {
    let data: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| Error::InvalidManifest)?;
    let raw = data["version"].as_str().ok_or(Error::InvalidManifest)?;
    let version = Version::parse(raw).map_err(|_| Error::InvalidManifest)?;
    if data["schema_version"] != 1
        || data["channel"] != "stable"
        || !version.pre.is_empty()
        || data["tag"] != format!("v{raw}")
    {
        return Err(Error::InvalidManifest);
    }
    Ok(version)
}

fn fetch_latest() -> Result<Version, Error> {
    let agent = super::https_agent(Duration::from_secs(5));
    let mut response = agent
        .get(MANIFEST_URL)
        .header("Accept", "application/json")
        .call()?;
    if response.status() != 200 {
        return Err(Error::Network);
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(64 * 1024)
        .read_to_vec()?;
    parse_manifest(&body)
}

// Startup and Settings share one session-only history of automatic checks.
#[derive(Default)]
pub(super) struct Check {
    pending: Option<Receiver<Result<Version, Error>>>,
    last_attempt: Option<NaiveDate>,
    // A later manual retry must not restart automatic checks in this session.
    found_update: bool,
    latest: Option<(Version, Status)>,
    error: Option<Error>,
}

impl Check {
    pub(super) fn check_if_due(&mut self) {
        let today = Local::now().date_naive();
        if self.due(today) {
            self.start(today);
        }
    }

    fn due(&self, today: NaiveDate) -> bool {
        !self.checking() && !self.found_update && self.last_attempt != Some(today)
    }

    pub(super) fn retry(&mut self) {
        self.start(Local::now().date_naive());
    }

    pub(super) fn checking(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn latest(&self) -> Option<&(Version, Status)> {
        self.latest.as_ref()
    }

    pub(super) fn error(&self) -> Option<&Error> {
        self.error.as_ref()
    }

    fn start(&mut self, today: NaiveDate) {
        if self.checking() {
            return;
        }
        // Count attempts, including offline failures. The button can always retry.
        self.last_attempt = Some(today);
        self.error = None;
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("update-check".into())
            .spawn(move || {
                let _ = tx.send(fetch_latest());
            });
        match worker {
            Ok(_) => self.pending = Some(rx),
            Err(_) => self.error = Some(Error::Worker),
        }
    }

    pub(super) fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(Error::Worker),
            Err(TryRecvError::Empty) => return,
        };
        self.pending = None;
        self.finish(env!("FT8RS_VERSION"), result);
    }

    fn finish(&mut self, local: &str, result: Result<Version, Error>) {
        match result {
            Ok(version) => {
                let status = compare(local, &version);
                self.found_update |= status == Status::Available;
                self.latest = Some((version, status));
                self.error = None;
            }
            // Keep a previously confirmed update visible during failed retries.
            Err(error) => self.error = Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_checks_are_limited_to_one_attempt_per_local_day_and_run() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let tomorrow = today.succ_opt().unwrap();
        let mut check = Check::default();
        assert!(check.due(today));
        check.last_attempt = Some(today);
        check.finish("1.0.0", Ok(Version::new(1, 0, 0)));
        assert!(matches!(check.latest(), Some((_, Status::Current))));
        assert!(!check.due(today));
        assert!(check.due(tomorrow));
        check.finish("1.0.0", Err(Error::Network));
        assert!(!check.due(today));
        assert!(check.due(tomorrow));
        assert!(Check::default().due(today));
    }

    #[test]
    fn toolbar_and_settings_show_the_same_update_after_startup_and_retries() {
        use crate::app::{Ft8rsApp, Preferences};

        let mut app = Ft8rsApp::new(Preferences::load(None), Default::default());
        let assert_dot = |app: &Ft8rsApp, expected: bool| {
            assert_eq!(app.snapshot("main")["update_available"], expected);
            assert_eq!(
                app.snapshot("settings")["update"]["status"] == "Available",
                expected
            );
        };
        assert_dot(&app, false);
        app.update_check.last_attempt = Some(Local::now().date_naive());
        app.update_check.finish("1.0.0", Err(Error::Network));
        app.settings_connected();
        assert!(!app.update_check.checking());
        assert_dot(&app, false);
        app.update_check.finish("1.0.0", Ok(Version::new(1, 1, 0)));
        assert_dot(&app, true);
        app.update_check.finish("1.0.0", Err(Error::Timeout));
        assert_dot(&app, true);
        app.update_check.finish("1.0.0", Ok(Version::new(1, 0, 0)));
        assert_dot(&app, false);
    }

    #[test]
    fn a_confirmed_update_survives_retries_and_stops_automatic_checks() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        let mut check = Check::default();
        check.finish("1.0.0", Ok(Version::new(1, 1, 0)));
        assert!(matches!(check.latest(), Some((_, Status::Available))));
        assert!(!check.due(today));
        let (tx, rx) = mpsc::channel();
        check.pending = Some(rx);
        check.retry(); // A second request is ignored while one is running.
        assert!(matches!(check.latest(), Some((_, Status::Available))));
        tx.send(Err(Error::Timeout)).unwrap();
        check.poll();
        assert!(!check.checking());
        assert_eq!(check.error(), Some(&Error::Timeout));
        assert!(matches!(check.latest(), Some((_, Status::Available))));
        assert!(!check.due(today.succ_opt().unwrap()));
        // A manual refresh can see a withdrawn release. Hide the dot but keep
        // automatic checks disabled until the next launch.
        check.finish("1.0.0", Ok(Version::new(1, 0, 0)));
        assert!(matches!(check.latest(), Some((_, Status::Current))));
        assert!(!check.due(today.succ_opt().unwrap()));
    }

    #[test]
    fn released_versions_compare_numerically() {
        let latest = Version::new(0, 0, 10);
        assert_eq!(compare("0.0.9", &latest), Status::Available);
        assert_eq!(compare("0.0.10", &latest), Status::Current);
        assert_eq!(compare("0.1.0", &latest), Status::Ahead);
    }

    #[test]
    fn nonstandard_builds_always_offer_a_valid_release() {
        let latest = Version::new(0, 0, 10);
        for local in [
            "0.0.0-dev+427df86.dirty",
            "9.0.0-rc.1",
            "9.0.0+local",
            "unknown",
        ] {
            assert_eq!(compare(local, &latest), Status::Available, "{local}");
        }
    }

    #[test]
    fn only_matching_stable_release_metadata_is_accepted() {
        let manifest = serde_json::json!({
            "schema_version": 1, "channel": "stable", "version": "1.2.3", "tag": "v1.2.3"
        });
        let parse = |data: &serde_json::Value| parse_manifest(data.to_string().as_bytes());
        assert_eq!(parse(&manifest), Ok(Version::new(1, 2, 3)));
        for (key, value) in [
            ("schema_version", serde_json::json!(2)),
            ("channel", "beta".into()),
            ("tag", "v1.2.4".into()),
            ("version", "1.2".into()),
        ] {
            let mut invalid = manifest.clone();
            invalid[key] = value;
            assert_eq!(parse(&invalid), Err(Error::InvalidManifest));
        }
        let mut prerelease = manifest;
        prerelease["version"] = "1.2.3-beta.1".into();
        prerelease["tag"] = "v1.2.3-beta.1".into();
        assert_eq!(parse(&prerelease), Err(Error::InvalidManifest));
        assert_eq!(parse_manifest(b"not JSON"), Err(Error::InvalidManifest));
    }
}
