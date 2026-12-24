//! Internal FT8 Hybrid components. Only the stream facade owns delivery.
#![allow(dead_code)]
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) mod capture;
#[cfg(not(any(test, feature = "receiver-lab")))]
pub(crate) mod capture {
    // Constant-fold the probe guards, even on worker threads.
    pub(crate) const fn enabled() -> bool {
        false
    }
    pub(crate) const fn diagnostic(_: &str) -> bool {
        false
    }
}

#[path = "diagnostics/cpu.rs"]
pub(crate) mod cpu;
pub(crate) mod data;
pub(crate) mod flow;
pub(crate) mod foundation;
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) mod intervention;
pub(crate) mod learning;
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) mod lineage;
#[cfg(not(any(test, feature = "receiver-lab")))]
#[path = "lineage/disabled.rs"]
pub(crate) mod lineage;
pub(crate) mod live;
pub(crate) mod native;
#[path = "hybrid/mod.rs"]
pub(crate) mod new_hybrid;
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) mod peer_order;
pub(crate) mod plan;
pub(crate) mod reuse;
use crate::StreamDecodedMessage;
pub(crate) use new_hybrid::pool;
pub(crate) fn ms(t: std::time::Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.
}
pub(crate) fn digits(x: &[i32; 79]) -> String {
    x.iter().map(|n| char::from(b'0' + *n as u8)).collect()
}
pub(crate) struct Event {
    pub m: StreamDecodedMessage,
    pub at: f64,
    pub via: String,
    pub ci: Option<usize>,
    pub hi: Option<usize>,
    pub native_source: Option<crate::stream::session::StreamDecodeProvenance>,
    pub duplicate: bool,
}
pub(crate) use crate::decode::experiment::receiver::route_b::graph;
