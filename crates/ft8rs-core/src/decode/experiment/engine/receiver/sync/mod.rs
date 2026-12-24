//! Blind multi-lag scan. Adapted from ft8rs 7271a73,
//! decode/experiment/receiver.rs::discover_spectrum (see SOURCES.md).
//! B1.1 extends positive lags. B1.2 retains local maxima alongside the
//! original best-lag ordering. No native synchronizer is imported.
use super::super::{median, COSTAS, MAX_CANDIDATES};
use super::{candidates::Peaks, Band, Candidate, C};
use rustfft::FftPlanner;
pub(super) fn scan(
    level: u8,
    aux: &mut Peaks,
    input: &[C],
    observed: usize,
    low: f64,
    high: f64,
) -> (Vec<Band>, Vec<Candidate>) {
    let (bands, hits, extra) = super::SCAN.run((level, input.to_vec(), observed, low, high));
    *aux = extra;
    (bands, hits)
}
pub(super) fn kernel(
    level: u8,
    aux: &mut Peaks,
    input: &[C],
    observed: usize,
    low: f64,
    high: f64,
) -> (Vec<Band>, Vec<Candidate>) {
    let mut bands = Vec::new();
    let mut candidates = Vec::new();
    let fft = FftPlanner::<f64>::new().plan_fft_forward(64);
    for bi in 0..28 {
        let band = Band::from_fft(input, 250.0 + 100.0 * bi as f64, observed);
        let mut powers = vec![[0.0; 64]; 372];
        for (step, row) in powers.iter_mut().enumerate() {
            let mut z = vec![C::new(0.0, 0.0); 64];
            for (n, value) in z.iter_mut().enumerate().take(32) {
                let j = step * 8 + n;
                if j < band.observed_end {
                    *value = band.samples[j];
                }
            }
            fft.process(&mut z);
            for q in 0..64 {
                row[q] = z[q].norm_sqr();
            }
        }
        {
            let levels: [f64; 64] =
                std::array::from_fn(|q| median(powers.iter().map(|r| r[q]).collect()));
            let floor = median(levels.to_vec()) * 0.6;
            for row in &mut powers {
                for q in 0..64 {
                    row[q] /= levels[q].max(floor).max(1e-15);
                }
            }
        }
        // Each candidate gets its best coarse time; no target frequency/message is supplied.
        for fq in -16isize..=16 {
            let f = band.center + fq as f64 * 3.125;
            if !(low.max(200.0)..=high.min(3000.0)).contains(&f) {
                continue;
            }
            let mut best = (0.0, 0.0);
            let mut profile = [0.0; 126];
            for lag in -50isize..=if level == 0 { 62 } else { 75 } {
                let mut good = 0.0;
                let mut off = 0.0;
                let mut count = 0;
                for base in [0isize, 36, 72] {
                    for k in 0..7 {
                        let step = lag + 4 * (base + k as isize);
                        if step < 0 || step >= powers.len() as isize {
                            continue;
                        }
                        let p = &powers[step as usize];
                        good += p[(fq + 2 * COSTAS[k] as isize).rem_euclid(64) as usize];
                        for q in 0..8 {
                            if q != COSTAS[k] {
                                off += p[(fq + 2 * q as isize).rem_euclid(64) as usize];
                            }
                        }
                        count += 1;
                    }
                }
                if count < 14 {
                    continue;
                }
                let score = 7.0 * good / off.max(1e-15);
                if level >= 2 {
                    profile[(lag + 50) as usize] = score;
                }
                if score > best.0 {
                    best = (score, lag as f64 * 0.04 - 0.5);
                }
            }
            if level >= 2 {
                aux.collect(bi, f, best, &profile);
            }
            if best.0 > 1.5 {
                candidates.push(Candidate {
                    f,
                    dt: best.1,
                    score: best.0,
                    band: bi,
                });
            }
        }
        bands.push(band);
    }
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    if level >= 2 {
        aux.original = candidates.clone();
    }
    let mut chosen: Vec<Candidate> = Vec::new();
    for c in candidates {
        if chosen
            .iter()
            .any(|x| (x.f - c.f).abs() < 4.0 && (x.dt - c.dt).abs() < 0.08)
        {
            continue;
        }
        chosen.push(c);
        if chosen.len() == MAX_CANDIDATES {
            break;
        }
    }
    (bands, chosen)
}
