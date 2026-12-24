// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/mod.rs
//! The sole history write port. Drop the sealed observations on any error.
//! Supplemental callbacks retain their own private working set.
use super::*;
pub(super) struct Pending {
    hits: Vec<Observation>,
    weak: Vec<Weak>,
    trials: Vec<StreamDecodedMessage>,
}
impl Pending {
    pub fn seal(job: &mut Slot<'_>) -> Self {
        Self {
            hits: job.hits.clone(),
            weak: job.weak.clone(),
            trials: std::mem::take(&mut job.trials),
        }
    }
    pub fn commit(self, store: &mut Memory, time: &SlotTimestamp) {
        store.record(time, &self.hits, &self.weak);
        store.save_trials(self.trials);
    }
}
