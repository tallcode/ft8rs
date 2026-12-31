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
mod alerts;
mod bridge;
mod clock_message;
mod snapshot;
mod station_fields;
pub(crate) use bridge::{Bridge, Input};
mod decode_log;
mod decode_table;
mod decoder_resources;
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

/// Local and external messages share one input budget per presentation pass.
const EVENT_BUDGET: Duration = Duration::from_millis(2);

// A prompt can outlive a device switch or a model refresh. Keep only the
// proposed target here and leave the last accepted one in Preferences.
struct PendingDxTarget {
    call: String,
    grid: String,
}

impl PendingDxTarget {
    fn take_edit(prefs: &mut Preferences, current: &EngineState) -> Self {
        let config = &current.config;
        Self {
            call: std::mem::replace(
                &mut prefs.hiscall,
                config.hiscall.clone().unwrap_or_default(),
            ),
            grid: std::mem::replace(
                &mut prefs.hisgrid,
                config.hisgrid.clone().unwrap_or_default(),
            ),
        }
    }
}

struct MonitorRun {
    id: u64,
    status: EngineStatus,
    // The selected mode can be ahead of the capture clock until the next boundary.
    active_mode: ft8rs::DecodeMode,
    submitted_state: Option<EngineState>,
    pending_target: Option<PendingDxTarget>,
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
            self.pending_target = None;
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
    alert_outputs: alerts::AlertOutputs,
    input_peak: Option<f32>, // recent capture peak; None until audio arrives
    capture_xruns: u64,

    // Runtime.
    auto_start_pending: bool,
    start_after_check: bool,
    resource_checks: decoder_resources::ResourceChecks,
    monitor: MonitorRun,
    decode_log: DecodeLog,
    error: Option<String>,
    dx_target_notice_dismissed: bool,
    dx: Option<dx::DxLog>,

    dialog: Option<&'static str>,
    settings_open: bool,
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
        let mut app = Self {
            debug_info: DebugInfo::new(recorder),
            debug_result: None,
            engine,
            clock_sync: None,
            clock_status: None,
            clock_segment: 0,
            clock_boundary: None,
            auto_start_pending: preferences.auto_start_monitor,
            start_after_check: false,
            resource_checks: Default::default(),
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
                pending_target: None,
            },
            decode_log: DecodeLog::default(),
            error: None,
            dx_target_notice_dismissed: false,
            dx: None,
            dialog: None,
            settings_open: false,
            fullscreen: false,
            table: Default::default(),
            tab: SettingsTab::General,
            update_check: Default::default(),
            nn_download: Default::default(),
            udp_in: None,
            udp_in_dirty: true,
            current_band: CurrentBand::default(),
        };
        app.refresh_decoder_resources(false);
        app
    }

    /// Window title: `ft8.rs - {MyCallsign} - {Mode} - {Profile}` (callsign omitted when
    /// unset). Pushed to the OS only when it changes.
    fn title(&self) -> String {
        let profile = format!(
            "{} - {}",
            self.preferences.mode.as_str(),
            profile_label(self.preferences.profile)
        );
        match station_fields::normalized(&self.preferences.mycall) {
            Some(call) => format!("ft8.rs - {call} - {profile}"),
            None => format!("ft8.rs - {profile}"),
        }
    }

    fn is_monitoring(&self) -> bool {
        self.start_after_check
            || matches!(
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
        if self.auto_start_pending {
            self.start_monitor();
        }
    }

    fn toggle_monitor(&mut self) {
        self.auto_start_pending = false;
        if std::mem::take(&mut self.start_after_check) {
            return;
        }
        if self.is_monitoring() {
            let _ = self.engine.send(EngineCommand::StopMonitor);
            self.monitor.id += 1;
            self.monitor
                .update_status(self.monitor.id, EngineStatus::Idle);
            self.input_peak = None;
            self.capture_xruns = 0;
        } else {
            self.error = None;
            self.start_monitor();
        }
    }

    fn start_monitor(&mut self) {
        // Auto-start shares the initial scan, regardless of whether devices
        // or decoder resources finish first. Manual starts recheck local files.
        let automatic = std::mem::take(&mut self.auto_start_pending);
        if !automatic && !self.dx_needs_hiscall() {
            self.check_monitor_resources();
        }
        self.submit_monitor();
    }

    fn submit_monitor(&mut self) {
        if self.dx_needs_hiscall() {
            return;
        }
        if let Some(tab) = self.preferences.invalid_monitor_settings_page() {
            self.select_settings_tab(tab);
            self.open_settings();
            return;
        }
        if self.waiting_for_decoder_resources() {
            self.start_after_check = true;
            return;
        }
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
                log.set_manual_grid(station_fields::normalized(&p.hisgrid));
            }
        }
        // Only a new monitoring run must resolve pending input errors first.
        // Live changes use the last valid values for unrelated draft fields.
        if self.dx_needs_hiscall() {
            return; // would be invalid; leave the running session as-is
        }
        self.dx_target_notice_dismissed = false;
        let desired = match self.preferences.build_state(&self.devices) {
            Ok(state) => state,
            Err(err) => {
                if let Some(current) = &self.monitor.submitted_state {
                    if current.config.profile == DecodeProfile::Dx
                        && current.config.hiscall
                            != station_fields::normalized(&self.preferences.hiscall)
                    {
                        PendingDxTarget::take_edit(&mut self.preferences, current);
                    }
                }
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
            self.monitor.pending_target =
                Some(PendingDxTarget::take_edit(&mut self.preferences, submitted));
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
                                self.alert_outputs.notify(output, alerts::play_alert);
                            }
                        }
                    }
                }
                EngineEvent::Error(err) => {
                    // A failed initial scan must not turn a later refresh into a start.
                    self.auto_start_pending = false;
                    self.start_after_check = false;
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
        self.poll_decoder_resources();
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

#[cfg(test)]
mod tests;
