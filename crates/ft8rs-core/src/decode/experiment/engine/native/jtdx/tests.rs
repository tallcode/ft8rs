//! Isolated component contracts. No recordings or complete receivers needed.
use super::*;

fn first_window(owner: &mut Owner) -> passes::Window {
    let schedule = ft8_decode::decode_passes(&owner._config, owner._state.avexdt);
    let bands = jtdx_decode_bands(&owner._config);
    owner.ensure_ft8b_workspaces(bands.len());
    passes::Window {
        config: owner._config.clone(),
        section: bands[0],
        total: schedule.len(),
        pass: schedule[0],
    }
}

fn fixture() -> ft8b::Ft8bDecodeResult {
    ft8b::Ft8bDecodeResult {
        msg37: "CQ K1ABC FN42".into(),
        msg37_2: String::new(),
        l_free_text: false,
        l_special: false,
        l_hashmsg: false,
        snr: -17.0,
        freq: 1200.0,
        dt: 0.25,
        iaptype: 0,
        i3: 1,
        n3: 0,
        itone: [0; 79],
        source: DecodeSource::Regular,
    }
}

#[test]
fn b24_jtdx_view_and_hint_lifetime() {
    let lane = Lane::jtdx(false);
    let mut owner = build(StreamDecodeConfig::default(), &lane);
    let window = first_window(&mut owner);
    let hit = fixture();
    owner._state.even[2] = ft8_mod1::OddEvenMessage {
        freq: hit.freq,
        dt: hit.dt,
        lstate: true,
        msg: hit.msg37,
    };
    owner._state.dd8.fill(7.0);
    let input = [0.25, -1.0];
    let mut frame = Frame {
        program: lane,
        owner: &mut owner,
        interval: IntervalKind::Even,
        decoded: vec![],
        emit: &mut |_| Ok(()),
    };
    frame.prepare(&input);
    assert_eq!(&frame.owner._state.dd8[..3], &[8192.0, -32768.0, 0.0]);
    assert_eq!(frame.owner._state.dd8.last(), Some(&0.0));
    let peak = sync8::SyncCandidate {
        freq: hit.freq,
        dt: hit.dt,
        ..Default::default()
    };
    let hint = frame.context(&window, peak);
    assert_eq!(hint.sd_index, Some(2));
    assert!(hint.sd_lcq);
    clear_sd_candidate(&mut frame.owner._state, frame.interval, hint.sd_index);
    assert_eq!(frame.context(&window, peak).sd_index, None);
}

#[test]
fn b24_jtdx_admission_streams_before_duplicate_commit() {
    for assisted in [false, true] {
        let lane = Lane::jtdx(false);
        let mut owner = build(StreamDecodeConfig::default(), &lane);
        let window = first_window(&mut owner);
        let mut hit = fixture();
        hit.iaptype = i32::from(assisted);
        let peak = sync8::SyncCandidate {
            freq: hit.freq,
            dt: hit.dt,
            ..Default::default()
        };
        let sent = std::cell::Cell::new(0);
        let mut callback = |row: &Row| {
            assert_eq!(
                row.provenance,
                if assisted {
                    StreamDecodeProvenance::A7Memory
                } else {
                    StreamDecodeProvenance::Regular
                }
            );
            sent.set(sent.get() + 1);
            if sent.get() == 1 {
                Err("cancel".into())
            } else {
                Ok(())
            }
        };
        let mut frame = Frame {
            program: lane,
            owner: &mut owner,
            interval: IntervalKind::Odd,
            decoded: vec![],
            emit: &mut callback,
        };
        let ctx = frame.context(&window, peak);
        assert!(frame.dispatch(&window, peak, ctx, hit.clone()).is_err());
        assert_eq!(frame.owner._state.ndecodes, 0);
        assert!(frame.owner.last_provenance.is_empty());
        frame.dispatch(&window, peak, ctx, hit.clone()).unwrap();
        assert_eq!(sent.get(), 2);
        frame.dispatch(&window, peak, ctx, hit).unwrap();
        assert_eq!(sent.get(), 2);
        assert_eq!(frame.decoded.len(), 1);
        assert_eq!(frame.owner.last_provenance.len(), 1);
        assert_eq!(frame.owner.regular_hash_calls.contains("K1ABC"), !assisted);
    }
}

#[test]
fn b24_jtdx_restart_replaces_memory_and_rejects_foreign_state() {
    let raw = Lane::jtdx(false);
    let agc = Lane::jtdx(true);
    let mut source = build(StreamDecodeConfig::default(), &raw);
    first_window(&mut source);
    source._state.odd[0].msg = fixture().msg37;
    source._state.odd[0].lstate = true;
    source._state.avexdt = f32::from_bits(0x3dbf_66ab);
    source.import_hash_calls(&["K1ABC".to_string()]);
    source.regular_hash_calls.insert("K1ABC".to_string());
    let saved = snapshot(&source, &raw);
    let mut target = build(StreamDecodeConfig::default(), &raw);
    target.regular_hash_calls.insert("W1AW".to_string());
    restore(&mut target, &raw, &saved).unwrap();
    assert_eq!(snapshot(&target, &raw), saved);
    let mut invalid = saved.clone();
    invalid["native"] = json!("{}");
    assert!(restore(&mut target, &raw, &invalid).is_err());
    assert_eq!(snapshot(&target, &raw), saved);
    let mut alternate = build(StreamDecodeConfig::default(), &agc);
    assert!(alternate._config.nagcc);
    assert!(restore(&mut alternate, &agc, &saved).is_err());
    assert!(alternate.regular_hash_calls.is_empty());
    assert!(snapshot(&source, &raw.recovery()).is_null());
    assert!(restore(&mut target, &raw.recovery(), &saved).is_err());
}

#[test]
fn b25_round_pending_preserves_workspace_and_rejects_foreign_state() {
    let mut bank = ft8b::Ft8bWorkspace::default();
    bank.remember_decoded_message("CQ K1ABC FN20", 1100.0, 0.23, "K1ABC", true);
    let pending = bank.b25_pending();
    let mut fresh = ft8b::Ft8bWorkspace::default();
    fresh.b25_resume_pending(&pending).unwrap();
    assert_eq!(fresh.b25_pending(), pending);
    let mut bad: Value = serde_json::from_str(&pending).unwrap();
    bad["freqsub"] = json!([]);
    assert!(fresh.b25_resume_pending(&bad.to_string()).is_err());
    assert_eq!(fresh.b25_pending(), pending);
}
