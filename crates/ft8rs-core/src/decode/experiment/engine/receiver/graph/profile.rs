//! B7.1. Exclusive wall-clock timers for the current graph worker only.
//! A phase owns disjoint totals. Pausing the parent during a nested call
//! keeps FEC and admission out of soft-demapping time. None of the counters
//! or timestamps is an input to a scheduler, threshold or recovery decision.
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    marker::PhantomData,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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
const NAMES: [&str; 8] = [
    "sync", "align", "down", "soft", "fec", "gate", "native", "other",
];
#[derive(Clone, Copy, Default)]
struct Stats {
    calls: u64,
    hits: u64,
    time: Duration,
}
#[derive(Default)]
struct State {
    counters: [Stats; NAMES.len()],
    active: Option<(Kind, Instant)>,
    name: &'static str,
    saved: Vec<(&'static str, [Stats; NAMES.len()])>,
}
impl State {
    fn switch(&mut self, next: Option<Kind>, now: Instant) -> Option<Kind> {
        let previous = self.active.take().map(|(kind, start)| {
            self.counters[kind as usize].time += now.duration_since(start);
            kind
        });
        self.active = next.map(|kind| (kind, now));
        previous
    }
    fn commit(&mut self) {
        assert!(
            self.active.is_none(),
            "profile phase ended inside timed operation"
        );
        self.saved
            .push((self.name, std::mem::take(&mut self.counters)));
    }
}
thread_local! {
    static TIMER: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub(super) fn reset() {
    TIMER.with(|p| {
        *p.borrow_mut() = Some(State {
            name: "main",
            ..State::default()
        })
    })
}
pub(super) fn phase(name: &'static str) {
    TIMER.with(|p| {
        if let Some(s) = p.borrow_mut().as_mut() {
            if s.name != name {
                s.commit();
                s.name = name;
                // An optional second pass can return to an existing phase.
                if let Some(i) = s.saved.iter().position(|v| v.0 == name) {
                    s.counters = s.saved.swap_remove(i).1;
                }
            }
        }
    });
}
pub(super) fn finish() -> Value {
    TIMER.with(|p| {
        let mut s = p.borrow_mut().take().expect("profile reset before slot");
        s.commit();
        let mut out = json!({});
        for (name, counters) in s.saved {
            for (key, row) in NAMES.into_iter().zip(counters) {
                out[name][key] =
                    json!({"calls":row.calls,"hits":row.hits,"ms":row.time.as_secs_f64()*1000.});
            }
        }
        out
    })
}
// The guard cannot migrate between threads. An outer Some(None) means
// the profiler is enabled and the operation has no parent.
#[must_use]
pub(super) struct Guard(Option<Option<Kind>>, PhantomData<*mut ()>);
impl Drop for Guard {
    #[inline]
    fn drop(&mut self) {
        if let Some(previous) = self.0 {
            TIMER.with(|p| {
                let mut active = p.borrow_mut();
                active.as_mut().unwrap().switch(previous, Instant::now());
            });
        }
    }
}
#[inline]
pub(super) fn enter(k: Kind) -> Guard {
    let parent = TIMER.with(|p| {
        p.borrow_mut().as_mut().map(|s| {
            s.counters[k as usize].calls += 1;
            s.switch(Some(k), Instant::now())
        })
    });
    Guard(parent, PhantomData)
}
#[inline]
pub(super) fn measure<T>(k: Kind, run: impl FnOnce() -> T) -> T {
    let _timer = enter(k);
    run()
}
#[inline]
pub(super) fn hit(k: Kind) {
    TIMER.with(|p| {
        if let Some(s) = p.borrow_mut().as_mut() {
            s.counters[k as usize].hits += 1;
        }
    })
}

#[cfg(test)]
mod b7_profile {
    use super::*;
    #[test]
    fn nested_time_is_exclusive() {
        let now = Instant::now();
        let mut s = State::default();
        let outer = s.switch(Some(Soft), now);
        let inner = s.switch(Some(Fec), now + Duration::from_millis(3));
        s.switch(inner, now + Duration::from_millis(7));
        s.switch(outer, now + Duration::from_millis(12));
        assert_eq!(s.counters[Soft as usize].time, Duration::from_millis(8));
        assert_eq!(s.counters[Fec as usize].time, Duration::from_millis(4));
    }
    #[test]
    fn hits_phases_and_slots_are_independent() {
        reset();
        measure(Soft, || measure(Fec, || hit(Down)));
        phase("migration");
        hit(Soft);
        phase("main");
        hit(Down);
        let v = finish();
        assert_eq!(v["main"]["down"]["hits"], 2);
        assert_eq!(v["main"]["fec"]["calls"], 1);
        assert_eq!(v["main"]["soft"]["hits"], 0);
        assert_eq!(v["migration"]["soft"]["hits"], 1);
        reset();
        let next = finish();
        assert_eq!(next["main"]["down"]["hits"], 0);
        assert!(next.get("migration").is_none());
    }
}
