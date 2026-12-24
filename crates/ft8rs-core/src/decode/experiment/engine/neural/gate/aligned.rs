//! B26 port from ft8rs 7271a73 experiment/neural/gate/aligned.rs (ft8-nn v5).
//! Independent wide-time Costas acquisition and v5 symbol spectra.
use rustfft::num_complex::Complex32 as C;
use std::f32::consts::TAU;

const BASE: usize = 3200;
const SYNC: [usize; 7] = [3, 1, 4, 0, 6, 5, 2];
const BLOCKS: [usize; 3] = [0, 36, 72];

#[derive(Clone, Copy)]
pub(super) struct Peak {
    pub origin: f32,
    pub f: f32,
    pub dt: f32,
    pub score: f32,
}

pub(super) struct Search<'a> {
    stable: &'a super::signal::Search,
}
fn ramp(x: &mut [C], angle: f32, index: i32) {
    let step = C::from_polar(1., angle);
    for (block, part) in x.chunks_mut(64).enumerate() {
        let mut z = C::from_polar(1., angle * (index + 64 * block as i32) as f32);
        for a in part {
            *a *= z;
            z *= step;
        }
    }
}
impl<'a> Search<'a> {
    pub(super) fn from_stable(stable: &'a super::signal::Search) -> Self {
        Self { stable }
    }
    pub(super) fn extract(&self, p: Peak, out: &mut Vec<f32>, precise: bool) {
        // Mix at the Costas search center. Moving the taper with delta-f would
        // expose a different slice of neighbouring signals to the NN.
        let center = if p.origin > 0. {
            p.origin
        } else {
            (p.f * 16.).round_ties_even() / 16.
        };
        let y = self.stable.downsample(center).as_ref().clone();
        out.extend(
            super::signal::SOFT
                .call((y, p, center, precise), Some("gate.coherent.v1"))
                .0,
        );
    }
    pub(super) fn features(mut y: Vec<C>, p: Peak, center: f32, precise: bool) -> Vec<f32> {
        let symbol = crate::live::fixed_fft!(f32, plan_fft_forward, 64);
        let mut out = Vec::with_capacity(79 * 48);
        if precise {
            let pos = (p.dt + 0.5) * 200.;
            let tau = pos - pos.round_ties_even();
            ramp(&mut y, -TAU * (p.f - center) / 200., 0);
            if tau.abs() > 1e-6 {
                crate::live::fixed_fft!(f32, plan_fft_forward, BASE).process(&mut y);
                let (a, b) = y.split_at_mut(BASE / 2);
                ramp(a, TAU * tau / BASE as f32, 0);
                ramp(b, TAU * tau / BASE as f32, -(BASE as i32) / 2);
                crate::live::fixed_fft!(f32, plan_fft_inverse, BASE).process(&mut y);
                // Constant IFFT gain cancels in median normalization.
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

fn parabola(a: f32, b: f32, c: f32) -> f32 {
    if b > a && b > c {
        (0.5 * (c - a) / (2. * b - a - c)).clamp(-0.5, 0.5)
    } else {
        0.
    }
}

impl Search<'_> {
    // The phase between symbols of a sync block carries information even
    // when the three blocks see entirely different fading coefficients.
    pub(super) fn align(&self, seed: Peak) -> [Peak; 2] {
        super::signal::ALIGN
            .call(
                (self.stable.downsample(seed.f).as_ref().clone(), seed),
                Some("gate.coherent_align.v1"),
            )
            .0
    }
    pub(super) fn kernel_align(y: &[C], seed: Peak) -> [Peak; 2] {
        const NF: usize = 51;
        const NT: usize = 25;

        let start = ((seed.dt + 0.5) * 200.).round() as i32 - 12;
        let mut grid = [[0f32; NT]; NF];
        for (i, row) in grid.iter_mut().enumerate() {
            let df = (i as f32 - 25.) * 0.1;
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
                let local = grid[i.saturating_sub(3)..=(i + 3).min(NF - 1)]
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
                origin: seed.f,
                f: seed.f + 0.1 * (i as f32 - 25. + x),
                dt: (start as f32 + j as f32 + t) / 200. - 0.5,
                score: seed.score * if best[0].2 > 0. { v / best[0].2 } else { 0. },
            }
        })
    }
}
