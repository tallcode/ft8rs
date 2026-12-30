//! Blocking CLI live monitoring and its in-process decode worker.
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use ft8rs::stream::profile::{DxUpdate, ProfileSlotState, ProfileStreamDecodeSession};
use ft8rs::stream::session::{DecodeProfile, StreamDecodeConfig, StreamDecodedWithProvenance};
use ft8rs::stream::{SlotTimestamp, StreamDecodeSession, StreamDecodedMessage};

use super::capture::{start_input_stream, AudioCapture, CaptureRecvError, InputChannel};
use super::slots::{PeriodAccumulator, SlotStage};
use super::{capture_timeout, live_budget, recovery_headroom};

const CLI_STAGE_QUEUE_CAP: usize = 8;

const CAPTURE_POLL: Duration = Duration::from_millis(50);

#[derive(Clone, Debug)]
pub struct SoundcardDecodeOptions {
    pub device: Option<String>,
    pub channel: InputChannel,
    pub config: StreamDecodeConfig,
    pub max_slots: Option<usize>,
}

pub fn decode_soundcard_streaming_decodes<F, G>(
    options: SoundcardDecodeOptions,
    mut on_decode: F,
    on_slot_complete: G,
) -> Result<(), String>
where
    F: FnMut(SlotTimestamp, &StreamDecodedMessage) -> Result<(), String>,
    G: FnMut(SlotTimestamp, usize) -> Result<(), String>,
{
    decode_soundcard_streaming_tagged(
        options,
        |time, row| on_decode(time, &row.decode),
        on_slot_complete,
    )
}

pub fn decode_soundcard_streaming_tagged<F, G>(
    options: SoundcardDecodeOptions,
    on_decode: F,
    on_slot_complete: G,
) -> Result<(), String>
where
    F: FnMut(SlotTimestamp, &StreamDecodedWithProvenance) -> Result<(), String>,
    G: FnMut(SlotTimestamp, usize) -> Result<(), String>,
{
    decode_soundcard_streaming_tagged_with_dx(options, on_decode, on_slot_complete, |_, _| Ok(()))
}

/// Stream local DX changes on the caller's thread, separate from the
/// backward-compatible formal callback and its per-slot count.
pub fn decode_soundcard_streaming_tagged_with_dx<F, G, H>(
    options: SoundcardDecodeOptions,
    mut on_decode: F,
    mut on_slot_complete: G,
    mut on_dx: H,
) -> Result<(), String>
where
    F: FnMut(SlotTimestamp, &StreamDecodedWithProvenance) -> Result<(), String>,
    G: FnMut(SlotTimestamp, usize) -> Result<(), String>,
    H: FnMut(&SlotTimestamp, DxUpdate) -> Result<(), String>,
{
    if options.max_slots == Some(0) {
        return Err("max_slots must be at least 1".to_owned());
    }
    let AudioCapture {
        stream, rx, format, ..
    } = start_input_stream(options.device.as_deref(), options.channel)?;
    let sample_rate = format.sample_rate;
    let mode = options.config.mode;
    let (cmd_tx, event_rx) = start_decode_worker(options.config);

    // Feed each callback on the original UTC grid. If decoding falls behind,
    // fail explicitly rather than accumulate stale audio or skip partial stages.
    let mut acc = PeriodAccumulator::with_mode(sample_rate, mode);
    let mut slots_done = 0usize;
    let mut last_audio = Instant::now();
    loop {
        // Surface any decodes the worker has finished.
        for event in event_rx.try_iter() {
            handle_decode_event(event, &mut on_decode, &mut on_slot_complete, &mut on_dx)?;
        }

        let chunk = match rx.recv_timeout(CAPTURE_POLL) {
            Ok(block) => block,
            Err(CaptureRecvError::Timeout) if last_audio.elapsed() < capture_timeout(mode) => {
                continue
            }
            Err(CaptureRecvError::Timeout) => return Err("No audio received from input".to_owned()),
            Err(CaptureRecvError::Disconnected) => {
                return Err("Audio input disconnected".to_owned())
            }
            Err(CaptureRecvError::Failed(error)) => return Err(error),
        };
        last_audio = Instant::now();
        let out = acc.push(&chunk.samples, chunk.capture_ms);
        for (stage, timestamp, samples_12k) in out.stages {
            send_worker_command(&cmd_tx, worker_command(stage, timestamp, samples_12k))?;
        }
        if out.completed.is_some() {
            slots_done += 1;
            if options.max_slots.is_some_and(|max| slots_done >= max) {
                break;
            }
        }
    }

    // Flush the in-progress slot, then wait for the worker to drain and finish.
    for (stage, timestamp, samples_12k) in acc.flush().stages {
        send_worker_command(&cmd_tx, worker_command(stage, timestamp, samples_12k))?;
    }
    drop(stream);
    drop(cmd_tx);
    while let Ok(event) = event_rx.recv() {
        handle_decode_event(event, &mut on_decode, &mut on_slot_complete, &mut on_dx)?;
    }
    Ok(())
}

fn worker_command(
    stage: SlotStage,
    timestamp: SlotTimestamp,
    samples_12k: Vec<f32>,
) -> DecodeWorkerCommand {
    match stage {
        SlotStage::N41 => DecodeWorkerCommand::Nzhsym41 {
            timestamp,
            samples_12k,
        },
        SlotStage::N47 => DecodeWorkerCommand::Nzhsym47 {
            timestamp,
            samples_12k,
        },
        SlotStage::N50 => DecodeWorkerCommand::Nzhsym50 {
            timestamp,
            samples_12k,
        },
    }
}

enum DecodeWorkerCommand {
    Nzhsym41 {
        timestamp: SlotTimestamp,
        samples_12k: Vec<f32>,
    },
    Nzhsym47 {
        timestamp: SlotTimestamp,
        samples_12k: Vec<f32>,
    },
    Nzhsym50 {
        timestamp: SlotTimestamp,
        samples_12k: Vec<f32>,
    },
}

enum DecodeWorkerEvent {
    Decode {
        timestamp: SlotTimestamp,
        decode: StreamDecodedWithProvenance,
    },
    DxUpdate {
        timestamp: SlotTimestamp,
        update: DxUpdate,
    },
    SlotComplete {
        timestamp: SlotTimestamp,
        count: usize,
    },
    Error(String),
}

fn start_decode_worker(
    config: StreamDecodeConfig,
) -> (SyncSender<QueuedDecode>, Receiver<DecodeWorkerEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::sync_channel(CLI_STAGE_QUEUE_CAP);
    let (event_tx, event_rx) = mpsc::channel();
    thread::spawn(move || {
        if config.mode == ft8rs::DecodeMode::Ft4 || config.profile != DecodeProfile::Wsjtx {
            run_profile_worker(config, cmd_rx, event_tx);
            return;
        }
        let mode = config.mode;
        let mut decoder = StreamDecodeSession::new(config);
        let mut slot_state = None;
        while let Some(QueuedDecode { command, .. }) = next_decode_command(&cmd_rx, &event_tx, mode)
        {
            let result = match command {
                DecodeWorkerCommand::Nzhsym41 {
                    timestamp,
                    samples_12k,
                } => {
                    let mut state = decoder.start_slot_decode();
                    let event_tx = event_tx.clone();
                    let stage_result = decoder.decode_slot_nzhsym41_tagged(
                        Some(&timestamp),
                        &mut state,
                        &samples_12k,
                        |decode| {
                            event_tx
                                .send(DecodeWorkerEvent::Decode {
                                    timestamp: timestamp.clone(),
                                    decode: decode.clone(),
                                })
                                .map_err(|err| err.to_string())
                        },
                    );
                    if stage_result.is_ok() {
                        slot_state = Some(state);
                    }
                    stage_result.map(|_| None)
                }
                DecodeWorkerCommand::Nzhsym47 {
                    timestamp,
                    samples_12k,
                } => {
                    if let Some(state) = slot_state.as_mut() {
                        decoder.subtract_slot_nzhsym47(state, &samples_12k);
                        Ok(None)
                    } else {
                        Err(format!("{timestamp}: received nzhsym=47 before nzhsym=41"))
                    }
                }
                DecodeWorkerCommand::Nzhsym50 {
                    timestamp,
                    samples_12k,
                } => {
                    if let Some(state) = slot_state.take() {
                        let event_tx = event_tx.clone();
                        decoder
                            .decode_slot_nzhsym50_tagged(state, &samples_12k, |decode| {
                                event_tx
                                    .send(DecodeWorkerEvent::Decode {
                                        timestamp: timestamp.clone(),
                                        decode: decode.clone(),
                                    })
                                    .map_err(|err| err.to_string())
                            })
                            .map(|count| Some(DecodeWorkerEvent::SlotComplete { timestamp, count }))
                    } else {
                        Err(format!("{timestamp}: received nzhsym=50 before nzhsym=41"))
                    }
                }
            };

            match result {
                Ok(Some(event)) => {
                    if event_tx.send(event).is_err() {
                        break;
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    let _ = event_tx.send(DecodeWorkerEvent::Error(err));
                    break;
                }
            }
        }
    });
    (cmd_tx, event_rx)
}

fn run_profile_worker(
    mut config: StreamDecodeConfig,
    cmd_rx: Receiver<QueuedDecode>,
    event_tx: Sender<DecodeWorkerEvent>,
) {
    let mode = config.mode;
    let dx = config.profile == DecodeProfile::Dx;
    super::apply_dx_monitor_budget(&mut config);
    let mut decoder = ProfileStreamDecodeSession::new(config);
    if dx {
        let events = event_tx.clone();
        decoder.set_dx_observer(move |timestamp, update| {
            let _ = events.send(DecodeWorkerEvent::DxUpdate {
                timestamp: timestamp.clone(),
                update,
            });
        });
    }
    // Keep early FT8 rows and the same DX slot state through N50.
    let mut slot_state: Option<(ProfileSlotState, usize)> = None;
    let mut elapsed = Duration::ZERO;
    while let Some(QueuedDecode { command, queued_at }) =
        next_decode_command(&cmd_rx, &event_tx, mode)
    {
        let started = Instant::now();
        let result = match command {
            DecodeWorkerCommand::Nzhsym41 {
                timestamp,
                samples_12k,
            } => {
                elapsed = Duration::ZERO;
                let mut state = decoder.start_slot();
                let event_tx = event_tx.clone();
                match decoder.decode_slot_nzhsym41_streaming_with_provenance(
                    &timestamp,
                    &mut state,
                    &samples_12k,
                    |row| {
                        event_tx
                            .send(DecodeWorkerEvent::Decode {
                                timestamp: timestamp.clone(),
                                decode: row.clone(),
                            })
                            .map_err(|err| err.to_string())
                    },
                ) {
                    Ok(early_count) => {
                        slot_state = Some((state, early_count));
                        Ok(None)
                    }
                    Err(err) => Err(err),
                }
            }
            DecodeWorkerCommand::Nzhsym47 {
                timestamp: _,
                samples_12k,
            } => {
                if let Some((state, _)) = slot_state.as_mut() {
                    decoder.subtract_slot_nzhsym47(state, &samples_12k);
                }
                Ok(None)
            }
            DecodeWorkerCommand::Nzhsym50 {
                timestamp,
                samples_12k,
            } => {
                if let Some((state, _)) = slot_state.take() {
                    let event_tx = event_tx.clone();
                    decoder
                        .finish_slot_nzhsym50(
                            &timestamp,
                            state,
                            &samples_12k,
                            ft8rs::stream::profile::SlotRecovery {
                                deadline: if dx {
                                    Some(dx_deadline(queued_at, started, elapsed))
                                } else if mode == ft8rs::DecodeMode::Ft4 {
                                    Some(queued_at + live_budget(mode) - recovery_headroom(mode))
                                } else {
                                    None
                                },
                                ..Default::default()
                            },
                            |row| {
                                event_tx
                                    .send(DecodeWorkerEvent::Decode {
                                        timestamp: timestamp.clone(),
                                        decode: row.clone(),
                                    })
                                    .map_err(|err| err.to_string())
                            },
                        )
                        .map(|count| Some(DecodeWorkerEvent::SlotComplete { timestamp, count }))
                } else {
                    Ok(None)
                }
            }
        };

        elapsed += started.elapsed();
        match result {
            Ok(Some(event)) => {
                if event_tx.send(event).is_err() {
                    break;
                }
            }
            Ok(None) => {}
            Err(err) => {
                let _ = event_tx.send(DecodeWorkerEvent::Error(err));
                break;
            }
        }
    }
}

/// The in-process worker requests a cooperative deadline. Idle capture time
/// between stages is free. Previous DX work and N50 queue age both bound N50.
fn dx_deadline(queued_at: Instant, started: Instant, elapsed: Duration) -> Instant {
    let mode = ft8rs::DecodeMode::Ft8;
    let remaining = (live_budget(mode) - recovery_headroom(mode)).saturating_sub(elapsed);
    (started + remaining).min(queued_at + live_budget(mode) - recovery_headroom(mode))
}

struct QueuedDecode {
    command: DecodeWorkerCommand,
    queued_at: Instant,
}

fn send_worker_command(
    tx: &SyncSender<QueuedDecode>,
    command: DecodeWorkerCommand,
) -> Result<(), String> {
    tx.try_send(QueuedDecode {
        command,
        queued_at: Instant::now(),
    })
    .map_err(|error| match error {
        TrySendError::Full(_) => "Soundcard decode backlog full: 1 stage rejected".to_owned(),
        TrySendError::Disconnected(_) => "Soundcard decode worker stopped".to_owned(),
    })
}

fn next_decode_command(
    rx: &Receiver<QueuedDecode>,
    events: &Sender<DecodeWorkerEvent>,
    mode: ft8rs::DecodeMode,
) -> Option<QueuedDecode> {
    let queued = rx.recv().ok()?;
    if queued.queued_at.elapsed() >= live_budget(mode) {
        let _ = events.send(DecodeWorkerEvent::Error(format!(
            "Soundcard decode backlog exceeded {} seconds: 1 stage expired",
            live_budget(mode).as_secs()
        )));
        return None;
    }
    Some(queued)
}

fn handle_decode_event<F, G, H>(
    event: DecodeWorkerEvent,
    on_decode: &mut F,
    on_slot_complete: &mut G,
    on_dx: &mut H,
) -> Result<(), String>
where
    F: FnMut(SlotTimestamp, &StreamDecodedWithProvenance) -> Result<(), String>,
    G: FnMut(SlotTimestamp, usize) -> Result<(), String>,
    H: FnMut(&SlotTimestamp, DxUpdate) -> Result<(), String>,
{
    match event {
        DecodeWorkerEvent::Decode { timestamp, decode } => on_decode(timestamp, &decode),
        DecodeWorkerEvent::DxUpdate { timestamp, update } => on_dx(&timestamp, update),
        DecodeWorkerEvent::SlotComplete { timestamp, count } => on_slot_complete(timestamp, count),
        DecodeWorkerEvent::Error(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dx_live_deadline_accounts_for_staged_work_and_queue_age() {
        use super::*;
        let queued = Instant::now();
        let started = queued + Duration::from_millis(400);
        let deadline = |elapsed_ms| dx_deadline(queued, started, Duration::from_millis(elapsed_ms));
        assert_eq!(deadline(30), queued + Duration::from_millis(9750));
        assert_eq!(deadline(1500), started + Duration::from_millis(8250));
        assert_eq!(deadline(10000), started);
    }

    #[test]
    fn ft4_live_expiry_is_shorter_than_a_slot_and_accounts_for_queueing() {
        use super::*;
        use ft8rs::DecodeMode::{Ft4, Ft8};

        assert_eq!(capture_timeout(Ft4), Duration::from_millis(15500));
        assert_eq!(capture_timeout(Ft8), Duration::from_secs(23));
        assert_eq!(live_budget(Ft8), Duration::from_secs(10));
        assert_eq!(live_budget(Ft4), Duration::from_secs(5));
        assert_eq!(
            live_budget(Ft4) - recovery_headroom(Ft4),
            Duration::from_millis(4500)
        );
        let (tx, rx) = mpsc::sync_channel(2);
        let (events, errors) = mpsc::channel();
        let queued_at = Instant::now() - Duration::from_secs(6);
        for _ in 0..2 {
            assert!(tx
                .send(QueuedDecode {
                    queued_at,
                    command: worker_command(
                        SlotStage::N50,
                        SlotTimestamp::parse("120007.5").unwrap(),
                        vec![]
                    ),
                })
                .is_ok());
        }
        assert!(next_decode_command(&rx, &events, Ft4).is_none());
        assert!(
            matches!(errors.try_recv(),Ok(DecodeWorkerEvent::Error(msg)) if msg.contains("5 seconds"))
        );
        assert!(next_decode_command(&rx, &events, Ft8).is_some());
    }

    #[test]
    fn cli_stage_backlog_rejects_overflow_and_expires_before_decoding() {
        use super::*;
        let (tx, rx) = mpsc::sync_channel(1);
        let (events, received) = mpsc::channel();
        let command = || {
            worker_command(
                SlotStage::N41,
                SlotTimestamp::parse("120000").unwrap(),
                vec![],
            )
        };
        send_worker_command(&tx, command()).unwrap();
        assert_eq!(
            send_worker_command(&tx, command()).unwrap_err(),
            "Soundcard decode backlog full: 1 stage rejected"
        );
        assert!(next_decode_command(&rx, &events, ft8rs::DecodeMode::Ft8).is_some());
        assert!(tx
            .send(QueuedDecode {
                command: command(),
                queued_at: Instant::now() - live_budget(ft8rs::DecodeMode::Ft8),
            })
            .is_ok());
        assert!(next_decode_command(&rx, &events, ft8rs::DecodeMode::Ft8).is_none());
        assert!(matches!(
            received.try_recv(),
            Ok(DecodeWorkerEvent::Error(message)) if message.contains("1 stage expired")
        ));
    }
}
