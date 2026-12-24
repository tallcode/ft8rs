//! Source mapping: ft8rs 7271a73 hybrid/delivery.rs::same_hybrid_delivery.
//! First callback wins. The recording harness can separately inspect duplicates.
mod queue;
mod stream;

use super::runtime::Running;
use crate::{Event, StreamDecodedMessage};
use std::{sync::mpsc::Receiver, time::Instant};

#[derive(Default)]
pub(super) struct Gate {
    stream_ms: Option<u64>,
    first: Vec<StreamDecodedMessage>,
}
impl Gate {
    pub(super) fn new(stream_ms: Option<u64>) -> Self {
        Self {
            stream_ms,
            ..Self::default()
        }
    }

    // B7.6b: immutable, same-slot N41 delivery identities only. No history
    // or recovery results; no access to any native mutable session.
    pub(super) fn seed(&mut self, row: &StreamDecodedMessage) {
        if !self
            .first
            .iter()
            .any(|m| crate::decode::hybrid::delivery::same_hybrid_delivery(m, row))
        {
            self.first.push(row.clone());
        }
    }
    pub(super) fn snapshot(&self) -> Vec<([i32; 79], f64, f64)> {
        self.first
            .iter()
            .filter(|m| m.itone != [0; 79])
            .map(|m| (m.itone, m.freq, m.dt))
            .collect()
    }
    pub(super) fn accept(&mut self, mut r: Event, deliver: &mut impl FnMut(Event)) {
        r.duplicate = self
            .first
            .iter()
            .any(|m| crate::decode::hybrid::delivery::same_hybrid_delivery(m, &r.m));
        if !r.duplicate {
            self.first.push(r.m.clone());
        }
        // Forward the admission bit immediately to the instrumented callback.
        deliver(r)
    }

    // A supplemental task has no immediate-channel sender. All ordinary
    // callbacks pass through while it runs, even if it finishes first.
    #[cfg(test)]
    pub(super) fn drain(
        &mut self,
        ordinary: Receiver<Event>,
        supplemental: Option<Running<'_>>,
        start: Instant,
        lag: f64,
        deliver: &mut impl FnMut(Event),
    ) -> Option<serde_json::Value> {
        self.drain_priority(ordinary, supplemental, start, lag, deliver, None)
    }

    // B10. Plus (including retries), both native JTDX streams, Field and
    // waveform search own priority leases. Tail/SIC and the graph may
    // still publish after release. Always drain queued ordinary rows first.
    pub(super) fn drain_priority(
        &mut self,
        ordinary: Receiver<Event>,
        supplemental: Option<Running<'_>>,
        start: Instant,
        lag: f64,
        deliver: &mut impl FnMut(Event),
        priority: Option<Receiver<()>>,
    ) -> Option<serde_json::Value> {
        let Some(job) = supplemental else {
            for mut row in ordinary {
                row.at = lag + crate::ms(start);
                self.accept(row, deliver);
            }
            return None;
        };
        let clock = stream::Clock::new(start, lag);
        Some(stream::drain(self, ordinary, job, clock, deliver, priority))
    }
}
