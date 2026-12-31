//! Slot-ordered receive history. Filtering affects projection only. Even
//! hidden observations take part in comparison and the retention bound.
mod changes;
mod comparison;
mod message;

use std::collections::VecDeque;
use std::ops::RangeBounds;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) use changes::{next_view_id, Changes};
pub(super) use message::{call_candidate, fill_target_context, provenance_tag, sender};
use message::{
    clean_message, filterable_message, ft8_payload, local_annotations, local_display_message,
    norm_tokens,
};

const MAX_ROWS: usize = 20_000;

/// A clock step begins a new timeline, including when UTC moves backwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SlotKey {
    pub(super) clock_segment: u64,
    pub(super) utc_slot: u64, // enclosing 15-second UTC interval
    second_half: bool,
    ft4: bool,
}

impl SlotKey {
    pub(super) fn start_ms(self) -> u64 {
        self.utc_slot * 15_000 + u64::from(self.second_half) * 7500
    }
    fn set_mode(&mut self, mode: ft8rs::DecodeMode, ms: u32) {
        self.ft4 = mode == ft8rs::DecodeMode::Ft4;
        // Native six-digit UTC text can label a 7.5 s slot with second 07.
        self.second_half = self.ft4 && ms % 15_000 >= 7000;
    }
    pub(super) fn utc(utc_slot: u64) -> Self {
        Self {
            clock_segment: 0,
            utc_slot,
            second_half: false,
            ft4: false,
        }
    }
}

/// Where a decode row came from, for the compare-mode coloring.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum DecodeSource {
    Local,
    External,
    Both,
}

#[cfg_attr(test, derive(Clone, Debug, PartialEq))]
pub(super) struct Row {
    pub(super) view_id: u64,
    pub(super) utc: String,
    pub(super) snr: i32,
    pub(super) body: String,
    pub(super) tags: String,
    pub(super) slot: SlotKey,
    // Label captured when the first decode for this slot entered the log.
    pub(super) slot_band: Option<&'static str>,
    // A paired row displays the local measurement and also retains the UDP one.
    paired_external: Option<(f64, f64)>,
    pub(super) freq: f64,
    pub(super) dt: f64,
    pub(super) tokens: Vec<String>,
    pub(super) source: DecodeSource,
    filterable: Option<FilterableMessage>,
}

impl Row {
    fn local_filterable(&self) -> Option<FilterableMessage> {
        if self.source == DecodeSource::Local {
            self.filterable
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FilterableMessage {
    Contest,
    Telemetry,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct DisplayFilters {
    pub(super) hide_contest: bool,
    pub(super) hide_telemetry: bool,
}

impl DisplayFilters {
    #[cfg(test)]
    const NONE: Self = Self {
        hide_contest: false,
        hide_telemetry: false,
    };

    fn hides(self, row: &Row) -> bool {
        match row.local_filterable() {
            Some(FilterableMessage::Contest) => self.hide_contest,
            Some(FilterableMessage::Telemetry) => self.hide_telemetry,
            None => false,
        }
    }
}

#[derive(Default)]
pub(super) struct DecodeLog {
    rows: VecDeque<Row>,
    filters: DisplayFilters,
    // The visible count lets projection keep the prefix without walking it.
    visible_count: usize,
    pub(super) changes: Changes,
}

impl DecodeLog {
    pub(super) fn batch(&mut self, tolerance: f64, filters: DisplayFilters) -> DecodeBatch<'_> {
        if self.filters != filters {
            self.refilter(filters);
        }
        DecodeBatch {
            log: self,
            tolerance,
        }
    }

    #[cfg(test)]
    pub(super) fn rows(&self) -> &VecDeque<Row> {
        &self.rows
    }

    pub(super) fn visible_count(&self) -> usize {
        self.visible_count
    }

    pub(super) fn visible(
        &self,
        range: impl RangeBounds<usize>,
    ) -> impl DoubleEndedIterator<Item = &Row> {
        self.rows
            .range(range)
            .filter(|row| !self.filters.hides(row))
    }

    pub(super) fn refilter(&mut self, filters: DisplayFilters) {
        self.filters = filters;
        self.visible_count = self.visible(..).count();
        self.changes.reset();
    }

    pub(super) fn clear(&mut self) {
        self.rows.clear();
        self.visible_count = 0;
        self.changes.reset();
    }
}

pub(super) struct DecodeBatch<'a> {
    log: &'a mut DecodeLog,
    tolerance: f64,
}

impl DecodeBatch<'_> {
    pub(super) fn insert(&mut self, mut incoming: Row) {
        let log = &mut self.log;
        let low = log.rows.partition_point(|row| row.slot < incoming.slot);
        let high = log.rows.partition_point(|row| row.slot <= incoming.slot);
        if let Some(offset) =
            comparison::matching_index(log.rows.range(low..high), &incoming, self.tolerance)
        {
            let row = &mut log.rows[low + offset];
            // A hidden local message can become visible when paired with UDP.
            log.visible_count -= usize::from(!log.filters.hides(row));
            comparison::merge(row, &incoming);
            log.visible_count += usize::from(!log.filters.hides(row));
            log.changes.changed(low);
            return;
        }
        if low < high {
            incoming.slot_band = log.rows[low].slot_band;
        }
        log.changes.changed(high);
        log.visible_count += usize::from(!log.filters.hides(&incoming));
        log.rows.insert(high, incoming);
        // Evict immediately so later observations cannot match expired rows.
        if log.rows.len() > MAX_ROWS {
            let first = log.rows.pop_front().unwrap();
            let visible = usize::from(!log.filters.hides(&first));
            log.visible_count -= visible;
            log.changes.evict(1, visible);
        }
    }
}

fn absolute_slot(slot_of_day: u32, now_seconds: u64) -> u64 {
    const SLOTS_PER_DAY: u64 = 5760;
    let current = now_seconds / 15;
    let today = current / SLOTS_PER_DAY * SLOTS_PER_DAY + u64::from(slot_of_day);
    [
        today.saturating_sub(SLOTS_PER_DAY),
        today,
        today + SLOTS_PER_DAY,
    ]
    .into_iter()
    .min_by_key(|candidate| candidate.abs_diff(current))
    .unwrap()
}

#[cfg(test)]
pub(super) fn separator_label(utc_slot: u64, band: Option<&str>) -> String {
    slot_label(SlotKey::utc(utc_slot), band)
}
pub(super) fn slot_label(slot: SlotKey, band: Option<&str>) -> String {
    let seconds = slot.start_ms() / 1000;
    let frac = if slot.second_half { ".5" } else { "" };
    let mode = if slot.ft4 { "FT4" } else { "FT8" };
    let days = (seconds / 86_400) as i64;
    let time = seconds % 86_400;
    // Civil date from Unix days (Gregorian calendar).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    let band = band.map_or_else(String::new, |band| format!("{band} - "));
    format!(
        "------ {year:04}-{month:02}-{day:02} - {:02}:{:02}:{:02}{frac} UTC - {band}{mode} ------",
        time / 3_600,
        time / 60 % 60,
        time % 60,
    )
}

/// Format a UTC time-of-day given in milliseconds since midnight as `HHMMSS`
/// (matching `SlotTimestamp::format_time`), for external decode rows.
fn format_ms_time(ms: u32) -> String {
    let s = ms / 1000;
    format!(
        "{:02}{:02}{:02}{}",
        s / 3600,
        (s / 60) % 60,
        s % 60,
        if ms % 1000 == 500 { ".5" } else { "" }
    )
}

/// Map a time of day to its nearest real slot, including late midnight rows.
fn received_slot(mode: ft8rs::DecodeMode, ms: u32) -> SlotKey {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut slot = SlotKey::utc(absolute_slot(ms / 15_000, now));
    slot.set_mode(mode, ms);
    slot
}

pub(super) fn local_decode_row(record: ft8rs_engine::protocol::DecodeRecord) -> Row {
    let payload = ft8_payload(&record.row.itone);
    let mut slot = received_slot(record.mode, record.timestamp.milliseconds_since_midnight());
    if let Some(seconds) = record
        .timestamp
        .unix_seconds_utc()
        .filter(|&seconds| seconds >= 0)
    {
        slot.utc_slot = seconds as u64 / 15;
    }
    let message = &record.row.msg;
    Row {
        view_id: next_view_id(),
        slot,
        slot_band: None,
        paired_external: None,
        utc: record.timestamp.format_time(),
        snr: record.row.snr.round() as i32,
        freq: record.row.freq,
        dt: record.row.dt,
        body: local_display_message(message, payload.as_ref()),
        tags: local_annotations(message, record.provenance),
        tokens: norm_tokens(message),
        source: DecodeSource::Local,
        filterable: filterable_message(payload.as_ref(), message),
    }
}

pub(super) fn external_decode_row(decode: crate::wsjtx_udp::ExternalDecode) -> Row {
    Row {
        view_id: next_view_id(),
        slot: received_slot(decode.mode, decode.ms_since_midnight),
        slot_band: None,
        paired_external: None,
        utc: format_ms_time(decode.ms_since_midnight),
        snr: decode.snr,
        freq: decode.freq as f64,
        dt: decode.dt,
        body: clean_message(&decode.message),
        tags: String::new(),
        tokens: norm_tokens(&decode.message),
        source: DecodeSource::External,
        filterable: None,
    }
}

#[cfg(test)]
mod tests;
