//! Tests that exercise shared state across the engine, settings and WebViews.
mod background;
mod dx_panel;
mod dx_target;
mod settings;
mod udp;

use super::*;
use ft8rs::stream::session::StreamDecodeConfig;
use ft8rs_engine::soundcard::InputChannel;

fn headless_app() -> Ft8rsApp {
    let mut preferences = Preferences::load(None);
    preferences.language = Language::English;
    let mut app = Ft8rsApp::new(preferences, Arc::new(Recorder::default()));
    app.udp_in_dirty = false;
    app
}

#[test]
fn previous_monitor_run_cannot_clear_the_current_settings_or_show_its_error() {
    let mut run = MonitorRun {
        id: 2,
        status: EngineStatus::Aligning,
        active_mode: ft8rs::DecodeMode::Ft8,
        pending_target: None,
        submitted_state: Some(EngineState {
            device: None,
            channel: InputChannel::Mono,
            config: StreamDecodeConfig::default(),
            udp: None,
        }),
    };
    assert!(!run.update_status(1, EngineStatus::Idle));
    run.mode_applied(1, ft8rs::DecodeMode::Ft4);
    assert_eq!(run.active_mode, ft8rs::DecodeMode::Ft8);
    run.mode_applied(2, ft8rs::DecodeMode::Ft4);
    assert_eq!(run.active_mode, ft8rs::DecodeMode::Ft4);
    assert!(!run.update_status(1, EngineStatus::Error("previous input disconnected".into())));
    assert_eq!(run.status, EngineStatus::Aligning);
    assert!(run.submitted_state.is_some());
    assert!(!run.update_status(2, EngineStatus::Monitoring));
    assert!(run.submitted_state.is_some());
    assert!(run.update_status(2, EngineStatus::Error("current input disconnected".into())));
    assert!(matches!(run.status, EngineStatus::Error(_)));
    assert!(run.submitted_state.is_none());
}
