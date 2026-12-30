//! Slot result delivery and checkpoints retained across worker replacement.
use std::sync::mpsc::Sender;

use ft8rs::stream::profile::{
    same_hybrid_delivery, same_signal, A7Snapshot, DxUpdate, JtdxCheckpoint, JtdxRestore,
};
use ft8rs::stream::session::StreamDecodeProvenance;
use ft8rs::{DecodeProfile, SlotTimestamp, StreamDecodeConfig, StreamDecodedMessage};

use crate::protocol::{DecodeRecord, DecodeStage, EngineEvent};

use super::ipc::{event, Response};

pub(super) fn parity(timestamp: &SlotTimestamp) -> usize {
    (timestamp.milliseconds_since_midnight() / 15_000 % 2) as usize
}

#[derive(Default)]
pub(super) struct WorkerHistory {
    pub(super) a7: [Option<(SlotTimestamp, A7Snapshot)>; 2],
    jtdx: [Option<(SlotTimestamp, JtdxRestore)>; 2],
}

impl WorkerHistory {
    pub(super) fn a7_for_slot(&mut self, timestamp: &SlotTimestamp) -> &mut A7Snapshot {
        let bank = &mut self.a7[parity(timestamp)];
        if bank.as_ref().is_none_or(|(slot, _)| slot != timestamp) {
            *bank = Some((timestamp.clone(), A7Snapshot::default()));
        }
        &mut bank.as_mut().unwrap().1
    }

    pub(super) fn jtdx_for_restart(&self, timestamp: &SlotTimestamp) -> [Option<JtdxRestore>; 2] {
        self.jtdx.each_ref().map(|branch| {
            branch
                .as_ref()
                .filter(|(slot, _)| {
                    slot.add_seconds(15) == *timestamp || slot.add_seconds(30) == *timestamp
                })
                .map(|(_, restore)| restore.clone())
        })
    }
}

#[derive(Default)]
pub(super) struct SlotDelivery {
    pub(super) rows: Vec<StreamDecodedMessage>,
    // Preserve the near-frequency ledger for suppressed FT8 carriers, too.
    // Only visible rows can anchor a new cross-frequency match.
    hidden_carriers: Vec<StreamDecodedMessage>,
    dx_closed: bool,
    pub(super) complete: bool,
}

impl SlotDelivery {
    pub(super) fn forward(
        &mut self,
        value: Response,
        history: &mut WorkerHistory,
        config: &StreamDecodeConfig,
        events: &Sender<EngineEvent>,
    ) -> Result<(), String> {
        let Some(value) = event(value)? else {
            return Ok(());
        };
        let value = match value {
            EngineEvent::A7Checkpoint {
                timestamp,
                snapshot,
            } => {
                let saved = history.a7_for_slot(&timestamp);
                let mut combined = snapshot;
                combined.merge(std::mem::take(saved));
                *saved = combined;
                return Ok(());
            }
            EngineEvent::JtdxCheckpoint {
                timestamp,
                branch,
                update,
                publish,
            } => {
                let (latest, restore) = history.jtdx[branch.index()]
                    .get_or_insert_with(|| (timestamp.clone(), JtdxRestore::default()));
                *latest = timestamp.clone();
                match update {
                    JtdxCheckpoint::Complete(snapshot) => {
                        restore.completed = Some(snapshot);
                        restore.partial.clear();
                        return Ok(());
                    }
                    JtdxCheckpoint::Row(confirmed) => {
                        let slot = timestamp.format();
                        if restore.partial.last().is_none_or(|(last, _)| last != &slot) {
                            // Preserve a partial bank of each parity across repeated kills.
                            if restore.partial.len() == 2 {
                                restore.partial.remove(0);
                            }
                            restore.partial.push((slot, Vec::new()));
                        }
                        let record = publish.then(|| DecodeRecord {
                            mode: config.mode,
                            timestamp,
                            row: confirmed.row.decode.clone(),
                            provenance: if config.profile == DecodeProfile::Jtdx {
                                confirmed.row.provenance.for_jtdx_display()
                            } else {
                                StreamDecodeProvenance::Unknown
                            },
                            stage: DecodeStage::Final,
                        });
                        restore.partial.last_mut().unwrap().1.push(*confirmed);
                        let Some(record) = record else {
                            return Ok(());
                        };
                        EngineEvent::Decode(record)
                    }
                }
            }
            other => other,
        };
        let value = match value {
            EngineEvent::DxUpdate { timestamp, update } => {
                if self.dx_closed {
                    return Ok(());
                }
                self.dx_closed = update.signal.is_none();
                EngineEvent::DxUpdate { timestamp, update }
            }
            EngineEvent::Decode(record) => {
                let native_seed = matches!(
                    config.profile,
                    DecodeProfile::Wsjtx | DecodeProfile::WsjtxPlus
                ) && record.provenance.is_wsjtx_history_seed();
                // Hybrid may seed A7 from an original JTDX row whose AP subtype
                // is unknown. Supplemental callbacks never become history.
                let hybrid_seed = config.profile == DecodeProfile::Hybrid
                    && (record.provenance == StreamDecodeProvenance::Unknown
                        || record.provenance.is_wsjtx_history_seed());
                if config.mode == ft8rs::DecodeMode::Ft8 && (hybrid_seed || native_seed) {
                    let frequency =
                        if native_seed && record.provenance == StreamDecodeProvenance::A8List {
                            config.nfqso
                        } else {
                            record.row.freq
                        };
                    history
                        .a7_for_slot(&record.timestamp)
                        .record(&record.row, frequency);
                }
                let hybrid = config.mode == ft8rs::DecodeMode::Ft8
                    && config.profile == DecodeProfile::Hybrid;
                if self.rows.iter().chain(&self.hidden_carriers).any(|row| {
                    (config.profile != DecodeProfile::Dx
                        || (row.freq - record.row.freq).abs() <= 3.0)
                        && same_signal(row, &record.row)
                }) {
                    return Ok(());
                }
                if hybrid
                    && self
                        .rows
                        .iter()
                        .any(|row| same_hybrid_delivery(row, &record.row))
                {
                    self.hidden_carriers.push(record.row);
                    return Ok(());
                }
                self.rows.push(record.row.clone());
                EngineEvent::Decode(record)
            }
            EngineEvent::SlotComplete { timestamp, .. } => {
                if self.complete {
                    return Ok(());
                }
                self.complete = true;
                // A killed child may have published only part of a DX slot.
                // Advance the view once, without creating a decode or new intel.
                if config.profile == DecodeProfile::Dx && !self.dx_closed {
                    self.dx_closed = true;
                    events
                        .send(EngineEvent::DxUpdate {
                            timestamp: timestamp.clone(),
                            update: DxUpdate {
                                target: config.hiscall.clone().unwrap_or_default(),
                                mycall: config.mycall.clone().unwrap_or_default(),
                                grid: config.hisgrid.clone(),
                                tx_parity: None,
                                signal: None,
                            },
                        })
                        .map_err(|_| "monitor stopped".to_string())?;
                }
                EngineEvent::SlotComplete {
                    timestamp,
                    count: self.rows.len(),
                }
            }
            other => other,
        };
        events.send(value).map_err(|_| "monitor stopped".into())
    }
}
