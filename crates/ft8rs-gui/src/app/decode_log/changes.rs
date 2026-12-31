//! Stable row identity and incremental updates shared by the ordinary and DX logs.
use std::sync::atomic::{AtomicU64, Ordering};

/// An opaque identity for one displayed message across folds, insertions and
/// refilters. Both logs share the sequence, including after a clock reset.
pub(in crate::app) fn next_view_id() -> u64 {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
pub(in crate::app) struct Changes {
    // Index in the model. The WebView only sees rows left by display filters.
    from: Option<usize>,
    dropped: usize,
}

impl Changes {
    pub(in crate::app) fn pending(&self) -> bool {
        self.from.is_some()
    }

    pub(in crate::app) fn fresh() -> Self {
        Self {
            from: Some(0),
            dropped: 0,
        }
    }
    pub(in crate::app) fn reset(&mut self) {
        *self = Self::fresh();
    }
    pub(in crate::app) fn changed(&mut self, index: usize) {
        self.from = Some(self.from.map_or(index, |from| from.min(index)));
    }
    pub(in crate::app) fn evict(&mut self, count: usize, visible: usize) {
        self.from = self.from.map(|from| from.saturating_sub(count));
        self.dropped += visible;
    }
    pub(in crate::app) fn take(&mut self, reset: bool) -> Option<(usize, usize)> {
        let pending = std::mem::take(self);
        if reset {
            Some((0, 0))
        } else {
            pending.from.map(|index| (index, pending.dropped))
        }
    }
}
