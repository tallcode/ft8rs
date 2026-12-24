//! Zero-sized origin for live NN ports. No clock sampling, log or allocation.
#[derive(Clone, Copy)]
pub(crate) struct Site;
impl Site {
    pub(crate) const fn gate(_: &'static str, _: &'static str, _: Option<usize>, _: usize) -> Self {
        Self
    }
    pub(crate) const fn reference(_: &'static str, _: &'static str, _: usize, _: usize) -> Self {
        Self
    }
    pub(crate) const fn direct(self, _: bool, _: usize) -> Self {
        self
    }
}
pub(crate) struct Stamp;
pub(crate) fn stamp(_: bool, _: Site) -> Stamp {
    Stamp
}
pub(crate) struct Trace {
    pub(crate) clock: crate::decode::experiment::neural::Clock,
}
