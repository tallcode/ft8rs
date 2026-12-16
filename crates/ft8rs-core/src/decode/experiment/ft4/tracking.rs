//! Estimate the carrier at slot time 3 s for a confirmed native codeword.
//! De-hop each symbol, then fit the phases of adjacent-symbol products.
//! In cycles, a 48 ms difference of a cubic phase at midpoint t is
//! T * (f + slope*t + curve*(t² + T²/12)). The unknown phase cancels.
use super::coherent::SYNC;
use crate::decode::ft4::Hit;
use rustfft::num_complex::Complex32 as C;
use std::f32::consts::TAU;

const T: f32 = 0.048;
const SYMBOL: usize = 576;

pub(crate) fn track(hit: &Hit, audio: &[f32]) -> Option<f64> {
    let d = &hit.row.decode;
    let hz = d.freq as f32;
    let start = ((0.5 + d.dt) * 12000.).round() as isize;
    let tones: [usize; 103] = std::array::from_fn(|i| {
        if i % 33 < 4 {
            SYNC[i / 33][i % 33]
        } else {
            let k = 2 * (i - 4 * (1 + i / 33));
            let b = (2 * hit.code[k] + hit.code[k + 1]) as usize;
            b ^ (b >> 1)
        }
    });
    // Ignore transition regions. The native time estimate may also differ
    // by several milliseconds on a moving carrier.
    let taps: Vec<[C; 4]> = (88..488)
        .map(|n| {
            std::array::from_fn(|k| {
                C::from_polar(
                    1.,
                    -TAU * (hz / 12000. + k as f32 / SYMBOL as f32) * n as f32,
                )
            })
        })
        .collect();
    let mut best = (0., 0.);
    for offset in [0, -72, 72] {
        let begin = usize::try_from(start + offset).ok()?;
        let frame = audio.get(begin..begin + 103 * SYMBOL)?;
        let mut previous = C::default();
        let mut lag = [C::default(); 102];
        let step = C::from_polar(1., -TAU * (T * hz).fract());
        for (i, &k) in tones.iter().enumerate() {
            let z: C = frame[i * SYMBOL + 88..i * SYMBOL + 488]
                .iter()
                .zip(&taps)
                .map(|(&x, w)| w[k] * x)
                .sum();
            if i > 0 {
                lag[i - 1] = z * previous.conj() * step;
            }
            previous = z;
        }
        let energy = (102. * lag.iter().map(C::norm_sqr).sum::<f32>()).sqrt();
        if !energy.is_finite() || energy <= f32::MIN_POSITIVE {
            continue;
        }
        let mut peak = (0., 0., 0.);
        let mut linear = 0f32;
        let t0 = begin as f32 / 12000. + T - 3.;
        for a in -8..=8 {
            for b in -16..=16 {
                let slope = a as f32 * 0.5;
                let curve = b as f32 * 0.25;
                // A quadratic phase can be stepped using two rotators.
                let phase = |t: f32| -TAU * T * (slope * t + curve * (t * t + T * T / 12.));
                let mut w = C::from_polar(1., phase(t0));
                let mut r = C::from_polar(1., phase(t0 + T) - phase(t0));
                let s = C::from_polar(1., -2. * TAU * curve * T * T * T);
                let mut z = C::default();
                for v in &lag {
                    z += w * v;
                    w *= r;
                    r *= s;
                }
                let q = z.norm() / energy;
                if b == 0 {
                    linear = linear.max(q);
                }
                if q > peak.0 {
                    peak = (q, z.arg() / (TAU * T), curve);
                }
            }
        }
        if peak.0 > best.0 && peak.0 > 0.6 && peak.0 > 1.17 * linear && peak.2.abs() >= 1.0 {
            best = (peak.0, peak.1);
        }
    }
    // Small errors need no correction. The lag is ambiguous at ±1/(2T).
    (2.5..9.)
        .contains(&best.1.abs())
        .then_some(d.freq + f64::from(best.1))
}
