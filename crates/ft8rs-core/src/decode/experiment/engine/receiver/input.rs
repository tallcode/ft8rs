//! One N50 view per slot. Read-only FFT via ft8rs 7271a73
//! decode/experiment/receiver.rs::slot_fft. No transformed or previous view.
use super::C;
pub(super) use SpectrumView as AudioView;
/// 180000 real samples, unshifted complex f64 FFT, 1/15 Hz bins.
pub(crate) struct SpectrumView {
    pub(crate) spectrum: Vec<C>,
    pub(crate) observed: usize,
}
impl SpectrumView {
    pub(super) fn original(samples: &[f32]) -> Self {
        assert_eq!(samples.len(), 180000);
        assert!(samples.iter().all(|x| x.is_finite()));
        let audio: Vec<_> = samples.iter().copied().map(f64::from).collect();
        Self {
            spectrum: super::transform(&audio),
            observed: samples.len(),
        }
    }
}
