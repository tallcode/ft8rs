//! Small, window-specific messages. Table revisions travel separately and
//! never resend logs on an input-level or settings change.
use super::*;
use serde_json::{json, Value};

impl Ft8rsApp {
    pub(super) fn snapshot(&self, page: &str) -> Value {
        let mut data = match page {
            "main" => self.main_snapshot(),
            "settings" => self.settings_snapshot(),
            "about" => {
                use ft8rs::about::*;
                let credits = ATTRIBUTIONS
                    .iter()
                    .map(|a| {
                        json!({
                            "name": a.name, "detail": a.detail,
                            "copyright": a.copyright, "license": a.license,
                        })
                    })
                    .collect::<Vec<_>>();
                json!({"dialog": page, "about": {
                    "version": env!("FT8RS_VERSION"), "fft": ft8rs::fft_engine_name(),
                    "copyright": COPYRIGHT, "license": LICENSE,
                    "warranty": WARRANTY_NOTICE, "license_url": LICENSE_URL,
                    "attributions": credits, "libraries": LIBRARIES,
                }})
            }
            "copyright" => json!({
                "dialog": page,
                "about": {"notice": ft8rs::about::WSJTX_COPYRIGHT_NOTICE},
            }),
            _ => return Value::Null,
        };
        data["zh"] = json!(self.locale == Locale::Chinese);
        data["theme"] = json!(self.preferences.theme.as_str());
        data
    }

    fn monitor_status(&self) -> &'static str {
        match self.monitor.status {
            EngineStatus::Idle => "idle",
            EngineStatus::Aligning => "aligning",
            EngineStatus::Monitoring => "monitoring",
            EngineStatus::Error(_) => "error",
        }
    }

    fn main_snapshot(&self) -> Value {
        let p = &self.preferences;
        let mut data = json!({
            "status": self.monitor_status(),
            "platform": std::env::consts::OS, "fullscreen": self.fullscreen,
            "pending_confirm": self.pending_confirm.is_some(),
            "error": self.error.as_deref().map(|e| self.locale.text(e)),
            "prefs": {
                "mycall": p.mycall, "hiscall": p.hiscall, "hisgrid": p.hisgrid,
                "nfqso": p.nfqso, "mode": p.mode.as_str(), "profile": p.profile.as_str(),
                "dx_needs_call": p.live_dx_needs_call(self.is_monitoring()),
            },
        });
        if let EngineStatus::Error(reason) = &self.monitor.status {
            data["monitor_error"] = json!(reason);
        }
        if debug_info::eligible(&p.mycall) {
            data["developer"] = json!({
                "active": self.debug_info.active(), "can_save": self.debug_info.can_save(),
            });
        }
        if let Some(result) = &self.debug_result {
            data["debug"] = match result {
                Ok(path) => {
                    json!({"text": self.locale.text("Debug information saved"), "path": path})
                }
                Err(e) => json!({"text": e, "failed": true}),
            };
        }
        data
    }

    fn settings_snapshot(&self) -> Value {
        let p = &self.preferences;
        let latest = self.update_check.latest();
        let mut data = json!({
            "dialog": "settings", "pending_confirm": self.pending_confirm.is_some(),
            "tab": format!("{:?}", self.tab).to_ascii_lowercase(),
            "validation": p.settings_validation_error(self.tab).map(|e| self.locale.text(&e).to_owned()),
            "prefs": {
                "mycall": p.mycall, "mygrid": p.mygrid, "language": p.language.as_str(),
                "theme": p.theme.as_str(), "auto_start_monitor": p.auto_start_monitor,
                "mode": p.mode.as_str(), "profile": p.profile.as_str(),
                "dx_needs_call": p.live_dx_needs_call(self.is_monitoring()),
                "nfa": p.nfa, "nfb": p.nfb, "swl": p.swl,
                "hybrid_experiment": p.hybrid_experiment, "hybrid_nn": p.hybrid_nn,
                "hybrid_callsign_filter": p.hybrid_callsign_filter,
                "selected_device": p.selected_device.as_deref().unwrap_or(""),
                "input_channel": p.input_channel.as_str(),
                "udp_on": p.udp_on, "udp_host": p.udp_host, "udp_port": p.udp_port,
                "udp_in_on": p.udp_in_on, "udp_in_host": p.udp_in_host, "udp_in_port": p.udp_in_port,
                "udp_in_tol": p.udp_in_tol, "hide_hash": p.hide_hash,
                "hide_contest": p.display_filters.hide_contest,
                "hide_telemetry": p.display_filters.hide_telemetry,
            },
            "update": {
                "checking": self.update_check.checking(),
                "latest": latest.map(|(v, _)| v.to_string()),
                "status": latest.map(|(_, s)| format!("{s:?}")),
                "error": self.update_check.error().map(|e| format!("{e:?}")),
            },
        });
        match self.tab {
            SettingsTab::General => {
                data["clock"] = json!({
                    "busy": self.clock_sync.is_some(), "message": self.clock_message(),
                    "error": matches!(self.clock_status, Some(clock_sync::Update::Failed(_))),
                });
            }
            SettingsTab::Audio => {
                data["status"] = json!(self.monitor_status());
                data["devices"] = Value::Array(
                    self.devices
                        .iter()
                        .map(|d| {
                            json!({
                                "id": d.id, "name": d.name, "host": d.host, "index": d.index,
                            })
                        })
                        .collect(),
                );
                data["input_peak"] = json!(self.input_peak);
                data["capture_xruns"] = json!(self.capture_xruns);
            }
            SettingsTab::Decode => {
                data["nn"] = json!({
                    "status": p.nn_status.map(|s| format!("{s:?}")),
                    "busy": self.nn_download.busy(),
                    "error": self.nn_download.error.map(|e| self.locale.text(e)),
                    "callsign_ready": p.callsign_filter_ready(),
                });
            }
            SettingsTab::Updates => data["version"] = json!(env!("FT8RS_VERSION")),
            _ => {}
        }
        data
    }
}
