//! Joint slow and fast amplitude modulation for nearly stationary carriers.
use super::*;

use envelope::{likelihood, projection};

#[derive(Clone, Copy)]
struct Cycle {
    rate: f64,
    depth: f64,
    arg: f64,
    fit: f64,
}
impl Cycle {
    fn at(self, t: f64) -> f64 {
        1. + self.depth * (TAU * self.rate * t + self.arg).sin()
    }
    fn flat() -> Self {
        Self {
            rate: 0.,
            depth: 0.,
            arg: 0.,
            fit: 0.,
        }
    }
}
// Regress the residual on the modulated sine and cosine with a free
// intercept. Do not divide by samples at a deep fade.
fn factor(z: &Envelope, other: Cycle, lo: usize, hi: usize) -> Cycle {
    static BASIS: OnceLock<Vec<[[f64; 2]; LEN]>> = OnceLock::new();
    let tbl = BASIS.get_or_init(|| {
        (0..161)
            .map(|j| {
                std::array::from_fn(|k| {
                    let (s, c) = (TAU * 0.01 * j as f64 * 0.16 * (k as f64 - 38.5)).sin_cos();
                    [s, c]
                })
            })
            .collect()
    });
    let w: Envelope = std::array::from_fn(|k| other.at(0.16 * (k as f64 - 38.5)));
    let mass = w.iter().map(|x| x * x).sum::<f64>();
    let mid = w.iter().zip(z).map(|(x, y)| x * y).sum::<f64>() / mass;
    let r: Envelope = std::array::from_fn(|k| z[k] - mid * w[k]);
    let var = r.iter().map(|x| x * x).sum::<f64>().max(1e-12);
    let mut best = Cycle::flat();
    let consider = |best: &mut Cycle, rate: f64, basis: &[[f64; 2]; LEN]| {
        let mut a = 0.;
        let mut b = 0.;
        let mut xx = 0.;
        let mut xy = 0.;
        let mut yy = 0.;
        let mut x = 0.;
        let mut y = 0.;
        for k in 0..LEN {
            let s = basis[k][0] * w[k];
            let c = basis[k][1] * w[k];
            x += s * w[k];
            y += c * w[k];
            xx += s * s;
            xy += s * c;
            yy += c * c;
            a += s * r[k];
            b += c * r[k];
        }
        xx -= x * x / mass;
        xy -= x * y / mass;
        yy -= y * y / mass;
        let den = (xx * yy - xy * xy).max(1.0e-10);
        let u = (a * yy - b * xy) / den;
        let v = (b * xx - a * xy) / den;
        let fit = (a * u + b * v) / var;
        let mu = mid - (u * x + v * y) / mass;
        if fit > best.fit && mu > 0. {
            *best = Cycle {
                fit,
                rate,
                depth: (u.hypot(v) / mu).min(0.98),
                arg: v.atan2(u),
            };
        }
    };
    for (i, basis) in tbl.iter().enumerate().take(hi + 1).skip(lo) {
        consider(&mut best, i as f64 * 0.01, basis);
    }
    if best.fit > 0.10 {
        let center = best.rate;
        for d in [-0.004, -0.002, 0.002, 0.004] {
            let rate = center + d;
            let basis = std::array::from_fn(|k| {
                let (s, c) = (TAU * rate * 0.16 * (k as f64 - 38.5)).sin_cos();
                [s, c]
            });
            consider(&mut best, rate, &basis);
        }
    }
    best
}

pub(super) struct Fit {
    pub model: Model,
    pub energy: f64,
    slow: Cycle,
    fast: Cycle,
}
impl Fit {
    pub fn can_refine(&self) -> bool {
        self.slow.depth >= 0.5 && self.fast.depth >= 0.30 && self.fast.fit >= 0.12
    }
}

pub(super) fn fit(
    b: &Band,
    p: Peak,
    noise: f64,
    model: &Model,
    swing: f64,
    deadline: Instant,
) -> Option<Fit> {
    // Steady carrier arm. The joint search sometimes trades AM sidebands for apparent drift.
    if swing.abs() > 0.095 {
        return None;
    }
    let noise = 1.10 * noise;
    let y = mixed(b, p);
    let raw = mixed_edges(&y, p.dt);
    let mut z = projection(&raw, model);
    let mut fast = Cycle::flat();
    let mut best = None;
    let mut top = 0.;
    let (start, offset) = coords(p.dt);
    let refs = &patterns()[offset];
    for pass in 0..5 {
        if Instant::now() >= deadline {
            break;
        }
        let phase = z.iter().copied().sum::<C>();
        let amp = z.map(|x| (x * phase.conj()).re / (phase.norm() * noise.sqrt()).max(1.0e-17));
        let mut slow = factor(&amp, fast, 8, 65);
        if slow.fit < 0.10 || slow.depth < 0.32 {
            break;
        }
        fast = factor(&amp, slow, 66, 155);
        if fast.fit < 0.075 || fast.depth < 0.23 {
            break;
        }
        slow = factor(&amp, fast, 8, 65);
        // Regularize noisy AM depth separately from rate; use only on modulated peaks.
        if slow.depth < 0.46 || fast.depth < 0.26 {
            break;
        }
        slow.depth = 0.36 * slow.depth + 0.64 * 0.85;
        fast.depth = 0.36 * fast.depth + 0.64 * 0.62;
        let g: Envelope = std::array::from_fn(|i| {
            let t = (i as f64 - 38.5) * 0.16;
            slow.at(t) * fast.at(t)
        });
        let mut mx = 0.;
        let mut h = C::default();
        let mut df = 0.;
        for n in -12..=12 {
            let d = n as f64 * 0.001;
            let u = z
                .iter()
                .enumerate()
                .map(|(k, v)| v * g[k] * C::from_polar(1., -TAU * d * 0.16 * (k as f64 - 38.5)))
                .sum::<C>();
            if u.norm_sqr() > mx {
                mx = u.norm_sqr();
                h = u;
                df = d;
            }
        }
        h /= g.iter().map(|u| u * u).sum::<f64>().max(1.);
        let mut power = 0.;
        let mut edges = Vec::with_capacity(LEN);
        for k in 0..LEN {
            let seg: [C; 32] = std::array::from_fn(|j| {
                let t = (k as f64 - 38.5) * 0.16 + (j as f64 - 16.) * 0.005;
                let u = h * slow.at(t) * fast.at(t) * C::from_polar(1., TAU * df * t);
                power += u.norm_sqr() / 32.;
                y[start + 16 + k * 32 + j] * u.conj() * (2. / noise)
            });
            edges.push(std::array::from_fn(|a| {
                std::array::from_fn(|q| dot(&seg, &refs[8 * a + q]).re.clamp(-70., 70.).exp())
            }));
        }
        let m = Model::Fixed(edges);
        let ev = (likelihood(&m) - power / noise) / LN_2;
        if ev <= top {
            break;
        }
        top = ev;
        if pass < 4 {
            z = projection(&raw, &m);
        }
        best = Some(Fit {
            model: m,
            energy: ev,
            slow,
            fast,
        });
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_either_rate_during_deep_fades() {
        let slow = Cycle {
            rate: 0.32,
            depth: 0.96,
            arg: 0.7,
            fit: 1.,
        };
        let fast = Cycle {
            rate: 1.12,
            depth: 0.56,
            arg: -1.1,
            fit: 1.,
        };
        let amplitude = std::array::from_fn(|i| {
            let t = (i as f64 - 38.5) * 0.16;
            slow.at(t) * fast.at(t)
        });
        for (expected, fit) in [
            (slow, factor(&amplitude, fast, 8, 65)),
            (fast, factor(&amplitude, slow, 66, 155)),
        ] {
            assert!((expected.rate - fit.rate).abs() < 1e-9);
            assert!((expected.depth - fit.depth).abs() < 1e-9);
            assert!((expected.arg - fit.arg).abs() < 1e-9);
            assert!(fit.fit > 0.999);
        }
        assert_eq!(factor(&[1.; LEN], Cycle::flat(), 8, 65).fit, 0.);
    }
}
