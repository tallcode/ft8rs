//! B2.2 local soft combining. exp receiver.rs::metrics and ::tone_variance
//! at ft8rs 7271a73 supply the robust and amplitude metrics. Do not
//! sum independent evidence: the inputs all describe this single frame.
use super::{
    super::super::{metrics, MetricStats, Spectrum},
    SoftFrame,
};
pub(in super::super) fn combine(s: &Spectrum, stats: &MetricStats) -> [SoftFrame; 2] {
    let robust = metrics(s, stats, 3, "robust");
    let a = super::amp_frame(s, stats);
    let b = super::block(s, 2);
    let c = super::block(s, 3);
    let rms = (robust.iter().map(|x| x * x).sum::<f64>() / 174.)
        .sqrt()
        .max(1e-12);
    let blend = std::array::from_fn(|i| {
        let v = (a.0[i] + b.0[i] + c.0[i] + robust[i] * (2.83 / rms)) * 0.25;
        v.clamp(-8., 8.)
    });
    [SoftFrame(robust.try_into().unwrap()), SoftFrame(blend)]
}
