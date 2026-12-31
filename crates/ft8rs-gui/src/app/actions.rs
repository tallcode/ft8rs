//! Typed, limited UI operations. A WebView cannot request a path or arbitrary URL.
use super::preferences::sanitize_callsign;
use super::*;
use ft8rs::about;
use serde_json::Value;
use std::sync::mpsc;

impl Ft8rsApp {
    pub(super) fn open_settings(&mut self) {
        self.dialog = Some("settings");
    }

    pub(super) fn settings_connected(&mut self) {
        self.update_check.check_if_due();
        self.select_settings_tab(self.tab);
    }

    pub(super) fn select_settings_tab(&mut self, tab: SettingsTab) {
        self.tab = tab;
        if tab == SettingsTab::Audio {
            self.alert_outputs.refresh();
            let _ = self.engine.send(EngineCommand::RefreshDevices);
        }
        if tab == SettingsTab::Decode {
            self.check_models();
        }
    }

    fn check_models(&mut self) {
        let before = self.preferences.hybrid_nn;
        self.preferences.check_nn_model();
        if self.preferences.refresh_callsign_filter(true) || before != self.preferences.hybrid_nn {
            self.apply_if_changed();
        }
    }

    pub(super) fn edit(&mut self, fields: &Value) {
        let Some(fields) = fields.as_object() else {
            return;
        };
        if self.pending_confirm.is_some() {
            return;
        }
        let monitoring = self.is_monitoring();
        let p = &mut self.preferences;
        let mut selection = false;
        // The two ends of a range or socket address may arrive in either
        // order, or in the same edit. Each group commits independently.
        let text = |name: &str| fields.get(name).and_then(Value::as_str);
        let flag = |name: &str| fields.get(name).and_then(Value::as_bool);
        let mut commit = p.edit_frequency(text("nfa"), text("nfb"));
        commit |= p.output_draft.edit_endpoint(
            (&mut p.udp_on, &mut p.udp_host, &mut p.udp_port),
            (flag("udp_on"), text("udp_host"), text("udp_port")),
        );
        self.udp_in_dirty |= p.compare_draft.edit_endpoint(
            (&mut p.udp_in_on, &mut p.udp_in_host, &mut p.udp_in_port),
            (flag("udp_in_on"), text("udp_in_host"), text("udp_in_port")),
        );
        for (key, v) in fields {
            let text = v.as_str().unwrap_or("");
            match key.as_str() {
                "mode" => {
                    if let Ok(mode) = text.parse() {
                        selection |= p.select_mode(mode);
                    }
                    continue;
                }
                "profile" => {
                    if let Ok(profile) = DecodeProfile::parse(text) {
                        if profile == DecodeProfile::Dx && p.live_dx_needs_call(monitoring) {
                            continue;
                        }
                        selection |= p.select_profile(profile);
                    }
                    continue;
                }
                "language" => {
                    p.language = Language::parse(text);
                    self.locale = p.language.resolve_system();
                    continue;
                }
                "theme" => {
                    if let Some(theme) = ThemePreference::parse(text) {
                        p.theme = theme;
                    }
                    continue;
                }
                "alert_device" => {
                    match v.as_str() {
                        Some("") => {
                            p.alert_device = None;
                            p.dx_alert = false;
                        }
                        Some(selector) => {
                            if let Some(device) = selector
                                .strip_prefix("id:")
                                .and_then(|id| self.alert_outputs.find(id))
                            {
                                p.alert_device = Some(device.clone());
                            }
                        }
                        None => {}
                    }
                    continue;
                }
                "dx_alert" => {
                    if let Some(enabled) = v.as_bool() {
                        if !enabled
                            || p.alert_device
                                .as_ref()
                                .is_some_and(|d| self.alert_outputs.find(&d.id).is_some())
                        {
                            p.dx_alert = enabled;
                        }
                    }
                    continue;
                }
                "auto_start_monitor" => {
                    p.auto_start_monitor = v.as_bool().unwrap_or(p.auto_start_monitor);
                    if !p.auto_start_monitor {
                        self.auto_start_pending = false;
                    }
                    continue;
                }
                "mycall" => p.mycall = sanitize_callsign(text),
                "hiscall" => {
                    let call = sanitize_callsign(text);
                    if monitoring && p.profile == DecodeProfile::Dx && call.is_empty() {
                        continue;
                    }
                    if call != p.hiscall {
                        p.hisgrid.clear();
                        p.hiscall = call;
                    }
                }
                "mygrid" => p.mygrid = sanitize_grid(text),
                "hisgrid" => p.hisgrid = sanitize_grid(text),
                "nfqso" => {
                    if let Ok(freq) = text.parse::<u32>() {
                        p.nfqso = freq.min(5000).to_string()
                    }
                }
                "swl" => p.swl = v.as_bool().unwrap_or(p.swl),
                "hybrid_experiment" => {
                    p.hybrid_experiment = v.as_bool().unwrap_or(p.hybrid_experiment)
                }
                "hybrid_nn" => {
                    p.check_nn_model();
                    p.hybrid_nn =
                        v.as_bool() == Some(true) && p.nn_status.is_some_and(|s| s.usable());
                }
                "hybrid_callsign_filter" => {
                    p.refresh_callsign_filter(true);
                    p.hybrid_callsign_filter =
                        v.as_bool() == Some(true) && p.callsign_filter_ready();
                }
                "udp_in_tol" => {
                    if let Some(n) = v.as_f64() {
                        p.udp_in_tol = n.clamp(0., 10.)
                    }
                    continue;
                }
                "hide_hash" => p.hide_hash = v.as_bool().unwrap_or(p.hide_hash),
                "hide_contest" | "hide_telemetry" => {
                    let filter = if key == "hide_contest" {
                        &mut p.display_filters.hide_contest
                    } else {
                        &mut p.display_filters.hide_telemetry
                    };
                    *filter = v.as_bool().unwrap_or(*filter);
                    self.decode_log.refilter(p.display_filters);
                    continue;
                }
                "selected_device" => {
                    p.selected_device = (!text.is_empty()).then(|| text.to_owned())
                }
                "input_channel" => {
                    if let Some(ch) = ft8rs_engine::soundcard::InputChannel::parse(text) {
                        p.input_channel = ch
                    }
                }
                _ => continue,
            }
            commit = true;
        }
        if selection
            && (self.tab == SettingsTab::Decode || (!monitoring && p.profile == DecodeProfile::Dx))
        {
            p.check_nn_model();
            p.refresh_callsign_filter(true);
        }
        if selection || commit {
            self.apply_if_changed();
        }
    }

    pub(super) fn action(&mut self, kind: &str, arg: &Value) {
        match kind {
            "edit" => self.edit(arg),
            "discard_draft" if self.pending_confirm.is_none() => {
                let p = &mut self.preferences;
                match self.tab {
                    SettingsTab::Frequency => p.frequency_draft = Default::default(),
                    SettingsTab::Output => p.output_draft = Default::default(),
                    SettingsTab::Compare => p.compare_draft = Default::default(),
                    _ => {}
                }
            }
            "tab" => {
                use SettingsTab::*;
                self.select_settings_tab(match arg.as_str() {
                    Some("general") => General,
                    Some("audio") => Audio,
                    Some("decode") => Decode,
                    Some("frequency") => Frequency,
                    Some("compare") => Compare,
                    Some("output") => Output,
                    Some("advanced") => Advanced,
                    Some("updates") => Updates,
                    _ => return,
                });
            }
            "monitor"
                if self.pending_confirm.is_none()
                    && !matches!(self.monitor.status, EngineStatus::Error(_)) =>
            {
                self.toggle_monitor()
            }
            "ack_error" if matches!(self.monitor.status, EngineStatus::Error(_)) => {
                self.monitor.status = EngineStatus::Idle
            }
            "dismiss" => {
                if self.error.take().is_none() && self.dx_needs_hiscall() {
                    self.dx_target_notice_dismissed = true;
                }
            }
            "dismiss_debug" => self.debug_result = None,
            "debug:collect" | "debug:save" | "debug:open" => self.menu_action(kind),
            "table" if self.pending_confirm.is_none() => self.table_action(arg),
            "confirm" if self.pending_confirm.is_some() => {
                self.confirm(arg.as_bool() == Some(true))
            }
            "refresh_devices" => {
                let _ = self.engine.send(EngineCommand::RefreshDevices);
            }
            "refresh_alert_devices" => self.alert_outputs.refresh(),
            "test_alert" if self.tab == SettingsTab::Audio && self.pending_confirm.is_none() => {
                if let (Some(output), Some(selector)) =
                    (&self.preferences.alert_device, arg.as_str())
                {
                    self.alert_outputs
                        .start_test(output, selector, dx::play_alert);
                }
            }
            "alert_settings" => {
                self.select_settings_tab(SettingsTab::Audio);
                self.open_settings();
            }
            "sync_clock" if self.clock_sync.is_none() => self.calibrate(),
            "download_nn" => self.nn_download.start(&self.preferences.nn_path),
            "check_updates" => self.update_check.retry(),
            "link" => {
                if let Some(link) = arg.as_str().and_then(|s| external_link(s, self.locale)) {
                    if let Err(e) = open::that_detached(link) {
                        self.error = Some(e.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    fn calibrate(&mut self) {
        let worker = std::thread::current();
        match clock_sync::start(self.engine.clock_adjustment_reporter(), move || {
            worker.unpark()
        }) {
            Ok(rx) => {
                self.clock_sync = Some(rx);
                self.clock_status = Some(clock_sync::Update::Querying);
            }
            Err(error) => {
                self.clock_status = Some(clock_sync::Update::Failed(clock_sync::Error::System(
                    error.to_string(),
                )))
            }
        }
    }
    pub(super) fn pump_clock_sync(&mut self) {
        let Some(rx) = &self.clock_sync else { return };
        loop {
            match rx.try_recv() {
                Ok(status) if status.busy() => self.clock_status = Some(status),
                Ok(status) => {
                    self.clock_status = Some(status);
                    self.clock_sync = None;
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.clock_status = Some(clock_sync::Update::Failed(
                        clock_sync::Error::System("Clock calibration worker stopped".into()),
                    ));
                    self.clock_sync = None;
                    return;
                }
            }
        }
    }

    fn confirm(&mut self, choice: bool) {
        match choice {
            true => {
                if let Some(desired) = self.pending_confirm.take() {
                    if self
                        .engine
                        .send(EngineCommand::ApplyState(desired.clone()))
                        .is_ok()
                    {
                        self.dx = super::dx::DxLog::for_config(&desired.config);
                        self.monitor.submitted_state = Some(desired);
                    }
                }
            }
            false => {
                self.pending_confirm = None;
                if let Some(submitted) = &self.monitor.submitted_state {
                    self.preferences.hiscall = submitted.config.hiscall.clone().unwrap_or_default();
                    self.preferences.hisgrid = submitted.config.hisgrid.clone().unwrap_or_default();
                    // Restore the compatible pair even if a native menu event
                    // changed the selection while the dialog was open.
                    self.preferences.mode = submitted.config.mode;
                    self.preferences.profile = submitted.config.profile;
                }
            }
        }
    }
}
/// Keep only a valid Maidenhead 4-char prefix: two letters (uppercased) then two
/// digits; anything that doesn't fit its slot is dropped.
fn sanitize_grid(input: &str) -> String {
    let mut out = String::with_capacity(4);
    for ch in input.chars() {
        match out.len() {
            0 | 1 if ch.is_ascii_alphabetic() => out.push(ch.to_ascii_uppercase()),
            2 | 3 if ch.is_ascii_digit() => out.push(ch),
            _ => {}
        }
        if out.len() == 4 {
            break;
        }
    }
    out
}

fn external_link(id: &str, locale: Locale) -> Option<String> {
    let target = match id {
        "homepage" => about::HOMEPAGE,
        "source" => about::SOURCE_REPOSITORY,
        "license" => about::LICENSE_URL,
        "nn" => nn_models::REPOSITORY,
        "download" => {
            return Some(format!(
                "{}/{}/#download",
                about::HOMEPAGE,
                if locale == Locale::Chinese {
                    "zh"
                } else {
                    "en"
                }
            ))
        }
        _ => {
            about::ATTRIBUTIONS
                .get(id.strip_prefix("attribution-")?.parse::<usize>().ok()?)?
                .url
        }
    };
    Some(target.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn webview_cannot_supply_external_url_or_path() {
        for id in [
            "https://example.org",
            "file:///etc/passwd",
            "attribution-100",
        ] {
            assert!(external_link(id, Locale::English).is_none());
        }
        assert_eq!(
            external_link("download", Locale::Chinese).as_deref(),
            Some("https://ft8.rs/zh/#download")
        );
    }
}
