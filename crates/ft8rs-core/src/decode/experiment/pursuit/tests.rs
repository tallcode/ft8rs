use super::*;
use crate::decode::packjt77::pack77_strict;

fn row(text: &str) -> Value {
    let payload = pack77_strict(text).unwrap().try_into().unwrap();
    let tones: String = fast(&payload).iter().map(ToString::to_string).collect();
    let (sender, recipients, identity) = parties(text);
    json!({
        "kind": "formal", "text": text, "sender": sender, "recipients": recipients,
        "identity": identity, "method": "Regular", "freq": 1100., "dt": 0.2,
        "tones": tones, "metrics": {}
    })
}

#[test]
fn wire_sender_wins_over_formatting_and_recipient_roles() {
    let r = json!({"target": "ZL7AA", "my": "K1ABC", "grid": "AE16AA"});
    let mut fox = row("K1ABC RR73; W9XYZ <ZL7AA> +02");
    fox["identity"] = json!("direct");
    annotate(&r, &mut fox);
    assert_eq!(fox["recipients"], json!(["K1ABC", "W9XYZ"]));
    assert_eq!(fox["metrics"]["sender_hash_bits"], 10);
    assert_eq!(fox["identity"], "hash");
    assert!(!native(&fox, &tones(&fox).unwrap()));

    let mut swapped = row("ZL7AA K1ABC RR73");
    swapped["sender"] = json!("ZL7AA");
    annotate(&r, &mut swapped);
    assert_eq!(swapped["metrics"]["role_conflict"], true);
    assert!(swapped["metrics"]["grid_conflict"].is_null());

    let mut cq = row("CQ ZL7AA AE16");
    annotate(&r, &mut cq);
    assert_eq!(cq["metrics"]["sender_codeword"], true);
    assert!(cq["metrics"]["grid_conflict"].is_null());
    let mut conflict = row("CQ ZL7AA PM01");
    annotate(&r, &mut conflict);
    assert_eq!(conflict["metrics"]["grid_conflict"], true);
}

#[test]
fn history_only_tracks_direct_regular_rows_and_resets_on_retarget() {
    let r = json!({"target": "ZL7AA", "my": "K1ABC"});
    let mut history = History::default();
    for method in ["ContextRecovery", "Neural", "Unknown", "Experiment"] {
        let mut e = row("CQ ZL7AA AE16");
        e["method"] = json!(method);
        history.update(&r, &mut [e], &[], vec![]);
    }
    assert!(history.tracks.is_empty());
    assert!(history.grid.is_empty());

    history.update(&r, &mut [row("CQ ZL7AA AE16")], &[0.; 16], vec![]);
    assert_eq!(history.tracks.len(), 1);
    assert_eq!(history.grid, "AE16");
    let other = json!({"target": "VK9BB", "my": "K1ABC"});
    let fresh = Plan::prepare(&history, &other, &[]);
    assert!(fresh.tracks.is_empty() && fresh.grid.is_empty());
    assert!(fresh.foci.is_empty());
    history.update(&other, &mut [], &[], vec![]);
    assert!(history.tracks.is_empty() && history.grid.is_empty());
}

#[test]
fn registration_bounds_priority_points_and_closes_without_a_model() {
    let r = json!({"target":"ZL7AA"});
    let mut plan = Plan::prepare(&History::default(), &r, &[]);
    plan.search.peaks = (0..40)
        .map(|i| Peak {
            f: 1000. + f64::from(i),
            ..Default::default()
        })
        .collect();
    let (tap, rx) = plan.register();
    assert_eq!(tap.points.len(), 32);
    assert_eq!(tap.points[31], (1031., 0.));
    let (tx, rows) = mpsc::channel();
    let now = Instant::now();
    let out = plan.run(vec![0.; 180_000], rx, now, 0., tx, Some(now));
    assert!(out.shadows.is_empty());
    assert!(matches!(
        rows.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
    // A late producer of this slot cannot send to a future receiver.
    assert!(tap.tx.send(Input::Row(Value::Null)).is_err());
}

#[test]
fn invalid_calls_bands_and_short_audio_do_not_seed_candidates() {
    for target in [
        "",
        "CQ",
        "<...>",
        "A1/",
        "K1ABC RR73",
        "远征台",
        "A1BCDEFGHIJK",
    ] {
        let request = json!({"target": target, "rx": 1200., "my": "K1ABC"});
        let plan = Plan::prepare(&History::default(), &request, &[]);
        assert!(plan.masks.is_empty() && plan.foci.is_empty());
    }
    for request in [
        json!({"target": "ZL7AA", "nfa": 3000., "nfb": 100.}),
        json!({"target": "ZL7AA", "nfa": null}),
        json!({"target": "ZL7AA", "nfb": 9000.}),
    ] {
        assert!(Plan::prepare(&History::default(), &request, &[])
            .masks
            .is_empty());
    }

    let request = json!({"target": "ZL7AA", "my": "📡", "rx": 10., "grid": "📡"});
    assert!(Plan::prepare(&History::default(), &request, &[f32::NAN])
        .masks
        .is_empty());
    let plan = Plan::prepare(&History::default(), &request, &[]);
    assert!(!plan.masks.is_empty());
    assert!(!plan.has_operator() && plan.foci.is_empty() && plan.grid.is_empty());
    let (tap, rx) = plan.register();
    let (tx, rows) = mpsc::channel();
    let out = plan.run(vec![0.; 12], rx, Instant::now(), 0., tx, None);
    assert!(out.shadows.is_empty() && rows.try_recv().is_err());
    drop(tap);
}

#[test]
fn low_band_guard_bins_wrap_at_dc() {
    let iq = IQ::new(&[0.; 8]);
    for f in [0., 1., 64.9, 4999.] {
        let p = Peak {
            f,
            ..Default::default()
        };
        assert_eq!(iq.sample(&p), [[0.; 8]; 79]);
    }
}
