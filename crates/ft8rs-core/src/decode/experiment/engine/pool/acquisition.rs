//! B23. First-pass observations have no decoder, session or publication port.
//! Hosted next to the private DSP adapters to keep their visibility local.
//! Source: B13–B22 receiver/graph/mod.rs (primary collection and fan-out),
//! peaks.rs (B, WSJT-X Plus sync8, JTDX sync8, AGC, cleaned first search).
//! Frozen B13 group IDs are shared with the optional traditional consumer.
//! Its evidence may defer v5 work in OnDemand mode, never affect acquisition.
use super::super::plus;
use super::{
    peaks::{self, Pool},
    profile, Frame, SyncOrigin,
};
use crate::{
    flow::{Kernel, Point},
    ms,
    new_hybrid::{CandidateHint, Coordinates},
    plan::{Plan, Routing},
    pool::{Agenda, Front},
};
use serde_json::{json, Value};
use std::{sync::Arc, time::Instant};

pub(crate) struct Acquisition {
    sources: Vec<peaks::Provider>,
    traditional_limit: Option<usize>,
    routing: Routing,
}

impl Acquisition {
    pub(crate) fn new(plan: Plan) -> Self {
        Self {
            sources: peaks::providers(0, &plan.candidates().primary().collect::<Vec<_>>())
                .expect("validated primary providers"),
            traditional_limit: plan.branches.graph.then_some(plan.schedule.main.groups),
            routing: plan.runtime.routing,
        }
    }

    /// The Plus FFT may be supplied by the traditional consumer. With no
    /// consumer, Pool::assembled builds only the views requested by sources.
    pub(super) fn scan(
        &self,
        frame: &Frame<'_>,
        plus: Option<&plus::View>,
        start: Instant,
        report: &mut Value,
    ) -> (Pool, Arc<Agenda>, Option<Front>) {
        let mut pool = profile::measure(profile::Sync, || {
            Pool::assembled(frame, 0, plus, &self.sources)
        });
        if let Some(ex) = &frame.exchange {
            for (source, k) in [
                (SyncOrigin::B, Kernel::Own),
                (SyncOrigin::Plus, Kernel::Plus),
                (SyncOrigin::Jtdx, Kernel::Jtdx),
            ] {
                // Empty batches also seal the corresponding borrow port.
                ex.offer(
                    k,
                    pool.all
                        .iter()
                        .filter(|p| p.src == source)
                        .map(|p| Point::new(p.f, p.dt, p.score)),
                );
            }
        }
        report["sync_ms"] = json!(ms(start));
        let t = Instant::now();
        pool.associate();
        report["group_ms"] = json!(ms(t));
        let front = pool.compile(self.traditional_limit.unwrap_or(0));
        let agenda = front.agenda.clone();
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            front.capture(
                self.traditional_limit.unwrap_or(0),
                &pool
                    .all
                    .iter()
                    .map(|p| (p.rank.to_bits(), p.cq))
                    .collect::<Vec<_>>(),
            );
        }
        let deferred = self.routing == Routing::OnDemand && self.traditional_limit.is_some();
        let pending = match &frame.candidate_feed {
            Some(feed) if deferred => {
                feed.publish(&front.nodes);
                Some(front)
            }
            Some(feed) => {
                front.submit(feed, &[]);
                None
            }
            None => None,
        };
        (pool, agenda, pending)
    }

    pub(super) fn publish_coordinates(pool: &Pool, hints: Option<Coordinates>, report: &mut Value) {
        if let Some(sender) = hints {
            let rows = pool
                .all
                .iter()
                .map(|p| CandidateHint {
                    frequency: p.f,
                    dt: p.dt,
                })
                .collect::<Vec<_>>();
            let count = rows.len();
            let sent = sender.try_send(rows);
            report["hints_sent"] = json!(if sent.is_ok() { count } else { 0 });
            report["hint_status"] = json!(match sent {
                Ok(()) => "sent",
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => "closed",
                Err(_) => "full",
            });
        }
    }

    /// No Quick, blind FEC, demodulator targets, pass scheduler or native
    /// state are even constructed when only catalog clients are enabled.
    pub(crate) fn collect_only(
        &self,
        frame: &Frame<'_>,
        start: Instant,
        hints: Option<Coordinates>,
    ) -> Value {
        assert!(self.traditional_limit.is_none());
        profile::reset();
        profile::phase("primary");
        let mut report = json!({"length":frame.pcm.len()});
        let (pool, agenda, deferred) = self.scan(frame, None, Instant::now(), &mut report);
        debug_assert!(agenda.primary.is_empty() && deferred.is_none());
        Self::publish_coordinates(&pool, hints, &mut report);
        report["sources"] = json!(pool.counts);
        report["groups"] = json!(pool.groups.len());
        report["observations"] = json!(pool.all.len());
        #[cfg(any(test, feature = "receiver-lab"))]
        {
            report["profile"] = profile::finish();
        }
        report["end_ms"] = json!(ms(start));
        report
    }
}
