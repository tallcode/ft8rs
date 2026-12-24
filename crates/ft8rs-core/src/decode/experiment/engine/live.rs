//! Live-only storage policy. Archive, restart and isolated runners keep the
//! B27 content-addressed store. Dispatch and implementation selection precede
//! this policy, including scoped overrides.
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
static DIRECT: AtomicUsize = AtomicUsize::new(0);
pub(crate) const MIXED: bool = false;
pub(crate) fn skip_osd() -> bool {
    false
}
pub(crate) fn stage() -> u8 {
    level()
}
pub(crate) fn level() -> u8 {
    if crate::capture::enabled() {
        0
    } else {
        4
    }
}
pub(crate) fn take_count() -> usize {
    DIRECT.swap(0, Relaxed)
}
fn select(port: &str, level: u8) -> bool {
    if level == 0 {
        return false;
    }
    match port {
        "search.plus" => level >= 4,
        "down.plus"
        | "align.plus.time"
        | "align.plus.frequency"
        | "align.plus.refine"
        | "soft.plus" => level >= 2,
        "rten.v5.direct"
        | "rten.v5.tiled"
        | "spectrum.reference.stft"
        | "spectrum.gate.stft"
        | "search.reference"
        | "search.gate"
        | "search.jtdx"
        | "search.graph"
        | "down.gate"
        | "down.graph"
        | "down.jtdx"
        | "soft.reference"
        | "soft.jtdx"
        | "soft.graph"
        | "soft.graph.maxlog"
        | "soft.gate" => true,
        _ => port.starts_with("align.") && !port.starts_with("align.plus."),
    }
}
pub(crate) fn direct(port: &str) -> bool {
    let skip = select(port, level()) || (port == "down.reference" && stage() >= 1);
    #[cfg(any(test, feature = "receiver-lab"))]
    if skip {
        DIRECT.fetch_add(1, Relaxed);
    }
    skip
}
#[test]
fn b30_live_storage_policy() {
    for p in ["down.plus", "soft.gate", "align.jtdx", "rten.v5.direct"] {
        assert!(!select(p, 0));
        assert!(select(p, 3));
    }
    for p in [
        "fec.bp",
        "fec.osd",
        "accept.flow",
        "spectrum.plus",
        "audio.agc",
        "down.reference",
        "fixture.scale",
    ] {
        assert!(!select(p, 3));
    }
    assert!(!select("soft.plus", 1));
}

// Per-worker, bounded typed result reuse. A key must include the immutable
// signal ID, all scalar input bits and algorithm mode. Generations isolate
// slots even if a worker outlives a receiver.
static GENERATION: AtomicUsize = AtomicUsize::new(0);
static HITS: AtomicUsize = AtomicUsize::new(0);
pub(crate) fn begin() {
    GENERATION.fetch_add(1, Relaxed);
}
pub(crate) fn hits() -> usize {
    HITS.swap(0, Relaxed)
}
#[derive(Default)]
pub(crate) struct Memo<K, V> {
    generation: usize,
    values: std::collections::HashMap<K, V>,
}
impl<K: Eq + std::hash::Hash, V: Clone> Memo<K, V> {
    pub(crate) fn get(&mut self, k: K, limit: usize, f: impl FnOnce() -> V) -> V {
        let generation = GENERATION.load(Relaxed);
        if self.generation != generation {
            self.values.clear();
            self.generation = generation;
        }
        if let Some(v) = self.values.get(&k) {
            #[cfg(any(test, feature = "receiver-lab"))]
            HITS.fetch_add(1, Relaxed);
            return v.clone();
        }
        if self.values.len() >= limit {
            self.values.clear();
        }
        let out = f();
        self.values.insert(k, out.clone());
        out
    }
}

// One immutable RustFFT plan per call site, precision, size and direction.
// Execution buffers remain local to the caller. The size must be constant.
macro_rules! fixed_fft {
    ($ty:ty,$dir:ident,$len:expr) => {{
        fn build() -> std::sync::Arc<dyn rustfft::Fft<$ty>> {
            rustfft::FftPlanner::<$ty>::new().$dir($len)
        }
        static PLAN: std::sync::OnceLock<std::sync::Arc<dyn rustfft::Fft<$ty>>> =
            std::sync::OnceLock::new();
        if crate::live::level() >= 3 {
            PLAN.get_or_init(build).clone()
        } else {
            build()
        }
    }};
}
pub(crate) use fixed_fft;

// Large, repeated transform outputs stay typed. Only the exact immutable input
// key uses Wire. Isolate each port and provider, never hold the map lock over
// computation, waiting, cloning, or freeing a retired generation.
use std::{
    any::Any,
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, OnceLock},
};
type SharedCell = Arc<OnceLock<Box<dyn Any + Send + Sync>>>;
type Bucket = HashMap<[u8; 32], SharedCell>;
type Tables = HashMap<(&'static str, &'static str), Bucket>;
static TABLES: LazyLock<Mutex<Tables>> = LazyLock::new(Default::default);
static SHARED: AtomicUsize = AtomicUsize::new(0);
static REQUESTS: AtomicUsize = AtomicUsize::new(0);
pub(crate) fn drain() -> (usize, usize) {
    let retired = std::mem::take(&mut *TABLES.lock().unwrap());
    drop(retired);
    (REQUESTS.swap(0, Relaxed), SHARED.swap(0, Relaxed))
}
// B31 P4 typed sharing. Exclusive consumers always get an owned copy.
pub(crate) fn shared<O: Clone + Send + Sync + 'static>(
    port: &'static str,
    provider: &'static str,
    input: &[u8],
    limit: usize,
    run: impl FnOnce() -> O,
) -> O {
    (*shared_arc(port, provider, input, limit, run)).clone()
}
pub(crate) fn shared_arc<O: Clone + Send + Sync + 'static>(
    port: &'static str,
    provider: &'static str,
    input: &[u8],
    limit: usize,
    run: impl FnOnce() -> O,
) -> Arc<O> {
    let limit = if stage() >= 1 {
        match port {
            "spectrum.plus" => 2,
            "spectrum.graph" => 2,
            "spectrum.reference.fft" | "spectrum.gate.fft" => 1,
            "audio.plus" => 2,
            _ => limit,
        }
    } else {
        limit
    };
    let key = crate::reuse::key(provider, &[port.as_bytes(), input]);
    #[cfg(any(test, feature = "receiver-lab"))]
    REQUESTS.fetch_add(1, Relaxed);
    let (retired, cell) = {
        let mut tables = TABLES.lock().unwrap();
        let bucket = tables.entry((port, provider)).or_default();
        let old = if bucket.len() >= limit && !bucket.contains_key(&key) {
            Some(std::mem::take(bucket))
        } else {
            None
        };
        (old, Arc::clone(bucket.entry(key).or_default()))
    };
    drop(retired);
    let mut executed = false;
    let result = cell.get_or_init(|| {
        executed = true;
        Box::new(Arc::new(run()))
    });
    if !executed {
        #[cfg(any(test, feature = "receiver-lab"))]
        SHARED.fetch_add(1, Relaxed);
    }
    result
        .downcast_ref::<Arc<O>>()
        .expect("provider output type changed")
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b32_spectrum_eviction_keeps_active_borrow_and_independent_mutation() {
        let p = "b32.fixture.arc";
        let fetch = |k: u8| shared_arc(p, "fft", &[k], 1, || vec![k]);
        let original = fetch(1);
        assert!(Arc::ptr_eq(&original, &fetch(1)));
        let mut other = fetch(2);
        Arc::make_mut(&mut other)[0] = 99;
        assert_eq!(original[0], 1);
        assert_eq!(fetch(2)[0], 2);
    }
    #[test]
    fn b30_entry_key_and_bounded_generation() {
        let mut m = Memo::<u64, Vec<u8>>::default();
        let mut original = m.get(0, 1, || vec![1]);
        original[0] = 2;
        assert_eq!(m.get(0, 1, || panic!("hit expected")), [1]);
        assert_eq!(m.get((-0f64).to_bits(), 1, || vec![3]), [3]);
        assert_eq!(m.values.len(), 1);
        // Simulate a stale thread without changing another test's slot.
        m.generation = GENERATION.load(Relaxed).wrapping_sub(1);
        assert_eq!(m.get((-0f64).to_bits(), 1, || vec![4]), [4]);
    }
    #[test]
    fn b30_transform_isolation_eviction_and_mutable_copy() {
        let p = "b30.fixture.spectrum";
        let fetch = |provider, k: u8, v: u8| shared(p, provider, &[k], 1, || vec![v]);
        let mut a = fetch("a", 0, 1);
        a[0] = 9;
        assert_eq!(fetch("a", 0, 2), [1]);
        assert_eq!(fetch("b", 0, 2), [2]);
        assert_eq!(fetch("a", 1, 3), [3]);
        assert_eq!(fetch("a", 0, 4), [4]);
        assert_eq!(shared("b30.fixture.other", "a", &[0], 1, || vec![5u8]), [5]);
    }
    #[test]
    fn b30_transform_concurrent_one_compute() {
        let calls = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    assert_eq!(
                        shared("b30.fixture.concurrent", "v1", &[0], 1, || {
                            calls.fetch_add(1, Relaxed);
                            vec![1u8]
                        }),
                        [1]
                    );
                });
            }
        });
        assert_eq!(calls.load(Relaxed), 1);
    }
}

// A planner reused to build a whole transform chain (B27) and a persistent
// plan per operation (B30) must choose numerically identical kernels.
#[test]
fn b30_fft_planner_order_keeps_every_output_bit() {
    macro_rules! check {
        ($t:ty,$first:expr) => {{
            let mut old = rustfft::FftPlanner::<$t>::new();
            let symbol_first = $first.then(|| old.plan_fft_forward(64));
            let fwd = old.plan_fft_forward(3200);
            let inv = old.plan_fft_inverse(3200);
            let symbol = symbol_first.unwrap_or_else(|| old.plan_fft_forward(64));
            for (a, b) in [
                (fwd, fixed_fft!($t, plan_fft_forward, 3200)),
                (inv, fixed_fft!($t, plan_fft_inverse, 3200)),
                (symbol, fixed_fft!($t, plan_fft_forward, 64)),
            ] {
                for shift in [0.05, 0.25] {
                    let mut x: Vec<_> = (0..a.len())
                        .map(|k| {
                            rustfft::num_complex::Complex::new(
                                (k as $t * shift).sin(),
                                (k as $t * shift).cos(),
                            )
                        })
                        .collect();
                    let mut y = x.clone();
                    a.process(&mut x);
                    b.process(&mut y);
                    for (p, q) in x.iter().zip(y) {
                        assert_eq!(p.re.to_bits(), q.re.to_bits());
                        assert_eq!(p.im.to_bits(), q.im.to_bits());
                    }
                }
            }
        }};
    }
    check!(f32, true);
    check!(f64, false);
}
