//! Example drop-in implementation for real replay. Verify the bound kernel
//! and ABI, invoke it on the same immutable soft values, never invent a word.
use super::*;
pub(super) fn run(port: &Port, r: Route, d: Decoder, v: &Soft) -> Option<Vec<u8>> {
    assert!(port.plan.chain(r).iter().any(|id| id == d));
    assert!(v.values.iter().all(|x| x.is_finite()));
    let word = port.blind(r, d, v);
    assert!(word
        .as_ref()
        .is_none_or(|w| w.len() == 174 && w.iter().all(|&b| b <= 1)));
    port.checked.set(port.checked.get() + 1);
    word
}
