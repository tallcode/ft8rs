use super::*;

// Scalar definition used before the Bessel optimization. Keep its independent
// bit partitioning and summation as an exact floating-point regression oracle.
fn reference_partition_llrs(scores: &[f64], bits: usize) -> Vec<f64> {
    (0..bits)
        .map(|bit| {
            let mut one = Vec::new();
            let mut zero = Vec::new();
            for (pattern, &score) in scores.iter().enumerate() {
                if (pattern >> (bits - 1 - bit)) & 1 == 1 {
                    one.push(score);
                } else {
                    zero.push(score);
                }
            }
            lse(&one) - lse(&zero)
        })
        .collect()
}

#[test]
fn bessel_prefix_scores_preserve_scalar_accumulation() {
    let values = [-1e16, -3.0, -0.0, 0.0, 1e-12, 1.0, 3.0, 1e16];
    let symbols: [[C; 8]; 4] = std::array::from_fn(|symbol| {
        std::array::from_fn(|tone| C::new(values[(tone + symbol) % 8], values[7 - tone]))
    });
    let mut prefixes = [C::new(0.0, 0.0); 512];
    for width in 1..=4 {
        let mut scores = vec![0.0; 8usize.pow(width as u32)];
        bessel_scores(&symbols[..width], 0.625, 3.0, &mut prefixes, &mut scores);
        for (pattern, score) in scores.into_iter().enumerate() {
            let mut sum = C::new(0.0, 0.0);
            for (symbol, row) in symbols[..width].iter().enumerate() {
                let tone = GRAY[(pattern >> (3 * (width - 1 - symbol))) & 7];
                sum += row[tone] * 1.0;
            }
            let expected = log_i0(2.0 * 0.625 * sum.norm() / 3.0);
            assert_eq!(
                score.to_bits(),
                expected.to_bits(),
                "width={width} pattern={pattern}"
            );
        }
    }
}

#[test]
fn bessel_marginals_preserve_every_llr_bit() {
    let mut state = 0x1234_5678_9abc_def0u64;
    let mut exps = Vec::new();
    // The runner-up at 010 shares its maximum across both 0 and 1 partitions.
    let scores = [-11.0, -1.0, 9.0, 0.0, 2.0, 10.0, 3.0, 4.0];
    let mut actual = [0.0; 3];
    partition_llrs(&scores, 3, &mut exps, &mut actual);
    assert_eq!(
        actual.map(f64::to_bits).as_slice(),
        reference_partition_llrs(&scores, 3)
            .into_iter()
            .map(f64::to_bits)
            .collect::<Vec<_>>()
    );
    // Includes the one-symbol final block, ties, cancellation near zero,
    // exp underflow, widely separated maxima and realistic log-I0 scores.
    for block in 1..=4 {
        let bits = 3 * block;
        for case in 0..64 {
            let mut scores: Vec<f64> = (0..1 << bits)
                .map(|pattern| {
                    state ^= state >> 12;
                    state ^= state << 25;
                    state ^= state >> 27;
                    let u = (state.wrapping_mul(2685821657736338717) >> 11) as f64
                        / (1u64 << 53) as f64;
                    match case % 8 {
                        0 => 0.0,
                        1 => (pattern % 13) as f64,
                        2 => (u - 0.5) * 2e5,
                        3 => 1.0 + (pattern % 8) as f64 * f64::EPSILON,
                        4 => {
                            if pattern % 2 == 0 {
                                -0.0
                            } else {
                                0.0
                            }
                        }
                        5 => log_i0(200.0 * u.sqrt()),
                        6 => (u - 0.5) * 24.0,
                        _ => {
                            if pattern == case {
                                1e4
                            } else {
                                u
                            }
                        }
                    }
                })
                .collect();
            for pass in 0..2 {
                let expected = reference_partition_llrs(&scores, bits);
                let mut actual = vec![0.0; bits];
                partition_llrs(&scores, bits, &mut exps, &mut actual);
                for (bit, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
                    assert_eq!(
                        actual.to_bits(),
                        expected.to_bits(),
                        "block={block} case={case} pass={pass} bit={bit}"
                    );
                }
                scores.reverse();
            }
        }
    }
}

#[test]
fn bessel_marginals_preserve_nonfinite_behavior() {
    let cases = [
        [f64::NEG_INFINITY; 8],
        [f64::INFINITY; 8],
        [f64::NAN; 8],
        [
            0.0,
            1.0,
            f64::NAN,
            2.0,
            -1.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            3.0,
        ],
    ];
    for scores in cases {
        let expected = reference_partition_llrs(&scores, 3);
        let mut actual = vec![0.0; 3];
        partition_llrs(&scores, 3, &mut Vec::new(), &mut actual);
        for (actual, expected) in actual.iter().zip(&expected) {
            assert_eq!(actual.to_bits(), expected.to_bits());
        }
    }
}

#[test]
fn amplitude_metrics_preserve_scalar_llrs() {
    for observed_end in [3000, 2213] {
        let band = Band {
            samples: (0..3000)
                .map(|i| C::new((i * 13 % 31) as f64 - 15.0, (i * 7 % 29) as f64 - 14.0))
                .collect(),
            center: 1000.0,
            observed_end,
        };
        let spectrum = band.spectra(1000.0, 0.0, 0.0);
        let stats = MetricStats::new(&spectrum);
        for block in [1, 3] {
            let actual = metrics(&spectrum, &stats, block, "amp");
            let mut expected = Vec::new();
            for base in [7, 43] {
                for k in (0..29).step_by(block) {
                    let width = block.min(29 - k);
                    let scores: Vec<_> = (0..(1 << (3 * width)))
                        .map(|pattern| {
                            let mut sum = C::new(0.0, 0.0);
                            for n in 0..width {
                                let tone = GRAY[(pattern >> (3 * (width - 1 - n))) & 7];
                                sum += spectrum[base + k + n][tone] * 1.0;
                            }
                            sum.norm()
                        })
                        .collect();
                    for bit in (0..3 * width).rev() {
                        let mut maxima = [f64::NEG_INFINITY; 2];
                        for (pattern, &score) in scores.iter().enumerate() {
                            let partition = (pattern >> bit) & 1;
                            maxima[partition] = maxima[partition].max(score);
                        }
                        expected.push(maxima[1] - maxima[0]);
                    }
                }
            }
            let mean = expected.iter().sum::<f64>() / 174.0;
            let sd = (expected.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / 174.0)
                .sqrt()
                .max(1e-12);
            assert_eq!(actual.len(), expected.len());
            for (bit, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
                assert_eq!(
                    actual.to_bits(),
                    (expected / sd * 2.83).to_bits(),
                    "observed={observed_end} block={block} bit={bit}"
                );
            }
        }
    }
}

#[test]
fn robust_metrics_preserve_scalar_llrs() {
    for observed_end in [79usize * 32, 66 * 32 + 13] {
        let observed =
            std::array::from_fn(|symbol| observed_end.saturating_sub(symbol * 32).min(32));
        let values = std::array::from_fn(|symbol| {
            std::array::from_fn(|tone| {
                let re = ((symbol * 13 + tone * 7) % 31) as f64 - 15.0;
                let im = ((symbol * 5 + tone * 11) % 29) as f64 - 14.0;
                C::new(re, im) * observed[symbol] as f64 / 32.0
            })
        });
        let spectrum = Spectrum { values, observed };
        let stats = MetricStats::new(&spectrum);
        let varq = tone_variance(&spectrum, stats.var);
        let amp = (stats.robust_power - stats.var).max(0.1 * stats.var).sqrt();
        let actual = metrics(&spectrum, &stats, 3, "robust");
        let mut expected = Vec::new();
        for base in [7, 43] {
            for k in (0..29).step_by(3) {
                let width = 3.min(29 - k);
                let scores: Vec<_> = (0..(1 << (3 * width)))
                    .map(|pattern| {
                        let mut z = C::new(0.0, 0.0);
                        let mut invsum = 0.0;
                        for n in 0..width {
                            let tone = GRAY[(pattern >> (3 * (width - 1 - n))) & 7];
                            let weight = 1.0 / varq[tone];
                            let symbol = base + k + n;
                            z += spectrum[symbol][tone] * weight;
                            invsum += weight * spectrum.observed[symbol] as f64 / 32.0;
                        }
                        log_i0(2.0 * amp * z.norm()) - amp * amp * invsum
                    })
                    .collect();
                expected.extend(reference_partition_llrs(&scores, 3 * width));
            }
        }
        assert_eq!(actual.len(), expected.len());
        for (bit, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            assert_eq!(
                actual.to_bits(),
                expected.to_bits(),
                "observed={observed_end} bit={bit}"
            );
        }
    }
}

#[test]
fn partial_input_is_not_observed_zero_padding() {
    let band = Band::new(&vec![0.0; 144000], 1000.0);
    let spectra = band.spectra(1000.0, 0.0, 0.0);
    assert_eq!(spectra.observed[0], 32);
    assert_eq!(spectra.observed[78], 0);
    let full = Band::new(&vec![0.0; 180000], 1000.0);
    assert_eq!(full.spectra(1000.0, 0.0, 0.0).observed[78], 32);
}
#[test]
fn expired_budget_silence_and_invalid_input_never_emit() {
    for samples in [vec![0.0; 180000], vec![f32::NAN; 180000], vec![0.0; 100]] {
        let mut rows = 0;
        let result = run(
            ExperimentInput {
                samples: &samples,
                baseline: &[],
                low: 200.0,
                high: 3000.0,
                deadline: Instant::now() + Duration::from_secs(1),
            },
            &mut |_| rows += 1,
        );
        assert_eq!(rows, 0);
        assert_eq!(result.fec_calls, 0);
    }
    let result = run(
        ExperimentInput {
            samples: &vec![1.0; 180000],
            baseline: &[],
            low: 200.0,
            high: 3000.0,
            deadline: Instant::now(),
        },
        &mut |_| panic!("expired budget"),
    );
    assert!(result.budget_exhausted);
}
#[test]
fn hybrid_cw_experiment_adds_truth_without_replacing_baseline() {
    use crate::decode::hybrid::HybridStreamDecodeSession;
    use crate::{SlotTimestamp, StreamDecodeConfig};
    let bits = crate::decode::packjt77::pack77("CQ K1ABC FN42");
    let tones = crate::decode::genft8::get_ft8_tones_from_77bits(&bits);
    let (re, im) = crate::decode::gen_ft8wave::gen_ft8wave(&tones, 1000.37);
    let mut state = 2026106991u64;
    let mut uniform = || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        ((state.wrapping_mul(2685821657736338717) >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    };
    let mut audio = Vec::with_capacity(180000);
    for _ in 0..90000 {
        let r = (-2.0 * uniform().ln()).sqrt();
        let p = TAU * uniform();
        audio.push(r * p.cos());
        audio.push(r * p.sin());
    }
    let amplitude = (2.0 * 2500.0 / 6000.0 * 10f64.powf(-2.0)).sqrt();
    let start = ((0.143 + 0.5) * FS).round() as usize;
    for i in 0..re.len().min(audio.len() - start) {
        audio[start + i] += amplitude * (re[i] * 0.27f64.cos() - im[i] * 0.27f64.sin());
    }
    for (i, y) in audio.iter_mut().enumerate() {
        *y += 0.45 * (TAU * 1012.9 * i as f64 / FS + 0.4).cos();
    }
    let samples: Vec<f32> = audio.iter().map(|&x| x as f32).collect();
    let timestamp = SlotTimestamp::parse("261029_120000").unwrap();
    let mut results = Vec::new();
    for (enabled, staged, realtime, extra_samples) in [
        (false, false, false, 0),
        (true, false, false, 0),
        (true, true, false, 0),
        (true, true, true, 256),
    ] {
        let config = StreamDecodeConfig {
            cooperative_realtime: realtime,
            ..Default::default()
        };
        let mut session = if enabled {
            HybridStreamDecodeSession::waveform_fixture(config)
        } else {
            HybridStreamDecodeSession::new(config)
        };
        let mut callbacks = Vec::new();
        let mut input = samples.clone();
        input.extend(std::iter::repeat_n(0.0, extra_samples));
        let mut emit = |row: &crate::stream::session::StreamDecodedWithProvenance| {
            callbacks.push(row.clone());
            Ok(())
        };
        let rows = if staged {
            let mut state = session.start_slot();
            session
                .decode_slot_nzhsym41_tagged(&timestamp, &mut state, &input[..144_000], &mut emit)
                .unwrap();
            session.subtract_slot_nzhsym47(&mut state, &input[..165_888]);
            session
                .decode_slot_nzhsym50_tagged(&timestamp, state, &input, &mut emit)
                .unwrap()
        } else {
            session
                .decode_slot_streaming_tagged_at(&timestamp, &input, &mut emit)
                .unwrap()
        };
        assert_eq!(callbacks.len(), rows.len());
        if enabled {
            let recovered = callbacks.iter().find(|row| row.decode.msg == "CQ K1ABC FN42")
                .unwrap_or_else(|| panic!("missing CW callback: staged={staged} extra_samples={extra_samples} diagnostics={:?}", session.last_diagnostics().experiment));
            assert_eq!(
                recovered.provenance,
                crate::stream::session::StreamDecodeProvenance::Experiment
            );
            assert_eq!(session.last_diagnostics().experiment.accepted_rows, 1);
        }
        results.push(rows);
    }
    for row in &results[0] {
        assert!(results[1]
            .iter()
            .any(|other| crate::decode::cooperative::same_signal(row, other)));
    }
    // The integrated traditional search also recovers this known waveform.
    for rows in &results {
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].msg, "CQ K1ABC FN42");
        assert_eq!(rows[0].itone, results[1][0].itone);
    }
    assert!(results[1].iter().any(|r| r.msg == "CQ K1ABC FN42"));
    assert!(results[1].iter().all(|r| r.msg == "CQ K1ABC FN42"));
    for rows in &results[2..] {
        assert!(crate::decode::cooperative::same_signal(
            &rows[0],
            &results[1][0]
        ));
    }
}

fn waveform_row(message: &str, f: f64, dt: f64) -> (Row, Vec<f64>) {
    let bits = crate::decode::packjt77::pack77(message);
    let tones = crate::decode::genft8::get_ft8_tones_from_77bits(&bits);
    let (re, _) = crate::decode::gen_ft8wave::gen_ft8wave(&tones, f);
    let mut audio = vec![0.0; 180000];
    let start = ((dt + 0.5) * FS).round() as usize;
    audio[start..start + re.len()].copy_from_slice(&re);
    (
        Row {
            msg: message.into(),
            f,
            dt,
            method: "fixture".into(),
            tones: Some(tones),
        },
        audio,
    )
}

#[test]
fn hybrid_impulse_search_recovers_known_payload() {
    use crate::decode::hybrid::HybridStreamDecodeSession;
    use crate::stream::session::StreamDecodeProvenance;
    use crate::{SlotTimestamp, StreamDecodeConfig};

    let (target, wave) = waveform_row("CQ K1ABC FN42", 1000.37, 0.143);
    let amplitude = (2.0 * 2500.0 / 6000.0 * 10f64.powf(-2.1)).sqrt();
    let mut seed = 11u64;
    let mut noise = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 32) as f64 / (1u64 << 32) as f64 - 0.5) * 12.0_f64.sqrt()
    };
    let samples: Vec<f32> = wave
        .into_iter()
        .enumerate()
        .map(|(i, x)| {
            let offset = (i + 2040) % 14_400;
            let burst_noise = noise();
            let burst = if offset < 900 {
                10.0 * burst_noise * (std::f64::consts::PI * offset as f64 / 900.0).sin().powi(2)
            } else {
                0.0
            };
            (amplitude * x + noise() + burst) as f32
        })
        .collect();

    let timestamp = SlotTimestamp::parse("261109_120000").unwrap();
    for realtime in [false, true] {
        let mut session = HybridStreamDecodeSession::waveform_fixture(StreamDecodeConfig {
            cooperative_realtime: realtime,
            ..Default::default()
        });
        let mut callbacks = Vec::new();
        let mut emit = |row: &crate::stream::session::StreamDecodedWithProvenance| {
            callbacks.push(row.clone());
            Ok(())
        };
        if realtime {
            let mut live_samples = samples.clone();
            live_samples.extend([0.0; 256]);
            let mut state = session.start_slot();
            session
                .decode_slot_nzhsym41_tagged(&timestamp, &mut state, &samples[..144_000], &mut emit)
                .unwrap();
            session.subtract_slot_nzhsym47(&mut state, &samples[..165_888]);
            session
                .decode_slot_nzhsym50_tagged(&timestamp, state, &live_samples, &mut emit)
                .unwrap();
        } else {
            session
                .decode_slot_streaming_tagged_at(&timestamp, &samples, &mut emit)
                .unwrap();
        }
        let diagnostics = &session.last_diagnostics().experiment;
        assert_eq!(diagnostics.impulse_accepted_rows, 1, "{diagnostics:?}");
        assert_eq!(callbacks.len(), 1, "{callbacks:?}");
        let recovered = &callbacks[0];
        assert_eq!(recovered.provenance, StreamDecodeProvenance::Experiment);
        assert_eq!(recovered.decode.msg, target.msg);
        assert_eq!(Some(recovered.decode.itone), target.tones);
        assert!((recovered.decode.freq - target.f).abs() < 5.0);
        assert!((recovered.decode.dt - target.dt).abs() < 0.3);
    }
}

#[test]
fn data_gate_rejects_common_sync_without_a_payload() {
    let (row, mut audio) = waveform_row("CQ K1ABC FN42", 1000.37, 0.143);
    let start = ((row.dt + 0.5) * FS).round() as usize;
    for (j, x) in audio.iter_mut().enumerate() {
        let symbol = j.checked_sub(start).map(|i| i / 1920);
        if !symbol.is_some_and(|k| k < 7 || (36..43).contains(&k) || (72..79).contains(&k)) {
            *x = 0.0;
        }
        // Deterministic broadband noise prevents a zero-noise special case.
        let n = (j as u64)
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *x += ((n >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 0.02;
    }
    let fit = fit_message(&audio, &row, Instant::now() + Duration::from_secs(2)).unwrap();
    assert!(
        fit.score > MIN_SCORE,
        "sync-only fixture must challenge the full-frame gate"
    );
    assert!(
        !fit.data_supported(),
        "public sync is not evidence of a payload"
    );
}

#[test]
fn native_models_use_original_tones_and_keep_private_audio() {
    let (row, mut audio) = waveform_row("CQ K1ABC FN42", 1000.37, 0.143);
    let (_, weak) = waveform_row("CQ W9XYZ EN50", 975.74, 0.236);
    for (x, y) in audio.iter_mut().zip(&weak) {
        *x += 0.1 * y;
    }
    let original = audio.clone();
    let seed = StreamDecodedMessage {
        freq: row.f,
        dt: row.dt,
        snr: -5.0,
        sync: 2.0,
        // Display placeholders must not be re-encoded to make a waveform.
        msg: "<...> K1ABC FN42".into(),
        itone: row.tones.unwrap(),
    };
    let mut budget = Budget {
        deadline: Instant::now() + Duration::from_secs(3),
        low: 200.0,
        high: 3000.0,
        diagnostics: Default::default(),
    };
    let models = native_models(&audio, std::slice::from_ref(&seed), &mut budget);
    assert_eq!(models.len(), 1);
    assert_eq!(audio, original);
    let residual: Vec<f64> = audio
        .iter()
        .zip(&models[0].wave)
        .map(|(x, y)| x - y)
        .collect();
    let weak_power: f64 = weak.iter().map(|x| x * x).sum();
    let weak_gain: f64 = residual.iter().zip(&weak).map(|(x, y)| x * y).sum::<f64>() / weak_power;
    assert!(
        (0.08..0.12).contains(&weak_gain),
        "weak waveform lost: {weak_gain}"
    );
    let before: f64 = audio.iter().map(|x| x * x).sum();
    let after: f64 = residual.iter().map(|x| x * x).sum();
    assert!(after < before * 0.03, "strong waveform not removed");
    let mut invalid = seed;
    invalid.itone = [0; 79];
    assert!(native_models(&audio, &[invalid], &mut budget).is_empty());
}

fn preparation_seed() -> StreamDecodedMessage {
    let (row, _) = waveform_row("CQ K1ABC FN42", 1000.37, 0.143);
    StreamDecodedMessage {
        msg: row.msg,
        freq: row.f,
        dt: row.dt,
        snr: -5.,
        sync: 2.,
        itone: row.tones.unwrap(),
    }
}

#[test]
fn model_snapshot_requires_exact_ranked_inputs() {
    let seed = preparation_seed();
    let before = std::slice::from_ref(&seed);
    let equivalent = |after: &[StreamDecodedMessage]| same_seeds(before, after, 200., 3000.);
    assert!(equivalent(before));
    assert!(!equivalent(&[]));
    let mut changed = seed.clone();
    changed.dt = f64::from_bits(changed.dt.to_bits() + 1);
    assert!(!equivalent(&[changed]));
    let mut changed = seed.clone();
    changed.itone[10] ^= 1;
    assert!(!equivalent(&[changed]));
    let mut changed = seed.clone();
    changed.msg.push(' ');
    assert!(!equivalent(&[changed]));
    let mut sorted: Vec<_> = (0..9)
        .map(|i| StreamDecodedMessage {
            freq: 500. + i as f64 * 20.,
            snr: 10. - i as f64,
            ..seed.clone()
        })
        .collect();
    let selected = sorted[..8].to_vec();
    sorted.reverse();
    assert!(same_seeds(&selected, &sorted, 200., 3000.));
    sorted[0].snr = 15.;
    assert!(!same_seeds(&selected, &sorted, 200., 3000.));
}

#[test]
fn residual_guard_includes_fit_and_duplicate_tolerances() {
    let row = preparation_seed();
    for sign in [-1., 1.] {
        let bounds = ResidualWindows(vec![(row.freq + sign * 9.661, row.dt - sign * 0.431)]);
        assert!(bounds.overlaps(&row));
        assert!(!ResidualWindows(vec![(row.freq + sign * 10.01, row.dt)]).overlaps(&row));
        assert!(!ResidualWindows(vec![(row.freq, row.dt + sign * 0.451)]).overlaps(&row));
    }
}

#[test]
fn preparation_rechecks_late_seeds_without_repeating_fec() {
    let seed = preparation_seed();
    let (_, wave) = waveform_row(&seed.msg, seed.freq, seed.dt);
    let samples: Vec<_> = wave.into_iter().map(|y| y as f32).collect();
    let baseline = std::slice::from_ref(&seed);
    let deadline = Instant::now() + Duration::from_secs(30);
    let input = ExperimentInput {
        samples: &samples,
        baseline,
        low: 900.,
        high: 1100.,
        deadline,
    };
    let mut expected = vec![];
    let oracle = run(input, &mut |row| expected.push(format!("{row:?}")));
    assert!(oracle.fec_calls > 0);
    for ready in [true, false] {
        let snapshot = if ready { baseline.to_vec() } else { Vec::new() };
        let prepared = prepare(&samples, snapshot, 900., 1100., deadline).unwrap();
        let mut actual = vec![];
        let mut exposed = false;
        let d = prepared.finish(baseline, |_| exposed = true, &mut |row| {
            actual.push(format!("{row:?}"))
        });
        assert_eq!(actual, expected);
        assert_eq!(exposed, ready && oracle.residual_searches == 1);
        assert_eq!(d.fec_calls, oracle.fec_calls);
        assert_eq!(d.native_seed_models, oracle.native_seed_models);
        assert_eq!(d.rejected_rows, oracle.rejected_rows);
        assert_eq!(d.accepted_scores, oracle.accepted_scores);
        assert_eq!(d.accepted_data_scores, oracle.accepted_data_scores);
        assert_eq!(d.accepted_methods, oracle.accepted_methods);
    }
}
