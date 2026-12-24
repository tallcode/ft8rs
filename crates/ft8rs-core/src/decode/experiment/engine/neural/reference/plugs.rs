//! B14 component contracts. NN operators are replaced before any trial.
//! No test consumes the prior reports, labels or recorded decoder output.
use super::super::kit::{Clock, Stack};
use super::*;
use crate::decode::{encode174_91::encode174_91, packjt77::pack77};
use std::time::Duration;

fn selected(disabled: &[&str]) -> Ports {
    let stack: Stack = serde_json::from_value(serde_json::json!({"disabled":disabled})).unwrap();
    Ports::bind(stack, stack.reference, Clock::default())
}
fn word() -> Word {
    encode174_91(&pack77("CQ K1ABC FN20")).try_into().unwrap()
}

#[test]
fn b14_reference_deep_can_be_replaced_without_changing_siblings() {
    fn make(disabled: &[&str]) -> Recipe {
        let mut ports = selected(disabled);
        ports.bp = |_, _| None;
        ports.osd = |_, order| (order == 3).then(|| (word(), 0.));
        Recipe::bind(ports)
    }
    let y = word().map(|b| if b == 1 { 5. } else { -5. });
    assert_eq!(
        make(&[]).decode.direct(&y, 2., false, true),
        Some((word(), "OSD3"))
    );
    assert!(make(&["reference.deep"])
        .decode
        .direct(&y, 2., false, true)
        .is_none());
    assert!(make(&[]).decode.direct(&y, 2., false, false).is_none());
}

#[test]
fn b14_reference_post_slots_resolve_once_and_in_order() {
    let plan = Recipe::bind(selected(&[
        "reference.refine",
        "reference.repeat",
        "reference.sic",
        "reference.history",
        "reference.rescan",
        "reference.retry",
    ]));
    assert_eq!(
        plan.post.iter().map(|x| x.name).collect::<Vec<_>>(),
        ["reference.cochannel", "reference.chase"]
    );
    assert!(
        plan.cancel.is_none()
            && plan.history.is_none()
            && plan.rescan.is_none()
            && plan.retry.is_none()
    );
    let none = Recipe::bind(selected(OPTIONAL));
    assert!(none.post.is_empty());
}

fn peak(f: f64) -> Peak {
    Peak {
        f,
        dt: 0.,
        score: 1.,
        origin: f,
    }
}
fn test_hit(f: f64, method: &'static str) -> Hit {
    Hit {
        site: crate::lineage::Site::reference("primary", method, 0, 0),
        p: peak(f),
        bits: word(),
        row: StreamDecodedMessage {
            msg: "CQ K1ABC FN20".into(),
            itone: [0; 79],
            freq: f,
            dt: 0.,
            snr: -12.,
            sync: 1.,
        },
        method,
        pass: 0,
        sent: false,
    }
}
#[test]
fn b14_reference_history_age_and_parity() {
    let t = SlotTimestamp::parse("230208_140300").unwrap();
    let mut memo = vec![];
    let storage = history::Memory::default();
    for delay in [15, 30, 60, 90, 180, 210, 30] {
        let p = peak(1000. + delay as f64);
        (storage.commit)(
            &mut memo,
            History {
                time: t.add_seconds(-delay),
                hits: vec![test_hit(p.f, "BP")],
                failed: vec![Weak {
                    p,
                    sic_calls: 0,
                    key: ((0, 0, false), 0),
                    soft: vec![],
                    ee: 30.,
                }],
            },
        );
    }
    assert_eq!(memo.len(), 6);
    let (prior, previous) = (storage.read)(&memo, &t);
    assert_eq!(
        prior.iter().map(|h| h.p.f).collect::<Vec<_>>(),
        [1030., 1060., 1090., 1180.]
    );
    assert_eq!(previous.len(), 2);
}

// B15. Use the same serialized program and compiled receiver path as a replay.
fn flow(spec: serde_json::Value) -> Ports {
    let stack: Stack =
        serde_json::from_value(serde_json::json!({"reference":{"flow":spec}})).unwrap();
    stack.validate(true, false).unwrap();
    Ports::bind(stack, stack.reference, Clock::default())
}

#[test]
fn b15_reference_foreign_fec_has_no_hidden_native_fallback() {
    let mut ports = flow(serde_json::json!({
        "search":["reference"],"align":"reference","soft":"reference","fec":"bp",
        "passes":1,"cancel":"reference","post":["publish"]
    }));
    ports.bp = |_, _| panic!("unexpected native BP");
    ports.osd = |_, _| panic!("unexpected native OSD");
    let plan = Recipe::bind(ports);
    let soft = word().map(|v| if v == 1 { 10. } else { -10. });
    assert_eq!(bridge::decode(&soft), Some(word()));
    assert_eq!(
        plan.decode.direct(&soft, fec::errors(&soft), true, false),
        Some((word(), "BP"))
    );
    assert_eq!(plan.decode.direct(&[], f64::INFINITY, false, false), None);
}

#[test]
fn b15_reference_iq_roundtrip_preserves_center_delay_and_missing_rows() {
    // A DSP fixture, not a synthesized FT8 transmission. Off-grid frequency
    // and timing force both correction paths to run after the mixer.
    let mut pcm = vec![0f32; 180_000];
    for (i, s) in pcm.iter_mut().skip(800).step_by(617).enumerate() {
        *s = (i % 13) as f32 / 16. - 0.5;
    }
    let input = crate::flow::Input {
        pcm: &pcm,
        lo: 200.,
        hi: 3000.,
        deadline: Instant::now() + Duration::from_secs(20),
    };
    let mut a = peak(1250.217);
    a.origin = (a.f * 16.).round_ties_even() / 16.;
    a.dt = -0.173;
    let peaks = [a, peak(1900.), peak(2200.)];
    let native = bridge::features(input, &peaks);
    let mut rows = bridge::iq(input, &peaks);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row.len() == 3200));
    rows[1].clear();
    let mapped = bridge::from_iq(input, &peaks, rows);
    assert_eq!(mapped.len(), 3);
    assert!(mapped[1].is_empty());
    for i in [0, 2] {
        assert_eq!(mapped[i].len(), FEATURES);
        assert!(mapped[i].iter().any(|v| v.abs() > 0.1));
        assert!(mapped[i]
            .iter()
            .zip(&native[i])
            .all(|(a, b)| (a - b).abs() <= 1e-4 * (1. + b.abs())));
    }
}
