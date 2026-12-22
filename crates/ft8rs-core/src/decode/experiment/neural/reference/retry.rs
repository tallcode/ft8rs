//! Preserve full-slot hits and freeze all histories before
//! revisiting a rejected alternate of a candidate that passed screening.
use super::*;
pub(super) fn adjacent(a: Peak, b: Peak) -> bool {
    (a.f - b.f).abs() <= 3.125 && (a.dt - b.dt).abs() <= 0.04
}
impl Frame<'_> {
    pub(super) fn retry(&self) -> Result<Vec<Hit>, String> {
        let mut pending = Vec::new();
        for &p in self.deferred.iter().rev() {
            if !self.hits.iter().any(|h| h.close(p))
                && !pending
                    .iter()
                    .any(|q: &Peak| (q.f - p.f).abs() < 0.4 && (q.dt - p.dt).abs() < 0.005)
            {
                pending.push(p);
            }
        }
        pending.sort_by(|a, b| b.score.total_cmp(&a.score));
        pending.truncate(128);
        if pending.is_empty() || Instant::now() >= self.deadline {
            return Ok(vec![]);
        }
        let s = self.spectrum();
        let centers = self.net.evaluate(&s, &pending, false)?;
        let mut out = Vec::new();
        let mut check = |t: &Trial| {
            let Some((bits, "BP")) = self.net.blocks.direct(&t.soft, t.ee, true, false) else {
                return;
            };
            let h = Hit::make(t.p, &t.features, (bits, "BP"), 4);
            if !self
                .hits
                .iter()
                .chain(&out)
                .any(|r| r.bits[..77] == h.bits[..77] || ghost(&r.row, &h.row) || r.close(h.p))
            {
                out.push(h);
            }
        };
        let mut weak: Vec<_> = centers.iter().filter(|c| c.ee < 45.).collect();
        weak.sort_by(|a, b| a.ee.total_cmp(&b.ee));
        weak.truncate(16);
        for w in &weak {
            check(w)
        }
        let p: Vec<_> = weak
            .iter()
            .flat_map(|w| {
                post::neighbors(Peak {
                    origin: w.p.f,
                    ..w.p
                })
            })
            .collect();
        if !p.is_empty() && Instant::now() < self.deadline {
            let trials = self.net.evaluate(&s, &p, false)?;
            for (w, nb) in weak.iter().zip(trials.chunks_exact(8)) {
                let best = nb.iter().min_by(|a, b| a.ee.total_cmp(&b.ee)).unwrap();
                if w.ee - best.ee >= 1. {
                    check(best)
                }
            }
        }
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_dimensions_within_one_coarse_step() {
        let p = Peak {
            origin: 0.,
            f: 1000.,
            dt: 0.,
            score: 4.,
        };
        assert!(adjacent(
            p,
            Peak {
                f: 1003.125,
                dt: 0.04,
                ..p
            }
        ));
        assert!(!adjacent(p, Peak { f: 1003.126, ..p }));
        assert!(!adjacent(p, Peak { dt: -0.041, ..p }));
    }
}
