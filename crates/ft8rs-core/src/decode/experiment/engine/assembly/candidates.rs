//! Active candidate providers. A synchronizer can be used independently of
//! the full receiver of the same name. A missing full receiver never removes
//! its signal-processing kernels from the candidate plan.
use super::Plan;
use crate::plan::{List, Sync};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Candidates {
    primary: Option<List<Sync, 5>>,
    residual: Option<List<Sync, 3>>,
    agc_target: bool,
}

impl Plan {
    pub(crate) fn candidates(&self) -> Candidates {
        let primary = (self.branches.graph || self.runtime.pool).then_some(self.sync);
        let residual = self.branches.residual.then_some(self.residual_sync);
        let lead = self.schedule.lead;
        let agc_target = self.branches.graph
            && primary.is_some_and(|sources| {
                sources
                    .iter()
                    .map(|s| match s {
                        Sync::B => lead.b,
                        Sync::Plus => lead.plus,
                        Sync::Jtdx => lead.jtdx,
                        Sync::Agc => lead.agc,
                        Sync::Exp => lead.exp,
                    })
                    .chain(self.schedule.retry.iter())
                    .any(|r| r.3)
            });
        Candidates {
            primary,
            residual,
            agc_target,
        }
    }
}

impl Candidates {
    pub(crate) fn primary(self) -> impl Iterator<Item = &'static str> {
        self.primary.into_iter().flat_map(List::iter).map(Sync::id)
    }

    pub(crate) fn residual(self) -> impl Iterator<Item = &'static str> {
        self.residual.into_iter().flat_map(List::iter).map(Sync::id)
    }

    pub(crate) fn agc_target(self) -> bool {
        self.agc_target
    }
}
