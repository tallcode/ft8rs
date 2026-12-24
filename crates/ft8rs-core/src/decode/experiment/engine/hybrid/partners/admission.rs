//! B21 ordinary JTDX display policy only. Never use the result to change the
//! peer bus, histories, seeds or another path. For standard CQ, mirror the
//! geography check of JTDX 2a0e2bea lib/chkfalse8.f90 lines 90-102.
//! A valid pairing is a plausibility check, not independent RF evidence.
use super::{geography, StreamDecodedMessage};
use crate::decode::{cooperative::recovery, lib_jtdx::chkgrid};
use crate::plan::A7Delivery;
use serde::Serialize;
#[derive(Serialize)]
pub(super) struct Decision {
    pub accepted: bool,
    pub flags: Option<u8>,
    pub coarse: Option<bool>,
    pub shape: bool,
    pub reason: &'static str,
}
fn standard(text: &str) -> Option<(&str, &str)> {
    let mut parts = text.split_ascii_whitespace();
    if parts.next()? != "CQ" {
        return None;
    }
    let id = parts.next()?;
    let locator = parts.next()?;
    if parts.next().is_some() || !chkgrid::is_grid4(locator) || locator == "RR73" {
        return None;
    }
    let call = id
        .strip_suffix("/R")
        .or_else(|| id.strip_suffix("/P"))
        .unwrap_or(id);
    if !(3..=11).contains(&call.len())
        || !call
            .bytes()
            .all(|x| x.is_ascii_uppercase() || x.is_ascii_digit())
        || !call.bytes().any(|x| x.is_ascii_digit())
        || !call.bytes().any(|x| x.is_ascii_uppercase())
    {
        return None;
    }
    Some((call, locator))
}
pub(super) fn decide(mode: A7Delivery, row: &StreamDecodedMessage, lo: f64, hi: f64) -> Decision {
    let shape = recovery::eligible_shape(row, lo, hi);
    let fields = standard(&row.msg);
    let flag = fields.map(|(c, g)| geography::check(c, g));
    let coarse = fields.map(|(c, g)| {
        let old = chkgrid::chkgrid(c, g);
        old.lgvalid && !old.lwrongcall
    });
    let (accepted, reason) = match mode {
        A7Delivery::Allow => (true, "unrestricted"),
        A7Delivery::Suppress => (false, "suppressed"),
        A7Delivery::Grid if !shape => (false, "unverified_payload"),
        A7Delivery::Grid => match flag {
            None => (false, "unsupported_format"),
            Some(f) if f.compatible() => (true, "compatible"),
            Some(_) => (false, "grid_mismatch"),
        },
    };
    Decision {
        accepted,
        reason,
        flags: flag.map(|f| f.0),
        coarse,
        shape,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b21_cq_format_is_conservative() {
        assert_eq!(standard("CQ BG5ATV/P OL88"), Some(("BG5ATV", "OL88")));
        for s in [
            "CQ DX K1ABC FN42",
            "CQ <...> EN21",
            "CQ U2XYZ RR73",
            "W1X W2Z FN20",
            "CQ K1ABC IO1!",
            "CQ XX99/AA IO89",
        ] {
            assert!(standard(s).is_none(), "{}", s);
        }
        assert!(geography::check("K1ABC", "FN42").compatible());
        assert!(!geography::check("K1ABC", "JO21").compatible());
    }
    #[test]
    fn b21_grid_requires_matching_codeword() {
        use crate::decode::{genft8::get_ft8_tones_from_77bits, packjt77::pack77};
        let mut m = StreamDecodedMessage {
            msg: "CQ K1ABC FN42".into(),
            freq: 1200.,
            snr: -20.,
            sync: 1.,
            dt: 0.,
            itone: [0; 79],
        };
        assert!(!decide(A7Delivery::Grid, &m, 200., 3000.).accepted);
        m.itone = get_ft8_tones_from_77bits(&pack77(&m.msg));
        assert!(decide(A7Delivery::Grid, &m, 200., 3000.).accepted);
        m.itone[22] ^= 1;
        assert!(!decide(A7Delivery::Grid, &m, 200., 3000.).accepted);
    }
}
