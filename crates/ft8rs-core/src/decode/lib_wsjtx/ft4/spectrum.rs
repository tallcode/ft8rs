//! getcandidates4, ft4_baseline and ft4_downsample. Bin 0 is DC.
//! Both sources fit the bottom decile of ten segments with a quartic.
use super::{Native, C};
use rustfft::FftPlanner;
use std::f32::consts::PI;

fn baseline(power: &[f32], lo: usize, hi: usize) -> Option<Vec<f32>> {
    if hi < lo + 9 {
        return None;
    }
    let len = (hi - lo + 1) / 10;
    let db: Vec<_> = power[lo..=hi]
        .iter()
        .map(|v| 10.0 * v.max(1e-30).log10())
        .collect();
    let mut matrix = [[0.0f64; 6]; 5];
    // Change of basis to [-1,1] improves conditioning without changing the polynomial.
    let x = |i: usize| 2.0 * i as f64 / (hi - lo) as f64 - 1.0;
    for (s, values) in db.chunks_exact(len).take(10).enumerate() {
        let mut sorted = values.to_vec();
        let rank = ((len as f32 * 0.1).round() as usize).max(1) - 1;
        let cutoff = *sorted.select_nth_unstable_by(rank, f32::total_cmp).1;
        for (i, &y) in values.iter().enumerate().filter(|(_, y)| **y <= cutoff) {
            let t = x(s * len + i);
            let basis = [1., t, t * t, t * t * t, t * t * t * t];
            for (row, &b) in matrix.iter_mut().zip(&basis) {
                for (a, &c) in row.iter_mut().zip(&basis) {
                    *a += b * c;
                }
                row[5] += b * y as f64;
            }
        }
    }
    for k in 0..5 {
        let pivot = matrix[k][k];
        if pivot.abs() < 1e-14 {
            return None;
        }
        for val in &mut matrix[k] {
            *val /= pivot;
        }
        let row = matrix[k];
        for (i, r) in matrix.iter_mut().enumerate() {
            if i == k {
                continue;
            }
            let f = r[k];
            for (a, b) in r.iter_mut().zip(row) {
                *a -= f * b;
            }
        }
    }
    let mut base = vec![0.; hi + 1];
    for (i, b) in base[lo..].iter_mut().enumerate() {
        let y = matrix.iter().rev().fold(0., |y, r| y * x(i) + r[5]);
        *b = 10f32.powf((y + 0.65) as f32 / 10.);
        if !b.is_finite() || *b <= 0. {
            return None;
        }
    }
    let edge = base[lo];
    base[..lo].fill(edge);
    Some(base)
}

pub(super) fn candidates<D: Native>(
    dd: &[f32],
    cfg: &crate::StreamDecodeConfig,
    planner: &mut FftPlanner<f32>,
) -> Vec<(f32, f32)> {
    let n = D::FFT;
    let df = 12000. / n as f32;
    let (lo, hi) = D::limits(cfg.nfa as f32 / df, cfg.nfb as f32 / df, df);
    let floor = lo.max((200. / df).round() as usize);
    if floor >= hi || hi - floor < 9 || hi >= n / 2 || lo == 0 {
        return vec![];
    }
    let mut power = vec![0.; n / 2 + 1];
    let fft = planner.plan_fft_forward(n);
    let window = D::window();
    let mut x = vec![C::default(); n];
    let steps = (dd.len() - n) / 576;
    for step in 0..steps {
        D::frame(dd, step, steps, &window, &mut x);
        fft.process(&mut x);
        for (a, z) in power.iter_mut().zip(&x) {
            *a += z.norm_sqr();
        }
    }
    for a in &mut power {
        *a /= steps as f32;
    }
    let Some(base) = baseline(&power, floor, hi) else {
        return vec![];
    };
    let mut sm = vec![0.; hi + 1];
    for i in lo..=hi {
        let r = D::RADIUS.min(i - 1);
        sm[i] = power[i - r..=i + r].iter().sum::<f32>() / (2 * r + 1) as f32 / base[i];
    }
    let mut list = Vec::new();
    for i in lo + 1..hi {
        let (a, b, c) = (sm[i - 1], sm[i], sm[i + 1]);
        if b < a || b < c || b < D::MIN_PEAK {
            continue;
        }
        let den = a - 2. * b + c;
        let delta = if den == 0. { 0. } else { 0.5 * (a - c) / den };
        let freq = (i as f32 + delta) * df - 31.25;
        if freq < D::MIN_HZ || freq > 4910. {
            continue;
        }
        list.push((freq, b - 0.25 * (a - c) * delta));
        if list.len() == D::LIMIT {
            break;
        }
    }
    list.sort_by_key(|(f, _)| (*f - cfg.nfqso as f32).abs() > 20.);
    list
}

pub(super) fn downsample<D: Native>(
    spectrum: &[C],
    freq: f32,
    final_pass: bool,
    planner: &mut FftPlanner<f32>,
) -> Vec<C> {
    let n = spectrum.len() / 18;
    let df = 12000. / spectrum.len() as f32;
    let baud = 12000. / 576.;
    let center = (freq / df).round() as isize;
    let transition = (0.5 * baud / df) as usize;
    let flat = (4. * baud / df) as usize;
    let shift = (baud / df) as isize;
    let mut out = vec![C::default(); n];
    for i in 0..2 * transition + flat {
        let offset = i as isize - shift;
        let bin = center + offset;
        if !(0..=spectrum.len() as isize / 2).contains(&bin) {
            continue;
        }
        let j = (transition - 1).saturating_sub(i) + i.saturating_sub(transition + flat);
        let w = 0.5 * (1. + (PI * j as f32 / transition as f32).cos());
        out[offset.rem_euclid(n as isize) as usize] = spectrum[bin as usize] * w / n as f32;
    }
    D::weight_edges(&mut out);
    planner.plan_fft_inverse(n).process(&mut out);
    let energy =
        out.iter().map(C::norm_sqr).sum::<f32>() / if final_pass { 3296. } else { n as f32 };
    if energy > 0. {
        let rms = energy.sqrt();
        for z in &mut out {
            *z /= rms;
        }
    }
    out
}
