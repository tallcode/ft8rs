//! Additional private residual with a Hann channel estimator. Reuse stable
//! reference waves, with no supplemental subtraction or feedback.
use super::*;
use rustfft::num_complex::Complex32 as C;
use std::sync::OnceLock;
pub(super) fn remove(audio: &mut [f32], row: &StreamDecodedMessage, w: &[C]) {
    let origin = ((0.5 + row.dt) * 12000.).round() as isize;
    let first = (-origin).max(0) as usize;
    let last = ((audio.len() as isize - origin).max(0) as usize).min(w.len());
    if last <= first + 1920 {
        return;
    }
    static TABLE: OnceLock<Vec<(f64, f64)>> = OnceLock::new();
    let phase = TABLE.get_or_init(|| {
        (0..4000)
            .map(|i| (std::f64::consts::TAU * i as f64 / 4000.).sin_cos())
            .collect()
    });
    let x = &mut audio[(first as isize + origin) as usize..(last as isize + origin) as usize];
    // Six-tenths-second fades can change substantially over a frame. Fit a
    // complex gain per sample under a local Hann window (radius 2000 samples).
    let mut moment = [[0f64; 3]; 3];
    let update = |m: &mut [[f64; 3]; 3], j: usize, sample: f32, sign: f64| {
        let z = w[first + j];
        let (r, i) = (z.re as f64, z.im as f64);
        let data = [r * sample as f64, i * sample as f64, r * r + i * i];
        let (si, co) = phase[j % 4000];
        for k in 0..3 {
            let z = data[k] * sign;
            m[k][0] += z;
            m[k][1] += z * si;
            m[k][2] += z * co
        }
    };
    let source = x.to_vec();
    for (j, &sample) in source.iter().take(2000).enumerate() {
        update(&mut moment, j, sample, 1.)
    }
    for i in 0..x.len() {
        if i + 2000 < x.len() {
            update(&mut moment, i + 2000, source[i + 2000], 1.)
        }
        if i > 2000 {
            update(&mut moment, i - 2001, source[i - 2001], -1.)
        }
        let (si, co) = phase[i % 4000];
        let [u, v, norm] = moment.map(|r| r[0] + si * r[1] + co * r[2]);
        x[i] -=
            (2. * (w[i + first].re as f64 * u + w[i + first].im as f64 * v) / norm.max(4.)) as f32;
    }
}
