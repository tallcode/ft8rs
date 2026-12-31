//! The presentation thread must drain its mailboxes without any WebView.
use super::super::*;
use crate::wsjtx_udp::{ExternalDecode, UdpIn};
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};
fn headless_app() -> Ft8rsApp {
    let mut preferences = Preferences::load(None);
    preferences.language = Language::English;
    let mut app = Ft8rsApp::new(preferences, Arc::new(Recorder::default()));
    app.udp_in_dirty = false;
    app
}

#[test]
fn rx_edits_keep_the_full_audio_range_when_focusing() {
    use serde_json::json;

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
    use crate::storage::Store;
    use serde_json::json;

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
    use crate::storage::Store;
    use serde_json::json;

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
fn restored_dx_without_a_target_warns_before_and_after_device_discovery() {
    use crate::storage::Store;
    use serde_json::json;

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
fn auto_start_validates_once_and_respects_early_manual_actions() {
    use serde_json::json;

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
    use crate::storage::Store;
    use serde_json::json;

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
fn a_new_run_never_sends_to_an_old_address_hidden_behind_a_bad_edit() {
    use serde_json::json;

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
    use crate::storage::Store;
    use serde_json::json;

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

#[test]
fn hidden_window_keeps_receiving_without_any_frontend() {
    let mut app = headless_app();
    let (udp, sender) = UdpIn::test_mailbox();
    app.udp_in = Some(udp);

    // More events than the screenshot's 256,676 lost rows, over 2,577 ticks.
    // All timestamps are within the nearest-day UDP resolution window.
    const TICKS: u64 = 2577;
    const PER_TICK: usize = 100;
    const RETAINED: usize = 20_000;
    let current_slot = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 15;
    for tick in 0..TICKS {
        let slot = current_slot - TICKS + tick;
        for index in 0..PER_TICK {
            sender
                .try_send((
                    Instant::now(),
                    ExternalDecode {
                        mode: ft8rs::DecodeMode::Ft8,
                        ms_since_midnight: (slot % 5760 * 15_000) as u32,
                        snr: -10,
                        dt: 0.0,
                        freq: 1000 + index as u32 * 10,
                        message: "CQ K1ABC FN42".into(),
                    },
                ))
                .expect("hidden-window reception must not fill the mailbox");
        }
        let expected = ((tick as usize + 1) * PER_TICK).min(RETAINED);
        for attempt in 0..100 {
            app.tick();
            let rows = app.decode_log.display().0;
            if rows.len() == expected
                && rows
                    .last()
                    .is_some_and(|row| row.slot.utc_slot == slot && row.freq == 1990.0)
            {
                break;
            }
            assert!(attempt < 99, "decode mailbox did not drain while hidden");
        }
        assert!(app.error.is_none());
    }
    assert!(app.udp_in.as_ref().unwrap().try_recv_timed().is_none());
    let rows = app.decode_log.display().0;
    assert_eq!(rows.len(), RETAINED);
    assert_eq!(rows.first().unwrap().slot.utc_slot, current_slot - 200);
    assert_eq!(rows.last().unwrap().slot.utc_slot, current_slot - 1);

    // A reconnected window receives the entire retained history once.
    let patch = app.table_update(true).unwrap();
    assert_eq!(patch["patch"]["rows"].as_array().unwrap().len(), RETAINED);
    assert!(app.table_update(false).is_none());
    assert_eq!(app.decode_log.display().0.len(), RETAINED);
    assert!(app.error.is_none());
}

#[test]
fn hidden_window_processes_engine_and_clock_worker_updates() {
    let mut app = headless_app();
    let (updates, receiver) = mpsc::channel();
    app.clock_sync = Some(receiver);
    updates
        .send(clock_sync::Update::Failed(clock_sync::Error::System(
            "test clock worker completed".into(),
        )))
        .unwrap();
    // Exercise the real engine mailbox without opening a capture device.
    let now = Instant::now();
    app.engine
        .send(EngineCommand::ClockAdjusted {
            started: now,
            completed: now,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        app.tick();
        if app.clock_segment == 1 && app.clock_sync.is_none() {
            break;
        }
        assert!(Instant::now() < deadline, "background workers not consumed");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(matches!(
        app.clock_status,
        Some(clock_sync::Update::Failed(clock_sync::Error::System(ref error)))
            if error == "test clock worker completed"
    ));
    assert!(app.clock_boundary.is_some());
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
    use serde_json::json;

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
        assert!(app.pending_confirm.is_none());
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
    assert!(app.pending_confirm.is_none());
    app.edit(&json!({"hiscall": "K8VAR"}));
    assert!(app.pending_confirm.is_some());
}

#[test]
fn dx_grid_preview_follows_both_inputs_without_replacing_the_log() {
    use serde_json::json;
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
    app.edit(&json!({"mygrid":"PM0"}));
    assert!(app.table_update(false).unwrap()["context"]["side"]["path"].is_null());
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
    use serde_json::json;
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
        app.preferences.nn_status = Some(status);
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

#[test]
fn dx_alert_is_opt_in_and_never_reconfigures_monitoring() {
    use serde_json::json;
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
    app.alert_outputs.devices.push(alert_outputs::AlertDevice {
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
    assert!(app.pending_confirm.is_none());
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
    assert!(app.pending_confirm.is_none());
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
