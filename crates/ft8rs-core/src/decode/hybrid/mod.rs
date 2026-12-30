//! Independent decoder sessions plus bounded, isolated cooperative recovery.
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::decode::cooperative::observation::jtdx_branch_configs;
use crate::decode::cooperative::recovery;
use crate::decode::cooperative::{same_signal, SignalSource};
use crate::decode::lib_jtdx::JtdxStreamDecodeSession;

use crate::decode::lib_wsjtx_plus::subtractft8::subtract_ft8;
use crate::stream::profile::{A7Snapshot, JtdxBranch, JtdxCheckpoint, JtdxRestore, SlotRecovery};
use crate::stream::session::{
    DecodeProfile, StreamDecodeConfig, StreamDecodeProvenance, StreamDecodedMessage,
    StreamDecodedWithProvenance,
};
use crate::stream::time::SlotTimestamp;

pub(crate) mod callsign;
mod context;
pub(crate) mod delivery;
mod evidence;
mod field;
pub(crate) mod ft4;
pub(crate) mod pursuit;
mod tail;
use crate::decode::experiment::field::{Cache, Stage};

mod report;
mod shared;
pub use crate::decode::experiment::ExperimentDiagnostics;
pub use context::{ActiveCallContext, QsoContextHint, QsoContextOpportunityReport};
pub use evidence::{
    DecodeConfidence, DecodeEvidence, DecoderId, Provenance, SharedDecode, SharedDecodeCandidate,
    SharedEvidenceStore,
};
pub use report::{
    divergence_report_from_evidence, HybridDivergenceReport, MessageClass, SnrBucket,
};
use shared::SharedHashCallBook;
pub use shared::{hash_call_opportunity_report, HashCallOpportunityReport};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeSource {
    Wsjtx,
    Jtdx,
    Both,
}
#[derive(Clone, Debug)]
pub struct HybridDecodedMessage {
    pub decode: StreamDecodedMessage,
    pub source: DecodeSource,
}

#[derive(Clone, Debug, Default)]
pub struct HybridSlotDiagnostics {
    pub baseline_rows: usize,
    pub agc_rows: usize,
    pub baseline_finish: [Option<Duration>; 3],
    pub workers_finish: Duration,
    pub experiment_start: Option<Duration>,
    pub experiment_finish: Option<Duration>,
    pub experiment_publish_start: Option<Duration>,
    pub recovery_budget_skips: usize,
    pub recovered_rows: usize,
    pub recovery_tasks: usize,
    pub accepted_seeds: usize,
    pub rejected_seeds: usize,
    pub elapsed: Duration,
    pub experiment: ExperimentDiagnostics,
    /// End of NN computation, independent of callback priority.
    pub nn_finish: Option<Duration>,
    pub nn_error: Option<String>,
    pub nn_screener: bool,
}

fn baseline_snapshot(
    wsjtx: &[StreamDecodedMessage],
    jtdx: &[StreamDecodedMessage],
    agc: &[StreamDecodedWithProvenance],
) -> Vec<StreamDecodedMessage> {
    let agc: Vec<_> = agc.iter().map(|row| row.decode.clone()).collect();
    merge_decodes(&merge_decodes(wsjtx, jtdx), &agc)
}

/// In-progress state for the WSJT-X leg of a Hybrid slot.
pub struct HybridSlotDecodeState {
    progress: Option<Box<crate::new_hybrid::Progress>>,
    supervised: bool,
    same_channel: bool,
}

impl HybridSlotDecodeState {
    /// This staged replay slot follows a recording from the same source and dial.
    /// Also allow a 30 s transition, consumed once at N41. Never infer it from a live gap.
    pub fn declare_continuation(&mut self) {
        self.same_channel = true;
    }

    /// Route every early observation to the supervisor that owns the display
    /// across N41, checkpoints and N50. Normal clients should leave this off.
    pub fn forward_to_supervisor(&mut self) {
        self.supervised = true;
    }
}

/// FT8 only. FT4 keeps its separate receiver and never acquires v5 weights.
pub struct HybridStreamDecodeSession {
    receiver: Box<crate::new_hybrid::Hybrid>,
    config: StreamDecodeConfig,
    early: Vec<StreamDecodedWithProvenance>,
    delivered: delivery::Delivery,
    last_evidence_store: SharedEvidenceStore,
    active_call_context: ActiveCallContext,
    diagnostics: HybridSlotDiagnostics,
}
impl HybridStreamDecodeSession {
    pub fn new(mut config: StreamDecodeConfig) -> Self {
        // The persisted experiment preference belongs exclusively to FT4.
        config.hybrid_experiment = false;
        let plan = crate::new_hybrid::Hybrid::product_plan(&config);
        Self::from_plan(config, plan)
    }

    #[cfg(test)]
    pub(crate) fn waveform_fixture(config: StreamDecodeConfig) -> Self {
        let mut plan = crate::new_hybrid::Hybrid::product_plan(&config);
        plan.branches.exp = true;
        plan.runtime.tail = Default::default();
        Self::from_plan(config, plan)
    }

    fn from_plan(mut config: StreamDecodeConfig, plan: crate::plan::Plan) -> Self {
        config.nagcc = false;
        let delivered = delivery::Delivery::new(callsign::Filter::configured(&config));
        Self {
            receiver: Box::new(crate::new_hybrid::Hybrid::configured(plan, &config)),
            config,
            early: Vec::new(),
            delivered,
            last_evidence_store: SharedEvidenceStore::new(),
            active_call_context: ActiveCallContext::new(4),
            diagnostics: HybridSlotDiagnostics::default(),
        }
    }
    /// Offline FT8 annotations in first-delivery order. Supply the same
    /// original 12 kHz audio as the completed slot to rank alternate carriers.
    /// If power cannot be measured the SNR is used as a fallback. The first
    /// callback and normal decoded rows never change. Read before starting
    /// the next slot.
    pub fn last_primary_rows(&self, samples: &[f32]) -> Vec<&StreamDecodedWithProvenance> {
        self.delivered.primaries(samples)
    }

    pub fn last_evidence_store(&self) -> &SharedEvidenceStore {
        &self.last_evidence_store
    }
    pub fn qso_context_hints(&self) -> &[QsoContextHint] {
        self.active_call_context.hints()
    }
    pub fn last_diagnostics(&self) -> &HybridSlotDiagnostics {
        &self.diagnostics
    }

    pub(crate) fn restore_a7(&mut self, timestamp: &SlotTimestamp, snapshot: A7Snapshot) {
        self.receiver.restore_a7(timestamp, snapshot);
    }

    pub(crate) fn restore_jtdx(
        &mut self,
        primary: Option<JtdxRestore>,
        complement: Option<JtdxRestore>,
    ) {
        self.receiver.restore_jtdx(primary, complement);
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
        self.early.clear();
        self.delivered.clear();
        self.run_slot(timestamp, samples, None, SlotRecovery::default(), on_decode)
    }
    pub fn start_slot(&mut self) -> HybridSlotDecodeState {
        // No shared calls are injected into either long-lived baseline book.
        self.early.clear();
        self.delivered.clear();
        HybridSlotDecodeState {
            progress: None,
            supervised: false,
            same_channel: false,
        }
    }
    pub fn decode_slot_nzhsym41<F>(
        &mut self,
        timestamp: &SlotTimestamp,
        state: &mut HybridSlotDecodeState,
        samples: &[f32],
        mut on_decode: F,
    ) -> Result<usize, String>
    where
        F: FnMut(&StreamDecodedMessage) -> Result<(), String>,
    {
        self.decode_slot_nzhsym41_tagged(timestamp, state, samples, |row| on_decode(&row.decode))
    }
    pub fn decode_slot_nzhsym41_tagged<F>(
        &mut self,
        timestamp: &SlotTimestamp,
        state: &mut HybridSlotDecodeState,
        samples: &[f32],
        mut on_decode: F,
    ) -> Result<usize, String>
    where
        F: FnMut(&StreamDecodedWithProvenance) -> Result<(), String>,
    {
        self.early.clear();
        self.delivered.clear();
        let mut error = None;
        let carry = std::mem::take(&mut state.same_channel);
        let progress = self.receiver.early(timestamp, samples, carry, |row| {
            if let Some(first) = self.delivered.offer(row) {
                if (first || state.supervised) && error.is_none() {
                    error = on_decode(row).err();
                }
            }
            // Retain all observations for the existing evidence path.
            self.early.push(row.clone());
        });
        state.progress = Some(Box::new(progress));
        if let Some(err) = error {
            return Err(err);
        }
        Ok(self.delivered.len())
    }
    pub fn subtract_slot_nzhsym47(&mut self, state: &mut HybridSlotDecodeState, samples: &[f32]) {
        if let Some(p) = state.progress.as_mut() {
            self.receiver.subtract(p, samples);
        }
    }
    pub fn decode_slot_nzhsym50<F>(
        &mut self,
        timestamp: &SlotTimestamp,
        state: HybridSlotDecodeState,
        _early_count: usize,
        samples: &[f32],
        mut on_decode: F,
    ) -> Result<Vec<StreamDecodedMessage>, String>
    where
        F: FnMut(&StreamDecodedMessage) -> Result<(), String>,
    {
        self.run_slot(
            timestamp,
            samples,
            Some(state),
            SlotRecovery::default(),
            |row| on_decode(&row.decode),
        )
    }
    pub fn decode_slot_nzhsym50_tagged<F>(
        &mut self,
        timestamp: &SlotTimestamp,
        state: HybridSlotDecodeState,
        samples: &[f32],
        on_decode: F,
    ) -> Result<Vec<StreamDecodedMessage>, String>
    where
        F: FnMut(&StreamDecodedWithProvenance) -> Result<(), String>,
    {
        self.finish_slot_nzhsym50(
            timestamp,
            state,
            samples,
            SlotRecovery::default(),
            on_decode,
        )
    }

    pub(crate) fn finish_slot_nzhsym50<F>(
        &mut self,
        timestamp: &SlotTimestamp,
        state: HybridSlotDecodeState,
        samples: &[f32],
        recovery: SlotRecovery<'_>,
        on_decode: F,
    ) -> Result<Vec<StreamDecodedMessage>, String>
    where
        F: FnMut(&StreamDecodedWithProvenance) -> Result<(), String>,
    {
        self.run_slot(timestamp, samples, Some(state), recovery, on_decode)
    }

    fn run_slot<F>(
        &mut self,
        timestamp: &SlotTimestamp,
        samples: &[f32],
        state: Option<HybridSlotDecodeState>,
        recovery: SlotRecovery<'_>,
        mut on_decode: F,
    ) -> Result<Vec<StreamDecodedMessage>, String>
    where
        F: FnMut(&StreamDecodedWithProvenance) -> Result<(), String>,
    {
        let mut state = state.unwrap_or_else(|| self.start_slot());
        if state.progress.is_none() {
            self.decode_slot_nzhsym41_tagged(timestamp, &mut state, samples, &mut on_decode)?;
        }
        let clock = Instant::now();
        let mut diagnostics = HybridSlotDiagnostics::default();
        let mut failure = None;
        let mut evidence = SharedEvidenceStore::new();
        for row in self.early.drain(..) {
            evidence.admit(shared_decode_candidate(
                DecoderId::WSJTX,
                native_evidence(DecoderId::WSJTX, row.provenance),
                &row.decode,
            ));
        }
        let mut rows = self.delivered.early_messages();
        let supervised = state.supervised && recovery.jtdx_checkpoint.is_some();
        let stats = self.receiver.finish(
            timestamp,
            *state.progress.take().unwrap(),
            samples,
            recovery,
            |event| {
                let (family, source) = origin(&event);
                let row = StreamDecodedWithProvenance {
                    decode: event.m,
                    provenance: source,
                };
                let native = matches!(family, DecoderId::JTDX | DecoderId::WSJTX);
                if !native && !(self.config.nfa..=self.config.nfb).contains(&row.decode.freq) {
                    return;
                }
                let provenance = if native {
                    native_evidence(family, source)
                } else if source == StreamDecodeProvenance::CooperativeRecovery {
                    Provenance::CrossCancellation
                } else {
                    Provenance::Experiment
                };
                evidence.admit(shared_decode_candidate(family, provenance, &row.decode));
                // Delivery veto only. Native history and signal exchange stay private.
                let Some(first) = self.delivered.offer(&row) else {
                    return;
                };
                if (first || supervised) && failure.is_none() {
                    failure = on_decode(&row).err();
                }
                if first {
                    if !native {
                        diagnostics.recovered_rows += 1;
                    }
                    if source == StreamDecodeProvenance::Experiment {
                        diagnostics
                            .experiment_publish_start
                            .get_or_insert(clock.elapsed());
                    }
                    rows.push(row.decode);
                }
            },
        );
        let counts = &stats["partners"]["native"];
        let count = |i: usize| counts[i].as_u64().unwrap_or(0) as usize;
        diagnostics.agc_rows = count(2);
        diagnostics.baseline_rows = count(0) + count(1) + count(2);
        let duration =
            |v: &serde_json::Value| v.as_f64().map(|ms| Duration::from_secs_f64(ms / 1000.));
        diagnostics.baseline_finish = [
            duration(&stats["timings"]["base"]),
            duration(&stats["partners"]["j_ms"]),
            duration(&stats["partners"]["agc_ms"]),
        ];
        if self.config.hybrid_nn_model.is_some() {
            diagnostics.nn_finish = duration(&stats["supplement"]["finish_ms"]);
            diagnostics.nn_screener = stats["nn_screener"].as_bool().unwrap_or(false);
            diagnostics.nn_error = stats["supplement"]["error"].as_str().map(str::to_owned);
        }
        diagnostics.experiment = self.receiver.diagnostics().clone();
        if !stats["partners"]["exp"].is_null() {
            diagnostics.experiment_start = duration(&stats["timings"]["base"]);
            diagnostics.experiment_finish = diagnostics
                .experiment_start
                .zip(duration(&stats["partners"]["exp"]["ms"]))
                .map(|(a, b)| a + b);
        }
        if let Some(sic) = stats["partners"].get("to-jtdx") {
            diagnostics.recovery_tasks = usize::from(sic["ran"] == true);
            diagnostics.recovery_budget_skips = usize::from(sic["late"] == true);
            diagnostics.accepted_seeds = sic["accepted"].as_u64().unwrap_or(0) as usize;
            diagnostics.rejected_seeds = (sic["seeds"].as_u64().unwrap_or(0) as usize)
                .saturating_sub(diagnostics.accepted_seeds);
        }
        diagnostics.workers_finish = clock.elapsed();
        diagnostics.elapsed = clock.elapsed();
        self.last_evidence_store = evidence;
        self.active_call_context
            .update_from_evidence(&self.last_evidence_store);
        self.diagnostics = diagnostics;
        if let Some(err) = failure {
            return Err(err);
        }
        rows.sort_by(|a, b| a.freq.total_cmp(&b.freq));
        Ok(rows)
    }
}

// Provenance is never encoded in text, including for duplicate observations.
fn origin(event: &crate::Event) -> (DecoderId, StreamDecodeProvenance) {
    use StreamDecodeProvenance as P;
    let (lane, method) = event.via.split_once('/').unwrap_or((&event.via, ""));
    match lane {
        "n50" | "n41" => (DecoderId::WSJTX, event.native_source.unwrap_or(P::Unknown)),
        "jtdx" | "agc" => (
            DecoderId::JTDX,
            match method {
                "Regular" => P::Regular,
                "A7Memory" => P::A7Memory,
                "A8List" => P::A8List,
                "JtdxDeep" => P::JtdxDeep,
                "ApMask" => P::ApMask,
                _ => P::Unknown,
            },
        ),
        "retry" | "older" | "repeat" | "compat" => (
            DecoderId("plus-recovery"),
            event.native_source.unwrap_or(P::CandidateRetry),
        ),
        "sic" => (DecoderId("sic"), P::CooperativeRecovery),
        "supplement" | "v5" => (DecoderId("neural"), P::Neural),
        _ => (DecoderId("hybrid-experiment"), P::Experiment),
    }
}

fn cancellation_seeds(
    source: &[StreamDecodedWithProvenance],
    peer: &[StreamDecodedMessage],
    direction: SignalSource,
    config: &StreamDecodeConfig,
) -> Vec<StreamDecodedMessage> {
    let eligible: Vec<_> = source
        .iter()
        .filter(|row| {
            (direction == SignalSource::Wsjtx || row.provenance == StreamDecodeProvenance::Regular)
                && recovery::eligible_shape(&row.decode, config.nfa, config.nfb)
        })
        .collect();
    let seeds: Vec<_> = eligible
        .iter()
        .filter(|row| !peer.iter().any(|other| same_signal(other, &row.decode)))
        .take(recovery::MAX_SEEDS)
        .map(|row| row.decode.clone())
        .collect();
    seeds
}

fn guard_worker<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .map_err(|_| "cooperative worker panicked".to_string())?
}
pub fn merge_decodes(
    wsjtx: &[StreamDecodedMessage],
    jtdx: &[StreamDecodedMessage],
) -> Vec<StreamDecodedMessage> {
    merge_decodes_with_source(wsjtx, jtdx)
        .into_iter()
        .map(|row| row.decode)
        .collect()
}

pub fn hybrid_hash_call_opportunity_report(
    wsjtx: &[StreamDecodedMessage],
    jtdx: &[StreamDecodedMessage],
) -> HashCallOpportunityReport {
    let mut report =
        hash_call_opportunity_report(wsjtx, jtdx, |row| row.msg.as_str(), is_same_signal);
    let mut book = SharedHashCallBook::default();
    book.import_regular_calls(extract_full_call_candidates(wsjtx));
    book.import_regular_calls(extract_full_call_candidates(jtdx));
    report.hash_conflicts = book.conflict_count();
    report
}

/// Test-only convenience that treats every row as `Regular` provenance.
///
/// Real callers must use [`build_passive_evidence_store_from_tagged`] with true
/// provenance: assuming `Regular` would let assisted/AP/deep rows masquerade as
/// `ConfirmedRegular` and become `import_eligible`, defeating the confidence
/// gate. Gated to `cfg(test)` so it can never be reached from a production path.
#[cfg(test)]
fn build_passive_evidence_store(
    wsjtx: &[StreamDecodedMessage],
    jtdx: &[StreamDecodedMessage],
) -> SharedEvidenceStore {
    let wsjtx_tagged: Vec<StreamDecodedWithProvenance> = wsjtx
        .iter()
        .cloned()
        .map(|decode| StreamDecodedWithProvenance {
            decode,
            provenance: StreamDecodeProvenance::Regular,
        })
        .collect();
    let jtdx_tagged: Vec<StreamDecodedWithProvenance> = jtdx
        .iter()
        .cloned()
        .map(|decode| StreamDecodedWithProvenance {
            decode,
            provenance: StreamDecodeProvenance::Regular,
        })
        .collect();
    build_passive_evidence_store_from_tagged(&wsjtx_tagged, &jtdx_tagged)
}

pub fn build_passive_evidence_store_from_tagged(
    wsjtx: &[StreamDecodedWithProvenance],
    jtdx: &[StreamDecodedWithProvenance],
) -> SharedEvidenceStore {
    let mut store = SharedEvidenceStore::new();
    admit_tagged_rows(&mut store, DecoderId::WSJTX, wsjtx);
    admit_tagged_rows(&mut store, DecoderId::JTDX, jtdx);
    store
}

fn admit_tagged_rows(
    store: &mut SharedEvidenceStore,
    decoder: DecoderId,
    rows: &[StreamDecodedWithProvenance],
) {
    for row in rows {
        store.admit(shared_decode_candidate(
            decoder,
            provenance_from_stream(row.provenance),
            &row.decode,
        ));
    }
}

// Preserve the existing confidence rules. Exposing the native Plus label
// for display admission does not make a candidate eligible for import.
fn native_evidence(family: DecoderId, source: StreamDecodeProvenance) -> Provenance {
    if family == DecoderId::WSJTX && source == StreamDecodeProvenance::Regular {
        Provenance::Unknown
    } else {
        provenance_from_stream(source)
    }
}

fn provenance_from_stream(provenance: StreamDecodeProvenance) -> Provenance {
    match provenance {
        StreamDecodeProvenance::Unknown | StreamDecodeProvenance::WsjtxAp(_) => Provenance::Unknown,
        StreamDecodeProvenance::CooperativeRecovery => Provenance::CrossCancellation,
        StreamDecodeProvenance::ContextRecovery
        | StreamDecodeProvenance::PlusCompatibility
        | StreamDecodeProvenance::CandidateRetry => Provenance::ImportedMemory,
        StreamDecodeProvenance::Experiment | StreamDecodeProvenance::Neural => {
            Provenance::Experiment
        }
        StreamDecodeProvenance::Regular => Provenance::Regular,
        StreamDecodeProvenance::ApMask => Provenance::ApMask,
        StreamDecodeProvenance::A7Memory => Provenance::A7Memory,
        StreamDecodeProvenance::A8List => Provenance::A8List,
        StreamDecodeProvenance::JtdxDeep => Provenance::JtdxDeep,
        StreamDecodeProvenance::ImportedMemory => Provenance::ImportedMemory,
    }
}

fn shared_decode_candidate(
    source: DecoderId,
    provenance: Provenance,
    row: &StreamDecodedMessage,
) -> SharedDecodeCandidate {
    SharedDecodeCandidate {
        source,
        provenance,
        message: row.msg.clone(),
        freq_hz: row.freq,
        dt_sec: row.dt,
        snr_db: row.snr.round() as i32,
    }
}

fn merge_decodes_with_source(
    wsjtx: &[StreamDecodedMessage],
    jtdx: &[StreamDecodedMessage],
) -> Vec<HybridDecodedMessage> {
    let mut rows: Vec<HybridDecodedMessage> = Vec::new();

    for decode in wsjtx {
        rows.push(HybridDecodedMessage {
            decode: decode.clone(),
            source: DecodeSource::Wsjtx,
        });
    }

    for decode in jtdx {
        if let Some(idx) = rows.iter().position(|row| same_signal(&row.decode, decode)) {
            if rows[idx].source == DecodeSource::Wsjtx {
                rows[idx].source = DecodeSource::Both;
            }
            continue;
        }
        rows.push(HybridDecodedMessage {
            decode: decode.clone(),
            source: DecodeSource::Jtdx,
        });
    }

    rows
}

fn is_same_signal(a: &StreamDecodedMessage, b: &StreamDecodedMessage) -> bool {
    (a.freq - b.freq).abs() <= 5.0 && (a.dt - b.dt).abs() <= 0.3
}

fn extract_full_call_candidates(rows: &[StreamDecodedMessage]) -> Vec<String> {
    let mut calls = Vec::new();
    for row in rows {
        for word in row.msg.split_whitespace() {
            let token = word.trim_matches(|c: char| c == ';' || c == ',');
            if is_shared_full_call_candidate(token) {
                calls.push(
                    token
                        .trim_start_matches('<')
                        .trim_end_matches('>')
                        .to_ascii_uppercase(),
                );
            }
        }
    }
    calls
}

fn is_shared_full_call_candidate(token: &str) -> bool {
    let token = token.trim();
    if token.len() < 3 || token == "<...>" || token.eq_ignore_ascii_case("CQ") {
        return false;
    }
    if matches!(
        token.to_ascii_uppercase().as_str(),
        "DE" | "QRZ" | "DX" | "RRR" | "RR73" | "73" | "R" | "TU"
    ) {
        return false;
    }
    let bare = token.trim_start_matches('<').trim_end_matches('>');
    bare.chars().any(|c| c.is_ascii_digit())
        && bare.chars().any(|c| c.is_ascii_alphabetic())
        && bare
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '/' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agc_branches_share_swl_and_preserve_explicit_partitions() {
        for swl in [false, true] {
            for partitions in [0, 1, 4] {
                let [no_agc, agc] = jtdx_branch_configs(&StreamDecodeConfig {
                    swl,
                    nagcc: true,
                    jtdx_threads: partitions,
                    ..Default::default()
                });
                assert!(!no_agc.nagcc);
                assert!(agc.nagcc);
                for branch in [no_agc, agc] {
                    assert_eq!(branch.swl, swl);
                    assert_eq!(branch.jtdx_threads, partitions);
                }
            }
        }
    }

    #[test]
    fn two_jtdx_agc_variants_do_not_create_independent_confirmation() {
        let no_agc = tagged(
            1205.0,
            0.6,
            "K1JT BG5ATV RR73",
            StreamDecodeProvenance::Regular,
        );
        let agc = tagged(
            1206.0,
            0.5,
            "K1JT BG5ATV RR73",
            StreamDecodeProvenance::Regular,
        );
        let mut evidence = build_passive_evidence_store_from_tagged(&[], &[no_agc]);
        admit_tagged_rows(&mut evidence, DecoderId::JTDX_AGC, &[agc]);
        assert_eq!(evidence.rows().len(), 1);
        assert_eq!(evidence.rows()[0].sources, [DecoderId::JTDX]);
        assert_eq!(evidence.rows()[0].evidence[1].source, DecoderId::JTDX_AGC);
        assert_eq!(
            evidence.rows()[0].confidence,
            DecodeConfidence::ConfirmedRegular
        );
    }

    #[test]
    fn repeated_jtdx_result_never_becomes_both() {
        let jtdx = [
            decoded(1000.0, 0.2, "K1JT BG5ATV RR73"),
            decoded(1000.5, 0.2, "K1JT BG5ATV RR73"),
        ];
        let merged = merge_decodes_with_source(&[], &jtdx);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].source, DecodeSource::Jtdx);
    }

    fn decoded(freq: f64, dt: f64, msg: &str) -> StreamDecodedMessage {
        StreamDecodedMessage {
            freq,
            dt,
            snr: 0.0,
            msg: msg.to_string(),
            sync: 0.0,
            itone: [0; 79],
        }
    }

    fn tagged(
        freq: f64,
        dt: f64,
        msg: &str,
        provenance: StreamDecodeProvenance,
    ) -> StreamDecodedWithProvenance {
        StreamDecodedWithProvenance {
            decode: decoded(freq, dt, msg),
            provenance,
        }
    }

    #[test]
    fn merge_decodes_deduplicates_hash_brace_display_variants() {
        let wsjtx = [decoded(1205.0, 0.6, "EA5/DH0YAH <RK4FF> RR73")];
        let jtdx = [decoded(1206.0, 0.8, "EA5/DH0YAH RK4FF RR73")];

        let merged = merge_decodes_with_source(&wsjtx, &jtdx);

        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].source, DecodeSource::Both);
        assert_eq!(merged[0].decode.msg, "EA5/DH0YAH <RK4FF> RR73");
    }

    #[test]
    fn merge_decodes_keeps_unresolved_hash_marker_distinct() {
        let wsjtx = [decoded(1205.0, 0.6, "EA5/DH0YAH <...> RR73")];
        let jtdx = [decoded(1206.0, 0.8, "EA5/DH0YAH RK4FF RR73")];

        let merged = merge_decodes_with_source(&wsjtx, &jtdx);

        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn hash_call_opportunity_report_detects_cross_decoder_resolution() {
        let wsjtx = [decoded(588.0, 0.5, "<...> US5VAC -13")];
        let jtdx = [decoded(589.0, 0.6, "R5AF/O US5VAC -13")];

        let report = hybrid_hash_call_opportunity_report(&wsjtx, &jtdx);

        assert_eq!(report.unresolved_hash_rows, 1);
        assert_eq!(report.rows_resolvable_by_other_decoder, 1);
        assert_eq!(report.hash_conflicts, 0);
    }

    #[test]
    fn passive_evidence_store_merges_agreeing_decoder_rows_without_affecting_output_shape() {
        let wsjtx = [decoded(1205.0, 0.6, "EA5/DH0YAH <RK4FF> RR73")];
        let jtdx = [decoded(1206.0, 0.8, "EA5/DH0YAH RK4FF RR73")];

        let merged = merge_decodes(&wsjtx, &jtdx);
        let evidence = build_passive_evidence_store(&wsjtx, &jtdx);

        assert_eq!(merged.len(), 1);
        assert_eq!(evidence.rows().len(), 1);
        assert_eq!(
            evidence.rows()[0].confidence,
            DecodeConfidence::ConfirmedMulti
        );
        assert!(evidence.rows()[0].import_eligible);
    }

    #[test]
    fn passive_evidence_store_does_not_import_assisted_agreement() {
        let wsjtx = [tagged(
            1205.0,
            0.6,
            "EA5/DH0YAH RK4FF RR73",
            StreamDecodeProvenance::A7Memory,
        )];
        let jtdx = [tagged(
            1206.0,
            0.8,
            "EA5/DH0YAH RK4FF RR73",
            StreamDecodeProvenance::JtdxDeep,
        )];

        let evidence = build_passive_evidence_store_from_tagged(&wsjtx, &jtdx);

        assert_eq!(evidence.rows().len(), 1);
        assert_eq!(evidence.rows()[0].confidence, DecodeConfidence::Assisted);
        assert!(!evidence.rows()[0].import_eligible);
    }

    #[test]
    fn passive_evidence_store_does_not_import_a8_list_decodes() {
        let wsjtx = [tagged(
            1000.0,
            0.5,
            "K1JT BG5ATV PM00",
            StreamDecodeProvenance::A8List,
        )];
        let jtdx: [StreamDecodedWithProvenance; 0] = [];

        let evidence = build_passive_evidence_store_from_tagged(&wsjtx, &jtdx);

        assert_eq!(evidence.rows().len(), 1);
        assert_eq!(evidence.rows()[0].confidence, DecodeConfidence::Assisted);
        assert!(!evidence.rows()[0].import_eligible);
    }
}

#[path = "../experiment/engine/hybrid/partners/mod.rs"]
pub(crate) mod partners;
