//! Decode session and stage handling inside the supervised worker process.
use std::sync::mpsc::{Receiver, Sender};
use std::time::Instant;

use ft8rs::stream::profile::{
    A7Snapshot, JtdxRestore, ProfileSlotState, ProfileStreamDecodeSession, SlotRecovery,
};
use ft8rs::stream::session::{
    DecodeProfile, StreamDecodeConfig, StreamDecodeSession, StreamDecodedWithProvenance,
    StreamSlotDecodeState,
};
use ft8rs::SlotTimestamp;

use crate::protocol::{DecodeRecord, DecodeStage, DxContextSnapshot, EngineEvent, HisgridSource};
use crate::soundcard::SlotStage;

pub(crate) enum DecodeCmd {
    Stage {
        stage: SlotStage,
        timestamp: SlotTimestamp,
        samples_12k: Vec<f32>,
        submitted: Instant,
        recovery_deadline: Option<Instant>,
        restore_a7: Option<A7Snapshot>,
        restore_jtdx: [Option<JtdxRestore>; 2],
        supervised: bool,
    },
    /// Discard the supervisor's cached WSJT-X and JTDX checkpoints.
    InvalidateWorkerHistory,
    Barrier(Sender<()>),
    Reconfigure {
        config: StreamDecodeConfig,
        reset_dx_target: bool,
        reset_dx_operator: bool,
    },
    Stop,
}

/// WSJT-X retains its native staged session. All other profiles handle the
/// same capture stages through the profile facade.
#[expect(
    clippy::large_enum_variant,
    reason = "These long-lived sessions retain their existing inline ownership and construction"
)]
enum DecodeSession {
    Wsjtx(StreamDecodeSession),
    Profile(ProfileStreamDecodeSession),
}

fn build_session(config: &StreamDecodeConfig) -> DecodeSession {
    if config.mode == ft8rs::DecodeMode::Ft8 && config.profile == DecodeProfile::Wsjtx {
        DecodeSession::Wsjtx(StreamDecodeSession::new(config.clone()))
    } else {
        DecodeSession::Profile(ProfileStreamDecodeSession::new(config.clone()))
    }
}

fn observe_dx(session: &mut DecodeSession, events: &Sender<EngineEvent>) {
    if let DecodeSession::Profile(profile) = session {
        let tx = events.clone();
        profile.set_dx_observer(move |timestamp, update| {
            let _ = tx.send(EngineEvent::DxUpdate {
                timestamp: timestamp.clone(),
                update,
            });
        });
    }
}

/// Rebuild the decode session for a new config, carrying forward DX intel where
/// valid (dx → dx). wsjtx uses the staged session; everything else the unified
/// one. The DX carry-over honors the reconfig plan's reset flags.
fn reconfigure_session(
    old: DecodeSession,
    config: StreamDecodeConfig,
    reset_dx_target: bool,
    reset_dx_operator: bool,
) -> DecodeSession {
    if config.mode == ft8rs::DecodeMode::Ft8 && config.profile == DecodeProfile::Wsjtx {
        return DecodeSession::Wsjtx(StreamDecodeSession::new(config));
    }
    match old {
        DecodeSession::Profile(profile) => {
            DecodeSession::Profile(profile.reconfigure(config, reset_dx_target, reset_dx_operator))
        }
        DecodeSession::Wsjtx(_) => DecodeSession::Profile(ProfileStreamDecodeSession::new(config)),
    }
}

fn export_hash(session: &DecodeSession) -> Vec<String> {
    match session {
        DecodeSession::Wsjtx(s) => s.export_regular_hash_calls(),
        DecodeSession::Profile(p) => p.export_hash_calls(),
    }
}

fn import_hash(session: &mut DecodeSession, calls: &[String]) {
    match session {
        DecodeSession::Wsjtx(s) => s.import_hash_calls(calls),
        DecodeSession::Profile(p) => p.import_hash_calls(calls),
    }
}

fn map_dx_snapshot(snapshot: ft8rs::decode::dx::DxSnapshot) -> DxContextSnapshot {
    use ft8rs::decode::dx::HisgridSource as Core;
    let hisgrid_source = match snapshot.hisgrid_source {
        Core::None => None,
        Core::User => Some(HisgridSource::User),
        Core::Harvested => Some(HisgridSource::Harvested),
    };
    DxContextSnapshot {
        target: snapshot.target,
        foci: snapshot.foci,
        tx_parity: snapshot.tx_parity,
        hisgrid: snapshot.hisgrid,
        hisgrid_source,
        dt: snapshot.dt,
    }
}

fn send_record(
    mode: ft8rs::DecodeMode,
    evt_tx: &Sender<EngineEvent>,
    timestamp: &SlotTimestamp,
    row: &StreamDecodedWithProvenance,
    stage: DecodeStage,
) {
    let _ = evt_tx.send(EngineEvent::Decode(DecodeRecord {
        mode,
        timestamp: timestamp.clone(),
        row: row.decode.clone(),
        provenance: row.provenance,
        stage,
    }));
}

pub(crate) fn decode_actor(
    config: StreamDecodeConfig,
    cmd_rx: Receiver<DecodeCmd>,
    evt_tx: Sender<EngineEvent>,
) {
    let mut mode = config.mode;
    let mut nn_configured = config.hybrid_nn_model.is_some();
    let mut session = build_session(&config);
    observe_dx(&mut session, &evt_tx);
    // Classic WSJT-X preserves staged audio and duplicate tracking through N50.
    let mut slot_state: Option<StreamSlotDecodeState> = None;
    // Keep progressive DX and Hybrid state alive from N41 through N50.
    let mut profile_slot: Option<(ProfileSlotState, usize)> = None;

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            DecodeCmd::Stop => break,
            DecodeCmd::InvalidateWorkerHistory => {}
            DecodeCmd::Barrier(done) => {
                let _ = done.send(());
            }
            DecodeCmd::Reconfigure {
                config,
                reset_dx_target,
                reset_dx_operator,
            } => {
                nn_configured = config.hybrid_nn_model.is_some();
                let calls = if mode == config.mode {
                    export_hash(&session)
                } else {
                    vec![]
                };
                mode = config.mode;
                session = reconfigure_session(session, config, reset_dx_target, reset_dx_operator);
                observe_dx(&mut session, &evt_tx);
                import_hash(&mut session, &calls);
                slot_state = None;
                profile_slot = None;
            }
            DecodeCmd::Stage {
                stage,
                timestamp,
                samples_12k,
                submitted: _,
                recovery_deadline,
                restore_a7,
                restore_jtdx,
                supervised,
            } => match (&mut session, stage) {
                (DecodeSession::Wsjtx(s), SlotStage::N41) => {
                    if let Some(snapshot) = restore_a7 {
                        s.restore_a7(&timestamp, snapshot);
                    }
                    let mut state = s.start_slot_decode();
                    match s.decode_slot_nzhsym41_tagged(
                        Some(&timestamp),
                        &mut state,
                        &samples_12k,
                        |row| {
                            send_record(mode, &evt_tx, &timestamp, row, DecodeStage::Early);
                            Ok(())
                        },
                    ) {
                        Ok(()) => slot_state = Some(state),
                        Err(err) => {
                            let _ = evt_tx.send(EngineEvent::Error(err));
                        }
                    }
                }
                (DecodeSession::Wsjtx(s), SlotStage::N47) => {
                    if let Some(state) = slot_state.as_mut() {
                        s.subtract_slot_nzhsym47(state, &samples_12k);
                    }
                }
                (DecodeSession::Wsjtx(s), SlotStage::N50) => {
                    if let Some(state) = slot_state.take() {
                        match s.decode_slot_nzhsym50_tagged(state, &samples_12k, |row| {
                            send_record(mode, &evt_tx, &timestamp, row, DecodeStage::Final);
                            Ok(())
                        }) {
                            Ok(count) => {
                                let _ = evt_tx.send(EngineEvent::SlotComplete { timestamp, count });
                            }
                            Err(err) => {
                                let _ = evt_tx.send(EngineEvent::Error(err));
                            }
                        }
                    }
                }
                (DecodeSession::Profile(p), SlotStage::N41) => {
                    // Stream early results before the slot boundary. Standalone
                    // JTDX just opens its stateless slot here.
                    if let Some(snapshot) = restore_a7 {
                        p.restore_a7(&timestamp, snapshot);
                    }
                    p.restore_jtdx(restore_jtdx);
                    let mut state = p.start_slot();
                    if let ProfileSlotState::Hybrid(slot) = &mut state {
                        if supervised {
                            slot.forward_to_supervisor();
                        }
                    }
                    match p.decode_slot_nzhsym41_streaming_with_provenance(
                        &timestamp,
                        &mut state,
                        &samples_12k,
                        |row| {
                            send_record(mode, &evt_tx, &timestamp, row, DecodeStage::Early);
                            Ok(())
                        },
                    ) {
                        Ok(early_count) => profile_slot = Some((state, early_count)),
                        Err(err) => {
                            let _ = evt_tx.send(EngineEvent::Error(err));
                        }
                    }
                }
                (DecodeSession::Profile(p), SlotStage::N47) => {
                    if let Some((state, _)) = profile_slot.as_mut() {
                        p.subtract_slot_nzhsym47(state, &samples_12k);
                    }
                }
                (DecodeSession::Profile(p), SlotStage::N50) => {
                    // The callback and DX observer both run before completion.
                    if let Some((state, _)) = profile_slot.take() {
                        let mut checkpoint = |snapshot| {
                            let _ = evt_tx.send(EngineEvent::A7Checkpoint {
                                timestamp: timestamp.clone(),
                                snapshot,
                            });
                        };
                        let mut jtdx_checkpoint = |branch, update, publish| {
                            let _ = evt_tx.send(EngineEvent::JtdxCheckpoint {
                                timestamp: timestamp.clone(),
                                branch,
                                update,
                                publish,
                            });
                        };
                        let result = p.finish_slot_nzhsym50(
                            &timestamp,
                            state,
                            &samples_12k,
                            SlotRecovery {
                                deadline: recovery_deadline,
                                checkpoint: supervised.then_some(&mut checkpoint),
                                jtdx_checkpoint: supervised.then_some(&mut jtdx_checkpoint),
                            },
                            |row| {
                                send_record(mode, &evt_tx, &timestamp, row, DecodeStage::Final);
                                Ok(())
                            },
                        );
                        if let ProfileStreamDecodeSession::Hybrid(session) = p {
                            if let Some(error) = &session.last_diagnostics().nn_error {
                                log::warn!("Hybrid NN skipped: {error}");
                            }
                            log::info!(target: "ft8rs_engine::engine",
                                "FT8 Hybrid slot {}: nn_configured={} samples={} diagnostics={:?}",
                                timestamp.format_time(),
                                nn_configured,
                                samples_12k.len(),
                                session.last_diagnostics().experiment,
                            );
                        } else if let ProfileStreamDecodeSession::Dx(session) = p {
                            if let Some(error) = &session.last_diagnostics().nn_error {
                                log::warn!("DX NN skipped: {error}");
                            }
                        }
                        match result {
                            Ok(count) => {
                                if let Some(snapshot) = p.dx_context_snapshot() {
                                    let _ = evt_tx
                                        .send(EngineEvent::DxContext(map_dx_snapshot(snapshot)));
                                }
                                let _ = evt_tx.send(EngineEvent::SlotComplete { timestamp, count });
                            }
                            Err(err) => {
                                let _ = evt_tx.send(EngineEvent::Error(err));
                            }
                        }
                    }
                }
            },
        }
    }
}
