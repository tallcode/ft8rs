//! Score Gaussian-smoothed transitions between adjacent symbols.
//! The 103 symbol centers define 104 edges including both frame ends.

use super::{frame_fit, subcode, tones, Instant, C, TAU};
use std::sync::OnceLock;
type Word = [u8; 174];
type Row = [C; 16];
const L: usize = 576;
const N: usize = 103;
fn kernel() -> &'static [Row] {
    static TABLE: OnceLock<Vec<Row>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..L)
            .map(|i| {
                // Integrated Gaussian-smoothed step. The integer number of
                // cycles per tone makes all earlier boundary phases equivalent.
                let x = (i as f32 + 0.5) / L as f32 - 0.5;
                let c = std::f32::consts::PI * (2. / std::f32::consts::LN_2).sqrt();
                let h = 0.5
                    * (x * (1. + libm::erff(c * x))
                        + (-(c * x).powi(2)).exp() / (c * std::f32::consts::PI.sqrt()));
                std::array::from_fn(|k| {
                    C::from_polar(1., -TAU * ((k / 4) as f32 * (x - h) + (k % 4) as f32 * h))
                })
            })
            .collect()
    })
}

fn frames(
    audio: &[f32],
    t: i32,
    hz: f32,
    sigma: f32,
    lim: Option<Instant>,
) -> Option<Vec<Vec<Row>>> {
    if lim.is_some_and(|end| Instant::now() >= end)
        || t < 336
        || !sigma.is_finite()
        || sigma <= f32::MIN_POSITIVE
    {
        return None;
    }
    let lo = t as usize - 336;
    let src = audio.get(lo..lo + 104 * L + 96)?;
    let mut data = Vec::with_capacity(src.len());
    let step = -std::f64::consts::TAU * hz as f64 / 12000.;
    for (j, chunk) in src.chunks(L).enumerate() {
        let mut ph = C::from_polar(
            1. / sigma,
            (step * (j * L) as f64 % std::f64::consts::TAU) as f32,
        );
        let rot = C::from_polar(1., step as f32);
        for &a in chunk {
            data.push(ph * a);
            ph *= rot
        }
    }
    let taps = kernel();
    let mut frames = vec![];
    for offset in (0..=96).step_by(24) {
        if lim.is_some_and(|d| Instant::now() >= d) {
            return None;
        }
        let mut rows = vec![[C::default(); 16]; 104];
        for (r, chunk) in rows.iter_mut().zip(data[offset..].chunks_exact(L)) {
            for (&a, z) in chunk.iter().zip(taps) {
                for i in 0..16 {
                    r[i] += z[i] * a
                }
            }
        }
        frames.push(rows)
    }
    Some(frames)
}

struct Fit {
    score: f32,
    idx: usize,
    bin: usize,
    phase: f32,
    gain: [f32; N],
}

fn fit(frames: &[Vec<Row>], w: &Word) -> Fit {
    let t = tones(w);
    let b = frame_fit::basis();
    let mut peak = 0.;
    let mut idx = 0;
    let mut bin = 0;
    let mut phase = 0.;
    let mut real = [0.; N];
    for (k, frame) in frames.iter().enumerate() {
        let v: [C; 104] = std::array::from_fn(|i| {
            let left = if i == 0 { 0 } else { t[i - 1] };
            let right = if i == N { 0 } else { t[i] };
            frame[i][left * 4 + right]
        });
        let z: [C; N] = std::array::from_fn(|i| (v[i] + v[i + 1]) * 0.5);
        for (j, rot) in b.rotation.iter().enumerate() {
            let p = z.iter().zip(rot).map(|(a, r)| *a * *r).sum::<C>();
            if p.norm_sqr() > peak {
                peak = p.norm_sqr();
                idx = k;
                bin = j;
                phase = p.arg();
                let dir = p.conj() / peak.sqrt();
                real = std::array::from_fn(|i| (z[i] * rot[i] * dir).re)
            }
        }
    }
    let mean = peak.sqrt() / N as f32;
    let mut gain = [mean; N];
    let mut extra = 0.;
    for basis in &b.envelope {
        let [p, q] = basis
            .each_ref()
            .map(|v| v.iter().zip(real).map(|(x, y)| x * y).sum::<f32>());
        let e = (p * p + q * q) * 0.5 - 5.;
        if e > extra {
            extra = e;
            gain = std::array::from_fn(|i| (mean + p * basis[0][i] + q * basis[1][i]).max(0.05));
        }
    }
    Fit {
        score: peak / 206. + extra,
        idx,
        bin,
        phase,
        gain,
    }
}

fn sum(v: [f32; 4]) -> f32 {
    let m = v.into_iter().fold(f32::NEG_INFINITY, f32::max);
    m + v.iter().map(|x| (x - m).exp()).sum::<f32>().ln()
}

// Forward/backward log likelihoods over the four tone states.
// Fix pilots on both sweeps. Loss is the cumulative gap between
// marginal evidence and the path prescribed by this codeword.
fn soft(frame: &[Row], f: &Fit, w: &Word) -> ([[f32; 4]; 87], f32) {
    let tones = tones(w);
    let cost: Vec<[f32; 16]> = frame
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let amp = (f.gain[i.saturating_sub(1)] + f.gain[i.min(N - 1)]) * 0.5;
            let ph = C::from_polar(
                amp,
                -f.phase - TAU * 0.048 * 0.025 * (f.bin as f32 - 3.) * (i as f32 - 51.5),
            );
            r.map(|v| (v * ph).re)
        })
        .collect();
    let fix = |i: usize, k: usize| {
        if i % 33 < 4 && tones[i] != k {
            -1e4
        } else {
            0.
        }
    };
    let mut y = [[0.; 4]; N];
    let mut v = y;
    y[0] = std::array::from_fn(|j| cost[0][j]);
    v[102] = std::array::from_fn(|j| cost[103][4 * j]);
    let mut loss = 0.;
    for i in 1..N {
        y[i] = std::array::from_fn(|j| {
            sum(std::array::from_fn(|k| {
                y[i - 1][k] + fix(i - 1, k) + cost[i][k * 4 + j]
            }))
        });
        loss += y[i][tones[i]] - y[i - 1][tones[i - 1]] - cost[i][tones[i - 1] * 4 + tones[i]];
        let h = N - i;
        v[h - 1] = std::array::from_fn(|j| {
            sum(std::array::from_fn(|k| {
                v[h][k] + fix(h, k) + cost[h][j * 4 + k]
            }))
        });
    }
    let d = std::array::from_fn(|i| {
        let j = i + 4 * (1 + i / 29);
        let row = std::array::from_fn::<_, 4, _>(|k| y[j][k] + v[j][k]);
        let mean = row.iter().sum::<f32>() * 0.25;
        row.map(|x| x - mean)
    });
    (d, 174. - loss / std::f32::consts::LN_2)
}

pub(super) fn reject(
    observation: &super::Observation<'_>,
    w: &Word,
    suffix: u16,
    require_lead: bool,
) -> bool {
    let super::Observation {
        audio,
        t,
        hz,
        sigma,
        deadline: lim,
    } = *observation;
    let Some(frames) = frames(audio, t, hz, sigma, lim) else {
        return false;
    };
    let f = fit(&frames, w);
    let (d, info) = soft(&frames[f.idx], &f, w);
    if !info.is_finite() {
        return false;
    }
    let mut pool = vec![];
    subcode::add_rivals(&d, w, suffix == 0, &mut pool, lim);
    let mut gap = f32::NEG_INFINITY;
    for word in pool {
        if lim.is_some_and(|limit| Instant::now() >= limit) {
            return false;
        }
        gap = gap.max(fit(&frames, &word).score - f.score)
    }
    if lim.is_some_and(|limit| Instant::now() >= limit) {
        return false;
    }

    // A report has up to 64 free bits. Below that floor the path
    // does not support its payload. Above 82 bits skip the expensive
    // list extension. CQ has a separate (smaller) information set.
    // On a weak local margin require the same three-unit advantage
    // in the other direction. An empty rival set proves no lead.
    gap > 3.
        || require_lead && (!gap.is_finite() || gap >= -3.)
        || (suffix != 0 && (info < 64. || (info < 82. && contest(&frames, &f, &d, suffix, w, lim))))
}

// Two unresolved calls convey no identifying information. Keep even
// these messages unless the complete waveform supports a rival.
pub(super) fn unresolved(
    audio: &[f32],
    t: i32,
    hz: f32,
    sigma: f32,
    w: &Word,
    lim: Option<Instant>,
) -> bool {
    use subcode::{extend, standard};
    let Some(fs) = frames(audio, t, hz, sigma, lim) else {
        return false;
    };
    let f = fit(&fs, w);
    let (d, info) = soft(&fs[f.idx], &f, w);
    if !info.is_finite() || info >= 82. {
        return false;
    }
    let mut pool = vec![];
    for alt in 0..=1 {
        extend(&d, w, &mut pool, lim, alt, 0)
    }
    for other in &pool {
        if lim.is_some_and(|end| Instant::now() >= end) {
            return false;
        }
        if standard(other) && fit(&fs, other).score > f.score {
            return true;
        }
    }
    false
}

fn contest(
    fs: &[Vec<Row>],
    f: &Fit,
    d: &[[f32; 4]; 87],
    field: u16,
    w: &Word,
    lim: Option<Instant>,
) -> bool {
    use subcode::{extend, standard, weight};
    let Some(p) = weight(w) else { return false };

    let mut pool = vec![];
    let mut highest = f32::NEG_INFINITY;

    // Only extend near ties. Vary the order of the reliability
    // pivots deterministically, scoring every rival on the same data.
    for alt in 0..=10 {
        if alt >= 2 && highest < 0. {
            break;
        }
        let start = pool.len();
        extend(d, w, &mut pool, lim, alt, field);
        for other in &pool[start..] {
            if lim.is_some_and(|end| Instant::now() >= end) {
                return false;
            }
            let Some(q) = weight(other) else { continue };
            if !standard(other) {
                continue;
            }
            let diff = fit(fs, other).score - f.score;
            // Bound the influence of call shapes. These scores are
            // relative evidence, not calibrated posterior odds.
            let gain = diff + (q - p).clamp(-10., 10.);
            if gain > highest {
                highest = gain;
            }
        }
        if highest > std::f32::consts::LN_10 {
            break;
        }
    }

    highest > std::f32::consts::LN_10
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ft4_transition_metrics_follow_the_scrambled_word() {
        let w = std::array::from_fn(|i| ((i / 2 + i / 3) % 2) as u8);
        let symbols = tones(&w);
        let rows: Vec<Row> = (0..=N)
            .map(|i| {
                let left = if i == 0 { 0 } else { symbols[i - 1] };
                let right = symbols.get(i).copied().unwrap_or(0);
                let mut row = [C::default(); 16];
                row[4 * left + right] = C::new(4., 0.);
                row
            })
            .collect();
        let fit = fit(std::slice::from_ref(&rows), &w);
        let (d, info) = soft(&rows, &fit, &w);
        assert!(info > 170.);
        for (i, v) in d.iter().enumerate() {
            let k = (w[2 * i] * 2 + w[2 * i + 1]) as usize;
            assert_eq!(
                v[k ^ (k >> 1)],
                v.iter().copied().fold(f32::NEG_INFINITY, f32::max)
            );
        }
    }

    #[test]
    fn ft4_incomplete_verification_never_vetoes_a_word() {
        let short = vec![0.; 103 * 576];
        let w = [0; 174];
        let observation = super::super::Observation {
            audio: &short,
            t: 6000,
            hz: 1250.,
            sigma: 1.,
            deadline: None,
        };
        assert!(!reject(&observation, &w, 32403, false));
        assert!(!unresolved(&short, 6000, 1250., 1., &w, None));
        let slot = vec![0.; 90000];
        let expired = super::super::Observation {
            audio: &slot,
            deadline: Some(Instant::now()),
            ..observation
        };
        assert!(!reject(&expired, &w, 32403, true));
        let invalid = super::super::Observation {
            audio: &slot,
            sigma: 0.,
            ..observation
        };
        assert!(!reject(&invalid, &w, 32403, false));
    }
}
