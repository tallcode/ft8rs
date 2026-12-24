//! B13.6. One slot-local policy over the B10 priority leases. It can only
//! delay a supplement. Native buffers, AP and cancellation never enter it.
//! The caller supplies all timestamps, so eligibility is deterministic.
use crate::{decode::experiment::valid_tones, StreamDecodedMessage};
use std::collections::VecDeque;

pub(super) struct Pending {
    pub id: &'static str,
    pub ready_ms: f64,
    pub index: usize,
    pub row: StreamDecodedMessage,
    deadline_ms: Option<f64>,
}

pub(super) struct Queue {
    pub window_ms: Option<u64>,
    pub released_ms: Option<f64>,
    pending: VecDeque<Pending>,
    received: usize,
    pub cancelled_rows: usize,
}

impl Queue {
    pub fn new(window_ms: Option<u64>) -> Self {
        Self {
            window_ms,
            released_ms: None,
            pending: VecDeque::new(),
            received: 0,
            cancelled_rows: 0,
        }
    }

    pub fn release(&mut self, now_ms: f64) {
        self.released_ms.get_or_insert(now_ms);
    }

    pub fn cancel(&mut self) {
        self.cancelled_rows += self.pending.len();
        self.pending.clear();
    }

    pub fn push(&mut self, id: &'static str, ready_ms: f64, row: StreamDecodedMessage) {
        // A later native hash spelling may be more complete. As in ft8rs
        // 7271a73 neural/mod.rs::forward, isolate the wait to that row.
        // The priority release always restores the original ready order.
        let deadline_ms = self
            .window_ms
            .filter(|_| !row.msg.contains(['<', '>']) && valid_tones(&row.itone))
            .map(|ms| ready_ms + ms as f64);
        self.pending.push_back(Pending {
            id,
            ready_ms,
            index: self.received,
            row,
            deadline_ms,
        });
        self.received += 1;
    }

    fn next(&self) -> Option<(usize, f64)> {
        if let Some(end) = self.released_ms {
            let row = self.pending.front()?;
            let due = row.deadline_ms.map_or(end, |limit| end.min(limit));
            return Some((0, row.ready_ms.max(due)));
        }
        // The grace period is relative to Input::emit, never to the time
        // the consumer observes the row. Unresolved identities do not
        // delay unrelated, complete frames.
        self.pending
            .iter()
            .enumerate()
            .find_map(|(i, row)| row.deadline_ms.map(|due| (i, due)))
    }

    pub fn needs_input(&self) -> bool {
        (self.released_ms.is_some() || self.window_ms.is_some()) && self.next().is_none()
    }

    pub fn due_ms(&self) -> Option<f64> {
        self.next().map(|(_, at)| at)
    }

    pub fn take(&mut self, now_ms: f64) -> Option<(Pending, f64)> {
        let (i, due) = self.next()?;
        if due > now_ms {
            return None;
        }
        Some((self.pending.remove(i)?, due))
    }
}
