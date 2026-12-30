use std::io::BufReader;
use std::process::Command;

use ft8rs::{SlotTimestamp, StreamDecodedMessage};

use crate::protocol::DecodeRecord;

use super::ipc::{event, read_frame, response, write_frame};
use super::*;
use ft8rs::stream::session::StreamDecodeProvenance;

const HANG_RECOVERY_ROWS: [StreamDecodeProvenance; 5] = [
    StreamDecodeProvenance::Unknown,
    StreamDecodeProvenance::CooperativeRecovery,
    StreamDecodeProvenance::PlusCompatibility,
    StreamDecodeProvenance::CandidateRetry,
    StreamDecodeProvenance::Experiment,
];

#[test]
fn dx_ipc_keeps_all_updates_separate_from_the_raw_decode_count() {
    use crate::events::GuiEvents;
    use ft8rs::stream::profile::{DxSignal, DxStatus, DxUpdate};
    let config = StreamDecodeConfig {
        profile: DecodeProfile::Dx,
        hiscall: Some("VP8CC".into()),
        ..Default::default()
    };
    let time = SlotTimestamp::parse("261030_120000").unwrap();
    let mut delivery = SlotDelivery::default();
    let mut history = WorkerHistory::default();
    let (tx, rx) = mpsc::channel();
    let states = [
        Some(DxStatus::Trace),
        Some(DxStatus::Weak),
        Some(DxStatus::Formal),
        None,
    ];
    for status in states {
        let event = EngineEvent::DxUpdate {
            timestamp: time.clone(),
            update: DxUpdate {
                target: "VP8CC".into(),
                mycall: "W3XYZ".into(),
                tx_parity: Some(1),
                grid: None,
                signal: status.map(|status| DxSignal {
                    id: 3,
                    status,
                    freq: 512.5,
                    dt: 0.125,
                    snr: (status == DxStatus::Formal).then_some(-14.),
                    text: if status == DxStatus::Trace {
                        String::new()
                    } else {
                        "W3XYZ VP8CC -04".into()
                    },
                    provenance: StreamDecodeProvenance::Experiment,
                    itone: [7; 79],
                    hash_bits: None,
                    identity_conflict: false,
                }),
            },
        };
        let mut frame = Vec::new();
        write_frame(&mut frame, &response(event).unwrap()).unwrap();
        let restored = read_frame(&mut frame.as_slice()).unwrap().unwrap();
        delivery
            .forward(restored, &mut history, &config, &tx)
            .unwrap();
    }
    delivery
        .forward(
            Response::SlotComplete {
                timestamp: time.format(),
                count: 42,
            },
            &mut history,
            &config,
            &tx,
        )
        .unwrap();
    let mailbox = GuiEvents::default();
    for event in rx.try_iter() {
        mailbox.send(event);
    }
    for status in states {
        let Some(EngineEvent::DxUpdate { timestamp, update }) = mailbox.try_recv() else {
            panic!("a DX row or the slot closure was lost");
        };
        assert_eq!(timestamp, time);
        assert_eq!(update.target, "VP8CC");
        assert_eq!(update.signal.as_ref().map(|r| r.status), status);
        if let Some(signal) = update.signal {
            assert_eq!(signal.id, 3);
            assert_eq!(signal.itone, [7; 79]);
        }
    }
    assert!(matches!(
        mailbox.try_recv(),
        Some(EngineEvent::SlotComplete { count: 0, .. })
    ));
    assert!(mailbox.try_recv().is_none());
}

#[test]
fn expired_dx_work_still_closes_one_slot_without_publishing_a_row() {
    let (tx, rx) = mpsc::channel();
    let (events, output) = mpsc::channel();
    let mut command = stage("261030_120000", SlotStage::N41, vec![]);
    if let DecodeCmd::Stage { submitted, .. } = &mut command {
        *submitted = Instant::now() - Duration::from_secs(1);
    }
    tx.send(command).unwrap();
    tx.send(DecodeCmd::Stop).unwrap();
    supervise(
        StreamDecodeConfig {
            profile: DecodeProfile::Dx,
            hiscall: Some("VP8CC".into()),
            ..Default::default()
        },
        rx,
        events,
        || panic!("expired DX work must not launch a decoder"),
        Duration::from_millis(100),
    );
    assert!(
        matches!(output.try_recv(), Ok(EngineEvent::DxUpdate { update, .. })
        if update.target == "VP8CC" && update.signal.is_none())
    );
    assert!(matches!(
        output.try_recv(),
        Ok(EngineEvent::SlotComplete { count: 0, .. })
    ));
    assert!(output.try_recv().is_err());
}

#[test]
fn hybrid_supplemental_rows_are_displayed_without_seeding_a7() {
    let config = StreamDecodeConfig {
        profile: DecodeProfile::Hybrid,
        ..Default::default()
    };
    let mut delivery = SlotDelivery::default();
    let mut history = WorkerHistory::default();
    let (events, received) = mpsc::channel();
    let timestamp = SlotTimestamp::parse("261030_120000").unwrap();
    for (message, provenance) in [
        ("CQ K1ABC FN42", StreamDecodeProvenance::Unknown),
        ("CQ W9XYZ EN50", StreamDecodeProvenance::CandidateRetry),
        ("CQ W1AW FN31", StreamDecodeProvenance::PlusCompatibility),
        ("CQ N0CAL EM48", StreamDecodeProvenance::CooperativeRecovery),
        ("CQ K7ABC CN87", StreamDecodeProvenance::Experiment),
        ("CQ K8JAP KL45", StreamDecodeProvenance::Neural),
    ] {
        delivery
            .forward(
                Response::Decode {
                    mode: ft8rs::DecodeMode::Ft8,
                    timestamp: timestamp.format(),
                    freq: 1_200.0,
                    dt: 0.2,
                    snr: -18.0,
                    sync: 1.0,
                    message: message.into(),
                    tones: vec![0; 79],
                    provenance,
                    stage: DecodeStage::Final,
                },
                &mut history,
                &config,
                &events,
            )
            .unwrap();
        assert!(matches!(
            received.try_recv().unwrap(),
            EngineEvent::Decode(record) if record.provenance == provenance
        ));
    }
    let snapshot = ron::to_string(history.a7_for_slot(&timestamp)).unwrap();
    assert!(snapshot.contains("CQ K1ABC FN42"));
    for call in ["W9XYZ", "W1AW", "N0CAL", "K7ABC", "K8JAP"] {
        assert!(!snapshot.contains(call));
    }
}

fn fixture(mode: &str) -> Result<Worker, String> {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--ignored",
            "--exact",
            "worker::tests::worker_fixture",
            "--nocapture",
        ])
        .env("FT8RS_WORKER_TEST_FIXTURE", mode);
    Worker::start_command(command)
}

#[test]
#[ignore = "entry point for the subprocess fault fixtures"]
fn worker_fixture() {
    let Ok(mode) = std::env::var("FT8RS_WORKER_TEST_FIXTURE") else {
        return;
    };
    let mut input = BufReader::new(std::io::stdin());
    assert!(matches!(
        read_frame::<Request>(&mut input).unwrap(),
        Some(Request::Init(_))
    ));
    while let Some(Request::Stage {
        id,
        timestamp,
        stage,
        ..
    }) = read_frame(&mut input).unwrap()
    {
        write_frame(
            &mut std::io::stdout().lock(),
            &Response::Decode {
                mode: ft8rs::DecodeMode::Ft8,
                timestamp: timestamp.clone(),
                freq: if mode == "cumulative" && stage == SlotStage::N47 {
                    1150.0
                } else {
                    1137.0
                },
                dt: 2.4,
                snr: -8.0,
                sync: 1.0,
                message: "JA8IIK/P SV9GPV -18".into(),
                tones: vec![0; 79],
                provenance: ft8rs::stream::session::StreamDecodeProvenance::Regular,
                stage: DecodeStage::Final,
            },
        )
        .unwrap();
        if timestamp.ends_with("120000") && (mode != "cumulative" || stage == SlotStage::N50) {
            if mode == "hang-multi" {
                for (index, provenance) in HANG_RECOVERY_ROWS.into_iter().enumerate() {
                    write_frame(
                        &mut std::io::stdout().lock(),
                        &Response::Decode {
                            mode: ft8rs::DecodeMode::Ft8,
                            timestamp: timestamp.clone(),
                            freq: 1200.0 + 10.0 * index as f64,
                            dt: 0.1,
                            snr: -8.0,
                            sync: 1.0,
                            message: "CQ K1ABC FN42".into(),
                            tones: vec![0; 79],
                            provenance,
                            stage: DecodeStage::Final,
                        },
                    )
                    .unwrap();
                }
            }
            // An intentionally uncooperative CPU task. It can only stop
            // when its containing process is terminated by the watchdog.
            loop {
                std::hint::black_box(17_u64.wrapping_mul(31));
            }
        }
        if mode == "cumulative" {
            thread::sleep(Duration::from_millis(400));
        }
        if stage == SlotStage::N50 {
            write_frame(
                &mut std::io::stdout().lock(),
                &Response::SlotComplete {
                    timestamp,
                    count: 1,
                },
            )
            .unwrap();
        }
        write_frame(&mut std::io::stdout().lock(), &Response::Done(id)).unwrap();
    }
}

fn stage(time: &str, stage: SlotStage, samples: Vec<f32>) -> DecodeCmd {
    DecodeCmd::Stage {
        timestamp: SlotTimestamp::parse(time).unwrap(),
        stage,
        samples_12k: samples,
        submitted: Instant::now(),
        recovery_deadline: None,
        restore_a7: None,
        restore_jtdx: [None, None],
        supervised: false,
    }
}

#[test]
fn deadline_silently_kills_cpu_work_preserves_callbacks_and_recovers_next_slot() {
    let (tx, rx) = mpsc::channel();
    let (events, results) = mpsc::channel();
    let thread = thread::spawn(move || {
        supervise(
            StreamDecodeConfig::default(),
            rx,
            events,
            || fixture("hang-multi"),
            Duration::from_millis(700),
        )
    });
    let start = Instant::now();
    tx.send(stage("261030_120000", SlotStage::N50, vec![0.0; 32]))
        .unwrap();
    let mut decoded = Vec::new();
    loop {
        match results.recv_timeout(Duration::from_secs(3)).unwrap() {
            EngineEvent::Decode(record) => decoded.push(record.provenance),
            EngineEvent::Error(message) => {
                panic!("normal deadline must not show a GUI error: {message}");
            }
            EngineEvent::SlotComplete { count, .. } => {
                assert_eq!(count, 1 + HANG_RECOVERY_ROWS.len());
                break;
            }
            _ => {}
        }
    }
    assert_eq!(decoded[0], StreamDecodeProvenance::Regular);
    assert_eq!(decoded[1..], HANG_RECOVERY_ROWS);
    assert!(start.elapsed() < Duration::from_secs(2));
    tx.send(stage("261030_120015", SlotStage::N50, vec![0.0; 32]))
        .unwrap();
    loop {
        match results.recv_timeout(Duration::from_secs(3)).unwrap() {
            EngineEvent::Decode(record) => assert_eq!(record.timestamp.format_time(), "120015"),
            EngineEvent::SlotComplete { timestamp, .. } => {
                assert_eq!(timestamp.format_time(), "120015");
                break;
            }
            EngineEvent::Error(message) => panic!("next slot failed: {message}"),
            _ => {}
        }
    }
    tx.send(DecodeCmd::Stop).unwrap();
    thread.join().unwrap();
}

#[test]
fn stop_preempts_an_uncooperative_decoder() {
    let (tx, rx) = mpsc::channel();
    let (events, results) = mpsc::channel();
    let thread = thread::spawn(move || {
        supervise(
            StreamDecodeConfig::default(),
            rx,
            events,
            || fixture("hang"),
            LIVE_BUDGET,
        )
    });
    tx.send(stage("261030_120000", SlotStage::N50, vec![0.0; 32]))
        .unwrap();
    assert!(matches!(
        results.recv_timeout(Duration::from_secs(3)).unwrap(),
        EngineEvent::Decode(_)
    ));
    let start = Instant::now();
    tx.send(DecodeCmd::Stop).unwrap();
    thread.join().unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn budget_is_cumulative_across_early_and_final_stages() {
    let (tx, rx) = mpsc::channel();
    let (events, results) = mpsc::channel();
    let thread = thread::spawn(move || {
        supervise(
            StreamDecodeConfig::default(),
            rx,
            events,
            || fixture("cumulative"),
            Duration::from_millis(1200),
        )
    });
    for kind in [SlotStage::N41, SlotStage::N47] {
        tx.send(stage("261030_120000", kind, vec![0.0; 32]))
            .unwrap();
        assert!(matches!(
            results.recv_timeout(Duration::from_secs(3)).unwrap(),
            EngineEvent::Decode(_)
        ));
        // Each fake stage works for 400 ms. Submit the next capture stage
        // only after the previous one has finished, excluding queue age.
        thread::sleep(Duration::from_millis(450));
    }
    let final_start = Instant::now();
    tx.send(stage("261030_120000", SlotStage::N50, vec![0.0; 32]))
        .unwrap();
    loop {
        match results.recv_timeout(Duration::from_secs(3)).unwrap() {
            EngineEvent::SlotComplete { .. } => break,
            EngineEvent::Error(message) => {
                panic!("cumulative deadline must be silent: {message}")
            }
            _ => {}
        }
    }
    assert!(
        final_start.elapsed() < Duration::from_millis(800),
        "early-stage work must reduce the final-stage budget"
    );
    tx.send(DecodeCmd::Stop).unwrap();
    thread.join().unwrap();
}

#[test]
fn expired_queued_slots_are_skipped_without_spawning_native_work() {
    let (tx, rx) = mpsc::channel();
    let (events, results) = mpsc::channel();
    tx.send(DecodeCmd::Stage {
        timestamp: SlotTimestamp::parse("261030_120000").unwrap(),
        stage: SlotStage::N41,
        samples_12k: vec![],
        submitted: Instant::now() - Duration::from_secs(2),
        recovery_deadline: None,
        restore_a7: None,
        restore_jtdx: [None, None],
        supervised: false,
    })
    .unwrap();
    tx.send(DecodeCmd::Stop).unwrap();
    supervise(
        StreamDecodeConfig::default(),
        rx,
        events,
        || panic!("expired work must not start a child"),
        Duration::from_millis(100),
    );
    let results: Vec<_> = results.try_iter().collect();
    assert!(!results
        .iter()
        .any(|event| matches!(event, EngineEvent::Error(_))));
    assert!(results
        .iter()
        .any(|event| matches!(event, EngineEvent::SlotComplete { count: 0, .. })));
}

#[test]
fn actual_worker_failures_still_reach_the_gui() {
    let (tx, rx) = mpsc::channel();
    let (events, results) = mpsc::channel();
    tx.send(stage("261030_120000", SlotStage::N50, vec![]))
        .unwrap();
    tx.send(DecodeCmd::Stop).unwrap();
    supervise(
        StreamDecodeConfig::default(),
        rx,
        events,
        || Err("could not start decoder worker".into()),
        LIVE_BUDGET,
    );
    assert!(results.try_iter().any(|event| matches!(event,
        EngineEvent::Error(message) if message == "could not start decoder worker")));
}

#[test]
fn ipc_roundtrip_preserves_every_config_and_decode_field() {
    let config = StreamDecodeConfig {
        hybrid_experiment: true,
        mycall: Some("BG5ATV".into()),
        nfa: 201.123456789,
        nfb: 2999.123456789,
        ..Default::default()
    };
    let mut frame = Vec::new();
    write_frame(&mut frame, &Request::Init(config.clone())).unwrap();
    let Some(Request::Init(restored)) = read_frame(&mut std::io::Cursor::new(frame)).unwrap()
    else {
        panic!("wrong frame");
    };
    assert_eq!(format!("{config:?}"), format!("{restored:?}"));
    let record = DecodeRecord {
        mode: ft8rs::DecodeMode::Ft8,
        timestamp: SlotTimestamp::parse("261030_120000").unwrap(),
        row: StreamDecodedMessage {
            freq: 1000.1234567890123,
            dt: -0.1234567890123,
            snr: -20.1234567890123,
            sync: 0.1234567890123,
            msg: "CQ K1ABC FN42".into(),
            itone: [7; 79],
        },
        provenance: ft8rs::stream::session::StreamDecodeProvenance::Experiment,
        stage: DecodeStage::Final,
    };
    let expected = format!("{record:?}");
    let mut frame = Vec::new();
    write_frame(&mut frame, &response(EngineEvent::Decode(record)).unwrap()).unwrap();
    let restored: Response = read_frame(&mut std::io::Cursor::new(frame))
        .unwrap()
        .unwrap();
    let Some(EngineEvent::Decode(restored)) = event(restored).unwrap() else {
        panic!("wrong event");
    };
    assert_eq!(expected, format!("{restored:?}"));
}

#[test]
fn ft8_hybrid_shows_first_frequency_and_counts_one_even_when_stronger_arrives_later() {
    let timestamp = SlotTimestamp::parse("261030_120000").unwrap();
    let mut tones = vec![1; 79];
    for j in [0, 36, 72] {
        tones[j..j + 7].copy_from_slice(&[3, 1, 4, 0, 6, 5, 2]);
    }
    for (mode, profile, expected) in [
        (ft8rs::DecodeMode::Ft8, DecodeProfile::Hybrid, 1),
        (ft8rs::DecodeMode::Ft8, DecodeProfile::WsjtxPlus, 2),
        (ft8rs::DecodeMode::Ft4, DecodeProfile::Hybrid, 2),
    ] {
        let config = StreamDecodeConfig {
            mode,
            profile,
            ..Default::default()
        };
        let mut delivery = SlotDelivery::default();
        let mut history = WorkerHistory::default();
        let (events, received) = mpsc::channel();
        for (freq, dt, snr, stage, provenance) in [
            (
                1250.,
                0.,
                -17.,
                DecodeStage::Early,
                StreamDecodeProvenance::Unknown,
            ),
            (
                1000.,
                0.2,
                8.,
                DecodeStage::Final,
                StreamDecodeProvenance::Experiment,
            ),
            // Still a near-frequency match for the hidden second carrier.
            (
                1000.,
                0.4,
                9.,
                DecodeStage::Final,
                StreamDecodeProvenance::Neural,
            ),
        ] {
            delivery
                .forward(
                    Response::Decode {
                        mode,
                        timestamp: timestamp.format(),
                        freq,
                        dt,
                        snr,
                        sync: 1.,
                        message: "CQ K1ABC FN42".into(),
                        tones: tones.clone(),
                        provenance,
                        stage,
                    },
                    &mut history,
                    &config,
                    &events,
                )
                .unwrap();
            if freq == 1250. {
                assert!(
                    matches!(received.try_recv(),Ok(EngineEvent::Decode(r)) if r.row.freq==freq)
                );
            }
        }
        assert_eq!(delivery.rows.len(), expected);
        assert_eq!(delivery.rows[0].freq, 1250.);
        if expected == 2 {
            assert!(matches!(received.try_recv(),Ok(EngineEvent::Decode(r)) if r.row.freq==1000.));
        }
        delivery
            .forward(
                Response::SlotComplete {
                    timestamp: timestamp.format(),
                    count: 2,
                },
                &mut history,
                &config,
                &events,
            )
            .unwrap();
        assert!(
            matches!(received.try_recv(),Ok(EngineEvent::SlotComplete{count,..}) if count==expected)
        );
        assert!(received.try_recv().is_err());
    }
}
