//! Source mapping: ft8rs 7271a73 lib_wsjtx_plus/ft8/ft8b.rs,
//! WSJT-X d89fe30c lib/ft8/ft8b.f90. Access private functions by a
//! child module in the isolated build only. Adapt only the five unassisted
//! LLR rescalings in try_decode_passes. No AP, book, native admission or SIC.
use super::{compute_nsync, DecodeWorkspace};
pub(in crate::decode::lib_wsjtx_plus::ft8_decode) fn soft(
    ws: &mut DecodeWorkspace,
    start: isize,
    check: bool,
) -> (usize, Option<[[f64; 174]; 5]>) {
    let Some(n) = super::b24::metrics(start, 3, 1, ws) else {
        return (compute_nsync(&ws.s8), None);
    };
    let bits = [&ws.bmeta, &ws.bmetb, &ws.bmetc, &ws.bmetd, &ws.bmete]
        .map(|a| std::array::from_fn(|i| (2.83f32 * a[i] as f32) as f64));
    if check {
        assert!(n > 6 && bits.iter().flatten().all(|x| x.is_finite()));
        assert_eq!(n, compute_nsync(&ws.s8));
    }
    (n, Some(bits))
}
