//! B2.3. Unmodified helpers from ft8rs 7271a73
//! experiment/field/phase.rs::{refine_peak,channel,transition,demap}.
//! Re-align the three pilot groups and track per-symbol carrier phase.
//! Every prior is zero. No field session, history, hint or code feedback.
use super::{super::super::field, SoftFrame};
pub(in super::super) fn phase_bits(
    s: &super::super::super::Spectrum,
) -> [(SoftFrame, &'static str); 3] {
    let ordinary = field::channel(s, false);
    let robust = field::channel(s, true);
    let map = |ch: &field::Channel, width: f64| {
        let (values, _) = field::demap(ch, &field::transition(width), &[0.; 174]);
        SoftFrame(values.try_into().unwrap())
    };
    [
        (map(&ordinary, 0.40), "phase40"),
        (map(&ordinary, 0.16), "phase16"),
        (map(&robust, 0.90), "phase90"),
    ]
}
