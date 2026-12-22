//! Assign each 3×3 neighbourhood one ID before any band or NN filtering.
//! Ordering is stable, so the last successful group suffices across batches.
#[derive(Default)]
pub(super) struct Winners(Option<usize>);
pub(super) const WIDTH: usize = 9;
impl Winners {
    pub fn accept(&mut self, original: usize) -> bool {
        let group = original / WIDTH;
        if self.0 == Some(group) {
            return false;
        }
        debug_assert!(self.0.is_none_or(|prior| group > prior));
        self.0 = Some(group);
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn holes_and_batch_boundaries() {
        let mut w = Winners::default();
        // A rejected/duplicate center must not close the peak.
        assert!(w.accept(4));
        assert!(!w.accept(8));
        assert!(w.accept(15));
        assert!(!w.accept(16));
        assert!(!w.accept(17));
        assert!(w.accept(18));
        assert!(w.accept(41));
        assert!(!w.accept(44));
    }
    #[test]
    fn distinct_peaks_at_same_coordinates_are_independent() {
        let mut w = Winners::default();
        assert!(w.accept(0));
        assert!(w.accept(WIDTH));
    }
}
