//! Slot-local DX updates and a three-transmission display history.
//! Nothing in this module publishes a decode or feeds receiver state.
use std::collections::VecDeque;

use ft8rs::stream::profile::{DxSignal, DxStatus, DxUpdate};
use ft8rs::stream::session::{DecodeProfile, StreamDecodeConfig};
use ft8rs::SlotTimestamp;

mod alert;
mod database;
pub(super) use database::CallDatabase;
mod path;
pub(super) use path::GridPath;
#[cfg(test)]
mod tests;
mod view;
use super::decode_log::{next_view_id, Changes, SlotKey};

const MAX_ROWS: usize = 20_000;
// Presentation-only association windows. Keep them well below the spacing
// between Fox streams. A position-only observation must also agree in time.
const TRACK_HZ: f64 = 8.0;
const TRACE_HZ: f64 = 5.0;
const TRACE_DT: f64 = 0.3;

#[derive(Clone)]
struct Track {
    freq: f64,
    dt: f64,
    rounds: [Option<DxStatus>; 3],
}

impl Track {
    fn advance(&mut self, count: usize) {
        let shift = count.min(3);
        self.rounds.rotate_left(shift);
        self.rounds[3 - shift..].fill(None);
    }

    fn active(&self) -> bool {
        self.rounds
            .iter()
            .any(|state| matches!(state, Some(DxStatus::Formal | DxStatus::Weak)))
    }
}

struct Row {
    slot: i64,
    slot_band: Option<&'static str>,
    signal_id: u32,
    view_id: u64,
    status: DxStatus,
    freq: f64,
    dt: f64,
    snr: Option<f64>,
    body: String,
    source: &'static str,
}

impl Row {
    fn from_signal(slot: i64, slot_band: Option<&'static str>, signal: DxSignal) -> Self {
        let source = super::decode_log::provenance_tag(signal.provenance);
        Self {
            slot,
            slot_band,
            signal_id: signal.id,
            view_id: next_view_id(),
            status: signal.status,
            freq: signal.freq,
            dt: signal.dt,
            snr: signal.snr,
            body: signal.text,
            source,
        }
    }
}

#[derive(Default)]
pub(super) struct DxLog {
    target: String,
    operator: String,
    manual_grid: Option<String>,
    grid: Option<String>,
    grid_from_slot: i64,
    minimum_slot: i64,
    round: Option<i64>,
    last_decode: Option<i64>,
    last_call_slot: Option<i64>,
    rows: VecDeque<Row>,
    // Each revision of the current slot starts from the same prior tracks.
    // This prevents a superseded weak candidate from leaving a ghost carrier.
    prior: Vec<Track>,
    tracks: Vec<Track>,
    pub(super) changes: Changes,
}

impl DxLog {
    pub(super) fn for_config(config: &StreamDecodeConfig) -> Option<Self> {
        if config.profile != DecodeProfile::Dx {
            return None;
        }
        Some(Self {
            target: config.hiscall.clone()?,
            operator: config.mycall.clone().unwrap_or_default(),
            manual_grid: config.hisgrid.clone(),
            minimum_slot: chrono::Utc::now().timestamp().div_euclid(15),
            changes: Changes::fresh(),
            ..Self::default()
        })
    }

    // A grid edit doesn't reset the tracks. On clearing an override, an
    // in-flight slot can still echo the old grid until the next boundary.
    pub(super) fn set_manual_grid(&mut self, grid: Option<String>) {
        if grid != self.manual_grid {
            self.manual_grid = grid;
            self.grid = None;
            self.grid_from_slot = chrono::Utc::now().timestamp().div_euclid(15) + 1;
        }
    }

    /// Returns true once per slot for a direct formal call to this operator.
    pub(super) fn accept(
        &mut self,
        timestamp: &SlotTimestamp,
        update: DxUpdate,
        band_at_ms: impl FnOnce(u64) -> Option<&'static str>,
    ) -> bool {
        // Live capture stamps are absolute, including across UTC midnight.
        let Some(seconds) = timestamp.unix_seconds_utc() else {
            return false;
        };
        let slot = seconds.div_euclid(15);
        if slot < self.minimum_slot
            || !update.target.eq_ignore_ascii_case(&self.target)
            || !update.mycall.eq_ignore_ascii_case(&self.operator)
        {
            return false;
        }
        self.minimum_slot = slot;
        if self.manual_grid.is_none() && slot >= self.grid_from_slot {
            self.grid = update.grid;
        }
        let called = self.last_call_slot != Some(slot)
            && update
                .signal
                .as_ref()
                .is_some_and(|s| alert::direct_call(s, &self.target, &self.operator));
        if called {
            self.last_call_slot = Some(slot);
        }
        let row = update.signal.map(|signal| {
            // Preserve the first displayed band even when a weak row is revised.
            let band = match self.rows.back() {
                Some(last) if last.slot == slot => last.slot_band,
                _ => band_at_ms(slot as u64 * 15_000),
            };
            Row::from_signal(slot, band, signal)
        });
        self.observe(slot, update.tx_parity, row);
        called
    }

    fn observe(&mut self, slot: i64, parity: Option<u8>, row: Option<Row>) {
        let status = row.as_ref().map(|r| r.status);
        let decoded = matches!(status, Some(DxStatus::Formal | DxStatus::Weak));
        // The intervening 15 s slot is normally the caller's turn. A real
        // target transmission may re-anchor parity, an empty slot never does.
        let expected = self.round.map(|last| last.rem_euclid(2) as u8).or(parity);
        let on_turn = expected == Some(slot.rem_euclid(2) as u8);
        if !on_turn && !decoded {
            return;
        }
        // Keep an off-turn weak row in the log without moving an established
        // clock. A later formal update of that id can still re-anchor it.
        if !on_turn && !self.tracks.is_empty() && status == Some(DxStatus::Weak) {
            if let Some(row) = row {
                self.upsert(row);
            }
            return;
        }
        if self.round != Some(slot) {
            if let Some(last) = self.round {
                let skipped = ((slot - last + 1) / 2).min(3) as usize;
                for track in &mut self.tracks {
                    track.advance(skipped);
                }
                // A trace never renews a carrier on its own.
                self.tracks.retain(Track::active);
            }
            self.prior.clone_from(&self.tracks);
            self.round = Some(slot);
        }
        if let Some(row) = row {
            self.upsert(row);
        }
    }

    fn upsert(&mut self, mut row: Row) {
        if !row.freq.is_finite() || !row.dt.is_finite() {
            return;
        }
        if row.status == DxStatus::Trace && !self.prior.iter().any(|t| trace_matches(t, &row)) {
            return;
        }
        let slot = row.slot;
        let first = self.rows.partition_point(|r| r.slot < slot);
        let existing = self
            .rows
            .range(first..)
            .position(|r| r.signal_id == row.signal_id);
        if let Some(offset) = existing {
            let old = &self.rows[first + offset];
            if rank(old.status) > rank(row.status) {
                return;
            }
            row.view_id = old.view_id;
        }
        if row.status == DxStatus::Formal {
            self.last_decode = Some(slot);
        }
        if let Some(offset) = existing {
            self.rows[first + offset] = row;
        } else {
            self.rows.push_back(row);
        }
        self.changes.changed(first);
        if self.rows.len() > MAX_ROWS {
            self.rows.pop_front();
            self.changes.evict(1, 1);
        }
        if self.round != Some(slot) {
            return;
        }
        let first = self.rows.partition_point(|r| r.slot < slot);
        self.tracks.clone_from(&self.prior);
        for r in self
            .rows
            .range(first..)
            .filter(|r| r.status != DxStatus::Trace)
        {
            let index = nearest(&self.tracks, r, |t| (t.freq - r.freq).abs() <= TRACK_HZ);
            let track = if let Some(index) = index {
                &mut self.tracks[index]
            } else {
                self.tracks.push(Track {
                    freq: r.freq,
                    dt: r.dt,
                    rounds: [None; 3],
                });
                self.tracks.last_mut().unwrap()
            };
            if track.rounds[2].is_none_or(|s| rank(s) <= rank(r.status)) {
                track.rounds[2] = Some(r.status);
                track.freq = r.freq;
                track.dt = r.dt;
            }
        }
        // At most one hint per tracked position. A decode at that position
        // replaces the hint even when a different callback id was assigned.
        let mut index = first;
        while index < self.rows.len() {
            let r = &self.rows[index];
            if r.status == DxStatus::Trace {
                if let Some(i) = nearest(&self.tracks, r, |t| trace_matches(t, r))
                    .filter(|&i| self.tracks[i].rounds[2].is_none())
                {
                    self.tracks[i].rounds[2] = Some(DxStatus::Trace);
                } else {
                    self.rows.remove(index);
                    continue;
                }
            }
            index += 1;
        }
        self.tracks.sort_by(|a, b| a.freq.total_cmp(&b.freq));
    }

    pub(super) fn clear(&mut self) {
        self.rows.clear();
        self.changes.reset();
        // Clearing the list must not clear target tracking.
        self.prior.clone_from(&self.tracks);
    }
}

fn trace_matches(track: &Track, row: &Row) -> bool {
    (track.freq - row.freq).abs() <= TRACE_HZ && (track.dt - row.dt).abs() <= TRACE_DT
}

fn nearest(tracks: &[Track], row: &Row, eligible: impl Fn(&Track) -> bool) -> Option<usize> {
    let distance = |t: &Track| (t.freq - row.freq).abs();
    tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| eligible(t))
        .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
        .map(|(i, _)| i)
}

fn rank(status: DxStatus) -> u8 {
    match status {
        DxStatus::Formal => 2,
        DxStatus::Weak => 1,
        DxStatus::Trace => 0,
    }
}
