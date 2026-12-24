//! B24. Typed programs use the same bounded slot, candidate directory and
//! delivery system as B23. No approval, history or audio crosses an owner
//! boundary through this module. Native kernels still own their numerical ABI.
pub(crate) mod fec;
#[cfg(any(test, feature = "receiver-lab"))]
mod prior;
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use prior::replay_bare;
pub(crate) use scheduler::{Outcome, Scan};
mod recipe;
#[cfg(any(test, feature = "receiver-lab"))]
mod reference;
mod scheduler;
pub(crate) use recipe::{Lane, Programs, Stage};
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use reference::restore;
pub(crate) use scheduler::{current, Slot};

#[cfg(test)]
mod tests;
pub(crate) struct Jtdx;

impl Lane {
    /// A terminal observation is independent of a cache entry. Every consumer
    /// records its own stop or continuation even on a numerically reused call.
    pub(crate) fn decision(self, stage: Stage, trial_id: Option<usize>, reason: &'static str) {
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&stage, &trial_id, &reason);
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            let (pass, band, rank) = self.position();
            #[cfg(any(test, feature = "receiver-lab"))]
            crate::capture::record(
                "native_decision",
                serde_json::json!({
                    "lane":self.label(),"phase":self.phase(),"pass":pass,"band":band,"rank":rank,
                    "stage":stage,"trial_id":trial_id,"reason":reason
                }),
            );
        }
    }
}
