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
