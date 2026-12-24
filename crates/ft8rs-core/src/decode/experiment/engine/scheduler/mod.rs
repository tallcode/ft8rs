//! B4.6. Rank only within each provider. A separate tail preserves
//! lower-ranked observations. Never reuse lock, channel, or amplitudes
//! across targets. Every group is a scheduling unit, not a truth assertion.
mod repeats;
use super::{
    demod::{Align, Fix, Map, Target},
    fec::{Check, Decoder, Outcome},
    front::Front,
    peaks::{Peak, Pool, Source},
};
use crate::{
    plan::{Recipe, Route, Schedule},
    Event,
};
use serde::Serialize;
use std::{sync::mpsc::Sender, time::Instant};
#[derive(Serialize)]
struct Trial {
    group: usize,
    observation: usize,
    target: u8,
    front: Front,
    align: Align,
    map: Map,
    f: f64,
    dt: f64,
    vector: Option<u64>,
    confidence: Option<f64>,
    decoder: Option<Decoder>,
    status: Outcome,
    code: Option<String>,
    support: Option<[f64; 3]>,
}
#[derive(Default, Serialize)]
pub(super) struct Journal {
    #[serde(skip)]
    sent: Vec<repeats::Sent>,
    #[serde(skip)]
    pub verified: Vec<(usize, f64, f64)>,
    duplicate_fits: usize,
    trials: Vec<Trial>,
    // Retain a lossless raw witness per mapper/view. Every other attempt
    // records the vector identifier, target, alignment and calibrated scale.
    samples: std::collections::BTreeMap<String, (u64, Vec<u64>)>,
    pub leads: Vec<(usize, usize)>,
    pub selected: Vec<usize>,
    weak: usize,
    alternate: usize,
    adaptive_retry: usize,
    pub calls: usize,
    pub timed_out: bool,
    stopped: usize,
    skip_budget: usize,
    decisions: Vec<(usize, usize, &'static str)>,
    pub workspace: Vec<[usize; 4]>,
}
impl Journal {
    // Only a verified graph output in this same journal can suppress work.
    pub(super) fn covers(&self, group: usize, x: Fix, tones: &[i32; 79]) -> bool {
        self.sent
            .iter()
            .rev()
            .any(|prior| prior.covers(group, x, tones))
    }
    pub(super) fn handled(&self) -> impl Iterator<Item = usize> + '_ {
        self.trials
            .iter()
            .filter(|t| t.status == Outcome::Accepted)
            .map(|t| t.group)
    }
}
struct Engine<'s, 'a> {
    route: Route,
    tables: super::components::Tables,
    check: &'s mut Check<'a>,
    tx: &'s Sender<Event>,
    log: Journal,
    limit: usize,
}
impl Engine<'_, '_> {
    fn stop(&mut self) -> bool {
        self.log.timed_out |= Instant::now() >= self.check.deadline;
        self.log.timed_out || self.log.calls >= self.limit
    }
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        p: Peak,
        obs: usize,
        group: usize,
        t: &mut Target,
        align: Align,
        front: Front,
        map: Map,
    ) -> (Outcome, f64) {
        if self.stop() {
            return (Outcome::Deadline, 0.);
        }
        let x = t.fix(p, align);
        let soft = t.soft(p, x, front, map, &self.tables);
        let mut last = Outcome::NoMetric;
        let mut margin = 0.;
        let log = |d, status, code, support| Trial {
            group,
            observation: obs,
            target: t.version,
            front,
            align,
            map,
            f: x.f,
            dt: x.dt,
            vector: soft.as_ref().map(|s| s.id),
            confidence: soft.as_ref().map(|s| s.conf),
            decoder: d,
            status,
            code,
            support,
        };
        let Some(input) = soft.as_ref() else {
            self.log.trials.push(log(None, last, None, None));
            return (last, margin);
        };
        // Raw Plus and JTDX posteriors never leave their FEC calls. The very
        // same input is passed to both. The route owns the fallback order.
        margin = input
            .values
            .iter()
            .map(|x| (x.abs() / 3.).min(1.))
            .sum::<f64>()
            / 174.;
        self.log
            .samples
            .entry(format!("{}-{:?}", t.version, map))
            .or_insert_with(|| (input.id, input.values.iter().map(|x| x.to_bits()).collect()));
        for (index, decoder) in self.check.port.plan.chain(self.route).iter().enumerate() {
            if self.stop() {
                break;
            }
            if index > 0
                && (matches!(
                    last,
                    Outcome::Accepted | Outcome::AlreadyDisplayed | Outcome::Unsupported
                ) || margin < 0.39)
            {
                break;
            }
            self.log.calls += 1;
            let reduce = self.check.port.plan.runtime.reduce;
            // Only a previously accepted group has a receipt. The first
            // accepted hit already stopped the main recipe loop, so this is
            // a terminal alternate. Different words still take every check.
            let r = if reduce && !self.log.sent.is_empty() {
                let prior = &self.log;
                self.check
                    .attempt_unseen(self.route, input, x, decoder, |tones| {
                        prior.covers(group, x, tones)
                    })
            } else {
                self.check.attempt(self.route, input, x, decoder)
            };
            self.log.duplicate_fits += usize::from(r.status == Outcome::AlreadyDisplayed);
            self.log
                .trials
                .push(log(Some(decoder), r.status, r.code, r.support));
            if let Some(m) = r.message {
                let position = (group, m.freq, m.dt);
                let receipt = if reduce {
                    r.support
                        .and_then(|support| repeats::Sent::strong(group, &m, support))
                } else {
                    None
                };
                self.tx
                    .send(Event {
                        m,
                        at: 0.,
                        ci: Some(group),
                        hi: Some(self.log.trials.len() - 1),
                        via: format!(
                            "g/{}/{:?}/{}/{:?}/{:?}/{:?}",
                            p.version, p.src, t.version, align, map, decoder
                        ),
                        native_source: None,
                        duplicate: false,
                    })
                    .unwrap();
                self.log.verified.push(position);
                if let Some(prior) = receipt {
                    self.log.sent.push(prior);
                }
            }
            if last != Outcome::Accepted {
                last = r.status
            }
        }
        (last, margin)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "keep borrowed inputs and mutable receiver state separate"
)]
pub(super) fn dispatch<'a>(
    config: Schedule,
    even: bool,
    pool: &Pool,
    agenda: &crate::pool::Agenda,
    main: &mut Target<'a>,
    mut agc: Option<&mut Target<'a>>,
    check: &mut Check,
    tx: &Sender<Event>,
) -> Journal {
    use Map::*;
    let residual = main.version >= 3;
    let budget = if residual {
        config.residual
    } else {
        config.main
    };
    let selected = &agenda.primary;
    let weak = agenda.weak;
    let mut e = Engine {
        tables: super::components::Tables::new(even),
        route: if residual {
            Route::Residual
        } else {
            Route::Primary
        },
        check,
        tx,
        limit: budget.calls,
        log: Journal {
            weak,
            ..Default::default()
        },
    };
    for (pos, ticket) in selected.iter().enumerate() {
        let (g, i) = (ticket.group, ticket.observation);
        if e.stop() {
            e.log.skip_budget = selected.len() - pos;
            break;
        }
        e.log.selected.push(g);
        let ids = &pool.groups[g];
        e.log.leads.push((g, i));
        let p = pool.all[i];

        let mut last = Outcome::NoMetric;
        let mut margin = 0.;
        // B4.8 policy, expressed as explicit producer/consumer pairs.
        // Changing the provider does not change any soft mapper.
        let lead = config.lead;
        let first = match p.src {
            Source::B => lead.b,
            Source::Jtdx => lead.jtdx,
            Source::Agc => lead.agc,
            Source::Plus => lead.plus,
            Source::Exp => lead.exp,
        };
        let todo: Vec<_> = std::iter::once(first).chain(config.retry.iter()).collect();
        for (step, &Recipe(align, front, map, other)) in todo.iter().enumerate() {
            if e.stop() {
                e.log.decisions.push((
                    g,
                    step,
                    if e.log.timed_out {
                        "deadline"
                    } else {
                        "fec_budget"
                    },
                ));
                break;
            }
            if step > 0 {
                if last == Outcome::Accepted {
                    e.log.decisions.push((g, step, "accepted"));
                    e.log.stopped += 1;
                    break;
                }
                if last == Outcome::NoMetric && matches!(map, PlusC | PlusD | PlusE) {
                    e.log.decisions.push((g, step, "missing_soft"));
                    continue;
                }
                if last == Outcome::Unsupported && align == Align::Plus && !other {
                    e.log.decisions.push((g, step, "raw_rejected"));
                    continue;
                }
                if step >= 5 && margin < 0.42 && !other {
                    e.log.decisions.push((g, step, "low_margin"));
                    continue;
                }
            }
            if todo[..step].contains(&todo[step]) {
                e.log.decisions.push((g, step, "repeat_recipe"));
                continue;
            }
            let target = if other {
                let Some(a) = agc.as_deref_mut() else {
                    e.log.decisions.push((g, step, "no_target"));
                    continue;
                };
                a
            } else {
                &mut *main
            };
            if step > 0 {
                e.log.adaptive_retry += 1;
            }
            (last, margin) = e.run(p, i, g, target, align, front, map);
        }
        // Try a distinct peak even after another member was decoded.
        if let Some(Recipe(a, f, m, _)) = config.alternate.filter(|_| !e.stop()) {
            if let Some(&k) = ids.iter().find(|&&k| {
                let a = pool.all[k];
                (a.f - p.f).abs() >= 1.5 || (a.dt - p.dt).abs() >= 0.055
            }) {
                e.log.alternate += 1;
                e.run(pool.all[k], k, g, main, a, f, m);
            }
        }
    }
    e.log.workspace.push(main.counters);
    if let Some(a) = agc {
        e.log.workspace.push(a.counters);
    }
    e.log
}
