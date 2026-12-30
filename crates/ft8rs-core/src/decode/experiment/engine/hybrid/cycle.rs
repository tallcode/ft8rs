//! Slot-local producer ownership. Bind channels before N41, start all
//! consumers at N50, pump callbacks before joining, release all capabilities
//! before the outer session commits its native snapshot.
use super::*;
use program::Ports;

pub(super) struct Outcome {
    n41: f64,
    n47: f64,
    start: Instant,
    lag: f64,
    pub stats: serde_json::Value,
}
impl Outcome {
    pub fn finish(self) -> (f64, f64, f64, serde_json::Value) {
        (self.n41, self.n47, self.lag + ms(self.start), self.stats)
    }
}
impl Hybrid {
    pub(super) fn receive(
        &mut self,
        utc: &SlotTimestamp,
        audio: &[f32],
        mut on_event: impl FnMut(Event),
        schedule: &crate::native::Slot,
    ) -> Outcome {
        let plan = self.program.plan;
        let native_audio = self.native_audio.as_deref().unwrap_or(audio);
        let execution = self.program.execution;
        let Ports {
            acquisition: bound,
            graph: assembly,
            union: job,
            native,
            residual,
            hints: coordinates,
            observer,
        } = self.program.bind(audio, self.supplement.as_mut());
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&observer,);
        let (acquisition, frame) = bound.unzip();
        let frame = frame.as_ref();
        let (seeds, source) = residual.unzip();
        let (feed, incoming) = native.unzip();
        let partner_feed = feed.clone().zip(incoming);
        let partners = &mut self.partners;
        let supplement = &mut self.supplement;
        let models = &self.models;
        let even = matches!(utc.nutc() % 100, 0 | 30);
        let mut gate = Gate::new(plan.runtime.stream_ms);
        let restored = self.resume.as_ref().map(|window| window.index);
        let dx = self.prefix.as_mut().and_then(|slot| slot.dx.take());
        let (owner, shown, n41, n47, lag) = if let Some(stages) = self.stages.as_mut() {
            let native::Prepared {
                pending,
                shown,
                n41,
                n47,
                lag,
            } = if let Some(progress) = self.prefix.take() {
                progress.complete(feed.as_ref(), &mut gate)
            } else {
                native::prepare(
                    self.resume.take(),
                    schedule,
                    stages,
                    plan,
                    utc,
                    audio,
                    feed.as_ref(),
                    &mut gate,
                    &mut on_event,
                )
            };
            (Some((stages, pending)), shown, n41, n47, lag)
        } else {
            debug_assert!(feed.is_none() && partner_feed.is_none() && seeds.is_none());
            // Empty pre-slot timeline: N50 remains at the original slot
            // boundary. Never invent a derivative early-display snapshot.
            (None, Vec::new(), 0., 0., 0.)
        };
        let start = Instant::now();
        let (tx, rx) = mpsc::channel::<Event>();
        let (timings, extra, candidate_stats, supplement_stats, pool_stats) =
            thread::scope(|scope| {
                let (priority, release) = (execution.early_delivery()
                    && supplement.as_ref().is_some_and(|b| b.streaming))
                .then(mpsc::channel::<()>)
                .unzip();
                let partner = partners.as_mut().map(|x| {
                    let active = priority.clone();
                    let out = tx.clone();
                    let exchange = partner_feed;
                    scope.spawn(move || {
                        x.run(
                            utc, audio, exchange, out, start, frame, seeds, active, schedule,
                        )
                    })
                });
                let graph_guard = priority
                    .clone()
                    .filter(|_| execution.holds_priority(Task::Graph));
                let staged = owner.map(|(stages, pending)| {
                    let plus = tx.clone();
                    scope.spawn(move || {
                        let _active = priority.filter(|_| execution.holds_priority(Task::Plus));
                        schedule.drive(
                            execution.lane(Task::Plus),
                            crate::native::Stage::Final,
                            || native::final_pass(stages, pending, native_audio, plus, feed),
                        )
                    })
                });
                if let Some(branch) = supplement.as_mut() {
                    branch.deadline = Some(schedule.limit(start + branch.budget));
                }
                let (supplemental, hints) = runtime::launch_n50(
                    scope,
                    supplement.as_mut(),
                    utc,
                    audio,
                    start,
                    assembly.is_some(),
                    dx,
                );
                let hints = coordinates.bind(hints);
                let candidate = frame.map(|frame| {
                    let acquisition = acquisition.expect("bound acquisition");
                    let Some(assembly) = assembly else {
                        // No event sender, native seeds or priority lease required.
                        return scope.spawn(move || {
                            let clock = crate::cpu::Cpu::start();
                            let mut report = acquisition.collect_only(frame, start, hints);
                            report["cpu_ms"] = json!(clock.ms());
                            report
                        });
                    };
                    let tx = tx.clone();
                    scope.spawn(move || {
                        let clock = crate::cpu::Cpu::start();
                        let _active = graph_guard;
                        let mut report = graph::run(
                            frame,
                            acquisition,
                            assembly,
                            even,
                            start,
                            source,
                            &tx,
                            shown,
                            hints,
                            schedule,
                        );
                        report["cpu_ms"] = json!(clock.ms());
                        report
                    })
                });
                // The optional worker has its own publication tag, never a native seed port.
                let union = job.map(|mut job| {
                    job.native = Some(schedule.clone());
                    let events = (execution.may_publish(Task::SoftV5)
                        || plan.runtime.routes.is_some())
                    .then(|| tx.clone());
                    scope.spawn(move || job.run(plan, start, frame.unwrap(), models, events))
                });
                // The supplement has no native sender. Drop the dispatcher copy here.
                drop(tx);
                let report =
                    gate.drain_priority(rx, supplemental, start, lag, &mut on_event, release);
                (
                    staged.map(|h| h.join().unwrap()).unwrap_or_default(),
                    partner.map(|h| h.join().unwrap()),
                    candidate.map(|h| h.join().unwrap()),
                    report,
                    union.map(|t| t.join().unwrap_or_else(|_| json!({"error":"worker panic"}))),
                )
            });
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&candidate_stats, &pool_stats);
        let (timings, plus_cpu) = timings;
        let stats = json!({
            "plus_cpu_ms":plus_cpu,
            "timings":{"base":timings[0],"retry":timings[1],"older":timings[2],"repeat":timings[3],"b":0.0},
            "legacy_enabled":false,
            "partners":extra, "supplement":supplement_stats,
            "lag_ms":lag, "restored_window":restored,
        });
        #[cfg(any(test, feature = "receiver-lab"))]
        let stats = {
            let mut stats = stats;
            stats["pool"] = pool_stats.unwrap_or_default();
            stats["observer"] = json!(observer.map(coordinates::observe));
            stats["graph"] = serde_json::Value::Null;
            stats["acquisition"] = serde_json::Value::Null;
            if let Some(frame) = frame {
                stats["admission"] = frame.admission.stats();
                // Preserve the historical graph report including its inclusive
                // timer. The acquisition-only worker has a separate report.
                let worker = if assembly.is_some() {
                    "graph"
                } else {
                    "acquisition"
                };
                stats[worker] = candidate_stats.expect("bound candidate worker");
                stats[worker]["reads"] = json!(frame.usage());
            }
            stats
        };
        Outcome {
            n41,
            n47,
            lag,
            start,
            stats,
        }
    }
}
