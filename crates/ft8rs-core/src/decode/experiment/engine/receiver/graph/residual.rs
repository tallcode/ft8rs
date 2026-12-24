//! B4.7. Disposable child views and unchanged cooperative cancellation gates.
//! Input consists only of primary Regular native observations. Neither graph
//! results nor previously recovered rows can be seeds. Failed proposals and
//! failed child views leave the parent intact. No edits to originals.
use super::{demod::Target, peaks::Pool, profile, schedule, Check, Event, StreamDecodedMessage};
use crate::decode::{cooperative::recovery, lib_wsjtx_plus::subtractft8::subtract_ft8};
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::json;
use serde_json::Value;
use std::{sync::mpsc::Sender, time::Instant};

pub(super) fn replay(
    plan: crate::plan::Plan,
    even: bool,
    providers: &[super::peaks::Provider],
    original: &[f32],
    mut seeds: Vec<StreamDecodedMessage>,
    check: &mut Check,
    tx: &Sender<Event>,
) -> Vec<Value> {
    #[cfg(not(any(test, feature = "receiver-lab")))]
    let rounds = Vec::new();
    #[cfg(any(test, feature = "receiver-lab"))]
    let mut rounds: Vec<Value> = vec![];
    seeds.retain(|r| recovery::eligible_shape(r, 200., 3000.));
    seeds.sort_by(|a, b| b.snr.total_cmp(&a.snr));
    #[cfg(any(test, feature = "receiver-lab"))]
    let mut parent = 0;
    let mut pcm = original.to_vec();
    for (i, group) in seeds.chunks(recovery::MAX_SEEDS).take(2).enumerate() {
        if Instant::now() >= check.deadline {
            break;
        }
        let version = (3 + i) as u8;
        let (next, d) = recovery::prepare_with_subtractor(
            &pcm,
            group,
            200.,
            3000.,
            subtract_ft8,
            Some(check.deadline),
        );
        #[cfg(any(test, feature = "receiver-lab"))]
        let mut r = json!({"parent":parent,"child":version,"accepted":d.accepted,"proposed":d.proposed,"rejected":d.rejected_support,
            "seed_positions":group.iter().map(|x|(x.freq,x.dt)).collect::<Vec<_>>()});
        if d.accepted > 0 && Instant::now() < check.deadline {
            #[cfg(any(test, feature = "receiver-lab"))]
            if crate::capture::enabled() {
                crate::capture::pcm("graph_residual", &next, r.clone());
            }
            let frame = super::Frame::new(&next);
            let bank = profile::measure(profile::Sync, || frame.raw());
            let mut view = Target::new(version, &next, &bank.bands, plan.cache);
            if plan.cache {
                view.enable_cache();
            }
            let mut pool = profile::measure(profile::Sync, || {
                Pool::assembled(&frame, version, Some(&view.plus), providers)
            });
            pool.associate();
            let front = pool.compile(plan.schedule.residual.groups);
            check.port.residual = Some(version);
            let _log = schedule::dispatch(
                plan.schedule,
                even,
                &pool,
                &front.agenda,
                &mut view,
                None,
                check,
                tx,
            );
            check.port.residual = None;
            #[cfg(any(test, feature = "receiver-lab"))]
            {
                r["cache"] = json!(view.reuse_stats());
                r["pool"] = json!(pool);
                r["journal"] = json!(_log);
            }
            pcm = next;
            #[cfg(any(test, feature = "receiver-lab"))]
            {
                parent = version;
            }
        }
        #[cfg(any(test, feature = "receiver-lab"))]
        rounds.push(r);
    }
    rounds
}
