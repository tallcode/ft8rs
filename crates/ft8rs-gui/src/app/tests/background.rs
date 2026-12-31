//! The presentation thread must drain its mailboxes without any WebView.
use super::super::*;
use super::headless_app;
use crate::wsjtx_udp::{ExternalDecode, UdpIn};
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn hidden_window_keeps_receiving_without_any_frontend() {
    let mut app = headless_app();
    let (udp, sender) = UdpIn::test_mailbox();
    app.udp_in = Some(udp);

    // More events than the screenshot's 256,676 lost rows, over 2,577 ticks.
    // All timestamps are within the nearest-day UDP resolution window.
    const TICKS: u64 = 2577;
    const PER_TICK: usize = 100;
    const RETAINED: usize = 20_000;
    let current_slot = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 15;
    for tick in 0..TICKS {
        let slot = current_slot - TICKS + tick;
        for index in 0..PER_TICK {
            sender
                .try_send((
                    Instant::now(),
                    ExternalDecode {
                        mode: ft8rs::DecodeMode::Ft8,
                        ms_since_midnight: (slot % 5760 * 15_000) as u32,
                        snr: -10,
                        dt: 0.0,
                        freq: 1000 + index as u32 * 10,
                        message: "CQ K1ABC FN42".into(),
                    },
                ))
                .expect("hidden-window reception must not fill the mailbox");
        }
        let expected = ((tick as usize + 1) * PER_TICK).min(RETAINED);
        for attempt in 0..100 {
            app.tick();
            let rows = app.decode_log.rows();
            if rows.len() == expected
                && rows
                    .back()
                    .is_some_and(|row| row.slot.utc_slot == slot && row.freq == 1990.0)
            {
                break;
            }
            assert!(attempt < 99, "decode mailbox did not drain while hidden");
        }
        assert!(app.error.is_none());
    }
    assert!(app.udp_in.as_ref().unwrap().try_recv_timed().is_none());
    let rows = app.decode_log.rows();
    assert_eq!(rows.len(), RETAINED);
    assert_eq!(rows.front().unwrap().slot.utc_slot, current_slot - 200);
    assert_eq!(rows.back().unwrap().slot.utc_slot, current_slot - 1);

    // A reconnected window receives the entire retained history once.
    let patch = app.table_update(true).unwrap();
    assert_eq!(patch["patch"]["rows"].as_array().unwrap().len(), RETAINED);
    assert!(app.table_update(false).is_none());
    assert_eq!(app.decode_log.rows().len(), RETAINED);
    assert!(app.error.is_none());
}

#[test]
fn hidden_window_processes_engine_and_clock_worker_updates() {
    let mut app = headless_app();
    let (updates, receiver) = mpsc::channel();
    app.clock_sync = Some(receiver);
    updates
        .send(clock_sync::Update::Failed(clock_sync::Error::System(
            "test clock worker completed".into(),
        )))
        .unwrap();
    // Exercise the real engine mailbox without opening a capture device.
    let now = Instant::now();
    app.engine
        .send(EngineCommand::ClockAdjusted {
            started: now,
            completed: now,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        app.tick();
        if app.clock_segment == 1 && app.clock_sync.is_none() {
            break;
        }
        assert!(Instant::now() < deadline, "background workers not consumed");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(matches!(
        app.clock_status,
        Some(clock_sync::Update::Failed(clock_sync::Error::System(ref error)))
            if error == "test clock worker completed"
    ));
    assert!(app.clock_boundary.is_some());
}
