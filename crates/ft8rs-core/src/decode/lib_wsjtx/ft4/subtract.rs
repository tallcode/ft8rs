//! Receive-side reference reconstruction for subtractft4.f90.
use super::{C, COSTAS, GRAY};
use rustfft::FftPlanner;
use std::f32::consts::{LN_2, PI, TAU};

fn reference(code: &[u8], freq: f32) -> Vec<C> {
    let pulse: Vec<_> = (1..=1728)
        .map(|i| {
            let t = (i as f32 - 864.) / 576.;
            let c = PI * (2. / LN_2).sqrt();
            (TAU / 576.) * (0.5 * (libm::erff(c * (t + 0.5)) - libm::erff(c * (t - 0.5))))
        })
        .collect();
    let mut delta = vec![0.; 60480];
    for k in 0..103 {
        let tone = if k % 33 < 4 {
            COSTAS[k / 33][k % 33]
        } else {
            let j = 2 * (k - 4 * (1 + k / 33));
            GRAY[(2 * code[j] + code[j + 1]) as usize]
        };
        for (v, p) in delta[576 * k..].iter_mut().zip(&pulse) {
            *v += p * tone as f32;
        }
    }
    let mut phase = 0.;
    delta
        .into_iter()
        .enumerate()
        .map(|(i, d)| {
            let ramp = if i < 576 {
                0.5 * (1. - (PI * i as f32 / 576.).cos())
            } else if i >= 59904 {
                0.5 * (1. + (PI * (i - 59904) as f32 / 576.).cos())
            } else {
                1.
            };
            let v = C::from_polar(ramp, phase);
            phase = (phase + (d + TAU * freq * (1. / 12000.))) % TAU;
            v
        })
        .collect()
}

pub(crate) fn subtract(
    dd: &mut [f32],
    code: &[u8],
    freq: f32,
    dt: f32,
    planner: &mut FftPlanner<f32>,
) {
    let first = (dt * 12000. + 1. - 576.) as isize - 1;
    let reference = reference(code, freq);
    let n = dd.len();
    let mut amp = vec![C::default(); n];
    for (i, z) in reference.iter().enumerate() {
        if let Some(v) = dd.get((first + i as isize) as usize) {
            amp[i] = z.conj() * v;
        }
    }
    let mut kernel = vec![C::default(); n];
    let window: Vec<_> = (-700..=700)
        .map(|j| (PI * j as f32 / 1400.).cos().powi(2))
        .collect();
    let total = window.iter().sum::<f32>();
    for (i, v) in window.into_iter().enumerate() {
        kernel[(n + i - 701) % n].re = v / total;
    }
    let fft = planner.plan_fft_forward(n);
    fft.process(&mut kernel);
    fft.process(&mut amp);
    for (a, w) in amp.iter_mut().zip(kernel) {
        *a *= w * (1. / n as f32);
    }
    planner.plan_fft_inverse(n).process(&mut amp);
    for (i, z) in reference.iter().enumerate() {
        if let Some(v) = dd.get_mut((first + i as isize) as usize) {
            *v -= 2. * (amp[i] * z).re;
        }
    }
}
