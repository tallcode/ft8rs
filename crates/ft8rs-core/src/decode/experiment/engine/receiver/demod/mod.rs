//! Single-symbol amplitude soft demodulation. Original exp helpers from
//! ft8rs 7271a73 decode/experiment/receiver.rs::{Band::spectra,metrics}.
//! No feedback, LLR clipping or prior information.
mod blend;
mod joint;
mod multi;
use super::super::{metrics, MetricStats};
pub(super) use blend::combine;
pub(super) use joint::phase_bits;
pub(super) use multi::block;

pub(super) struct SoftFrame(pub(super) [f64; 174]);

pub(super) fn amp_frame(spectrum: &super::super::Spectrum, stats: &MetricStats) -> SoftFrame {
    let llr = metrics(spectrum, stats, 1, "amp");
    assert!(llr.iter().all(|v| v.is_finite()));
    SoftFrame(llr.try_into().expect("174 FT8 channel values"))
}
