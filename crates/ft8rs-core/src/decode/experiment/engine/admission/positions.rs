//! B13. Per-consumer search mask. From B12 migration/search.rs::near_hit.
//! Its search tolerance is not a key for DSP reuse. The v5 and native
//! workers can never mark a graph position occupied by publishing a row.
use super::super::super::{
    demod::Fix,
    fec::{Check, Outcome},
};
use std::time::Instant;

pub(in super::super::super) struct Positions {
    verified: Vec<Fix>,
    deferred: Vec<([u8; 174], Fix)>,
}

impl Positions {
    pub(in super::super::super) fn begin(check: &mut Check<'_>) -> Self {
        Self {
            verified: check.passed.iter().map(|r| r.1).collect(),
            deferred: std::mem::take(&mut check.pending_fits),
        }
    }
    pub(in super::super::super) fn confirm(&mut self, x: Fix) {
        self.verified.push(x)
    }

    /// A deferred position cannot extend the mask without a fresh admission
    /// at its own center. No second message is sent by this query.
    pub(in super::super::super) fn occupied(
        &mut self,
        x: Fix,
        check: &mut Check<'_>,
    ) -> Option<bool> {
        let near = |p: &Fix| (p.f - x.f).abs() < 2. && (p.dt - x.dt).abs() < 0.080;
        if self.verified.iter().any(near) {
            return Some(true);
        }
        while let Some(i) = self.deferred.iter().position(|(_, p)| near(p)) {
            if Instant::now() >= check.deadline {
                return None;
            }
            let (word, pos) = self.deferred.remove(i);
            check.verified_on_demand += 1;
            if check.verify_word(&word, pos).status == Outcome::Accepted {
                self.confirm(pos);
                return Some(true);
            }
        }
        Some(false)
    }
}
