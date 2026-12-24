//! 7271a73 decode/hybrid/mod.rs, cooperative/observation.rs and lib_jtdx/mod.rs.
//! Reuse the native session constructors, branch settings, snapshot and seed
//! rules. No Hybrid facade on the experimental path. Never mutate Plus from
//! peer rows. AGC is output and nuisance modelling only.
use super::*;
use crate::decode::experiment::receiver::route_b::graph::with_fit_cache;
use crate::native::Jtdx;
use crate::{ms, Event};
use serde_json::{json, Value};
mod admission;
mod dsp;
mod geography;
mod peers;
use crate::plan::{Execution, Task};
pub(crate) use peers::Notice;
mod sic;
type Row = StreamDecodedWithProvenance;
type Output = mpsc::Sender<Event>;
/// Only this native collector can construct a commit. The displayed rows,
/// graph, NN, residual and exp callbacks have no write access to A7.
pub(crate) struct NativeSnapshot(Vec<StreamDecodedMessage>);
impl NativeSnapshot {
    pub(crate) fn rows(&self) -> impl Iterator<Item = &StreamDecodedMessage> {
        self.0.iter()
    }
}
pub(crate) struct Partners {
    pub(crate) diagnostics: ExperimentDiagnostics,
    snapshot: Option<NativeSnapshot>,
    execution: Execution,
    config: StreamDecodeConfig,
    ordinary: Option<JtdxStreamDecodeSession>,
    agc: Option<JtdxStreamDecodeSession>,
    history: Option<field::History>,
    cache_fits: bool,
}
fn send(out: &Output, m: &StreamDecodedMessage, via: &str) {
    out.send(Event {
        m: m.clone(),
        at: 0.,
        via: via.into(),
        ci: None,
        hi: None,
        native_source: None,
        duplicate: false,
    })
    .unwrap()
}
impl Partners {
    pub(crate) fn take_snapshot(&mut self) -> Option<NativeSnapshot> {
        self.snapshot.take()
    }
    #[cfg(test)]
    pub(crate) fn new(plan: crate::plan::Plan) -> Option<Self> {
        Self::for_stream(plan, &StreamDecodeConfig::default())
    }
    pub(crate) fn for_stream(plan: crate::plan::Plan, base: &StreamDecodeConfig) -> Option<Self> {
        let execution = plan.execution().expect("validated partner plan");
        let b = execution.branches;
        assert!(!b.sic || b.jtdx);
        assert!(!b.residual || b.graph);
        // A residual-only plan still needs the sealed, native Plus seeds.
        if !(b.jtdx || b.agc || b.exp || b.field || b.residual) {
            return None;
        }
        let config = StreamDecodeConfig {
            profile: DecodeProfile::Hybrid,
            hybrid_sic: b.sic,
            hybrid_nn_model: None,
            cooperative_realtime: true,
            nagcc: false,
            ..base.clone()
        };
        let (ordinary, agc) = if b.jtdx || b.agc {
            let [j, a] = jtdx_branch_configs(&config);
            (
                b.jtdx.then(|| Jtdx::build(j, &execution.lane(Task::Jtdx))),
                b.agc.then(|| Jtdx::build(a, &execution.lane(Task::Agc))),
            )
        } else {
            (None, None)
        };
        Some(Self {
            diagnostics: Default::default(),
            snapshot: None,
            execution,
            config,
            ordinary,
            agc,
            history: b.field.then(field::History::default),
            cache_fits: plan.cache,
        })
    }
    #[cfg(test)]
    pub(crate) fn allocated(&self) -> [bool; 3] {
        [
            self.ordinary.is_some(),
            self.agc.is_some(),
            self.history.is_some(),
        ]
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run(
        &mut self,
        utc: &SlotTimestamp,
        audio: &[f32],
        exchange: Option<(mpsc::Sender<Notice>, mpsc::Receiver<Notice>)>,
        out: Output,
        start: Instant,
        frame: Option<&crate::decode::experiment::receiver::route_b::graph::Frame>,
        seed_tx: Option<mpsc::Sender<Vec<StreamDecodedMessage>>>,
        active: Option<mpsc::Sender<()>>,
        schedule: &crate::native::Slot,
    ) -> Value {
        self.diagnostics = Default::default();
        let Self {
            diagnostics,
            snapshot,
            execution,
            config,
            ordinary,
            agc,
            history,
            cache_fits,
        } = self;
        let cache_fits = *cache_fits;
        let cfg = &*config;
        let execution = *execution;
        let deadline = start
            + Duration::from_millis(
                execution
                    .budget_ms(Task::Exp)
                    .or_else(|| execution.budget_ms(Task::Field))
                    .unwrap_or(0),
            );
        let deadline = schedule.limit(deadline);
        let cache = (execution.branches.exp || history.is_some()).then(Cache::default);
        let cache = cache.as_ref();
        let (bus, incoming) = exchange.unzip();
        let mut w = Vec::new();
        let mut j = Vec::new();
        let mut info = json!({});
        thread::scope(|scope| {
            let native = ordinary.as_mut().map(|session| {
                let j_out = out.clone();
                scope.spawn(move || {
                    let clock = crate::cpu::Cpu::start();
                    let mut skipped = Vec::new();
                    #[cfg(any(test, feature = "receiver-lab"))]
                    let mut audit = Vec::new();
                    #[cfg(not(any(test, feature = "receiver-lab")))]
                    let audit = ();
                    let lane = execution.lane(Task::Jtdx);
                    let mut rows = schedule
                        .drive(lane, crate::native::Stage::Finish, || {
                            Jtdx::receive(session, &lane, utc, audio, |r| {
                                let decision = (r.provenance == StreamDecodeProvenance::A7Memory)
                                    .then(|| {
                                        admission::decide(
                                            execution.runtime.a7_delivery,
                                            &r.decode,
                                            cfg.nfa,
                                            cfg.nfb,
                                        )
                                    });
                                let publish = decision.as_ref().is_none_or(|d| d.accepted);
                                ordinary_callback(&j_out, bus.as_ref(), r, publish, &mut skipped);
                                #[cfg(any(test, feature = "receiver-lab"))]
                                if let Some(d) = decision {
                                    audit.push((r.decode.clone(), d));
                                }
                                Ok(())
                            })
                        })
                        .unwrap();
                    if let Some(tx) = bus {
                        let _ = tx.send(Notice::Done(std::mem::take(&mut rows)));
                    }
                    (rows, ms(start), clock.ms(), skipped, audit)
                })
            });
            let agc_enabled = agc.is_some();
            let complement = agc.as_mut().map(|session| {
                let out = out.clone();
                scope.spawn(move || {
                    let clock = crate::cpu::Cpu::start();
                    let lane = execution.lane(Task::Agc);
                    let rows = schedule
                        .drive(lane, crate::native::Stage::Finish, || {
                            Jtdx::receive(session, &lane, utc, audio, |r| {
                                send(&out, &r.decode, &format!("agc/{:?}", r.provenance));
                                Ok(())
                            })
                        })
                        .unwrap();
                    (rows, ms(start), clock.ms())
                })
            });
            let field_task = history.as_ref().map(|history| {
                let worker = field::launch(
                    scope,
                    Stage::current(),
                    audio,
                    cfg,
                    history.earlier(utc),
                    deadline,
                    cache.expect("field cache"),
                );
                let out = out.clone();
                let field_active = active
                    .clone()
                    .filter(|_| execution.holds_priority(Task::Field));
                scope.spawn(move || {
                    let _guard = field_active;
                    dsp::field_rows(worker, &out)
                })
            });
            let mut peers =
                peers::Exchange::new(incoming.is_some(), native.is_some(), seed_tx.is_some());
            let mut jobs = vec![];
            let mut preview = None;
            #[cfg(any(test, feature = "receiver-lab"))]
            let mut order = crate::peer_order::Order::claim(
                incoming.is_some(),
                incoming.is_some() && native.is_some(),
            );
            while peers.pending() {
                #[cfg(not(any(test, feature = "receiver-lab")))]
                let event = incoming
                    .as_ref()
                    .expect("peer exchange")
                    .recv()
                    .expect("native session stopped");
                #[cfg(any(test, feature = "receiver-lab"))]
                let event = order.next(
                    || {
                        incoming
                            .as_ref()
                            .expect("peer exchange")
                            .recv()
                            .expect("native session stopped")
                    },
                    |event| match event {
                        Notice::Plus(..) => (true, false),
                        Notice::Sealed => (true, true),
                        Notice::Peer(..) => (false, false),
                        Notice::Done(..) => (false, true),
                    },
                );
                let Some(dir) = peers.accept(event) else {
                    continue;
                };
                #[cfg(not(any(test, feature = "receiver-lab")))]
                let at = start.elapsed();
                #[cfg(any(test, feature = "receiver-lab"))]
                let at = order.at(start.elapsed());
                if dir == SignalSource::Wsjtx {
                    let (w_seen, j_seen) = peers.seen();
                    if execution.branches.exp {
                        let snapshot = baseline_snapshot(w_seen, j_seen, &[]);
                        preview = Some(scope.spawn(move || {
                            with_fit_cache(cache_fits, || {
                                crate::decode::experiment::receiver::prepare_shared(
                                    frame.map(|f| f.clean()),
                                    audio,
                                    snapshot,
                                    cfg.nfa,
                                    cfg.nfb,
                                    deadline,
                                )
                            })
                        }));
                    }
                }
                if let Some(admission) = execution
                    .budget_ms(Task::Sic)
                    .filter(|_| sic::accepts(execution.runtime.sic_target, dir))
                {
                    let (name, seeds) = peers.recovery(dir, cfg);
                    let out = out.clone();
                    let guard = active
                        .clone()
                        .filter(|_| execution.holds_priority(Task::Sic));
                    jobs.push((
                        name,
                        scope.spawn(move || {
                            let _active = guard;
                            sic::run(
                                schedule,
                                execution,
                                dir,
                                seeds,
                                cfg,
                                utc,
                                audio,
                                &out,
                                at,
                                schedule
                                    .limit(start + Duration::from_millis(admission))
                                    .saturating_duration_since(start),
                            )
                        }),
                    ));
                }
            }
            #[cfg(any(test, feature = "receiver-lab"))]
            {
                info["peer_clock"] = order.finish();
            }
            if let Some(seed_tx) = seed_tx {
                let _ = seed_tx.send(peers.clean_seeds());
            }
            let w_seen = peers.plus_seen;
            let j_seen = peers.jtdx_seen;
            w = std::mem::take(&mut peers.plus);
            j = std::mem::take(&mut peers.ordinary);
            if let Some(worker) = native {
                let (direct, j_ms, j_cpu, skipped, audit) = worker.join().unwrap();
                #[cfg(not(any(test, feature = "receiver-lab")))]
                let _ = (&skipped, &audit);
                #[cfg(any(test, feature = "receiver-lab"))]
                {
                    info["ordinary_a7"] = json!(audit);
                    info["skipped_jtdx_a7"] = json!(skipped);
                }
                if incoming.is_none() {
                    j = direct;
                }
                info["j_cpu_ms"] = json!(j_cpu);
                info["j_ms"] = json!(j_ms);
            }
            let (a, agc_ms, agc_cpu) = complement.map(|t| t.join().unwrap()).unwrap_or_default();
            if agc_enabled {
                info["agc_cpu_ms"] = json!(agc_cpu);
                info["agc_ms"] = json!(agc_ms);
            }
            info["native"] = json!([w.len(), j.len(), a.len()]);
            // ft8rs 7271a73 decode/hybrid/mod.rs baseline_snapshot and
            // add_a7_rows. Seal the native-only evidence before exp starts.
            let baseline = (execution.branches.exp || execution.native_a7())
                .then(|| baseline_snapshot(&w_seen, &j_seen, &a));
            *snapshot = if execution.native_a7() {
                let rows = baseline.as_ref().expect("native baseline");
                info["native_a7"] = json!(rows.len());
                Some(NativeSnapshot(rows.clone()))
            } else {
                None
            };
            if execution.branches.exp {
                let baseline = baseline.expect("native preview");
                let (prepared, pre_fft) = preview.map(|t| t.join().unwrap()).unwrap_or_default();
                let clock = crate::cpu::Cpu::start();
                let (dsp_stats, post_fft) = with_fit_cache(cache_fits, || {
                    dsp::finish(
                        prepared,
                        baseline,
                        audio,
                        cfg,
                        deadline,
                        cache.expect("wave cache"),
                        &out,
                        active,
                        execution.holds_priority(Task::ExpTail),
                        execution.runtime.tail.switches(),
                        diagnostics,
                    )
                });
                info["exp_cpu_ms"] = json!(clock.ms());
                info["exp"] = dsp_stats;
                info["fit_fft"] = json!([pre_fft, post_fft]);
            } else {
                drop(active);
            }
            drop(out);
            for (name, t) in jobs {
                info[name] = t.join().unwrap()
            }
            if let Some(t) = field_task {
                let (report, field) = t.join().unwrap();
                info["field"] = report;
                diagnostics.field = field;
            }
        });
        if ordinary.is_some() && cfg.lft8apon && !cfg.lapcqonly {
            if let Some(history) = history {
                history.observe(utc, &w, &j);
            }
        }
        info
    }
}

// B19, plan C. This is the ordinary JTDX callback of the B17 experimental
// coordinator. The tagged stream, native exchange and final native rows are
// unchanged. Skip only direct publication, before the first-wins ledger.
fn ordinary_callback(
    out: &Output,
    bus: Option<&mpsc::Sender<Notice>>,
    row: &Row,
    publish: bool,
    skipped: &mut Vec<StreamDecodedMessage>,
) {
    #[cfg(not(any(test, feature = "receiver-lab")))]
    let _ = (&skipped,);
    if row.provenance == StreamDecodeProvenance::A7Memory && !publish {
        #[cfg(any(test, feature = "receiver-lab"))]
        skipped.push(row.decode.clone());
    } else {
        send(out, &row.decode, &format!("jtdx/{:?}", row.provenance));
    }
    if let Some(tx) = bus {
        let _ = tx.send(Notice::Peer(row.decode.clone()));
    }
}

#[cfg(test)]
mod b19_tests {
    use super::*;
    #[test]
    fn b19_only_ordinary_a7_skips_publication_and_still_reaches_peer() {
        use StreamDecodeProvenance::*;
        let (out, display) = mpsc::channel();
        let (bus, peer) = mpsc::channel();
        let mut skipped = Vec::new();
        for source in [A7Memory, Regular, Unknown, JtdxDeep] {
            let row = Row {
                provenance: source,
                decode: StreamDecodedMessage {
                    freq: 1250.0,
                    dt: 0.2,
                    msg: "CQ K1ABC FN42".into(),
                    snr: -8.0,
                    sync: 1.0,
                    itone: [0; 79],
                },
            };
            ordinary_callback(&out, Some(&bus), &row, false, &mut skipped);
            assert!(matches!(peer.try_recv(), Ok(Notice::Peer(m)) if m.msg == row.decode.msg));
            if source == A7Memory {
                assert!(display.try_recv().is_err());
            } else {
                assert_eq!(display.try_recv().unwrap().via, format!("jtdx/{source:?}"));
            }
        }
        assert_eq!(skipped.len(), 1);
    }
}

#[cfg(any(test, feature = "receiver-lab"))]
mod checkpoint;

impl Partners {
    pub(crate) fn restore_live(&mut self, raw: Option<JtdxRestore>, agc: Option<JtdxRestore>) {
        for (owner, state) in [(&mut self.ordinary, raw), (&mut self.agc, agc)] {
            if let (Some(o), Some(s)) = (owner, state) {
                o.restore_history(s)
            }
        }
    }
    pub(crate) fn checkpoints(&self, mut emit: impl FnMut(JtdxBranch, JtdxCheckpoint)) {
        for (id, owner) in [
            (JtdxBranch::Primary, &self.ordinary),
            (JtdxBranch::Complement, &self.agc),
        ] {
            if let Some(o) = owner {
                emit(id, Jtdx::live_checkpoint(o))
            }
        }
    }
}
