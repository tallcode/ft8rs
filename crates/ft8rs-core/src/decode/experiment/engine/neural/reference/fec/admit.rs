//! Source: ft8rs 7271a73 neural/reference/fec.rs via B13 detail.
use super::{value, Decision, Word};
use crate::decode::packjt77::{unpack77, A1, A2, A3, A4, C38, MAX22, N_TOKENS};
pub(super) struct Blocks;
pub(in super::super) fn digits(mut n: usize, alphabets: &[&[u8]]) -> Option<String> {
    let mut out = vec![0; alphabets.len()];
    for (i, a) in alphabets.iter().enumerate().rev() {
        out[i] = a[n % a.len()];
        n /= a.len();
    }
    (n == 0).then(|| String::from_utf8(out).unwrap().trim().to_string())
}
impl Blocks {
    // Coarse amateur callsign eligibility, independently summarized from
    // WSJT-X 967c85a61 country prefixes. Whole-letter allocations match
    // directly. For other blocks, check the permitted second characters,
    // including those of exact standard calls. No country or call lookup.
    fn prefix(&self, s: &str) -> bool {
        let Some((&first, rest)) = s.as_bytes().split_first() else {
            return false;
        };
        let allowed: &[u8] = match first {
            b'F' | b'G' | b'I' | b'K' | b'M' | b'N' | b'R' | b'U' | b'W' => return true,
            b'1' => b"A",
            b'2' => b"ADEIJMOQRUVW",
            b'3' => b"ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'4' => b"ABCDEFGHIJKLMOPQRSTUVWXYZ",
            b'5' => b"ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'6' => b"ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'7' => b"ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'8' => b"ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'9' => b"ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'A' => b"23456789ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'B' => b"0123456789ADGHIJLMNOPQSTUVWXYZ",
            b'C' => b"23456789ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'D' => b"23456789ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'E' => b"234567ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'H' => b"23456789ABCDEFGHIJKLNOPQRSTUVWXYZ",
            b'J' => b"2345678ADEFGHIJKLMNOPQRSTUVWXY",
            b'L' => b"123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'O' => b"ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'P' => b"23456789ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'S' => b"023456789ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'T' => b"2345678ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'V' => b"23456789ABCDEFGIJKLOPQRTUVWXYZ",
            b'X' => b"ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            b'Y' => b"23456789ABCDEFGHIJKLMNOPQRSTUVWXY",
            b'Z' => b"2368ABCDFGKLMPQRSTUVWXYZ",
            _ => return false,
        };
        rest.first().is_some_and(|c| allowed.contains(c))
    }
    fn call(&self, b: &[u8]) -> bool {
        let Some(n) = value(b).checked_sub(N_TOKENS + MAX22) else {
            return true;
        };
        digits(n, &[A1, A2, A3, A4, A4, A4]).is_some_and(|s| !s.contains(' ') && self.prefix(&s))
    }
    fn long(&self, b: &[u8]) -> bool {
        let Some(s) = digits(value(b), &[&C38[..]; 11]) else {
            return false;
        };
        let parts: Vec<_> = s.split('/').collect();
        if s.contains(' ') || parts.len() > 3 || parts.contains(&"") {
            return false;
        }
        let base = parts.into_iter().rev().max_by_key(|s| s.len()).unwrap();
        self.prefix(base)
            && base.bytes().any(|b| b.is_ascii_digit())
            && base.bytes().any(|b| b.is_ascii_uppercase())
    }
    pub fn plausible(&self, b: &Word, deep: bool) -> bool {
        match value(&b[74..77]) {
            1 | 2 => {
                let grid = value(&b[59..74]);
                grid != 32400
                    && grid <= 32535
                    && (!(2..N_TOKENS).contains(&value(&b[..28])) || b[58] == 0)
                    && (!deep || (self.call(&b[..28]) && self.call(&b[29..57])))
            }
            5 => value(&b[49..74]) < 18 * 18 * 10 * 10 * 24 * 24,
            4 if deep => self.long(&b[12..70]),
            3 if deep => self.call(&b[1..29]) && self.call(&b[29..57]),
            0 if deep && value(&b[71..74]) == 1 => self.call(&b[..28]) && self.call(&b[28..56]),
            _ => true,
        }
    }
    pub(super) fn accept(&self, w: Word, how: &'static str) -> Option<Decision> {
        // PB-OSD and both Wu order-2 schedules require the same call checks
        // as native OSD. FMS is iterative and follows the BP path.
        let ordered = how.starts_with("OSD")
            || matches!(
                how,
                "ft8_ldpc/pb_osd" | "ft8_ldpc/wu_refined" | "ft8_ldpc/wu2007"
            );
        CHECK.run((w, ordered)).then_some((w, how))
    }
    fn check(&self, w: Word, ordered: bool) -> Option<()> {
        if !self.plausible(&w, ordered) {
            return None;
        }
        // Reject unsupported type 0.6 before converting it to display text.
        if value(&w[71..77]) == 48 {
            return None;
        }
        let text = unpack77(&w[..77], None)?;
        (!text.trim().is_empty() && !text.contains('?')).then_some(())
    }
}
#[cfg(test)]
mod tests {
    use super::super::super::display::Display;
    use super::*;
    use crate::decode::{encode174_91::encode174_91, packjt77::pack77};
    #[test]
    fn coarse_call_blocks() {
        let blocks = Blocks;
        let alphabet = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let mut whole = 0;
        let mut pairs = 0;
        for &a in alphabet {
            if blocks.prefix(&(a as char).to_string()) {
                whole += 1;
            } else {
                for &b in alphabet {
                    pairs += usize::from(blocks.prefix(std::str::from_utf8(&[a, b]).unwrap()));
                }
            }
        }
        assert_eq!((whole, pairs), (9, 697));
        assert!(blocks.prefix("BG5ATV"));
        assert!(blocks.prefix("K1ABC"));
        assert!(!blocks.prefix("00ABC"));
    }
    #[test]
    fn report_and_block_gate() {
        let blocks = Blocks;
        let mut w: Word = encode174_91(&pack77("CQ K1ABC FN20")).try_into().unwrap();
        assert!(blocks.plausible(&w, true));
        w[58] = 1;
        assert!(!blocks.plausible(&w, false));
        w[58] = 0;
        w[59..74].fill(1);
        assert!(!blocks.plausible(&w, true));
    }
    #[test]
    fn untied_display() {
        let mut table = Display::default();
        let w: Word = encode174_91(&pack77("K1ABC W9XYZ -12")).try_into().unwrap();
        table.text(&w, "K1ABC W9XYZ -12");
        assert_eq!(
            table
                .0
                .get(&(12, crate::decode::packjt77::ihashcall("W9XYZ", 12)))
                .unwrap(),
            "W9XYZ"
        );
    }
}

#[cfg(test)]
#[test]
fn b16_reference_external_ordered_decoders_use_the_osd_call_check() {
    use crate::decode::{encode174_91::encode174_91, packjt77::pack77};
    let w: Word = encode174_91(&pack77("CQ BC1ABC FN20")).try_into().unwrap();
    assert!(Blocks.accept(w, "ft8_ldpc/fms").is_some());
    for method in [
        "OSD",
        "ft8_ldpc/pb_osd",
        "ft8_ldpc/wu2007",
        "ft8_ldpc/wu_refined",
    ] {
        assert!(Blocks.accept(w, method).is_none(), "{method}");
    }
}
const CHECK: crate::foundation::Port<(Word, bool), bool> =
    crate::foundation::Port::new("accept.reference");
pub(crate) fn register(r: &mut crate::foundation::Registry) {
    r.add(&CHECK, "reference.blocks.v1", |(w, ordered)| {
        Blocks.check(*w, *ordered).is_some()
    });
}
