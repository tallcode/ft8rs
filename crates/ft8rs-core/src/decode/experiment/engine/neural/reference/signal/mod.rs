//! Source: ft8rs 7271a73 decode/experiment/neural/reference/signal.rs via B13 detail.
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
pub(super) const FFT: usize = 192_000;
pub(super) const BASE: usize = 3200;
const GRID: f64 = 3.125;
const SYNC: [usize; 7] = [3, 1, 4, 0, 6, 5, 2];
const BLOCKS: [usize; 3] = [0, 36, 72];
pub(super) const FEATURES: usize = 79 * 48;

// B15. Seed center and refined coordinates retain binary64 precision.
// Use this type throughout to avoid lossy host ↔ plugin round trips.
pub(super) use crate::flow::Point as Peak;

pub(super) struct Search {
    baseband: super::super::shared::Band<C>,
    noise: super::noise::Noise,
    norm: f64,
    spectrum: Arc<Vec<C>>,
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
        let spectrum = TRANSFORM.run_arc(audio.to_vec(), 3);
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
            window,
        }
    }
    // At 200 Hz each 160 ms symbol spans 32 complex samples. Keep the
    // 1.5 tone guard on both sides, with a raised cosine across each edge.
    pub(super) fn downsample(&self, f: f64) -> Arc<Vec<C>> {
        let center = (f * 16.).round_ties_even() as usize;
        self.baseband.get(center, || {
            let first = center.saturating_sub(150);
            let end = center + self.window.len() - 150;
            DOWN.run_shared(
                (
                    self.spectrum[first..end].to_vec(),
                    150usize.saturating_sub(center),
                    self.window.clone(),
                ),
                512,
            )
        })
    }
    pub(super) fn extract(&self, p: Peak) -> Features {
        // Mix at the Costas search center. Moving the taper with delta-f would
        // expose a different slice of neighbouring signals to the NN.
        let center = if p.origin > 0. {
            p.origin
        } else {
            (p.f * 16.).round_ties_even() / 16.
        };
        self.extract_iq(p, center, self.downsample(center).as_ref().clone())
    }

    // B15. Entry after the mixer only. Keep frequency, sampling-phase and
    // feature normalization in one implementation for both IQ producers.
    pub(super) fn extract_iq(&self, p: Peak, center: f64, y: Vec<C>) -> Features {
        SOFT.run((p, center, y, self.norm, self.noise.bin(p.f)))
    }
    // B23. Keep the measured gain with frozen IQ. Feature-only replay never
    // uses an SNR estimate, a replacement spectrum or another recording.
    pub(super) fn snapshot_norm(&self) -> f64 {
        self.norm
    }
    pub(super) fn frozen_input(p: Peak, y: Vec<C>, norm: f64) -> Vec<f32> {
        SOFT.run((p, p.origin, y, norm, 0.)).input
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "keep borrowed inputs and mutable receiver state separate"
    )]
    fn extract_components(
        p: Peak,
        center: f64,
        mut y: Vec<C>,
        norm: f64,
        noise: f64,
        forward: &dyn Fft<f64>,
        inverse: &dyn Fft<f64>,
        symbol: &dyn Fft<f64>,
    ) -> Features {
        let mut out: Vec<f32> = Vec::with_capacity(FEATURES);
        {
            let pos = (p.dt + 0.5) * 200.;
            let tau = pos - pos.round_ties_even();
            ramp(&mut y, -TAU * (p.f - center) / 200., 0);
            if tau.abs() > 1e-6 {
                forward.process(&mut y);
                let (a, b) = y.split_at_mut(BASE / 2);
                ramp(a, TAU * tau / BASE as f64, 0);
                ramp(b, TAU * tau / BASE as f64, -(BASE as i32) / 2);
                inverse.process(&mut y);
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
            symbol.process(&mut frame);
            for t in 0..8 {
                powers[k as usize][t] = frame[2 * t].norm_sqr() / 32.;
            }
            let bins = frame[60..].iter().chain(&frame[..20]);
            let re = bins.clone().map(|z| (z.re * norm) as f32);
            let im = bins.map(|z| (z.im * norm) as f32);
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
            noise,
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
mod align;
mod scan;
pub(super) use scan::scan;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn log_interpolation() {
        let f = |x: f64| (-(x - 0.2).powi(2)).exp();
        assert!((align::parabola(f(-1.), f(0.), f(1.)) - 0.2).abs() < 1e-12)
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

use crate::foundation::{Port, Registry};
const TRANSFORM: Port<Vec<f64>, Vec<C>> = Port::new("spectrum.reference.fft");
const DOWN: Port<(Vec<C>, usize, Vec<f64>), Vec<C>> = Port::new("down.reference");
fn register_common(r: &mut Registry) {
    r.add(&TRANSFORM, "reference.fft192.v1", |audio| {
        let mut plan = FftPlanner::new();
        let mut spectrum = vec![C::default(); FFT];
        for (z, &a) in spectrum.iter_mut().zip(audio.iter().take(FRAME)) {
            z.re = a;
        }
        plan.plan_fft_forward(FFT).process(&mut spectrum);

        spectrum
    });
    r.add(&DOWN, "reference.baseband.v1", |(slice, offset, window)| {
        let mut y = vec![C::default(); BASE];
        for (j, x) in slice.iter().enumerate() {
            let i = j + offset;
            y[(i + BASE - 150) % BASE] = *x * window[i];
        }
        crate::live::fixed_fft!(f64, plan_fft_inverse, BASE).process(&mut y);
        y
    });
}

crate::foundation::wire::fields!(Features, input, powers, noise);
const SOFT: Port<(Peak, f64, Vec<C>, f64, f64), Features> = Port::new("soft.reference");
pub(super) fn register(r: &mut Registry) {
    register_common(r);
    scan::register(r);
    align::register(r);
    r.add(
        &SOFT,
        "reference.features.v1",
        |(p, center, y, norm, noise)| {
            Search::extract_components(
                *p,
                *center,
                y.clone(),
                *norm,
                *noise,
                &*crate::live::fixed_fft!(f64, plan_fft_forward, BASE),
                &*crate::live::fixed_fft!(f64, plan_fft_inverse, BASE),
                &*crate::live::fixed_fft!(f64, plan_fft_forward, 64),
            )
        },
    );
}
