//! Local DX notices never use the formal decode writer or the UDP sink.
use std::collections::HashMap;
use std::io::{self, Write};

use ft8rs::stream::profile::{DxStatus, DxUpdate};
use ft8rs::SlotTimestamp;

#[derive(Default)]
pub(crate) struct Notices {
    slot: Option<SlotTimestamp>,
    shown: HashMap<u32, String>,
}

impl Notices {
    pub(crate) fn observe(&mut self, time: &SlotTimestamp, update: DxUpdate) {
        if let Some(line) = self.notice(time, update) {
            // A disconnected diagnostic stream must not lose formal output.
            let _ = writeln!(io::stderr().lock(), "{line}");
        }
    }

    fn notice(&mut self, time: &SlotTimestamp, update: DxUpdate) -> Option<String> {
        let Some(signal) = update.signal else {
            self.shown.clear();
            self.slot = None;
            return None;
        };
        if self.slot.as_ref() != Some(time) {
            self.slot = Some(time.clone());
            self.shown.clear();
        }
        // The observer only exposes messages from the requested sender.
        // Position-only traces have no text. Formal rows use stdout instead.
        if signal.status != DxStatus::Weak || signal.text.is_empty() || update.target.is_empty() {
            return None;
        }
        let hash = signal
            .hash_bits
            .map_or_else(String::new, |bits| format!(" [hash {bits}-bit]"));
        let conflict = if signal.identity_conflict {
            " [identity conflict]"
        } else {
            ""
        };
        let body = format!("{}{hash}{conflict}", signal.text);
        if self.shown.get(&signal.id) == Some(&body) {
            return None;
        }
        let line = format!(
            "{} DX weak #{} {:+.2}s {:.1}Hz {body} exp",
            time.format_time(),
            signal.id,
            signal.dt,
            signal.freq
        );
        self.shown.insert(signal.id, body);
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ft8rs::stream::profile::DxSignal;
    use ft8rs::stream::session::StreamDecodeProvenance;

    #[test]
    fn dx_local_notices_only_print_weak_text_and_revisions_once_per_slot() {
        let time = SlotTimestamp::parse("120000").unwrap();
        let mut notices = Notices::default();
        let mut event = DxUpdate {
            target: "VP8CC".into(),
            mycall: "W3XYZ".into(),
            grid: None,
            tx_parity: None,
            signal: Some(DxSignal {
                id: 3,
                status: DxStatus::Trace,
                freq: 378.,
                dt: 0.23,
                snr: None,
                text: "W3XYZ RR73; JA3QRT <VP8CC> -18".into(),
                provenance: StreamDecodeProvenance::Experiment,
                itone: [0; 79],
                hash_bits: Some(10),
                identity_conflict: false,
            }),
        };
        assert!(notices.notice(&time, event.clone()).is_none());
        event.signal.as_mut().unwrap().status = DxStatus::Weak;
        let first = notices.notice(&time, event.clone()).unwrap();
        assert_eq!(
            first,
            "120000 DX weak #3 +0.23s 378.0Hz W3XYZ RR73; JA3QRT <VP8CC> -18 [hash 10-bit] exp"
        );
        event.signal.as_mut().unwrap().freq += 0.25;
        assert!(notices.notice(&time, event.clone()).is_none());
        event.signal.as_mut().unwrap().identity_conflict = true;
        assert!(notices
            .notice(&time, event.clone())
            .unwrap()
            .ends_with("[identity conflict] exp"));
        event.signal.as_mut().unwrap().status = DxStatus::Formal;
        assert!(notices.notice(&time, event.clone()).is_none());
        event.signal.as_mut().unwrap().status = DxStatus::Weak;
        assert!(notices
            .notice(&time.add_seconds(15), event.clone())
            .is_some());
        event.signal = None;
        assert!(notices.notice(&time, event).is_none());
        assert!(notices.shown.is_empty());
    }
}
