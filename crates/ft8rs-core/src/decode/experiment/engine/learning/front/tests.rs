use super::*;

#[test]
fn b16_front_all_29_columns_on_fixed_power_cells() {
    let (t, b) = (8usize, 33usize);
    let mut p = vec![1_f32; FRAMES * BINS];
    let mut q = vec![0_f32; GRID * WIDTH];
    for start in START {
        for (k, tone) in COSTAS.iter().copied().enumerate() {
            p[(t + 4 * (start + k)) * BINS + LOW + b + 4 * tone] = 8.;
        }
    }
    for i in 7..15 {
        p[(t + 4 * i) * BINS + LOW + b] = 4.;
    }
    q[t * WIDTH + b] = 10.;
    for i in [t - 1, t + 1] {
        q[i * WIDTH + b] = 7.;
    }
    for j in [b - 1, b + 1] {
        q[t * WIDTH + j] = 8.;
    }
    let candidate = features::extract(&p, &q, t, b);
    let expected = [
        10. * (7_f32 / 400.).log10(),
        0.18,
        250.,
        21.,
        0.,
        10.,
        21.,
        7.,
        7.,
        7.,
        7.,
        8.,
        8.,
        8.,
        8.,
        4.,
        -0.18,
        -1250.,
        -4.,
        -6.,
        21.,
        0.,
        0.,
        0.,
        0.,
        0.,
        0.,
        0.,
        0.,
    ];
    for ((name, actual), target) in FEATURES.into_iter().zip(candidate.features).zip(expected) {
        assert!(
            (actual - target).abs() < 1e-5,
            "{name} actual={actual}, target={target}"
        );
    }
    assert_eq!(candidate.point.f, 250.);
    assert!((candidate.point.dt + 0.18).abs() < 1e-12);
    assert_eq!(candidate.point.score, 10.);
}

#[test]
fn b16_front_rejects_partial_and_invalid_frames() {
    assert!(search(&[0.]).is_err());
    let mut slot = vec![0_f32; SLOT];
    slot[0] = f32::NAN;
    assert!(search(&slot).is_err());
}

#[test]
fn b16_front_bilinear_energy_and_strict_ranks() {
    let mut p = vec![1_f32; FRAMES * BINS];
    let mut q = vec![0_f32; GRID * WIDTH];
    // Peak slope yields a +0.25 frame and -0.25 bin offset.
    let (t, b) = (10usize, 73usize);
    q[t * WIDTH + b] = 10.;
    q[(t + 1) * WIDTH + b] = 8.;
    q[(t - 1) * WIDTH + b] = 4.;
    q[t * WIDTH + b - 1] = 8.;
    q[t * WIDTH + b + 1] = 4.;
    for start in START {
        for (k, tone) in COSTAS.into_iter().enumerate() {
            let pos = (t + 4 * (start + k)) * BINS + LOW + b + 4 * tone;
            p[pos] = 17.;
        }
    }
    let c = features::extract(&p, &q, t, b);
    assert!((c.point.dt - (10.25 * 0.04 - 0.5)).abs() < 1e-10);
    assert!((c.point.f - 199.75 * 1.5625).abs() < 1e-10);
    assert_eq!(c.features[11], 10.);
    assert_eq!(&c.features[20..28], &[21., 0., 0., 0., 0., 0., 0., 0.]);
    let c = features::extract(&vec![0.; FRAMES * BINS], &q, GRID - 1, b);
    assert_eq!(c.features[3], 21.);
    assert_eq!(c.features[6], 0.);
    assert_eq!(c.features[15], 0.);
}
