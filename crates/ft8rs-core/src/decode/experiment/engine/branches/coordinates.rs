//! Immutable observations have no publication port, seed sender, or session.
//! One non-blocking, single-slot mailbox per downstream subscriber. NN receives
//! the owned batch. Observers receive only coordinates, never audio or labels.
use super::CandidateHint;
use serde_json::{json, Value};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};

type Batch = Vec<CandidateHint>;
#[derive(Default)]
pub(crate) struct Coordinates {
    outputs: Vec<SyncSender<Batch>>,
}
impl Coordinates {
    pub(super) fn subscribe(&mut self) -> Receiver<Batch> {
        let (tx, rx) = sync_channel(1);
        self.outputs.push(tx);
        rx
    }
    pub(super) fn bind(mut self, publisher: Option<SyncSender<Batch>>) -> Option<Self> {
        if let Some(tx) = publisher {
            self.outputs.push(tx);
        }
        (!self.outputs.is_empty()).then_some(self)
    }
    pub(crate) fn try_send(self, rows: Batch) -> Result<(), TrySendError<Batch>> {
        let (last, others) = self.outputs.split_last().expect("bound coordinates");
        let mut ok = false;
        for tx in others {
            ok |= tx.try_send(rows.clone()).is_ok();
        }
        let result = last.try_send(rows);
        if ok {
            Ok(())
        } else {
            result
        }
    }
}
pub(super) fn observe(rx: Receiver<Batch>) -> Value {
    match rx.try_recv() {
        Ok(rows) => {
            let invalid = rows
                .iter()
                .filter(|r| !r.frequency.is_finite() || !r.dt.is_finite())
                .count();
            json!({"received":rows.len(),"invalid":invalid,"status":if invalid==0 {"ok"}else{"invalid"}})
        }
        Err(_) => json!({"received":0,"status":"no batch"}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b11_observers_cannot_suppress_output_or_wait_for_other_consumers() {
        let mut fan = Coordinates::default();
        let dead = fan.subscribe();
        drop(dead);
        let live = fan.subscribe();
        let audit = fan.subscribe();
        let (tx, rx) = sync_channel(1);
        let rows = vec![CandidateHint {
            frequency: 800.,
            dt: 0.12,
        }];
        fan.bind(Some(tx)).unwrap().try_send(rows).unwrap();
        assert_eq!(rx.try_recv().unwrap()[0].frequency, 800.);
        assert_eq!(observe(live)["received"], 1);
        assert_eq!(observe(audit)["invalid"], 0);
        assert!(Coordinates::default().bind(None).is_none());
    }
}
