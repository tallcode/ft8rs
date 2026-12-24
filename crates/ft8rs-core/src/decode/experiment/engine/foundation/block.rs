//! Keep large read-only inputs out of per-peak records. A block is valid for
//! one slot. Only the hash goes into cache keys and component input packets.
use super::{Digest, Sha256, Wire};
use std::{
    collections::HashMap,
    ops::Deref,
    sync::{Arc, LazyLock, Mutex},
};
type Key = [u8; 32];
#[derive(Default)]
struct Blob {
    bytes: Vec<u8>,
    decoded: Option<Arc<dyn std::any::Any + Send + Sync>>,
}
type Pool = HashMap<Key, Blob>;
static BLOCKS: LazyLock<Mutex<Pool>> = LazyLock::new(Default::default);
#[derive(Clone)]
pub(crate) struct Block<T>(Key, Arc<T>);
impl<T> Deref for Block<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.1
    }
}
pub(super) fn clear() {
    BLOCKS.lock().unwrap().clear()
}
pub(super) fn restore(bytes: &[u8]) {
    BLOCKS.lock().unwrap().insert(
        Sha256::digest(bytes).into(),
        Blob {
            bytes: bytes.to_vec(),
            decoded: None,
        },
    );
}
impl<T: Wire> Block<T> {
    pub(crate) fn id(&self) -> Key {
        self.0
    }
    pub(crate) fn new(value: T) -> Self {
        Self::from_arc(Arc::new(value))
    }
    pub(crate) fn from_arc(value: Arc<T>) -> Self {
        let bytes = value.bytes();
        let k = Sha256::digest(&bytes).into();
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::diagnostic("block") {
            let mut m = BLOCKS.lock().unwrap();
            if let std::collections::hash_map::Entry::Vacant(e) = m.entry(k) {
                e.insert(Blob::default());
                #[cfg(any(test, feature = "receiver-lab"))]
                crate::capture::component(bytes, json!({"block":true}));
            }
        }
        Self(k, value)
    }
}
impl<T: Wire + Send + Sync + 'static> Wire for Block<T> {
    fn put(&self, o: &mut Vec<u8>) {
        self.0.put(o)
    }
    fn read(b: &mut &[u8]) -> Option<Self> {
        let id = Key::read(b)?;
        let mut m = BLOCKS.lock().unwrap();
        let value = m.get_mut(&id)?;
        if let Some(v) = value
            .decoded
            .as_ref()
            .and_then(|a| a.clone().downcast::<T>().ok())
        {
            return Some(Self(id, v));
        }
        let data = std::mem::take(&mut value.bytes);
        drop(m);
        let decoded = Arc::new(T::decode(&data)?);
        let mut m = BLOCKS.lock().unwrap();
        let value = m.get_mut(&id)?;
        value.bytes = data;
        value.decoded = Some(decoded.clone());
        Some(Self(id, decoded))
    }
}

#[cfg(any(test, feature = "receiver-lab"))]
use super::json;
