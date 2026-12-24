//! Source mapping: unchanged FT8 protocol calls in ft8rs 7271a73.
//! lib_wsjtx/ft8/{chkcrc14a,encode174_91,genft8}.rs and 77bit/packjt77.rs
//! map to WSJT-X d89fe30c lib/ft8/{chkcrc14a,encode174_91,genft8}.f90
//! and lib/77bit/packjt77.f90 respectively. Details in SOURCES.md.
//! Local policy rejects all-zero or invalid words, with no hash book.
use super::{super::super::valid_tones, Row};
use crate::decode::{
    chkcrc14a::check_crc14, encode174_91::encode174_91, genft8::get_ft8_tones_from_codeword,
    packjt77::unpack77,
};

pub(super) fn tones(cw: &[u8]) -> Option<[i32; 79]> {
    if cw.len() != 174
        || cw[..77].iter().all(|&b| b == 0)
        || !check_crc14(&cw[..91])
        || encode174_91(&cw[..77]) != cw
    {
        return None;
    }
    let tones = get_ft8_tones_from_codeword(cw);
    valid_tones(&tones).then_some(tones)
}
pub(in super::super) fn parse(cw: &[u8], f: f64, dt: f64) -> Option<Row> {
    CHECK.run(cw.to_vec()).map(|(msg, tones)| Row {
        msg,
        f,
        dt,
        method: String::new(),
        tones: Some(tones),
    })
}
const CHECK: crate::foundation::Port<Vec<u8>, Option<(String, [i32; 79])>> =
    crate::foundation::Port::new("accept.graph");
pub(crate) fn register(r: &mut crate::foundation::Registry) {
    r.add(&CHECK, "graph.protocol.v1", |cw| validate(cw));
}
fn validate(cw: &[u8]) -> Option<(String, [i32; 79])> {
    let tones = tones(cw)?;
    if crate::data::conflicting_type4(cw) {
        return None;
    }
    let msg = unpack77(&cw[..77], None)?;
    if msg.trim().is_empty() || msg.contains('?') {
        return None;
    }
    Some((msg, tones))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::packjt77::pack77;
    #[test]
    fn b11_type4_cq_cannot_hide_an_acknowledgement() {
        let mut bits = pack77("CQ PJ4/K1ABC");
        assert_eq!(bits[73..77], [1, 1, 0, 0]);
        assert!(parse(&encode174_91(&bits), 500., 0.).is_some());
        for nrpt in [[0, 1], [1, 0], [1, 1]] {
            bits[71..73].copy_from_slice(&nrpt);
            let cw = encode174_91(&bits);
            assert!(tones(&cw).is_some());
            assert!(parse(&cw, 500., 0.).is_none());
        }
        bits[73] = 0;
        assert!(parse(&encode174_91(&bits), 500., 0.).is_some());
    }
    #[test]
    fn b11_field_conflicting_type4_survives_crc_but_fails_protocol() {
        let bits = b"00111101111111011000001010001101110010011111111101111100101111001100000111100"
            .map(|b| b - b'0');
        let cw = encode174_91(&bits);
        assert!(tones(&cw).is_some());
        assert_eq!(unpack77(&bits, None).as_deref(), Some("CQ S1H5L4D8/D"));
        assert!(parse(&cw, 305., 0.92).is_none());
    }
}
