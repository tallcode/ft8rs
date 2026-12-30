//! Small, window-specific messages. Table revisions travel separately and
//! never resend logs on an input-level or settings change.
use super::*;
use serde_json::{json, Value};

impl Ft8rsApp {
    pub(super) fn snapshot(&self, page: &str) -> Value {
        let p = &self.preferences;
        let zh = self.locale == Locale::Chinese;
        let version = env!("FT8RS_VERSION");
        if matches!(page, "about" | "copyright") {
            use ft8rs::about::*;
            let credits=ATTRIBUTIONS.iter().map(|a|json!({
                "name":a.name,"detail":a.detail,"copyright":a.copyright,"license":a.license,"url":a.url
            })).collect::<Vec<_>>();
            return json!({"dialog":page,"zh":zh,"version":version,"about":{
                "version":version,"fft":ft8rs::fft_engine_name(),"copyright":COPYRIGHT,
                "license":LICENSE,"warranty":WARRANTY_NOTICE,"license_url":LICENSE_URL,
                "attributions":credits,"libraries":LIBRARIES,"notice":WSJTX_COPYRIGHT_NOTICE
            }});
        }
        let status = match self.monitor.status {
            EngineStatus::Idle => "idle",
            EngineStatus::Aligning => "aligning",
            EngineStatus::Monitoring => "monitoring",
            EngineStatus::Error(_) => "error",
        };
        let error = if let EngineStatus::Error(reason) = &self.monitor.status {
            Some(reason)
        } else {
            None
        };
        let mut data = json!({
            "zh":zh,"version":version,"status":status,"dialog":null,
            "pending_confirm":self.pending_confirm.is_some(),"monitor_error":error,
            "error":self.error.as_deref().map(|e|self.locale.text(e)),
            "prefs":{"mycall":p.mycall,"hiscall":p.hiscall,"hisgrid":p.hisgrid,"nfqso":p.nfqso,
                     "mode":p.mode.as_str(),"profile":p.profile.as_str(),"language":p.language.as_str()}
        });
        if page == "main" {
            data["platform"] = json!(std::env::consts::OS);
            if debug_info::eligible(&p.mycall) {
                data["developer"] = json!({
                    "active":self.debug_info.active(),
                    "can_save":self.debug_info.can_save(),
                });
            }
            data["debug"] = match &self.debug_result {
                Some(Ok(path)) => {
                    json!({"text":self.locale.text("Debug information saved"),"path":path})
                }
                Some(Err(e)) => json!({"text":e,"failed":true}),
                None => Value::Null,
            };
            return data;
        }
        data["dialog"] = json!("settings");
        data["tab"] = json!(format!("{:?}", self.tab).to_ascii_lowercase());
        data["validation"] = json!(p
            .settings_validation_error(self.tab)
            .map(|e| self.locale.text(&e).to_owned()));
        let settings = json!({
            "mygrid":p.mygrid,"nfa":p.nfa,"nfb":p.nfb,"swl":p.swl,
            "hybrid_experiment":p.hybrid_experiment,"hybrid_nn":p.hybrid_nn,
            "hybrid_callsign_filter":p.hybrid_callsign_filter,
            "selected_device":p.selected_device.as_deref().unwrap_or(""),"input_channel":p.input_channel.as_str(),
            "udp_on":p.udp_on,"udp_host":p.udp_host,"udp_port":p.udp_port,
            "udp_in_on":p.udp_in_on,"udp_in_host":p.udp_in_host,"udp_in_port":p.udp_in_port,
            "udp_in_tol":p.udp_in_tol,"hide_hash":p.hide_hash,
            "hide_contest":p.display_filters.hide_contest,"hide_telemetry":p.display_filters.hide_telemetry,
        });
        data["prefs"]
            .as_object_mut()
            .unwrap()
            .extend(settings.as_object().unwrap().clone());
        data["devices"]=Value::Array(self.devices.iter().map(|d| json!({
            "id":d.id,"name":d.name,"host":d.host,"index":d.index,"default":d.is_default_input
        })).collect());
        if self.tab == SettingsTab::Audio {
            data["input_peak"] = json!(self.input_peak);
            data["capture_xruns"] = json!(self.capture_xruns);
        }
        data["nn"] = json!({
            "status":p.nn_status.map(|s|format!("{s:?}")),"busy":self.nn_download.busy(),
            "error":self.nn_download.error.map(|e|self.locale.text(e)),
            "callsign_ready":p.callsign_filter_ready()
        });
        data["clock"] = json!({"busy":self.clock_sync.is_some(),"message":self.clock_message(),
            "error":matches!(self.clock_status,Some(clock_sync::Update::Failed(_)))});
        let latest = self.update_check.latest();
        data["update"] = json!({
            "checking":self.update_check.checking(),"available":self.update_check.available(),
            "latest":latest.map(|(v,_)|v.to_string()), "status":latest.map(|(_,s)|format!("{s:?}")),
            "error":self.update_check.error().map(|e|format!("{e:?}"))
        });
        data
    }
}
