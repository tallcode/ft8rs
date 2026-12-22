//! The tail stages each consume the residual left by their predecessor.
//! Only a change in accepted decodes invalidates the baseband cache.
use super::*;
use crate::decode::encode174_91::encode174_91;
pub(super) fn neighbors(p: Peak) -> [Peak; 8] {
    let dt = (p.dt * 200.).round_ties_even() / 200.;
    [
        (-1, -1),
        (-1, 0),
        (-1, 1),
        (0, -1),
        (0, 1),
        (1, -1),
        (1, 0),
        (1, 1),
    ]
    .map(|(x, y)| Peak {
        f: p.f + x as f64 * 0.4,
        dt: dt + y as f64 / 200.,
        ..p
    })
}
fn nearest(frame: &[Weak], p: Peak) -> Option<&Weak> {
    let mut best = None;
    let mut dist = f64::INFINITY;
    for w in frame {
        let df = (p.f - w.p.f).abs() / 2.5;
        let dt = (p.dt - w.p.dt).abs() / 0.12;
        let d = df * df + dt * dt;
        if df <= 1. && dt <= 1. && d < dist {
            dist = d;
            best = Some(w)
        }
    }
    best
}
fn prior77(b: &Word) -> [u8; 77] {
    b[..77].try_into().unwrap()
}
fn chase_support(y: &[f32], w: &Word) -> (f64, f64) {
    let rho = fec::agreement(y, w);
    let alt = if matches!(fec::value(&w[74..77]), 1 | 2) {
        repeat::choices(&[prior77(w)])
            .into_iter()
            .skip(1)
            .map(|b| fec::agreement(y, &b))
            .reduce(f64::max)
            .unwrap_or(0.35)
    } else {
        0.35
    };
    (rho, rho - alt)
}
struct Station {
    codes: Vec<[u8; 77]>,
    centers: Vec<Peak>,
}
impl Frame<'_> {
    pub(super) fn post(&mut self) -> Result<(), String> {
        let mut cache = None;
        for stage in ["cochannel", "refine", "chase", "repeat"] {
            if Instant::now() >= self.deadline {
                break;
            }
            if match stage {
                "cochannel" => self.hits.is_empty(),
                "refine" => self.fail.is_empty(),
                "chase" => self.fail.is_empty() || self.previous.is_empty(),
                _ => self.prior.is_empty(),
            } {
                continue;
            }
            let from = self.hits.len();
            let s = cache.get_or_insert_with(|| self.spectrum());
            match stage {
                "cochannel" => self.cc(s)?,
                "refine" => self.refine(s)?,
                "chase" => self.chase(s),
                _ => self.repeat(s)?,
            };
            if self.hits.len() != from {
                self.subtract(from);
                cache = None;
            }
        }
        Ok(())
    }
    fn unseen(&self, b: &Word) -> bool {
        self.hits.len() < 512 && !self.hits.iter().any(|h| h.bits == *b)
    }
    fn add(&mut self, h: Hit) -> bool {
        if !self.unseen(&h.bits) || self.hits.iter().any(|k| ghost(&h.row, &k.row)) {
            return false;
        }
        self.hits.push(h);
        true
    }
    fn cc(&mut self, s: &Search) -> Result<(), String> {
        let peaks: Vec<_> = self.net.dsp.install(|| {
            self.hits
                .par_iter()
                .map(|h| s.dense_channel(h.p))
                .collect::<Vec<_>>()
                .into_iter()
                .flatten()
                .collect()
        });
        let centers = self.net.evaluate(s, &peaks, false)?;
        let retry: Vec<_> = centers
            .iter()
            .filter(|t| t.ee < 66.)
            .flat_map(|t| neighbors(t.p))
            .collect();
        let around = self.net.evaluate(s, &retry, false)?;
        let mut it = around.into_iter();
        let mut jobs = vec![];
        for (i, t) in centers.into_iter().enumerate() {
            let expand = t.ee < 66.;
            jobs.push((i, t));
            if expand {
                jobs.extend(it.by_ref().take(8).map(|t| (i, t)))
            }
        }
        let answers: Vec<_> = self.net.dsp.install(|| {
            jobs.par_iter()
                .map(|(_, t)| self.net.blocks.direct(&t.soft, t.ee, true, false))
                .collect()
        });
        let mut last = None;
        for ((i, t), a) in jobs.into_iter().zip(answers) {
            if last == Some(i) {
                continue;
            }
            if let Some(d) = a {
                if self.add(Hit::make(t.p, &t.features, d, 4)) {
                    last = Some(i)
                }
            }
        }
        Ok(())
    }
    fn refine(&mut self, s: &Search) -> Result<(), String> {
        let mut chosen: Vec<Weak> = vec![];
        for w in self.failed() {
            if w.ee >= 45. || chosen.len() == 64 {
                break;
            }
            if !chosen
                .iter()
                .any(|a| (a.p.f - w.p.f).abs() < 1.5 && (a.p.dt - w.p.dt).abs() < 0.04)
            {
                chosen.push(w)
            }
        }
        let peaks: Vec<_> = chosen
            .iter()
            .flat_map(|w| {
                neighbors(Peak {
                    origin: w.p.f,
                    ..w.p
                })
            })
            .collect();
        let trials = self.net.evaluate(s, &peaks, false)?;
        for (seed, group) in chosen.iter().zip(trials.chunks_exact(8)) {
            let t = group.iter().min_by(|a, b| a.ee.total_cmp(&b.ee)).unwrap();
            if seed.ee - t.ee < 1. {
                continue;
            }
            if let Some(d) = self.net.blocks.direct(&t.soft, t.ee, true, false) {
                self.add(Hit::make(t.p, &t.features, d, 4));
            }
        }
        Ok(())
    }
    fn chase(&mut self, s: &Search) {
        for w in self.failed() {
            let prior: Vec<_> = self
                .previous
                .iter()
                .filter_map(|h| nearest(h, w.p))
                .collect();
            if prior.is_empty() {
                continue;
            }
            let combinations = if prior.len() == 2 { 3 } else { 1 };
            for mask in 1..=combinations {
                let selected: Vec<_> = prior
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| mask & (1 << i) != 0)
                    .map(|(_, t)| *t)
                    .collect();
                let mut y: Vec<_> = w.soft.iter().map(|v| v.clamp(-4., 4.)).collect();
                for t in &selected {
                    for (z, v) in y.iter_mut().zip(&t.soft) {
                        *z += v.clamp(-4., 4.)
                    }
                }
                let Some(d) = self.net.blocks.direct(&y, fec::errors(&y), false, true) else {
                    continue;
                };
                if !self.unseen(&d.0) || self.hits.iter().any(|h| repeat::same(&h.bits, &d.0)) {
                    continue;
                }
                let (rho, margin) = chase_support(&w.soft, &d.0);
                let old = selected
                    .iter()
                    .map(|t| fec::agreement(&t.soft, &d.0))
                    .fold(-1., f64::max);
                if rho < 0.30 || margin < 0.05 || old < 0.20 {
                    continue;
                }
                let fixed = Peak {
                    f: w.p.f,
                    origin: w.p.f,
                    dt: (w.p.dt * 200.).round_ties_even() / 200.,
                    score: 0.,
                };
                let hit = Hit::make(w.p, &s.extract(fixed), d, 4);
                if self.add(hit) {
                    break;
                }
            }
        }
    }
    fn repeat(&mut self, s: &Search) -> Result<(), String> {
        let mut groups: Vec<Station> = vec![];
        for h in &self.prior {
            let b = &h.bits;
            if !matches!(fec::value(&b[74..77]), 1 | 2 | 4)
                || !self.unseen(b)
                || self.hits.iter().any(|k| repeat::same(b, &k.bits))
            {
                continue;
            }
            let i = groups
                .iter()
                .position(|g| repeat::same(&g.codes[0], b))
                .unwrap_or_else(|| {
                    groups.push(Station {
                        codes: vec![],
                        centers: vec![],
                    });
                    groups.len() - 1
                });
            let g = &mut groups[i];
            let code = prior77(b);
            if g.codes.len() < 64 && !g.codes.contains(&code) {
                g.codes.push(code)
            }
            if g.centers.len() < 2
                && !g
                    .centers
                    .iter()
                    .any(|q| (h.p.f - q.f).abs() < 1. && (h.p.dt - q.dt).abs() < 0.05)
            {
                g.centers.push(Peak { score: 1., ..h.p })
            }
        }
        let candidates: Vec<_> = self.net.dsp.install(|| {
            groups
                .par_iter()
                .map(|g| {
                    let peaks: Vec<_> = g
                        .centers
                        .iter()
                        .flat_map(|&p| s.align(p))
                        .filter(|p| p.score > 0.)
                        .collect();
                    (repeat::choices(&g.codes), peaks)
                })
                .collect()
        });
        let peaks: Vec<_> = candidates
            .iter()
            .flat_map(|(_, p)| p.iter().copied())
            .collect();
        let trials = self.net.evaluate(s, &peaks, false)?;
        let mut it = trials.into_iter();
        for (g, (words, locs)) in groups.iter().zip(candidates) {
            let mut best = -2.;
            let mut winner = None;
            for t in it.by_ref().take(locs.len()) {
                let mut scores = words
                    .iter()
                    .enumerate()
                    .map(|(i, w)| (i, fec::agreement(&t.soft, w)))
                    .collect::<Vec<_>>();
                scores.sort_by(|a, b| b.1.total_cmp(&a.1));
                let (k, v) = scores[0];
                let mut runner = scores.get(1).map_or(0.35, |r| r.1);
                if fec::value(&words[0][74..77]) == 4 {
                    runner = runner.max(0.35)
                }
                if v > best {
                    best = v;
                    winner = Some((k, v - runner, t))
                }
            }
            let Some((k, gap, t)) = winner else { continue };
            let known = k < g.codes.len();
            let (rho, min_gap) = if known { (0.40, 0.15) } else { (0.55, 0.20) };
            let w = words[k];
            if best < rho
                || gap < min_gap
                || !self.unseen(&w)
                || encode174_91(&w[..77]) != w[..]
                || unpack77(&w[..77], None).is_none()
            {
                continue;
            }
            let h = Hit::make(t.p, &t.features, (w, "REPEAT"), 4);
            self.hits.push(h);
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn weak(f: f64, dt: f64) -> Weak {
        Weak {
            p: Peak {
                f,
                dt,
                origin: 0.,
                score: 1.,
            },
            ee: 31.,
            key: ((0, 0, false), 0),
            soft: vec![],
        }
    }
    #[test]
    fn nearest_is_joint_in_frequency_and_time() {
        let target = weak(1500., 0.);
        let earlier = [weak(1503., 0.), weak(1500., 0.1), weak(1501., 0.01)];
        assert_eq!(nearest(&earlier, target.p).unwrap().p.f, 1501.);
        assert!(nearest(&earlier[..1], target.p).is_none());
    }
    #[test]
    fn no_center_in_refinement() {
        let p = weak(1500., 0.).p;
        let v = neighbors(p);
        assert_eq!(v.len(), 8);
        assert!(v.iter().all(|q| q.dt != 0. || q.f != 1500.));
    }
}
