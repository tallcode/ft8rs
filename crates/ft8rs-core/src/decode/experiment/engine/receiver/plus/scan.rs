//! Source mapping: unchanged ft8rs 7271a73 lib_wsjtx_plus/ft8/sync8.rs
//! sync8_with_peaks, WSJT-X d89fe30c lib/ft8/sync8.f90. Preserve source
//! order. Default depth 3, first-pass settings of the 13-batch WP control.
use super::View;
impl View {
    pub(crate) fn scan(&self) -> Vec<(f64, f64, f64)> {
        let gate = super::super::default_outer_sync_min(3);
        let (raw, _) = super::super::b24::detect(&self.pcm, 200., 3000., gate, 0., 1000, None);
        raw.into_iter().map(|x| (x.freq, x.dt, x.sync)).collect()
    }
}
