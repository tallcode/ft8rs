//! Source: ft8rs 7271a73 decode/experiment/neural/reference/noise.rs via B13 detail.
//! Absolute bin noise for raw, unscaled FFTs. The global PSD normalization
//! divides out of signal / noise, so only the fitted local PSD is needed.
use rustfft::{num_complex::Complex64 as C, FftPlanner};
use std::f64::consts::TAU;
pub(super) struct Noise {
    curve: [f64; 5],
    lo: usize,
    hi: usize,
    mid: f64,
    scale: f64,
}
impl Noise {
    pub fn new(audio: &[f64], low: f64, high: f64) -> Self {
        const N: usize = 3840;
        let audio = &audio[..audio.len().min(41 * 3456)];
        let fft = FftPlanner::new().plan_fft_forward(N);
        let mut bins = vec![C::default(); N];
        let mut avg = [0.; N / 2 + 1];
        let window: Vec<f64> = (0..N)
            .map(|i| {
                [0.3635819, -0.4891775, 0.1365995, -0.0106411]
                    .iter()
                    .enumerate()
                    .map(|(k, c)| c * (TAU * (i * k) as f64 / N as f64).cos())
                    .sum()
            })
            .collect();
        let mut energy = 0.;
        for base in (0..audio.len()).step_by(1920) {
            bins.fill(C::default());
            for ((b, &a), &w) in bins.iter_mut().zip(&audio[base..]).zip(&window) {
                b.re = a * w;
                energy += w * w;
            }
            fft.process(&mut bins);
            for (a, z) in avg.iter_mut().zip(&bins) {
                *a += z.norm_sqr();
            }
        }
        let lo = ((low / 3.125).round() as usize).clamp(1, N / 2);
        let hi = ((high / 3.125).round() as usize).clamp(lo, N / 2);
        let mid = (hi - lo).div_ceil(2).max(1) as f64;
        let mut system = [[0.; 6]; 5];
        let width = ((hi + 1 - lo) / 10).max(1);
        for g in 0..10 {
            let from = lo + width * g;
            if from + width > hi + 1 {
                break;
            }
            let mut region = avg[from..from + width].to_vec();
            region.sort_by(f64::total_cmp);
            let threshold = region[((width + 5) / 10).max(1) - 1];
            for (i, &power) in avg.iter().enumerate().skip(from).take(width) {
                if power > threshold {
                    continue;
                }
                let x = (i as f64 - mid) / mid;
                let mut row = [1.; 6];
                for j in 1..5 {
                    row[j] = row[j - 1] * x;
                }
                row[5] = 10. * power.max(1e-30).log10();
                for r in 0..5 {
                    for c in 0..6 {
                        system[r][c] += row[r] * row[c];
                    }
                }
            }
        }
        for k in 0..5 {
            let best = (k..5)
                .max_by(|&i, &j| system[i][k].abs().total_cmp(&system[j][k].abs()))
                .unwrap();
            system.swap(best, k);
            let pivot = system[k][k];
            if pivot.abs() < 1e-12 {
                system[k] = [0.; 6];
                continue;
            }
            for v in &mut system[k] {
                *v /= pivot
            }
            let pivot_row = system[k];
            for (i, row) in system.iter_mut().enumerate() {
                if i != k {
                    let factor = row[k];
                    for (v, &pivot) in row[k..].iter_mut().zip(&pivot_row[k..]) {
                        *v -= factor * pivot;
                    }
                }
            }
        }
        Self {
            lo,
            hi,
            mid,
            curve: system.map(|x| x[5]),
            scale: 3200. * 180000. / energy.max(1.),
        }
    }
    pub fn bin(&self, f: f64) -> f64 {
        let x = ((f / 3.125).round().clamp(self.lo as f64, self.hi as f64) - self.mid) / self.mid;
        let db = self.curve.iter().rev().fold(0., |r, c| r * x + c);
        self.scale * 10f64.powf((db + 0.65) / 10.)
    }
}
