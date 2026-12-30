//! Slot continuity and N50 worker lifecycle. Deadlines are cooperative as in
//! ft8rs decode/experiment/neural/mod.rs. Streamed rows are committed when
//! produced. The default B8 batch remains atomic on failure or timeout.
//! A scoped worker cannot retain a stale audio view beyond this slot.
use super::supplement::{CandidateHint, Input, ReadyRow, Supplement};
use crate::{ms, SlotTimestamp, StreamDecodedMessage};
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, sync_channel, Receiver, SyncSender},
        Arc,
    },
    thread::{Builder, Scope, ScopedJoinHandle},
    time::Instant,
};

mod continuity;
pub(super) use continuity::Timeline;

/// Signal cancellation of the current N50 task without borrowing the session.
/// Its successor starts with a fresh private history.
// The CLI replays to completion. Cancellation is exercised in lifecycle tests
// and will be driven by the streaming owner on shutdown.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone)]
pub(crate) struct Cancellation(Arc<AtomicBool>);
#[cfg_attr(not(test), allow(dead_code))]
impl Cancellation {
    pub(crate) fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
}

pub(super) struct Outcome {
    pub(super) id: &'static str,
    pub(super) status: &'static str,
    pub(super) error: Option<String>,
    pub(super) hints: usize,
    pub(super) trace: Option<serde_json::Value>,
    pub(super) finish_ms: f64,
    pub(super) over_budget: bool,
    pub(super) rows: Vec<StreamDecodedMessage>,
}

pub(super) struct Running<'s> {
    id: &'static str,
    cancel: Arc<AtomicBool>,
    stream: Option<Receiver<ReadyRow>>,
    task: std::io::Result<ScopedJoinHandle<'s, Outcome>>,
}

impl Running<'_> {
    // The delivery service may already hold one or more ready rows when
    // cancellation arrives. Do not commit those after an explicit stop.
    pub(super) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    // Match Hybrid's nn_worker ordering. Only the delivery gate drains this
    // queue. There is no join barrier between two already available rows.
    pub(super) fn next_ready(&self) -> Option<(&'static str, Instant, StreamDecodedMessage)> {
        if self.cancelled() {
            return None;
        }
        let (at, m) = self.stream.as_ref()?.try_recv().ok()?;
        Some((self.id, at, m))
    }

    pub(super) fn drain_ready(
        &mut self,
        mut forward: impl FnMut(&'static str, Instant, StreamDecodedMessage),
    ) {
        if let Some(stream) = self.stream.take() {
            for (at, row) in stream {
                if self.cancelled() {
                    break;
                }
                forward(self.id, at, row);
            }
        }
    }

    pub(super) fn finish(self, start: Instant) -> Outcome {
        let (status, error) = match self.task {
            Ok(t) => match t.join() {
                Ok(mut outcome) => {
                    // Cancellation can arrive after a fast worker has returned
                    // but before ordinary delivery has closed.
                    if outcome.status == "ok" && self.cancel.load(Ordering::Acquire) {
                        outcome.status = "cancelled";
                        outcome.rows.clear();
                    }
                    return outcome;
                }
                Err(_) => ("panic", "supplement worker aborted".to_owned()),
            },
            Err(e) => ("spawn_failed", e.to_string()),
        };
        Outcome {
            id: self.id,
            status,
            error: Some(error),
            hints: 0,
            trace: None,
            finish_ms: ms(start),
            over_budget: false,
            rows: vec![],
        }
    }
}

pub(super) fn launch_n50<'s, 'env>(
    scope: &'s Scope<'s, 'env>,
    branch: Option<&'s mut Supplement>,
    utc: &'s SlotTimestamp,
    samples: &'s [f32],
    start: Instant,
    graph: bool,
    dx: Option<crate::decode::experiment::pursuit::Tap>,
) -> (Option<Running<'s>>, Option<SyncSender<Vec<CandidateHint>>>) {
    let Some(branch) = branch else {
        return (None, None);
    };
    let id = branch.id;
    if branch.cancel.swap(false, Ordering::AcqRel) {
        branch.reset();
    }
    let (tx, hints) = (graph && branch.accepts_hints)
        .then(|| sync_channel(1))
        .unzip();
    // Keep the streaming queue private. Unbounded like the upstream message
    // channel, to avoid blocking a receiver while ordinary paths still run.
    let streaming = branch.streaming;
    let (ready, stream) = streaming.then(channel::<ReadyRow>).unzip();
    let cancel = Arc::clone(&branch.cancel);
    let watch = Arc::clone(&cancel);
    let task = Builder::new()
        .name(format!("supplement-{id}"))
        .spawn_scoped(scope, move || {
            let mut input = Input {
                dx,
                utc,
                samples,
                deadline: branch.deadline.take().unwrap_or(start + branch.budget),
                cancel: &cancel,
                feed: branch.feed.take(),
                exchange: branch.exchange.take(),
                hints,
                received: 0,
                ready,
                trace: None,
            };
            let skipped = input.stopped();
            let result = catch_unwind(AssertUnwindSafe(|| {
                if skipped.is_some() {
                    Ok(vec![])
                } else {
                    branch.run(&mut input)
                }
            }));
            let (status, rows, error) = match result {
                Err(_) => (
                    "panic",
                    vec![],
                    Some("supplement receiver panicked".to_owned()),
                ),
                Ok(Err(message)) => ("error", vec![], Some(message)),
                Ok(Ok(rows)) => match skipped.or_else(|| input.stopped()) {
                    // A soft deadline bounds work inside the streaming
                    // algorithm. Preserve completed callbacks and the same
                    // per-parity history that official Hybrid retains.
                    Some("timeout") if streaming && skipped.is_none() => ("ok", rows, None),
                    Some(status) => (status, vec![], None),
                    None => ("ok", rows, None),
                },
            };
            if status != "ok" {
                branch.reset();
            }
            Outcome {
                id,
                status,
                rows,
                error,
                hints: input.received,
                trace: input.trace,
                finish_ms: ms(start),
                over_budget: Instant::now() >= input.deadline,
            }
        });
    if task.is_err() {
        // A skipped slot is a history discontinuity for this branch alone.
        watch.store(true, Ordering::Release);
    }
    (
        Some(Running {
            id,
            stream,
            task,
            cancel: watch,
        }),
        tx,
    )
}

pub(super) fn cancellation(branch: &Supplement) -> Cancellation {
    Cancellation(Arc::clone(&branch.cancel))
}
