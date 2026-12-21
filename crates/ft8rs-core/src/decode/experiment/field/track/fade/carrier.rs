use super::*;

// Estimate residual frequency and linear sweep using pilots and noncoherent
// data-tone probabilities. All hypotheses are chosen before any FEC.
pub(super) fn ridge(s: &Spectrum, noise: f64) -> (f64, f64, f64) {
    let z: [C; 79] = std::array::from_fn(|i| {
        let v = if data_index(i).is_none() {
            s[i][pilot_tone(i)]
        } else {
            let mut a = C::default();
            let mut sum = 0.;
            for &q in &s[i] {
                let w = ((q.norm_sqr() / noise).min(12.) * 0.77).exp();
                sum += w;
                a += q * w;
            }
            a / sum
        };
        v / v.norm().max(noise.sqrt() * 3.)
    });
    type Rotations = Vec<[C; 79]>;
    static ROT: OnceLock<(Rotations, Rotations)> = OnceLock::new();
    let (freq, slopes) = ROT.get_or_init(|| {
        let freq = (-34..=34)
            .map(|i| {
                std::array::from_fn(|k| {
                    C::from_polar(1., -TAU * i as f64 * 0.02 * 0.16 * (k as f64 - 39.))
                })
            })
            .collect();
        let slopes = (-12..=12)
            .map(|i| {
                std::array::from_fn(|k| {
                    C::from_polar(
                        1.,
                        -TAU * 0.5 * i as f64 * 0.06 * (0.16 * (k as f64 - 39.)).powi(2) / 12.64,
                    )
                })
            })
            .collect();
        (freq, slopes)
    });
    let mut best = (0., 0., 0.);
    for (j, m) in slopes.iter().enumerate() {
        let x: [C; 79] = std::array::from_fn(|k| z[k] * m[k]);
        for (i, u) in freq.iter().enumerate() {
            let score = x.iter().zip(u).map(|(p, q)| p * q).sum::<C>().norm_sqr();
            if score > best.2 {
                best = ((i as f64 - 34.) * 0.02, (j as f64 - 12.) * 0.06, score);
            }
        }
    }
    let base = best;
    for di in -3..=3 {
        let df = base.0 + 0.004 * di as f64;
        for j in -3..=3 {
            let drift = base.1 + 0.012 * j as f64;
            let score = z
                .iter()
                .enumerate()
                .map(|(k, v)| {
                    let x = (k as f64 - 39.) * 0.16;
                    v * C::from_polar(1., -TAU * (df * x + drift * x * x / 25.28))
                })
                .sum::<C>()
                .norm_sqr();
            if score > best.2 {
                best = (df, drift, score);
            }
        }
    }
    best.2 /= z.map(|x| x.norm_sqr()).iter().sum::<f64>().max(1e-9);
    best
}
