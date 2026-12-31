use super::*;
use ft8rs::stream::session::StreamDecodeProvenance;
use DxStatus::{Formal, Trace, Weak};

fn log() -> DxLog {
    DxLog {
        target: "3B8FF".into(),
        operator: "K8VAR".into(),
        ..DxLog::default()
    }
}

fn signal(id: u32, status: DxStatus, freq: f64) -> DxSignal {
    DxSignal {
        id,
        status,
        freq,
        dt: 0.1,
        snr: (status == Formal).then_some(-18.0),
        text: if status == Trace {
            String::new()
        } else {
            "K8VAR 3B8FF -09".into()
        },
        provenance: StreamDecodeProvenance::Experiment,
        itone: [0; 79],
        hash_bits: None,
        identity_conflict: false,
    }
}

fn update(signal: Option<DxSignal>) -> DxUpdate {
    DxUpdate {
        target: "3B8FF".into(),
        mycall: "K8VAR".into(),
        tx_parity: Some(1),
        grid: Some("LG89".into()),
        signal,
    }
}

fn at(seconds: i64) -> SlotTimestamp {
    SlotTimestamp::parse("261231_235915")
        .unwrap()
        .add_seconds(seconds)
}

#[test]
fn history_follows_target_rounds_across_midnight() {
    let mut d = log();
    d.accept(&at(0), update(Some(signal(1, Formal, 444.0))), |_| None);
    d.accept(&at(15), update(None), |_| None);
    d.accept(&at(15), update(Some(signal(1, Trace, 444.0))), |_| None);
    assert_eq!(d.rows.len(), 1);
    assert_eq!(d.tracks[0].rounds, [None, None, Some(Formal)]);
    d.accept(&at(30), update(Some(signal(1, Weak, 448.0))), |_| None);
    d.accept(&at(30), update(None), |_| None);
    d.accept(&at(45), update(None), |_| None);
    d.accept(&at(60), update(None), |_| None);
    assert_eq!(d.rows.len(), 2);
    assert_eq!(d.tracks.len(), 1);
    assert_eq!(d.tracks[0].freq, 448.0);
    assert_eq!(d.tracks[0].rounds, [Some(Formal), Some(Weak), None]);
    assert_eq!(d.last_decode, Some(d.rows[0].slot));
    assert_eq!(d.grid.as_deref(), Some("LG89"));
    d.accept(&at(120), update(None), |_| None);
    assert!(d.tracks.is_empty());
    assert_eq!(d.rows.len(), 2);
}

#[test]
fn untracked_positions_are_silent_and_traces_cannot_renew_a_track() {
    let mut d = log();
    d.accept(&at(0), update(Some(signal(1, Trace, 500.0))), |_| None);
    assert!(d.rows.is_empty());
    d.accept(&at(0), update(Some(signal(2, Formal, 444.0))), |_| None);
    for id in 1..=100 {
        d.accept(
            &at(30),
            update(Some(signal(id, Trace, 500.0 + id as f64))),
            |_| None,
        );
    }
    let mut late = signal(101, Trace, 444.0);
    late.dt = 1.2;
    d.accept(&at(30), update(Some(late)), |_| None);
    assert_eq!(d.rows.len(), 1);
    for t in [30, 60, 90] {
        d.accept(&at(t), update(Some(signal(103, Trace, 445.0))), |_| None);
        d.accept(&at(t), update(Some(signal(104, Trace, 443.0))), |_| None);
        d.accept(&at(t), update(None), |_| None);
    }
    assert!(d.tracks.is_empty());
    assert_eq!(d.rows.len(), 3);
}

#[test]
fn multi_stream_updates_replace_in_place_and_strongest_status_wins() {
    let mut d = log();
    d.accept(&at(0), update(Some(signal(1, Formal, 444.0))), |_| None);
    d.accept(&at(0), update(Some(signal(2, Formal, 384.0))), |_| None);
    d.accept(&at(30), update(Some(signal(1, Trace, 384.0))), |ms| {
        assert_eq!(ms, at(30).unix_seconds_utc().unwrap() as u64 * 1000);
        Some("20m")
    });
    d.accept(&at(30), update(Some(signal(4, Weak, 444.1))), |_| None);
    d.accept(&at(30), update(Some(signal(1, Weak, 385.0))), |_| None);
    let mut final_row = signal(1, Formal, 384.5);
    final_row.provenance = StreamDecodeProvenance::Neural;
    d.accept(&at(30), update(Some(final_row)), |_| None);
    d.accept(&at(30), update(Some(signal(1, Weak, 384.0))), |_| None);
    assert_eq!(d.rows.len(), 4);
    assert_eq!(d.rows[2].status, Formal);
    assert_eq!(d.rows[2].slot_band, Some("20m"));
    assert_eq!(d.rows[3].slot_band, Some("20m"));
    assert_eq!(d.rows[2].source, "NN");
    assert_eq!(d.rows[3].source, "exp");
    assert_eq!(d.tracks.len(), 2);
    assert_eq!(d.tracks[0].rounds, [None, Some(Formal), Some(Formal)]);
    assert_eq!(d.tracks[1].rounds, [None, Some(Formal), Some(Weak)]);
    // A different id at the same position can supersede a trace.
    d.accept(&at(60), update(Some(signal(2, Trace, 445.0))), |_| None);
    d.accept(&at(60), update(Some(signal(3, Formal, 444.0))), |_| None);
    assert_eq!(d.rows.len(), 5);
    assert_eq!(d.rows[4].status, Formal);
    d.clear();
    assert!(d.rows.is_empty());
    assert_eq!(d.tracks.len(), 2);
}

#[test]
fn ignore_previous_monitors_targets_operators_and_older_slots() {
    let mut d = log();
    d.minimum_slot = at(30).unix_seconds_utc().unwrap() / 15;
    let valid = update(Some(signal(1, Formal, 444.0)));
    let mut wrong = valid.clone();
    wrong.target = "ZL7AA".into();
    d.accept(&at(30), wrong, |_| None);
    let mut old = valid.clone();
    old.mycall = "K1ABC".into();
    d.accept(&at(30), old, |_| None);
    d.accept(&at(0), valid.clone(), |_| None);
    assert!(d.rows.is_empty());
    assert!(d.grid.is_none());
    d.accept(&at(60), valid.clone(), |_| None);
    d.accept(&at(30), valid, |_| None);
    assert_eq!(d.rows.len(), 1);
    assert_eq!(d.rows[0].slot, at(60).unix_seconds_utc().unwrap() / 15);
}

#[test]
fn weak_candidate_on_the_intervening_slot_does_not_shift_the_target_clock() {
    let mut d = log();
    d.accept(&at(0), update(Some(signal(1, Formal, 444.0))), |_| None);
    d.accept(&at(15), update(Some(signal(2, Weak, 447.0))), |_| None);
    d.accept(&at(15), update(None), |_| None);
    assert_eq!(d.rows.len(), 2);
    assert_eq!(d.tracks[0].rounds, [None, None, Some(Formal)]);
    d.accept(&at(30), update(None), |_| None);
    assert_eq!(d.tracks[0].rounds, [None, Some(Formal), None]);
}

#[test]
fn three_round_display_keeps_absences_and_drops_only_the_expired_frequency() {
    let mut d = log();
    for (seconds, frequencies) in [
        (0, vec![(444, Formal), (684, Formal)]),
        (
            30,
            vec![(444, Formal), (504, Formal), (564, Formal), (624, Formal)],
        ),
        (60, vec![(384, Weak), (444, Formal), (564, Weak)]),
        (
            90,
            vec![(444, Formal), (384, Weak), (504, Formal), (564, Trace)],
        ),
    ] {
        for (id, (freq, kind)) in frequencies.into_iter().enumerate() {
            d.accept(
                &at(seconds),
                update(Some(signal(id as u32, kind, freq as f64))),
                |_| None,
            );
        }
        d.accept(&at(seconds), update(None), |_| None);
    }
    let actual: Vec<_> = d.tracks.iter().map(|t| (t.freq as u32, t.rounds)).collect();
    let (f, w, t) = (Some(Formal), Some(Weak), Some(Trace));
    assert_eq!(
        actual,
        [
            (384, [None, w, w]),
            (444, [f, f, f]),
            (504, [f, None, f]),
            (564, [f, w, t]),
            (624, [f, None, None]),
        ]
    );
}

#[test]
fn weak_first_contact_does_not_age_twice_per_target_round() {
    let mut d = log();
    d.accept(&at(0), update(Some(signal(1, Weak, 444.0))), |_| None);
    d.accept(&at(15), update(Some(signal(1, Weak, 650.0))), |_| None);
    d.accept(&at(15), update(None), |_| None);
    assert_eq!(d.rows.len(), 2);
    assert_eq!(d.tracks.len(), 1);
    assert_eq!(d.tracks[0].rounds, [None, None, Some(Weak)]);
    d.accept(&at(30), update(None), |_| None);
    assert_eq!(d.tracks[0].rounds, [None, Some(Weak), None]);
}

#[test]
fn identical_direct_calls_alert_again_in_each_new_slot_even_across_midnight() {
    let mut log = log();
    let call = update(Some(signal(1, Formal, 444.)));
    for seconds in [0, 15, 30, 60, 90] {
        let timestamp = at(seconds);
        assert!(log.accept(&timestamp, call.clone(), |_| None));
        assert!(!log.accept(&timestamp, call.clone(), |_| None));
        assert!(!log.accept(&timestamp, update(None), |_| None));
    }
}

#[test]
fn only_an_unambiguous_target_to_operator_call_sounds_once_per_slot() {
    let mut log = log();
    let mut observe = |seconds, s| log.accept(&at(seconds), update(Some(s)), |_| None);
    let formal = signal(1, Formal, 444.);
    for text in [
        "CQ 3B8FF LG89",
        "3B8FF K8VAR RR73",
        "W9XYZ 3B8FF -09",
        "K8VAR/P 3B8FF -09",
        "K8VAR <3B8FF> RR73",
        "K8VAR RR73; W9XYZ <3B8FF> +02",
    ] {
        let mut s = formal.clone();
        s.text = text.into();
        assert!(!observe(0, s));
    }
    let mut conflict = formal.clone();
    conflict.identity_conflict = true;
    assert!(!observe(0, conflict));
    let mut hashed = formal.clone();
    hashed.hash_bits = Some(10);
    assert!(!observe(0, hashed));
    assert!(!observe(0, signal(2, Trace, 444.)));
    assert!(!observe(0, signal(2, Weak, 444.)));
    assert!(observe(0, signal(2, Formal, 444.)));
    assert!(!observe(0, signal(3, Formal, 504.)));
    assert!(observe(30, formal.clone()));
    assert!(!observe(0, formal.clone()));
    assert!(!alert::direct_call(&formal, "3B8FF", ""));
    assert!(!alert::direct_call(&formal, "3B8FF", "3B8FF"));
    let mut mismatch = update(Some(formal));
    mismatch.target = "K1ABC".into();
    assert!(!log.accept(&at(60), mismatch, |_| None));
}
