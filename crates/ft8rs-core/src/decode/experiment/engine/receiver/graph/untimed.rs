//! The same computation, with no per-kernel timers in the product build.
pub(super) enum Kind {
    Sync,
    Align,
    Down,
    Soft,
    Fec,
    Gate,
    Native,
    Other,
}
pub(super) use Kind::*;
pub(super) struct Guard;
pub(super) fn enter(_: Kind) -> Guard {
    Guard
}
pub(super) fn hit(_: Kind) {}
pub(super) fn measure<T>(_: Kind, run: impl FnOnce() -> T) -> T {
    run()
}
pub(super) fn phase(_: &'static str) {}
pub(super) fn reset() {}
