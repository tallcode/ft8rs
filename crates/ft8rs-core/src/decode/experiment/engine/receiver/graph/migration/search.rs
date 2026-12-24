//! B6.4: use the shared B2.4 peak lists, including individual time
//! maxima. Receiver::refine, Field::refine_peak and B2's scoring helpers
//! are called directly. No old receiver calls or old receiver outcomes.
use super::*;
#[derive(Clone, Copy)]
struct Item {
    at: At,
    merit: f64,
    hi: usize,
    cohort: usize,
    ci: usize,
}

impl Worker<'_, '_, '_> {
    // Source::B's index spans the three immutable raw lists. Do not
    // reconstruct c.band by rounding the frequency of a group leader.
    pub(super) fn points(&self) -> Vec<(At, Candidate, usize)> {
        let [tail, time] = self.raw.extra();
        let main = self.raw.main.len();
        let end = main + tail.len();
        self.pool
            .all
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                if p.src != Source::B {
                    return None;
                }
                let k = p.index;
                let (c, depth) = if k < main {
                    (&self.raw.main[k], 4)
                } else if k < end {
                    if k - main >= 64 {
                        return None;
                    }
                    (&tail[k - main], 2)
                } else {
                    let j = k - end;
                    if j >= 48 {
                        return None;
                    }
                    (&time[j], if j < 16 { 2 } else { 1 })
                };
                assert_eq!((c.f, c.dt), (p.f, p.dt));
                let mut at = self.at(i);
                at.x.band = c.band;
                Some((at, c.clone(), depth))
            })
            .collect()
    }
    fn near_hit(&mut self, x: Fix) -> bool {
        match self.mask.occupied(x, self.check) {
            Some(hit) => hit,
            None => {
                self.trace.timeout = true;
                false
            }
        }
    }
    // As in verify/retry.rs, offset hits must reacquire the very same
    // codeword using the named channel at the final fitted coordinates.
    fn confirm_offset(&self, method: &str, tones: Tones, f: f64, dt: f64) -> bool {
        let band = profile::measure(profile::Down, || {
            Band::from_fft(&self.raw.view.spectrum, f + 22., self.raw.view.observed)
        });
        let _timer = profile::enter(profile::Soft);
        let spectrum = band.spectra(f, dt, 0.);
        if spectrum.observed.iter().any(|&n| n != 32) {
            return false;
        }
        let Some(word) = super::super::native::codeword(&tones) else {
            return false;
        };
        local::phase_bits(&spectrum).into_iter().any(|(s, id)| {
            id == method
                && Soft::new(s.0)
                    .and_then(|v| self.check.port.single(Route::Offset, &v))
                    .as_ref()
                    == Some(&word)
        })
    }
    fn attempt(&mut self, at: At, stage: &'static str, id: &'static str, v: &Soft) -> bool {
        if self.expired() {
            return false;
        }
        let before = self.check.raw_failures.len();
        let mut result = self.check.attempt(
            Route::Search,
            v,
            at.x,
            self.quick.plan.chain(Route::Search).one(),
        );
        if let Some(row) = result.message.as_ref() {
            // A phase tracker can lock on a data-only peak in overlapping
            // signals. Require the blind word again at its final RF position
            // when the Costas contribution is weak. No new independent vote.
            let recheck = stage == "offset"
                || (stage == "track" && super::super::fec::weak_pilots(result.support));
            if recheck && !self.confirm_offset(id, row.itone, row.freq, row.dt) {
                result.status = Outcome::Unsupported;
                self.add_position(row.itone, at, "track");
                result.message = None;
            }
        } else if self.check.raw_failures.len() > before {
            let word = self.check.raw_failures.last().unwrap().0;
            let family = match stage {
                "track" | "offset" => "track",
                "blend" => "blend",
                "multi" => "multi",
                _ => "amp",
            };
            if !self.done.contains(&word) {
                self.add_position(word, at, family);
            }
        }
        self.record(at, stage, id, Some(v.id), 1, result)
    }
    fn map(&mut self, at: At, mapper: Mapper, stage: &'static str) -> bool {
        if self.expired() {
            return false;
        }
        // The early Double uses the exact same Front::Local and block()
        // as plugins::multi. Keep the second mapper when the first fails.
        if stage == "multi" {
            if let Some(v) = self.quick.saved_double(at.x) {
                if self.attempt(at, stage, "Double", &v) {
                    return true;
                }
                let band = self.t.cached_receive(at.x, Front::Local);
                let v = profile::measure(profile::Soft, || {
                    Metric::Triple.measure(&band.for_local().spectra(0., at.x.dt, 0.), None)
                });
                return v.is_some_and(|v| self.attempt(at, stage, "Triple", &v));
            }
        }
        let band = self.t.cached_receive(at.x, Front::Local);
        let mut vectors = Vec::with_capacity(3);
        let input = Input {
            band: &band,
            peak: self.pool.all[at.obs],
            target: self.t,
            native: None,
        };
        mapper.apply(input, |id, v| {
            if let Some(x) = v {
                vectors.push((id, x))
            }
        });
        vectors
            .into_iter()
            .any(|(id, v)| self.attempt(at, stage, id, &v))
    }
    fn track(&mut self, item: Item) {
        let a = item.at;
        if !full_frame(a.x.dt) {
            return;
        }
        let b = &self.raw.bands[a.x.band];
        let p = profile::measure(profile::Align, || {
            field::refine_peak(
                b,
                field::Peak {
                    f: a.x.f,
                    dt: a.x.dt,
                    band: a.x.band,
                    score: item.merit,
                },
            )
        });
        if (p.score.is_nan() || p.score <= 0.) || !(200.0..=3000.).contains(&p.f) {
            return;
        }
        let at = a.change(p.f, p.dt);
        let failed_before = self.check.raw_failures.len();
        if self.map(at, Family::Track.mapper(), "track") || item.merit < 76. {
            return;
        }
        self.trace.offset_candidates += 1;
        if self.quick.plan.search.adaptive_offsets {
            // Preserve every failed waveform opportunity. For lower-ranked
            // NoWord observations require nearby synchronization before
            // spending four additional probes. AGC and JTDX form one family.
            let origin = self.pool.all[a.obs];
            let mut sources = 0u8;
            for &i in &self.pool.groups[a.group] {
                let p = self.pool.all[i];
                if (p.f - origin.f).abs() <= 1.5625 && (p.dt - origin.dt).abs() <= 0.080 {
                    sources |= match p.src {
                        Source::B => 1,
                        Source::Exp => 2,
                        Source::Plus => 4,
                        Source::Jtdx | Source::Agc => 8,
                    };
                }
            }
            if !offsets_allowed(
                self.trace.offset_candidates,
                sources.count_ones(),
                self.check.raw_failures.len() > failed_before,
            ) {
                self.trace.offset_skips += 1;
                return;
            }
        }
        // B2.3 one cycle in 36 symbols and the adjacent 10-ms offsets.
        let alias = 1. / (36. * 0.16);
        for (df, d) in [(0., -0.010), (0., 0.010), (-alias, 0.), (alias, 0.)] {
            if self.expired() {
                return;
            }
            self.trace.offsets += 1;
            if self.map(
                at.change(p.f + df, p.dt + d),
                Family::Track.mapper(),
                "offset",
            ) {
                break;
            }
        }
    }
    fn follow(&mut self, ranked: &[Item]) {
        // Independent family budgets inherit B2.4. Highest merit first,
        // with no use of message text or precomputed decoder results.
        let search = self.quick.plan.search;
        for family in search.follow.iter() {
            let (limit, depth) = match family {
                Family::Multi => (search.multi_limit, 4),
                Family::Track => (search.track_limit, 1),
                Family::Blend => (search.blend_limit, 2),
                _ => unreachable!("validated follow family"),
            };
            let mut handled = HashSet::new();
            let mut budget = limit;
            for &w in ranked {
                if budget == 0 || self.expired() {
                    break;
                }
                if w.hi >= depth
                    || (w.cohort > 0 && (w.hi > 0 || w.ci >= 32))
                    || handled.contains(&w.at.obs)
                    || self.near_hit(w.at.x)
                {
                    continue;
                }
                if family == Family::Track && !full_frame(w.at.x.dt) {
                    continue;
                }
                budget -= 1;
                if family == Family::Track {
                    self.track(w);
                } else if self.map(w.at, family.mapper(), family.mapper().name) {
                    handled.insert(w.at.obs);
                }
            }
            self.locate("locate");
        }
    }
    pub(super) fn search(&mut self, missed: &[(usize, usize)]) {
        self.trace.partial_candidates = missed.len();
        let mut items = vec![];
        let main = self.raw.main.len();
        let end = main + self.raw.extra()[0].len();
        for (origin, c, depth) in self.points() {
            if self.expired() {
                return;
            }
            self.trace.coarse += 1;
            if self.near_hit(origin.x) {
                self.trace.accepted_skips += 1;
                continue;
            }
            let k = self.pool.all[origin.obs].index;
            let (cohort, ci) = if k < main {
                (0, k)
            } else if k < end {
                (1, k - main)
            } else {
                (2, k - end)
            };
            self.trace.local_refinements += 1;
            for (hi, h) in self
                .quick
                .refined(self.raw, k, &c)
                .into_iter()
                .take(depth)
                .enumerate()
            {
                let at = origin.change(h.f, h.dt);
                if self.near_hit(at.x) || !(200.0..=3000.).contains(&h.f) {
                    continue;
                }
                let Some((v, merit)) = self.quick.amp(self.raw, &h, false) else {
                    continue;
                };
                self.trace.local_hypotheses += 1;
                if self.attempt(at, "amplitude", "Amp", &v) {
                    break;
                }
                items.push(Item {
                    at,
                    merit,
                    hi,
                    cohort,
                    ci,
                });
            }
        }
        self.locate("locate");
        items.sort_by(|a, b| b.merit.total_cmp(&a.merit));
        self.trace.scored = items.len();
        self.follow(&items);
    }
}

// Scheduling only. Never relax a decoder or waveform threshold.
fn offsets_allowed(rank: usize, families: u32, unsupported: bool) -> bool {
    unsupported || rank <= 8 || (rank <= 20 && families >= 3)
}
#[cfg(test)]
mod b7_offsets {
    use super::*;
    #[test]
    fn preserves_failed_fits_and_limits_lower_quality_probes() {
        assert!(offsets_allowed(55, 1, true));
        assert!(offsets_allowed(8, 1, false));
        assert!(offsets_allowed(20, 3, false));
        assert!(!offsets_allowed(9, 2, false));
        assert!(!offsets_allowed(21, 4, false));
    }
}
