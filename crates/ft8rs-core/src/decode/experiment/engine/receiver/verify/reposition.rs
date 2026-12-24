//! Local B1.3 registration. The original exp thresholds remain in WaveformFit.
//! Unmodified template generator: lib_wsjtx/ft8/gen_ft8wave.rs::gen_ft8wave
//! (WSJT-X d89fe30c, lib/ft8/gen_ft8wave.f90). See SOURCES.md.
//! Batch 18: keep batch 17's scalar registration for grid-by-grid checks.
use super::waveform::grid;
use super::{waveform::score_at, Band, FitTemplate, Instant, Row, WaveformFit, C};
use std::f64::consts::TAU;
// A second, bounded registration for the same waveform. The reference,
// samples and the final test are unchanged. Only the location estimator
// differs: reward phase agreement across the three data sections.
fn registration(template: &FitTemplate, band: &Band, f: f64) -> f64 {
    let rotation = C::from_polar(1., TAU * (f - band.center) / 200.);
    let mut phase = C::from_polar(
        1.,
        TAU * (f - band.center) * (template.first as f64 - template.start) / 200.,
    );
    let mut blocks = [C::new(0., 0.); 4];
    let mut start = 0;
    // These half-open intervals partition the reference, including all
    // Costas positions (index 3) and data blocks of 20,20,18 symbols.
    for (end, group) in [(7, 3), (27, 0), (36, 1), (43, 3), (54, 1), (72, 2), (79, 3)] {
        let limit = ((template.start + end as f64 * 32.).ceil() as usize)
            .saturating_sub(template.first)
            .min(template.values.len());
        let mut z = C::new(0., 0.);
        for (&sample, &reference) in band.samples[template.first + start..template.first + limit]
            .iter()
            .zip(&template.values[start..limit])
        {
            z += sample * (reference * phase).conj();
            phase *= rotation;
        }
        blocks[group] += z;
        start = limit;
    }
    let data = blocks[0] + blocks[1] + blocks[2];
    let direction = data / data.norm().max(1e-15);
    let coherence = blocks[..3]
        .iter()
        .map(|z| (*z * direction.conj()).re.max(0.))
        .product::<f64>();
    // Smooth objective, no thresholds and no testing the gate on the grid.
    (data + blocks[3]).norm_sqr() * coherence
}

pub(super) fn reposition(
    inputs: &mut super::Inputs<'_>,
    row: &Row,
    deadline: Instant,
    fast: bool,
    check: bool,
) -> Option<WaveformFit> {
    let tones = row.tones?;
    inputs.with_band(tones, row.f, |re, im, band| {
        let mut best = (0., row.f, row.dt);
        for (nf, nt, df, dt) in [
            (40, 5, 0.025, 0.010),
            (3, 3, 0.005, 0.002),
            (5, 4, 0.0005, 0.00025),
        ] {
            let (_, f0, t0) = best;
            for ti in -nt..=nt {
                if Instant::now() >= deadline {
                    return None;
                }
                let t = t0 + ti as f64 * dt;
                let template = FitTemplate::new(re, im, band.observed_end, t);
                let mut scores = [0.; grid::LANES];
                for fi in -nf..=nf {
                    let f = f0 + fi as f64 * df;
                    let score = if fast {
                        let lane = (fi + nf) as usize % grid::LANES;
                        if lane == 0 {
                            let frequencies = grid::frequencies(f0, fi, nf, df);
                            scores = grid::register(&template, band, frequencies);
                        }
                        let value = scores[lane];
                        if check {
                            assert_eq!(
                                value.to_bits(),
                                registration(&template, band, f).to_bits(),
                                "registration f={f} dt={t} lane={lane}"
                            );
                        }
                        value
                    } else {
                        registration(&template, band, f)
                    };
                    if score > best.0 {
                        best = (score, f, t)
                    }
                }
            }
        }
        if best.0 <= 0.0 || !best.0.is_finite() {
            return None;
        }
        let frame = FitTemplate::new(re, im, band.observed_end, best.2).score(band, best.1);
        // Only this single estimate goes through exactly the original scoring.
        score_at(band, re, im, (frame, best.1, best.2))
    })
}
