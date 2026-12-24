use super::*;

use envelope::likelihood;
use evidence::{held, upper};

#[test]
fn viterbi_limit_keeps_eligible_public_masks() {
    let h = public_hints(true, true);
    assert_eq!(h.len(), 3);
    let mut rng = 0x5eed_0021_u64;
    let mut rand = || {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        (rng >> 32) as f64 / 4294967296.
    };
    // Exercise arbitrary words compatible with each mask and partially masked symbols.
    let mut passed = 0;
    for hint in &h {
        for step in 0..42 {
            let mut bits = [0u8; 174];
            for (i, bit) in bits.iter_mut().enumerate() {
                *bit = if hint.mask[i] != 0 {
                    hint.bits[i]
                } else {
                    u8::from(rand() > 0.5)
                };
            }
            let tones = std::array::from_fn(|k| {
                if let Some(i) = data_index(k) {
                    GRAY[(4 * bits[i] + 2 * bits[i + 1] + bits[i + 2]) as usize] as i32
                } else {
                    pilot_tone(k) as i32
                }
            });
            let mats = (0..78)
                .map(|k| {
                    std::array::from_fn(|j| {
                        std::array::from_fn(|q| {
                            let correct = tones[k] as usize == j && tones[k + 1] as usize == q;
                            (rand() * 4. - 2. + if correct { step as f64 / 5. } else { 0. }).exp()
                        })
                    })
                })
                .collect();
            let model = Model::Fixed(mats);
            let free = likelihood(&model);
            let exact = model.exact(&tones);
            let edge = exact - 91. * LN_2;
            assert!(upper(&model, edge, Some(hint), false));
            assert!(upper(&model, edge, None, false));
            if held(&model, &tones, hint, free) {
                passed += 1;
                assert!(upper(&model, free, Some(hint), true));
            }
        }
    }
    assert!(passed >= 30);
}
#[test]
fn uniform_observations_cannot_reach_evidence_floor() {
    let m = Model::Fixed(vec![[[1.; 8]; 8]; 78]);
    let free = likelihood(&m);
    assert!(!upper(&m, free, None, false));
    for omit in [false, true] {
        assert!(!upper(&m, free, Some(&public_hints(true, true)[1]), omit));
    }
}
#[test]
fn leaving_a_mask_sums_all_hidden_tones() {
    let hint = polar::cq_hint();
    let msg = crate::decode::packjt77::pack77("CQ K1ABC AA00");
    let tones = crate::decode::genft8::get_ft8_tones_from_77bits(&msg);
    let masked = |k| data_index(k).is_some_and(|j| hint.mask[j..j + 3] != [0; 3]);
    let m = Model::Fixed(
        (1..79)
            .map(|k| {
                let scale = if data_index(k).is_none() {
                    1.
                } else if !masked(k) {
                    4.2
                } else if masked(k + 1) {
                    20.
                } else {
                    1.
                };
                std::array::from_fn(|_| {
                    std::array::from_fn(|q| if q == tones[k] as usize { scale } else { 1. })
                })
            })
            .collect(),
    );
    let free = likelihood(&m);
    assert!((m.exact(&tones) - free) / LN_2 >= 91.);
    assert!(held(&m, &tones, &hint, free));
    assert!(upper(&m, free, Some(&hint), false));
    assert!(upper(&m, free, Some(&hint), true));
}

#[test]
fn format_masks_respect_permissions_and_never_fix_a_station() {
    for reports in [false, true] {
        assert!(public_hints(false, reports).is_empty());
    }
    let cq_only = public_hints(true, false);
    assert_eq!(cq_only.len(), 1);
    assert_eq!(cq_only[0].name, "cq");
    let hints = public_hints(true, true);
    assert_eq!(hints.len(), 3);
    let masks = [
        vec![0..29, 74..77],
        vec![28..29, 57..58, 59..67, 74..77],
        vec![28..29, 57..59, 74..77],
    ];
    for (hint, ranges) in hints.iter().zip(masks) {
        let mut expected = [0; 174];
        for range in ranges {
            expected[range].fill(1);
        }
        assert_eq!(hint.mask, expected);
    }
    assert_eq!(hints[2].bits[58], 0);
}

#[test]
fn both_passes_share_the_slot_deadline_and_fec_ceiling() {
    let mut out = Session {
        deadline: Instant::now() + Duration::from_secs(60),
        range: 200.0..=3000.0,
        accepted: vec![],
        retry: vec![],
        projected: false,
        bank: None,
        diag: FieldDiagnostics::default(),
        emit: &mut |_| panic!("no message expected"),
    };
    let first = Pass {
        dual: false,
        hints: &[],
    };
    let second = Pass {
        dual: true,
        hints: &[],
    };
    assert!(!second.finished(&out));
    out.diag.fade_calls = MAX_DUAL_CALLS;
    out.diag.fade_dual_calls = MAX_DUAL_CALLS;
    assert!(second.finished(&out));
    assert!(!first.finished(&out));
    out.diag.fade_dual_calls = 0;
    out.diag.fade_calls = MAX_CALLS;
    assert!(first.finished(&out) && second.finished(&out));
    out.diag.fade_calls = 0;
    out.diag.blind_calls = BLIND_LIMIT;
    assert!(first.finished(&out) && second.finished(&out));
    out.diag.blind_calls = 0;
    out.deadline = Instant::now();
    assert!(first.finished(&out) && second.finished(&out));
}
