//! Preserve the logical interleaving of the two native producers on forks.
//! Only producer, end markers and the seal time cross the checkpoint. Values,
//! seed lists and admission decisions always come from the new executions.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::VecDeque, sync::Mutex, time::Duration};

#[derive(Copy, Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Arrival {
    pub plus: bool,
    pub seal: bool,
    pub ns: u64,
}
static PARENT: Mutex<Option<Vec<Arrival>>> = Mutex::new(None);
pub(crate) fn import(value: Option<Value>) -> Result<(), String> {
    let mut q = PARENT.lock().unwrap();
    *q = None;
    if let Some(value) = value {
        let steps: Vec<Arrival> = serde_json::from_value(value).map_err(|e| e.to_string())?;
        let mut sealed = [false; 2];
        for s in &steps {
            if sealed[s.plus as usize] {
                return Err("peer clock after seal".into());
            }
            sealed[s.plus as usize] = s.seal;
        }
        if steps.iter().any(|s| !sealed[s.plus as usize]) {
            return Err("incomplete peer clock".into());
        }
        *q = Some(steps);
    }
    Ok(())
}

/// Only the private notice consumer is reordered. Live delivery and both
/// producers always run immediately. FIFO within each producer is preserved.
pub(crate) struct Order<T> {
    script: VecDeque<Arrival>,
    waiting: [VecDeque<T>; 2],
    taken: Vec<Arrival>,
    fork: bool,
    changed: bool,
    clock: Option<Duration>,
}
impl<T> Order<T> {
    pub fn claim(plus: bool, jtdx: bool) -> Self {
        let script = PARENT.lock().unwrap().take();
        let compatible = script
            .as_ref()
            .is_none_or(|v| v.iter().any(|e| e.plus) == plus && v.iter().any(|e| !e.plus) == jtdx);
        if compatible {
            Self::new(script)
        } else {
            let mut order = Self::new(None);
            order.changed = true;
            order
        }
    }
    fn new(script: Option<Vec<Arrival>>) -> Self {
        Self {
            fork: script.is_some(),
            script: script.unwrap_or_default().into(),
            waiting: Default::default(),
            taken: vec![],
            changed: false,
            clock: None,
        }
    }
    pub fn next(&mut self, mut recv: impl FnMut() -> T, kind: impl Fn(&T) -> (bool, bool)) -> T {
        let next = self.script.front().copied();
        let val = if let Some(wanted) = next {
            let owner = wanted.plus as usize;
            loop {
                if let Some(v) = self.waiting[owner].pop_front() {
                    break v;
                }
                let v = recv();
                let lane = kind(&v).0 as usize;
                if lane == owner {
                    break v;
                }
                self.waiting[lane].push_back(v);
            }
        } else {
            self.waiting
                .iter_mut()
                .find_map(VecDeque::pop_front)
                .unwrap_or_else(recv)
        };
        let (plus, seal) = kind(&val);
        self.clock = None;
        if let Some(step) = next {
            if step.seal == seal {
                self.script.pop_front();
            } else if seal {
                // A changed program ended a producer early. Do not wait for
                // further values or manufacture its absent predecessor rows.
                self.changed = true;
                self.script.retain(|s| s.plus != plus);
            } else {
                // Additional values are consumed before that producer seals.
                self.changed = true;
            }
            if seal && !self.changed {
                self.clock = Some(Duration::from_nanos(step.ns));
            }
        } else if self.fork {
            self.changed = true;
        }
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            self.taken.push(Arrival { plus, seal, ns: 0 });
        }
        val
    }
    pub fn at(&mut self, live: Duration) -> Duration {
        let time = self.clock.unwrap_or(live);
        if let Some(step) = self.taken.last_mut() {
            step.ns = time.as_nanos() as u64;
        }
        time
    }
    pub fn finish(self) -> Value {
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            crate::capture::record("peer_clock", json!({"steps":self.taken}));
        }
        json!({"restored":self.fork,"diverged":self.changed||!self.script.is_empty(),
               "pending":self.waiting.iter().map(VecDeque::len).sum::<usize>()})
    }
}

#[test]
fn b25_peer_seal_uses_new_rows_at_original_cut() {
    let a = |plus, seal| Arrival {
        plus,
        seal,
        ns: 123,
    };
    let mut o = Order::new(Some(vec![
        a(false, false),
        a(true, true),
        a(false, false),
        a(false, true),
    ]));
    let mut wire = vec![
        (false, false, 1),
        (false, false, 2),
        (false, true, 3),
        (true, true, 4),
    ]
    .into_iter();
    for k in [1, 4, 2, 3] {
        let r = o.next(|| wire.next().unwrap(), |r| (r.0, r.1));
        assert_eq!(r.2, k);
        if r.1 {
            assert_eq!(o.at(Duration::ZERO).as_nanos(), 123);
        }
    }
    assert!(!o.changed && o.script.is_empty());
}
#[test]
fn b25_shorter_peer_does_not_supply_missing_rows() {
    let mut o = Order::new(Some(vec![
        Arrival {
            plus: true,
            seal: false,
            ns: 0,
        },
        Arrival {
            plus: true,
            seal: true,
            ns: 7,
        },
    ]));
    assert!(o.next(|| true, |x| (true, *x)));
    assert!(o.changed && o.script.is_empty());
    assert_eq!(o.at(Duration::ZERO), Duration::ZERO);
}
