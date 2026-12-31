//! The presentation thread only chooses checks and consumes verified results.
//! At most one local scan runs at a time. A newer selection replaces queued work.
use super::{dx::CallDatabase, nn_models, DecodeProfile, Ft8rsApp, Preferences};
use ft8rs::DecodeMode;
use nn_models::Status;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, Default)]
struct PrefixTable {
    ready: bool,
    checked: Option<Instant>,
    stamp: Option<(SystemTime, u64)>,
}

impl PrefixTable {
    fn inspect(previous: Option<Self>) -> Self {
        let stamp = std::env::current_exe()
            .ok()
            .and_then(|p| p.with_file_name("cty.dat").metadata().ok())
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        let ready = match previous {
            Some(old) if stamp.is_some() && old.stamp == stamp => old.ready,
            _ => ft8rs::stream::validation::validate_local_cty().is_ok(),
        };
        Self {
            ready,
            checked: Some(Instant::now()),
            stamp,
        }
    }
}

/// Only the accepted snapshot contributes to engine configuration. Discovery in
/// DX does not rewrite the saved Hybrid model path or either Hybrid switch.
#[derive(Default)]
pub(super) struct VerifiedResources {
    pub(super) dx_calls: CallDatabase,
    pub(super) dx_model: Option<PathBuf>,
    pub(super) nn_status: Option<Status>,
    prefix: PrefixTable,
}

impl Preferences {
    pub(super) fn requires_decoder_resources(&self) -> bool {
        self.profile == DecodeProfile::Dx
            || (self.profile == DecodeProfile::Hybrid
                && (self.hybrid_callsign_filter
                    || (self.mode == DecodeMode::Ft8 && self.hybrid_nn)))
    }

    pub(super) fn active_nn_model(&self) -> Option<&Path> {
        if self.mode != DecodeMode::Ft8 {
            return None;
        }
        match self.profile {
            DecodeProfile::Dx => self.resources.dx_model.as_deref(),
            DecodeProfile::Hybrid
                if self.hybrid_nn && self.resources.nn_status.is_some_and(Status::usable) =>
            {
                Some(Path::new(self.nn_path.trim()))
            }
            _ => None,
        }
    }

    pub(super) fn callsign_filter_ready(&self) -> bool {
        self.profile == DecodeProfile::Hybrid && self.resources.prefix.ready
    }

    /// Returns whether the change needs a fresh model check. Disabling is immediate.
    pub(super) fn set_hybrid_nn(&mut self, enabled: bool) -> bool {
        if self.mode != DecodeMode::Ft8
            || self.profile != DecodeProfile::Hybrid
            || self.hybrid_nn == enabled
        {
            return false;
        }
        self.hybrid_nn = enabled;
        if enabled {
            self.resources.nn_status = None;
        }
        enabled
    }

    /// Returns whether the change needs a fresh prefix-table check.
    pub(super) fn set_callsign_filter(&mut self, enabled: bool) -> bool {
        if self.profile != DecodeProfile::Hybrid || self.hybrid_callsign_filter == enabled {
            return false;
        }
        self.hybrid_callsign_filter = enabled;
        if enabled {
            self.resources.prefix.ready = false;
        }
        enabled
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Check {
    Dx(String),
    Hybrid { model: Option<String>, prefix: bool },
    WatchPrefix,
}

impl Check {
    fn for_preferences(p: &Preferences, inspect_all: bool) -> Option<Self> {
        match p.profile {
            DecodeProfile::Dx => Some(Self::Dx(p.nn_path.clone())),
            DecodeProfile::Hybrid => {
                let model = (p.mode == DecodeMode::Ft8 && (inspect_all || p.hybrid_nn))
                    .then(|| p.nn_path.clone());
                let prefix = inspect_all || p.hybrid_callsign_filter;
                (model.is_some() || prefix).then_some(Self::Hybrid { model, prefix })
            }
            _ => None,
        }
    }

    fn covers(&self, requested: &Self) -> bool {
        match (self, requested) {
            (
                Self::Hybrid { model, prefix },
                Self::Hybrid {
                    model: wanted,
                    prefix: need_prefix,
                },
            ) => (wanted.is_none() || model == wanted) && (!need_prefix || *prefix),
            _ => self == requested,
        }
    }

    fn inspect(self, previous: PrefixTable) -> Report {
        let mut report = Report::default();
        match self {
            Self::Dx(mut path) => {
                report.calls = Some(CallDatabase::inspect());
                report.model = Some((nn_models::discover(&mut path), path));
            }
            Self::Hybrid { model, prefix } => {
                if let Some(mut path) = model {
                    report.model = Some((nn_models::discover(&mut path), path));
                }
                if prefix {
                    report.prefix = Some(PrefixTable::inspect(None));
                }
            }
            Self::WatchPrefix => report.prefix = Some(PrefixTable::inspect(Some(previous))),
        }
        report
    }
}

#[derive(Default)]
struct Report {
    calls: Option<CallDatabase>,
    model: Option<(Status, String)>,
    prefix: Option<PrefixTable>,
}

impl Report {
    fn apply(self, p: &mut Preferences) {
        if let Some(calls) = self.calls {
            p.resources.dx_calls = calls;
        }
        if let Some((status, path)) = self.model {
            if p.profile == DecodeProfile::Dx {
                p.resources.dx_model = status.usable().then(|| path.trim().into());
            } else if p.profile == DecodeProfile::Hybrid && p.mode == DecodeMode::Ft8 {
                p.nn_path = path;
                p.resources.nn_status = Some(status);
                p.hybrid_nn &= status.usable();
            }
        }
        if let Some(prefix) = self.prefix {
            p.resources.prefix = prefix;
            p.hybrid_callsign_filter &= prefix.ready;
        }
    }
}

struct Scan {
    check: Check,
    reply: Receiver<Report>,
    superseded: bool,
}

#[derive(Default)]
pub(super) struct ResourceChecks {
    running: Option<Scan>,
    queued: Option<Check>,
}

impl ResourceChecks {
    pub(super) fn checking(&self) -> bool {
        self.queued.is_some()
            || self
                .running
                .as_ref()
                .is_some_and(|scan| !scan.superseded && scan.check != Check::WatchPrefix)
    }

    fn request(&mut self, check: Option<Check>, previous: PrefixTable, invalidate: bool) {
        if let Some(scan) = &mut self.running {
            if !invalidate
                && !scan.superseded
                && check.as_ref().is_some_and(|c| scan.check.covers(c))
            {
                return;
            }
            scan.superseded = true;
            self.queued = check;
        } else if let Some(check) = check {
            self.start(check, previous);
        }
    }

    fn start(&mut self, check: Check, previous: PrefixTable) {
        let (tx, reply) = mpsc::channel();
        let owner = std::thread::current();
        let work = check.clone();
        match std::thread::Builder::new()
            .name("ft8rs-resource-check".into())
            .spawn(move || {
                let _ = tx.send(work.inspect(previous));
                owner.unpark();
            }) {
            Ok(_) => {
                self.running = Some(Scan {
                    check,
                    reply,
                    superseded: false,
                })
            }
            Err(error) => log::warn!("Cannot check decoder resources: {error}"),
        }
    }

    fn poll(&mut self, p: &mut Preferences) -> bool {
        let Some(scan) = &self.running else {
            return false;
        };
        let report = match scan.reply.try_recv() {
            Ok(report) => Some(report),
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                log::warn!("Decoder resource check interrupted");
                None
            }
        };
        let superseded = scan.superseded;
        self.running = None;
        if let Some(queued) = self.queued.take() {
            self.start(queued, p.resources.prefix);
        }
        if let Some(report) = report.filter(|_| !superseded) {
            report.apply(p);
            return true;
        }
        false
    }

    fn watch_prefix(&mut self, p: &Preferences) {
        if self.running.is_some() || p.profile != DecodeProfile::Hybrid || !p.hybrid_callsign_filter
        {
            return;
        }
        let prefix = p.resources.prefix;
        if prefix
            .checked
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(2))
        {
            self.start(Check::WatchPrefix, prefix);
        }
    }
}

impl Ft8rsApp {
    pub(super) fn refresh_decoder_resources(&mut self, inspect_all: bool) {
        let check = Check::for_preferences(&self.preferences, inspect_all);
        self.resource_checks
            .request(check, self.preferences.resources.prefix, false);
    }

    pub(super) fn check_monitor_resources(&mut self) {
        let Some(required) = Check::for_preferences(&self.preferences, false) else {
            return;
        };
        // A narrower start request must not replace a pending full check
        // for an open settings page while an older scan is finishing.
        if !self
            .resource_checks
            .queued
            .as_ref()
            .is_some_and(|queued| queued.covers(&required))
        {
            self.resource_checks
                .request(Some(required), self.preferences.resources.prefix, false);
        }
    }

    pub(super) fn recheck_hybrid_options(&mut self, model: bool, prefix: bool) {
        // An isolated prefix toggle need not re-read a verified neural model.
        // Coalesce overlapping toggles into the full settings check.
        if self.resource_checks.checking() {
            self.refresh_decoder_resources(true);
        } else {
            let check = Check::Hybrid {
                model: model.then(|| self.preferences.nn_path.clone()),
                prefix,
            };
            self.resource_checks
                .request(Some(check), self.preferences.resources.prefix, false);
        }
    }

    pub(super) fn waiting_for_decoder_resources(&self) -> bool {
        self.resource_checks.checking() && self.preferences.requires_decoder_resources()
    }

    pub(super) fn poll_decoder_resources(&mut self) {
        let p = &mut self.preferences;
        if let Some(path) = self.nn_download.poll() {
            p.nn_path = path;
            p.resources.nn_status = None;
            // Installing a file can leave its path unchanged. A scan started
            // before publication must never win, even with an identical path.
            self.resource_checks
                .request(Check::for_preferences(p, true), p.resources.prefix, true);
        }
        let updated = self.resource_checks.poll(p);
        self.resource_checks.watch_prefix(p);
        if updated
            && self.monitor.submitted_state.as_ref().is_some_and(|state| {
                state.config.hybrid_nn_model.as_deref() != p.active_nn_model()
                    || state.config.hybrid_callsign_filter
                        != (p.hybrid_callsign_filter && p.callsign_filter_ready())
            })
        {
            self.apply_if_changed();
        }
        if self.start_after_check && !self.waiting_for_decoder_resources() {
            self.start_after_check = false;
            self.submit_monitor();
        }
    }
}

#[cfg(test)]
mod tests;
