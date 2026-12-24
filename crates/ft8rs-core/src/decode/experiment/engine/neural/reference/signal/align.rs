// Source: ft8rs 7271a73 decode/experiment/neural/reference/signal.rs via B13 detail.
use super::*;
pub(super) fn parabola(a: f64, b: f64, c: f64) -> f64 {
    let [l, m, r] = [a, b, c].map(|v| v.max(1e-30).ln());
    let curve = 2. * m - l - r;
    if curve > 0. {
        ((r - l) / (2. * curve)).clamp(-0.5, 0.5)
    } else {
        0.
    }
}
impl Search {
    // The phase between symbols of a sync block carries information even
    // when the three blocks see entirely different fading coefficients.
    pub fn align(&self, seed: Peak) -> [Peak; 2] {
        ALIGN.run((self.downsample(seed.f).as_ref().clone(), seed))
    }
    pub(super) fn kernel_align(y: &[C], seed: Peak) -> [Peak; 2] {
        const NF: usize = 51;
        const NT: usize = 25;

        let start = ((seed.dt + 0.5) * 200.).round_ties_even() as i32 - 12;
        let mut grid = [[0f64; NT]; NF];
        for (i, row) in grid.iter_mut().enumerate() {
            let df = (i as f64 - 25.) * 0.1;
            let end = C::from_polar(1., -TAU * df * 0.16);
            for block in BLOCKS {
                let mut sum = [C::default(); NT];
                let mut phase = C::new(1., 0.);
                for (k, &tone) in SYNC.iter().enumerate() {
                    let w = C::from_polar(1., -TAU * (tone as f64 / 32. + df / 200.));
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
        let mut best = [(0, 0, 0f64); 2];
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
                f: seed.f + 0.1 * (i as f64 - 25. + x),
                dt: (start as f64 + j as f64 + t) / 200. - 0.5,
                score: seed.score * if best[0].2 > 0. { v / best[0].2 } else { 0. },
            }
        })
    }
}

impl Search {
    pub fn dense_channel(&self, p: Peak) -> Vec<Peak> {
        DENSE_CHANNEL.run((self.downsample(p.f).as_ref().clone(), p))
    }
    pub(super) fn kernel_dense_channel(y: &[C], p: Peak) -> Vec<Peak> {
        const F: usize = 37;
        const T: usize = 53;

        let start = ((p.dt + 0.5) * 200.).round_ties_even() as i32;
        let mut grid = [[0.; T]; F];
        for (i, row) in grid.iter_mut().enumerate() {
            let df = i as f64 * 0.5 - 9.;
            let mut den = [0f64; T];
            for k in (7..36).chain(43..72) {
                let a = start + k * 32 - 52;
                let mut high = [0f64; T];
                let mut guard = [0f64; T];
                for tone in -1..9 {
                    let w = C::from_polar(1., -TAU * (tone as f64 / 32. + df / 200.));
                    let edge = C::from_polar(1., -TAU * df * 0.16);
                    let sample = |j: i32| y.get(j as usize).copied().unwrap_or_default();
                    let mut v = C::default();
                    for t in (0..32).rev() {
                        v = v * w + sample(a + t)
                    }
                    for t in 0..T {
                        let pow = v.norm_sqr();
                        if tone == -1 || tone == 8 {
                            guard[t] = guard[t].max(pow)
                        } else {
                            high[t] = high[t].max(pow);
                            den[t] += pow
                        }
                        for j in 0..2 {
                            let pos = a + t as i32 * 2 + j;
                            v = (v - sample(pos) + edge * sample(pos + 32)) * w.conj();
                        }
                    }
                }
                for t in 0..T {
                    row[t] += high[t] - guard[t]
                }
            }
            for t in 0..T {
                row[t] *= 8. / den[t].max(1e-24)
            }
        }
        let mut out = Vec::new();
        let mut near = Vec::new();
        let mut far = Vec::new();
        for i in 2..F - 2 {
            for t in 1..T - 1 {
                let v = grid[i][t];
                if v < 3.0
                    || grid[i - 1..=i + 1]
                        .iter()
                        .any(|r| r[t - 1..=t + 1].iter().any(|&x| x > v))
                {
                    continue;
                }
                let df = i as f64 * 0.5 - 9. + 0.5 * parabola(grid[i - 1][t], v, grid[i + 1][t]);
                let dt = t as f64 - 26. + parabola(grid[i][t - 1], v, grid[i][t + 1]);
                let zone = if t.abs_diff(26) <= 12 {
                    &mut near
                } else {
                    &mut far
                };
                zone.push(Peak {
                    origin: p.f,
                    f: p.f + df,
                    dt: (start as f64 + (2. * dt - 1.).round_ties_even()) / 200. - 0.5,
                    score: v,
                });
            }
        }
        for (zone, cap) in [(&mut near, 2), (&mut far, 1)] {
            zone.sort_by(|a, b| b.score.total_cmp(&a.score));
            out.extend(zone.iter().take(cap).copied());
        }
        out
    }
}

pub(super) const ALIGN: Port<(Vec<C>, Peak), [Peak; 2]> = Port::new("align.reference.align");
pub(super) const DENSE_CHANNEL: Port<(Vec<C>, Peak), Vec<Peak>> =
    Port::new("align.reference.dense_channel");
pub(super) fn register(r: &mut Registry) {
    r.add(&ALIGN, "reference.align.v1", |(y, p)| {
        Search::kernel_align(y, *p)
    });
    r.add(&DENSE_CHANNEL, "reference.dense_channel.v1", |(y, p)| {
        Search::kernel_dense_channel(y, *p)
    });
}
