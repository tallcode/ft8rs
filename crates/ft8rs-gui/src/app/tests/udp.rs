//! UDP input and reporting preferences commit as complete endpoints.
use super::super::*;
use super::headless_app;
use crate::storage::Store;
use serde_json::json;

#[test]
fn a_new_run_never_sends_to_an_old_address_hidden_behind_a_bad_edit() {
    let mut app = headless_app();
    app.edit(&json!({"udp_on": true}));
    app.edit(&json!({"udp_port": "0"}));
    app.start_monitor();
    assert_eq!(app.tab, SettingsTab::Output);
    assert_eq!(app.dialog, Some("settings"));
    assert_eq!(app.monitor.status, EngineStatus::Idle);
    assert!(app.monitor.submitted_state.is_none());
    app.edit(&json!({"udp_on": false}));
    assert!(app.preferences.invalid_monitor_settings_page().is_none());
    app.edit(&json!({"nfa": "invalid"}));
    app.action("discard_draft", &json!(null));
    let page = app.snapshot("settings");
    assert_eq!(page["prefs"]["udp_port"], "2238");
    assert_eq!(page["prefs"]["udp_on"], false);
    assert!(page["retained"].is_null());
    assert_eq!(
        app.preferences.invalid_monitor_settings_page(),
        Some(SettingsTab::Frequency)
    );
}

#[test]
fn invalid_udp_edits_keep_endpoints_atomic_and_cannot_reenable_them() {
    let mut app = headless_app();
    app.edit(&json!({"udp_on": true}));
    app.monitor.submitted_state = Some(app.preferences.build_state(&[]).unwrap());
    app.monitor.status = EngineStatus::Monitoring;
    app.tab = SettingsTab::Output;
    app.edit(&json!({"udp_port": "", "udp_host": "localhost", "udp_in_host": ""}));
    assert_eq!(app.snapshot("settings")["retained"], "127.0.0.1:2238");
    assert!(!app.udp_in_dirty);
    app.edit(&json!({"mode": "FT4"}));
    let state = app.monitor.submitted_state.as_ref().unwrap();
    assert_eq!(state.config.mode, ft8rs::DecodeMode::Ft4);
    assert_eq!(state.udp.as_ref().unwrap().host, "127.0.0.1");

    app.edit(&json!({"udp_on": false, "udp_in_on": false}));
    assert!(app.monitor.submitted_state.as_ref().unwrap().udp.is_none());
    assert!(std::mem::take(&mut app.udp_in_dirty));
    app.edit(&json!({"udp_on": true, "udp_in_on": true}));
    assert!(!app.preferences.udp_on && !app.preferences.udp_in_on);
    assert!(!app.udp_in_dirty);
    let mut store = Store::default();
    app.preferences.save(&mut store);
    let restored = Preferences::load(Some(&store));
    assert_eq!(restored.udp_host, "127.0.0.1");
    assert_eq!(restored.udp_port, "2238");
    assert_eq!(restored.udp_in_host, "127.0.0.1");

    app.edit(&json!({"udp_port": "2239", "udp_in_host": "localhost"}));
    assert!(!app.preferences.udp_on && !app.preferences.udp_in_on);
    app.edit(&json!({"udp_on": true, "udp_in_on": true}));
    let state = app.monitor.submitted_state.as_ref().unwrap();
    let udp = state.udp.as_ref().unwrap();
    assert_eq!((udp.host.as_str(), udp.port), ("localhost", 2239));
    assert!(app.preferences.udp_in_on);
}
