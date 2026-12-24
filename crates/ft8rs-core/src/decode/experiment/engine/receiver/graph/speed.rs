//! B7.2-3. Front-load a small part of batch 23 migration/search.rs.
//! B7.6b adds a veto for exact N41 results that were already displayed.
//! Read only after CRC, re-encoding and protocol checks. Results use
//! the same protocol + raw waveform gate. See SOURCES.md.
use super::{
    super::{super::MetricStats, schedule::quality, Candidate},
    demod::{Fix, Soft},
    fec::{Check, Outcome},
    front::Downconvert,
    profile, Event, RawBank,
};
use serde::Serialize;
use std::{collections::HashMap, sync::mpsc::Sender, time::Instant};

use crate::plan::{Metric, Plan, Route};
#[derive(Serialize)]
struct Trial {
    obs: usize,
    hi: usize,
    method: &'static str,
    status: Outcome,
    support: Option<[f64; 3]>,
    f: f64,
    dt: f64,
    vector: u64,
    merit: f64,
}
#[derive(Default, Serialize)]
pub(super) struct Log {
    trials: Vec<Trial>,
    pub(super) timeout: bool,
    pub(super) port: serde_json::Value,
    refine_hits: usize,
    amp_hits: usize,
    double_hits: usize,
    skipped: Vec<(usize, String)>,
}
type Key = (usize, u64, u64, isize);
fn key(x: Fix) -> Key {
    (x.band, x.f.to_bits(), x.dt.to_bits(), x.start)
}
pub(super) struct Quick {
    pub plan: Plan,
    pub shown: Vec<([i32; 79], f64, f64)>,
    pub log: Log,
    // Exact immutable raw coordinate within ONE slot. The rank depends
    // on the refine score too. Amplitude and Double use distinct spectra.
    peaks: Vec<Vec<Candidate>>,
    amplitude: HashMap<(Key, u64), (Soft, f64)>,
    double: HashMap<Key, Soft>,
}
fn copy_soft(v: &Soft) -> Soft {
    Soft {
        values: v.values,
        id: v.id,
        conf: v.conf,
    }
}
fn point(h: &Candidate) -> Fix {
    Fix {
        f: h.f,
        dt: h.dt,
        start: ((h.dt + 0.5) * 200.).round() as isize,
        band: h.band,
    }
}

impl Quick {
    pub(super) fn new(plan: Plan) -> Self {
        Self {
            plan,
            log: Log::default(),
            shown: vec![],
            peaks: vec![],
            amplitude: HashMap::new(),
            double: HashMap::new(),
        }
    }
    pub(super) fn refined(&mut self, raw: &RawBank, index: usize, c: &Candidate) -> Vec<Candidate> {
        if let Some(v) = self.peaks.get(index) {
            let original = &raw.main[index];
            assert_eq!(
                (c.band, c.f, c.dt),
                (original.band, original.f, original.dt)
            );
            self.log.refine_hits += 1;
            profile::hit(profile::Align);
            return v.clone();
        }
        profile::measure(profile::Align, || {
            super::super::refined(&raw.bands[c.band], c)
        })
    }
    pub(super) fn amp(&mut self, raw: &RawBank, h: &Candidate, save: bool) -> Option<(Soft, f64)> {
        let k = (key(point(h)), h.score.to_bits());
        if let Some((v, q)) = self.amplitude.get(&k) {
            self.log.amp_hits += 1;
            profile::hit(profile::Soft);
            return Some((copy_soft(v), *q));
        }
        let (v, q) = profile::measure(profile::Soft, || {
            let s = raw.bands[h.band].spectra(h.f, h.dt, 0.);
            let stats = MetricStats::new(&s);
            let v = Metric::Amp.measure(&s, Some(&stats))?;
            let merit = quality::rank(&s, &stats, quality::confidence(&v.values), h.score);
            Some((v, merit))
        })?;
        if self.plan.cache && save {
            self.amplitude.insert(k, (copy_soft(&v), q));
        }
        Some((v, q))
    }
    pub(super) fn saved_double(&mut self, x: Fix) -> Option<Soft> {
        let v = self.double.get(&key(x))?;
        self.log.double_hits += 1;
        profile::hit(profile::Soft);
        Some(copy_soft(v))
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "keep borrowed inputs and mutable receiver state separate"
    )]
    fn attempt(
        &mut self,
        check: &mut Check,
        tx: &Sender<Event>,
        obs: usize,
        hi: usize,
        x: Fix,
        method: &'static str,
        v: &Soft,
        merit: f64,
    ) -> bool {
        let id = self.log.trials.len();
        let r = check.attempt_unseen(
            Route::Early,
            v,
            x,
            self.plan.chain(Route::Early).one(),
            |word| {
                if self.plan.early.skip_displayed && displayed(&self.shown, word, x) {
                    self.log.skipped.push((
                        id,
                        word.iter().map(|d| char::from(b'0' + *d as u8)).collect(),
                    ));
                    true
                } else {
                    false
                }
            },
        );
        self.log.timeout |= r.status == Outcome::Deadline;
        self.log.trials.push(Trial {
            obs,
            hi,
            f: x.f,
            dt: x.dt,
            method,
            merit,
            vector: v.id,
            status: r.status,
            support: r.support,
        });
        // This prepass may stop investigating a peak already on screen.
        // Full graph and migration run independently without this veto.
        if r.status == Outcome::AlreadyDisplayed {
            return true;
        }
        if let Some(m) = r.message {
            tx.send(Event {
                m,
                at: 0.,
                via: format!("g/early/{method}"),
                ci: Some(obs),
                hi: Some(id),
                native_source: None,
                duplicate: false,
            })
            .unwrap();
            return true;
        }
        false
    }
    pub(super) fn deliver(&mut self, raw: &RawBank, deadline: Instant, tx: &Sender<Event>) {
        if !self.plan.early.enabled {
            return;
        }
        let mut check = Check::graph(raw, deadline, self.plan);
        check.use_registered();
        // Rank the raw peaks before queuing higher cost block measurements.
        let mut pending = vec![];
        for (index, c) in raw.main.iter().take(self.plan.early.peaks).enumerate() {
            if Instant::now() >= deadline {
                self.log.timeout = true;
                return;
            }
            let positions = self.refined(raw, index, c);
            let mut jobs = vec![];
            for (hi, h) in positions.iter().take(self.plan.early.depth).enumerate() {
                if !(200.0..=3000.).contains(&h.f) {
                    continue;
                }
                let x = point(h);
                let Some((v, q)) = self.amp(raw, h, true) else {
                    continue;
                };
                if self.attempt(&mut check, tx, index, hi, x, "Amp", &v, q) {
                    jobs.clear();
                    break;
                }
                if q >= 76. && self.plan.early.second.is_some() {
                    jobs.push((index, hi, x, q));
                }
            }
            if self.plan.cache {
                self.peaks.push(positions);
            }
            pending.extend(jobs);
        }
        self.blocks(raw, pending, &mut check, tx);
        #[cfg(any(test, feature = "receiver-lab"))]
        {
            self.log.port = check.port.snapshot();
        }
    }
    fn blocks(
        &mut self,
        raw: &RawBank,
        jobs: Vec<(usize, usize, Fix, f64)>,
        check: &mut Check,
        tx: &Sender<Event>,
    ) {
        let mut last = None;
        for (i, hi, x, q) in jobs {
            if Instant::now() >= check.deadline {
                self.log.timeout = true;
                return;
            }
            if last == Some(i) {
                continue;
            }
            let b = profile::measure(profile::Down, || raw.bands.as_slice().down(0, x));
            let metric = self.plan.early.second.expect("queued metric");
            let Some(v) = profile::measure(profile::Soft, || {
                metric.measure(&b.for_local().spectra(0., x.dt, 0.), None)
            }) else {
                continue;
            };
            if self.attempt(check, tx, i, hi, x, metric.name(), &v, q) {
                last = Some(i);
            }
            if self.plan.cache && metric == Metric::Double {
                self.double.insert(key(x), v);
            }
        }
    }
}

#[cfg(test)]
mod b7_speed {
    use super::*;
    #[test]
    fn no_approximate_or_cross_band_matches() {
        let x = Fix {
            f: 740.,
            dt: 0.,
            start: 100,
            band: 7,
        };
        for a in [
            Fix { dt: 0.00001, ..x },
            Fix { f: 740.00001, ..x },
            Fix { band: 6, ..x },
            Fix { start: 101, ..x },
        ] {
            assert_ne!(key(x), key(a));
        }
    }
}

fn displayed(shown: &[([i32; 79], f64, f64)], word: &[i32; 79], x: Fix) -> bool {
    *word != [0; 79]
        && shown
            .iter()
            .any(|(bits, f, dt)| bits == word && (x.f - f).abs() <= 5. && (x.dt - dt).abs() <= 0.30)
}
#[cfg(test)]
mod b7_shown {
    use super::*;
    #[test]
    fn reject_unknown_tones_distant_carriers_and_different_words() {
        let x = Fix {
            f: 1300.,
            dt: 0.5,
            band: 11,
            start: 200,
        };
        let shown = [([2; 79], 1300., 0.5), ([0; 79], 1300., 0.5)];
        assert!(displayed(&shown, &[2; 79], x));
        assert!(!displayed(&shown, &[0; 79], x));
        assert!(!displayed(&[], &[2; 79], x));
        assert!(!displayed(&shown, &[1; 79], x));
        assert!(!displayed(&shown, &[2; 79], Fix { f: 1305.1, ..x }));
        assert!(!displayed(&shown, &[2; 79], Fix { dt: 0.81, ..x }));
    }
}
