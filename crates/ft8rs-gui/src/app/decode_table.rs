//! Incremental projection of the ordinary and DX logs into the shared WebView.
//! Each update trims evicted messages, keeps an unchanged prefix and replaces
//! only the affected suffix. Rust filters by message type and compares sources.
//! The WebView applies callsign substring filters to this projection.
use serde_json::{json, Value};

use super::decode_log::{
    call_candidate, fill_target_context, sender, slot_label, DecodeLog, DecodeSource,
};
use super::{dx::GridPath, station_fields::normalized, Ft8rsApp};
use crate::i18n::Locale;
use ft8rs::DecodeProfile;

#[derive(Default)]
pub(super) struct TableState {
    revision: u64,
    context: Value,
    path: Option<GridPath>,
}

pub(super) fn selected_rx(freq: f64) -> String {
    // External senders can report frequencies beyond the supported audio range.
    (freq.round().clamp(0., 5000.) as u32).to_string()
}

pub(super) fn message(
    view_id: u64,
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
        "id": view_id, "utc": utc, "db": db, "dt": dt, "freq": freq,
        "words": body, "tag": tag, "calls": calls, "sender": sender(body).map(|(index, _)| index)
    })
}

fn ordinary_row(row: &super::decode_log::Row) -> Value {
    let words: Vec<_> = row.body.split_whitespace().collect();
    let mut item = message(
        row.view_id,
        &row.utc,
        &row.snr.to_string(),
        &format!("{:.1}", row.dt),
        &(row.freq.round() as i64).to_string(),
        &words,
        &row.tags,
    );
    item["source"] = Value::from(match row.source {
        DecodeSource::Local => "local",
        DecodeSource::External => "external",
        DecodeSource::Both => "both",
    });
    item
}

fn ordinary_patch(log: &mut DecodeLog, reset: bool) -> Option<Value> {
    let (from, drop) = log.changes.take(reset)?;
    // Only visit the changed suffix and its nearest visible predecessor.
    // Separators belong to the first visible row in a slot, never to hidden ones.
    let mut previous = log.visible(..from).next_back().map(|row| row.slot);
    let mut tail = Vec::new();
    for row in log.visible(from..) {
        let mut entry = ordinary_row(row);
        if previous != Some(row.slot) {
            entry["slot"] = Value::from(slot_label(row.slot, row.slot_band));
        }
        previous = Some(row.slot);
        tail.push(entry);
    }
    let keep = log.visible_count() - tail.len();
    // An eviction can remove the first message in a multi-message slot.
    let head = if drop > 0 && keep > 0 {
        log.visible(..)
            .next()
            .map(|row| slot_label(row.slot, row.slot_band))
    } else {
        None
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
        let mut target = normalized(&self.preferences.hiscall).unwrap_or_default();
        let mut own = normalized(&self.preferences.mycall).unwrap_or_default();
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
            let grid = normalized(&self.preferences.hisgrid);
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
            side["checking"] = json!(self.resource_checks.checking());
            side["calls"] = json!(self.preferences.resources.dx_calls);
            side["nn_ready"] = json!(self.preferences.resources.dx_model.is_some());
            side["alert"] = json!(self.preferences.dx_alert);
            side["alert_device"] = json!(match &self.preferences.alert_device {
                None => "unselected",
                Some(d) if self.alert_outputs.find(&d.id).is_none() => "unavailable",
                Some(d) if self.alert_outputs.playback_failed(d) => "failed",
                Some(_) => "ready",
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
            if self.table.context["preview"] == true || log.changes.pending() {
                return;
            }
            if action == Some("clear") {
                log.clear();
                return;
            }
            let Some(index) = index(args) else { return };
            let frequency = match action {
                Some("choose") => log.formal_frequency(index),
                Some("track") => log.track_frequency(index),
                _ => None,
            };
            let Some(freq) = frequency else { return };
            self.preferences.nfqso = freq;
        } else {
            if self.decode_log.changes.pending() {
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
            let Some(row) = self.decode_log.visible(..).nth(index) else {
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

    fn contest(slot: u64) -> Row {
        let mut row =
            crate::app::decode_log::local_decode_row(ft8rs_engine::protocol::DecodeRecord {
                mode: ft8rs::DecodeMode::Ft4,
                timestamp: ft8rs::SlotTimestamp::parse("000007").unwrap(),
                row: ft8rs::stream::StreamDecodedMessage {
                    freq: 1108.,
                    dt: 0.2,
                    snr: -19.,
                    msg: "CQ K1ABC/R FN42".into(),
                    sync: 0.,
                    itone: [0; 79],
                },
                provenance: ft8rs::stream::session::StreamDecodeProvenance::Experiment,
                stage: ft8rs_engine::protocol::DecodeStage::Final,
            });
        row.slot.utc_slot = slot;
        row
    }

    #[test]
    fn projection_preserves_empty_slot_gaps_and_repeated_clock_labels() {
        let mut log = DecodeLog::default();
        let mut batch = log.batch(7., SHOW_ALL);
        for (slot, text) in [
            (10, "CQ K1ABC FN42"),
            (10, "CQ W1AW FN31"),
            (13, "CQ W1AW FN31"),
        ] {
            batch.insert(external(slot, text));
        }
        let mut repeated = external(13, "CQ W1AW FN31");
        repeated.slot.clock_segment = 1;
        batch.insert(repeated);
        let patch = ordinary_patch(&mut log, false).unwrap();
        let rows = patch["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert!(rows[0]["slot"].is_string());
        assert!(rows[1].get("slot").is_none());
        assert!(rows[2]["slot"].is_string());
        assert_eq!(rows[2]["slot"], rows[3]["slot"]);
        assert_ne!(rows[2]["id"], rows[3]["id"]);
    }

    #[test]
    fn hidden_evictee_and_visible_udp_pair_keep_incremental_counts_exact() {
        let filters = DisplayFilters {
            hide_contest: true,
            ..SHOW_ALL
        };
        let mut log = DecodeLog::default();
        let mut batch = log.batch(7., filters);
        batch.insert(contest(0));
        for i in 1..20_000 {
            batch.insert(external(i, "CQ W1AW FN31"));
        }
        log.changes.take(false);
        let hidden = contest(20_000);
        let id = hidden.view_id;
        log.batch(7., filters).insert(hidden);
        let evicted = ordinary_patch(&mut log, false).unwrap();
        assert_eq!(evicted["drop"], 0);
        assert_eq!(evicted["keep"], 19_999);
        assert_eq!(evicted["rows"], json!([]));

        log.batch(7., filters)
            .insert(external(20_000, "CQ K1ABC/R FN42"));
        let pair = ordinary_patch(&mut log, false).unwrap();
        assert_eq!(pair["keep"], 19_999);
        assert_eq!(pair["rows"].as_array().unwrap().len(), 1);
        assert_eq!(pair["rows"][0]["id"], id);
        assert_eq!(pair["rows"][0]["source"], "both");
        assert_eq!(pair["rows"][0]["db"], "-19");
        assert_eq!(pair["rows"][0]["tag"], "exp");
        assert!(pair["rows"][0]["slot"].is_string());
        assert_eq!(log.visible_count(), log.visible(..).count());
    }

    #[test]
    fn compare_fold_replaces_existing_slot_including_half_second_time_and_tags() {
        let mut log = DecodeLog::default();
        log.batch(7., SHOW_ALL)
            .insert(external(0, "CQ DX 3B8FF LG89"));
        let first = ordinary_patch(&mut log, false).unwrap();
        let id = first["rows"][0]["id"].as_u64().unwrap();
        assert_ne!(id, 0);
        assert_eq!(first["rows"][0]["source"], "external");
        assert_eq!(
            first["rows"][0]["slot"],
            "------ 1970-01-01 - 00:00:07.5 UTC - 20m - FT4 ------"
        );
        assert_eq!(first["rows"][0]["utc"], "000007.5");
        assert_eq!(first["rows"][0]["calls"], json!([2]));
        let mut local = external(0, "CQ DX 3B8FF LG89");
        assert_ne!(local.view_id, id);
        local.source = DecodeSource::Local;
        local.tags = "NN".into();
        log.batch(7., SHOW_ALL).insert(local);
        let merged = ordinary_patch(&mut log, false).unwrap();
        assert_eq!(merged["keep"], 0);
        assert_eq!(merged["rows"][0]["id"], id);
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
        let mut ids = [0; 3];
        for (slot, keep) in [(0, 0), (2, 1), (1, 1)] {
            log.batch(7., SHOW_ALL)
                .insert(external(slot, "E51A W9XYZ RR73"));
            let patch = ordinary_patch(&mut log, false).unwrap();
            let id = patch["rows"][0]["id"].as_u64().unwrap();
            assert!(!ids.contains(&id));
            ids[slot as usize] = id;
            if slot == 1 {
                // The late insertion moves slot 2 but does not replace its message.
                assert_eq!(patch["rows"][1]["id"], ids[2]);
            }
            assert_eq!(patch["keep"], keep);
            assert_eq!(
                patch["rows"].as_array().unwrap().len(),
                if slot == 1 { 2 } else { 1 }
            );
        }
        let all = ordinary_patch(&mut log, true).unwrap();
        assert_eq!(all["keep"], 0);
        assert_eq!(all["rows"].as_array().unwrap().len(), 3);
        for (index, id) in ids.into_iter().enumerate() {
            assert_eq!(all["rows"][index]["id"], id);
        }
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
    fn highlighting_and_double_click_share_the_sender() {
        for (text, index, expected_call, expected_grid) in [
            ("CQ DX E51A RG37", 2, "E51A", "RG37"),
            ("CQ 072 E51A RG37", 2, "E51A", "RG37"),
            ("QRZ DX E51A RG37", 2, "E51A", "RG37"),
            ("DE E51A RG37", 1, "E51A", "RG37"),
            ("JA1FWS <E51A> +02", 1, "E51A", ""),
            ("E51A VK3AMP R-14", 1, "VK3AMP", ""),
            ("TU; JA1FWS E51A R 579 MA", 2, "E51A", ""),
            ("K1ABC RR73; JA1FWS <E51A> -08", 3, "E51A", ""),
        ] {
            let decoded = external(0, text);
            let row = ordinary_row(&decoded);
            assert_eq!(row["sender"], index);
            assert!(row["calls"].as_array().unwrap().contains(&json!(index)));
            let mut call = "W1AW".to_owned();
            let mut grid = "FN31".to_owned();
            fill_target_context(&mut call, &mut grid, &decoded.tokens);
            assert_eq!(call, expected_call, "{text}");
            assert_eq!(grid, expected_grid, "{text}");
        }
        assert_eq!(
            ordinary_row(&external(0, "JA1FWS E51A RR73"))["calls"],
            json!([0, 1])
        );
    }

    #[test]
    fn unknown_senders_do_not_highlight_or_replace_a_target() {
        for text in [
            "CQ <...> RG37",
            "DE <...> 16A",
            "K1ABC <...> RR73",
            "TU; JA1FWS <...> R 579 MA",
            "K1ABC RR73; JA1FWS <...> -08",
            "K1ABC RR73;",
        ] {
            let decoded = external(0, text);
            assert!(ordinary_row(&decoded)["sender"].is_null(), "{text}");
            let mut call = "W1AW".to_owned();
            let mut grid = "FN31".to_owned();
            fill_target_context(&mut call, &mut grid, &decoded.tokens);
            assert_eq!((call.as_str(), grid.as_str()), ("W1AW", "FN31"), "{text}");
        }
    }

    #[test]
    fn rx_selection_uses_the_full_supported_range() {
        assert_eq!(selected_rx(-1.), "0");
        assert_eq!(selected_rx(3500.4), "3500");
        assert_eq!(selected_rx(4999.7), "5000");
        assert_eq!(selected_rx(6500.), "5000");
    }
}
