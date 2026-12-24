// Per-worker wall clock, portable across supported targets.
pub(crate) struct Cpu(std::time::Instant);
impl Cpu {
    pub(crate) fn start() -> Self {
        Self(std::time::Instant::now())
    }
    pub(crate) fn ms(&self) -> f64 {
        self.0.elapsed().as_secs_f64() * 1000.
    }
}
