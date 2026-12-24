//! FT8 Hybrid output only. Never group the worker ledger, evidence, AP or
//! cancellation seeds. A secondary carrier cannot contribute a second vote.
use super::callsign::Filter;
use crate::decode::cooperative::same_signal;
use crate::decode::experiment::{strength::tone_power, valid_tones};
use crate::stream::session::{StreamDecodedMessage, StreamDecodedWithProvenance};

/// Whether two FT8 Hybrid rows share one display position within a slot.
/// Different carriers require matching complete tones and a close arrival.
/// Existing near-frequency and hash-display rules still apply within 5 Hz.
pub fn same_hybrid_delivery(a: &StreamDecodedMessage, b: &StreamDecodedMessage) -> bool {
    same_signal(a, b)
        || ((a.freq - b.freq).abs() > 5.
            && (a.dt - b.dt).abs() <= 0.3
            && a.freq.is_finite()
            && b.freq.is_finite()
            && a.itone == b.itone
            && valid_tones(&a.itone))
}

#[derive(Default)]
pub(super) struct Delivery {
    filter: Option<Filter>,
    first: Vec<StreamDecodedWithProvenance>,
    copies: Vec<(usize, StreamDecodedWithProvenance)>,
}

impl Delivery {
    pub(super) fn new(filter: Option<Filter>) -> Self {
        Self {
            filter,
            ..Self::default()
        }
    }

    // A rejected observation must not reserve a position or escape through
    // the supervisor's duplicate-forwarding path.
    pub(super) fn offer(&mut self, row: &StreamDecodedWithProvenance) -> Option<bool> {
        if self.conflicting_ack(row) || self.filter.as_mut().is_some_and(|f| !f.accepts(row)) {
            return None;
        }
        Some(self.admit(row))
    }

    pub(super) fn early_messages(&self) -> Vec<StreamDecodedMessage> {
        self.first.iter().map(|r| r.decode.clone()).collect()
    }

    /// A late deep hypothesis can complete an exchange that is still sending
    /// a signal report. Only veto that terminal reply at the same RF position.
    /// Never defer the earlier callback or merge concurrent stations.
    pub(super) fn conflicting_ack(&self, row: &StreamDecodedWithProvenance) -> bool {
        use crate::stream::session::StreamDecodeProvenance::JtdxDeep;
        if row.provenance != JtdxDeep {
            return false;
        }
        let ack = &row.decode;
        let Some((pair, "RRR" | "RR73" | "73")) = ack.msg.rsplit_once(' ') else {
            return false;
        };
        if pair.contains('<') || pair.split_ascii_whitespace().count() != 2 {
            return false;
        }
        self.first.iter().any(|prev| {
            let report = &prev.decode;
            let Some((old, payload)) = report.msg.rsplit_once(' ') else {
                return false;
            };
            let value = payload.strip_prefix('R').unwrap_or(payload);
            old == pair
                && matches!(value.as_bytes(), [b'+' | b'-', b'0'..=b'9', b'0'..=b'9'])
                && report.snr >= ack.snr
                && (report.freq - ack.freq).abs() <= 1.
                && (report.dt - ack.dt).abs() <= 0.04
        })
    }

    // Slot-local state only. The optional callsign filter lives for the session.
    pub(super) fn clear(&mut self) {
        self.first.clear();
        self.copies.clear();
    }
    pub(super) fn len(&self) -> usize {
        self.first.len()
    }
    // Always compare against the first arrival, never transitively through
    // copies. No FFT, audio access or reordering occurs on this path.
    pub(super) fn admit(&mut self, row: &StreamDecodedWithProvenance) -> bool {
        for (i, old) in self.first.iter().enumerate() {
            if same_hybrid_delivery(&old.decode, &row.decode) {
                // Same-frequency history may win the callback race. Retain
                // a later, genuinely decoded codeword for offline inspection.
                if (old.decode.freq - row.decode.freq).abs() > 5.
                    || (old.decode.itone == [0; 79]
                        && old.decode.msg == row.decode.msg
                        && (old.decode.dt - row.decode.dt).abs() <= 0.30
                        && valid_tones(&row.decode.itone))
                {
                    self.copies.push((i, row.clone()));
                }
                return false;
            }
        }
        self.first.push(row.clone());
        true
    }

    #[cfg(test)]
    pub(super) fn is_first(&self, row: &StreamDecodedMessage) -> bool {
        self.first.iter().any(|r| same_signal(row, &r.decode))
    }

    // Offline analysis is opt-in. Never change or issue another live callback.
    pub(super) fn primaries(&self, samples: &[f32]) -> Vec<&StreamDecodedWithProvenance> {
        let mut result: Vec<_> = self.first.iter().collect();
        for (i, candidate) in &self.copies {
            let a = &result[*i].decode;
            let b = &candidate.decode;
            if a.itone == [0; 79] && valid_tones(&b.itone) {
                result[*i] = candidate;
                continue;
            }
            let stronger = match (tone_power(samples, a), tone_power(samples, b)) {
                (Some(x), Some(y)) if x != y => y > x,
                _ => b.snr.is_finite() && (!a.snr.is_finite() || b.snr > a.snr),
            };
            if stronger {
                result[*i] = candidate;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::session::StreamDecodeProvenance;
    use std::f64::consts::TAU;

    fn row(f: f64, snr: f64) -> StreamDecodedWithProvenance {
        let mut itone = [2; 79];
        for i in [0, 36, 72] {
            itone[i..i + 7].copy_from_slice(&[3, 1, 4, 0, 6, 5, 2]);
        }
        StreamDecodedWithProvenance {
            decode: StreamDecodedMessage {
                msg: "CQ K1ABC FN42".into(),
                freq: f,
                dt: 0.,
                sync: 1.,
                snr,
                itone,
            },
            provenance: StreamDecodeProvenance::Unknown,
        }
    }

    #[test]
    fn only_veto_conflicting_deep_completion_at_same_station() {
        use StreamDecodeProvenance::*;
        let mut delivered = Delivery::default();
        let mut report = row(1600., -21.);
        report.decode.msg = "G1ABC K4XYZ R-12".into();
        report.provenance = A7Memory;
        assert!(delivered.admit(&report));
        let mut ack = row(1600.25, -24.);
        ack.provenance = JtdxDeep;
        for ending in ["RRR", "73", "RR73"] {
            ack.decode.msg = format!("G1ABC K4XYZ {ending}");
            assert!(delivered.conflicting_ack(&ack));
        }
        for message in ["K4XYZ G1ABC RR73", "G1ABC K4XY RR73", "G1ABC K4XYZ -12"] {
            ack.decode.msg = message.into();
            assert!(!delivered.conflicting_ack(&ack));
        }
        ack.decode.msg = "G1ABC K4XYZ RR73".into();
        ack.provenance = Regular;
        assert!(!delivered.conflicting_ack(&ack));
        ack.provenance = JtdxDeep;
        ack.decode.freq += 6.;
        assert!(!delivered.conflicting_ack(&ack));
        ack.decode.freq -= 6.;
        ack.decode.dt += 0.3;
        assert!(!delivered.conflicting_ack(&ack));
        ack.decode.dt -= 0.3;
        ack.decode.snr = -18.;
        assert!(!delivered.conflicting_ack(&ack));
        delivered.clear();
        ack.decode.snr = -24.;
        assert!(!delivered.conflicting_ack(&ack));
    }

    #[test]
    fn late_codeword_completes_only_the_offline_record() {
        let decoded = row(1000., -15.);
        let mut history = decoded.clone();
        history.decode.itone = [0; 79];
        history.provenance = StreamDecodeProvenance::A7Memory;
        let mut view = Delivery::default();
        assert!(view.admit(&history));
        assert!(!view.admit(&decoded));
        assert_eq!(view.len(), 1);
        assert_eq!(view.first[0].provenance, StreamDecodeProvenance::A7Memory);
        assert_eq!(view.primaries(&[])[0].decode.itone, decoded.decode.itone);
    }

    #[test]
    fn later_peak_only_affects_offline_annotation() {
        let audio: Vec<_> = (0..180000)
            .map(|i| {
                let phase = TAU * i as f64 / 12000.;
                ((phase * 1012.5).cos() + 0.05 * (phase * 1112.5).cos()) as f32
            })
            .collect();
        let mut weak = row(1100., 5.);
        weak.provenance = StreamDecodeProvenance::Neural;
        let mut stronger = row(1000., -1.);
        stronger.provenance = StreamDecodeProvenance::Experiment;
        let mut rows = Delivery::default();
        assert!(rows.admit(&weak));
        let mut other = row(1800., 1.);
        other.decode.dt = 1.;
        assert!(rows.admit(&other));
        assert!(!rows.admit(&stronger));
        assert!(!rows.admit(&weak));
        assert_eq!(rows.len(), 2);
        let annotated = rows.primaries(&audio);
        assert_eq!(annotated[0].decode.freq, 1000.);
        assert_eq!(annotated[0].provenance, StreamDecodeProvenance::Experiment);
        assert_eq!(annotated[1].decode.freq, 1800.);
        assert!(rows.is_first(&weak.decode));
        assert!(!rows.is_first(&stronger.decode));
        rows.clear();
        assert!(rows.admit(&stronger));
    }

    #[test]
    fn require_matching_tones_and_close_arrival_even_with_a_placeholder() {
        let mut a = row(700., -10.).decode;
        a.msg = "<...> G4ABC".into();
        let mut b = a.clone();
        b.freq = 800.;
        assert!(same_hybrid_delivery(&a, &b));
        b.dt = 0.301;
        assert!(!same_hybrid_delivery(&a, &b));
        b.dt = 0.;
        b.itone[10] += 1;
        assert!(!same_hybrid_delivery(&a, &b));
        a.itone = [0; 79];
        b.itone = [0; 79];
        assert!(!same_hybrid_delivery(&a, &b));
        b.freq = 705.;
        assert!(same_hybrid_delivery(&a, &b));
        b.freq = 900.;
        a.itone[0] = 9;
        b.itone = a.itone;
        assert!(!same_hybrid_delivery(&a, &b));
    }
}
