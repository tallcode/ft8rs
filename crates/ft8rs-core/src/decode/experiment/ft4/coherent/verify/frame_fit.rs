//! Compare complete codewords over residual carrier offsets and
//! sinusoidal fading envelopes with a common noise estimate.

use super::{tones, Instant, C, TAU};
use std::sync::OnceLock;
const N: usize = 103;
const M: usize = 576;
type Frame = [[C; 4]; N];

pub(super) struct Basis {
    pub(super) envelope: Vec<[[f32; N]; 2]>,
    pub(super) rotation: [[C; N]; 7],
}

pub(super) fn basis() -> &'static Basis {
    static CACHE: OnceLock<Basis> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut envelope = Vec::new();
        for k in 6..=48 {
            let mut v = [[0.; N]; 2];
            let [cosine, sine] = &mut v;
            for (i, (a, b)) in cosine.iter_mut().zip(sine).enumerate() {
                let (s, c) = (TAU * 0.048 * 0.025 * k as f32 * i as f32).sin_cos();
                *a = c;
                *b = s;
            }
            // Project out the constant component and orthogonalize
            // sine and cosine for a window of non-integral periods.
            for j in 0..2 {
                let mean = v[j].iter().sum::<f32>() / N as f32;
                for x in &mut v[j] {
                    *x -= mean
                }
                if j == 1 {
                    let dot = v[0].iter().zip(v[1]).map(|(a, b)| a * b).sum::<f32>();
                    let [cosine, sine] = &mut v;
                    for (b, &a) in sine.iter_mut().zip(cosine.iter()) {
                        *b -= dot * a
                    }
                }
                let norm = v[j].iter().map(|x| x * x).sum::<f32>().sqrt();
                for x in &mut v[j] {
                    *x /= norm
                }
            }
            envelope.push(v);
        }
        let rotation = std::array::from_fn(|k| {
            std::array::from_fn(|i| {
                C::from_polar(
                    1.,
                    -TAU * 0.048 * 0.025 * (k as f32 - 3.) * (i as f32 - 51.),
                )
            })
        });
        Basis { envelope, rotation }
    })
}

fn score(frames: &[Frame], var: f32, word: &[u8; 174]) -> f32 {
    let tones = tones(word);
    let b = basis();
    let mut peak = 0.;
    let mut matched = [C::default(); N];
    let mut sum = C::default();
    for frame in frames {
        let x: [C; N] = std::array::from_fn(|i| frame[i][tones[i]]);
        for rot in &b.rotation {
            let z = x.iter().zip(rot).map(|(a, r)| *a * *r).sum::<C>();
            if z.norm_sqr() > peak {
                peak = z.norm_sqr();
                sum = z;
                matched = std::array::from_fn(|i| x[i] * rot[i]);
            }
        }
    }
    if peak <= f32::MIN_POSITIVE {
        return 0.;
    }
    let dir = sum.conj() / peak.sqrt();
    let real = matched.map(|x| (x * dir).re);
    let mut modulation = 0f32;
    for v in &b.envelope {
        let mut dot = [0f32; 2];
        for i in 0..N {
            dot[0] += v[0][i] * real[i];
            dot[1] += v[1][i] * real[i];
        }
        modulation = modulation.max(dot[0] * dot[0] + dot[1] * dot[1]);
    }
    // Discount the fitted envelope for scanning many rates.
    peak / (2. * N as f32 * var) + (modulation / (2. * var) - 5.).max(0.)
}

pub(super) fn ambiguous(
    audio: &[f32],
    t: i32,
    freq: f32,
    word: &[u8; 174],
    pool: &[[u8; 174]],
    deadline: Option<Instant>,
) -> bool {
    let expired = || deadline.is_some_and(|d| Instant::now() >= d);
    if t < 48 || t as usize + N * M + 48 > audio.len() || pool.is_empty() || expired() {
        return false;
    }
    let mut frames = Vec::with_capacity(5);
    let mut noise = 0.;
    let taps: Vec<[C; 4]> = (0..M)
        .map(|i| {
            std::array::from_fn(|k| {
                C::from_polar(1., -TAU * (freq / 12000. + k as f32 / M as f32) * i as f32)
            })
        })
        .collect();
    for dt in [-48, -24, 0, 24, 48] {
        if expired() {
            return false;
        }
        let mut frame = [[C::default(); 4]; N];
        let mut total = C::default();
        for (i, tones) in frame.iter_mut().enumerate() {
            let start = (t + dt) as usize + i * M;
            for (&s, w) in audio[start..start + M].iter().zip(&taps) {
                for k in 0..4 {
                    tones[k] += w[k] * s
                }
            }
            let angle = (-std::f64::consts::TAU * freq as f64 * start as f64 / 12000.)
                % std::f64::consts::TAU;
            let ph = C::from_polar(1., angle as f32);
            for z in tones {
                *z *= ph;
                total += *z
            }
        }
        let rot = C::from_polar(1., -total.arg());
        for row in &frame {
            let common = row.iter().copied().sum::<C>() * 0.25;
            for z in row {
                noise += ((*z - common) * rot).im.powi(2)
            }
        }
        frames.push(frame);
    }
    let var = noise / (frames.len() * N * 3) as f32;
    if !var.is_finite() || var <= f32::MIN_POSITIVE {
        return false;
    }
    let reference = score(&frames, var, word);
    for peer in pool {
        if expired() {
            return false;
        }
        if score(&frames, var, peer) > reference + 3. {
            return true;
        }
    }
    false
}
