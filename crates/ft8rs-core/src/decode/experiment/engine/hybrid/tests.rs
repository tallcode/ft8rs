//! Private extension tests. No mock is compiled into the recording driver.
use super::*;
use crate::StreamDecodedMessage;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use supplement::{Input, Session};

fn utc() -> SlotTimestamp {
    SlotTimestamp::parse("230208_235945").unwrap()
}

fn row(frequency: f64, message: &str) -> StreamDecodedMessage {
    let mut itone = [2; 79];
    for i in [0, 36, 72] {
        itone[i..i + 7].copy_from_slice(&[3, 1, 4, 0, 6, 5, 2]);
    }
    itone[10] = if message == "base" { 0 } else { 1 };
    StreamDecodedMessage {
        freq: frequency,
        dt: 0.,
        snr: if frequency == 900. { 10. } else { -5. },
        msg: message.into(),
        sync: 1.,
        itone,
    }
}
fn base() -> Event {
    Event {
        m: row(1000., "base"),
        via: "n50/Regular".into(),
        at: 0.,
        ci: None,
        hi: None,
        native_source: None,
        duplicate: false,
    }
}

#[derive(Clone)]
enum Behavior {
    Ready(mpsc::Sender<()>),
    Wait(Arc<AtomicBool>),
    Counter,
    Error,
    Panic,
}
struct Mock(Behavior, u32);
impl Session for Mock {
    fn receive(&mut self, input: &mut Input<'_>) -> Result<Vec<StreamDecodedMessage>, String> {
        assert_eq!(input.samples.len(), 180_000);
        self.1 += 1;
        match &self.0 {
            Behavior::Ready(sent) => sent.send(()).unwrap(),
            Behavior::Wait(first) => {
                while !first.load(Ordering::Acquire) && input.stopped().is_none() {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            Behavior::Counter => return Ok(vec![row(1100. + f64::from(self.1), "extra")]),
            Behavior::Error => return Err("private error".into()),
            Behavior::Panic => panic!("simulated worker fault"),
        }
        Ok(vec![
            row(900., "base"),
            row(1500., "extra"),
            row(1550., "extra"),
        ])
    }
}

fn branch(behavior: Behavior) -> Supplement {
    Supplement::new("mock", Duration::from_secs(2), false, move || {
        Mock(behavior.clone(), 0)
    })
}

#[test]
fn dx_mailbox_does_not_follow_supplement_history_across_slots() {
    use crate::decode::experiment::pursuit::{Input as Observation, Tap};
    struct Probe(usize);
    impl Session for Probe {
        fn receive(&mut self, input: &mut Input<'_>) -> Result<Vec<StreamDecodedMessage>, String> {
            assert_eq!(input.dx.is_some(), self.0 == 0);
            if let Some(tap) = &input.dx {
                tap.observe(json!({"slot": self.0}));
            }
            self.0 += 1;
            Ok(vec![])
        }
    }
    let mut worker = Supplement::new("probe", Duration::from_secs(5), false, || Probe(0));
    let (tx, rx) = mpsc::channel();
    let tap = Tap {
        points: Arc::from([]),
        tx,
    };
    for (slot, dx) in [Some(tap), None].into_iter().enumerate() {
        let time = utc().add_seconds((slot * 15) as i64);
        thread::scope(|scope| {
            let start = Instant::now();
            let (job, _) =
                runtime::launch_n50(scope, Some(&mut worker), &time, &[], start, false, dx);
            assert_eq!(job.unwrap().finish(start).status, "ok");
        });
        if slot == 0 {
            let Observation::Row(row) = rx.try_recv().unwrap() else {
                panic!()
            };
            assert_eq!(row["slot"], 0);
        }
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }
}

#[test]
fn b8_supplement_ready_before_base_is_deferred_and_first_frequency_wins() {
    let (sent, arrived) = mpsc::channel();
    let mut worker = branch(Behavior::Ready(sent));
    let samples = vec![0.; 180000];
    let utc = utc();
    let mut events = vec![];
    let report = thread::scope(|s| {
        let start = Instant::now();
        let (job, hints) =
            runtime::launch_n50(s, Some(&mut worker), &utc, &samples, start, true, None);
        assert!(hints.is_none());
        arrived.recv_timeout(Duration::from_secs(3)).unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(base()).unwrap();
        drop(tx);
        Gate::default()
            .drain(rx, job, start, 0., &mut |e| events.push(e))
            .unwrap()
    });
    assert_eq!(report["status"], "ok");
    assert_eq!(report["accepted"], 1);
    assert_eq!(report["duplicates"], 2);
    assert_eq!(
        events
            .iter()
            .filter(|e| !e.duplicate)
            .map(|e| e.m.freq)
            .collect::<Vec<_>>(),
        vec![1000., 1500.]
    );
    assert_eq!(events[2].via, "supplement/mock");
    assert_eq!(events[2].m.msg, "extra");
    assert!(report["finish_ms"].as_f64().unwrap() <= report["publish_ms"].as_f64().unwrap());
}

#[test]
fn b8_supplement_first_callback_releases_worker_and_cancellation_is_local() {
    let samples = vec![0.; 180000];
    let utc = utc();
    for cancel in [false, true] {
        let seen = Arc::new(AtomicBool::new(false));
        let mut worker = branch(Behavior::Wait(seen.clone()));
        let handle = runtime::cancellation(&worker);
        let report = thread::scope(|s| {
            let start = Instant::now();
            let (job, _) =
                runtime::launch_n50(s, Some(&mut worker), &utc, &samples, start, false, None);
            let (tx, rx) = mpsc::channel();
            tx.send(base()).unwrap();
            drop(tx);
            Gate::default()
                .drain(rx, job, start, 0., &mut |event| {
                    if event.via == "n50/Regular" {
                        if cancel {
                            handle.cancel();
                        }
                        seen.store(true, Ordering::Release);
                    }
                })
                .unwrap()
        });
        assert!(seen.load(Ordering::Acquire));
        assert_eq!(report["status"], if cancel { "cancelled" } else { "ok" });
        assert_eq!(report["accepted"], u64::from(!cancel));
    }
}

#[test]
fn b8_supplement_timeout_error_panic_never_hide_base() {
    let samples = vec![0.; 180000];
    let utc = utc();
    for (behavior, expected) in [
        (Behavior::Counter, "timeout"),
        (Behavior::Error, "error"),
        (Behavior::Panic, "panic"),
    ] {
        let mut worker = branch(behavior);
        if expected == "timeout" {
            worker.budget = Duration::ZERO;
        }
        let mut published = vec![];
        let report = thread::scope(|s| {
            let start = Instant::now();
            let (job, _) =
                runtime::launch_n50(s, Some(&mut worker), &utc, &samples, start, false, None);
            let (tx, rx) = mpsc::channel();
            tx.send(base()).unwrap();
            drop(tx);
            Gate::default()
                .drain(rx, job, start, 0., &mut |e| published.push(e.via))
                .unwrap()
        });
        assert_eq!(published, ["n50/Regular"]);
        assert_eq!(report["status"], expected);
        assert_eq!(report["rows"], 0);
        assert!(report["publish_ms"].is_null());
    }
}

fn only_plus() -> Plan {
    let mut p = Plan::default();
    let b = &mut p.branches;
    b.jtdx = false;
    b.agc = false;
    b.sic = false;
    b.field = false;
    b.exp = false;
    b.residual = false;
    b.graph = false;
    p
}

#[test]
fn b8_disabled_paths_have_no_sessions_or_hint_job() {
    let mut p = only_plus();
    let session = Hybrid::new(p);
    assert!(session.partners.is_none() && session.supplement.is_none());
    let time = utc();
    thread::scope(|s| {
        let (job, hints) = runtime::launch_n50(s, None, &time, &[], Instant::now(), true, None);
        assert!(job.is_none() && hints.is_none());
    });
    p.branches.field = true;
    assert_eq!(Partners::new(p).unwrap().allocated(), [false, false, true]);
    p.branches.field = false;
    p.branches.exp = true;
    assert_eq!(Partners::new(p).unwrap().allocated(), [false, false, false]);
    p.branches.exp = false;
    p.branches.agc = true;
    assert_eq!(Partners::new(p).unwrap().allocated(), [false, true, false]);
    p.branches.agc = false;
    p.branches.jtdx = true;
    assert_eq!(Partners::new(p).unwrap().allocated(), [true, false, false]);
}

#[test]
fn b8_observer_consumes_only_coordinates_and_produces_no_rows() {
    let mut worker = supplement::observer();
    let samples = vec![0.; 180000];
    let utc = utc();
    let result = thread::scope(|s| {
        let start = Instant::now();
        let (job, hints) =
            runtime::launch_n50(s, Some(&mut worker), &utc, &samples, start, true, None);
        hints
            .unwrap()
            .try_send(vec![
                CandidateHint {
                    frequency: 1234.,
                    dt: 0.3,
                };
                2048
            ])
            .unwrap();
        job.unwrap().finish(start)
    });
    assert_eq!(
        (result.status, result.hints, result.rows.len()),
        ("ok", 2048, 0)
    );
}

#[test]
fn b8_history_contiguous_midnight_reopen_gap_and_backward_seek() {
    let samples = vec![0.; 180000];
    let mut session = Hybrid::new(only_plus());
    session.register_supplement(branch(Behavior::Counter));
    for (seconds, reset, count) in [
        (0, false, 1),
        (15, false, 2),
        (15, true, 1),
        (45, true, 1),
        (30, true, 1),
        (45, false, 2),
    ] {
        let time = utc().add_seconds(seconds);
        assert_eq!(session.open_slot(&time), reset);
        let result = thread::scope(|s| {
            let start = Instant::now();
            let (job, _) = runtime::launch_n50(
                s,
                session.supplement.as_mut(),
                &time,
                &samples,
                start,
                false,
                None,
            );
            job.unwrap().finish(start)
        });
        assert_eq!(result.rows[0].freq, 1100. + f64::from(count));
    }
}

#[test]
fn b8_cancelled_supplement_resets_only_its_next_private_history() {
    let samples = vec![0.; 180000];
    let mut worker = branch(Behavior::Counter);
    let handle = runtime::cancellation(&worker);
    for (offset, cancel, expected) in [
        (0, false, 1.),
        (15, true, 0.),
        (30, false, 1.),
        (45, false, 2.),
    ] {
        let time = utc().add_seconds(offset);
        let result = thread::scope(|s| {
            let start = Instant::now();
            let (job, _) =
                runtime::launch_n50(s, Some(&mut worker), &time, &samples, start, false, None);
            if cancel {
                handle.cancel();
            }
            job.unwrap().finish(start)
        });
        if cancel {
            assert_eq!(result.status, "cancelled");
            assert!(result.rows.is_empty());
        } else {
            assert_eq!(result.rows[0].freq, 1100. + expected);
        }
    }
}

#[test]
fn b8_residual_only_accepts_unaided_native_seeds_without_jtdx() {
    use crate::stream::session::{StreamDecodeProvenance::*, StreamDecodedWithProvenance};
    let mut p = only_plus();
    p.branches.graph = true;
    p.branches.residual = true;
    let mut partners = Partners::new(p).unwrap();
    assert_eq!(partners.allocated(), [false, false, false]);
    let (feed, rx) = mpsc::channel();
    let (tx, outputs) = mpsc::channel();
    let (seeds, accepted) = mpsc::channel();
    for (i, provenance) in [
        Regular,
        A8List,
        Unknown,
        CandidateRetry,
        PlusCompatibility,
        ApMask,
    ]
    .into_iter()
    .enumerate()
    {
        let decode = row(1000. + i as f64 * 100., "base");
        feed.send(Notice::Plus(
            StreamDecodedWithProvenance { decode, provenance },
            false,
        ))
        .unwrap();
    }
    feed.send(Notice::Sealed).unwrap();
    let result = partners.run(
        &utc(),
        &[],
        Some((feed, rx)),
        tx,
        Instant::now(),
        None,
        Some(seeds),
        None,
        &crate::native::Slot::default(),
    );
    let rows = accepted.recv().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].freq, 1000.);
    assert!(partners.take_snapshot().is_none());
    assert_eq!(outputs.try_iter().count(), 0);
    assert!(result.get("j_ms").is_none() && result.get("agc_ms").is_none());
    assert!(result.get("exp").is_none() && result.get("field").is_none());
}

#[test]
fn b8_hint_snapshot_is_ordered_and_does_not_require_an_active_reader() {
    use std::sync::atomic::AtomicBool;
    let (tx, rx) = mpsc::sync_channel(1);
    let count = 3000usize;
    tx.try_send(
        (0..count)
            .map(|i| CandidateHint {
                frequency: 200. + i as f64 * 0.1,
                dt: 0.125,
            })
            .collect(),
    )
    .unwrap();
    let stamp = utc();
    let stop = AtomicBool::new(false);
    let mut input = Input {
        dx: None,
        utc: &stamp,
        samples: &[],
        deadline: Instant::now() + Duration::from_secs(1),
        cancel: &stop,
        feed: None,
        exchange: None,
        hints: Some(rx),
        received: 0,
        ready: None,
        trace: None,
    };
    let batch = input.take_hints().unwrap();
    assert_eq!(input.received, count);
    for (i, p) in batch.iter().enumerate() {
        assert_eq!((p.frequency, p.dt), (200. + i as f64 * 0.1, 0.125));
    }
    assert!(input.take_hints().is_none());
    assert!(matches!(
        tx.try_send(vec![]),
        Err(mpsc::TrySendError::Disconnected(_))
    ));
}

struct LiveMock {
    queued: mpsc::Sender<()>,
    released: Arc<AtomicBool>,
    mode: &'static str,
}

impl Session for LiveMock {
    fn receive(&mut self, input: &mut Input<'_>) -> Result<Vec<StreamDecodedMessage>, String> {
        input.emit(row(900., "base"));
        input.emit(row(1500., "extra"));
        self.queued.send(()).unwrap();
        // Progress requires the first unique NN callback. A join-before-drain
        // implementation times out and fails the test instead of deadlocking.
        while !self.released.load(Ordering::Acquire) {
            match input.stopped() {
                Some("cancelled") => return Ok(vec![]),
                Some(_) => return Err("missing live callback".into()),
                None => thread::sleep(Duration::from_millis(1)),
            }
        }
        match self.mode {
            "error" => return Err("private fault after callback".into()),
            "panic" => panic!("private panic after callback"),
            _ => {}
        }
        let mut second = row(1700., "second");
        second.itone[11] = 0;
        input.emit(second);
        input.emit(row(1550., "extra"));
        Ok(vec![])
    }
}

#[test]
fn b9_base_first_then_live_nn_before_join_with_private_faults() {
    let time = utc();
    let samples = vec![0.; 180000];
    for mode in ["ok", "error", "panic", "cancelled"] {
        let (sent, arrived) = mpsc::channel();
        let released = Arc::new(AtomicBool::new(false));
        let observed = released.clone();
        let mut worker = Supplement::new("NN", Duration::from_secs(2), false, move || LiveMock {
            queued: sent.clone(),
            released: observed.clone(),
            mode,
        })
        .streaming();
        let handle = runtime::cancellation(&worker);
        let mut events = vec![];
        let report = thread::scope(|s| {
            let start = Instant::now();
            let (job, _) =
                runtime::launch_n50(s, Some(&mut worker), &time, &samples, start, true, None);
            arrived.recv_timeout(Duration::from_secs(3)).unwrap();
            let (tx, rx) = mpsc::channel();
            tx.send(base()).unwrap();
            drop(tx);
            Gate::default()
                .drain(rx, job, start, 0., &mut |event| {
                    if mode == "cancelled" {
                        handle.cancel();
                    }
                    if event.via == "supplement/NN" && !event.duplicate {
                        released.store(true, Ordering::Release);
                    }
                    events.push(event);
                })
                .unwrap()
        });
        assert_eq!(report["status"], mode);
        assert_eq!(events[0].via, "n50/Regular");
        assert!(!events[0].duplicate);
        if mode == "cancelled" {
            assert_eq!(events.len(), 1);
            assert_eq!(report["rows"], 0);
            assert!(report["last_publish_ms"].is_null());
            continue;
        }
        assert_eq!(report["rows"], if mode == "ok" { 4 } else { 2 });
        assert_eq!(report["accepted"], if mode == "ok" { 2 } else { 1 });
        assert_eq!(report["duplicates"], report["accepted"]);
        assert_eq!(events[1].via, "supplement/NN");
        assert!(events[1].duplicate);
        assert_eq!(events[2].m.msg, "extra");
        assert!(!events[2].duplicate);
        assert!(report["ready_ms"][1].as_f64().unwrap() <= report["open_ms"].as_f64().unwrap());
        assert_eq!(report["publish_ms"], events[2].at);
        assert!(events[2].at <= report["finish_ms"].as_f64().unwrap());
        if mode == "ok" {
            assert_eq!(events[3].m.msg, "second");
            assert!(events[4].duplicate);
            assert_eq!(report["last_publish_ms"], events[3].at);
        } else {
            assert_eq!(report["last_publish_ms"], events[2].at);
        }
    }
}

#[test]
fn b9_stream_soft_deadline_keeps_callbacks_and_private_history() {
    struct Counter(u32);
    impl Session for Counter {
        fn receive(&mut self, input: &mut Input<'_>) -> Result<Vec<StreamDecodedMessage>, String> {
            self.0 += 1;
            // Simulate an in-flight stage crossing its deadline without sleeping.
            input.deadline = Instant::now();
            input.emit(row(1100. + f64::from(self.0), "extra"));
            Ok(vec![])
        }
    }
    let mut worker =
        Supplement::new("NN", Duration::from_secs(2), false, || Counter(0)).streaming();
    for index in [1, 2] {
        let time = utc().add_seconds((index - 1) * 15);
        let mut published = vec![];
        let report = thread::scope(|s| {
            let start = Instant::now();
            let (job, _) =
                runtime::launch_n50(s, Some(&mut worker), &time, &[], start, false, None);
            let (tx, rx) = mpsc::channel();
            drop(tx);
            Gate::default()
                .drain(rx, job, start, 0., &mut |e| published.push(e.m.freq))
                .unwrap()
        });
        assert_eq!(report["status"], "ok");
        assert_eq!(report["over_budget"], true);
        assert_eq!(published, [1100. + index as f64]);
    }
}

#[test]
fn b10_live_tail_does_not_block_nn_or_steal_queued_primary() {
    let time = utc();
    let samples = vec![0.; 180000];
    let (sent, arrived) = mpsc::channel();
    let released = Arc::new(AtomicBool::new(false));
    let observed = released.clone();
    let mut worker = Supplement::new("NN", Duration::from_secs(2), false, move || LiveMock {
        queued: sent.clone(),
        released: observed.clone(),
        mode: "ok",
    })
    .streaming();
    let mut events = vec![];
    let stats = thread::scope(|s| {
        let start = Instant::now();
        let (job, _) =
            runtime::launch_n50(s, Some(&mut worker), &time, &samples, start, true, None);
        arrived.recv_timeout(Duration::from_secs(2)).unwrap();
        let (lease, sealed) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let (go, ready) = mpsc::channel();
        s.spawn(move || {
            tx.send(base()).unwrap();
            drop(lease);
            ready.recv_timeout(Duration::from_secs(2)).unwrap();
            let mut late = base();
            late.via = "exp/polar".into();
            late.m = row(2100., "tail");
            late.m.itone[12] = 0;
            tx.send(late).unwrap();
        });
        Gate::default()
            .drain_priority(
                rx,
                job,
                start,
                0.,
                &mut |e| {
                    if e.m.msg == "extra" && !e.duplicate {
                        go.send(()).unwrap();
                        released.store(true, Ordering::Release);
                    }
                    events.push(e);
                },
                Some(sealed),
            )
            .unwrap()
    });
    assert_eq!(stats["accepted"], 2);
    assert_eq!(stats["duplicates"], 2);
    assert_eq!(events[0].via, "n50/Regular");
    assert_eq!(events.iter().filter(|e| !e.duplicate).count(), 4);
    assert!(events.iter().any(|e| e.m.msg == "tail" && !e.duplicate));
    assert!(stats["publish_ms"].as_f64().unwrap() <= stats["ordinary_end_ms"].as_f64().unwrap());
}

#[test]
fn b17_plus_absent_has_no_pending_inputs_or_priority_owner() {
    let mut value = json!(Plan::default());
    assert_eq!(value["runtime"].get("plus"), None);
    value["branches"]["plus"] = json!(false);
    for name in ["field", "sic", "exp", "residual"] {
        value["branches"][name] = json!(false);
    }
    value["runtime"]["native_a7"] = json!(false);
    let plan = Plan::parse(&value.to_string()).unwrap();
    let execution = plan.execution().unwrap();
    assert!(execution.plus_stages().is_none());
    assert!(!execution.may_publish(Task::Plus));
    assert!(!execution.holds_priority(Task::Plus));
    assert!(!execution.native_exchange());
    assert!(!execution.may_seed(Task::Plus));
    assert!(plan.topology()["native_owner"].is_null());
    for path in [
        "/branches/field",
        "/branches/exp",
        "/branches/sic",
        "/branches/residual",
        "/runtime/native_a7",
    ] {
        let mut bad = value.clone();
        *bad.pointer_mut(path).unwrap() = json!(true);
        assert!(Plan::parse(&bad.to_string()).is_err(), "{path}");
    }
    value["runtime"]["plus"] = json!({"ap":false});
    assert!(Plan::parse(&value.to_string()).is_err());
    value["branches"]["plus"] = json!(true);
    assert!(Plan::parse(&value.to_string()).is_ok());
    value["runtime"]["plus"]["typo"] = json!(false);
    assert!(Plan::parse(&value.to_string()).is_err());
}

#[test]
fn b17_no_plus_keeps_n50_origin_and_does_not_recreate_history_on_gap() {
    // A silent assembly isolates the clock and channel lifetimes without
    // executing any production decoder or reading calibration files.
    let mut plan = Plan::default();
    plan.branches.plus = false;
    plan.branches.sic = false;
    plan.branches.jtdx = false;
    plan.branches.agc = false;
    plan.branches.field = false;
    plan.branches.exp = false;
    plan.branches.graph = false;
    plan.branches.residual = false;
    plan.runtime.native_a7 = false;
    let mut session = Hybrid::new(plan);
    let audio = vec![0.; 180_000];
    for (seconds, reset) in [(0, false), (15, false), (45, true)] {
        let (n41, n47, end, stats) = session.run(&utc().add_seconds(seconds), &audio, |_| {
            panic!("unexpected event")
        });
        assert!(session.stages.is_none());
        assert_eq!((n41, n47), (0., 0.));
        assert!(end.is_finite() && end >= 0.);
        assert_eq!(stats["lag_ms"], 0.);
        assert_eq!(stats["plus_cpu_ms"], 0.);
        assert_eq!(stats["history_reset"], reset);
        for stage in ["base", "retry", "older", "repeat"] {
            assert_eq!(stats["timings"][stage], 0.);
        }
    }
}
