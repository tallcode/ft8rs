//! Borrow the exact owner-local lib_jtdx/ft8apset.rs mask table. The
//! untouched controller selects iaptype after its own pruning decisions.
use super::native::ft8apset::{ApMaskPlan, Ft8ApSet as Masks};
use crate::native::{current, Stage};

pub(super) struct Ft8ApSet<'a>(pub(super) &'a Masks);
impl Ft8ApSet<'_> {
    pub(super) fn get(&self, iaptype: i32) -> Option<ApMaskPlan> {
        let plan = current().run(Stage::Ap, || self.0.get(iaptype));
        #[cfg(any(test, feature = "receiver-lab"))]
        super::attempt::selected(&plan);
        plan
    }
}
