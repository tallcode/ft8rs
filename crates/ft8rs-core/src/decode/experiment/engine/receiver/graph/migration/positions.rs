//! B6.3: B1.3 same-tone position clustering (schedule/recovery.rs).
//! Re-measure nearby coordinates independently of the waveform fit. No
//! floating-point jitter inserted to manufacture multiple observations.
use super::*;
pub(super) struct Cluster {
    word: Tones,
    points: Vec<At>,
    family: &'static str,
}
impl Cluster {
    fn centre(&self) -> At {
        let f = median(self.points.iter().map(|p| p.x.f).collect());
        let dt = median(self.points.iter().map(|p| p.x.dt).collect());
        self.points[0].change(f, dt)
    }
    fn near(&self, x: Fix) -> bool {
        let p = self.points[0].x;
        (p.f - x.f).abs() <= 5. && (p.dt - x.dt).abs() <= 0.15
    }
}
fn collect(groups: &mut Vec<Cluster>, word: Tones, p: At, family: &'static str) -> bool {
    if let Some(g) = groups
        .iter_mut()
        .find(|v| v.family == family && v.word == word && v.near(p.x))
    {
        if g.points.iter().any(|q| q.x.f == p.x.f && q.x.dt == p.x.dt) {
            return false;
        }
        g.points.push(p);
    } else {
        groups.push(Cluster {
            word,
            points: vec![p],
            family,
        });
    }
    true
}
impl Worker<'_, '_, '_> {
    pub(super) fn add_position(&mut self, word: Tones, p: At, family: &'static str) {
        self.trace.matched_positions += 1;
        self.trace.distinct_positions += usize::from(collect(&mut self.pending, word, p, family));
    }
    pub(super) fn locate(&mut self, stage: &'static str) {
        let mut seen = HashSet::new();
        for group in std::mem::take(&mut self.pending)
            .into_iter()
            .filter(|v| v.points.len() >= 2)
        {
            if self.expired() {
                return;
            }
            if self.done.contains(&group.word) {
                continue;
            }
            let at = group.centre();
            let key = (group.word, at.x.f.to_bits(), at.x.dt.to_bits());
            if !seen.insert(key) {
                continue;
            }
            let count = group.points.len();
            let (r, name) = profile::measure(profile::Gate, || {
                refit::recover(self.check, group.word, at.x)
            });
            let retry = matches!(r.status, Outcome::NoWord | Outcome::NoMetric);
            if !self.record(at, stage, name, None, count, r) && retry {
                self.retry(at, group.word, stage, count, None);
            }
        }
    }
    pub(super) fn positions(&mut self) {
        let mut failed = Vec::new();
        for &(word, x) in &self.check.raw_failures {
            if self.done.contains(&word) {
                continue;
            }
            let near = self
                .pool
                .all
                .iter()
                .enumerate()
                .filter(|(_, p)| (p.f - x.f).abs() < 5. && (p.dt - x.dt).abs() < 0.15)
                .min_by(|(_, a), (_, b)| {
                    let d = |p: &Peak| (p.f - x.f).abs() + 40. * (p.dt - x.dt).abs();
                    d(a).total_cmp(&d(b))
                });
            if let Some((i, _)) = near {
                collect(&mut failed, word, At { x, ..self.at(i) }, "initial");
            }
        }
        // First use independently recovered zero-prior local amplitude
        // measurements only. Fall back to the earlier coordinates separately.
        for (at, c, depth) in self.points() {
            if self.expired() {
                return;
            }
            if !failed.iter().any(|v| v.near(at.x)) {
                continue;
            }
            let band = &self.raw.bands[c.band];
            for q in self
                .quick
                .refined(self.raw, self.pool.all[at.obs].index, &c)
                .into_iter()
                .take(depth)
            {
                let p = at.change(q.f, q.dt);
                let Some(input) = profile::measure(profile::Soft, || {
                    Metric::Amp.measure(&band.spectra(q.f, q.dt, 0.), None)
                }) else {
                    continue;
                };
                let Some(cw) = self.check.port.single(Route::Locate, &input) else {
                    continue;
                };
                let Some(row) = self.check.parse(&cw, p.x) else {
                    continue;
                };
                let word = row.tones.unwrap();
                if failed.iter().any(|v| v.word == word && v.near(p.x)) {
                    self.add_position(word, p, "amp");
                }
            }
        }
        self.pending.extend(failed);
        self.locate("cluster");
    }
}

#[cfg(test)]
mod b6_coordinates {
    use super::*;
    #[test]
    fn no_duplicate_votes_or_transitive_drift() {
        let x = Fix {
            f: 500.,
            dt: 0.,
            start: 100,
            band: 3,
        };
        let p = At {
            x,
            group: 2,
            obs: 1,
        };
        let mut gs = vec![];
        assert!(collect(&mut gs, [1; 79], p, "amp"));
        assert!(!collect(&mut gs, [1; 79], p, "amp"));
        assert!(collect(&mut gs, [1; 79], p.change(504., 0.1), "amp"));
        assert!(collect(&mut gs, [1; 79], p.change(508., 0.2), "amp"));
        assert!(collect(&mut gs, [2; 79], p, "amp"));
        assert!(collect(&mut gs, [1; 79], p, "track"));
        assert_eq!(gs.len(), 4);
        assert_eq!(gs[0].points.len(), 2);
        assert_eq!(gs[0].centre().x.f, 504.);
    }
}
