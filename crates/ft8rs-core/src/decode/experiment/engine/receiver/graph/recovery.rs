//! B5 only. Independent, blind retries on the raw view, no access to
//! protected receiver outcomes or history. An accepted event never becomes
//! a new SIC seed. Group numbers are for scheduling, not evidence.
use super::profile;
use super::{
    super::Band,
    demod::{Fix, Target},
    extensions,
    fec::{Check, Decoder, Outcome, ResultRow},
    front::Front,
    native::Native,
    peaks::{Peak, Pool},
    plugins::{Input, Mapper, Refine},
    refit,
    schedule::Journal,
    Event,
};
use crate::plan::{Family, Recovery as Plan, Route};
use serde::Serialize;
use std::{sync::mpsc::Sender, time::Instant};

#[derive(Serialize)]
struct Trial {
    group: usize,
    obs: usize,
    stage: &'static str,
    front: Front,
    mapper: &'static str,
    decoder: &'static str,
    f: f64,
    dt: f64,
    vector: Option<u64>,
    status: Outcome,
    support: Option<[f64; 3]>,
    alternate: bool,
}
#[derive(Serialize, Default)]
pub(super) struct Log {
    trials: Vec<Trial>,
    #[serde(skip)]
    pub(super) refits: Vec<(usize, Outcome)>,
    #[serde(skip)]
    pub(super) missed: Vec<(usize, usize)>,
    timeout: bool,
    queued: usize,
    extra: usize,
    skipped_alignment: usize,
    switched: usize,
    stopped: usize,
    skipped_fec: usize,
}
impl Log {
    fn record(&mut self, tx: &Sender<Event>, mut t: Trial, r: Option<ResultRow>) -> Outcome {
        if let Some(r) = r {
            t.status = r.status;
            t.support = r.support;
            if let Some(m) = r.message {
                assert_eq!(t.status, Outcome::Accepted);
                let via = format!("g/y/{}/{:?}/{}/{}", t.stage, t.front, t.mapper, t.decoder);
                tx.send(Event {
                    m,
                    via,
                    at: 0.,
                    ci: Some(t.group),
                    hi: Some(self.trials.len()),
                    native_source: None,
                    duplicate: false,
                })
                .unwrap();
            }
        }
        let out = t.status;
        self.timeout |= out == Outcome::Deadline;
        self.trials.push(t);
        out
    }
}
#[derive(Clone, Copy)]
struct Job {
    group: usize,
    obs: usize,
    p: Peak,
    fix: Fix,
    front: Front,
    alternate: bool,
}
#[derive(Default)]
struct State {
    accepted: bool,
    unsupported: bool,
    usable: bool,
}
struct Work<'s, 'a> {
    plan: Plan,
    check: &'s mut Check<'a>,
    tx: &'s Sender<Event>,
    native: Option<Native>,
    log: Log,
}
impl Work<'_, '_> {
    fn expired(&mut self) -> bool {
        self.log.timeout |= Instant::now() >= self.check.deadline;
        self.log.timeout
    }
    fn apply(&mut self, t: &mut Target, job: Job, mapper: Mapper, state: &mut State) {
        let Job {
            group,
            obs,
            p,
            fix,
            front,
            alternate,
        } = job;
        let band = t.cached_receive(fix, front);
        let input = Input {
            band: &band,
            peak: p,
            target: t,
            native: self.native.as_ref(),
        };
        let adaptive = self.plan.adaptive;
        mapper.apply(input, |name, soft| {
            if self.log.timeout || (adaptive && state.accepted) {
                return;
            }
            let trial = |decoder| Trial {
                group,
                obs,
                stage: mapper.name,
                mapper: name,
                front,
                f: fix.f,
                dt: fix.dt,
                decoder,
                alternate,
                vector: soft.as_ref().map(|s| s.id),
                status: Outcome::NoMetric,
                support: None,
            };
            let Some(s) = soft.as_ref() else {
                self.log.record(self.tx, trial("None"), None);
                return;
            };
            state.usable = true;
            let mut last = Outcome::NoWord;
            for (index, decoder) in self
                .check
                .port
                .plan
                .chain(Route::Recovery)
                .iter()
                .enumerate()
            {
                if self.log.timeout {
                    return;
                }
                // B4.6's bounded confidence only schedules work. Never alter a
                // soft value, gate, or an upstream decoder's internal order.
                if adaptive
                    && index > 0
                    && (last == Outcome::Unsupported
                        || (last == Outcome::NoWord && strength(&s.values) < 0.39))
                {
                    self.log.skipped_fec += 1;
                    continue;
                }
                let tag = match decoder {
                    Decoder::Plus => "Plus",
                    Decoder::Jtdx => "Jtdx",
                    Decoder::Ft8Ldpc => "Ft8Ldpc",
                    Decoder::Fms => "Fms",
                    Decoder::PbOsd => "PbOsd",
                    Decoder::Wu2007 => "Wu2007",
                };
                let r = self.check.attempt(Route::Recovery, s, fix, decoder);
                last = self.log.record(self.tx, trial(tag), Some(r));
                state.unsupported |= last == Outcome::Unsupported;
                state.accepted |= last == Outcome::Accepted;
                if adaptive && state.accepted {
                    break;
                }
            }
        })
    }
}
fn strength(values: &[f64; 174]) -> f64 {
    values.iter().map(|x| (x.abs() / 3.).min(1.)).sum::<f64>() / 174.
}

// Budget some unused peak groups. Use only the same ordering and
// multi-source preference as the existing search, never labels.
fn queue(pool: &Pool, old: &Journal, done: &[bool]) -> (Vec<(usize, usize)>, usize) {
    let mut used = vec![false; pool.groups.len()];
    let mut jobs = Vec::new();
    for &(g, i) in &old.leads {
        used[g] = true;
        if !done[g] {
            jobs.push((g, i));
        }
    }
    let mut rest = Vec::new();
    for (g, ids) in pool.groups.iter().enumerate() {
        if used[g] {
            continue;
        }
        let p = pool.all[ids[0]];
        let diverse = ids.iter().any(|&i| pool.all[i].src != p.src);
        rest.push((p.index + if diverse { 0 } else { 14 }, g, ids[0]));
    }
    rest.sort_unstable();
    let extra = rest.len().min(32);
    jobs.extend(rest.into_iter().take(extra).map(|(_, g, i)| (g, i)));
    (jobs, extra)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    plan: Plan,
    even: bool,
    pool: &Pool,
    old: &Journal,
    probes: &extensions::Trace,
    t: &mut Target,
    bands: &[Band],
    check: &mut Check,
    tx: &Sender<Event>,
) -> Log {
    let native = plan
        .mappers
        .iter()
        .chain(plan.alternate)
        .any(|m| m == Family::Jtdx)
        .then(|| Native::new(even, None));
    let mut w = Work {
        plan,
        check,
        tx,
        native,
        log: Log::default(),
    };
    let mut done = vec![false; pool.groups.len()];
    for g in old.handled().chain(probes.handled()) {
        done[g] = true;
    }
    if plan.refit {
        for (group, obs, x, tones, expected) in &probes.rejected {
            if w.expired() {
                return w.log;
            }
            let (mut r, mapper) =
                profile::measure(profile::Gate, || refit::recover(w.check, *tones, *x));
            if let Some(m) = &r.message {
                assert_eq!(&m.itone, tones);
                if m.msg.trim() != expected.trim() {
                    r.message = None;
                    r.status = Outcome::Protocol;
                }
            }
            let trial = Trial {
                group: *group,
                obs: *obs,
                stage: "refit",
                front: Front::Local,
                mapper,
                decoder: "Recheck",
                f: x.f,
                dt: x.dt,
                vector: None,
                status: r.status,
                support: None,
                alternate: false,
            };
            w.log.refits.push((*group, r.status));
            if w.log.record(tx, trial, Some(r)) == Outcome::Accepted {
                done[*group] = true;
            }
        }
    }
    let (jobs, extra) = queue(pool, old, &done);
    w.log.queued = jobs.len();
    w.log.extra = extra;
    for (group, obs) in jobs {
        if w.expired() {
            break;
        }
        let p = pool.all[obs];
        let x = if plan.refine == Refine::Field && !super::migration::full_frame(p.dt) {
            None
        } else {
            plan.refine.fix(p, t, bands)
        };
        if x.is_none() {
            w.log.skipped_alignment += 1;
            w.log.missed.push((group, obs));
        }
        let mut state = State::default();
        if let Some(fix) = x {
            let job = Job {
                group,
                obs,
                p,
                fix,
                front: plan.front,
                alternate: false,
            };
            for mapper in plan.mappers.iter().map(Family::mapper) {
                if w.expired() {
                    break;
                }
                w.apply(t, job, mapper, &mut state);
                if plan.adaptive && state.accepted {
                    w.log.stopped += 1;
                    break;
                }
            }
        }
        // Only retry poor or absent fits. Use another IF on demand with a
        // separate alignment and the cheaper multi-symbol family. Slot cap
        // of eight applies only to additional attempts, never the baseline.
        if plan.adaptive
            && !state.accepted
            && (!state.usable || state.unsupported)
            && plan.alternate.is_some()
            && w.log.switched < 8
            && !w.expired()
        {
            if let Some(fix) = Refine::Plus.fix(p, t, bands) {
                w.log.switched += 1;
                let alt = Job {
                    group,
                    obs,
                    p,
                    fix,
                    front: Front::Jtdx,
                    alternate: true,
                };
                if let Some(m) = plan.alternate.map(Family::mapper) {
                    w.apply(t, alt, m, &mut state);
                }
            }
        }
    }
    w.log
}
