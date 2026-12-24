//! Adapted from ft8rs 7271a73 decode/experiment/waveform.rs::fit_message.
//! Changes: reuse this slot's FFT and share the final scoring with reposition.
//! Unmodified helper: lib_wsjtx/ft8/gen_ft8wave.rs::gen_ft8wave
//! (WSJT-X d89fe30c, lib/ft8/gen_ft8wave.f90). See SOURCES.md.
//! Batch 18: optional equivalent frequency batches, based on batch 17's
//! verify/waveform.rs. The scalar path remains the validation control.
#[path = "grid.rs"]
pub(super) mod grid;
use super::super::super::{valid_tones, variance};
use super::{Band, FitTemplate, Instant, Row, WaveformFit, C};
use std::f64::consts::TAU;
pub(in super::super) fn fit_cached(
    inputs: &mut super::Inputs<'_>,
    row: &Row,
    deadline: Instant,
    fast: bool,
    check: bool,
) -> Option<WaveformFit> {
    let tones = row.tones?;
    if !valid_tones(&tones) || !row.f.is_finite() || !row.dt.is_finite() {
        return None;
    }
    inputs.with_band(tones, row.f, |re, im, band| {
        let mut best = (0.0, row.f, row.dt);
        // Preserve the three anchors, frequency-major tie order and deadline checks.
        let grids = [
            (40, 4, 0.025, 0.005),
            (3, 2, 0.005, 0.001),
            (5, 2, 0.0005, 0.00025),
        ];
        for (level, (nf, nt, df, dt)) in grids.into_iter().enumerate() {
            let (_, anchor_f, anchor_t) = best;
            let mut templates = Vec::with_capacity(9);
            let mut scores = [[0.; grid::LANES]; 9];
            for fi in -nf..=nf {
                if level == 0 && Instant::now() >= deadline {
                    return None;
                }
                if templates.is_empty() {
                    templates.extend((-nt..=nt).map(|ti| {
                        let t = anchor_t + ti as f64 * dt;
                        (t, FitTemplate::new(re, im, band.observed_end, t))
                    }));
                }
                let f = anchor_f + fi as f64 * df;
                // Fill across frequency but visit the actual cells in exactly
                // the old frequency-major order, including equal scores.
                let lane = (fi + nf) as usize % grid::LANES;
                for (j, (t, template)) in templates.iter().enumerate() {
                    let score = if fast {
                        if lane == 0 {
                            let frequencies = grid::frequencies(anchor_f, fi, nf, df);
                            scores[j] = grid::frame(template, band, frequencies);
                        }
                        let value = scores[j][lane];
                        if check {
                            assert_eq!(
                                value.to_bits(),
                                template.score(band, f).to_bits(),
                                "frame f={f} dt={t} level={level} lane={lane}"
                            );
                        }
                        value
                    } else {
                        template.score(band, f)
                    };
                    if score > best.0 {
                        best = (score, f, *t);
                    }
                }
            }
        }
        score_at(band, re, im, best)
    })
}

pub(super) fn score_at(
    band: &Band,
    re: &[f64],
    im: &[f64],
    best: (f64, f64, f64),
) -> Option<WaveformFit> {
    let n0 = variance(&band.spectra(best.1, best.2, 0.0)) / 32.0;
    let start = (best.2 + 0.5) * 200.0;
    let mut z = [C::new(0.0, 0.0); 3];
    let mut energy = [0.0; 3];
    let mut counts = [0usize; 3];
    let first = start.ceil().max(0.0) as usize;
    let last = (start + re.len() as f64 / 60.0)
        .floor()
        .min(band.observed_end as f64 - 1.0) as usize;
    let rotation = C::from_polar(1.0, TAU * (best.1 - band.center) / 200.0);
    let mut phase = C::from_polar(
        1.0,
        TAU * (best.1 - band.center) * (first as f64 - start) / 200.0,
    );
    for j in first..=last {
        let source = (j as f64 - start) * 60.0;
        let i = source.floor() as usize;
        if i + 1 >= re.len() {
            break;
        }
        let symbol = i / 1920;
        let data_index = match symbol {
            7..=35 => Some(symbol - 7),
            43..=71 => Some(symbol - 43 + 29),
            _ => None,
        };
        if let Some(data) = data_index {
            let group = (data / 20).min(2);
            let x = source - i as f64;
            let v = C::new(
                re[i] * (1.0 - x) + re[i + 1] * x,
                im[i] * (1.0 - x) + im[i + 1] * x,
            ) * phase;
            z[group] += band.samples[j] * v.conj();
            energy[group] += v.norm_sqr();
            counts[group] += 1;
        }
        phase *= rotation;
    }
    let total = z.iter().sum::<C>();
    let data_score = total.norm_sqr() / energy.iter().sum::<f64>().max(1e-15) / n0;
    let direction = total / total.norm().max(1e-15);
    let minimum_block = (0..3)
        .map(|g| {
            let projection = (z[g] * direction.conj()).re;
            if counts[g] < 128 || projection <= 0.0 {
                return 0.0;
            }
            projection.powi(2) / energy[g].max(1e-15) / n0
        })
        .fold(f64::INFINITY, f64::min);
    Some(WaveformFit {
        f: best.1,
        dt: best.2,
        score: best.0 / n0,
        data_score,
        minimum_block,
    })
}
