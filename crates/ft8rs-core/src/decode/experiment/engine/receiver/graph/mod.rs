//! B8. Experiment-only candidate data flow under route B (diagram 02).
//! No reference files, history mutation, exposed profile or model inference.
#[path = "../../components/mod.rs"]
mod components;
mod demod;
pub(super) fn register(r: &mut crate::foundation::Registry) {
    front::register(r);
    demod::register(r);
    fec::register(r);
}
#[path = "../../diagnostics/mod.rs"]
#[cfg(any(test, feature = "receiver-lab"))]
mod diagnostics;
mod extensions;
mod front;
mod mapper;
mod migration;
mod native;

#[path = "../../pool/acquisition.rs"]
mod acquisition;
mod fec;
mod jtdx;
mod peaks;
pub(crate) use acquisition::Acquisition;
pub(crate) use peaks::Source as SyncOrigin;
mod plugins;
#[cfg(any(test, feature = "receiver-lab"))]
mod profile;
#[cfg(not(any(test, feature = "receiver-lab")))]
#[path = "untimed.rs"]
mod profile;
pub(crate) mod radio;
mod recovery;
mod refit;
mod residual;
#[path = "../../scheduler/mod.rs"]
mod schedule;
#[path = "../../soft/mod.rs"]
pub(crate) mod soft;
mod speed;
mod views;
use super::StreamDecodedMessage;
use crate::{ms, Event};
use demod::Target;
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use fec::replay_fec;
use fec::Check;
use serde_json::{json, Value};
use std::{
    sync::mpsc::{Receiver, Sender},
    time::{Duration, Instant},
};
pub(in crate::decode::experiment::receiver) use views::cached_band;
pub(crate) use views::{with_fit_cache, CleanBank, Frame, RawBank};

/// A compiled, immutable selection. Mutable decoders and their buffers stay slot-local.
pub(crate) struct Assembly {
    plan: crate::plan::Plan,
    residual: Vec<peaks::Provider>,
    agc_target: bool,
    passes: Vec<crate::plan::Pass>,
}
impl Assembly {
    pub(crate) fn new(plan: crate::plan::Plan) -> Self {
        let selection = plan.candidates();
        let residual = peaks::providers(3, &selection.residual().collect::<Vec<_>>())
            .expect("typed residual registry");
        let agc_target = selection.agc_target();
        Self {
            plan,
            residual,
            agc_target,
            passes: plan.candidate_passes().expect("validated candidate tasks"),
        }
    }
}
#[expect(
    clippy::too_many_arguments,
    reason = "keep borrowed inputs and mutable receiver state separate"
)]
pub(crate) fn run(
    frame: &Frame,
    acquisition: &Acquisition,
    assembly: &Assembly,
    even: bool,
    start: Instant,
    source: Option<Receiver<Vec<StreamDecodedMessage>>>,
    tx: &Sender<Event>,
    shown: Vec<([i32; 79], f64, f64)>,
    hints: Option<crate::new_hybrid::Coordinates>,
    schedule: &crate::native::Slot,
) -> Value {
    let _node = crate::foundation::enter("graph".into());
    let plan = assembly.plan;
    profile::reset();
    profile::phase("views");
    fec::with_cache(plan.cache, plan.runtime.reuse, || {
        let deadline = schedule.limit(start + Duration::from_millis(plan.deadline_ms));
        let before = Instant::now();
        let raw = profile::measure(profile::Sync, || frame.raw());
        profile::phase("early");
        let mut quick = speed::Quick::new(plan);
        quick.shown = shown;
        let e = Instant::now();
        quick.deliver(raw, deadline, tx);
        let early_ms = ms(e);
        profile::phase("primary");
        let (agc, applied) = if assembly.agc_target {
            frame.agc()
        } else {
            (frame.pcm, false)
        };
        let on = applied && agc != frame.pcm;
        let mut report = json!({"agc":on,"length":frame.pcm.len(),"changed":frame.pcm!=agc,
                          "raw_peaks":raw.main.len(),"views_ms":ms(before) - early_ms, "early_ms":early_ms});
        let base = Instant::now();
        let mut native = Target::new(0, frame.pcm, &raw.bands, plan.cache);
        let (pool, agenda, mut pending) =
            acquisition.scan(frame, Some(&native.plus), base, &mut report);
        #[cfg(any(test, feature = "receiver-lab"))]
        if plan.runtime.cross_fec {
            // The hint index links each audit vector to its original source.
            // None of these fields enter the NN worker or become priors.
            report["hint_sources"] = json!(pool
                .all
                .iter()
                .map(|p| (p.src, p.version, p.index))
                .collect::<Vec<_>>());
        }
        Acquisition::publish_coordinates(&pool, hints, &mut report);
        {
            let t = Instant::now();
            let agc_view = on.then(|| super::AudioView::original(agc));
            let agc_bands: Vec<_> = (0..if on { 28 } else { 0 })
                .map(|i| {
                    let agc_view = agc_view.as_ref().unwrap();
                    super::Band::from_fft(
                        &agc_view.spectrum,
                        250. + 100. * i as f64,
                        agc_view.observed,
                    )
                })
                .collect();
            let retire = crate::live::stage() >= 2;
            if retire {
                drop(agc_view);
            }
            let mut target = on.then(|| Target::new(1, agc, &agc_bands, plan.cache));
            if plan.cache {
                native.enable_cache();
                if let Some(a) = target.as_mut() {
                    a.enable_cache();
                }
            }
            let mut check = Check::graph(raw, deadline, plan);
            check.use_registered();
            check.observe_positions();
            let log = schedule::dispatch(
                plan.schedule,
                even,
                &pool,
                &agenda,
                &mut native,
                target.as_mut(),
                &mut check,
                tx,
            );
            #[cfg(any(test, feature = "receiver-lab"))]
            let agc_usage = target.as_ref().map(Target::reuse_stats);
            if retire {
                drop(target);
            }
            if let (Some(feed), Some(front)) = (&frame.candidate_feed, pending.take()) {
                front.submit(feed, &log.verified);
            }
            report["agenda"] =
                json!({"tasks":agenda.primary,"hits":log.verified.len(),"weak":agenda.weak});
            report["primary_ms"] = json!(ms(t));
            use crate::plan::Pass;
            let mut probes = extensions::Trace::default();
            let mut stats = recovery::Log::default();
            let mut search = migration::Trace::default();
            #[cfg(any(test, feature = "receiver-lab"))]
            let mut passes = vec![];
            for &pass in &assembly.passes {
                let begin = Instant::now();
                #[cfg(any(test, feature = "receiver-lab"))]
                let before = check.passed.len();
                if begin >= deadline {
                    #[cfg(any(test, feature = "receiver-lab"))]
                    passes
                        .push(json!({"pass":pass,"status":"deadline","elapsed_ms":0,"accepted":0}));
                    continue;
                }
                let key = match pass {
                    Pass::Native => {
                        profile::phase("extension");
                        probes = schedule.drive(
                            crate::native::Lane::graph_for(plan.runtime.native),
                            crate::native::Stage::Pass,
                            || {
                                extensions::run(
                                    true,
                                    even,
                                    &pool,
                                    &log,
                                    &mut native,
                                    &mut check,
                                    tx,
                                )
                            },
                        );
                        "extension_ms"
                    }
                    Pass::Recovery => {
                        profile::phase("recovery");
                        stats = recovery::run(
                            plan.recovery,
                            even,
                            &pool,
                            &log,
                            &probes,
                            &mut native,
                            &raw.bands,
                            &mut check,
                            tx,
                        );
                        "b5_ms"
                    }
                    Pass::Search => {
                        profile::phase("migration");
                        search = migration::run(
                            &mut quick,
                            raw,
                            &pool,
                            &probes,
                            &stats,
                            &mut native,
                            &mut check,
                            tx,
                        );
                        "b6_ms"
                    }
                };
                let elapsed = ms(begin);
                report[key] = json!(elapsed);
                #[cfg(any(test, feature = "receiver-lab"))]
passes.push(json!({"pass":pass, "status":if Instant::now()>=deadline {"limited"}else{"done"},
                    "elapsed_ms":elapsed,"accepted":check.passed.len().saturating_sub(before)}));
            }
            #[cfg(any(test, feature = "receiver-lab"))]
            {
                report["passes"] = json!(passes);
                report["b5"] = json!(stats);
                report["b6"] = json!(search);
                report["verified_on_demand"] = json!(check.verified_on_demand);
                report["early"] = json!(quick.log);
                let mut usage = native.reuse_stats();
                if let Some(a) = agc_usage {
                    for (v, extra) in usage.iter_mut().zip(a) {
                        *v += extra;
                    }
                }
                report["cache"] = json!(usage);
                report["extension"] = json!(probes);
                report["journal"] = json!(log);
            }
            if retire {
                drop((log, native, quick, probes, stats, search));
            }
            if let Some(source) = source {
                let w = Instant::now();
                let seeds = source
                    .recv_timeout(deadline.saturating_duration_since(w))
                    .unwrap_or_else(|err| {
                        // Losing a recovery opportunity cannot cancel the primary slot.
                        report["skipped_seeds"] = json!(err.to_string());
                        vec![]
                    });
                report["wait_ms"] = json!(ms(w));
                let t = Instant::now();
                profile::phase("residual");
                report["residual"] = serde_json::Value::Array(residual::replay(
                    plan,
                    even,
                    &assembly.residual,
                    frame.pcm,
                    seeds,
                    &mut check,
                    tx,
                ));
                report["residual_ms"] = json!(ms(t));
            }
            #[cfg(any(test, feature = "receiver-lab"))]
            {
                report["port"] = check.port.snapshot();
                if plan.runtime.reuse {
                    report["reuse"] = check.inputs.counters();
                    let [plus, jtdx] = fec::fec_cache::recovered();
                    report["reuse"]["fec_spill"] = json!({"plus":plus,"jtdx":jtdx});
                }
                report["fits"] = json!([check.fits, check.hits]);
                report["profile"] = profile::finish();
                report["pool"] = json!(pool);
            }
        }
        report["timed_out"] = json!(Instant::now() >= deadline);
        report["end_ms"] = json!(ms(start));
        report
    })
}

#[cfg(test)]
mod b8_live_swap {

    // A cold 19-slot fixture supplies the first audio block only. No staged
    // receiver or truth table. These rows never enter the delivery archive.
}
