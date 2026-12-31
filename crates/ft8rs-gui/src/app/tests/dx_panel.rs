//! DX view, receiver settings and call notifications.
use super::super::*;
use super::headless_app;
use crate::storage::Store;
use serde_json::json;

#[test]
fn restored_dx_without_a_target_warns_before_and_after_device_discovery() {
    for auto_start in ["0", "1"] {
        let mut store = Store::default();
        store.set_string("profile", "dx".into());
        store.set_string("hiscall", "  ".into());
        store.set_string("language", "zh".into());
        store.set_string("auto_start_monitor", auto_start.into());
        let mut app = Ft8rsApp::new(
            Preferences::load(Some(&store)),
            Arc::new(Recorder::default()),
        );
        let warning = "DX 解码方案需要目标呼号。";
        assert_eq!(app.snapshot("main")["error"], warning);
        app.devices_refreshed(vec![]);
        assert_eq!(app.snapshot("main")["error"], warning);
        assert!(!app.is_monitoring());

        app.error = Some("UDP error".into());
        assert_eq!(app.snapshot("main")["error"], "UDP error");
        app.action("dismiss", &json!(null));
        assert_eq!(app.snapshot("main")["error"], warning);
        app.action("dismiss", &json!(null));
        assert!(app.snapshot("main")["error"].is_null());
        app.edit(&json!({"profile":"hybrid"}));
        assert!(app.snapshot("main")["error"].is_null());
        app.edit(&json!({"profile":"dx"}));
        assert_eq!(app.snapshot("main")["error"], warning);
        app.edit(&json!({"hiscall":"JA1ABC"}));
        assert!(app.snapshot("main")["error"].is_null());
        assert!(!app.is_monitoring());
        app.edit(&json!({"hiscall":""}));
        assert_eq!(app.snapshot("main")["error"], warning);
        app.edit(&json!({"profile":"hybrid"}));
        assert!(app.snapshot("main")["error"].is_null());
    }
}

#[test]
fn mode_menu_updates_title_and_blocks_ft4_dx() {
    let mut app = headless_app();
    for (id, mode, profile) in [
        (
            "profile:hybrid",
            ft8rs::DecodeMode::Ft8,
            DecodeProfile::Hybrid,
        ),
        ("mode:FT4", ft8rs::DecodeMode::Ft4, DecodeProfile::Hybrid),
        ("profile:dx", ft8rs::DecodeMode::Ft4, DecodeProfile::Hybrid),
        ("mode:FT8", ft8rs::DecodeMode::Ft8, DecodeProfile::Hybrid),
        ("profile:dx", ft8rs::DecodeMode::Ft8, DecodeProfile::Dx),
        ("mode:FT4", ft8rs::DecodeMode::Ft8, DecodeProfile::Dx),
        (
            "profile:hybrid",
            ft8rs::DecodeMode::Ft8,
            DecodeProfile::Hybrid,
        ),
        ("mode:FT4", ft8rs::DecodeMode::Ft4, DecodeProfile::Hybrid),
    ] {
        app.menu_action(id);
        assert_eq!(app.preferences.mode, mode);
        assert_eq!(app.preferences.profile, profile);
        assert!(app.title().contains(mode.as_str()));
        assert_eq!(app.snapshot("main")["prefs"]["profile"], profile.as_str());
    }
}

#[test]
fn live_dx_needs_a_target_before_switching_from_either_menu() {
    let mut app = headless_app();
    app.preferences.profile = DecodeProfile::Hybrid;
    app.preferences.hiscall.clear();
    app.tab = SettingsTab::Decode;
    let idle_menu = app.menu_state();
    app.monitor.submitted_state = Some(app.preferences.build_state(&[]).unwrap());
    for status in [EngineStatus::Aligning, EngineStatus::Monitoring] {
        app.monitor.status = status.clone();
        assert!(app.menu_state() != idle_menu);
        for page in ["main", "settings"] {
            assert_eq!(app.snapshot(page)["prefs"]["dx_needs_call"], true);
        }
        app.edit(&json!({"profile": "dx"}));
        app.menu_action("profile:dx");
        assert_eq!(app.preferences.profile, DecodeProfile::Hybrid);
        assert_eq!(app.monitor.status, status);
        let state = app.monitor.submitted_state.as_ref().unwrap();
        assert_eq!(state.config.profile, DecodeProfile::Hybrid);
        assert!(app.monitor.pending_target.is_none());
        assert!(app.error.is_none());
    }

    app.edit(&json!({"hiscall": "JA1ABC"}));
    for page in ["main", "settings"] {
        assert_eq!(app.snapshot(page)["prefs"]["dx_needs_call"], false);
    }
    assert!(app.menu_state() == idle_menu);
    app.menu_action("profile:dx");
    assert_eq!(app.preferences.profile, DecodeProfile::Dx);
    assert_eq!(
        app.monitor.submitted_state.as_ref().unwrap().config.profile,
        DecodeProfile::Dx
    );
    app.edit(&json!({"hiscall": "   "}));
    assert_eq!(app.preferences.hiscall, "JA1ABC");
    assert!(app.monitor.pending_target.is_none());
    app.edit(&json!({"hiscall": "K8VAR"}));
    assert!(app.monitor.pending_target.is_some());
}

#[test]
fn dx_grid_preview_follows_both_inputs_without_replacing_the_log() {
    let mut app = headless_app();
    app.preferences.profile = DecodeProfile::Dx;
    app.edit(&json!({"hiscall":"3B8FF","hisgrid":"lg89"}));
    assert!(app.table_update(true).unwrap()["context"]["side"]["path"].is_null());
    app.edit(&json!({"mygrid":"pm00"}));
    let delta = app.table_update(false).unwrap();
    assert!(delta["patch"].is_null());
    assert_eq!(
        delta["context"]["side"]["path"],
        json!({"from":"PM00","to":"LG89","km":8869,"azimuth":239})
    );
    assert!(app.table_update(false).is_none());
    app.edit(&json!({"mygrid":"PM0", "hisgrid":"ZZ99"}));
    assert!(app.table_update(false).is_none());
    assert_eq!(app.preferences.mygrid, "PM00");
    assert_eq!(app.preferences.hisgrid, "LG89");
    app.edit(&json!({"mygrid":"PM00","hisgrid":"PM01"}));
    assert_eq!(
        app.table_update(false).unwrap()["context"]["side"]["path"]["azimuth"],
        0
    );
    app.edit(&json!({"hiscall":"ZL7AA"}));
    let delta = app.table_update(false).unwrap();
    assert!(delta["context"]["side"]["grid"].is_null());
    assert!(delta["context"]["side"]["path"].is_null());
}

#[test]
fn learned_dx_grid_drives_the_path_without_filling_in_the_manual_field() {
    use ft8rs::stream::profile::DxUpdate;
    use ft8rs::stream::session::StreamDecodeConfig;
    use ft8rs::SlotTimestamp;
    let mut app = headless_app();
    app.preferences.profile = DecodeProfile::Dx;
    app.edit(&json!({"mycall":"K8VAR","hiscall":"3B8FF","mygrid":"PM00"}));
    app.dx = dx::DxLog::for_config(&StreamDecodeConfig {
        profile: DecodeProfile::Dx,
        mycall: Some("K8VAR".into()),
        hiscall: Some("3B8FF".into()),
        ..Default::default()
    });
    let initial = app.table_update(true).unwrap();
    assert_eq!(initial["context"]["preview"], false);
    assert!(initial["context"]["side"]["path"].is_null());
    let update = DxUpdate {
        target: "3B8FF".into(),
        mycall: "K8VAR".into(),
        grid: Some("LG89".into()),
        tx_parity: None,
        signal: None,
    };
    let now = chrono::Utc::now().timestamp();
    let time = SlotTimestamp::from_unix_seconds_utc(now);
    app.dx
        .as_mut()
        .unwrap()
        .accept(&time, update.clone(), |_| None);
    let learned = app.table_update(false).unwrap();
    assert!(learned["patch"].is_null());
    assert_eq!(learned["context"]["side"]["path"]["azimuth"], 239);
    assert!(app.preferences.hisgrid.is_empty());
    for invalid in ["PM", "ZZ99", "RR73"] {
        app.edit(&json!({"hisgrid":invalid}));
        assert!(app.preferences.hisgrid.is_empty());
        assert!(app.table_update(false).is_none());
    }
    // An old slot cannot undo the override or resurrect it after clearing.
    app.edit(&json!({"hisgrid":"PM01"}));
    app.dx
        .as_mut()
        .unwrap()
        .accept(&time, update.clone(), |_| None);
    let pinned = app.table_update(false).unwrap();
    assert_eq!(pinned["context"]["side"]["grid"], "PM01");
    assert_eq!(pinned["context"]["side"]["path"]["azimuth"], 0);
    app.edit(&json!({"hisgrid":""}));
    app.dx
        .as_mut()
        .unwrap()
        .accept(&time, update.clone(), |_| None);
    assert!(app.table_update(false).unwrap()["context"]["side"]["path"].is_null());
    let next = SlotTimestamp::from_unix_seconds_utc(now + 30);
    app.dx.as_mut().unwrap().accept(&next, update, |_| None);
    assert_eq!(
        app.table_update(false).unwrap()["context"]["side"]["path"]["azimuth"],
        239
    );
    app.monitor.status = EngineStatus::Monitoring;
    app.edit(&json!({"hiscall":"ZL7AA","hisgrid":"AE16"}));
    let pending = app.table_update(true).unwrap();
    assert_eq!(pending["context"]["target"], "3B8FF");
    assert_eq!(pending["context"]["side"]["grid"], "LG89");
}

#[test]
fn a_dx_row_only_tunes_rx_even_after_a_manual_grid_edit() {
    use ft8rs::stream::profile::{DxSignal, DxStatus, DxUpdate};
    use ft8rs::stream::session::StreamDecodeProvenance;
    let mut app = headless_app();
    app.preferences.profile = DecodeProfile::Dx;
    app.edit(&json!({"hiscall":"3B8FF","mygrid":"PM00"}));
    let state = app.preferences.build_state(&[]).unwrap();
    app.dx = dx::DxLog::for_config(&state.config);
    let update = DxUpdate {
        target: "3B8FF".into(),
        mycall: app.preferences.mycall.clone(),
        grid: Some("LG90".into()),
        tx_parity: None,
        signal: Some(DxSignal {
            id: 1,
            status: DxStatus::Formal,
            freq: 1430.,
            dt: 0.,
            snr: Some(-10.),
            text: "CQ 3B8FF LG90".into(),
            provenance: StreamDecodeProvenance::Regular,
            itone: [0; 79],
            hash_bits: None,
            identity_conflict: false,
        }),
    };
    let time = ft8rs::SlotTimestamp::from_unix_seconds_utc(chrono::Utc::now().timestamp());
    app.dx.as_mut().unwrap().accept(&time, update, |_| None);
    for grid in ["", "LG89", ""] {
        app.edit(&json!({"hisgrid":grid,"nfqso":"0"}));
        let delta = app.table_update(true).unwrap();
        app.table_action(&json!({"action":"choose","index":0,"revision":delta["revision"]}));
        assert_eq!(app.preferences.hiscall, "3B8FF");
        assert_eq!(app.preferences.hisgrid, grid);
        assert_eq!(app.preferences.nfqso, "1430");
    }
}

#[test]
fn reopening_decode_settings_replaces_an_obsolete_dx_model_path() {
    let mut app = headless_app();
    app.preferences.profile = DecodeProfile::Dx;
    app.preferences.hiscall = "3B8FF".into();
    app.preferences.resources.dx_model = Some("previous-model.onnx".into());
    app.monitor.submitted_state = Some(app.preferences.build_state(&[]).unwrap());
    app.monitor.status = EngineStatus::Monitoring;
    app.select_settings_tab(SettingsTab::Decode);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.resource_checks.checking() {
        assert!(Instant::now() < deadline);
        app.poll_decoder_resources();
        std::thread::yield_now();
    }
    let current = app.preferences.active_nn_model();
    assert_ne!(current, Some(std::path::Path::new("previous-model.onnx")));
    let submitted = app.monitor.submitted_state.as_ref().unwrap();
    assert_eq!(submitted.config.hybrid_nn_model.as_deref(), current);
    let ready = current.is_some();
    assert_eq!(
        app.table_update(true).unwrap()["context"]["side"]["nn_ready"],
        ready
    );
    assert!(!app.preferences.hybrid_nn);
}

#[test]
fn dx_alert_is_opt_in_and_never_reconfigures_monitoring() {
    let mut app = headless_app();
    app.edit(&json!({"profile":"dx", "mycall":"K8VAR", "hiscall":"3B8FF"}));
    let side = &app.table_update(true).unwrap()["context"]["side"];
    assert_eq!(side["alert"], false);
    assert_eq!(side["alert_device"], "unselected");
    assert!(side["nn_ready"].is_boolean());
    assert!(side["calls"]["state"].is_string());
    app.monitor.submitted_state = Some(app.preferences.build_state(&[]).unwrap());
    app.monitor.status = EngineStatus::Monitoring;
    app.error = Some("notice".into());
    app.tab = SettingsTab::Audio;
    app.alert_outputs.devices.push(alerts::AlertDevice {
        id: "coreaudio:BuiltInSpeaker".into(),
        name: "Speakers".into(),
    });
    let audio = app.snapshot("settings");
    assert_eq!(audio["prefs"]["alert_device"], "");
    assert_eq!(audio["alert_devices"][0]["id"], "coreaudio:BuiltInSpeaker");
    for invalid in [
        "default",
        "id:default",
        "0",
        "Speakers",
        "id:coreaudio:Other",
    ] {
        app.edit(&json!({"alert_device": invalid, "dx_alert":true}));
        assert!(app.preferences.alert_device.is_none());
        assert!(!app.preferences.dx_alert);
    }
    app.edit(&json!({"alert_device": "id:coreaudio:BuiltInSpeaker"}));
    assert!(!app.preferences.dx_alert);
    assert_eq!(
        app.table_update(false).unwrap()["context"]["side"]["alert_device"],
        "ready"
    );
    app.edit(&json!({"dx_alert": true}));
    assert_eq!(app.error.as_deref(), Some("notice"));
    assert!(app.monitor.pending_target.is_none());
    assert!(app.preferences.selected_device.is_none());
    assert!(app.is_monitoring());
    assert!(app.table_update(false).unwrap()["context"]["side"]["alert"] == true);
    let mut store = crate::storage::Store::default();
    app.preferences.save(&mut store);
    app.preferences = Preferences::load(Some(&store));
    assert!(app.preferences.dx_alert);
    // A new endpoint with the same label must not take over after unplugging.
    app.alert_outputs.devices[0].id = "coreaudio:Other".into();
    let audio = app.snapshot("settings");
    assert_eq!(
        audio["prefs"]["alert_device"],
        "id:coreaudio:BuiltInSpeaker"
    );
    assert_eq!(audio["prefs"]["alert_device_name"], "Speakers");
    let offline = app.table_update(false).unwrap();
    assert_eq!(offline["context"]["side"]["alert_device"], "unavailable");
    assert_eq!(offline["context"]["side"]["alert"], true);
    app.alert_outputs.devices[0].id = "coreaudio:BuiltInSpeaker".into();
    let restored = app.table_update(false).unwrap();
    assert_eq!(restored["context"]["side"]["alert_device"], "ready");
    assert_eq!(restored["context"]["side"]["alert"], true);
    app.edit(&json!({"dx_alert":false}));
    assert!(!app.preferences.dx_alert);
    app.edit(&json!({"dx_alert":true}));
    app.edit(&json!({"alert_device":""}));
    app.preferences.save(&mut store);
    let cleared = Preferences::load(Some(&store));
    assert!(!cleared.dx_alert);
    assert!(cleared.alert_device.is_none());
    assert!(app.monitor.pending_target.is_none());
}

#[test]
fn dx_playback_failure_leaves_a_listed_device_testable_and_the_alert_switch_operable() {
    let mut app = headless_app();
    app.tab = SettingsTab::Audio;
    app.preferences.profile = DecodeProfile::Dx;
    let speaker = alerts::AlertDevice {
        id: "coreaudio:speaker".into(),
        name: "Speaker".into(),
    };
    app.alert_outputs.devices.push(speaker.clone());
    app.edit(&json!({"alert_device": "id:coreaudio:speaker"}));
    app.edit(&json!({"dx_alert": true}));
    app.alert_outputs.notify(&speaker, |_| None);
    let failed = app.table_update(true).unwrap();
    assert_eq!(failed["context"]["side"]["alert_device"], "failed");
    assert_eq!(failed["context"]["side"]["alert"], true);
    assert_eq!(app.snapshot("settings")["alert_test_failed"], false);
    app.edit(&json!({"dx_alert": false}));
    assert!(!app.preferences.dx_alert);

    app.alert_outputs
        .start_test(&speaker, "id:coreaudio:speaker", |_| {
            Some(std::thread::spawn(|| true))
        });
    assert!(app.alert_outputs.testing());
    let deadline = Instant::now() + Duration::from_secs(2);
    while app.alert_outputs.testing() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
        app.alert_outputs.poll(false);
    }
    let restored = app.table_update(false).unwrap();
    assert_eq!(restored["context"]["side"]["alert_device"], "ready");
    assert_eq!(restored["context"]["side"]["alert"], false);
}

#[test]
fn legacy_alert_has_no_implicit_output() {
    let mut store = crate::storage::Store::default();
    store.set_string("dx_alert", "1".into());
    store.set_string("device", "id:coreaudio:Radio".into());
    for stored in [
        None,
        Some(""),
        Some("default"),
        Some("id:default"),
        Some("id:coreaudio:"),
        Some("id:coreaudio:default"),
        Some("id:wasapi:default"),
        Some("id:alsa:default"),
        Some("id:alsa:hw:CARD=1,DEV=0"),
    ] {
        if let Some(value) = stored {
            store.set_string("alert_device", value.into());
        }
        let prefs = Preferences::load(Some(&store));
        assert!(!prefs.dx_alert);
        assert!(prefs.alert_device.is_none());
        assert_eq!(prefs.selected_device.as_deref(), Some("id:coreaudio:Radio"));
    }
}
