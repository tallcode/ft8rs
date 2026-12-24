//! B2.1. Adapted from our exp receiver.rs::metrics(block,"amp") and
//! bessel_maxima at ft8rs 7271a73. Reuse symbol prefix sums and one
//! reduction workspace. Trace rechecks against the original implementation.
use super::{
    super::super::{bessel_maxima, Spectrum, C, GRAY},
    SoftFrame,
};

pub(in super::super) fn block(s: &Spectrum, width: usize) -> SoftFrame {
    assert!((2..=3).contains(&width));
    let mut out = [0.; 174];
    let mut path = [C::default(); 512];
    let mut scores = [0.; 512];
    let mut scratch = Vec::with_capacity(256);
    let mut maxima = [0.; 18];
    for (half, base) in [7, 43].into_iter().enumerate() {
        for first in (0..29).step_by(width) {
            let size = (29 - first).min(width);
            path[0] = C::default();
            let mut n = 1;
            for j in 0..size {
                for a in (0..n).rev() {
                    let sum = path[a];
                    for (word, &q) in GRAY.iter().enumerate() {
                        path[a * 8 + word] = sum + s[base + first + j][q];
                    }
                }
                n *= 8;
            }
            for (val, z) in scores[..n].iter_mut().zip(&path) {
                *val = z.norm();
            }
            bessel_maxima(&scores[..n], &mut maxima[..size * 6], &mut scratch);
            for bit in 0..size * 3 {
                out[half * 87 + first * 3 + bit] = maxima[bit * 2 + 1] - maxima[bit * 2];
            }
        }
    }
    let mean = out.iter().sum::<f64>() / 174.;
    let sd = (out.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / 174.)
        .sqrt()
        .max(1e-12);
    for v in &mut out {
        *v = *v / sd * 2.83;
    }
    SoftFrame(out)
}
