//! Single owner of the receiver and presentation state for the Tauri window.
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ft8rs::stream::session::DecodeProfile;
use ft8rs_engine::protocol::{EngineCommand, EngineEvent, EngineStatus};
use ft8rs_engine::reconfig::{plan_reconfig, EngineState};
use ft8rs_engine::soundcard::SoundcardDeviceInfo;
use ft8rs_engine::EngineHandle;

use crate::bands::CurrentBand;
use crate::clock_sync;
use crate::debug_info::{self, DebugInfo, Recorder};
use crate::i18n::{Language, Locale};

mod actions;
mod alert_outputs;
mod bridge;
mod clock_message;
mod snapshot;
pub(crate) use bridge::{Bridge, Input};
mod decode_log;
mod decode_table;
mod dx;
mod menu;
mod nn_models;
mod preferences;
mod updates;

use decode_log::{external_decode_row, local_decode_row, DecodeLog};
use menu::profile_label;
pub(crate) use preferences::ThemePreference;
use preferences::{parse_port, Preferences, SettingsTab};

fn https_agent(timeout: Duration) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .build()
        .new_agent()
}

/// Cooperative input budget; final batch compaction happens once afterwards.
const EVENT_BUDGET: Duration = Duration::from_millis(2);

struct MonitorRun {
    id: u64,
    status: EngineStatus,
    // The selected mode can be ahead of the capture clock until the next boundary.
    active_mode: ft8rs::DecodeMode,
    submitted_state: Option<EngineState>,
}

impl MonitorRun {
    fn mode_applied(&mut self, id: u64, mode: ft8rs::DecodeMode) {
        if self.id == id && self.submitted_state.is_some() {
            self.active_mode = mode;
        }
    }

    /// Returns whether the current run ended and its UI telemetry should be reset.
    fn update_status(&mut self, id: u64, status: EngineStatus) -> bool {
        if id != self.id {
            return false;
        }
        let ended = matches!(status, EngineStatus::Idle | EngineStatus::Error(_));
        self.status = status;
        if ended {
            self.submitted_state = None;
        }
        ended
    }
}

pub struct Ft8rsApp {
    debug_info: DebugInfo,
    debug_result: Option<Result<std::path::PathBuf, String>>,
    engine: EngineHandle,
    clock_sync: Option<Receiver<clock_sync::Update>>,
    clock_status: Option<clock_sync::Update>,
    clock_segment: u64,
    clock_boundary: Option<(Instant, u64)>,
    preferences: Preferences,
    locale: Locale,
    locale_checked_at: Instant,
    devices: Vec<SoundcardDeviceInfo>,
    alert_outputs: alert_outputs::AlertOutputs,
    input_peak: Option<f32>, // recent capture peak; None until audio arrives
    capture_xruns: u64,

    // Runtime.
    auto_start_pending: bool,
    monitor: MonitorRun,
    decode_log: DecodeLog,
    error: Option<String>,
    dx_target_notice_dismissed: bool,
    dx: Option<dx::DxLog>,
    pending_confirm: Option<EngineState>,

    dialog: Option<&'static str>,
    fullscreen: bool,
    table: decode_table::TableState,
    tab: SettingsTab,
    update_check: updates::Check,
    nn_download: nn_models::Download,

    // Persistent socket owner; retained while disabled so rebinds are serialized.
    udp_in: Option<crate::wsjtx_udp::UdpIn>,
    udp_in_dirty: bool,
    current_band: CurrentBand,
}

impl Ft8rsApp {
    fn new(preferences: Preferences, recorder: Arc<Recorder>) -> Self {
        let engine = EngineHandle::spawn_observed(recorder.clone());
        let locale = preferences.language.resolve_system();
        Self {
            debug_info: DebugInfo::new(recorder),
            debug_result: None,
            engine,
            clock_sync: None,
            clock_status: None,
            clock_segment: 0,
            clock_boundary: None,
            auto_start_pending: preferences.auto_start_monitor,
            preferences,
            locale,
            locale_checked_at: Instant::now(),
            devices: Vec::new(),
            alert_outputs: Default::default(),
            input_peak: None,
            capture_xruns: 0,
            monitor: MonitorRun {
                id: 0,
                status: EngineStatus::Idle,
                active_mode: ft8rs::DecodeMode::Ft8,
                submitted_state: None,
            },
            decode_log: DecodeLog::default(),
            error: None,
            dx_target_notice_dismissed: false,
            dx: None,
            pending_confirm: None,
            dialog: None,
            fullscreen: false,
            table: Default::default(),
            tab: SettingsTab::General,
            update_check: Default::default(),
            nn_download: Default::default(),
            udp_in: None,
            udp_in_dirty: true,
            current_band: CurrentBand::default(),
        }
    }

    /// Window title: `ft8.rs - {MyCallsign} - {Mode} - {Profile}` (callsign omitted when
    /// unset). Pushed to the OS only when it changes.
    fn title(&self) -> String {
        let profile = format!(
            "{} - {}",
            self.preferences.mode.as_str(),
            profile_label(self.preferences.profile)
        );
        match norm(&self.preferences.mycall) {
            Some(call) => format!("ft8.rs - {call} - {profile}"),
            None => format!("ft8.rs - {profile}"),
        }
    }

    fn is_monitoring(&self) -> bool {
        matches!(
            self.monitor.status,
            EngineStatus::Aligning | EngineStatus::Monitoring
        )
    }

    fn dx_needs_hiscall(&self) -> bool {
        self.preferences.profile == DecodeProfile::Dx && self.preferences.hiscall.trim().is_empty()
    }

    fn devices_refreshed(&mut self, devices: Vec<SoundcardDeviceInfo>) {
        if let Some(selected) = self.preferences.selected_device.as_deref() {
            match ft8rs_engine::soundcard::migrate_device_name(selected, &devices) {
                Ok(id) => self.preferences.selected_device = Some(id),
                Err(err) => self.error = Some(err),
            }
        }
        self.devices = devices;
        // Only the initial device scan may start capture, after legacy names resolve.
        if std::mem::take(&mut self.auto_start_pending) {
            self.start_monitor();
        }
    }

    fn toggle_monitor(&mut self) {
        self.auto_start_pending = false;
        if self.is_monitoring() {
            let _ = self.engine.send(EngineCommand::StopMonitor);
            self.monitor.id += 1;
            self.monitor.status = EngineStatus::Idle;
            self.monitor.submitted_state = None;
            self.pending_confirm = None;
            self.input_peak = None;
            self.capture_xruns = 0;
        } else {
            self.error = None;
            self.start_monitor();
        }
    }

    fn start_monitor(&mut self) {
        if self.dx_needs_hiscall() {
            return;
        }
        if let Some(tab) = self.preferences.invalid_monitor_settings_page() {
            self.select_settings_tab(tab);
            self.open_settings();
            return;
        }
        self.preferences.refresh_hybrid_options();
        let state = match self.preferences.build_state(&self.devices) {
            Ok(state) => state,
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };
        self.dx = None;
        self.input_peak = None;
        self.capture_xruns = 0;
        let id = self.monitor.id + 1;
        match self.engine.send(EngineCommand::StartMonitor {
            id,
            state: state.clone(),
        }) {
            Ok(()) => {
                self.monitor.id = id;
                self.monitor.active_mode = state.config.mode;
                self.dx = dx::DxLog::for_config(&state.config);
                self.monitor.submitted_state = Some(state);
                self.monitor.status = EngineStatus::Aligning;
            }
            Err(error) => self.monitor.status = EngineStatus::Error(error),
        }
    }

    /// Push a live config change to the engine, if monitoring and it differs.
    /// A change that discards DX intel (target switch) is deferred to a confirm
    /// dialog instead of applied immediately.
    fn apply_if_changed(&mut self) {
        // The retained DX view also needs grid edits while stopped. Never
        // attach a pending target's locator to the current station.
        if let Some(log) = &mut self.dx {
            let p = &self.preferences;
            if log.matches(&p.hiscall, &p.mycall) {
                log.set_manual_grid(norm(&p.hisgrid));
            }
        }
        // Only a new monitoring run must resolve pending input errors first.
        // Live changes use the last valid values for unrelated draft fields.
        if self.dx_needs_hiscall() {
            return; // would be invalid; leave the running session as-is
        }
        self.dx_target_notice_dismissed = false;
        // Quick menu switches bypass the settings panel. Recheck saved
        // Hybrid options for the selected mode, even during capture.
        if self.monitor.submitted_state.as_ref().is_some_and(|state| {
            state.config.mode != self.preferences.mode
                || state.config.profile != self.preferences.profile
        }) {
            self.preferences.refresh_hybrid_options();
        }
        let desired = match self.preferences.build_state(&self.devices) {
            Ok(state) => state,
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };
        self.error = None;
        if !self.is_monitoring() {
            return;
        }
        let Some(submitted) = &self.monitor.submitted_state else {
            return;
        };
        let outcome = plan_reconfig(submitted, &desired);
        if outcome.is_noop() {
            return;
        }
        if outcome.confirm_required {
            self.pending_confirm = Some(desired);
            return;
        }
        if self
            .engine
            .send(EngineCommand::ApplyState(desired.clone()))
            .is_ok()
        {
            if submitted.config.profile != desired.config.profile
                || submitted.config.mycall != desired.config.mycall
            {
                self.dx = dx::DxLog::for_config(&desired.config);
            }
            self.monitor.submitted_state = Some(desired);
        }
    }

    fn pump_events(&mut self) -> bool {
        let clock = Instant::now();
        while clock.elapsed() < EVENT_BUDGET {
            let Some(status) = self.udp_in.as_ref().and_then(|udp| udp.try_dial_status()) else {
                break;
            };
            self.current_band.observe(status);
        }
        let mut refreshed_devices = None;
        let mut batch = self.decode_log.batch(
            self.preferences.udp_in_tol,
            self.preferences.display_filters,
        );
        // Keep the existing local-before-external consumption order, with one
        // budget for both sources rather than an unbounded drain of either.
        while clock.elapsed() < EVENT_BUDGET {
            let Some(event) = self.engine.try_recv() else {
                break;
            };
            match event {
                EngineEvent::Status { id, status } => {
                    if self.monitor.update_status(id, status) {
                        self.pending_confirm = None;
                        self.input_peak = None;
                        self.capture_xruns = 0;
                    }
                }
                EngineEvent::DevicesRefreshed(devices) => refreshed_devices = Some(devices),
                EngineEvent::InputLevel(peak) => self.input_peak = Some(peak),
                EngineEvent::CaptureStarted { .. } => {
                    self.input_peak = None;
                    self.capture_xruns = 0;
                }
                EngineEvent::CaptureLevels { peak, xruns, .. } => {
                    self.input_peak = Some(peak);
                    self.capture_xruns = xruns;
                }
                EngineEvent::CaptureSelectionRejected {
                    id,
                    requested_device,
                    requested_channel,
                    active_device,
                    active_channel,
                } if id == self.monitor.id => {
                    if self.preferences.selected_device == requested_device
                        && self.preferences.input_channel == requested_channel
                    {
                        self.preferences.selected_device = active_device.clone();
                        self.preferences.input_channel = active_channel;
                    }
                    if let Some(submitted) = &mut self.monitor.submitted_state {
                        if submitted.device == requested_device
                            && submitted.channel == requested_channel
                        {
                            submitted.device = active_device;
                            submitted.channel = active_channel;
                        }
                    }
                }
                EngineEvent::CaptureSelectionRejected { .. } => {}
                EngineEvent::Decode(record) => {
                    let mut row = local_decode_row(record);
                    row.slot_band = self.current_band.name_at_ms(
                        row.slot.start_ms(),
                        self.clock_boundary.map(|(observed, _)| observed),
                    );
                    row.slot.clock_segment = self.clock_segment;
                    batch.insert(row);
                }
                EngineEvent::ClockDiscontinuity { at_ms, observed } => {
                    self.clock_segment += 1;
                    let period = self.preferences.mode.slot_ms() as u64;
                    let first_slot = (at_ms.max(0) as u64 / period + 1) * period;
                    self.clock_boundary = Some((observed, first_slot));
                    self.dx = self
                        .monitor
                        .submitted_state
                        .as_ref()
                        .and_then(|state| dx::DxLog::for_config(&state.config));
                }
                EngineEvent::A7Checkpoint { .. }
                | EngineEvent::JtdxCheckpoint { .. }
                | EngineEvent::CaptureDiag { .. }
                | EngineEvent::SlotComplete { .. } => {}
                EngineEvent::Reconfigured { id, mode, .. } => self.monitor.mode_applied(id, mode),
                EngineEvent::DxContext(_) => {}
                EngineEvent::DxUpdate { timestamp, update } => {
                    if let Some(log) = self
                        .dx
                        .as_mut()
                        .filter(|_| self.monitor.submitted_state.is_some())
                    {
                        let called = log.accept(&timestamp, update, |start_ms| {
                            self.current_band.name_at_ms(
                                start_ms,
                                self.clock_boundary.map(|(observed, _)| observed),
                            )
                        });
                        if called && self.preferences.dx_alert {
                            if let Some(output) = &self.preferences.alert_device {
                                let _ = dx::play_alert(&output.id);
                            }
                        }
                    }
                }
                EngineEvent::Error(err) => {
                    // A failed initial scan must not turn a later refresh into a start.
                    self.auto_start_pending = false;
                    self.error = Some(err);
                }
                EngineEvent::DecodeRowsDropped(count) => {
                    let message = format!("GUI backlog full: {count} decoded rows were dropped");
                    log::warn!("{message}");
                    self.error.get_or_insert(message);
                }
            }
        }
        while clock.elapsed() < EVENT_BUDGET {
            let Some((received, decode)) =
                self.udp_in.as_ref().and_then(|udp| udp.try_recv_timed())
            else {
                break;
            };
            if decode.mode != self.preferences.mode {
                continue;
            }
            let mut row = external_decode_row(decode);
            if self.clock_boundary.is_some_and(|(observed, first_slot)| {
                received < observed || row.slot.start_ms() < first_slot
            }) {
                continue;
            }
            row.slot_band = self.current_band.name_at_ms(
                row.slot.start_ms(),
                self.clock_boundary.map(|(observed, _)| observed),
            );
            row.slot.clock_segment = self.clock_segment;
            batch.insert(row);
        }
        drop(batch);
        if let Some(devices) = refreshed_devices {
            self.devices_refreshed(devices);
        }
        clock.elapsed() >= EVENT_BUDGET
    }

    /// Submit configuration to the socket owner; never bind, close or join here.
    fn sync_udp_in(&mut self) {
        if std::mem::take(&mut self.udp_in_dirty) {
            let target = if !self.preferences.udp_in_on {
                Some(None)
            } else {
                parse_port(&self.preferences.udp_in_port)
                    .ok()
                    .filter(|_| !self.preferences.udp_in_host.trim().is_empty())
                    .map(|port| Some((self.preferences.udp_in_host.trim(), port)))
            };
            if let Some(target) = target {
                if self.udp_in.is_none() && target.is_some() {
                    let wake = std::thread::current();
                    match crate::wsjtx_udp::UdpIn::spawn_observed(
                        move || wake.unpark(),
                        Some(Arc::clone(&self.debug_info.recorder)),
                    ) {
                        Ok(listener) => self.udp_in = Some(listener),
                        Err(err) => {
                            self.preferences.udp_in_on = false;
                            self.error = Some(err);
                        }
                    }
                }
                if let Some(listener) = &mut self.udp_in {
                    match listener.configure(target) {
                        // Clear the previous error on submission, not on a
                        // delayed acknowledgement that could erase a newer
                        // capture/engine error.
                        Ok(true) => {
                            self.current_band.clear();
                            if self.preferences.udp_in_on {
                                self.error = None;
                            }
                        }
                        Ok(false) => {}
                        Err(err) => {
                            self.current_band.clear();
                            self.preferences.udp_in_on = false;
                            self.error = Some(err);
                        }
                    }
                }
            }
        }
        // Submit new settings before reading acknowledgements: a late failure
        // from a superseded bind must not disable a newer valid selection.
        while let Some(result) = self.udp_in.as_ref().and_then(|udp| udp.try_status()) {
            if let Err(err) = result {
                self.preferences.udp_in_on = false;
                self.udp_in_dirty = true;
                self.error = Some(err);
            }
        }
    }
}

impl Ft8rsApp {
    // The receiver keeps running independently of WebView frames, including
    // when the app has no listener or WebKit suspends a minimized page.
    fn tick(&mut self) -> bool {
        self.sync_udp_in();
        let more = self.pump_events();
        if self.preferences.language == Language::Auto
            && self.locale_checked_at.elapsed() >= Duration::from_secs(2)
        {
            self.locale = self.preferences.language.resolve_system();
            self.locale_checked_at = Instant::now();
        }
        self.pump_clock_sync();
        self.update_check.poll();
        if self.preferences.hybrid_callsign_filter
            && self.preferences.refresh_callsign_filter(false)
        {
            self.apply_if_changed();
        }
        if let Some(path) = self.nn_download.poll() {
            self.preferences.nn_path = path;
            let active = self.preferences.mode == ft8rs::DecodeMode::Ft8
                && (self.preferences.profile == DecodeProfile::Dx
                    || (self.preferences.hybrid_nn
                        && self.preferences.profile == DecodeProfile::Hybrid));
            self.preferences.check_nn_model();
            if active {
                self.apply_if_changed();
            }
        }
        match self.debug_info.poll() {
            Ok(Some(path)) if self.debug_info.active() => self.debug_result = Some(Ok(path)),
            Ok(_) => {}
            Err(err) if self.debug_info.active() => self.debug_save_failed(&err),
            Err(_) => {}
        }

        self.sync_debug_access();
        more
    }
}

fn norm(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_ascii_uppercase())
    }
}

#[cfg(test)]
mod tests {
    mod background;

    use super::*;
    use ft8rs::stream::session::StreamDecodeConfig;
    use ft8rs_engine::soundcard::InputChannel;

    #[test]
    fn previous_monitor_run_cannot_clear_the_current_settings_or_show_its_error() {
        let mut run = MonitorRun {
            id: 2,
            status: EngineStatus::Aligning,
            active_mode: ft8rs::DecodeMode::Ft8,
            submitted_state: Some(EngineState {
                device: None,
                channel: InputChannel::Mono,
                config: StreamDecodeConfig::default(),
                udp: None,
            }),
        };
        assert!(!run.update_status(1, EngineStatus::Idle));
        run.mode_applied(1, ft8rs::DecodeMode::Ft4);
        assert_eq!(run.active_mode, ft8rs::DecodeMode::Ft8);
        run.mode_applied(2, ft8rs::DecodeMode::Ft4);
        assert_eq!(run.active_mode, ft8rs::DecodeMode::Ft4);
        assert!(!run.update_status(1, EngineStatus::Error("previous input disconnected".into())));
        assert_eq!(run.status, EngineStatus::Aligning);
        assert!(run.submitted_state.is_some());
        assert!(!run.update_status(2, EngineStatus::Monitoring));
        assert!(run.submitted_state.is_some());
        assert!(run.update_status(2, EngineStatus::Error("current input disconnected".into())));
        assert!(matches!(run.status, EngineStatus::Error(_)));
        assert!(run.submitted_state.is_none());
    }
}
