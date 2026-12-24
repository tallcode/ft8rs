//! B13.6 delivery service. Adapted from B12 src/delivery/mod.rs and the
//! ft8rs 7271a73 Hybrid priority sender lifecycle. Waiting, scheduling and
//! recording share a single N50 monotonic clock including any prior lag.
use super::{
    queue::{Pending, Queue},
    Gate, Running,
};
use crate::Event;
use serde_json::{json, Value};
use std::{
    sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError},
    time::{Duration, Instant},
};

pub(super) struct Clock {
    start: Instant,
    lag: f64,
}

impl Clock {
    pub fn new(start: Instant, lag: f64) -> Self {
        Self { start, lag }
    }

    fn at(&self, t: Instant) -> f64 {
        self.lag + t.duration_since(self.start).as_secs_f64() * 1000.
    }

    fn now(&self) -> f64 {
        self.at(Instant::now())
    }

    fn forward(&self, gate: &mut Gate, mut row: Event, deliver: &mut impl FnMut(Event)) {
        row.at = self.now();
        gate.accept(row, deliver);
    }
}

#[derive(Default)]
struct Record {
    ready_ms: Vec<f64>,
    ready_index: Vec<usize>,
    eligible_ms: Vec<f64>,
    accepted: usize,
    streamed_rows: usize,
    streamed_unique: usize,
    first: Option<f64>,
    last: Option<f64>,
}

impl Record {
    fn publish(
        &mut self,
        gate: &mut Gate,
        (item, eligible): (Pending, f64),
        at: f64,
        before_release: bool,
        deliver: &mut impl FnMut(Event),
    ) {
        let count = gate.first.len();
        gate.accept(
            Event {
                m: item.row,
                at,
                via: format!("supplement/{}", item.id),
                ci: None,
                hi: None,
                native_source: None,
                duplicate: false,
            },
            deliver,
        );
        self.ready_ms.push(item.ready_ms);
        self.ready_index.push(item.index);
        self.eligible_ms.push(eligible);
        self.streamed_rows += usize::from(before_release);
        if gate.first.len() > count {
            self.first.get_or_insert(at);
            self.last = Some(at);
            self.accepted += 1;
            self.streamed_unique += usize::from(before_release);
        }
    }
}

fn wait_time(queue: &Queue, now: f64) -> Duration {
    // A lease and the ready channel have no native select with recv_timeout.
    // The ordinary channel always wakes the consumer immediately. The old
    // priority-only path retains B10's 4 ms check until the final lease.
    if queue.window_ms.is_none() && queue.released_ms.is_none() {
        return Duration::from_millis(4);
    }
    let wait_ms = queue.due_ms().map_or(2., |due| (due - now).clamp(0., 2.));
    Duration::from_secs_f64(wait_ms / 1000.)
}

pub(super) fn drain(
    gate: &mut Gate,
    ordinary: Receiver<Event>,
    mut job: Running<'_>,
    clock: Clock,
    deliver: &mut impl FnMut(Event),
    priority: Option<Receiver<()>>,
) -> Value {
    // No leases means ordinary-channel closure is the only release signal.
    let mut queue = Queue::new(priority.as_ref().and(gate.stream_ms));
    let mut record = Record::default();

    if let Some(lease) = priority {
        loop {
            if queue.released_ms.is_none()
                && matches!(lease.try_recv(), Err(TryRecvError::Disconnected))
            {
                queue.release(clock.now());
            }
            // Prefer ordinary rows already waiting in the mailbox. The
            // supplementary worker never owns one of the ordinary senders.
            match ordinary.try_recv() {
                Ok(row) => {
                    clock.forward(gate, row, deliver);
                    continue;
                }
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) => {}
            }
            if job.cancelled() {
                queue.cancel();
            } else {
                // Only read ahead over deferred hash rows. In particular, an
                // open priority-only lease leaves the legacy FIFO untouched.
                if queue.needs_input() {
                    if let Some((id, at, row)) = job.next_ready() {
                        queue.push(id, clock.at(at), row);
                        continue;
                    }
                }
                if let Some(item) = queue.take(clock.now()) {
                    record.publish(
                        gate,
                        item,
                        clock.now(),
                        queue.released_ms.is_none(),
                        deliver,
                    );
                    continue;
                }
            }
            match ordinary.recv_timeout(wait_time(&queue, clock.now())) {
                Ok(row) => clock.forward(gate, row, deliver),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    } else {
        for row in ordinary {
            clock.forward(gate, row, deliver);
        }
    }

    let ordinary_end_ms = clock.now();
    queue.release(ordinary_end_ms);
    // Nothing can race for ordinary priority now. Flush the private queue
    // before reading more rows and drain streamed callbacks before any join.
    loop {
        if job.cancelled() {
            queue.cancel();
            break;
        }
        let Some(item) = queue.take(clock.now()) else {
            break;
        };
        record.publish(gate, item, clock.now(), false, deliver);
    }
    job.drain_ready(|id, at, row| {
        queue.push(id, clock.at(at), row);
        let item = queue.take(clock.now()).expect("closed priority queue");
        record.publish(gate, item, clock.now(), false, deliver);
    });
    let outcome = job.finish(clock.start);
    let finish_ms = clock.lag + outcome.finish_ms;
    for row in outcome.rows {
        queue.push(outcome.id, finish_ms, row);
        let item = queue.take(clock.now()).expect("closed batch queue");
        record.publish(gate, item, clock.now(), false, deliver);
    }

    let rows = record.ready_ms.len();
    let priority_end_ms = queue.released_ms.expect("ordinary path exhausted");
    let open_ms = record
        .eligible_ms
        .iter()
        .copied()
        .fold(priority_end_ms, f64::min);
    json!({
        "id": outcome.id, "status": outcome.status, "error": outcome.error,
        "hints": outcome.hints, "trace": outcome.trace,
        "finish_ms": finish_ms, "over_budget": outcome.over_budget,
        "publish_ms": record.first, "last_publish_ms": record.last,
        "open_ms": open_ms, "priority_end_ms": priority_end_ms,
        "ordinary_end_ms": ordinary_end_ms, "stream_ms": queue.window_ms,
        "rows": rows, "accepted": record.accepted, "duplicates": rows - record.accepted,
        "ready_ms": record.ready_ms, "ready_index": record.ready_index,
        "eligible_ms": record.eligible_ms, "streamed_rows": record.streamed_rows,
        "streamed_unique": record.streamed_unique,
        "cancelled_pending": queue.cancelled_rows
    })
}
