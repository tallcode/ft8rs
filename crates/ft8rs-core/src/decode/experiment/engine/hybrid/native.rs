//! Plus is the only owner of this three-stage stream. Adapted from
//! B12 hybrid/mod.rs and ft8rs 7271a73 hybrid/mod.rs. No autonomous
//! path has a handle to Pending or the typed Notice sender.
use super::*;
use crate::decode::lib_wsjtx_plus::session::stages::Pending;
pub(super) struct Prepared {
    pub pending: Pending,
    pub shown: Vec<([i32; 79], f64, f64)>,
    pub n41: f64,
    pub n47: f64,
    pub lag: f64,
}
#[expect(
    clippy::too_many_arguments,
    reason = "keep borrowed inputs and mutable receiver state separate"
)]
pub(super) fn prepare(
    resume: Option<Box<window::Loaded>>,
    schedule: &crate::native::Slot,
    stages: &mut History,
    plan: Plan,
    utc: &SlotTimestamp,
    audio: &[f32],
    feed: Option<&mpsc::Sender<Notice>>,
    gate: &mut Gate,
    mut on_event: impl FnMut(Event),
) -> Prepared {
    let begin = Instant::now();
    let lane = plan.execution().unwrap().lane(Task::Plus);
    #[cfg(any(test, feature = "receiver-lab"))]
    let trace = crate::capture::enabled();
    #[cfg(any(test, feature = "receiver-lab"))]
    let mut prefix = window::Receipts::new();
    let mut publish = |r: &crate::stream::session::StreamDecodedWithProvenance, at: f64| {
        gate.accept(
            Event {
                m: r.decode.clone(),
                via: format!("n41/{:?}", r.provenance),
                at,
                ci: None,
                hi: None,
                native_source: Some(r.provenance),
                duplicate: false,
            },
            &mut on_event,
        );
        if let Some(feed) = feed {
            let _ = feed.send(Notice::Plus(r.clone(), true));
        }
    };
    let (mut pending, n41, restored_n47) = if let Some(saved) = resume {
        // Only the isolated offline result ledger sees these frozen prefix
        // events. No native callback, AP update or search is run a second time.
        let old = *saved;
        *stages = old.stages;
        schedule.drive(lane, crate::native::Stage::Early, || {
            for scan in old.scans {
                scan.publish(lane);
            }
        });
        for (at, row) in old.prefix {
            publish(&row, at);
        }
        (old.pending, old.n41, old.n47)
    } else {
        let pending = schedule.drive(lane, crate::native::Stage::Early, || {
            stages.early(utc, &audio[..141696], |r| {
                let at = ms(begin) - 3192.;
                publish(r, at);
                #[cfg(any(test, feature = "receiver-lab"))]
                if trace {
                    prefix.push((at, r.clone()));
                }
            })
        });
        let n41 = ms(begin);
        #[cfg(any(test, feature = "receiver-lab"))]
        if trace {
            window::save_early(stages, &pending, lane, utc, audio, &prefix, n41);
        }
        (pending, n41, None)
    };
    let shown = if plan.branches.graph && plan.early.skip_displayed {
        gate.snapshot()
    } else {
        vec![]
    };
    let n47 = restored_n47.unwrap_or_else(|| {
        let t = Instant::now();
        schedule.drive(lane, crate::native::Stage::Subtract, || {
            stages.subtract(&mut pending, &audio[..162432])
        });
        let elapsed = ms(t);
        #[cfg(any(test, feature = "receiver-lab"))]
        if trace {
            window::save_delta(&pending, utc, audio, elapsed);
        }
        elapsed
    });
    let lag = ((n41 - 1728.).max(0.) + n47 - 1464.).max(0.);
    Prepared {
        pending,
        shown,
        n41,
        n47,
        lag,
    }
}
pub(super) fn final_pass(
    stages: &mut History,
    pending: Pending,
    audio: &[f32],
    plus: mpsc::Sender<Event>,
    feed: Option<mpsc::Sender<Notice>>,
) -> ([f64; 4], f64) {
    let clock = crate::cpu::Cpu::start();
    let t = stages.late(
        pending,
        audio,
        |stage, r| {
            plus.send(Event {
                m: r.decode.clone(),
                via: format!("{stage}/{:?}", r.provenance),
                at: 0.,
                ci: None,
                hi: None,
                native_source: Some(r.provenance),
                duplicate: false,
            })
            .unwrap();
            if let Some(feed) = &feed {
                if stage == "n50" {
                    let _ = feed.send(Notice::Plus(r.clone(), false));
                }
            }
        },
        || {
            if let Some(feed) = &feed {
                let _ = feed.send(Notice::Sealed);
            }
        },
    );
    (t, clock.ms())
}
