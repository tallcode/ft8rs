//! B25. One slot per lab process. Only total, immutable, deterministic functions
//! may enter this table. It has no access to deliveries or decoder histories.
//! Include a complete implementation/domain tag and exact ordered input bytes.
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, RwLock},
};

type Key = [u8; 32];
type Bytes = Vec<u8>;
type Cell = OnceLock<Result<Bytes, String>>;
#[derive(Default, serde::Serialize)]
struct Count {
    requests: usize,
    executed: usize,
    shared: usize,
    restored: usize,
    errors: usize,
    bypass: usize,
}
struct Index {
    live: HashMap<Key, Arc<Cell>>,
    #[cfg(any(test, feature = "receiver-lab"))]
    parent: HashMap<Key, Bytes>,
    #[cfg(any(test, feature = "receiver-lab"))]
    counters: BTreeMap<&'static str, Count>,
    bytes: usize,
}
struct Store(Mutex<Index>);
static ACTIVE: RwLock<Option<Arc<Store>>> = RwLock::new(None);
const MAGIC: &[u8] = b"FT8B25R1";
const MAX_BYTES: usize = 3 * 1024 * 1024 * 1024;
const MAX_ITEMS: usize = 250_000;

pub(crate) fn identity(stage: &str, inputs: &[&[u8]]) -> String {
    key(stage, inputs)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}
pub(crate) fn key(stage: &str, inputs: &[&[u8]]) -> Key {
    let mut h = Sha256::new();
    h.update(MAGIC);
    for a in std::iter::once(stage.as_bytes()).chain(inputs.iter().copied()) {
        h.update((a.len() as u64).to_le_bytes());
        h.update(a);
    }
    h.finalize().into()
}

impl Store {
    fn new(parent: HashMap<Key, Bytes>) -> Self {
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&parent,);
        Self(Mutex::new(Index {
            live: HashMap::new(),
            bytes: 0,
            #[cfg(any(test, feature = "receiver-lab"))]
            counters: BTreeMap::new(),
            #[cfg(any(test, feature = "receiver-lab"))]
            parent,
        }))
    }
    fn get(
        &self,
        stage: &'static str,
        k: Key,
        run: impl FnOnce() -> Result<Bytes, String>,
    ) -> Result<(Bytes, bool), String> {
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&stage,);
        let cell = {
            let mut idx = self.0.lock().unwrap();
            #[cfg(any(test, feature = "receiver-lab"))]
            {
                idx.counters.entry(stage).or_default().requests += 1;
                if let Some(v) = idx.parent.get(&k).cloned() {
                    idx.counters.get_mut(stage).unwrap().restored += 1;
                    return Ok((v, true));
                }
            }
            if !idx.live.contains_key(&k) && (idx.live.len() >= MAX_ITEMS || idx.bytes >= MAX_BYTES)
            {
                #[cfg(any(test, feature = "receiver-lab"))]
                {
                    idx.counters.get_mut(stage).unwrap().bypass += 1;
                }
                drop(idx);
                return run().map(|b| (b, false));
            }
            Arc::clone(idx.live.entry(k).or_default())
        };
        let mut executed = false;
        // Never hold the index mutex over a kernel. Only leaf calls, no recursive
        // dependencies or waiting on another receiver's control thread.
        let result = cell.get_or_init(|| {
            executed = true;
            run()
        });
        let mut idx = self.0.lock().unwrap();
        #[cfg(any(test, feature = "receiver-lab"))]
        {
            if executed {
                idx.counters.get_mut(stage).unwrap().executed += 1
            } else {
                idx.counters.get_mut(stage).unwrap().shared += 1
            }
        }
        match result {
            Ok(bytes) => {
                if executed {
                    idx.bytes += bytes.len() + 36;
                }
                Ok((bytes.clone(), !executed))
            }
            Err(e) => {
                #[cfg(any(test, feature = "receiver-lab"))]
                {
                    idx.counters.get_mut(stage).unwrap().errors += 1;
                }
                if idx.live.get(&k).is_some_and(|s| Arc::ptr_eq(s, &cell)) {
                    idx.live.remove(&k);
                }
                Err(e.clone())
            }
        }
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    fn dump(&self) -> (Value, Bytes) {
        let idx = self.0.lock().unwrap();
        let mut out = Vec::with_capacity(MAGIC.len() + idx.bytes);
        out.extend_from_slice(MAGIC);
        let mut keys = idx.live.keys().collect::<Vec<_>>();
        keys.sort_unstable();
        for k in keys {
            if let Some(Ok(v)) = idx.live[k].get() {
                out.extend_from_slice(k);
                out.extend_from_slice(&(v.len() as u32).to_le_bytes());
                out.extend_from_slice(v);
            }
        }
        (
            json!({"kernels":idx.counters,"bytes":out.len(),"entries":idx.live.len(),"imported":idx.parent.len()}),
            out,
        )
    }
}
#[cfg(any(test, feature = "receiver-lab"))]
fn parse(data: &[u8]) -> Result<HashMap<Key, Bytes>, String> {
    let mut rows = HashMap::new();
    let mut rest = data.strip_prefix(MAGIC).ok_or("unsupported reuse index")?;
    while !rest.is_empty() {
        if rest.len() < 36 || rows.len() >= MAX_ITEMS {
            return Err("bad cache record".into());
        }
        let k: Key = rest[..32].try_into().unwrap();
        let size = u32::from_le_bytes(rest[32..36].try_into().unwrap()) as usize;
        rest = &rest[36..];
        if size > rest.len() || rows.insert(k, rest[..size].to_vec()).is_some() {
            return Err("bad cache length or duplicate".into());
        }
        rest = &rest[size..];
    }
    Ok(rows)
}
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn begin(data: Option<&[u8]>) -> Result<(), String> {
    let parent = data.map(parse).transpose()?.unwrap_or_default();
    let mut guard = ACTIVE.write().unwrap();
    if guard.is_some() {
        return Err("slot still active".into());
    }
    crate::live::drain();
    crate::live::begin();
    *guard = Some(Arc::new(Store::new(parent)));
    Ok(())
}
// An unrecorded slot has no file consumer. Drop the results after
// measuring them, without allocating a second slot-sized archive.
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn discard() -> (Value, Bytes) {
    let (requests, hits) = crate::live::drain();
    let store = ACTIVE.write().unwrap().take().expect("slot missing");
    let idx = store.0.lock().unwrap();
    (
        json!({"stage32":crate::live::stage(),"transform_requests":requests,"transform_hits":hits,"level":crate::live::level(),"typed_hits":crate::live::hits(),"direct":crate::live::take_count(),"kernels":idx.counters,"bytes":idx.bytes+MAGIC.len(),"entries":idx.live.len(),"imported":idx.parent.len()}),
        Vec::new(),
    )
}
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn finish() -> (Value, Bytes) {
    let store = ACTIVE.write().unwrap().take().expect("B25 slot missing");
    store.dump()
}
pub(crate) fn try_compute(
    stage: &'static str,
    inputs: &[&[u8]],
    run: impl FnOnce() -> Result<Bytes, String>,
) -> Result<(Bytes, bool), String> {
    let slot = ACTIVE.read().unwrap().clone();
    match slot {
        Some(s) => s.get(stage, key(stage, inputs), run),
        None => run().map(|v| (v, false)),
    }
}
pub(crate) fn compute(
    stage: &'static str,
    inputs: &[&[u8]],
    run: impl FnOnce() -> Bytes,
) -> (Bytes, bool) {
    try_compute(stage, inputs, || Ok(run())).expect("infallible numeric kernel")
}

// Overlapping streams can share exact, immutable kernels only. Never
// retain an active slot lock across callbacks. The last owner releases storage.
static USERS: Mutex<usize> = Mutex::new(0);

// Cache replay tests replace the process-wide slot by hand. Wait for any
// active decoders and keep new windows out until the test finishes replay.
#[cfg(test)]
static IDLE: std::sync::Condvar = std::sync::Condvar::new();

#[cfg(test)]
pub(crate) fn lock_test_slot() -> std::sync::MutexGuard<'static, usize> {
    IDLE.wait_while(USERS.lock().unwrap(), |users| *users != 0)
        .unwrap()
}

pub(crate) struct Window;
impl Window {
    pub(crate) fn open() -> Self {
        let mut n = USERS.lock().unwrap();
        if *n == 0 {
            crate::foundation::begin();
            #[cfg(any(test, feature = "receiver-lab"))]
            begin(None).expect("exclusive initial cache owner");
            #[cfg(not(any(test, feature = "receiver-lab")))]
            {
                crate::live::drain();
                crate::live::begin();
                *ACTIVE.write().unwrap() = Some(Arc::new(Store::new(HashMap::new())));
            }
        }
        *n += 1;
        Self
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        let mut n = USERS.lock().unwrap();
        *n -= 1;
        if *n == 0 {
            #[cfg(any(test, feature = "receiver-lab"))]
            discard();
            #[cfg(not(any(test, feature = "receiver-lab")))]
            {
                crate::live::drain();
                ACTIVE.write().unwrap().take();
            }
            crate::foundation::begin();
            #[cfg(test)]
            IDLE.notify_all();
        }
    }
}

#[cfg(any(test, feature = "receiver-lab"))]
use std::collections::BTreeMap;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b25_exact_input_and_completed_empty_result_only() {
        let s = Store::new(HashMap::new());
        let k = key("f", &[b"ab", b"c"]);
        assert_ne!(k, key("f", &[b"a", b"bc"]));
        assert_ne!(k, key("g", &[b"ab", b"c"]));
        assert!(s.get("f", k, || Err("expired".into())).is_err());
        assert_eq!(s.get("f", k, || Ok(vec![])).unwrap(), (vec![], false));
        let (_, b) = s.dump();
        let after = Store::new(parse(&b).unwrap());
        assert_eq!(after.get("f", k, || panic!()).unwrap(), (vec![], true));
        assert!(parse(&b[..b.len() - 1]).is_err());
    }
    #[test]
    fn b25_one_kernel_multiple_subscribers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let n = AtomicUsize::default();
        let s = Store::new(HashMap::new());
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let (r, _) = s
                        .get("shared", [0; 32], || {
                            n.fetch_add(1, Ordering::Relaxed);
                            Ok(vec![77])
                        })
                        .unwrap();
                    assert_eq!(r, [77]);
                });
            }
        });
        assert_eq!(n.load(Ordering::Relaxed), 1);
    }
}
