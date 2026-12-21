//! Fit symbol-boundary amplitudes using only observations and Costas tones.
use super::*;

// Keep the initial tone choices unknown. Sync edges are fixed by the protocol.
fn envelope(obs: &[Edges], u: C) -> (Envelope, f64, f64) {
    let mut z: Envelope = std::array::from_fn(|i| {
        let xs = obs[i].map(|v| (v * u).re.clamp(-6., 6.));
        let mut a = 0.;
        let mut b = 0.;
        for x in xs {
            let w = (2.5 * x).exp();
            a += x * w;
            b += w;
        }
        a / b
    });
    for (k, p) in costas_edges() {
        z[k] = (obs[k][p] * u).re.clamp(-1., 5.);
    }
    let avg = z.iter().sum::<f64>() / LEN as f64;
    let res = z.map(|x| x - avg);
    let (slow, conf) = fit_cycle(&res, &[1.; LEN], 4, 33);
    let dep = (1.8 * conf).sqrt().clamp(0.35, 0.91);
    let a = slow.map(|x| 1. + dep * x);
    let slope = res.iter().zip(slow).map(|(v, x)| v * x).sum::<f64>()
        / slow.iter().map(|x| x * x).sum::<f64>().max(1.);
    let r = std::array::from_fn(|i| res[i] - slope * slow[i]);
    let (fast, c2) = fit_cycle(&r, &a, 33, 78);
    let extra = if c2 >= 0.14 {
        (1.8 * c2).sqrt().min(0.65)
    } else {
        0.
    };
    let g: Envelope = std::array::from_fn(|i| a[i] * (1. + extra * fast[i]));
    let norm = (g.iter().map(|x| x * x).sum::<f64>() / LEN as f64).sqrt();
    (g.map(|x| x / norm), conf, c2)
}
fn fit_cycle(x: &Envelope, b: &Envelope, lo: usize, hi: usize) -> (Envelope, f64) {
    static LUT: OnceLock<Vec<[[f64; 2]; LEN]>> = OnceLock::new();
    let tbl = LUT.get_or_init(|| {
        (0..LEN)
            .map(|k| {
                std::array::from_fn(|i| {
                    let (s, c) = (TAU * 0.16 * 0.02 * (i * k) as f64).sin_cos();
                    [s, c]
                })
            })
            .collect()
    });
    let energy = x.iter().map(|t| t * t).sum::<f64>();
    let mut best = 0.;
    let mut y = [0.; LEN];
    for phi in &tbl[lo..hi] {
        let (mut xx, mut xy, mut yy, mut a, mut c) = (0., 0., 0., 0., 0.);
        for i in 0..LEN {
            let p = phi[i][0] * b[i];
            let q = phi[i][1] * b[i];
            xx += p * p;
            xy += p * q;
            yy += q * q;
            a += p * x[i];
            c += q * x[i];
        }
        let det = (xx * yy - xy * xy).max(1e-8);
        let u = (a * yy - c * xy) / det;
        let v = (c * xx - a * xy) / det;
        let val = a * u + c * v;
        if val > best {
            best = val;
            let mag = u.hypot(v).max(1e-7);
            y = std::array::from_fn(|i| (u * phi[i][0] + v * phi[i][1]) / mag);
        }
    }
    (y, best / energy.max(1e-9))
}
fn frozen(obs: &[Edges], g: &Envelope, h: C, noise: f64, df: f64) -> Model {
    let pairs = obs
        .iter()
        .enumerate()
        .map(|(i, z)| {
            let rot = h.conj()
                * (2. * g[i] / noise)
                * C::from_polar(1., -TAU * 0.16 * df * (i as f64 - 38.5));
            std::array::from_fn(|j| {
                std::array::from_fn(|q| (z[j * 8 + q] * rot).re.clamp(-26., 26.).exp())
            })
        })
        .collect();
    Model::Fixed(pairs)
}
// Soft, code-independent estimate of the measured complex signal at each boundary.
pub(super) fn projection(obs: &[Edges], model: &Model) -> [C; LEN] {
    let Model::Fixed(m) = model else {
        unreachable!()
    };
    let mut a = [[0.; 8]; 79];
    a[0][COSTAS[0]] = 1.;
    let mut prior = [[0.; 8]; 79];
    for i in 0..LEN {
        let w = weights(i + 1, &[0.; 174]);
        prior[i + 1] = w;
        a[i + 1] =
            std::array::from_fn(|q| w[q] * (0..8).map(|j| m[i][j][q] * a[i][j]).sum::<f64>());
        normalize_tones(&mut a[i + 1]);
    }
    let mut b = [1.; 8];
    let mut z = [C::default(); LEN];
    for i in (0..LEN).rev() {
        let mut v = [0.; 8];
        let mut mass = 0.;
        for j in 0..8 {
            for q in 0..8 {
                let right = m[i][j][q] * prior[i + 1][q] * b[q];
                v[j] += right;
                let p = a[i][j] * right;
                z[i] += obs[i][8 * j + q] * p;
                mass += p;
            }
        }
        z[i] /= mass;
        normalize_tones(&mut v);
        b = v;
    }
    z
}

pub(super) fn likelihood(model: &Model) -> f64 {
    let Model::Fixed(m) = model else {
        unreachable!()
    };
    let mut a = [0.; 8];
    a[COSTAS[0]] = 1.;
    let mut free = 0.;
    for (i, e) in m.iter().enumerate() {
        let w = weights(i + 1, &[0.; 174]);
        a = std::array::from_fn(|q| w[q] * (0..8).map(|j| e[j][q] * a[j]).sum::<f64>());
        free += normalize_tones(&mut a);
    }
    free
}
pub(super) fn estimate(b: &Band, p: Peak, noise: f64, swing: f64) -> (Model, f64) {
    let mut obs = edges(b, p);
    for (k, row) in obs.iter_mut().enumerate() {
        let x = (k as f64 - 38.5) * 0.16;
        let rot = C::from_polar(1., -TAU * 0.5 * swing * x * x / 12.64);
        for z in row {
            *z *= rot;
        }
    }
    let h = gains(&obs);
    let (mut g, c1, c2) = envelope(&obs, h.conj() / (h.norm() * noise.sqrt()).max(1e-17));
    if c1 < 0.11 {
        g = [1.; LEN];
    }
    let h = costas_edges().map(|(k, q)| g[k] * obs[k][q]).sum::<C>()
        / costas_edges()
            .map(|(k, _)| g[k] * g[k])
            .sum::<f64>()
            .max(1.);
    let h = h / (h.norm() / (2.5 * noise.sqrt())).max(1.);
    let model = frozen(&obs, &g, h, noise, 0.);
    let energy = (likelihood(&model) - h.norm_sqr() / noise * LEN as f64) / LN_2;
    if energy < 32. {
        return (model, energy);
    }
    let mut best = (model, energy);
    let mut angle = h;
    let mut delta = 0.;
    for _ in 0..2 {
        let z = projection(&obs, &best.0);
        let scale = angle.conj() / (angle.norm() * noise.sqrt()).max(1e-17);
        let amp: Envelope = std::array::from_fn(|k| {
            (z[k] * scale * C::from_polar(1., -TAU * delta * 0.16 * (k as f64 - 38.5)))
                .re
                .clamp(-1., 5.)
        });
        let center = amp.iter().sum::<f64>() / LEN as f64;
        let res = amp.map(|x| x - center);
        let (slow, conf) = fit_cycle(&res, &[1.; LEN], 4, 33);
        if c1 >= 0.11 && conf >= 0.12 {
            let depth = (1.45 * conf).sqrt().clamp(0.25, 0.94);
            let slow = slow.map(|x| 1. + depth * x);
            let left = std::array::from_fn(|i| amp[i] - center * slow[i]);
            let (fast, cf) = fit_cycle(&left, &slow, 33, 78);
            let depth2 = if c2 >= 0.11 && cf >= 0.135 {
                (1.65 * cf).sqrt().min(0.76)
            } else {
                0.
            };
            g = std::array::from_fn(|i| slow[i] * (1. + depth2 * fast[i]));
            let norm = (g.iter().map(|x| x * x).sum::<f64>() / LEN as f64).sqrt();
            g = g.map(|x| x / norm);
        }
        let mut high = 0.;
        for n in -6..=6 {
            let df = n as f64 * 0.002;
            let a = z
                .iter()
                .enumerate()
                .map(|(k, v)| v * g[k] * C::from_polar(1., -TAU * 0.16 * df * (k as f64 - 38.5)))
                .sum::<C>()
                / LEN as f64;
            if a.norm_sqr() > high {
                high = a.norm_sqr();
                delta = df;
                angle = a;
            }
        }
        let m = frozen(&obs, &g, angle, noise, delta);
        let energy = (likelihood(&m) - high / noise * LEN as f64) / LN_2;
        if energy <= best.1 {
            break;
        }
        best = (m, energy);
    }
    best
}
