//! B24. One slot-local scheduler, multiple independent participants.
//! Owners execute nested stage continuations on the current worker. Nothing
//! can suspend a candidate across a mutation of its subtraction buffer.
//! Only immutable scan coordinates may be borrowed by another receiver.
use super::{Lane, Stage};
use crate::flow::Point;
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
};

#[derive(Default, Clone)]
pub(crate) struct Slot(Arc<Bus>);
#[derive(Default)]
struct Bus {
    state: Mutex<Ledger>,
    deadline: OnceLock<std::time::Instant>,
    updates: OnceLock<Mutex<Vec<(JtdxBranch, JtdxCheckpoint)>>>,
    wake: OnceLock<crate::pool::Wake>,
}
#[derive(Default)]
struct Ledger {
    frames: BTreeMap<&'static str, Vec<Scan>>,
    terminal: BTreeMap<&'static str, bool>,
    #[cfg(any(test, feature = "receiver-lab"))]
    completed: BTreeMap<&'static str, Vec<Value>>,
}
/// The terminal result of the native *candidate*, before later duplicate,
/// delivery, grid and peer policies. No callback is not evidence of a miss.
/// Unvisited probes, aborted calls and legacy scan-only snapshots are unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Unknown,
    Miss,
    Hit,
}

#[derive(Clone)]
pub(crate) struct Scan {
    pub phase: Stage,
    pub pass: usize,
    pub band: usize,
    pub agc: Option<(bool, bool)>,
    pub points: Arc<[Point]>,
    // Indexed by absolute rank, including zero-sync probes. Filled exactly once
    // when the owner closes its scan. Coordinate-only subscribers never wait.
    pub completed: Option<Arc<[Outcome]>>,
}
struct Bound {
    lane: Lane,
    slot: Slot,
    phase: Stage,
    #[cfg(any(test, feature = "receiver-lab"))]
    sequence: Vec<Stage>,
    #[cfg(any(test, feature = "receiver-lab"))]
    calls: BTreeMap<Stage, usize>,
    pos: (usize, usize, usize),
    #[cfg(any(test, feature = "receiver-lab"))]
    batches: usize,
    #[cfg(any(test, feature = "receiver-lab"))]
    peaks: usize,
    pending: Option<(usize, Vec<Outcome>)>,
    agc: Option<(bool, bool)>,
}
thread_local! { static ACTIVE:RefCell<Option<Bound>>=const {RefCell::new(None)}; }
pub(crate) fn current() -> Lane {
    ACTIVE.with(|s| {
        s.borrow()
            .as_ref()
            .expect("native component outside slot")
            .lane
    })
}
impl Bound {
    fn close_scan(&mut self) {
        let Some((ordinal, statuses)) = self.pending.take() else {
            return;
        };
        let owner = self.lane.label();
        let bus = &self.slot.0;
        let results: Arc<[Outcome]> = statuses.into();
        let _position = {
            let mut ledger = bus.state.lock().unwrap();
            let record = &mut ledger.frames.get_mut(owner).expect("scan owner")[ordinal];
            assert!(record.completed.is_none());
            assert_eq!(record.points.len(), results.len());
            record.completed = Some(results.clone());
            (record.phase, record.pass, record.band)
        };
        if let Some(wake) = bus.wake.get() {
            wake.signal();
        }
        #[cfg(any(test, feature = "receiver-lab"))]
        if capture::enabled() {
            let (phase, pass, band) = _position;
            capture::record(
                "native_scan_outcomes",
                json!({
                    "lane":owner,"phase":phase,"pass":pass,"band":band,
                    "scan":ordinal,"outcomes":results.as_ref()
                }),
            );
        }
    }
}
struct Scope(Option<Bound>);
impl Drop for Scope {
    fn drop(&mut self) {
        let mut b = ACTIVE.with(|s| s.replace(self.0.take())).unwrap();
        if !std::thread::panicking() {
            b.close_scan();
        }
        #[cfg(any(test, feature = "receiver-lab"))]
        let counts = std::mem::take(&mut b.calls);
        #[cfg(any(test, feature = "receiver-lab"))]
        let report = json!({"phase":b.phase,"entered":b.sequence,"calls":counts,
            "batches":b.batches,"observations":b.peaks,"panicked":std::thread::panicking()});
        #[cfg(any(test, feature = "receiver-lab"))]
        #[cfg(any(test, feature = "receiver-lab"))]
        if capture::enabled() {
            capture::record(
                "native_schedule",
                json!({"lane":b.lane.label(),"trace":report}),
            );
        }
        let bus = &b.slot.0;
        let mut ledger = bus.state.lock().unwrap();
        if std::thread::panicking() || matches!(b.phase, Stage::Final | Stage::Finish) {
            ledger
                .terminal
                .entry(b.lane.label())
                .or_insert(std::thread::panicking());
        }
        #[cfg(any(test, feature = "receiver-lab"))]
        ledger
            .completed
            .entry(b.lane.label())
            .or_default()
            .push(report);
        drop(ledger);
        if let Some(wake) = bus.wake.get() {
            wake.signal();
        }
    }
}
impl Slot {
    /// A worker owns its session. The slot object owns the closed result
    /// of each phase, never its mutable working storage.
    pub(crate) fn drive<T>(&self, lane: Lane, phase: Stage, work: impl FnOnce() -> T) -> T {
        let _context = crate::foundation::enter(lane.label().to_owned());
        let b = Bound {
            lane,
            slot: self.clone(),
            phase,
            #[cfg(any(test, feature = "receiver-lab"))]
            sequence: vec![],
            #[cfg(any(test, feature = "receiver-lab"))]
            calls: BTreeMap::new(),
            pos: (0, 0, 0),
            #[cfg(any(test, feature = "receiver-lab"))]
            batches: 0,
            #[cfg(any(test, feature = "receiver-lab"))]
            peaks: 0,
            pending: None,
            agc: None,
        };
        let _scope = Scope(ACTIVE.with(|c| c.replace(Some(b))));
        work()
    }
    // Subscribe before checking readiness. Earlier publications are stored
    // in the immutable ledger. Later ones signal the shared receiver inbox.
    pub(crate) fn subscribe(&self, wake: crate::pool::Wake) {
        assert!(self.0.wake.set(wake).is_ok(), "duplicate slot registry");
    }

    /// None = pending. Some(Ok) is a completed batch, including an empty
    /// scan. Some(Err) is a closed owner that did not execute that ordinal.
    pub(crate) fn peek(
        &self,
        owner: &'static str,
        ordinal: usize,
    ) -> Option<Result<Scan, &'static str>> {
        let state = self.0.state.lock().unwrap();
        if let Some(b) = state.frames.get(owner).and_then(|s| s.get(ordinal)) {
            return Some(Ok(b.clone()));
        }
        let panicked = *state.terminal.get(owner)?;
        Some(Err(if panicked {
            "owner_failed"
        } else {
            "not_triggered"
        }))
    }

    /// Miss subscribers explicitly depend on the terminal rank map. Normal
    /// coordinate subscribers still need only the initial publication.
    pub(crate) fn peek_misses(
        &self,
        owner: &'static str,
        ordinal: usize,
    ) -> Option<Result<Scan, &'static str>> {
        let state = self.0.state.lock().unwrap();
        let scan = state.frames.get(owner).and_then(|s| s.get(ordinal));
        if let Some(record) = scan.filter(|s| s.completed.is_some()) {
            return Some(Ok(record.clone()));
        }
        let panicked = *state.terminal.get(owner)?;
        Some(Err(if panicked {
            "owner_failed"
        } else if scan.is_some() {
            "missing_outcomes"
        } else {
            "not_triggered"
        }))
    }

    #[cfg(test)]
    pub(crate) fn read(
        &self,
        owner: &'static str,
        ordinal: usize,
        _deadline: std::time::Instant,
    ) -> Result<(usize, usize, Arc<[Point]>), String> {
        match self.peek(owner, ordinal) {
            Some(Ok(b)) => Ok((b.pass, b.band, b.points)),
            Some(Err("not_triggered")) => Ok((0, 0, Arc::from([]))),
            _ => Err(format!("native scan not ready: {owner}/{ordinal}")),
        }
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn stats(&self) -> Value {
        let lock = self.0.state.lock().unwrap();
        let mut result = json!({});
        for (name, phases) in &lock.completed {
            let batches = lock
                .frames
                .get(name)
                .into_iter()
                .flatten()
                .map(|f| json!([f.pass, f.band, f.points.len()]))
                .collect::<Vec<_>>();
            result[*name] = json!({"phases":phases,"scans":batches});
        }
        result
    }
}
impl Lane {
    pub(crate) fn phase(self) -> Option<Stage> {
        ACTIVE.with(|s| s.borrow().as_ref().map(|b| b.phase))
    }

    // Called beside JTDX sync8's actual lagcc and lagccbail inputs.
    pub(crate) fn scan_agc(self, requested: bool, bailed: bool) {
        ACTIVE.with(|s| {
            if let Some(b) = s.borrow_mut().as_mut() {
                b.agc = Some((requested, bailed));
            }
        });
    }
    fn next_scan(self) -> Option<usize> {
        ACTIVE.with(|s| {
            let current = s.borrow();
            let b = current.as_ref()?;
            let ordinal = b
                .slot
                .0
                .state
                .lock()
                .unwrap()
                .frames
                .get(self.label())
                .map_or(0, Vec::len);
            Some(ordinal)
        })
    }

    /// An absent optional component does not enter the scheduler and
    /// cannot mutate its cache. A present component can still return no hit.
    pub(crate) fn optional<T>(self, k: Stage, execute: impl FnOnce() -> Option<T>) -> Option<T> {
        self.enabled(k).then(|| self.run(k, execute)).flatten()
    }
    pub(crate) fn run<T>(self, stage: Stage, execute: impl FnOnce() -> T) -> T {
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&stage,);
        #[cfg(any(test, feature = "receiver-lab"))]
        ACTIVE.with(|slot| {
            if let Some(frame) = slot.borrow_mut().as_mut() {
                debug_assert_eq!(frame.lane.label(), self.label());
                let n = frame.calls.entry(stage).or_default();
                if *n == 0 {
                    frame.sequence.push(stage);
                }
                *n += 1;
            }
        });
        execute()
    }
    /// Both families submit ordered work units with an explicit audio
    /// version and section. The consuming closure owns the mutable residual.
    /// Completion of a visit is the dependency barrier for the next scan.
    pub(crate) fn visit<T>(self, pass: usize, band: usize, visit: impl FnOnce() -> T) -> T {
        self.round(pass, band);
        let result = self.run(Stage::Pass, visit);
        ACTIVE.with(|slot| {
            if let Some(b) = slot.borrow_mut().as_mut() {
                b.close_scan();
            }
        });
        result
    }
    pub(crate) fn scan<T>(
        self,
        search: impl FnOnce() -> Vec<T>,
        observe: impl Fn(&T) -> (f64, f64, f64),
    ) -> Vec<T> {
        let batch = self.run(Stage::Scan, search);
        self.peaks(batch.iter().map(observe));
        batch
    }
    pub(crate) fn candidate<T>(
        self,
        rank: usize,
        process: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        self.index(rank);
        let answer = self.run(Stage::Candidate, process);
        ACTIVE.with(|slot| {
            if let Some((_, outcomes)) = slot.borrow_mut().as_mut().and_then(|b| b.pending.as_mut())
            {
                assert_eq!(outcomes[rank], Outcome::Unknown, "duplicate native rank");
                outcomes[rank] = if answer.is_some() {
                    Outcome::Hit
                } else {
                    Outcome::Miss
                };
            }
        });
        answer
    }

    /// Restoring the already committed N41 prefix in a private fork only.
    /// Caller validates scan identity and vector length when opening the tape.
    pub(crate) fn restore_outcomes(self, outcomes: Vec<Outcome>) {
        ACTIVE.with(|slot| {
            let mut active = slot.borrow_mut();
            let b = active.as_mut().expect("no native owner");
            assert_eq!(b.lane.label(), self.label());
            let (_, pending) = b.pending.as_mut().expect("no native scan");
            assert_eq!(pending.len(), outcomes.len(), "restored scan length");
            assert!(pending.iter().all(|status| *status == Outcome::Unknown));
            *pending = outcomes;
            b.close_scan();
        });
    }
    pub(crate) fn round(self, pass: usize, band: usize) {
        ACTIVE.with(|slot| {
            if let Some(b) = slot.borrow_mut().as_mut() {
                b.pos = (pass, band, 0);
            }
        });
    }
    pub(crate) fn position(self) -> (usize, usize, usize) {
        ACTIVE.with(|s| s.borrow().as_ref().map_or((0, 0, 0), |b| b.pos))
    }
    pub(crate) fn index(self, rank: usize) {
        ACTIVE.with(|s| {
            if let Some(b) = s.borrow_mut().as_mut() {
                b.pos.2 = rank;
            }
        });
    }
    pub(crate) fn peaks<I: IntoIterator<Item = (f64, f64, f64)>>(self, points: I) {
        let points: Arc<[Point]> = points
            .into_iter()
            .map(|(f, dt, v)| Point::new(f, dt, v))
            .collect();
        let (pass, band, _) = self.position();
        ACTIVE.with(|slot| {
            let mut state = slot.borrow_mut();
            let Some(b) = state.as_mut() else {
                return;
            };
            b.close_scan();
            #[cfg(any(test, feature = "receiver-lab"))]
            {
                b.peaks += points.len();
                b.batches += 1;
            }
            let bus = &b.slot.0;
            let ordinal = {
                let mut lock = bus.state.lock().unwrap();
                let queue = lock.frames.entry(self.label()).or_default();
                let ordinal = queue.len();
                queue.push(Scan {
                    pass,
                    band,
                    phase: b.phase,
                    agc: b.agc,
                    points: points.clone(),
                    completed: None,
                });
                ordinal
            };
            b.pending = Some((ordinal, vec![Outcome::Unknown; points.len()]));
            if let Some(wake) = bus.wake.get() {
                wake.signal();
            }
            #[cfg(any(test, feature = "receiver-lab"))]
            if capture::enabled() {
                let bits = points
                    .iter()
                    .map(|p| [p.f.to_bits(), p.dt.to_bits(), p.score.to_bits()])
                    .collect::<Vec<_>>();
                #[cfg(any(test, feature = "receiver-lab"))]
                capture::record(
                    "native_scan",
                    json!({
                        "lane":self.label(),"phase":b.phase,"pass":pass,"band":band,
                        "scan":ordinal,"agc":b.agc,"points":bits
                    }),
                );
            }
        })
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn note(self, stage: Stage, value: Value) {
        #[cfg(any(test, feature = "receiver-lab"))]
        if capture::enabled() {
            let (pass, band, rank) = self.position();
            #[cfg(any(test, feature = "receiver-lab"))]
            capture::record(
                "native_stage",
                json!({"lane":self.label(),"stage":stage,"pass":pass,"band":band,"rank":rank,"data":value}),
            );
        }
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn audio(self, pcm: &[f32]) {
        #[cfg(any(test, feature = "receiver-lab"))]
        if capture::enabled() {
            let (pass, band, _) = self.position();
            #[cfg(any(test, feature = "receiver-lab"))]
            capture::pcm(
                "native_view",
                pcm,
                json!({"lane":self.label(),"pass":pass,"band":band,"phase":self.phase(),"scan":self.next_scan(),"units":"jtdx_dd8"}),
            );
        }
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn audio64(self, pcm: &[f64]) {
        #[cfg(any(test, feature = "receiver-lab"))]
        if capture::enabled() {
            let (pass, band, _) = self.position();
            #[cfg(any(test, feature = "receiver-lab"))]
            capture::f64s(
                "native_view",
                pcm,
                json!({"lane":self.label(),"pass":pass,"band":band,"phase":self.phase(),"scan":self.next_scan(),"units":"plus_dd"}),
            );
        }
    }
}

use crate::stream::profile::{JtdxBranch, JtdxCheckpoint};
impl Slot {
    // A supervisor may shorten supplemental work for this slot only.
    pub(crate) fn set_deadline(&self, deadline: std::time::Instant) {
        let _ = self.0.deadline.set(deadline);
    }
    pub(crate) fn limit(&self, end: std::time::Instant) -> std::time::Instant {
        self.0.deadline.get().map_or(end, |d| end.min(*d))
    }
    pub(crate) fn watch_history(&self) {
        self.0.updates.get_or_init(Default::default);
    }
    pub(crate) fn flush_history(&self, mut sink: impl FnMut(JtdxBranch, JtdxCheckpoint)) {
        if let Some(queue) = self.0.updates.get() {
            let batch = std::mem::take(&mut *queue.lock().unwrap());
            for (id, update) in batch {
                sink(id, update);
            }
        }
    }
}
impl Lane {
    pub(crate) fn history_update(self, make: impl FnOnce() -> JtdxCheckpoint) {
        if self.sic() {
            return;
        }
        ACTIVE.with(|a| {
            let active = a.borrow();
            if let Some(queue) = active.as_ref().and_then(|x| x.slot.0.updates.get()) {
                let branch = if self.agc() {
                    JtdxBranch::Complement
                } else {
                    JtdxBranch::Primary
                };
                queue.lock().unwrap().push((branch, make()));
            }
        });
    }
}

#[cfg(any(test, feature = "receiver-lab"))]
use crate::capture;
