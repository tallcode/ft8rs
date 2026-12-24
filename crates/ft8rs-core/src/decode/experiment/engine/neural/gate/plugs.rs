// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/mod.rs
//! Executable contract checks for the private Gate composition root.
use super::super::kit::{Clock, Stack};
use super::*;
fn seed(f: f32) -> Peak {
    Peak {
        f,
        origin: 0.,
        dt: 0.25,
        score: 18.,
    }
}
#[test]
fn b14_recipe_independently_resolves_each_optional_stage() {
    let base = recipe::Recipe::compile(Ports::default());
    assert_eq!(base.primary.0.len(), 6);
    assert_eq!(base.recovery.0.len(), 5);
    assert_eq!(base.tail.len(), 3);
    assert_eq!(base.target.len(), 3);
    let stack: Stack = serde_json::from_value(serde_json::json!({"disabled":OPTIONAL})).unwrap();
    let reduced = recipe::Recipe::compile(Ports::bind(stack, stack.gate, Clock::default()));
    assert_eq!(reduced.primary.0.len(), 1);
    assert_eq!(reduced.recovery.0.len(), 1);
    assert!(reduced.single.is_none() && reduced.alternate.is_none() && reduced.sic.is_none());
    assert!(reduced.weak.is_none() && reduced.realign.is_none() && reduced.deep.is_none());
    assert!(
        reduced.repeat.is_none()
            && reduced.targeted_repeat.is_none()
            && reduced.targeted_sic.is_none()
    );
    assert!(!reduced.history && !reduced.cq && reduced.coherent.is_none());
    assert!(reduced.tail.is_empty() && reduced.target.is_empty());
    assert!(base.repeat.is_some() && base.targeted_repeat.is_some() && base.sic.is_some());
}
#[test]
fn b14_recovery_uses_shared_bp_on_a_read_only_candidate() {
    let mut ports = Ports::default();
    ports.bp = |_, _| {
        Some(
            crate::decode::encode174_91::encode174_91(&crate::decode::packjt77::pack77(
                "CQ K1ABC FN20",
            ))
            .try_into()
            .unwrap(),
        )
    };
    ports.osd = |_, _| panic!("valid BP must stop the chain");
    let word = (ports.bp)(&[0.; 174], None).unwrap();
    let y = word.map(|x| if x == 1 { 8.0_f32 } else { -8. });
    let r = recipe::Recipe::compile(ports);
    let view = ReadOnly {
        memory: &Memory::default(),
        config: &StreamDecodeConfig::default(),
        time: &SlotTimestamp::parse("230208_140300").unwrap(),
    };
    let (m, t, method, seedable) = r
        .recovery
        .decode(&r.ports, seed(840.), &y, 1., &view, "supplement")
        .unwrap();
    assert_eq!(m, "CQ K1ABC FN20");
    assert_eq!(t, crate::decode::genft8::get_ft8_tones_from_codeword(&word));
    assert_eq!(method, "recover_direct_BP");
    assert!(!seedable);
}
#[test]
fn b14_gate_replaces_alignment_in_both_ordered_executors() {
    let blank = Search::new(&[0.; 100]);
    let input: Vec<_> = (0..31).map(|i| seed(600. + i as f32)).collect();
    for parallel in [true, false] {
        let mut front = acquisition::Front::bind(parallel);
        front.align = |_, p| {
            [
                p,
                Peak {
                    dt: p.dt + 0.125,
                    ..p
                },
            ]
        };
        let out = (front.pairs)(&front, &blank, &input);
        assert_eq!(out.len(), input.len());
        for ([a, b], p) in out.into_iter().zip(&input) {
            assert_eq!(a.f, p.f);
            assert_eq!(b.dt, p.dt + 0.125);
        }
    }
}
#[test]
fn noise_and_invalid_soft_values_do_not_decode() {
    for value in [0., f32::NAN] {
        assert!(soft::decide(&[value; 174], true).is_none());
    }
}

#[test]
fn full_audio_band_edges_have_finite_features() {
    let search = Search::new(&[0.; 100]);
    for f in [0., 5000.] {
        let mut features = Vec::new();
        search.extract(
            signal::Peak {
                origin: 0.,
                f,
                dt: -0.9,
                score: 0.,
            },
            &mut features,
            true,
        );
        assert_eq!(features.len(), FEATURES);
        assert!(features.iter().all(|v| v.is_finite()));
    }
}

// B15. Exercise the actual recipe boundary: no live callsign database,
// recorded predictions or past annotations are consulted by these probes.
fn b15_bits() -> [u8; 174] {
    decode::encode174_91::encode174_91(&decode::packjt77::pack77("CQ K1ABC FN20"))
        .try_into()
        .unwrap()
}

#[test]
fn b15_gate_exports_verified_words_and_exact_f32_coordinates() {
    let word = b15_bits();
    let llr = word.map(|b| if b == 1 { 9.0_f32 } else { -9. });
    assert_eq!(bridge::decode(&llr), Some(word));
    assert!(bridge::decode(&[0.; 174]).is_none());
    assert!(bridge::decode(&[f32::NAN; 174]).is_none());
    let p = Peak {
        f: 801.3125,
        dt: -0.0,
        origin: 800.,
        score: 1.01,
    };
    let q = bridge::peak(bridge::point(p));
    assert_eq!(
        [p.f, p.dt, p.origin, p.score].map(f32::to_bits),
        [q.f, q.dt, q.origin, q.score].map(f32::to_bits)
    );
}

#[test]
fn b15_gate_configured_order_and_fec_contain_no_implicit_gate_retry() {
    let stack: Stack = serde_json::from_value(serde_json::json!({
        "lanes": "gate",
        "gate":{"flow":{
            "search":["jtdx","gate"], "align":"reference", "down":"plus", "soft":"own",
            "fec":"bp", "cancel":"reference","passes":2, "limit":15,
            "post":["revisit","refine","freeze","repeat","focus"]
        }}
    }))
    .unwrap();
    stack.validate(true, false).unwrap();
    let r = recipe::Recipe::compile(Ports::bind(stack, stack.gate, Clock::default()));
    assert_eq!(
        r.tail.iter().map(|s| s.name).collect::<Vec<_>>(),
        ["gate.revisit", "gate.refine"]
    );
    assert_eq!(r.ports.flow.passes, 2);
    assert!(r.coherent.is_none() && r.deep.is_none());
    assert_eq!(r.primary.0.len(), 1);
    assert_eq!(r.recovery.0.len(), 1);
    let memory = Memory::default();
    let utc = SlotTimestamp::parse("230208_140300").unwrap();
    let config = StreamDecodeConfig::default();
    let context = ReadOnly {
        memory: &memory,
        time: &utc,
        config: &config,
    };
    let llr = b15_bits().map(|b| if b == 1 { 8.0_f32 } else { -8. });
    let (_, _, method, direct) = r
        .primary
        .decode(
            &r.ports,
            seed(810.),
            &llr,
            fec::errors(&llr),
            &context,
            "wide",
        )
        .unwrap();
    assert_eq!(method, "BP");
    assert!(direct);
    assert!(r
        .recovery
        .decode(
            &r.ports,
            seed(810.),
            &[0.; 174],
            87.,
            &context,
            "supplement"
        )
        .is_none());
}

#[test]
fn b15_gate_iq_preserves_grid_and_does_not_apply_candidate_dt() {
    use crate::flow::{Input, Point};
    let mut pcm = vec![0.0_f32; 180_000];
    pcm[2048] = 1.;
    let input = Input {
        pcm: &pcm,
        lo: 200.,
        hi: 3000.,
        deadline: Instant::now() + std::time::Duration::from_secs(3),
    };
    let p = Point::new(800.03125, 0.25, 5.);
    let rows = bridge::iq(
        input,
        &[
            p,
            Point {
                origin: 780.,
                dt: -0.4,
                ..p
            },
            Point { f: 0., ..p },
        ],
    );
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].len(), 3200);
    assert_eq!(rows[0], rows[1]);
    assert!(rows[2].is_empty());
    let expected = Search::new(&pcm).downsample(800.);
    for (v, z) in rows[0].iter().zip(expected.iter()) {
        assert_eq!(v.re, z.re as f64 / 192000.);
        assert_eq!(v.im, z.im as f64 / 192000.);
    }
}

#[test]
fn b15_gate_raw_v5_reuse_needs_gate_iq_as_well_as_gate_mapper() {
    use crate::flow::Kernel;
    let mut p = Ports::default().for_gate();
    assert!(exchange::local(&p));
    p.flow.spec.down = Some(Kernel::Jtdx);
    assert!(!exchange::local(&p));
    p.flow.spec.down = Some(Kernel::Gate);
    assert!(exchange::local(&p));
    p.flow.soft = Kernel::Own;
    assert!(!exchange::local(&p));
}
