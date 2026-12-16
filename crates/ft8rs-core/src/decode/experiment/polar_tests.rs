use super::*;

#[allow(clippy::needless_range_loop)] // Indexed triangular solves preserve the algebra's order.
fn inverse_positive(matrix: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let n = matrix.len();
    let mut lower = vec![vec![0.0; n]; n];
    for i in 0..n {
        for j in 0..=i {
            let x = matrix[i][j] - (0..j).map(|k| lower[i][k] * lower[j][k]).sum::<f64>();
            lower[i][j] = if i == j { x.sqrt() } else { x / lower[j][j] };
            assert!(lower[i][j].is_finite());
        }
    }
    let mut inverse = vec![vec![0.0; n]; n];
    for column in 0..n {
        let mut y = vec![0.0; n];
        for i in 0..n {
            y[i] = (f64::from(i == column) - (0..i).map(|j| lower[i][j] * y[j]).sum::<f64>())
                / lower[i][i];
        }
        for i in (0..n).rev() {
            inverse[i][column] = (y[i]
                - (i + 1..n)
                    .map(|j| lower[j][i] * inverse[j][column])
                    .sum::<f64>())
                / lower[i][i];
        }
    }
    inverse
}

// Marginalize a zero-mean Gaussian channel rather than fitting arbitrary phase
// to each competing tone. C_q=D_q(I+rho R)D_q*. Equal determinants cancel.
fn gp_weights(width: f64, differential: f64, rho: f64) -> Vec<Vec<f64>> {
    let matrix: Vec<Vec<f64>> = (0..32)
        .map(|i| {
            (0..32)
                .map(|j| {
                    let lag = (i as f64 - j as f64) / 200.0;
                    let r = (-0.5 * std::f64::consts::PI.powi(2) * width.powi(2) * lag.powi(2))
                        .exp()
                        * (std::f64::consts::PI * differential * lag).cos();
                    f64::from(i == j) + rho * r
                })
                .collect()
        })
        .collect();
    let inverse = inverse_positive(&matrix);
    (0..32)
        .map(|i| (0..32).map(|j| f64::from(i == j) - inverse[i][j]).collect())
        .collect()
}

#[test]
fn polar_covariance_inverse_is_consistent() {
    let a = vec![
        vec![2.0, 0.3, 0.1],
        vec![0.3, 1.5, 0.2],
        vec![0.1, 0.2, 1.2],
    ];
    let inv = inverse_positive(&a);
    for (i, _) in a.iter().enumerate() {
        for (j, _) in inv.iter().enumerate() {
            let value: f64 = (0..3).map(|k| a[i][k] * inv[k][j]).sum();
            assert!((value - f64::from(i == j)).abs() < 1e-12);
        }
    }
    for width in [0.5, 2.0, 5.0, 10.0] {
        for diff in [0.0, 6.0] {
            let w = gp_weights(width, diff, 0.4);
            assert!(w.iter().flatten().all(|x| x.is_finite()));
            assert!((0..32).all(|i| w[i][i] > 0.0 && w[i][i] < 1.0));
        }
    }
}

#[test]
fn polar_prior_masks_are_bounded_and_context_is_optional() {
    assert!(polar::hints(polar::ApContext::default(), 1000.0).is_empty());
    let context = polar::ApContext {
        enabled: true,
        mycall: Some("K1JT"),
        hiscall: Some("BG5ATV"),
        tails: true,
        frequency: 1000.0,
        width: 50.0,
    };
    let hints = polar::hints(context, 1000.0);
    assert_eq!(
        hints
            .iter()
            .map(|h| h.mask.iter().filter(|&&x| x == 1).count())
            .collect::<Vec<_>>(),
        [32, 32, 61, 61, 77, 77, 77]
    );
    assert!(hints.iter().all(|h| h.mask[77..].iter().all(|&x| x == 0)));
    assert_eq!(polar::hints(context, 1200.0).len(), 1);
    assert_eq!(
        polar::hints(
            polar::ApContext {
                hiscall: Some("<...>"),
                ..context
            },
            1000.0
        )
        .len(),
        1
    );
}

#[test]
fn polar_skips_partial_invalid_or_exhausted_inputs() {
    let mut samples = vec![0.001f32; 180000];
    let run = |audio: &[f32], previous: &ExperimentDiagnostics| {
        polar::recover(
            ExperimentInput {
                samples: audio,
                baseline: &[],
                low: 200.0,
                high: 3000.0,
                deadline: Instant::now() + Duration::from_secs(1),
            },
            polar::ApContext::default(),
            previous,
            &mut |_| panic!("invalid input emitted"),
        )
    };
    assert!(run(&samples[..179999], &ExperimentDiagnostics::default()).is_none());
    assert!(run(
        &samples,
        &ExperimentDiagnostics {
            fec_calls: MAX_FEC,
            ..Default::default()
        }
    )
    .is_none());
    samples[100] = f32::NAN;
    assert!(run(&samples, &ExperimentDiagnostics::default()).is_none());
}
