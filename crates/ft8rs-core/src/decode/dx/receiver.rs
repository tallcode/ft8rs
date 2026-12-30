//! Multiplex the protected DX listener, Hybrid and display-only updates on
//! the calling thread. No worker owns the user's callback or checkpoint sink.
use super::{update::Ledger, *};
use crate::decode::hybrid::pursuit::{describe, Branch, Stage};
use crate::stream::profile::A7Snapshot;
use serde_json::Value;
use std::{sync::Arc, thread, time::Instant};

type Observer = Arc<dyn Fn(&SlotTimestamp, DxUpdate) + Send + Sync>;

pub struct DxStreamDecodeSession {
    listener: Listener,
    branch: Box<Branch>,
    observer: Option<Observer>,
}

enum Delivery {
    A7(A7Snapshot),
    History(JtdxBranch, JtdxCheckpoint, bool),
    Formal(Box<StreamDecodedWithProvenance>, bool),
    Candidate(Value),
}

pub struct DxSlotState {
    stage: Stage,
    stream: Stream,
}
struct Stream {
    request: Value,
    ledger: Ledger,
    status: DxUpdate,
    observer: Option<Observer>,
    rows: Vec<StreamDecodedMessage>,
}
impl DxSlotState {
    pub(crate) fn declare_continuation(&mut self) {
        self.stage.declare_continuation();
    }
}
impl Stream {
    fn notify(&self, timestamp: &SlotTimestamp, signal: Option<DxSignal>) {
        if let Some(observer) = &self.observer {
            observer(
                timestamp,
                DxUpdate {
                    signal,
                    ..self.status.clone()
                },
            );
        }
    }
    fn show(&mut self, timestamp: &SlotTimestamp, e: Value, source: StreamDecodeProvenance) {
        if let Some(signal) = self.ledger.offer(&self.request, e, source) {
            self.notify(timestamp, Some(signal));
        }
    }
    fn formal(
        &mut self,
        timestamp: &SlotTimestamp,
        row: &StreamDecodedWithProvenance,
        protected: bool,
        callback: &mut impl FnMut(&StreamDecodedWithProvenance) -> Result<(), String>,
    ) -> Result<(), String> {
        let d = &row.decode;
        let from_target = dx_target_sender(d, &self.status.target);
        // Keep the original listener contract (including callers of the target)
        // separate from the sender-only display and supplemental formal results.
        if !protected && !from_target {
            return Ok(());
        }
        if from_target && self.observer.is_some() {
            self.show(timestamp, describe(row), row.provenance);
        }
        if self.rows.iter().any(|prev| {
            (prev.freq - d.freq).abs() <= 3.0
                && (prev.dt - d.dt).abs() <= 0.3
                && prev.itone == d.itone
                && prev.msg.trim() == d.msg.trim()
        }) {
            return Ok(());
        }
        callback(row)?;
        self.rows.push(d.clone());
        Ok(())
    }
}

impl DxStreamDecodeSession {
    pub fn new(config: StreamDecodeConfig) -> Self {
        Self {
            branch: Box::new(Branch::new(&config)),
            listener: Listener::new(config),
            observer: None,
        }
    }
    pub fn set_observer(
        &mut self,
        observer: impl Fn(&SlotTimestamp, DxUpdate) + Send + Sync + 'static,
    ) {
        self.observer = Some(Arc::new(observer));
    }
    pub(crate) fn restore_a7(&mut self, timestamp: &SlotTimestamp, snapshot: A7Snapshot) {
        self.listener.restore_a7(timestamp, snapshot);
    }
    pub(crate) fn restore_jtdx(
        &mut self,
        primary: Option<JtdxRestore>,
        complement: Option<JtdxRestore>,
    ) {
        self.listener.restore_jtdx(primary, complement);
    }
    pub fn reconfigured(
        &self,
        config: StreamDecodeConfig,
        reset_target: bool,
        reset_operator: bool,
    ) -> Self {
        Self {
            branch: Box::new(
                self.branch
                    .reconfigured(&config, reset_target || reset_operator),
            ),
            listener: self
                .listener
                .reconfigured(config, reset_target, reset_operator),
            observer: self.observer.clone(),
        }
    }
    pub fn context_snapshot(&self) -> DxSnapshot {
        self.listener.context_snapshot()
    }
    pub fn last_diagnostics(&self) -> &DxSlotDiagnostics {
        self.listener.last_diagnostics()
    }

    pub(crate) fn start_slot(&mut self) -> DxSlotState {
        let snapshot = self.context_snapshot();
        let request = self.branch.request.clone();
        let status = DxUpdate {
            target: request["target"].as_str().unwrap_or_default().to_string(),
            mycall: request["my"].as_str().unwrap_or_default().to_string(),
            grid: snapshot.hisgrid.or_else(|| self.branch.learned_grid()),
            tx_parity: snapshot.tx_parity,
            signal: None,
        };
        DxSlotState {
            stage: self.branch.start(),
            stream: Stream {
                request,
                ledger: Ledger::default(),
                status,
                observer: self.observer.clone(),
                rows: Vec::new(),
            },
        }
    }
    pub(crate) fn early(
        &mut self,
        timestamp: &SlotTimestamp,
        state: &mut DxSlotState,
        samples: &[f32],
        mut callback: impl FnMut(&StreamDecodedWithProvenance) -> Result<(), String>,
    ) -> Result<usize, String> {
        self.branch
            .early(timestamp, &mut state.stage, samples, |row| {
                state.stream.formal(timestamp, row, false, &mut callback)
            })?;
        Ok(state.stream.rows.len())
    }
    pub(crate) fn prepare(&mut self, state: &mut DxSlotState, samples: &[f32]) {
        self.branch.prepare(&mut state.stage, samples);
    }
    pub fn decode_slot_at(
        &mut self,
        timestamp: &SlotTimestamp,
        samples: &[f32],
    ) -> Vec<StreamDecodedMessage> {
        self.decode_slot_streaming_at(timestamp, samples, |_| Ok(()))
            .expect("in-memory DX callback cannot fail")
    }
    pub fn decode_slot_streaming_at<F>(
        &mut self,
        timestamp: &SlotTimestamp,
        samples: &[f32],
        mut on_decode: F,
    ) -> Result<Vec<StreamDecodedMessage>, String>
    where
        F: FnMut(&StreamDecodedMessage) -> Result<(), String>,
    {
        self.decode_slot_streaming_tagged_at(timestamp, samples, |row| on_decode(&row.decode))
    }
    pub fn decode_slot_streaming_tagged_at<F>(
        &mut self,
        timestamp: &SlotTimestamp,
        samples: &[f32],
        on_decode: F,
    ) -> Result<Vec<StreamDecodedMessage>, String>
    where
        F: FnMut(&StreamDecodedWithProvenance) -> Result<(), String>,
    {
        let state = self.start_slot();
        self.finish(
            timestamp,
            state,
            samples,
            SlotRecovery::default(),
            on_decode,
        )
    }

    pub(crate) fn finish(
        &mut self,
        timestamp: &SlotTimestamp,
        mut state: DxSlotState,
        samples: &[f32],
        mut recovery: SlotRecovery<'_>,
        mut callback: impl FnMut(&StreamDecodedWithProvenance) -> Result<(), String>,
    ) -> Result<Vec<StreamDecodedMessage>, String> {
        if !state.stage.has_early() {
            self.early(
                timestamp,
                &mut state,
                &samples[..samples.len().min(141696)],
                &mut callback,
            )?;
        }
        if !state.stage.prepared() && recovery.deadline.is_none_or(|d| d > Instant::now()) {
            self.prepare(&mut state, &samples[..samples.len().min(162432)]);
        }
        let started = Instant::now();
        let DxSlotState { stage, mut stream } = state;
        let deadline = recovery.deadline;
        let a7 = recovery.checkpoint.is_some();
        let jtdx = recovery.jtdx_checkpoint.is_some();
        let listener = &mut self.listener;
        let branch = &mut self.branch;
        let mut error = None;
        let (protected, extra) = thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            let old = tx.clone();
            let baseline = scope.spawn(move || {
                let mut a = |s| {
                    let _ = old.send(Delivery::A7(s));
                };
                let mut j = |b, s, p| {
                    let _ = old.send(Delivery::History(b, s, p));
                };
                listener.decode_slot_supervised(
                    timestamp,
                    samples,
                    SlotRecovery {
                        deadline,
                        checkpoint: a7.then_some(&mut a),
                        jtdx_checkpoint: jtdx.then_some(&mut j),
                    },
                    |r| {
                        old.send(Delivery::Formal(Box::new(r.clone()), true))
                            .map_err(|_| "DX stream closed".into())
                    },
                )
            });
            let supplemental = scope.spawn(move || {
                guard_worker(|| {
                    branch.finish(
                        timestamp,
                        stage,
                        samples,
                        deadline,
                        |r| {
                            let _ = tx.send(Delivery::Formal(Box::new(r.clone()), false));
                        },
                        |e| {
                            let _ = tx.send(Delivery::Candidate(e));
                        },
                    )
                })
            });
            for event in rx {
                match event {
                    Delivery::A7(s) => {
                        if let Some(cb) = recovery.checkpoint.as_deref_mut() {
                            cb(s);
                        }
                    }
                    Delivery::History(b, s, p) => {
                        // The supervisor may publish this checkpoint even if the
                        // worker is killed before its ordinary callback. Put the
                        // corresponding view update on the same pipe first.
                        if p && error.is_none() && stream.observer.is_some() {
                            if let JtdxCheckpoint::Row(entry) = &s {
                                if dx_target_sender(&entry.row.decode, &stream.status.target) {
                                    stream.show(
                                        timestamp,
                                        describe(&entry.row),
                                        StreamDecodeProvenance::Unknown,
                                    );
                                }
                            }
                        }
                        if let Some(cb) = recovery.jtdx_checkpoint.as_deref_mut() {
                            cb(b, s, p);
                        }
                    }
                    Delivery::Formal(r, protected) if error.is_none() => {
                        error = stream.formal(timestamp, &r, protected, &mut callback).err();
                    }
                    Delivery::Candidate(e) if error.is_none() && stream.observer.is_some() => {
                        stream.show(timestamp, e, StreamDecodeProvenance::Experiment);
                    }
                    _ => {}
                }
            }
            (
                baseline.join().expect("DX listener"),
                supplemental.join().expect("Hybrid receiver"),
            )
        });
        let snapshot = self.context_snapshot();
        stream.status.grid = snapshot.hisgrid.or_else(|| self.branch.learned_grid());
        stream.status.tx_parity = snapshot.tx_parity;
        stream.notify(timestamp, None);
        let diag = &mut self.listener.diagnostics;
        diag.elapsed = started.elapsed();
        (diag.nn_finish, diag.nn_error) = self.branch.neural();
        if let Err(e) = extra {
            diag.augmentation_errors.push(e);
        }
        if let Some(e) = error {
            return Err(e);
        }
        protected?;
        stream.rows.sort_by(|a, b| a.freq.total_cmp(&b.freq));
        Ok(stream.rows)
    }
}
