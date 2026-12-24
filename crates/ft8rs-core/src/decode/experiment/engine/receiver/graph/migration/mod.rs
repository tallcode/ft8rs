//! B6.2 .. B6.4. Recover on the original slot only. B5.6 always runs first.
//! No access to the protected self receiver, message history or external data.
//! All observations are derived from the live candidate graph. See SOURCES.md.
mod positions;
mod search;
use super::{
    super::{
        super::{field, median},
        demod as local, Band, Candidate,
    },
    demod::{Fix, Soft, Target},
    extensions,
    fec::{Check, Outcome, ResultRow},
    front::Front,
    peaks::{Peak, Pool, Source},
    plugins::{Input, Mapper},
    profile, recovery, refit,
    speed::Quick,
    views::admission::positions::Positions,
    Event, RawBank,
};
use crate::plan::{Family, Metric, Route};
use serde::Serialize;
use std::{collections::HashSet, sync::mpsc::Sender, time::Instant};

type Tones = [i32; 79];
#[derive(Clone, Copy)]
struct At {
    group: usize,
    obs: usize,
    x: Fix,
}
impl At {
    fn change(self, f: f64, dt: f64) -> Self {
        Self {
            x: Fix {
                f,
                dt,
                start: ((dt + 0.5) * 200.).round() as isize,
                ..self.x
            },
            ..self
        }
    }
}
#[derive(Serialize)]
struct Trial {
    group: usize,
    obs: usize,
    f: f64,
    dt: f64,
    stage: &'static str,
    method: &'static str,
    status: Outcome,
    support: Option<[f64; 3]>,
    n: usize,
    vector: Option<u64>,
}
#[derive(Serialize, Default)]
pub(super) struct Trace {
    trials: Vec<Trial>,
    timeout: bool,
    partial_candidates: usize,
    partial_admitted: usize,
    local_refinements: usize,
    coarse: usize,
    accepted_skips: usize,
    matched_positions: usize,
    distinct_positions: usize,
    local_hypotheses: usize,
    scored: usize,
    offsets: usize,
    offset_candidates: usize,
    offset_skips: usize,
}
struct Worker<'s, 'a, 'b> {
    quick: &'s mut Quick,
    raw: &'s RawBank,
    pool: &'s Pool,
    t: &'s mut Target<'a>,
    check: &'s mut Check<'b>,
    tx: &'s Sender<Event>,
    trace: Trace,
    done: HashSet<Tones>,
    mask: Positions,
    groups: Vec<usize>,
    pending: Vec<positions::Cluster>,
}
impl Worker<'_, '_, '_> {
    fn expired(&mut self) -> bool {
        self.trace.timeout |= Instant::now() >= self.check.deadline;
        self.trace.timeout
    }
    fn at(&self, i: usize) -> At {
        let p = self.pool.all[i];
        At {
            group: self.groups[i],
            obs: i,
            x: Fix {
                f: p.f,
                dt: p.dt,
                start: ((p.dt + 0.5) * 200.).round() as isize,
                band: p.candidate().band,
            },
        }
    }
    fn record(
        &mut self,
        at: At,
        stage: &'static str,
        method: &'static str,
        vector: Option<u64>,
        n: usize,
        r: ResultRow,
    ) -> bool {
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&vector, &n);
        self.trace.timeout |= r.status == Outcome::Deadline;
        let hi = self.trace.trials.len();
        #[cfg(any(test, feature = "receiver-lab"))]
        {
            self.trace.trials.push(Trial {
                group: at.group,
                obs: at.obs,
                f: at.x.f,
                dt: at.x.dt,
                stage,
                method,
                status: r.status,
                support: r.support,
                n,
                vector,
            });
        }
        if let Some(m) = r.message {
            assert_eq!(r.status, Outcome::Accepted);
            self.done.insert(m.itone);
            self.mask.confirm(at.x);
            self.tx
                .send(Event {
                    m,
                    at: 0.,
                    via: format!("g/z/{stage}/{method}"),
                    ci: Some(at.group),
                    hi: Some(hi),
                    native_source: None,
                    duplicate: false,
                })
                .unwrap();
            true
        } else {
            false
        }
    }
    fn retry(
        &mut self,
        at: At,
        word: Tones,
        stage: &'static str,
        n: usize,
        expected: Option<&str>,
    ) -> bool {
        if self.expired() {
            return false;
        }
        let (mut r, label) = profile::measure(profile::Gate, || {
            refit::retry_at_fit(
                self.check,
                word,
                at.x,
                &self
                    .quick
                    .plan
                    .recovery
                    .retry
                    .iter()
                    .map(Family::mapper)
                    .collect::<Vec<_>>(),
                self.t,
                self.pool.all[at.obs],
                None,
            )
        });
        if let Some(m) = &r.message {
            assert_eq!(m.itone, word);
            if expected.is_some_and(|orig| orig.trim() != m.msg.trim()) {
                r.status = Outcome::Protocol;
                r.message = None;
            }
        }
        self.record(at, stage, label, None, n, r)
    }
}
// Field scans ±30 ms in its first grid and refuses clipped frames. Replicate
// only the integer interval check, including half-sample rounding at the ends.
pub(super) fn full_frame(dt: f64) -> bool {
    (-3..=3).any(|i| {
        let start = ((dt + i as f64 * 0.01 + 0.5) * 200.).round() as isize;
        (0..=3000 - 79 * 32).contains(&start)
    })
}
#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    quick: &mut Quick,
    raw: &RawBank,
    pool: &Pool,
    probes: &extensions::Trace,
    b5: &recovery::Log,
    t: &mut Target,
    check: &mut Check,
    tx: &Sender<Event>,
) -> Trace {
    let search = quick.plan.search;
    let mut groups = vec![usize::MAX; pool.all.len()];
    for (g, v) in pool.groups.iter().enumerate() {
        for &i in v {
            groups[i] = g;
        }
    }
    let mut w = Worker {
        quick,
        raw,
        pool,
        t,
        tx,
        groups,
        trace: Trace::default(),
        pending: vec![],
        done: check.passed.iter().map(|r| r.0).collect(),
        mask: Positions::begin(check),
        check,
    };
    for (group, obs, x, word, msg) in &probes.rejected {
        let Some((_, out)) = b5.refits.iter().find(|v| v.0 == *group) else {
            continue;
        };
        let at = At {
            group: *group,
            obs: *obs,
            x: *x,
        };
        if *out == Outcome::Accepted {
            w.done.insert(*word);
            w.mask.confirm(*x);
        }
        if *out == Outcome::NoWord || *out == Outcome::NoMetric {
            w.retry(at, *word, "retry", 1, Some(msg));
        }
    }
    if search.positions && !w.expired() {
        w.positions();
    }
    if search.enabled && !w.expired() {
        w.search(&b5.missed);
    }
    w.expired();
    w.trace
}

#[cfg(test)]
mod b6_bounds {
    use super::*;
    #[test]
    fn field_limits_include_search_and_rounding() {
        for dt in [-0.53, -0.5, 0., 1.86, 1.89] {
            assert!(full_frame(dt));
        }
        for dt in [-0.54, 1.90, 2.32] {
            assert!(!full_frame(dt));
        }
    }
}
