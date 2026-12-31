use super::*;

fn model(status: Status, path: &str) -> Report {
    Report {
        model: Some((status, path.into())),
        ..Report::default()
    }
}

fn pending(check: Check) -> (ResourceChecks, mpsc::Sender<Report>) {
    let (tx, reply) = mpsc::channel();
    let running = Some(Scan {
        check,
        reply,
        superseded: false,
    });
    (
        ResourceChecks {
            running,
            queued: None,
        },
        tx,
    )
}

#[test]
fn dx_selects_verified_local_v5_without_changing_hybrid_settings() {
    let mut p = Preferences::load(None);
    p.profile = DecodeProfile::Dx;
    p.hiscall = "3B8FF".into();
    p.nn_path = "saved.onnx".into();
    for status in [Status::Ready, Status::MainOnly] {
        model(status, "verified.onnx").apply(&mut p);
        assert_eq!(
            p.build_state(&[]).unwrap().config.hybrid_nn_model,
            Some("verified.onnx".into())
        );
        assert!(!p.hybrid_nn);
        assert_eq!(p.nn_path, "saved.onnx");
    }
    p.hybrid_nn = true;
    for status in [Status::Invalid, Status::Missing] {
        model(status, "missing.onnx").apply(&mut p);
        assert!(p.build_state(&[]).unwrap().config.hybrid_nn_model.is_none());
        assert!(p.hybrid_nn);
    }
    p.profile = DecodeProfile::Hybrid;
    p.hybrid_nn = false;
    assert!(Check::for_preferences(&p, false).is_none());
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
    model(Status::Missing, "missing-v5.onnx").apply(&mut p);
    assert!(!p.hybrid_nn);
    assert_eq!(p.resources.nn_status, Some(Status::Missing));
    p.resources.nn_status = Some(Status::Ready);
    p.hybrid_nn = true;
    let cfg = p.build_state(&[]).unwrap().config;
    assert!(!cfg.hybrid_experiment);
    assert_eq!(cfg.hybrid_nn_model, Some("missing-v5.onnx".into()));
    p.select_mode(ft8rs::DecodeMode::Ft4);
    assert_eq!(
        Check::for_preferences(&p, true),
        Some(Check::Hybrid {
            model: None,
            prefix: true
        })
    );
    assert!(p.hybrid_nn);
    assert!(p.resources.nn_status.is_none());
    assert!(p.build_state(&[]).unwrap().config.hybrid_nn_model.is_none());
    p.select_mode(ft8rs::DecodeMode::Ft8);
    model(Status::Missing, "missing-v5.onnx").apply(&mut p);
    assert!(!p.hybrid_nn);
    assert_eq!(p.resources.nn_status, Some(Status::Missing));
    p.hybrid_nn = true;
    p.resources.nn_status = Some(Status::Ready);
    p.profile = DecodeProfile::Wsjtx;
    assert!(p.build_state(&[]).unwrap().config.hybrid_nn_model.is_none());
}

#[test]
fn callsign_filter_is_shared_by_both_hybrid_modes() {
    use ft8rs::DecodeMode;
    let active = |p: &Preferences| p.build_state(&[]).unwrap().config.hybrid_callsign_filter;
    let mut prefs = Preferences::load(None);
    prefs.profile = DecodeProfile::Hybrid;
    assert!(!prefs.hybrid_callsign_filter);
    prefs.resources.prefix.ready = true;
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
        prefs.resources.prefix.ready = true;
        for profile in [
            DecodeProfile::Wsjtx,
            DecodeProfile::WsjtxPlus,
            DecodeProfile::Jtdx,
        ] {
            prefs.profile = profile;
            assert!(Check::for_preferences(&prefs, true).is_none());
            assert!(!active(&prefs));
            assert!(prefs.hybrid_callsign_filter);
        }
        prefs.profile = DecodeProfile::Hybrid;
        assert!(active(&prefs));
        Report {
            prefix: Some(PrefixTable::default()),
            ..Report::default()
        }
        .apply(&mut prefs);
        assert!(!active(&prefs));
        assert!(!prefs.hybrid_callsign_filter);
    }
}

#[test]
fn duplicate_scans_share_a_worker_and_stale_results_cannot_change_the_new_selection() {
    let mut prefs = Preferences::load(None);
    prefs.select_profile(DecodeProfile::Hybrid);
    prefs.hybrid_nn = true;
    let all = Check::for_preferences(&prefs, true).unwrap();
    let (mut checks, reply) = pending(all);
    checks.request(
        Check::for_preferences(&prefs, false),
        prefs.resources.prefix,
        false,
    );
    assert!(checks.queued.is_none());
    assert!(checks.checking());
    prefs.select_profile(DecodeProfile::Dx);
    checks.request(
        Check::for_preferences(&prefs, true),
        prefs.resources.prefix,
        false,
    );
    assert!(matches!(checks.queued, Some(Check::Dx(_))));
    prefs.select_profile(DecodeProfile::Wsjtx);
    checks.request(None, prefs.resources.prefix, false);
    assert!(!checks.checking());
    reply.send(model(Status::Missing, "stale.onnx")).unwrap();
    assert!(!checks.poll(&mut prefs));
    assert!(prefs.hybrid_nn);
    assert_ne!(prefs.nn_path, "stale.onnx");
    assert!(prefs.resources.nn_status.is_none());
}

#[test]
fn published_model_invalidates_an_older_scan_even_if_the_path_is_identical() {
    let mut prefs = Preferences::load(None);
    prefs.select_profile(DecodeProfile::Hybrid);
    prefs.hybrid_nn = true;
    let request = Check::for_preferences(&prefs, true).unwrap();
    let (mut checks, reply) = pending(request.clone());
    checks.request(Some(request.clone()), prefs.resources.prefix, true);
    assert_eq!(checks.queued, Some(request));
    reply.send(model(Status::Invalid, "old.onnx")).unwrap();
    assert!(!checks.poll(&mut prefs));
    assert!(prefs.hybrid_nn);
    assert!(checks.checking());
    assert_ne!(prefs.nn_path, "old.onnx");
}

#[test]
fn auto_start_waits_for_both_checks_and_manual_stop_cancels_the_wait() {
    for cancel in [false, true] {
        let mut prefs = Preferences::load(None);
        prefs.auto_start_monitor = true;
        prefs.selected_device = Some("id:ft8rs-missing-test-input".into());
        let mut app = Ft8rsApp::new(prefs, Default::default());
        app.preferences.select_profile(DecodeProfile::Hybrid);
        assert!(app.preferences.set_hybrid_nn(true));
        let (checks, reply) = pending(Check::for_preferences(&app.preferences, false).unwrap());
        app.resource_checks = checks;
        app.devices_refreshed(vec![]);
        assert!(app.start_after_check);
        assert!(app.monitor.submitted_state.is_none());
        assert_eq!(app.snapshot("main")["status"], "aligning");
        if cancel {
            app.toggle_monitor();
        }
        reply.send(model(Status::Missing, "no-model.onnx")).unwrap();
        app.poll_decoder_resources();
        assert!(!app.start_after_check);
        assert!(!app.preferences.hybrid_nn);
        assert_eq!(app.monitor.submitted_state.is_some(), !cancel);
        app.devices_refreshed(vec![]);
        assert_eq!(app.monitor.id, u64::from(!cancel));
    }
}

#[test]
fn a_closed_decode_tab_cannot_trigger_unused_checks_or_delay_start() {
    let mut app = Ft8rsApp::new(Preferences::load(None), Default::default());
    app.preferences.selected_device = Some("id:ft8rs-missing-test-input".into());
    app.tab = super::super::SettingsTab::Decode;
    app.menu_action("profile:hybrid");
    assert!(app.resource_checks.running.is_none());
    app.start_monitor();
    assert!(app.resource_checks.running.is_none());
    assert!(!app.start_after_check);
    assert!(app.monitor.submitted_state.is_some());
}

#[test]
fn a_settings_only_check_does_not_block_an_unrelated_monitor_start() {
    let mut app = Ft8rsApp::new(Preferences::load(None), Default::default());
    app.preferences.selected_device = Some("id:ft8rs-missing-test-input".into());
    app.preferences.select_profile(DecodeProfile::Hybrid);
    let (checks, _reply) = pending(Check::for_preferences(&app.preferences, true).unwrap());
    app.resource_checks = checks;
    app.start_monitor();
    assert!(app.resource_checks.checking());
    assert!(!app.start_after_check);
    assert!(app.monitor.submitted_state.is_some());
}

#[test]
fn rapid_profile_selection_keeps_only_the_latest_requested_checks() {
    let mut app = Ft8rsApp::new(Preferences::load(None), Default::default());
    app.settings_open = true;
    app.tab = super::super::SettingsTab::Decode;
    app.preferences.select_profile(DecodeProfile::Dx);
    let (checks, reply) = pending(Check::for_preferences(&app.preferences, true).unwrap());
    app.resource_checks = checks;
    app.menu_action("profile:hybrid");
    app.menu_action("mode:FT4");
    assert_eq!(
        app.resource_checks.queued,
        Some(Check::Hybrid {
            model: None,
            prefix: true
        })
    );
    reply.send(model(Status::Ready, "stale.onnx")).unwrap();
    app.poll_decoder_resources();
    assert!(app.preferences.resources.dx_model.is_none());
    assert!(app.preferences.resources.nn_status.is_none());
    assert_eq!(
        app.resource_checks.running.as_ref().map(|scan| &scan.check),
        Some(&Check::Hybrid {
            model: None,
            prefix: true
        })
    );
}

#[test]
fn manual_start_cannot_narrow_a_queued_settings_check() {
    let mut app = Ft8rsApp::new(Preferences::load(None), Default::default());
    app.settings_open = true;
    app.tab = super::super::SettingsTab::Decode;
    app.preferences.select_profile(DecodeProfile::Dx);
    app.preferences.hybrid_callsign_filter = true;
    let (checks, _reply) = pending(Check::for_preferences(&app.preferences, true).unwrap());
    app.resource_checks = checks;
    app.menu_action("profile:hybrid");
    let settings_check = Check::for_preferences(&app.preferences, true);
    assert_ne!(
        settings_check,
        Check::for_preferences(&app.preferences, false)
    );
    app.start_monitor();
    assert_eq!(app.resource_checks.queued, settings_check);
    assert!(app.start_after_check);
}
