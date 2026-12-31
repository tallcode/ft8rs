//! Incremental projection of the ordinary and DX logs into the shared WebView.
//! Each update trims evicted messages, keeps an unchanged prefix and replaces
//! only the affected suffix. The receiver, filters and comparison stay in Rust.
use serde_json::{json, Value};

use super::decode_log::{
    call_candidate, fill_target_context, slot_label, DecodeLog, DecodeSource, DisplayItem,
};
use super::{dx::GridPath, norm, Ft8rsApp};
use crate::i18n::Locale;
use ft8rs::DecodeProfile;

#[derive(Default)]
pub(super) struct Changes {
    // Index in the model. The WebView only sees rows left by display filters.
    from: Option<usize>,
    dropped: usize,
}

impl Changes {
    pub(super) fn fresh() -> Self {
        Self {
            from: Some(0),
            dropped: 0,
        }
    }
    pub(super) fn reset(&mut self) {
        *self = Self::fresh();
    }
    pub(super) fn changed(&mut self, index: usize) {
        self.from = Some(self.from.map_or(index, |from| from.min(index)));
    }
    pub(super) fn evict(&mut self, count: usize, visible: usize) {
        self.from = self.from.map(|from| from.saturating_sub(count));
        self.dropped += visible;
    }
    pub(super) fn take(&mut self, reset: bool) -> Option<(usize, usize)> {
        let pending = std::mem::take(self);
        if reset {
            Some((0, 0))
        } else {
            pending.from.map(|index| (index, pending.dropped))
        }
    }
}

#[derive(Default)]
pub(super) struct TableState {
    revision: u64,
    context: Value,
    path: Option<GridPath>,
}

// Identify roles once for the whole message. Line wrapping and later changes
// of the operator's callsign never change the sender position.
fn sender_index(words: &[&str]) -> Option<usize> {
    match words {
        ["CQ" | "QRZ" | "DE", ..] => words
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, word)| call_candidate(word).is_some())
            .map(|(i, _)| i),
        ["TU;", ..] => Some(2),
        [_, "RR73;", ..] => Some(3),
        _ => Some(1),
    }
}

pub(super) fn selected_rx(freq: f64) -> String {
    // External senders can report frequencies beyond the supported audio range.
    (freq.round().clamp(0., 5000.) as u32).to_string()
}

pub(super) fn message(
    utc: &str,
    db: &str,
    dt: &str,
    freq: &str,
    body: &[&str],
    tag: &str,
) -> Value {
    let calls: Vec<usize> = body
        .iter()
        .enumerate()
        .filter_map(|(i, word)| call_candidate(word).map(|_| i))
        .collect();
    json!({
        "utc": utc, "db": db, "dt": dt, "freq": freq,
        "words": body, "tag": tag, "calls": calls, "sender": sender_index(body)
    })
}

fn ordinary_row(row: &super::decode_log::Row) -> Value {
    // The formatted prefix is whitespace-delimited, not byte-indexed. FT4
    // half-second times and large measurements can exceed the minimum widths.
    let mut parts = row.text.split_whitespace();
    let [utc, db, dt, freq] = std::array::from_fn(|_| parts.next().unwrap_or("—"));
    let words: Vec<_> = parts.collect();
    let (body, tags) = words.split_at(row.tokens.len().min(words.len()));
    let mut item = message(utc, db, dt, freq, body, &tags.join(" "));
    item["source"] = Value::from(match row.source {
        DecodeSource::Local => "local",
        DecodeSource::External => "external",
        DecodeSource::Both => "both",
    });
    item
}

fn ordinary_patch(log: &mut DecodeLog, reset: bool) -> Option<Value> {
    let (from, drop) = log.changes.take(reset)?;
    let (rows, items) = log.display();
    // A new row within the current slot needs no preceding messages. On
    // the first visible message of a slot include its separator as well.
    let mut start = rows.get(from).map_or(items.len(), |first| {
        items.partition_point(|item| match item {
            DisplayItem::Separator(slot, _) => *slot <= first.slot,
            DisplayItem::Decode(i) => *i < from,
        })
    });
    if start > 0 && matches!(items[start - 1], DisplayItem::Separator(..)) {
        start -= 1;
    }
    let keep = items[..start]
        .iter()
        .filter(|i| matches!(i, DisplayItem::Decode(_)))
        .count();
    let mut divider = None;
    let mut tail = Vec::with_capacity(items.len() - start);
    for item in &items[start..] {
        match *item {
            DisplayItem::Separator(slot, band) => divider = Some(slot_label(slot, band)),
            DisplayItem::Decode(i) => {
                let mut entry = ordinary_row(&rows[i]);
                if let Some(label) = divider.take() {
                    entry["slot"] = Value::from(label);
                }
                tail.push(entry);
            }
        }
    }
    // An eviction can remove the first message in a multi-message slot.
    let head = match items.first() {
        Some(DisplayItem::Separator(slot, band)) if drop > 0 && keep > 0 => {
            Some(slot_label(*slot, *band))
        }
        _ => None,
    };
    Some(row_patch(drop, keep, head, tail))
}

pub(super) fn row_patch(drop: usize, keep: usize, head: Option<String>, rows: Vec<Value>) -> Value {
    let mut patch = json!({"drop":drop,"keep":keep,"head":head});
    patch["rows"] = Value::Array(rows);
    patch
}

impl Ft8rsApp {
    pub(super) fn table_update(&mut self, reset: bool) -> Option<Value> {
        let mut target = norm(&self.preferences.hiscall).unwrap_or_default();
        let mut own = norm(&self.preferences.mycall).unwrap_or_default();
        let dx = self.preferences.profile == DecodeProfile::Dx;
        let running = self.is_monitoring();
        let active = self
            .dx
            .as_mut()
            .filter(|log| dx && (running || log.matches(&target, &own)));
        let preview = dx && active.is_none();
        let reset =
            reset || self.table.context["dx"] != dx || self.table.context["preview"] != preview;
        let (patch, mut side) = if let Some(log) = active {
            (target, own) = log.identity();
            (log.patch(reset), log.side())
        } else if dx {
            let grid = norm(&self.preferences.hisgrid);
            (
                reset.then(|| row_patch(0, 0, None, vec![])),
                json!({"grid":grid,"last":null,"tracks":[]}),
            )
        } else {
            (ordinary_patch(&mut self.decode_log, reset), Value::Null)
        };
        if dx {
            GridPath::update(
                &mut self.table.path,
                &self.preferences.mygrid.trim().to_ascii_uppercase(),
                side["grid"].as_str().unwrap_or_default(),
            );
            side["path"] = json!(self.table.path);
            side["calls"] = json!(self.preferences.dx_calls);
            side["nn_ready"] = json!(self.preferences.dx_model.is_some());
            side["alert"] = json!(self.preferences.dx_alert);
            side["alert_device"] = json!(match &self.preferences.alert_device {
                None => "unselected",
                Some(d) if self.alert_outputs.find(&d.id).is_some() => "ready",
                Some(_) => "unavailable",
            });
        }
        let context = json!({
            "zh":self.locale==Locale::Chinese, "dx":dx,"preview":preview,
            "own":own,"target":target,"compare":!dx && self.preferences.udp_in_on,
            "rx":self.preferences.nfqso,"side":side
        });
        if !reset && patch.is_none() && context == self.table.context {
            return None;
        }
        self.table.context = context;
        self.table.revision = self.table.revision.wrapping_add(1);
        let mut update = json!({"revision":self.table.revision,"context":self.table.context});
        update["patch"] = patch.unwrap_or(Value::Null);
        Some(update)
    }

    pub(super) fn table_action(&mut self, args: &Value) {
        // An in-flight click must never retune the operator to a different
        // message if a comparison, filter, profile or slot changed meanwhile.
        let dx = self.preferences.profile == DecodeProfile::Dx;
        if args["revision"].as_u64() != Some(self.table.revision) || self.table.context["dx"] != dx
        {
            return;
        }
        let action = args["action"].as_str();
        if dx {
            let Some(log) = self.dx.as_mut() else { return };
            if self.table.context["preview"] == true || log.changes.from.is_some() {
                return;
            }
            if action == Some("clear") {
                log.clear();
                return;
            }
            let Some(index) = index(args) else { return };
            match action {
                Some("choose") => {
                    let Some((target, freq, grid)) = log.selection(index) else {
                        return;
                    };
                    self.preferences.hiscall = target;
                    if let Some(grid) = grid {
                        self.preferences.hisgrid = grid;
                    }
                    self.preferences.nfqso = freq;
                }
                Some("track") => {
                    let Some(freq) = log.track_frequency(index) else {
                        return;
                    };
                    self.preferences.nfqso = freq;
                }
                _ => return,
            }
        } else {
            if self.decode_log.changes.from.is_some() {
                return;
            }
            if action == Some("clear") {
                self.decode_log.clear();
                return;
            }
            if action != Some("choose") {
                return;
            }
            let Some(index) = index(args) else { return };
            let (rows, items) = self.decode_log.display();
            let Some(row) = items
                .iter()
                .filter_map(|item| match item {
                    DisplayItem::Decode(i) => Some(&rows[*i]),
                    _ => None,
                })
                .nth(index)
            else {
                return;
            };
            fill_target_context(
                &mut self.preferences.hiscall,
                &mut self.preferences.hisgrid,
                &row.tokens,
            );
            self.preferences.nfqso = selected_rx(row.freq);
        }
        self.apply_if_changed();
    }
}

fn index(args: &Value) -> Option<usize> {
    usize::try_from(args["index"].as_u64()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::decode_log::{external_decode_row, DisplayFilters, Row};
    use crate::wsjtx_udp::ExternalDecode;

    const SHOW_ALL: DisplayFilters = DisplayFilters {
        hide_telemetry: false,
        hide_contest: false,
    };
    fn external(slot: u64, text: &str) -> Row {
        let mut row = external_decode_row(ExternalDecode {
            mode: ft8rs::DecodeMode::Ft4,
            ms_since_midnight: 7500,
            snr: -12,
            dt: 0.2,
            freq: 1108,
            message: text.to_owned(),
        });
        row.slot.utc_slot = slot;
        row.slot_band = Some("20m");
        row
    }

    #[test]
    fn compare_fold_replaces_existing_slot_including_half_second_time_and_tags() {
        let mut log = DecodeLog::default();
        log.batch(7., SHOW_ALL)
            .insert(external(0, "CQ DX 3B8FF LG89"));
        let first = ordinary_patch(&mut log, false).unwrap();
        assert_eq!(first["rows"][0]["source"], "external");
        assert_eq!(
            first["rows"][0]["slot"],
            "------ 1970-01-01 - 00:00:07.5 UTC - 20m - FT4 ------"
        );
        assert_eq!(first["rows"][0]["utc"], "000007.5");
        assert_eq!(first["rows"][0]["calls"], json!([2]));
        let mut local = external(0, "CQ DX 3B8FF LG89");
        local.source = DecodeSource::Local;
        local.text.push_str(" NN");
        log.batch(7., SHOW_ALL).insert(local);
        let merged = ordinary_patch(&mut log, false).unwrap();
        assert_eq!(merged["keep"], 0);
        assert_eq!(merged["rows"][0]["source"], "both");
        assert_eq!(merged["rows"][0]["tag"], "NN");
        assert_eq!(
            merged["rows"][0]["words"],
            json!(["CQ", "DX", "3B8FF", "LG89"])
        );
        assert!(ordinary_patch(&mut log, false).is_none());
    }

    #[test]
    fn append_late_insert_refilter_reconnect_and_clear_preserve_visible_order() {
        let mut log = DecodeLog::default();
        for (slot, keep) in [(0, 0), (2, 1), (1, 1)] {
            log.batch(7., SHOW_ALL)
                .insert(external(slot, "E51A W9XYZ RR73"));
            let patch = ordinary_patch(&mut log, false).unwrap();
            assert_eq!(patch["keep"], keep);
            assert_eq!(
                patch["rows"].as_array().unwrap().len(),
                if slot == 1 { 2 } else { 1 }
            );
        }
        let all = ordinary_patch(&mut log, true).unwrap();
        assert_eq!(all["keep"], 0);
        assert_eq!(all["rows"].as_array().unwrap().len(), 3);
        log.refilter(SHOW_ALL);
        assert_eq!(ordinary_patch(&mut log, false), Some(all));
        log.clear();
        assert_eq!(ordinary_patch(&mut log, false).unwrap()["rows"], json!([]));
    }

    #[test]
    fn append_within_busy_slot_transfers_only_the_new_message() {
        let mut log = DecodeLog::default();
        for i in 0..100 {
            log.batch(7., SHOW_ALL)
                .insert(external(0, &format!("CQ G{i}ABC IO92")));
            let patch = ordinary_patch(&mut log, false).unwrap();
            assert_eq!(patch["keep"], i);
            assert_eq!(patch["rows"].as_array().unwrap().len(), 1);
            assert_eq!(patch["rows"][0].get("slot").is_some(), i == 0);
        }
    }

    #[test]
    fn eviction_keeps_slot_label_without_resending_twenty_thousand_rows() {
        let mut log = DecodeLog::default();
        {
            let mut batch = log.batch(7., SHOW_ALL);
            for i in 0..20_000 {
                batch.insert(external(
                    i / 2,
                    if i % 2 == 0 {
                        "CQ E51A RG37"
                    } else {
                        "CQ 3B8FF LG89"
                    },
                ));
            }
        }
        log.changes.take(false);
        log.batch(7., SHOW_ALL)
            .insert(external(10_000, "CQ E51A RG37"));
        let patch = ordinary_patch(&mut log, false).unwrap();
        assert_eq!(patch["drop"], 1);
        assert_eq!(patch["keep"], 19_999);
        assert_eq!(patch["rows"].as_array().unwrap().len(), 1);
        assert_eq!(
            patch["head"],
            "------ 1970-01-01 - 00:00:07.5 UTC - 20m - FT4 ------"
        );
    }

    #[test]
    fn sender_roles_skip_grids_reports_and_direction_markers() {
        for (text, index) in [
            ("CQ DX E51A RG37", 2),
            ("CQ 072 E51A RG37", 2),
            ("JA1FWS <E51A> +02", 1),
            ("E51A VK3AMP R-14", 1),
            ("TU; JA1FWS E51A R 579 MA", 2),
            ("K1ABC RR73; JA1FWS <E51A> -08", 3),
        ] {
            let row = ordinary_row(&external(0, text));
            assert_eq!(row["sender"], index);
            assert!(row["calls"].as_array().unwrap().contains(&json!(index)));
        }
        assert_eq!(
            ordinary_row(&external(0, "JA1FWS E51A RR73"))["calls"],
            json!([0, 1])
        );
    }

    #[test]
    fn rx_selection_uses_the_full_supported_range() {
        assert_eq!(selected_rx(-1.), "0");
        assert_eq!(selected_rx(3500.4), "3500");
        assert_eq!(selected_rx(4999.7), "5000");
        assert_eq!(selected_rx(6500.), "5000");
    }
}
