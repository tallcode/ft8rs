//! FT8 Hybrid display admission. Keep this independent of evidence, native
//! memories, peer observations and the offline choice of primary carrier.
mod call;
mod prefix;
mod recent;

use crate::decode::experiment::valid_tones;
use crate::stream::session::{
    StreamDecodeProvenance as Source, StreamDecodedWithProvenance as Row, WsjtxApType as Ap,
};
use crate::{DecodeMode, DecodeProfile, StreamDecodeConfig};
use call::{Call, Grade};
use prefix::Prefixes;

pub(crate) fn validate_local_cty() -> Result<(), String> {
    Prefixes::local().map(drop)
}

pub(super) struct Filter {
    prefixes: Prefixes,
    recent: recent::Recent,
}
impl Filter {
    fn new(prefixes: Prefixes) -> Self {
        Self {
            prefixes,
            recent: recent::Recent::default(),
        }
    }

    pub(super) fn configured(config: &StreamDecodeConfig) -> Option<Self> {
        if config.hybrid_callsign_filter
            && config.mode == DecodeMode::Ft8
            && config.profile == DecodeProfile::Hybrid
        {
            // A failed load must never turn a partial prefix table into a veto.
            Prefixes::local().ok().map(Self::new)
        } else {
            None
        }
    }

    pub(super) fn accepts(&mut self, row: &Row) -> bool {
        let source = row.provenance;
        let calls = targets(&row.decode.msg, &row.decode.itone, source);
        let mut checked = false;
        let mut plausible = false;
        for token in calls.into_iter().flatten() {
            let call = Call::parse(token);
            if call.invalid {
                return false;
            }
            // A native unassisted decode can recover an unusual prefix.
            if source == Source::Regular {
                continue;
            }
            checked = true;
            if self.recent.contains(token) {
                plausible = true;
                continue;
            }
            match call.grade(&self.prefixes) {
                Grade::False => return false,
                Grade::True => plausible = true,
                Grade::Suspect => {}
            }
        }
        // Validate both fields before writing. A duplicate Regular observation
        // still contributes evidence even if another worker already displayed it.
        if source == Source::Regular {
            self.recent.observe(calls, &row.decode.itone);
        }
        !checked || plausible
    }
}

const INVERSE_GRAY: [u8; 8] = [0, 1, 3, 2, 6, 4, 5, 7];

// Read the systematic type bits directly from the FT8 data symbols.
// Source mapping: lib_wsjtx/ft8/genft8.rs and 77bit/packjt77.rs.
fn message_type(tones: &[i32; 79]) -> Option<(u8, u8)> {
    if !valid_tones(tones) {
        return None;
    }
    let bits = tones[28..33]
        .iter()
        .fold(0u16, |v, &t| (v << 3) | u16::from(INVERSE_GRAY[t as usize]));
    Some((((bits >> 1) & 7) as u8, ((bits >> 4) & 7) as u8))
}

fn resolved(word: &str) -> Option<&str> {
    let word = word.trim_end_matches(';');
    if word == "<...>" || word.is_empty() {
        return None;
    }
    Some(
        word.strip_prefix('<')
            .and_then(|w| w.strip_suffix('>'))
            .unwrap_or(word),
    )
}

// Retain field order even when a hash is unresolved. Only inspect positions
// not supplied by AP. See lib_jtdx/ft8apset.rs and native/plus/history.rs.
fn targets<'a>(text: &'a str, tones: &[i32; 79], source: Source) -> [Option<&'a str>; 2] {
    let none = [None, None];
    let kind = match message_type(tones) {
        Some((kind @ 1..=5, _)) => kind,
        Some((0, 3 | 4)) => 0,
        // Free text, telemetry, multi-recipient and unsupported payloads
        // cannot be checked as a one- or two-call exchange.
        _ => return none,
    };
    let mut words = text.split_ascii_whitespace();
    let mut first = words.next();
    if kind == 3 && first == Some("TU;") {
        first = words.next();
    }
    let (Some(a), Some(b)) = (first, words.next()) else {
        return none;
    };
    let cq = matches!(a, "CQ" | "QRZ" | "DE");
    let sender = if a == "CQ"
        && ((b.len() == 3 && b.bytes().all(|v| v.is_ascii_digit()))
            || (b.len() <= 4 && b.bytes().all(|v| v.is_ascii_uppercase())))
    {
        words.next().unwrap_or(b)
    } else {
        b
    };
    match source {
        Source::WsjtxAp(Ap::MyCall) => [None, resolved(b)],
        Source::WsjtxAp(Ap::Cq) if cq => [None, resolved(sender)],
        // Standard CQ AP supplies the CQ token. Other JTDX AP results
        // do not expose the supplied fields. Never guess those positions.
        Source::A7Memory if cq && matches!(kind, 1 | 2) => [None, resolved(sender)],
        Source::WsjtxAp(_) | Source::A7Memory | Source::ApMask | Source::A8List => none,
        _ if cq => [None, resolved(sender)],
        _ => [resolved(a), resolved(b)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StreamDecodedMessage;
    fn row(text: &str, provenance: Source) -> Row {
        let itone =
            b"3140652000000001123440320715605026423140652365175277322652026646247255223140652"
                .map(|c| i32::from(c - b'0'));
        Row {
            provenance,
            decode: StreamDecodedMessage {
                msg: text.into(),
                freq: 1796.,
                dt: 0.5,
                snr: -16.,
                sync: 0.,
                itone,
            },
        }
    }
    #[test]
    fn check_inferred_fields_only() {
        let mut filter = Filter::new(Prefixes::fixture());
        for (text, source, keep) in [
            ("CQ D1DX KN87", Source::Regular, true),
            ("CQ D1DX KN87", Source::Unknown, false),
            ("CQ B100IARU", Source::Neural, true),
            ("CQ DX B0A", Source::Experiment, true),
            ("CQ JY5", Source::Regular, false),
            ("CQ 3PAHODYGGQZ", Source::Regular, false),
            ("CQ P01EJA OG72", Source::A7Memory, false),
            ("CQ P01EJA OG72", Source::WsjtxAp(Ap::Cq), false),
            ("BG5ATV D1DX RR73", Source::Neural, true),
            ("D1DX P01EJA RR73", Source::Experiment, false),
            ("JY5 B0A RR73", Source::JtdxDeep, false),
            ("JY5 B0A RR73", Source::WsjtxAp(Ap::MyCall), true),
            ("B0A D1DX RR73", Source::WsjtxAp(Ap::MyCall), false),
            ("B0A D1DX RR73", Source::WsjtxAp(Ap::BothCalls), true),
            ("<...> D1DX RR73", Source::CooperativeRecovery, false),
            ("<...> <...> RR73", Source::Experiment, true),
        ] {
            assert_eq!(
                filter.accepts(&row(text, source)),
                keep,
                "{text} {source:?}"
            )
        }
        let mut history = row("CQ D1DX KN87", Source::A7Memory);
        history.decode.itone = [0; 79];
        assert!(filter.accepts(&history));
        history.decode.itone = [-1; 79];
        assert!(filter.accepts(&history));
    }
    #[test]
    fn first_allowed_copy_wins() {
        use super::super::delivery::Delivery;
        let mut delivery = Delivery::new(Some(Filter::new(Prefixes::fixture())));
        let mut m = row("CQ D1DX KN87", Source::Experiment);
        assert_eq!(delivery.offer(&m), None);
        assert_eq!(delivery.len(), 0);
        m.provenance = Source::Regular;
        assert_eq!(delivery.offer(&m), Some(true));
        assert_eq!(delivery.offer(&m), Some(false));
        assert_eq!(delivery.len(), 1);
        delivery.clear();
        m.provenance = Source::Neural;
        assert_eq!(delivery.offer(&m), None);
        assert_eq!(Delivery::default().offer(&m), Some(true));
    }

    fn encoded(text: &str, source: Source) -> Row {
        use crate::decode::{genft8::get_ft8_tones_from_77bits, packjt77::pack77};
        let mut msg = row(text, source);
        msg.decode.itone = get_ft8_tones_from_77bits(&pack77(text));
        msg
    }

    #[test]
    fn late_regular_updates_both_calls_only_in_this_session() {
        use super::super::delivery::Delivery;
        let session = || Delivery::new(Some(Filter::new(Prefixes::fixture())));
        let mut d = session();
        let mut pair = encoded("BG5ATV D1DX RR73", Source::Neural);
        let cq = encoded("CQ D1DX KN87", Source::JtdxDeep);
        assert_eq!(d.offer(&pair), Some(true));
        assert_eq!(d.offer(&cq), None);
        pair.provenance = Source::Regular;
        assert_eq!(d.offer(&pair), Some(false));
        d.clear();
        assert_eq!(d.offer(&cq), Some(true));
        assert_eq!(session().offer(&cq), None);
        let mut f = Filter::new(Prefixes::fixture());
        assert!(f.accepts(&pair));
        assert!(f.recent.contains("BG5ATV") && f.recent.contains("D1DX"));
        let bad = encoded("<D1DX> 3PAHODYGGQZ", Source::Neural);
        assert!(!f.accepts(&bad));
        let ap = encoded("D1DX P01EJA RR73", Source::WsjtxAp(Ap::MyCall));
        assert!(!f.accepts(&ap));
    }

    #[test]
    fn only_complete_direct_regular_fields_are_remembered() {
        let mut f = Filter::new(Prefixes::fixture());
        let mut pair = encoded("<JR5MJS> DA0FONTANE", Source::Regular);
        pair.decode.msg = "JR5MJS DA0FONTANE".into();
        assert!(f.accepts(&pair));
        assert!(!f.recent.contains("JR5MJS"));
        assert!(f.recent.contains("DA0FONTANE"));
        let mut cq = encoded("CQ D1DX KN87", Source::Regular);
        cq.decode.itone[71] ^= 1;
        assert!(f.accepts(&cq));
        cq.decode.itone = [0; 79];
        assert!(f.accepts(&cq));
        assert!(!f.recent.contains("D1DX"));
        let mut invalid = encoded("D1DX BG5ATV RR73", Source::Regular);
        invalid.decode.msg = "D1DX /BG5ATV RR73".into();
        assert!(!f.accepts(&invalid));
        assert!(!f.recent.contains("D1DX"));
    }
    #[test]
    fn assisted_repeats_cannot_keep_a_mistaken_regular_call_alive() {
        use super::super::delivery::Delivery;
        let mut session = Delivery::new(Some(Filter::new(Prefixes::fixture())));
        let mut probe = encoded("CQ P01EJA OG72", Source::A7Memory);
        assert_eq!(session.offer(&probe), None);
        // Force a format-valid but mistaken ordinary observation, even
        // though the original sample contained only the assisted hypothesis.
        probe.provenance = Source::Regular;
        assert_eq!(session.offer(&probe), Some(true));
        probe.provenance = Source::A7Memory;
        for i in 0..1000 {
            session.clear();
            assert_eq!(session.offer(&probe), Some(true), "probe {i}");
            let suffix: String = [676, 26, 1]
                .map(|n| (b'A' + ((i / n) % 26) as u8) as char)
                .into_iter()
                .collect();
            let ordinary = encoded(&format!("CQ K1{suffix} FN42"), Source::Regular);
            assert_eq!(session.offer(&ordinary), Some(true));
        }
        session.clear();
        assert_eq!(session.offer(&probe), None);
    }
}
