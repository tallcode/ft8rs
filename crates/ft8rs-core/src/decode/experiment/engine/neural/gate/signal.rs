//! B26 split from ft8rs 7271a73 experiment/neural/gate/signal.rs (ft8-nn v5).
//! Independent wide-time Costas acquisition and v5 symbol spectra.
use rayon::prelude::*;
use rustfft::{num_complex::Complex32 as C, FftPlanner};
use std::{
    f32::consts::{PI, TAU},
    sync::Arc,
    time::Instant,
};
const FRAME: usize = 180_000;
const SYMBOL: usize = 1920;
const FFT: usize = 192_000;
const BASE: usize = 3200;
const GRID: f32 = 3.125;
const SYNC: [usize; 7] = [3, 1, 4, 0, 6, 5, 2];
const BLOCKS: [usize; 3] = [0, 36, 72];
pub(super) const FEATURES: usize = 79 * 48;

pub(super) use super::aligned::Peak;
pub(super) struct Search {
    baseband: super::super::shared::Band<C>,
    spectrum: Arc<Vec<C>>,
    window: Vec<f32>,
}
impl Search {
    pub fn new(audio: &[f32]) -> Self {
        let spectrum = TRANSFORM.run_arc(audio.to_vec(), 3);
        let window = (0..1000usize)
            .map(|i| {
                let k = i.min(999 - i).min(100);
                0.5 - 0.5 * (PI * k as f32 / 100.).cos()
            })
            .collect();
        Self {
            baseband: super::super::shared::Band::new(),
            spectrum,
            window,
        }
    }
    // At 200 Hz each 160 ms symbol spans 32 complex samples. Keep the
    // 1.5 tone guard on both sides, with a raised cosine across each edge.
    pub(super) fn downsample(&self, f: f32) -> Arc<Vec<C>> {
        let center = (f * 16.).round_ties_even() as usize;
        self.baseband.get(center, || {
            let first = center.saturating_sub(150);
            let end = center + self.window.len() - 150;
            DOWN.run((
                self.spectrum[first..end].to_vec(),
                150usize.saturating_sub(center),
                self.window.clone(),
            ))
        })
    }
    pub fn refine(&self, seed: Peak) -> Peak {
        REFINE.run((self.downsample(seed.f).as_ref().clone(), seed))
    }
    pub(super) fn kernel_refine(y: &[C], seed: Peak) -> Peak {
        let mut best = Peak { score: 0., ..seed };
        let initial = ((seed.dt + 0.5) * 200.).round() as i32;
        // Local sync search uses only the three public seven-symbol blocks.
        for step in -7..=7 {
            let df = step as f32 * 0.25;
            let osc: [[C; 32]; 7] = std::array::from_fn(|k| {
                std::array::from_fn(|n| {
                    C::from_polar(1., -TAU * (SYNC[k] as f32 / 32. + df / 200.) * n as f32)
                })
            });
            for shift in -8..=8 {
                let start = initial + shift;
                let mut power = 0.;
                for base in BLOCKS {
                    for (k, row) in osc.iter().enumerate() {
                        let j = start + ((base + k) * 32) as i32;
                        if j < 0 || j + 32 > 3000 {
                            continue;
                        }
                        let mut v = C::default();
                        for i in 0..32 {
                            v += y[j as usize + i] * row[i];
                        }
                        power += v.norm_sqr();
                    }
                }
                if power > best.score {
                    best = Peak {
                        origin: 0.,
                        f: seed.f + df,
                        dt: start as f32 / 200. - 0.5,
                        score: power,
                    }
                }
            }
        }
        best.score = seed.score;
        best
    }
    pub(super) fn extract(&self, p: Peak, out: &mut Vec<f32>, precise: bool) {
        out.extend(SOFT.run((
            self.downsample(p.f).as_ref().clone(),
            p,
            (p.f * 16.).round_ties_even() / 16.,
            precise,
        )));
    }
    fn features(mut y: Vec<C>, p: Peak, center: f32, precise: bool) -> Vec<f32> {
        let mut out = Vec::with_capacity(FEATURES);
        let symbol = crate::live::fixed_fft!(f32, plan_fft_forward, 64);
        if precise {
            let pos = (p.dt + 0.5) * 200.;
            let tau = pos - pos.round_ties_even();
            let df = p.f - center;
            let angle = -TAU * df / 200.;
            // Delay the 200 Hz baseband by a fractional sample before the
            // per-symbol FFT. Four-point interpolation avoids a second FFT.
            let raw = y.clone();
            for (i, v) in y.iter_mut().enumerate().skip(2).take(BASE - 4) {
                let x = i as f32 + tau;
                let a = x.floor() as usize;
                let u = x - a as f32;
                let r = raw[a - 1] * (-u * (u - 1.) * (u - 2.) / 6.)
                    + raw[a] * ((u + 1.) * (u - 1.) * (u - 2.) / 2.)
                    - raw[a + 1] * ((u + 1.) * u * (u - 2.) / 2.)
                    + raw[a + 2] * ((u + 1.) * u * (u - 1.) / 6.);
                *v = r * C::from_polar(1., angle * x);
            }
        }
        let first = ((p.dt + 0.5) * 200.).round_ties_even() as i32;
        let mut power = Vec::with_capacity(79 * 24);
        let begin = out.len();
        for k in 0..79 {
            let mut frame = [C::default(); 64];
            for (j, value) in frame[..32].iter_mut().enumerate() {
                *value = y
                    .get((first + k * 32 + j as i32) as usize)
                    .copied()
                    .unwrap_or_default();
            }
            symbol.process(&mut frame);
            let bins = frame[60..].iter().chain(&frame[..20]);
            power.extend(bins.clone().map(|z| z.norm_sqr()));
            out.extend(bins.clone().map(|z| z.re));
            out.extend(bins.map(|z| z.im));
        }
        let mid = (power.len() - 1) / 2;
        let scale = power
            .select_nth_unstable_by(mid, f32::total_cmp)
            .1
            .sqrt()
            .max(1e-20);
        for x in &mut out[begin..] {
            *x /= scale;
        }
        out
    }
}

pub(super) fn raw_spectra(audio: &[f32]) -> Vec<Vec<f32>> {
    let fft = FftPlanner::new().plan_fft_forward(2 * SYMBOL);
    let mut z = vec![C::default(); 2 * SYMBOL];
    let mut scratch = vec![C::default(); fft.get_inplace_scratch_len()];
    let mut spectra = Vec::new();
    for window in audio[..FRAME].windows(SYMBOL).step_by(480) {
        z[SYMBOL..].fill(C::default());
        for (v, &a) in z.iter_mut().zip(window) {
            *v = C::new(a, 0.);
        }
        fft.process_with_scratch(&mut z, &mut scratch);
        spectra.push(z[..SYMBOL].iter().map(C::norm_sqr).collect::<Vec<_>>());
    }

    spectra
}
fn kernel_candidates(spectra: &[Vec<f32>], low: f32, high: f32) -> Vec<Peak> {
    let first = (low / GRID).floor() as usize;
    let last = (high / GRID).ceil() as usize;
    let cells = (first..last + 1)
        .into_par_iter()
        .map(|bin| {
            let mut peaks = [Peak {
                origin: 0.,
                f: bin as f32 * GRID,
                dt: 0.,
                score: 0.,
            }; 2];
            for lag in -25..=95i32 {
                let mut good = 0.;
                let mut total = 0.;
                let mut count = 0;
                for block in BLOCKS {
                    for (k, &tone) in SYNC.iter().enumerate() {
                        let Some(row) = spectra.get((lag + 4 * (block + k) as i32) as usize) else {
                            continue;
                        };
                        let s = &row[bin..bin + 15];
                        good += s[2 * tone];
                        total += (0..8).map(|i| s[2 * i]).sum::<f32>();
                        count += 1;
                    }
                }
                if count < 14 || total <= 0. {
                    continue;
                }
                let score = good / total * (count as f32 / 21.).sqrt();
                let dt = lag as f32 * 0.04 - 0.5;
                let peak = &mut peaks[usize::from(dt > 2.)];
                if score > peak.score {
                    peak.dt = dt;
                    peak.score = score
                }
            }
            peaks
        })
        .collect::<Vec<_>>();
    let mut all: Vec<_> = cells
        .into_iter()
        .flatten()
        .filter(|p| p.score >= 0.208)
        .collect();
    all.sort_unstable_by(|a, b| b.score.total_cmp(&a.score));
    let mut chosen: Vec<Peak> = Vec::new();
    for p in all {
        if !chosen
            .iter()
            .any(|q| (p.f - q.f).abs() < 4. && (p.dt - q.dt).abs() < 0.12)
        {
            chosen.push(p);
        }
        if chosen.len() == 80 {
            break;
        }
    }
    chosen
}

// Multiple timing tracks, normalized against off-tone power. Median energy
// keeps a single strong interferer out of the reference noise estimate.
fn kernel_scan(spectra: &[Vec<f32>], low: f32, high: f32, shift: f32) -> Vec<Peak> {
    let first = (low / GRID).floor() as usize;
    let width = (high / GRID).ceil() as usize - first + 1;
    let spec: Vec<_> = spectra
        .iter()
        .map(|z| &z[first..first + width + 14])
        .collect();
    let offset = (shift * 25.).round() as i32;
    let med = super::super::shared::ranks32(&spec, width);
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
                *r /= v.max(1e-30)
            }
        });
    let mut values = ratios[25 * width..].to_vec();
    let mid = values.len() / 2;
    let scale = (*values.select_nth_unstable_by(mid, f32::total_cmp).1 * 1.77).max(1e-8);
    let mut peaks = vec![[(0usize, 0f32); 4]; width];
    for (i, p) in peaks.iter_mut().enumerate() {
        let best = |range: std::ops::Range<usize>, avoid: Option<usize>| {
            range
                .filter(|&k| avoid.is_none_or(|a| k.abs_diff(a) > 10))
                .map(|k| (k, ratios[k * width + i] / scale))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap()
        };
        p[0] = best(25..127, None);
        p[1] = best(25..127, Some(p[0].0));
        p[2] = best(48..94, None);
        p[3] = best(0..25, None);
    }
    let mut out = vec![];
    for (i, p) in peaks.iter().enumerate() {
        for (track, &(index, score)) in p.iter().enumerate() {
            if score < 1.30
                || (track == 3 && (score < 3. || score <= p[0].1))
                || (i > 0 && peaks[i - 1][track].1 > score)
                || (i + 1 < width && peaks[i + 1][track].1 > score)
                || p[..track].iter().any(|q| q.0 == index)
            {
                continue;
            }
            out.push(Peak {
                origin: 0.,
                f: (first + i) as f32 * GRID,
                dt: (index as i32 - 63 + offset) as f32 / 25.,
                score,
            });
        }
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out.truncate(660);
    out
}

fn parabola(a: f32, b: f32, c: f32) -> f32 {
    if b > a && b > c {
        (0.5 * (c - a) / (2. * b - a - c)).clamp(-0.5, 0.5)
    } else {
        0.
    }
}

impl Search {
    // The phase between symbols of a sync block carries information even
    // when the three blocks see entirely different fading coefficients.
    pub(super) fn align(&self, seed: Peak) -> [Peak; 2] {
        ALIGN.run((self.downsample(seed.f).as_ref().clone(), seed))
    }
    pub(super) fn kernel_align(y: &[C], seed: Peak) -> [Peak; 2] {
        const NF: usize = 27;
        const NT: usize = 25;

        let start = ((seed.dt + 0.5) * 200.).round() as i32 - 12;
        let mut grid = [[0f32; NT]; NF];
        for (i, row) in grid.iter_mut().enumerate() {
            let df = (i as f32 - 13.) * 0.2;
            let end = C::from_polar(1., -TAU * df * 0.16);
            for block in BLOCKS {
                let mut sum = [C::default(); NT];
                let mut phase = C::new(1., 0.);
                for (k, &tone) in SYNC.iter().enumerate() {
                    let w = C::from_polar(1., -TAU * (tone as f32 / 32. + df / 200.));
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
        let mut best = [(0, 0, 0f32); 2];
        for (i, row) in grid.iter().enumerate() {
            for (j, &v) in row.iter().enumerate() {
                if v <= best[1].2 {
                    continue;
                }
                let local = grid[i.saturating_sub(2)..=(i + 2).min(NF - 1)]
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
                origin: 0.,
                f: seed.f + 0.2 * (i as f32 - 13. + x),
                dt: (start as f32 + j as f32 + t) / 200. - 0.5,
                score: seed.score * if best[0].2 > 0. { v / best[0].2 } else { 0. },
            }
        })
    }
}

impl Search {
    // The three shared Costas arrays can disappear after subtraction of
    // a stronger co-channel station. Search on data symbols only, comparing
    // the strongest of eight in-band tones with both guard tones.
    pub(super) fn cochannel(&self, p: Peak) -> Vec<Peak> {
        COCHANNEL.run((self.downsample(p.f).as_ref().clone(), p))
    }
    pub(super) fn kernel_cochannel(y: &[C], p: Peak) -> Vec<Peak> {
        const F: usize = 19;
        const T: usize = 27;

        let start = ((p.dt + 0.5) * 200.).round() as i32;
        let mut grid = [[0.; T]; F];
        for (i, row) in grid.iter_mut().enumerate() {
            let df = i as f32 - 9.;
            let mut den = [0f32; T];
            for k in (7..36).chain(43..72) {
                let a = start + k * 32 - 52;
                let mut high = [0f32; T];
                let mut guard = [0f32; T];
                for tone in -1..9 {
                    let w = C::from_polar(1., -TAU * (tone as f32 / 32. + df / 200.));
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
                        for j in 0..4 {
                            let pos = a + t as i32 * 4 + j;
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
        for i in 1..F - 1 {
            for t in 1..T - 1 {
                let v = grid[i][t];
                if v < 2.9
                    || grid[i - 1..=i + 1]
                        .iter()
                        .any(|r| r[t - 1..=t + 1].iter().any(|&x| x > v))
                {
                    continue;
                }
                let df = i as f32 - 9. + parabola(grid[i - 1][t], v, grid[i + 1][t]);
                let dt = t as f32 - 13. + parabola(grid[i][t - 1], v, grid[i][t + 1]);
                out.push(Peak {
                    origin: 0.,
                    f: p.f + df,
                    dt: (start as f32 + dt * 4. - 1.) / 200. - 0.5,
                    score: v,
                });
            }
        }
        out.sort_by(|x, y| y.score.total_cmp(&x.score));
        out.truncate(3);
        out
    }
    pub(super) fn dense_channel(&self, p: Peak) -> Vec<Peak> {
        DENSE_CHANNEL.run((self.downsample(p.f).as_ref().clone(), p))
    }
    pub(super) fn kernel_dense_channel(y: &[C], p: Peak) -> Vec<Peak> {
        const F: usize = 37;
        const T: usize = 53;

        let start = ((p.dt + 0.5) * 200.).round() as i32;
        let mut grid = [[0.; T]; F];
        for (i, row) in grid.iter_mut().enumerate() {
            let df = i as f32 * 0.5 - 9.;
            let mut den = [0f32; T];
            for k in (7..36).chain(43..72) {
                let a = start + k * 32 - 52;
                let mut high = [0f32; T];
                let mut guard = [0f32; T];
                for tone in -1..9 {
                    let w = C::from_polar(1., -TAU * (tone as f32 / 32. + df / 200.));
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
        for i in 1..F - 1 {
            for t in 1..T - 1 {
                let v = grid[i][t];
                if v < 3.0
                    || grid[i - 1..=i + 1]
                        .iter()
                        .any(|r| r[t - 1..=t + 1].iter().any(|&x| x > v))
                {
                    continue;
                }
                let df = i as f32 * 0.5 - 9. + 0.5 * parabola(grid[i - 1][t], v, grid[i + 1][t]);
                let dt = t as f32 - 26. + parabola(grid[i][t - 1], v, grid[i][t + 1]);
                out.push(Peak {
                    origin: 0.,
                    f: p.f + df,
                    dt: (start as f32 + dt * 2.) / 200. - 0.5,
                    score: v,
                });
            }
        }
        out.sort_by(|x, y| y.score.total_cmp(&x.score));
        let mut near = 0;
        let mut far = 0;
        out.retain(|v| {
            if (v.dt - p.dt).abs() <= 0.12 {
                near += 1;
                near <= 2
            } else {
                far += 1;
                far <= 1
            }
        });
        out
    }
}

use crate::foundation::{Port, Registry};
const TRANSFORM: Port<Vec<f32>, Vec<C>> = Port::new("spectrum.gate.fft");
const DOWN: Port<(Vec<C>, usize, Vec<f32>), Vec<C>> = Port::new("down.gate");
fn register_common(r: &mut Registry) {
    r.add(&TRANSFORM, "gate.fft192.v1", |audio| {
        let mut plan = FftPlanner::new();
        let mut spectrum = vec![C::default(); FFT];
        for (z, &a) in spectrum.iter_mut().zip(audio.iter().take(FRAME)) {
            z.re = a;
        }
        plan.plan_fft_forward(FFT).process(&mut spectrum);

        spectrum
    });
    r.add(&DOWN, "gate.baseband.v1", |(slice, offset, window)| {
        let mut y = vec![C::default(); BASE];
        for (j, x) in slice.iter().enumerate() {
            let i = j + offset;
            y[(i + BASE - 150) % BASE] = *x * window[i];
        }
        crate::live::fixed_fft!(f32, plan_fft_inverse, BASE).process(&mut y);
        y
    });
}

crate::foundation::wire::fields!(C, re, im);
crate::foundation::wire::fields!(Peak, origin, f, dt, score);
pub(super) const SOFT: Port<(Vec<C>, Peak, f32, bool), Vec<f32>> = Port::new("soft.gate");
type Spectrogram = Vec<Vec<f32>>;
const STFT: Port<Vec<f32>, Spectrogram> = Port::new("spectrum.gate.stft");
const SCAN: Port<(Spectrogram, f32, f32, f32), Vec<Peak>> = Port::new("search.gate");
const SINGLE: Port<(Spectrogram, f32, f32), Vec<Peak>> = Port::new("search.gate.single");
pub(super) fn spectra(audio: &[f32]) -> Vec<Vec<f32>> {
    STFT.run(audio.to_vec())
}
pub(super) fn scan(s: &[Vec<f32>], a: f32, b: f32, d: f32, end: Instant) -> Vec<Peak> {
    if Instant::now() >= end {
        return Vec::new();
    }
    SCAN.run((s.to_vec(), a, b, d))
}
pub(super) fn candidates(s: &[Vec<f32>], a: f32, b: f32, end: Instant) -> Vec<Peak> {
    if Instant::now() >= end {
        return Vec::new();
    }
    SINGLE.run((s.to_vec(), a, b))
}
pub(super) fn register(r: &mut Registry) {
    register_common(r);
    r.variant(&ALIGN, "gate.coherent_align.v1", |(y, p)| {
        super::aligned::Search::kernel_align(y, *p)
    });
    r.add(&ALIGN, "gate.align.v1", |(y, p)| {
        Search::kernel_align(y, *p)
    });
    r.add(&REFINE, "gate.refine.v1", |(y, p)| {
        Search::kernel_refine(y, *p)
    });
    r.add(&COCHANNEL, "gate.cochannel.v1", |(y, p)| {
        Search::kernel_cochannel(y, *p)
    });
    r.add(&DENSE_CHANNEL, "gate.dense_channel.v1", |(y, p)| {
        Search::kernel_dense_channel(y, *p)
    });

    r.add(&STFT, "gate.stft.v1", |x| raw_spectra(x));
    r.add(&SOFT, "gate.features.v1", |(y, p, c, precise)| {
        Search::features(y.clone(), *p, *c, *precise)
    });
    r.variant(&SOFT, "gate.coherent.v1", |(y, p, c, precise)| {
        super::aligned::Search::features(y.clone(), *p, *c, *precise)
    });
    r.add(&SCAN, "gate.costas.v1", |(s, a, b, d)| {
        kernel_scan(s, *a, *b, *d)
    });
    r.add(&SINGLE, "gate.single.v1", |(s, a, b)| {
        kernel_candidates(s, *a, *b)
    });
}

pub(super) const ALIGN: Port<(Vec<C>, Peak), [Peak; 2]> = Port::new("align.gate.align");
pub(super) const REFINE: Port<(Vec<C>, Peak), Peak> = Port::new("align.gate.refine");
pub(super) const COCHANNEL: Port<(Vec<C>, Peak), Vec<Peak>> = Port::new("align.gate.cochannel");
pub(super) const DENSE_CHANNEL: Port<(Vec<C>, Peak), Vec<Peak>> =
    Port::new("align.gate.dense_channel");
