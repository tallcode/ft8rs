//! Single-slot spectral normalization and coarse Costas synchronization.
//! Source: local 05 frontend.py::search, SciPy default reflect boundary,
//! Gaussian truncate=4, maximum_filter(size=(7,9)), C-order stable ranking.
use super::*;
use rustfft::{Fft, FftPlanner};
use std::sync::{Arc, OnceLock};

fn median(v: &mut [f32]) -> f32 {
    let n = v.len();
    let (low, pivot, _) = v.select_nth_unstable_by(n / 2, f32::total_cmp);
    if n % 2 == 1 {
        *pivot
    } else {
        0.5 * (*pivot + low.iter().copied().fold(f32::NEG_INFINITY, f32::max))
    }
}

pub(super) fn power(pcm: &[f32]) -> Result<Vec<f32>, String> {
    // Share only an immutable RustFFT plan. Scratch, noise and power belong
    // exclusively to this version of the input signal.
    static PLAN: OnceLock<Arc<dyn Fft<f32>>> = OnceLock::new();
    let fft = PLAN.get_or_init(|| FftPlanner::new().plan_fft_forward(FFT));
    let mut x = vec![Complex32::default(); FFT];
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut p = Vec::with_capacity(FRAMES * BINS);
    for frame in pcm.windows(WINDOW).step_by(HOP) {
        for (v, &sample) in x.iter_mut().zip(frame) {
            *v = Complex32::new(sample, 0.);
        }
        x[WINDOW..].fill(Complex32::default());
        fft.process_with_scratch(&mut x, &mut scratch);
        p.extend(x[..BINS].iter().map(|v| {
            let m = v.norm();
            m * m
        }));
    }
    if !p.iter().all(|v| v.is_finite()) {
        return Err("FT8 candidate spectrum overflow".into());
    }
    let mut sampled = [0_f32; FRAMES / 3];
    let mut bg = vec![0.; BINS];
    for (b, z) in bg.iter_mut().enumerate() {
        for (v, row) in sampled
            .iter_mut()
            .zip(p.as_chunks::<BINS>().0.iter().step_by(3))
        {
            *v = row[b];
        }
        *z = (f64::from(median(&mut sampled)) / std::f64::consts::LN_2) as f32;
    }
    let floor = (median(&mut bg.clone()) * 0.01).max(1e-16);
    for v in &mut bg {
        *v = v.max(floor);
    }
    for row in p.as_chunks_mut::<BINS>().0 {
        for (v, &noise) in row.iter_mut().zip(&bg) {
            *v /= noise;
        }
    }
    if !p.iter().all(|v| v.is_finite()) {
        return Err("FT8 candidate normalization overflow".into());
    }
    Ok(p)
}

// SciPy ndimage reflects *including* the edge point. Radii are much smaller
// than both dimensions. The intermediate per-axis image rounds to float32.
fn reflect(index: isize, n: usize) -> usize {
    if index < 0 {
        (-index - 1) as usize
    } else if index >= n as isize {
        2 * n - 1 - index as usize
    } else {
        index as usize
    }
}
fn gaussian(src: &[f32], dest: &mut [f32], sigma: f64, vertical: bool) {
    let radius = (4. * sigma).round() as usize;
    let mut weight = (0..=radius)
        .map(|k| (-0.5 * (k * k) as f64 / (sigma * sigma)).exp())
        .collect::<Vec<_>>();
    let sum = weight[0] + 2. * weight[1..].iter().sum::<f64>();
    for w in &mut weight {
        *w /= sum;
    }
    let (len, stride) = if vertical { (GRID, WIDTH) } else { (WIDTH, 1) };
    // Gather reflected row or column offsets once per axis position.
    let mut offsets = Vec::with_capacity(radius);
    for i in 0..len {
        offsets.clear();
        for d in 1..=radius as isize {
            offsets.push((
                reflect(i as isize - d, len) * stride,
                reflect(i as isize + d, len) * stride,
            ));
        }
        let (lines, step) = if vertical { (WIDTH, 1) } else { (GRID, WIDTH) };
        for base in (0..lines * step).step_by(step) {
            let center = base + i * stride;
            let mut acc = f64::from(src[center]) * weight[0];
            for (&(l, r), &w) in offsets.iter().zip(&weight[1..]).rev() {
                acc += (f64::from(src[base + l]) + f64::from(src[base + r])) * w;
            }
            dest[center] = acc as f32;
        }
    }
}

pub(super) fn quality(power: &[f32]) -> Vec<f32> {
    let z = power.iter().map(|v| v.ln_1p()).collect::<Vec<_>>();
    let mut mean = vec![0_f32; FRAMES * WIDTH];
    for (row, dst) in z
        .as_chunks::<BINS>()
        .0
        .iter()
        .zip(mean.as_chunks_mut::<WIDTH>().0)
    {
        for tone in 0..8 {
            let offset = LOW + 4 * tone;
            for (a, x) in dst.iter_mut().zip(&row[offset..offset + WIDTH]) {
                *a += x;
            }
        }
        for v in dst {
            *v *= 0.125;
        }
    }
    let mut q = vec![0_f32; GRID * WIDTH];
    for block in START {
        for (k, tone) in COSTAS.into_iter().enumerate() {
            let first = (block + k) * 4;
            for (t, dst) in q.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
                let src = (t + first) * BINS + LOW + 4 * tone;
                let avg = (t + first) * WIDTH;
                for j in 0..WIDTH {
                    dst[j] += z[src + j] - mean[avg + j];
                }
            }
        }
    }
    let mut scratch = vec![0.; q.len()];
    gaussian(&q, &mut scratch, 0.6, true);
    gaussian(&scratch, &mut q, 0.7, false);
    q
}

pub(super) fn peaks(q: &[f32]) -> Vec<(usize, usize)> {
    let mut maxima = vec![];
    for t in 0..GRID {
        for b in 1..WIDTH - 1 {
            let v = q[t * WIDTH + b];
            // A reflected maximum has the same value as the truncated
            // neighborhood, including any plateaus on the boundary.
            let range = b.saturating_sub(4)..(b + 5).min(WIDTH);
            if (t.saturating_sub(3)..(t + 4).min(GRID)).all(|row| {
                let start = row * WIDTH;
                q[start + range.start..start + range.end]
                    .iter()
                    .all(|&x| x <= v)
            }) {
                maxima.push((t, b));
            }
        }
    }
    maxima.sort_by(|&(t, b), &(u, c)| q[u * WIDTH + c].total_cmp(&q[t * WIDTH + b]));
    maxima.truncate(PEAKS);
    maxima
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b16_front_gaussian_reflects_edge_and_preserves_plateau_ties() {
        assert_eq!(
            [reflect(-2, 5), reflect(-1, 5), reflect(5, 5), reflect(6, 5)],
            [1, 0, 4, 3]
        );
        let mut q = vec![7.; GRID * WIDTH];
        let mut s = vec![0.; q.len()];
        gaussian(&q, &mut s, 0.6, true);
        gaussian(&s, &mut q, 0.7, false);
        assert!(q.iter().all(|&v| v == 7.));
        let order = peaks(&q);
        assert_eq!(order.len(), 64);
        assert_eq!((order[0], order[63]), ((0, 1), (0, 64)));
    }
}
