//! Independent wide-time Costas acquisition and v5 symbol spectra.
use rayon::prelude::*;
use rustfft::{num_complex::Complex64 as C, Fft, FftPlanner};
use std::{
    f64::consts::{PI, TAU},
    sync::Arc,
    time::Instant,
};
const FRAME: usize = 180_000;
const SYMBOL: usize = 1920;
const FFT: usize = 192_000;
const BASE: usize = 3200;
const GRID: f64 = 3.125;
const SYNC: [usize; 7] = [3, 1, 4, 0, 6, 5, 2];
const BLOCKS: [usize; 3] = [0, 36, 72];
pub(super) const FEATURES: usize = 79 * 48;

#[derive(Clone, Copy)]
pub(super) struct Peak {
    pub origin: f64,
    pub f: f64,
    pub dt: f64,
    pub score: f64,
}

pub(super) struct Search {
    baseband: super::super::shared::Band<C>,
    noise: super::noise::Noise,
    norm: f64,
    spectrum: Vec<C>,
    forward: Arc<dyn Fft<f64>>,
    inverse: Arc<dyn Fft<f64>>,
    symbol: Arc<dyn Fft<f64>>,
    window: Vec<f64>,
}
fn ramp(x: &mut [C], angle: f64, index: i32) {
    let step = C::from_polar(1., angle);
    for (block, part) in x.chunks_mut(64).enumerate() {
        let mut z = C::from_polar(1., angle * (index + 64 * block as i32) as f64);
        for a in part {
            *a *= z;
            z *= step;
        }
    }
}
impl Search {
    pub fn new(audio: &[f64], low: f64, high: f64) -> Self {
        let mut plan = FftPlanner::new();
        let mut spectrum = vec![C::default(); FFT];
        for (z, &a) in spectrum.iter_mut().zip(audio.iter().take(FRAME)) {
            z.re = a;
        }
        plan.plan_fft_forward(FFT).process(&mut spectrum);
        let mut band: Vec<_> = spectrum[3200..48000].iter().map(C::norm_sqr).collect();
        let (l, r, _) = band.select_nth_unstable_by(22400, f64::total_cmp);
        let psd = (l.iter().fold(0f64, |z, x| z.max(*x)) + *r) / (2. * std::f64::consts::LN_2);
        let norm = 1. / (32000. * psd.max(1e-28)).sqrt();
        let window = (0..1000usize)
            .map(|i| {
                let k = i.min(999 - i).min(100);
                0.5 - 0.5 * (PI * k as f64 / 100.).cos()
            })
            .collect();
        Self {
            norm,
            noise: super::noise::Noise::new(audio, low, high),
            baseband: super::super::shared::Band::new(),
            spectrum,
            forward: plan.plan_fft_forward(BASE),
            inverse: plan.plan_fft_inverse(BASE),
            symbol: plan.plan_fft_forward(64),
            window,
        }
    }
    // At 200 Hz each 160 ms symbol spans 32 complex samples. Keep the
    // 1.5 tone guard on both sides, with a raised cosine across each edge.
    fn downsample(&self, f: f64) -> Arc<Vec<C>> {
        let center = (f * 16.).round_ties_even() as usize;
        self.baseband.get(center, || {
            let mut y = vec![C::default(); BASE];
            for (i, &w) in self.window.iter().enumerate() {
                if center + i >= 150 {
                    y[(i + BASE - 150) % BASE] = self.spectrum[center + i - 150] * w;
                }
            }
            self.inverse.process(&mut y);
            y
        })
    }
    pub(super) fn extract(&self, p: Peak) -> Features {
        let mut out: Vec<f32> = Vec::with_capacity(FEATURES);
        // Mix at the Costas search center. Moving the taper with delta-f would
        // expose a different slice of neighbouring signals to the NN.
        let center = if p.origin > 0. {
            p.origin
        } else {
            (p.f * 16.).round_ties_even() / 16.
        };
        let mut y = self.downsample(center).as_ref().clone();
        {
            let pos = (p.dt + 0.5) * 200.;
            let tau = pos - pos.round_ties_even();
            ramp(&mut y, -TAU * (p.f - center) / 200., 0);
            if tau.abs() > 1e-6 {
                self.forward.process(&mut y);
                let (a, b) = y.split_at_mut(BASE / 2);
                ramp(a, TAU * tau / BASE as f64, 0);
                ramp(b, TAU * tau / BASE as f64, -(BASE as i32) / 2);
                self.inverse.process(&mut y);
                for v in &mut y {
                    *v /= BASE as f64;
                }
            }
        }
        let first = ((p.dt + 0.5) * 200.).round_ties_even() as i32;
        let mut power = Vec::with_capacity(79 * 24);
        let mut powers = [[0.; 8]; 79];
        for k in 0..79 {
            let mut frame = [C::default(); 64];
            for (j, value) in frame[..32].iter_mut().enumerate() {
                *value = y
                    .get((first + k * 32 + j as i32) as usize)
                    .copied()
                    .unwrap_or_default();
            }
            self.symbol.process(&mut frame);
            for t in 0..8 {
                powers[k as usize][t] = frame[2 * t].norm_sqr() / 32.;
            }
            let bins = frame[60..].iter().chain(&frame[..20]);
            let re = bins.clone().map(|z| (z.re * self.norm) as f32);
            let im = bins.map(|z| (z.im * self.norm) as f32);
            power.extend(re.clone().zip(im.clone()).map(|(a, b)| a * a + b * b));
            out.extend(re);
            out.extend(im);
        }
        let mid = (power.len() - 1) / 2;
        let scale = power
            .select_nth_unstable_by(mid, f32::total_cmp)
            .1
            .max(1e-6)
            .sqrt();
        Features {
            input: out.into_iter().map(|x| x / scale).collect(),
            powers,
            noise: self.noise.bin(p.f),
        }
    }
}
pub struct Features {
    pub input: Vec<f32>,
    powers: [[f64; 8]; 79],
    noise: f64,
}
impl Features {
    pub fn snr(&self, tones: &[i32; 79]) -> f64 {
        let power = self
            .powers
            .iter()
            .zip(tones)
            .map(|(s, &t)| s[t as usize])
            .sum::<f64>()
            / 79.;
        10. * (power / self.noise.max(1e-20) - 1.).max(0.001).log10() - 26.32
    }
}
// Multiple timing tracks, normalized against off-tone power. Median energy
// keeps a single strong interferer out of the reference noise estimate.
pub(super) fn scan(audio: &[f64], low: f64, high: f64, shift: f64, deadline: Instant) -> Vec<Peak> {
    let first = (low / GRID).floor() as usize;
    let width = ((high / GRID).floor() as usize - first).max(1);
    let fft = FftPlanner::new().plan_fft_forward(2 * SYMBOL);
    let mut z = vec![C::default(); 2 * SYMBOL];
    let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
    let mut spec = Vec::new();
    for window in audio.windows(SYMBOL).step_by(480) {
        z[SYMBOL..].fill(C::default());
        for (v, &a) in z.iter_mut().zip(window) {
            *v = C::new(a, 0.)
        }
        fft.process_with_scratch(&mut z, &mut scratch);
        spec.push(
            z[first..first + width + 14]
                .iter()
                .map(|x| x.norm_sqr() as f32 as f64)
                .collect::<Vec<_>>(),
        );
    }
    let offset = (shift * 25.).round_ties_even() as i32;
    let med =
        super::super::shared::ranks64(&spec.iter().map(|x| &x[..]).collect::<Vec<_>>(), width);
    let mut ratios = vec![0.; width * 127];
    ratios
        .par_chunks_exact_mut(width)
        .enumerate()
        .for_each(|(index, row)| {
            let mut noise = vec![0.; width];
            let lag = index as i32 - 51 + offset;
            noise.fill(0.);
            for base in BLOCKS {
                for (k, &tone) in SYNC.iter().enumerate() {
                    let Some(bins) = spec.get((lag + 4 * (base + k) as i32) as usize) else {
                        continue;
                    };
                    let rank = &med[(lag + 4 * (base + k) as i32) as usize];
                    for (i, v) in row.iter_mut().enumerate() {
                        let x = bins[i + 2 * tone];
                        *v += x;
                        let [lo, hi] = rank[i];
                        noise[i] += if x <= lo { hi } else { lo };
                    }
                }
            }
            for (r, v) in row.iter_mut().zip(&noise) {
                *r /= v.max(1e-12)
            }
        });
    if Instant::now() >= deadline {
        return vec![];
    }
    let mut values = ratios[25 * width..].to_vec();
    let mid = values.len() / 2;
    let (lower, top, _) = values.select_nth_unstable_by(mid, f64::total_cmp);
    let scale = ((*top + lower.iter().copied().fold(0f64, f64::max)) * 0.885).max(1e-9);
    let mut peaks = vec![[(0usize, 0f64); 4]; width];
    for (i, p) in peaks.iter_mut().enumerate() {
        let best = |range: std::ops::Range<usize>, avoid: Option<usize>| {
            range
                .filter(|&k| avoid.is_none_or(|a| k.abs_diff(a) > 10))
                .map(|k| (k, ratios[k * width + i] / scale))
                .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
                .unwrap()
        };
        p[0] = best(25..127, None);
        p[1] = best(25..127, Some(p[0].0));
        p[2] = best(48..94, None);
        p[3] = best(0..25, None);
    }
    let mut out = vec![];
    let mut early = vec![];
    for (i, p) in peaks.iter().enumerate() {
        let mut picked = [false; 127];
        for (track, &(index, score)) in p.iter().enumerate() {
            if score < 1.30
                || (track == 3 && (score < 3. || score <= p[0].1))
                || (i > 0 && peaks[i - 1][track].1 > score)
                || (i + 1 < width && peaks[i + 1][track].1 > score)
                || picked[index]
            {
                continue;
            }
            picked[index] = true;
            let list = if track == 3 { &mut early } else { &mut out };
            list.push(Peak {
                origin: 0.,
                f: (first + i) as f64 * GRID,
                dt: (index as i32 - 63 + offset) as f64 / 25.,
                score,
            });
        }
    }
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.f.total_cmp(&a.f))
            .then(b.dt.total_cmp(&a.dt))
    });
    out.truncate(((900. * (high - low) / 3850.).round_ties_even() as usize).clamp(600, 1200));
    early.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.f.total_cmp(&a.f))
            .then(b.dt.total_cmp(&a.dt))
    });
    out.extend(early);
    out
}

fn parabola(a: f64, b: f64, c: f64) -> f64 {
    let [l, m, r] = [a, b, c].map(|v| v.max(1e-30).ln());
    let curve = 2. * m - l - r;
    if curve > 0. {
        ((r - l) / (2. * curve)).clamp(-0.5, 0.5)
    } else {
        0.
    }
}
impl Search {
    // The phase between symbols of a sync block carries information even
    // when the three blocks see entirely different fading coefficients.
    pub(super) fn align(&self, seed: Peak) -> [Peak; 2] {
        const NF: usize = 51;
        const NT: usize = 25;
        let y = self.downsample(seed.f);
        let start = ((seed.dt + 0.5) * 200.).round_ties_even() as i32 - 12;
        let mut grid = [[0f64; NT]; NF];
        for (i, row) in grid.iter_mut().enumerate() {
            let df = (i as f64 - 25.) * 0.1;
            let end = C::from_polar(1., -TAU * df * 0.16);
            for block in BLOCKS {
                let mut sum = [C::default(); NT];
                let mut phase = C::new(1., 0.);
                for (k, &tone) in SYNC.iter().enumerate() {
                    let w = C::from_polar(1., -TAU * (tone as f64 / 32. + df / 200.));
                    let j = start + ((block + k) * 32) as i32;
                    let sample = |idx: i32| y.get(idx as usize).copied().unwrap_or_default();
                    let mut v = C::default();
                    for t in (0..32).rev() {
                        v = v * w + sample(j + t);
                    }
                    for (t, s) in sum.iter_mut().enumerate() {
                        *s += v * phase;
                        let a = j + t as i32;
                        v = (v - sample(a) + end * sample(a + 32)) * w.conj();
                    }
                    phase *= end;
                }
                for (s, v) in row.iter_mut().zip(sum) {
                    *s += v.norm_sqr()
                }
            }
        }
        let mut best = [(0, 0, 0f64); 2];
        for (i, row) in grid.iter().enumerate() {
            for (j, &v) in row.iter().enumerate() {
                if v <= best[1].2 {
                    continue;
                }
                let local = grid[i.saturating_sub(3)..=(i + 3).min(NF - 1)]
                    .iter()
                    .all(|r| {
                        r[j.saturating_sub(2)..=(j + 2).min(NT - 1)]
                            .iter()
                            .all(|&x| x <= v)
                    });
                if local {
                    if v > best[0].2 {
                        best[1] = best[0];
                        best[0] = (i, j, v)
                    } else {
                        best[1] = (i, j, v)
                    }
                }
            }
        }
        best.map(|(i, j, v)| {
            let x = if i > 0 && i + 1 < NF {
                parabola(grid[i - 1][j], v, grid[i + 1][j])
            } else {
                0.
            };
            let t = if j > 0 && j + 1 < NT {
                parabola(grid[i][j - 1], v, grid[i][j + 1])
            } else {
                0.
            };
            Peak {
                origin: seed.f,
                f: seed.f + 0.1 * (i as f64 - 25. + x),
                dt: (start as f64 + j as f64 + t) / 200. - 0.5,
                score: seed.score * if best[0].2 > 0. { v / best[0].2 } else { 0. },
            }
        })
    }
}

impl Search {
    pub(super) fn dense_channel(&self, p: Peak) -> Vec<Peak> {
        const F: usize = 37;
        const T: usize = 53;
        let y = self.downsample(p.f);
        let start = ((p.dt + 0.5) * 200.).round_ties_even() as i32;
        let mut grid = [[0.; T]; F];
        for (i, row) in grid.iter_mut().enumerate() {
            let df = i as f64 * 0.5 - 9.;
            let mut den = [0f64; T];
            for k in (7..36).chain(43..72) {
                let a = start + k * 32 - 52;
                let mut high = [0f64; T];
                let mut guard = [0f64; T];
                for tone in -1..9 {
                    let w = C::from_polar(1., -TAU * (tone as f64 / 32. + df / 200.));
                    let edge = C::from_polar(1., -TAU * df * 0.16);
                    let sample = |j: i32| y.get(j as usize).copied().unwrap_or_default();
                    let mut v = C::default();
                    for t in (0..32).rev() {
                        v = v * w + sample(a + t)
                    }
                    for t in 0..T {
                        let pow = v.norm_sqr();
                        if tone == -1 || tone == 8 {
                            guard[t] = guard[t].max(pow)
                        } else {
                            high[t] = high[t].max(pow);
                            den[t] += pow
                        }
                        for j in 0..2 {
                            let pos = a + t as i32 * 2 + j;
                            v = (v - sample(pos) + edge * sample(pos + 32)) * w.conj();
                        }
                    }
                }
                for t in 0..T {
                    row[t] += high[t] - guard[t]
                }
            }
            for t in 0..T {
                row[t] *= 8. / den[t].max(1e-24)
            }
        }
        let mut out = Vec::new();
        let mut near = Vec::new();
        let mut far = Vec::new();
        for i in 2..F - 2 {
            for t in 1..T - 1 {
                let v = grid[i][t];
                if v < 3.0
                    || grid[i - 1..=i + 1]
                        .iter()
                        .any(|r| r[t - 1..=t + 1].iter().any(|&x| x > v))
                {
                    continue;
                }
                let df = i as f64 * 0.5 - 9. + 0.5 * parabola(grid[i - 1][t], v, grid[i + 1][t]);
                let dt = t as f64 - 26. + parabola(grid[i][t - 1], v, grid[i][t + 1]);
                let zone = if t.abs_diff(26) <= 12 {
                    &mut near
                } else {
                    &mut far
                };
                zone.push(Peak {
                    origin: p.f,
                    f: p.f + df,
                    dt: (start as f64 + (2. * dt - 1.).round_ties_even()) / 200. - 0.5,
                    score: v,
                });
            }
        }
        for (zone, cap) in [(&mut near, 2), (&mut far, 1)] {
            zone.sort_by(|a, b| b.score.total_cmp(&a.score));
            out.extend(zone.iter().take(cap).copied());
        }
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn log_interpolation() {
        let f = |x: f64| (-(x - 0.2).powi(2)).exp();
        assert!((parabola(f(-1.), f(0.), f(1.)) - 0.2).abs() < 1e-12)
    }
    #[test]
    fn quiet_input_is_finite() {
        let s = Search::new(&vec![0.; FRAME], 200., 3000.);
        let p = Peak {
            f: 300.,
            origin: 300.,
            dt: -0.88,
            score: 1.,
        };
        let features = s.extract(p);
        assert!(features.input.iter().all(|&v| v == 0.));
        assert!(features.snr(&[1; 79]).is_finite());
    }
}
