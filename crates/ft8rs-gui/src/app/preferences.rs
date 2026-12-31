//! Persisted preferences and validation before submitting engine state.
use ft8rs::stream::session::{DecodeProfile, StreamDecodeConfig};
use ft8rs_engine::reconfig::EngineState;
use ft8rs_engine::report::UdpConfig;
use ft8rs_engine::soundcard::{InputChannel, SoundcardDeviceInfo};
use std::time::{Duration, Instant, SystemTime};

use super::alert_outputs::AlertDevice;
use super::decode_log::DisplayFilters;
use super::nn_models::{self, Status as ModelStatus};
use super::norm;
use crate::i18n::Language;
use crate::storage::Store;

pub(super) fn callsign_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '/'
}

pub(super) fn sanitize_callsign(text: &str) -> String {
    let mut call = text.to_ascii_uppercase();
    call.retain(callsign_char);
    call
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ThemePreference {
    Light,
    Dark,
    #[default]
    Auto,
}

impl ThemePreference {
    pub(crate) fn load(storage: Option<&Store>) -> Self {
        storage
            .and_then(|s| s.get_string("theme"))
            .and_then(|value| Self::parse(&value))
            .unwrap_or_default()
    }

    pub(crate) fn native(self) -> Option<tauri::Theme> {
        match self {
            Self::Light => Some(tauri::Theme::Light),
            Self::Dark => Some(tauri::Theme::Dark),
            Self::Auto => None,
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::Auto => "auto",
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum SettingsTab {
    General,
    Audio,
    Decode,
    Frequency,
    Output,
    Compare,
    Advanced,
    Updates,
}

/// Keep a related pair of edits together until both fields are valid. Only the
/// settings panel reads these drafts. The engine and storage see committed values.
#[derive(Default)]
pub(super) struct Draft(Option<(String, String)>);

impl Draft {
    pub(super) fn fields<'a>(&'a self, first: &'a str, second: &'a str) -> (&'a str, &'a str) {
        self.0
            .as_ref()
            .map_or((first, second), |(a, b)| (a.as_str(), b.as_str()))
    }

    pub(super) fn pending(&self) -> bool {
        self.0.is_some()
    }

    fn edit(
        &mut self,
        (first, second): (&mut String, &mut String),
        (a, b): (Option<&str>, Option<&str>),
        valid: impl FnOnce(&str, &str) -> bool,
    ) -> bool {
        if a.is_none() && b.is_none() {
            return false;
        }
        let (old_a, old_b) = self.fields(first, second);
        let (a, b) = (a.unwrap_or(old_a).to_owned(), b.unwrap_or(old_b).to_owned());
        if !valid(&a, &b) {
            self.0 = Some((a, b));
            return false;
        }
        self.0 = None;
        (*first, *second) = (a, b);
        true
    }

    pub(super) fn edit_endpoint(
        &mut self,
        (on, host, port): (&mut bool, &mut String, &mut String),
        (enabled, address, number): (Option<bool>, Option<&str>, Option<&str>),
    ) -> bool {
        let changed = self.edit((host, port), (address, number), valid_endpoint);
        if let Some(enabled) = enabled {
            // Never activate an old destination behind an invalid edit. Turning
            // off reports or comparison remains possible with any draft.
            if !enabled || (!self.pending() && valid_endpoint(host, port)) {
                *on = enabled;
                return true;
            }
        }
        changed
    }
}

fn valid_endpoint(host: &str, port: &str) -> bool {
    !host.trim().is_empty() && parse_port(port).is_ok()
}

#[derive(Default)]
struct PrefixTable {
    ready: bool,
    checked: Option<Instant>,
    stamp: Option<(SystemTime, u64)>,
}

impl PrefixTable {
    fn refresh(&mut self, force: bool) {
        if !force
            && self
                .checked
                .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        let stamp = std::env::current_exe()
            .ok()
            .and_then(|p| p.with_file_name("cty.dat").metadata().ok())
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        if force || self.checked.is_none() || self.stamp != stamp || stamp.is_none() {
            self.ready = ft8rs::stream::validation::validate_local_cty().is_ok();
            self.stamp = stamp;
        }
        self.checked = Some(Instant::now());
    }
}

pub(super) struct Preferences {
    pub(super) frequency_draft: Draft,
    pub(super) output_draft: Draft,
    pub(super) compare_draft: Draft,
    pub(super) mycall: String,
    pub(super) hiscall: String,
    pub(super) hisgrid: String,
    pub(super) nfqso: String,
    pub(super) language: Language,
    pub(super) theme: ThemePreference,
    pub(super) auto_start_monitor: bool,
    pub(super) dx_alert: bool,
    pub(super) alert_device: Option<AlertDevice>,
    pub(super) dx_calls: super::dx::CallDatabase,
    pub(super) mode: ft8rs::DecodeMode,
    pub(super) profile: DecodeProfile,
    pub(super) swl: bool,
    pub(super) hybrid_experiment: bool,
    pub(super) hybrid_nn: bool,
    pub(super) hybrid_callsign_filter: bool,
    prefix_table: PrefixTable,
    pub(super) nn_path: String,
    pub(super) nn_status: Option<ModelStatus>,
    // Local-only DX selection. Never overwrite the operator's Hybrid preference.
    pub(super) dx_model: Option<std::path::PathBuf>,
    pub(super) nfa: String,
    pub(super) nfb: String,
    pub(super) mygrid: String,
    pub(super) udp_on: bool,
    pub(super) udp_host: String,
    pub(super) udp_port: String,
    pub(super) hide_hash: bool,
    pub(super) display_filters: DisplayFilters,
    pub(super) udp_in_on: bool,
    pub(super) udp_in_host: String,
    pub(super) udp_in_port: String,
    pub(super) udp_in_tol: f64,
    pub(super) selected_device: Option<String>,
    pub(super) input_channel: InputChannel,
}

impl Preferences {
    // While idle the user can select DX first and enter a target before starting.
    pub(super) fn live_dx_needs_call(&self, monitoring: bool) -> bool {
        monitoring && self.hiscall.trim().is_empty()
    }

    // Native menu events can arrive after the other selection has changed.
    // Reject incompatible choices here, even when the UI has disabled them.
    pub(super) fn select_mode(&mut self, mode: ft8rs::DecodeMode) -> bool {
        if mode == self.mode || !mode.supports(self.profile) {
            return false;
        }
        self.mode = mode;
        true
    }

    pub(super) fn select_profile(&mut self, profile: DecodeProfile) -> bool {
        if profile == self.profile || !self.mode.supports(profile) {
            return false;
        }
        self.profile = profile;
        true
    }

    pub(super) fn load(storage: Option<&Store>) -> Self {
        // Restore IDs; legacy names migrate after enumeration only if unique.
        // Missing or ambiguous selections are reported instead of falling back.
        let stored = |key: &str| storage.and_then(|st| st.get_string(key));
        let load = |key: &str, default: &str| stored(key).unwrap_or_else(|| default.to_string());
        let load_bool = |key: &str, default: bool| -> bool {
            stored(key).map(|value| value == "1").unwrap_or(default)
        };
        let language = Language::parse(&load("language", "auto"));
        let device = load("device", "");
        // Older configurations only have the beep flag. They must stay silent
        // until the operator explicitly chooses a playback endpoint.
        let alert_device = stored("alert_device").and_then(|selector| {
            let id = selector.strip_prefix("id:")?;
            super::dx::is_alert_endpoint(id).then(|| AlertDevice {
                id: id.to_owned(),
                name: load("alert_device_name", ""),
            })
        });
        let mode: ft8rs::DecodeMode = load("mode", "FT8").parse().unwrap_or_default();
        let mut profile =
            DecodeProfile::parse(&load("profile", "wsjtx")).unwrap_or(DecodeProfile::Wsjtx);
        if !mode.supports(profile) {
            profile = DecodeProfile::Hybrid;
        }
        let default_model = nn_models::legacy_path();
        let mut prefs = Self {
            frequency_draft: Draft::default(),
            output_draft: Draft::default(),
            compare_draft: Draft::default(),
            language,
            theme: ThemePreference::load(storage),
            auto_start_monitor: load_bool("auto_start_monitor", false),
            dx_alert: alert_device.is_some() && load_bool("dx_alert", false),
            alert_device,
            dx_calls: Default::default(),
            mycall: sanitize_callsign(&load("mycall", "")),
            hiscall: sanitize_callsign(&load("hiscall", "")),
            hisgrid: load("hisgrid", ""),
            nfqso: stored("nfqso")
                .and_then(|value| value.trim().parse::<u32>().ok())
                .filter(|&value| value <= 5000)
                .unwrap_or(0)
                .to_string(),
            profile,
            mode,
            swl: load_bool("swl", false),
            hybrid_experiment: load_bool("hybrid_experiment", false),
            hybrid_callsign_filter: load_bool("hybrid_callsign_filter", false),
            prefix_table: PrefixTable::default(),
            hybrid_nn: load_bool("hybrid_nn", false),
            nn_path: load("hybrid_nn_model", &default_model.to_string_lossy()),
            nn_status: None,
            dx_model: None,
            nfa: "200".into(),
            nfb: "3000".into(),
            mygrid: load("mygrid", ""),
            udp_on: false,
            udp_host: "127.0.0.1".into(),
            udp_port: "2238".into(),
            hide_hash: load_bool("hide_hash", false),
            display_filters: DisplayFilters {
                hide_contest: load_bool("hide_contest", true),
                hide_telemetry: load_bool("hide_telemetry", true),
            },
            udp_in_on: false,
            udp_in_host: "127.0.0.1".into(),
            udp_in_port: "2237".into(),
            udp_in_tol: load("udp_in_tol", "7").trim().parse().unwrap_or(7.0),
            selected_device: (!device.is_empty()).then_some(device),
            // Preserve the operator's channel choice; Mono negotiates a native
            // mono stream and otherwise takes the first capture channel.
            input_channel: InputChannel::parse(&load("audio_channel", "mono")).unwrap_or_default(),
        };
        // Older versions could save incomplete edits. Restore through the same
        // validation as the settings panel. A bad endpoint stays editable and
        // off, so reverting a draft never starts a socket at a default address.
        prefs.edit_frequency(stored("nfa").as_deref(), stored("nfb").as_deref());
        prefs.output_draft.edit_endpoint(
            (&mut prefs.udp_on, &mut prefs.udp_host, &mut prefs.udp_port),
            (
                Some(load_bool("udp_on", false)),
                stored("udp_host").as_deref(),
                stored("udp_port").as_deref(),
            ),
        );
        prefs.compare_draft.edit_endpoint(
            (
                &mut prefs.udp_in_on,
                &mut prefs.udp_in_host,
                &mut prefs.udp_in_port,
            ),
            (
                Some(load_bool("udp_in_on", true)),
                stored("udp_in_host").as_deref(),
                stored("udp_in_port").as_deref(),
            ),
        );
        prefs.refresh_hybrid_options();
        prefs
    }

    pub(super) fn refresh_hybrid_options(&mut self) {
        self.refresh_nn(false, nn_models::discover);
        if self.hybrid_callsign_filter {
            self.refresh_callsign_filter(true);
        }
    }

    fn ft8_hybrid(&self) -> bool {
        self.mode == ft8rs::DecodeMode::Ft8 && self.profile == DecodeProfile::Hybrid
    }

    pub(super) fn callsign_filter_ready(&self) -> bool {
        self.profile == DecodeProfile::Hybrid && self.prefix_table.ready
    }

    // Both modes use one Hybrid preference. Other profiles keep it dormant.
    pub(super) fn refresh_callsign_filter(&mut self, force: bool) -> bool {
        if self.profile != DecodeProfile::Hybrid {
            return false;
        }
        self.prefix_table.refresh(force);
        if self.hybrid_callsign_filter && !self.prefix_table.ready {
            self.hybrid_callsign_filter = false;
            return true;
        }
        false
    }

    pub(super) fn check_nn_model(&mut self) {
        self.refresh_nn(true, nn_models::discover);
    }

    fn refresh_nn(&mut self, force: bool, discover: impl FnOnce(&mut String) -> ModelStatus) {
        self.dx_model = None;
        if self.mode == ft8rs::DecodeMode::Ft8 && self.profile == DecodeProfile::Dx {
            let mut path = self.nn_path.clone();
            self.dx_calls = super::dx::CallDatabase::inspect();
            self.dx_model = discover(&mut path).usable().then(|| path.trim().into());
            self.nn_status = None;
        } else if !self.ft8_hybrid() {
            self.nn_status = None;
        } else if force || self.hybrid_nn {
            let status = discover(&mut self.nn_path);
            if !status.usable() {
                self.hybrid_nn = false;
            }
            self.nn_status = Some(status);
        }
    }

    pub(super) fn save(&self, storage: &mut Store) {
        let bs = |value: bool| if value { "1" } else { "0" }.to_string();
        storage.set_string("language", self.language.as_str().to_owned());
        storage.set_string("theme", self.theme.as_str().to_owned());
        storage.set_string("auto_start_monitor", bs(self.auto_start_monitor));
        storage.set_string("dx_alert", bs(self.dx_alert));
        let output = self.alert_device.as_ref();
        storage.set_string(
            "alert_device",
            output.map(|d| format!("id:{}", d.id)).unwrap_or_default(),
        );
        storage.set_string(
            "alert_device_name",
            output.map(|d| d.name.clone()).unwrap_or_default(),
        );
        storage.set_string("mycall", self.mycall.clone());
        storage.set_string("hiscall", self.hiscall.clone());
        storage.set_string("hisgrid", self.hisgrid.clone());
        storage.set_string("nfqso", self.nfqso.clone());
        storage.set_string("mygrid", self.mygrid.clone());
        storage.set_string("mode", self.mode.as_str().into());
        storage.set_string("profile", self.profile.as_str().to_string());
        storage.set_string("swl", bs(self.swl));
        storage.set_string("hybrid_experiment", bs(self.hybrid_experiment));
        storage.set_string("hybrid_callsign_filter", bs(self.hybrid_callsign_filter));
        storage.set_string("hybrid_nn", bs(self.hybrid_nn));
        storage.set_string("hybrid_nn_model", self.nn_path.clone());
        storage.set_string("nfa", self.nfa.clone());
        storage.set_string("nfb", self.nfb.clone());
        storage.set_string("udp_on", bs(self.udp_on));
        storage.set_string("udp_host", self.udp_host.clone());
        storage.set_string("udp_port", self.udp_port.clone());
        storage.set_string("hide_hash", bs(self.hide_hash));
        storage.set_string("hide_contest", bs(self.display_filters.hide_contest));
        storage.set_string("hide_telemetry", bs(self.display_filters.hide_telemetry));
        storage.set_string("udp_in_on", bs(self.udp_in_on));
        storage.set_string("udp_in_host", self.udp_in_host.clone());
        storage.set_string("udp_in_port", self.udp_in_port.clone());
        storage.set_string("udp_in_tol", self.udp_in_tol.to_string());
        storage.set_string("device", self.selected_device.clone().unwrap_or_default());
        storage.set_string("audio_channel", self.input_channel.as_str().to_string());
    }
    pub(super) fn build_state(
        &self,
        devices: &[SoundcardDeviceInfo],
    ) -> Result<EngineState, String> {
        let mut config = StreamDecodeConfig {
            mode: self.mode,
            profile: self.profile,
            mycall: norm(&self.mycall),
            mygrid: norm(&self.mygrid),
            hiscall: norm(&self.hiscall),
            hisgrid: norm(&self.hisgrid),
            swl: self.swl,
            hybrid_experiment: self.mode == ft8rs::DecodeMode::Ft4 && self.hybrid_experiment,
            hybrid_callsign_filter: self.hybrid_callsign_filter && self.callsign_filter_ready(),
            hybrid_nn_model: if self.mode == ft8rs::DecodeMode::Ft8
                && self.profile == DecodeProfile::Dx
            {
                self.dx_model.clone()
            } else {
                (self.ft8_hybrid()
                    && self.hybrid_nn
                    && self.nn_status.is_some_and(ModelStatus::usable))
                .then(|| self.nn_path.trim().into())
            },
            nagain: false,
            filter: false,
            hide_dupes: false,
            hide_hash: self.hide_hash,
            ..StreamDecodeConfig::default()
        };
        (config.nfa, config.nfb) = parse_frequency_range(&self.nfa, &self.nfb)?;
        let nfqso = self
            .nfqso
            .trim()
            .parse::<f64>()
            .map_err(|_| "RX frequency must be a number".to_owned())?;
        config.nfqso =
            ft8rs::stream::validation::normalize_rx_frequency(nfqso, config.nfa, config.nfb)?;
        Ok(EngineState {
            device: self
                .selected_device
                .as_deref()
                .map(|selector| {
                    let migrated = ft8rs_engine::soundcard::migrate_device_name(selector, devices)?;
                    if !migrated.starts_with("id:") {
                        return Err(format!(
                            "Saved input '{selector}' is unavailable; select an input device"
                        ));
                    }
                    Ok(migrated)
                })
                .transpose()?,
            channel: self.input_channel,
            config,
            udp: self.udp_config()?,
        })
    }

    fn udp_config(&self) -> Result<Option<UdpConfig>, String> {
        if !self.udp_on {
            return Ok(None);
        }
        if self.udp_host.trim().is_empty() {
            return Err("UDP report host is required".to_string());
        }
        Ok(Some(UdpConfig {
            host: self.udp_host.trim().to_string(),
            port: parse_port(&self.udp_port)?,
        }))
    }

    pub(super) fn edit_frequency(&mut self, low: Option<&str>, high: Option<&str>) -> bool {
        self.frequency_draft
            .edit((&mut self.nfa, &mut self.nfb), (low, high), |a, b| {
                parse_frequency_range(a, b).is_ok()
            })
    }

    pub(super) fn settings_validation_error(&self, tab: SettingsTab) -> Option<String> {
        match tab {
            SettingsTab::Frequency => {
                let (low, high) = self.frequency_draft.fields(&self.nfa, &self.nfb);
                parse_frequency_range(low, high).err()
            }
            SettingsTab::Output => {
                let (host, port) = self.output_draft.fields(&self.udp_host, &self.udp_port);
                endpoint_error(host, port, "UDP report host is required")
            }
            SettingsTab::Compare => {
                let (host, port) = self
                    .compare_draft
                    .fields(&self.udp_in_host, &self.udp_in_port);
                endpoint_error(host, port, "UDP listen host is required")
            }
            _ => None,
        }
    }

    pub(super) fn invalid_monitor_settings_page(&self) -> Option<SettingsTab> {
        [SettingsTab::Frequency, SettingsTab::Output]
            .into_iter()
            .find(|&tab| {
                (tab != SettingsTab::Output || self.udp_on)
                    && self.settings_validation_error(tab).is_some()
            })
    }
}

fn endpoint_error(host: &str, port: &str, missing: &str) -> Option<String> {
    if host.trim().is_empty() {
        Some(missing.to_owned())
    } else {
        parse_port(port).err()
    }
}

fn parse_frequency_range(low: &str, high: &str) -> Result<(f64, f64), String> {
    let parse = |value: &str| {
        value
            .trim()
            .parse::<f64>()
            .map_err(|_| "Frequency range must contain numbers".to_owned())
    };
    let (low, high) = (parse(low)?, parse(high)?);
    ft8rs::stream::validation::validate_frequency_range(low, high)?;
    Ok((low, high))
}

pub(super) fn parse_port(value: &str) -> Result<u16, String> {
    value
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|&port| port != 0)
        .ok_or_else(|| "UDP port must be an integer from 1 to 65535".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_callsigns_follow_the_same_rules_as_edits() {
        let mut storage = Store::default();
        storage.set_string("mycall", " <k8var/p> ".into());
        storage.set_string("hiscall", "3b8ff!?".into());
        let prefs = Preferences::load(Some(&storage));
        assert_eq!(prefs.mycall, "K8VAR/P");
        assert_eq!(prefs.hiscall, "3B8FF");
    }

    #[test]
    fn legacy_invalid_pairs_become_drafts_with_safe_revert_values() {
        let mut storage = Store::default();
        for (key, value) in [
            ("nfa", "3500"),
            ("nfb", "3000"),
            ("udp_on", "1"),
            ("udp_host", "localhost"),
            ("udp_port", "0"),
            ("udp_in_on", "1"),
            ("udp_in_host", ""),
            ("udp_in_port", "2323"),
        ] {
            storage.set_string(key, value.into());
        }
        let mut p = Preferences::load(Some(&storage));
        assert!(!p.udp_on && !p.udp_in_on);
        assert!(p.build_state(&[]).unwrap().udp.is_none());
        assert_eq!(
            p.invalid_monitor_settings_page(),
            Some(SettingsTab::Frequency)
        );
        assert_eq!(
            p.output_draft.fields(&p.udp_host, &p.udp_port),
            ("localhost", "0")
        );
        assert_eq!(
            p.compare_draft.fields(&p.udp_in_host, &p.udp_in_port),
            ("", "2323")
        );

        p.save(&mut storage);
        let restored = Preferences::load(Some(&storage));
        assert!(!restored.udp_on && !restored.udp_in_on);
        assert_eq!(restored.nfa, "200");
        assert_eq!(restored.nfb, "3000");
        assert_eq!(restored.udp_host, "127.0.0.1");
        assert_eq!(restored.udp_port, "2238");
        assert_eq!(restored.udp_in_host, "127.0.0.1");
        assert_eq!(restored.udp_in_port, "2237");
        assert!(restored.invalid_monitor_settings_page().is_none());

        // Finish each old draft by changing just the second or first field.
        p.edit_frequency(None, Some("4200"));
        p.output_draft.edit_endpoint(
            (&mut p.udp_on, &mut p.udp_host, &mut p.udp_port),
            (None, None, Some("2424")),
        );
        p.compare_draft.edit_endpoint(
            (&mut p.udp_in_on, &mut p.udp_in_host, &mut p.udp_in_port),
            (None, Some("localhost"), None),
        );
        assert_eq!(p.nfa, "3500");
        assert_eq!(p.udp_host, "localhost");
        assert_eq!(p.udp_in_port, "2323");
        assert!(!p.udp_on && !p.udp_in_on);
        assert!(p.invalid_monitor_settings_page().is_none());
    }

    #[test]
    fn legacy_disabled_invalid_reports_do_not_block_start_or_enable_on_revert() {
        let mut storage = Store::default();
        storage.set_string("udp_on", "0".into());
        storage.set_string("udp_port", "".into());
        let mut p = Preferences::load(Some(&storage));
        assert!(p.output_draft.pending());
        assert!(p.invalid_monitor_settings_page().is_none());
        p.output_draft = Draft::default();
        assert!(p.settings_validation_error(SettingsTab::Output).is_none());
        assert!(!p.udp_on);
        assert!(p.udp_in_on);
        assert!(p.build_state(&[]).unwrap().udp.is_none());

        storage.set_string("udp_on", "1".into());
        storage.set_string("udp_port", "2424".into());
        let p = Preferences::load(Some(&storage));
        assert!(p.udp_on);
        assert_eq!(p.build_state(&[]).unwrap().udp.unwrap().port, 2424);
    }

    #[test]
    fn stored_rx_accepts_supported_integers_and_resets_invalid_focus_to_zero() {
        let mut storage = Store::default();
        storage.set_string("nfb", "5000".into());
        for (value, expected) in [
            ("0", "0"),
            ("50", "50"),
            (" 3500 ", "3500"),
            ("5000", "5000"),
            ("5001", "0"),
            ("-1", "0"),
            ("1.5", "0"),
            ("NaN", "0"),
            ("", "0"),
        ] {
            storage.set_string("nfqso", value.into());
            let p = Preferences::load(Some(&storage));
            assert_eq!(p.nfqso, expected);
            assert!(p.build_state(&[]).is_ok());
        }
    }

    #[test]
    fn incompatible_selections_preserve_both_mode_and_profile() {
        use ft8rs::DecodeMode::{Ft4, Ft8};
        use DecodeProfile::{Dx, Hybrid};

        let mut prefs = Preferences::load(None);
        assert!(prefs.select_profile(Dx));
        assert!(!prefs.select_mode(Ft4));
        assert_eq!((prefs.mode, prefs.profile), (Ft8, Dx));

        assert!(prefs.select_profile(Hybrid));
        assert!(prefs.select_mode(Ft4));
        assert!(!prefs.select_profile(Dx));
        assert_eq!((prefs.mode, prefs.profile), (Ft4, Hybrid));

        assert!(prefs.select_mode(Ft8));
        assert!(prefs.select_profile(Dx));
        assert_eq!((prefs.mode, prefs.profile), (Ft8, Dx));
    }

    #[test]
    fn mode_round_trip_and_legacy_dx_selection() {
        use ft8rs::DecodeMode;
        let mut storage = Store::default();
        storage.set_string("profile", "dx".into());
        let mut preferences = Preferences::load(Some(&storage));
        assert_eq!(preferences.mode, DecodeMode::Ft8);
        assert_eq!(preferences.profile, DecodeProfile::Dx);
        assert!(preferences.select_profile(DecodeProfile::Hybrid));
        assert!(preferences.select_mode(DecodeMode::Ft4));
        preferences.hybrid_experiment = true;
        // FT4 Hybrid validates the shared prefix table on restore, but must
        // never look for a saved FT8 neural model.
        assert!(!preferences.hybrid_callsign_filter);
        preferences.hybrid_callsign_filter = true;
        preferences.hybrid_nn = true;
        preferences.nn_path = "missing-v5.onnx".into();
        preferences.save(&mut storage);
        assert_eq!(
            storage.get_string("hybrid_callsign_filter").as_deref(),
            Some("1")
        );
        let restored = Preferences::load(Some(&storage));
        assert!(restored.prefix_table.checked.is_some());
        assert_eq!(restored.hybrid_callsign_filter, restored.prefix_table.ready);
        assert!(restored.hybrid_nn);
        assert!(restored.nn_status.is_none());
        let saved = restored.build_state(&[]).unwrap();
        assert!(saved.config.hybrid_nn_model.is_none());
        assert_eq!(
            saved.config.hybrid_callsign_filter,
            restored.prefix_table.ready
        );
        assert_eq!(saved.config.mode, DecodeMode::Ft4);
        assert_eq!(saved.config.profile, DecodeProfile::Hybrid);
        assert!(saved.config.hybrid_experiment);
        let mut restored = restored;
        restored.select_mode(DecodeMode::Ft8);
        assert!(!restored.build_state(&[]).unwrap().config.hybrid_experiment);
        restored.select_mode(DecodeMode::Ft4);
        assert!(restored.build_state(&[]).unwrap().config.hybrid_experiment);
        storage.set_string("profile", "dx".into());
        assert_eq!(
            Preferences::load(Some(&storage)).profile,
            DecodeProfile::Hybrid
        );
    }

    #[test]
    fn dx_selects_verified_local_v5_without_changing_hybrid_settings() {
        let mut p = Preferences::load(None);
        p.profile = DecodeProfile::Dx;
        p.hiscall = "3B8FF".into();
        p.nn_path = "saved.onnx".into();
        for status in [ModelStatus::Ready, ModelStatus::MainOnly] {
            p.refresh_nn(false, |path| {
                *path = "verified.onnx".into();
                status
            });
            assert_eq!(
                p.build_state(&[]).unwrap().config.hybrid_nn_model,
                Some("verified.onnx".into())
            );
            assert!(!p.hybrid_nn);
            assert_eq!(p.nn_path, "saved.onnx");
        }
        p.hybrid_nn = true;
        for status in [ModelStatus::Invalid, ModelStatus::Missing] {
            p.refresh_nn(false, |_| status);
            assert!(p.build_state(&[]).unwrap().config.hybrid_nn_model.is_none());
            assert!(p.hybrid_nn);
        }
        p.profile = DecodeProfile::Hybrid;
        p.hybrid_nn = false;
        p.refresh_nn(false, |_| {
            panic!("disabled Hybrid should not look for a model")
        });
        assert!(p.build_state(&[]).unwrap().config.hybrid_nn_model.is_none());
    }

    #[test]
    fn neural_is_opt_in_and_requires_a_valid_model_in_ft8_hybrid() {
        let mut p = Preferences::load(None);
        p.profile = DecodeProfile::Hybrid;
        assert!(!p.hybrid_nn);
        assert!(p.build_state(&[]).unwrap().config.hybrid_nn_model.is_none());
        p.hybrid_nn = true;
        p.nn_path = "missing-v5.onnx".into();
        p.refresh_nn(true, |_| ModelStatus::Missing);
        assert!(!p.hybrid_nn);
        assert_eq!(p.nn_status, Some(ModelStatus::Missing));
        p.nn_status = Some(ModelStatus::Ready);
        p.hybrid_nn = true;
        let cfg = p.build_state(&[]).unwrap().config;
        assert!(!cfg.hybrid_experiment);
        assert_eq!(cfg.hybrid_nn_model, Some("missing-v5.onnx".into()));
        p.select_mode(ft8rs::DecodeMode::Ft4);
        p.refresh_nn(true, |_| panic!("FT4 must not inspect models"));
        assert!(p.hybrid_nn);
        assert!(p.nn_status.is_none());
        assert!(p.build_state(&[]).unwrap().config.hybrid_nn_model.is_none());
        p.select_mode(ft8rs::DecodeMode::Ft8);
        p.refresh_nn(false, |_| ModelStatus::Missing);
        assert!(!p.hybrid_nn);
        assert_eq!(p.nn_status, Some(ModelStatus::Missing));
        p.hybrid_nn = true;
        p.nn_status = Some(ModelStatus::Ready);
        p.profile = DecodeProfile::Wsjtx;
        assert!(p.build_state(&[]).unwrap().config.hybrid_nn_model.is_none());
    }

    #[test]
    fn validates_numeric_settings_without_silent_defaults() {
        assert_eq!(parse_frequency_range("200", "3000"), Ok((200.0, 3000.0)));
        for (low, high) in [
            ("NaN", "3000"),
            ("200", "inf"),
            ("bad", "3000"),
            ("3000", "200"),
            ("200", "200"),
            ("-1", "3000"),
            ("200", "5001"),
        ] {
            assert!(parse_frequency_range(low, high).is_err());
        }
        assert_eq!(parse_port(" 2237 "), Ok(2237));
        for value in ["", "0", "65536", "-1", "abc"] {
            assert!(parse_port(value).is_err());
        }
    }

    #[test]
    fn callsign_filter_is_shared_by_both_hybrid_modes() {
        use ft8rs::DecodeMode;
        let active = |p: &Preferences| p.build_state(&[]).unwrap().config.hybrid_callsign_filter;
        let mut prefs = Preferences::load(None);
        prefs.profile = DecodeProfile::Hybrid;
        assert!(!prefs.hybrid_callsign_filter);
        prefs.prefix_table.ready = true;
        assert!(!active(&prefs));
        prefs.hybrid_callsign_filter = true;
        assert!(active(&prefs));
        prefs.select_mode(DecodeMode::Ft4);
        assert!(!prefs.hybrid_experiment);
        assert!(active(&prefs));
        prefs.hybrid_experiment = true;
        assert!(active(&prefs));
        prefs.hybrid_callsign_filter = false;
        prefs.select_mode(DecodeMode::Ft8);
        assert!(!active(&prefs));

        for mode in [DecodeMode::Ft8, DecodeMode::Ft4] {
            prefs.select_mode(mode);
            prefs.hybrid_callsign_filter = true;
            prefs.prefix_table.ready = true;
            for profile in [
                DecodeProfile::Wsjtx,
                DecodeProfile::WsjtxPlus,
                DecodeProfile::Jtdx,
            ] {
                prefs.profile = profile;
                assert!(!prefs.refresh_callsign_filter(true));
                assert!(!active(&prefs));
                assert!(prefs.hybrid_callsign_filter);
            }
            prefs.profile = DecodeProfile::Hybrid;
            assert!(active(&prefs));
            prefs.prefix_table.ready = false;
            prefs.prefix_table.checked = Some(Instant::now());
            assert!(!active(&prefs));
            assert!(prefs.refresh_callsign_filter(false));
            assert!(!prefs.hybrid_callsign_filter);
        }
    }
}
