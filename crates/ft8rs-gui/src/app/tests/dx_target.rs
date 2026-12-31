//! DX target confirmation is scoped to a single monitoring run.
use super::super::*;
use crate::storage::Store;
use ft8rs_engine::soundcard::InputChannel;
use serde_json::json;

fn monitoring() -> Ft8rsApp {
    // Set up the GUI's submitted state without opening an audio input.
    let mut app = Ft8rsApp::new(Preferences::load(None), Default::default());
    app.preferences.profile = DecodeProfile::Dx;
    app.preferences.hiscall = "3B8FF".into();
    app.preferences.hisgrid = "LG89".into();
    let state = app.preferences.build_state(&[]).unwrap();
    app.dx = dx::DxLog::for_config(&state.config);
    app.monitor.id = 42;
    app.monitor.status = EngineStatus::Monitoring;
    app.monitor.submitted_state = Some(state);
    app
}

fn assert_original_target(app: &mut Ft8rsApp) {
    assert!(app.monitor.pending_target.is_none());
    let main = app.snapshot("main");
    assert_eq!(main["prefs"]["hiscall"], "3B8FF");
    assert_eq!(main["prefs"]["hisgrid"], "LG89");
    assert_eq!(app.table_update(true).unwrap()["context"]["preview"], false);
    let mut saved = Store::default();
    app.preferences.save(&mut saved);
    assert_eq!(saved.get_string("hiscall").as_deref(), Some("3B8FF"));
    assert_eq!(saved.get_string("hisgrid").as_deref(), Some("LG89"));
}

#[test]
fn cancel_restores_the_editor_without_saving_or_displaying_the_draft_as_active() {
    let mut app = monitoring();
    app.edit(&json!({"hiscall": "zl7aa"}));
    let main = app.snapshot("main");
    assert_eq!(main["pending_confirm"], true);
    assert_eq!(main["prefs"]["hiscall"], "ZL7AA");
    assert_eq!(main["prefs"]["hisgrid"], "");
    let table = app.table_update(true).unwrap();
    assert_eq!(table["context"]["target"], "3B8FF");
    assert_eq!(table["context"]["side"]["grid"], "LG89");
    let mut saved = Store::default();
    app.preferences.save(&mut saved);
    assert_eq!(saved.get_string("hiscall").as_deref(), Some("3B8FF"));
    assert_eq!(saved.get_string("hisgrid").as_deref(), Some("LG89"));
    app.action("confirm", &json!(false));
    assert_original_target(&mut app);
}

#[test]
fn stopping_or_losing_audio_discards_the_pending_target_and_ignores_late_confirm() {
    for status in [EngineStatus::Idle, EngineStatus::Error("input lost".into())] {
        let mut app = monitoring();
        app.edit(&json!({"hiscall":"ZL7AA", "hisgrid":"AE16"}));
        assert!(!app.monitor.update_status(41, EngineStatus::Idle));
        assert!(app.monitor.pending_target.is_some());
        assert!(app.monitor.update_status(42, status));
        app.action("confirm", &json!(true));
        assert!(app.monitor.submitted_state.is_none());
        assert_original_target(&mut app);
    }
}

#[test]
fn confirmation_uses_the_input_after_device_rollback() {
    let mut app = monitoring();
    app.edit(&json!({"selected_device": "id:new", "input_channel":"right"}));
    app.edit(&json!({"hiscall":"ZL7AA", "hisgrid":"AE16"}));
    assert!(app.monitor.pending_target.is_some());
    // CaptureSelectionRejected has restored the old device and channel.
    app.preferences.selected_device = Some("id:old".into());
    app.preferences.input_channel = InputChannel::Left;
    app.monitor.submitted_state = Some(app.preferences.build_state(&[]).unwrap());
    app.action("confirm", &json!(true));
    let state = app.monitor.submitted_state.as_ref().unwrap();
    assert_eq!(state.device.as_deref(), Some("id:old"));
    assert_eq!(state.channel, InputChannel::Left);
    assert_eq!(state.config.hiscall.as_deref(), Some("ZL7AA"));
    assert_eq!(state.config.hisgrid.as_deref(), Some("AE16"));
    assert_eq!(app.preferences.hiscall, "ZL7AA");
    assert_eq!(app.preferences.hisgrid, "AE16");
    assert_eq!(
        app.table_update(true).unwrap()["context"]["target"],
        "ZL7AA"
    );
}

#[test]
fn failed_state_build_never_commits_the_proposed_target() {
    for during_prompt in [false, true] {
        let mut app = monitoring();
        if during_prompt {
            app.edit(&json!({"hiscall":"ZL7AA"}));
            assert!(app.monitor.pending_target.is_some());
        }
        app.preferences.selected_device = Some("unresolved legacy name".into());
        if during_prompt {
            app.action("confirm", &json!(true));
        } else {
            app.edit(&json!({"hiscall":"ZL7AA"}));
        }
        assert!(app.error.is_some());
        assert_original_target(&mut app);
    }
}
