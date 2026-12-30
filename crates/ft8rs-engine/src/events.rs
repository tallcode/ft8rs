//! GUI mailbox without consumption backpressure: bounded decode rows, latest telemetry, reliable controls.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::protocol::{CapturedSlot, EngineEvent, MonitorObserver};

const DECODE_CAP: usize = 1024;

#[derive(Default)]
struct Queue {
    events: VecDeque<EngineEvent>,
    decodes: usize,
    dx_updates: usize,
    dropped: u64,
}

impl Queue {
    // An early row, its refinement and its final replacement must all reach
    // the front-end. Give DX its own capacity, independent of the raw log.
    fn counter(&mut self, event: &EngineEvent) -> Option<&mut usize> {
        match event {
            EngineEvent::Decode(_) => Some(&mut self.decodes),
            EngineEvent::DxUpdate { update, .. } if update.signal.is_some() => {
                Some(&mut self.dx_updates)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct GuiEvents {
    queue: Arc<Mutex<Queue>>,
    observer: Option<Arc<dyn MonitorObserver>>,
}

impl GuiEvents {
    pub(crate) fn new(observer: Option<Arc<dyn MonitorObserver>>) -> Self {
        Self {
            observer,
            ..Self::default()
        }
    }

    pub(crate) fn observe_slot(&self, slot: CapturedSlot<'_>) {
        if let Some(observer) = &self.observer {
            observer.slot(slot);
        }
    }

    pub(crate) fn send(&self, event: EngineEvent) {
        if let Some(observer) = &self.observer {
            observer.event(&event);
        }
        let mut queue = self.queue.lock().unwrap();
        if let Some(count) = queue.counter(&event) {
            if *count == DECODE_CAP {
                queue.dropped = queue.dropped.saturating_add(1);
                return;
            }
            *count += 1;
        } else if !matches!(
            event,
            EngineEvent::Error(_)
                | EngineEvent::DxUpdate { .. }
                | EngineEvent::CaptureSelectionRejected { .. }
                | EngineEvent::ClockDiscontinuity { .. }
        ) {
            // Snapshots replace their old value and move to the tail, preserving
            // their order relative to controls. Errors and rollbacks are retained.
            let kind = std::mem::discriminant(&event);
            queue
                .events
                .retain(|old| std::mem::discriminant(old) != kind);
        }
        queue.events.push_back(event);
    }

    pub(crate) fn try_recv(&self) -> Option<EngineEvent> {
        let mut queue = self.queue.lock().unwrap();
        if let Some(event) = queue.events.pop_front() {
            if let Some(count) = queue.counter(&event) {
                *count -= 1;
            }
            return Some(event);
        }
        let dropped = std::mem::take(&mut queue.dropped);
        (dropped != 0).then_some(EngineEvent::DecodeRowsDropped(dropped))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::protocol::{DecodeRecord, DecodeStage, EngineStatus};
    use crate::soundcard::InputChannel;
    use ft8rs::stream::session::StreamDecodeProvenance;
    use ft8rs::{SlotTimestamp, StreamDecodedMessage};

    #[derive(Default)]
    struct ObservedDecodes(AtomicUsize);

    impl MonitorObserver for ObservedDecodes {
        fn slot(&self, _: CapturedSlot<'_>) {}

        fn event(&self, event: &EngineEvent) {
            if matches!(event, EngineEvent::Decode(_)) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    #[test]
    fn stalled_gui_retains_controls_and_latest_status_and_counts_lost_rows() {
        let observed = Arc::new(ObservedDecodes::default());
        let mailbox = GuiEvents::new(Some(observed.clone()));
        let record = DecodeRecord {
            mode: ft8rs::DecodeMode::Ft8,
            timestamp: SlotTimestamp::parse("120000").unwrap(),
            row: StreamDecodedMessage {
                freq: 1000.0,
                dt: 0.0,
                snr: -10.0,
                sync: 1.0,
                msg: "CQ K1ABC FN42".into(),
                itone: [0; 79],
            },
            provenance: StreamDecodeProvenance::Unknown,
            stage: DecodeStage::Final,
        };
        mailbox.send(EngineEvent::Status {
            id: 1,
            status: EngineStatus::Monitoring,
        });
        for _ in 0..DECODE_CAP + 7 {
            mailbox.send(EngineEvent::Decode(record.clone()));
            mailbox.send(EngineEvent::InputLevel(0.5));
        }
        mailbox.send(EngineEvent::Error("capture stopped".into()));
        mailbox.send(EngineEvent::CaptureSelectionRejected {
            id: 1,
            requested_device: Some("new".into()),
            requested_channel: InputChannel::Mono,
            active_device: None,
            active_channel: InputChannel::Left,
        });
        mailbox.send(EngineEvent::Status {
            id: 1,
            status: EngineStatus::Idle,
        });
        let events: Vec<_> = std::iter::from_fn(|| mailbox.try_recv()).collect();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, EngineEvent::Decode(_)))
                .count(),
            DECODE_CAP
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, EngineEvent::InputLevel(_)))
                .count(),
            1
        );
        assert!(events.iter().any(|e| matches!(e, EngineEvent::Error(_))));
        assert!(events
            .iter()
            .any(|e| matches!(e, EngineEvent::CaptureSelectionRejected { .. })));
        assert!(events.iter().any(|e| matches!(
            e,
            EngineEvent::Status {
                id: 1,
                status: EngineStatus::Idle
            }
        )));
        assert!(!events.iter().any(|e| matches!(
            e,
            EngineEvent::Status {
                id: 1,
                status: EngineStatus::Monitoring
            }
        )));
        assert!(matches!(
            events.last(),
            Some(EngineEvent::DecodeRowsDropped(7))
        ));
        assert_eq!(observed.0.load(Ordering::Relaxed), DECODE_CAP + 7);
        mailbox.send(EngineEvent::Decode(record));
        assert!(matches!(mailbox.try_recv(), Some(EngineEvent::Decode(_))));
        assert!(mailbox.try_recv().is_none());
    }
}
