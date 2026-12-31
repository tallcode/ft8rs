//! Narrow display-only projection. Do not serialize raw signals, guesses,
//! hidden trace positions or inferred station identities into the WebView.
use super::{DxLog, DxStatus, Row, SlotKey};
use crate::app::decode_log::{is_grid4, slot_label};
use crate::app::decode_table::{message, row_patch, selected_rx};
use serde_json::{json, Value};

fn status(s: DxStatus) -> &'static str {
    match s {
        DxStatus::Formal => "formal",
        DxStatus::Weak => "weak",
        DxStatus::Trace => "trace",
    }
}

fn utc(slot: i64, colon: bool) -> String {
    let sec = (slot * 15).rem_euclid(86_400);
    let sep = if colon { ":" } else { "" };
    format!(
        "{:02}{sep}{:02}{sep}{:02}",
        sec / 3600,
        sec / 60 % 60,
        sec % 60
    )
}

impl Row {
    fn divider(&self) -> String {
        slot_label(SlotKey::utc(self.slot as u64), self.slot_band)
    }

    fn entry(&self) -> Value {
        let time = utc(self.slot, false);
        let mut value = if self.status == DxStatus::Trace {
            message(&time, "—", "—", "—", &["—"], "")
        } else {
            let db = self
                .snr
                .map_or_else(|| "—".to_owned(), |n| format!("{n:.0}"));
            let words: Vec<_> = self.body.split_whitespace().collect();
            message(
                &time,
                &db,
                &format!("{:.1}", self.dt),
                &format!("{:.0}", self.freq),
                &words,
                self.source,
            )
        };
        value["status"] = Value::from(status(self.status));
        value
    }
}

impl DxLog {
    pub(in crate::app) fn matches(&self, target: &str, own: &str) -> bool {
        self.target.eq_ignore_ascii_case(target.trim())
            && self.operator.eq_ignore_ascii_case(own.trim())
    }

    pub(in crate::app) fn identity(&self) -> (String, String) {
        (self.target.clone(), self.operator.clone())
    }

    pub(in crate::app) fn side(&self) -> Value {
        let tracks: Vec<_> = self
            .tracks
            .iter()
            .map(|t| {
                json!({
                    "freq":format!("{:.0}",t.freq),"rounds":t.rounds.map(|s|s.map(status))
                })
            })
            .collect();
        let grid = self.manual_grid.as_ref().or(self.grid.as_ref());
        json!({"grid":grid, "last":self.last_decode.map(|slot|utc(slot,true)), "tracks":tracks})
    }

    pub(in crate::app) fn patch(&mut self, reset: bool) -> Option<Value> {
        let (from, drop) = self.changes.take(reset)?;
        let keep = from.min(self.rows.len());
        let mut tail = Vec::with_capacity(self.rows.len() - keep);
        let mut previous = None;
        for r in self.rows.range(keep..) {
            let mut entry = r.entry();
            if previous != Some(r.slot) {
                entry["slot"] = Value::from(r.divider());
            }
            previous = Some(r.slot);
            tail.push(entry);
        }
        let head = (drop > 0 && keep > 0).then(|| self.rows[0].divider());
        Some(row_patch(drop, keep, head, tail))
    }

    pub(in crate::app) fn track_frequency(&self, index: usize) -> Option<String> {
        self.tracks.get(index).map(|t| selected_rx(t.freq))
    }

    pub(in crate::app) fn selection(
        &self,
        index: usize,
    ) -> Option<(String, String, Option<String>)> {
        let row = self.rows.get(index)?;
        if row.status != DxStatus::Formal {
            return None;
        }
        let grid = row
            .body
            .split_whitespace()
            .next_back()
            .filter(|s| *s != "RR73" && is_grid4(s))
            .map(str::to_owned);
        Some((self.target.clone(), selected_rx(row.freq), grid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DxStatus::{Formal, Trace, Weak};

    fn sample(status: DxStatus) -> Row {
        Row {
            slot: 1,
            slot_band: Some("20m"),
            id: 1,
            status,
            freq: 444.,
            dt: 0.2,
            snr: (status == Formal).then_some(-20.),
            body: "K8VAR RR73; W9XYZ <EA8/DL1ABC> +04".into(),
            source: "exp",
        }
    }

    #[test]
    fn traces_never_leak_coordinates_body_or_provenance() {
        let row = sample(Trace).entry();
        for field in ["db", "dt", "freq"] {
            assert_eq!(row[field], "—");
        }
        assert_eq!(row["tag"], "");
        assert_eq!(row["words"], json!(["—"]));
        assert_eq!(row["calls"], json!([]));
        assert_eq!(row["status"], "trace");
    }

    #[test]
    fn confidence_is_a_single_field_and_only_a_formal_row_can_be_selected() {
        let mut log = DxLog {
            target: "3B8FF".into(),
            operator: "K8VAR".into(),
            ..DxLog::default()
        };
        for status in [Formal, Weak, Trace] {
            let mut row = sample(status);
            row.body = "K8VAR 3B8FF -09".into();
            if status == Formal {
                row.source = "NN";
            }
            log.rows.push_back(row);
        }
        let patch = log.patch(true).unwrap();
        let rows = patch["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(
            rows[0]["slot"],
            "------ 1970-01-01 - 00:00:15 UTC - 20m - FT8 ------"
        );
        assert!(rows[1].get("slot").is_none());
        assert_eq!(rows[0]["tag"], "NN");
        assert_eq!(rows[1]["tag"], "exp");
        assert_eq!(rows[1]["db"], "—");
        for (i, expected) in ["formal", "weak", "trace"].into_iter().enumerate() {
            assert_eq!(rows[i]["status"], expected);
            assert_eq!(log.selection(i).is_some(), i == 0);
        }
    }

    #[test]
    fn an_upgrade_replaces_its_slot_and_silent_turns_update_only_the_sidebar() {
        let mut log = DxLog::default();
        log.observe(1, None, Some(sample(Weak)));
        log.patch(true);
        log.observe(1, None, Some(sample(Formal)));
        let patch = log.patch(false).unwrap();
        assert_eq!(patch["keep"], 0);
        assert_eq!(patch["rows"].as_array().unwrap().len(), 1);
        assert_eq!(patch["rows"][0]["status"], "formal");
        log.observe(3, None, None);
        assert!(log.patch(false).is_none());
        assert_eq!(
            log.side()["tracks"][0]["rounds"],
            json!([null, "formal", null])
        );
        assert_eq!(log.side()["last"], "00:00:15");
        log.clear();
        assert_eq!(log.patch(false).unwrap()["rows"], json!([]));
        assert_eq!(log.track_frequency(0).as_deref(), Some("444"));
    }
}
