//! Settings, toolbar actions and per-window presentation state.
use super::super::*;
use super::headless_app;
use crate::storage::Store;
use serde_json::json;

#[test]
fn rx_edits_keep_the_full_audio_range_when_focusing() {
    let mut app = headless_app();
    app.edit(&json!({"nfb": "5000"}));
    app.edit(&json!({"nfa": "3200"}));
    for (input, shown, focus) in [
        ("3500", "3500", 3500.0),
        ("5000", "5000", 5000.0),
        ("5001", "5000", 5000.0),
        ("3000", "3000", 0.0),
        ("0", "0", 0.0),
    ] {
        app.edit(&json!({"nfqso": input}));
        assert_eq!(app.snapshot("main")["prefs"]["nfqso"], shown);
        let state = app.preferences.build_state(&[]).unwrap();
        assert_eq!(state.config.nfqso, focus);
    }
}

#[test]
fn theme_defaults_to_auto_and_preserves_each_choice_across_windows_and_restarts() {
    let mut store = Store::default();
    let mut app = headless_app();
    assert_eq!(app.snapshot("settings")["prefs"]["theme"], "auto");
    assert_eq!(ThemePreference::load(Some(&store)).native(), None);
    assert_eq!(Preferences::load(Some(&store)).theme.as_str(), "auto");
    store.set_string("theme", "unknown".into());
    assert_eq!(Preferences::load(Some(&store)).theme.as_str(), "auto");

    // A display edit must leave the receiver and its notices untouched.
    app.error = Some("receiver notice".into());
    for theme in ["dark", "auto", "light"] {
        app.edit(&json!({"theme": theme}));
        for page in ["main", "settings", "about", "copyright"] {
            assert_eq!(app.snapshot(page)["theme"], theme);
        }
        assert_eq!(app.snapshot("settings")["prefs"]["theme"], theme);
        assert_eq!(app.error.as_deref(), Some("receiver notice"));
        app.edit(&json!({"theme": "unknown"}));
        assert_eq!(app.preferences.theme.as_str(), theme);
        app.preferences.save(&mut store);
        assert_eq!(Preferences::load(Some(&store)).theme.as_str(), theme);
    }
}

#[test]
fn auto_start_is_opt_in_and_runs_once_after_device_discovery() {
    let mut store = Store::default();
    // Exercise command submission without ever opening a real audio input.
    store.set_string("device", "id:ft8rs-missing-test-input".into());
    let launch = |store: &Store| {
        Ft8rsApp::new(
            Preferences::load(Some(store)),
            Arc::new(Recorder::default()),
        )
    };
    let mut app = launch(&store);
    assert_eq!(
        app.snapshot("settings")["prefs"]["auto_start_monitor"],
        false
    );
    app.edit(&json!({"auto_start_monitor": true}));
    app.devices_refreshed(vec![]);
    assert_eq!(app.monitor.status, EngineStatus::Idle);
    app.preferences.save(&mut store);

    let mut app = launch(&store);
    assert_eq!(
        app.snapshot("settings")["prefs"]["auto_start_monitor"],
        true
    );
    assert_eq!(app.monitor.status, EngineStatus::Idle);
    app.devices_refreshed(vec![]);
    assert_eq!(app.monitor.status, EngineStatus::Aligning);
    let submitted = app.monitor.submitted_state.as_ref().unwrap();
    assert_eq!(
        submitted.device.as_deref(),
        Some("id:ft8rs-missing-test-input")
    );
    app.action("monitor", &json!(null));
    app.devices_refreshed(vec![]);
    assert_eq!(app.monitor.status, EngineStatus::Idle);
    assert!(app.preferences.auto_start_monitor);

    app.edit(&json!({"auto_start_monitor": false}));
    app.preferences.save(&mut store);
    assert!(!Preferences::load(Some(&store)).auto_start_monitor);
}

#[test]
fn auto_start_validates_once_and_respects_early_manual_actions() {
    let launch = || {
        let mut prefs = Preferences::load(None);
        prefs.auto_start_monitor = true;
        prefs.nfa = "invalid".into();
        Ft8rsApp::new(prefs, Arc::new(Recorder::default()))
    };
    let mut app = launch();
    app.devices_refreshed(vec![]);
    assert_eq!(app.dialog.take(), Some("settings"));
    assert_eq!(app.tab, SettingsTab::Frequency);
    app.devices_refreshed(vec![]);
    assert!(app.dialog.is_none());

    let mut app = launch();
    app.action("monitor", &json!(null));
    assert_eq!(app.dialog.take(), Some("settings"));
    app.devices_refreshed(vec![]);
    assert!(app.dialog.is_none());

    let mut app = launch();
    app.edit(&json!({"auto_start_monitor": false}));
    app.devices_refreshed(vec![]);
    assert!(app.dialog.is_none());
}

#[test]
fn invalid_frequency_draft_never_blocks_live_edits_or_overwrites_saved_bounds() {
    let mut app = headless_app();
    app.edit(&json!({"udp_on": true}));
    app.monitor.submitted_state = Some(app.preferences.build_state(&[]).unwrap());
    app.monitor.status = EngineStatus::Monitoring;
    app.tab = SettingsTab::Frequency;
    app.edit(&json!({"nfa": "3500"}));
    let page = app.snapshot("settings");
    assert_eq!(page["prefs"]["nfa"], "3500");
    assert_eq!(page["retained"], "200–3000 Hz");
    assert!(page["validation"].is_string());

    app.tab = SettingsTab::Output;
    app.edit(&json!({"udp_on": false}));
    app.edit(&json!({"mode": "FT4"}));
    assert!(app.snapshot("settings")["validation"].is_null());
    let state = app.monitor.submitted_state.as_ref().unwrap();
    assert!(state.udp.is_none());
    assert_eq!(state.config.mode, ft8rs::DecodeMode::Ft4);
    assert_eq!((state.config.nfa, state.config.nfb), (200., 3000.));

    let mut store = Store::default();
    app.preferences.save(&mut store);
    let restored = Preferences::load(Some(&store));
    assert_eq!(restored.nfa, "200");
    assert!(!restored.udp_on);
    assert!(restored.invalid_monitor_settings_page().is_none());

    // Editing the other bound completes the pair without retyping the first.
    app.tab = SettingsTab::Frequency;
    app.edit(&json!({"nfb": "4200"}));
    assert!(app.snapshot("settings")["validation"].is_null());
    assert!(app.snapshot("settings")["retained"].is_null());
    let state = app.monitor.submitted_state.as_ref().unwrap();
    assert_eq!((state.config.nfa, state.config.nfb), (3500., 4200.));
    assert!(state.udp.is_none());
}

#[test]
fn callsign_edits_filter_characters_before_checking_for_a_target_change() {
    let mut app = headless_app();
    app.edit(&serde_json::json!({"mycall":" b#g5_@a中tßv! ", "hiscall":"<ea8/dl1abc/p>"}));
    assert_eq!(app.preferences.mycall, "BG5ATV");
    assert_eq!(app.preferences.hiscall, "EA8/DL1ABC/P");
    app.preferences.hisgrid = "IL18".into();
    app.edit(&serde_json::json!({"hiscall":"ea8/dl1abc/p!"}));
    assert_eq!(app.preferences.hisgrid, "IL18");
    app.edit(&serde_json::json!({"hiscall":"..?Ａ９", "mycall":""}));
    assert!(app.preferences.hiscall.is_empty());
    assert!(app.preferences.hisgrid.is_empty());
    assert!(app.preferences.mycall.is_empty());
}

#[test]
fn fullscreen_is_only_reported_to_the_main_toolbar() {
    let mut app = headless_app();
    assert_eq!(app.snapshot("main")["fullscreen"], false);
    app.fullscreen = true;
    assert_eq!(app.snapshot("main")["fullscreen"], true);
    for page in ["settings", "about", "copyright"] {
        assert!(app.snapshot(page).get("fullscreen").is_none());
    }
}

#[test]
fn toolbar_debug_commands_follow_callsign_changes() {
    let mut app = headless_app();
    app.preferences.mycall = "K8VAR".into();
    app.action("debug:collect", &serde_json::Value::Null);
    assert!(!app.debug_info.active());
    assert!(app.snapshot("main").get("developer").is_none());

    app.preferences.mycall = "BG5ATV".into();
    assert_eq!(app.snapshot("main")["developer"]["active"], false);
    assert!(app.snapshot("settings").get("developer").is_none());
    app.action("debug:collect", &serde_json::Value::Null);
    let state = app.snapshot("main");
    assert_eq!(state["developer"]["active"], true);
    assert_eq!(state["developer"]["can_save"], false);
    app.preferences.mycall = "BG5ATV/P".into();
    app.sync_debug_access();
    assert!(!app.debug_info.active());
    assert!(app.snapshot("main").get("developer").is_none());
}

#[test]
fn snapshots_only_send_auxiliary_data_to_its_consumer() {
    use SettingsTab::*;
    let mut app = headless_app();
    let main = app.snapshot("main");
    assert!(main.get("devices").is_none());
    assert!(main["prefs"].get("language").is_none());
    for tab in [
        General, Audio, Decode, Frequency, Output, Compare, Advanced, Updates,
    ] {
        app.tab = tab;
        let page = app.snapshot("settings");
        assert!(
            page.get("update").is_some(),
            "every page draws the update dot"
        );
        assert!(page["prefs"].get("hisgrid").is_none());
        for (field, owner) in [
            ("devices", Audio),
            ("input_peak", Audio),
            ("capture_xruns", Audio),
            ("clock", General),
            ("nn", Decode),
            ("version", Updates),
        ] {
            assert_eq!(page.get(field).is_some(), tab == owner, "{tab:?} {field}");
        }
    }
    let credits = app.snapshot("about");
    assert!(credits["about"]["attributions"].is_array());
    assert!(credits["about"].get("notice").is_none());
    let copyright = app.snapshot("copyright");
    assert_eq!(
        copyright["about"]["notice"],
        ft8rs::about::WSJTX_COPYRIGHT_NOTICE
    );
    assert!(copyright["about"].get("attributions").is_none());
}

#[test]
fn settings_and_about_have_separate_views_of_shared_state() {
    let mut app = headless_app();
    app.preferences.nn_path = "never-show-a-file-path.onnx".into();
    app.tab = SettingsTab::Decode;
    for status in [
        nn_models::Status::Invalid,
        nn_models::Status::Missing,
        nn_models::Status::MainOnly,
        nn_models::Status::Ready,
    ] {
        app.preferences.resources.nn_status = Some(status);
        for page in ["main", "settings", "about", "copyright"] {
            let snapshot = app.snapshot(page);
            assert!(!snapshot.to_string().contains("never-show-a-file-path"));
            assert_eq!(
                snapshot.get("about").is_some(),
                matches!(page, "about" | "copyright")
            );
            assert_eq!(snapshot.get("nn").is_some(), page == "settings");
        }
    }
    app.edit(
        &serde_json::json!({"language":"zh","mycall":"bg5xyz","hiscall":"3b8ff","hisgrid":"lg89"}),
    );
    assert_eq!(app.locale, Locale::Chinese);
    assert_eq!(app.snapshot("settings")["prefs"]["mycall"], "BG5XYZ");
    assert_eq!(app.snapshot("main")["prefs"]["hisgrid"], "LG89");
    app.edit(&serde_json::json!({"hiscall":"4u1a"}));
    assert_eq!(app.preferences.hisgrid, "");
    assert!(!app.nn_download.busy());
}
