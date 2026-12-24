//! B25. Full keys, one in-flight producer, bounded wait for competing
//! requests. Nested requests must never wait on their own thread.
use super::Worker;
use serde::Serialize;
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::{json, Value};
use std::{collections::HashMap, hash::Hash, sync::Mutex};

#[derive(Default, Serialize)]
struct Count {
    requests: usize,
    hits: usize,
    negative_hits: usize,
    cross_hits: usize,
    cross_negative_hits: usize,
    computed: usize,
    incomplete: usize,
    raced: usize,
    full: usize,
    waited: usize,
    bypassed: usize,
}

struct Store<K, V> {
    rows: HashMap<Box<K>, (Worker, V)>,
    running: HashMap<Box<K>, std::thread::ThreadId>,
    by_worker: [Count; 2],
}

pub(super) struct Memo<K, V, const N: usize>(Mutex<Store<K, V>>, std::sync::Condvar);
impl<K, V, const N: usize> Default for Memo<K, V, N> {
    fn default() -> Self {
        Self(
            Mutex::new(Store {
                rows: HashMap::new(),
                running: HashMap::new(),
                by_worker: Default::default(),
            }),
            std::sync::Condvar::new(),
        )
    }
}

impl<K: Eq + Hash + Clone, V: Clone, const N: usize> Memo<K, V, N> {
    pub(super) fn lookup(
        &self,
        owner: Worker,
        key: K,
        run: impl FnOnce() -> Option<V>,
        negative: impl FnOnce(&V) -> bool,
    ) -> (Option<V>, bool) {
        let who = owner as usize;
        let current = std::thread::current().id();
        let owns;
        {
            let mut guard = self.0.lock().unwrap();
            if guard
                .running
                .get(&key)
                .is_some_and(|thread| *thread != current)
            {
                guard.by_worker[who].waited += 1;
                guard = self
                    .1
                    .wait_timeout_while(guard, std::time::Duration::from_millis(2), |state| {
                        state.running.contains_key(&key) && !state.rows.contains_key(&key)
                    })
                    .unwrap()
                    .0;
            }
            let Store {
                rows,
                by_worker,
                running,
            } = &mut *guard;
            let count = &mut by_worker[who];
            count.requests += 1;
            if let Some((from, v)) = rows.get(&key) {
                let cross = owner != *from;
                let no_word = negative(v);
                count.hits += 1;
                count.negative_hits += usize::from(no_word);
                count.cross_hits += usize::from(cross);
                count.cross_negative_hits += usize::from(cross && no_word);
                return (Some(v.clone()), true);
            }
            count.computed += 1;
            owns = !running.contains_key(&key);
            if owns {
                running.insert(Box::new(key.clone()), current);
            } else {
                count.bypassed += 1;
            }
        }
        let value = run();
        let mut guard = self.0.lock().unwrap();
        if owns {
            guard.running.remove(&key);
            self.1.notify_all();
        }
        let Store {
            rows, by_worker, ..
        } = &mut *guard;
        let count = &mut by_worker[who];
        if let Some(v) = &value {
            // Even at capacity an existing key is a concurrent insertion.
            if rows.contains_key(&key) {
                count.raced += 1;
            } else if rows.len() >= N {
                count.full += 1;
            } else {
                rows.insert(Box::new(key), (owner, v.clone()));
            }
        } else {
            // Never turn an interrupted waveform search into negative evidence.
            count.incomplete += 1;
        }
        (value, false)
    }

    #[cfg(any(test, feature = "receiver-lab"))]
    pub(super) fn stats(&self) -> Value {
        let data = self.0.lock().unwrap();
        json!({"entries":data.rows.len(),"graph":data.by_worker[Worker::Graph as usize],"v5":data.by_worker[Worker::V5 as usize]})
    }
}
