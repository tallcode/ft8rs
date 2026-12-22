//! Branch-specific gates for v5 full slots. No AP bits go back to the library.
use super::{
    channel::{bp, osd, Word},
    Hit, Peak,
};
use crate::decode::packjt77::{unpack77, A1, A2, A3, A4, C38, MAX22, N_TOKENS};
use std::collections::HashSet;
pub type Decision = (Word, &'static str);
pub(super) struct Blocks;
pub fn value(b: &[u8]) -> usize {
    b.iter().fold(0, |n, &v| n * 2 + v as usize)
}
pub fn errors(y: &[f32]) -> f64 {
    y.iter().map(|v| 1. / (1. + (*v as f64).abs().exp())).sum()
}
pub fn agreement(y: &[f32], w: &Word) -> f64 {
    let mut den = 1e-9;
    let mut num = 0.;
    for (&a, &b) in y.iter().zip(w) {
        let z = a.clamp(-2., 2.) as f64;
        den += z.abs();
        num += if b == 1 { z } else { -z };
    }
    num / den
}
pub fn distance(y: &[f32], w: &Word) -> usize {
    y.iter()
        .zip(w)
        .filter(|(a, b)| (**a > 0.) != (**b == 1))
        .count()
}
fn digits(mut n: usize, alphabets: &[&[u8]]) -> Option<String> {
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
    fn accept(&self, w: Word, how: &'static str) -> Option<Decision> {
        if !self.plausible(&w, how.starts_with("OSD")) {
            return None;
        }
        // Reject unsupported type 0.6 before converting it to display text.
        if value(&w[71..77]) == 48 {
            return None;
        }
        let text = unpack77(&w[..77], None)?;
        (!text.trim().is_empty() && !text.contains('?')).then_some((w, how))
    }
    pub fn direct(&self, y: &[f32], ee: f64, snaps: bool, chase: bool) -> Option<Decision> {
        if ee >= 86.9 {
            return None;
        }
        let mut z = [[0.; 174]; 2];
        if let Some(hit) = bp(y, Some(&mut z)).and_then(|w| self.accept(w, "BP")) {
            return Some(hit);
        }
        if ee >= 40. {
            return None;
        }
        let try_order = |v: &[f32], depth, method| {
            let (w, _) = osd(v, depth)?;
            if distance(y, &w) > 40 {
                return None;
            }
            self.accept(w, method)
        };
        try_order(y, 2, "OSD")
            .or_else(|| {
                if snaps {
                    z.iter().find_map(|v| try_order(v, 2, "OSD_BP"))
                } else {
                    None
                }
            })
            .or_else(|| if chase { try_order(y, 3, "OSD") } else { None })
    }
    fn pin(
        &self,
        y: &[f32],
        b: &[u8],
        lo: usize,
        hi: usize,
        ctx: bool,
        early: bool,
    ) -> Option<Decision> {
        let mut v = [0.; 174];
        v.copy_from_slice(y);
        let mag = y.iter().map(|x| x.abs()).fold(0., f32::max) * 1.01;
        for i in (lo..hi).chain(74..77) {
            v[i] = if b[i] == 1 { mag } else { -mag };
        }
        let agrees = |w: &Word| w[lo..hi] == b[lo..hi] && w[74..77] == b[74..77];
        if let Some(w) = bp(&v, None).filter(agrees) {
            return self.accept(w, if ctx { "BP_CTX" } else { "BP_AP" });
        }
        if !early {
            for depth in 2..=if ctx { 3 } else { 2 } {
                if let Some((w, _)) = osd(&v, depth) {
                    if agrees(&w)
                        && if ctx {
                            distance(y, &w) <= 52
                        } else {
                            distance(&v, &w) <= 40
                        }
                    {
                        return self.accept(w, if ctx { "OSD_CTX" } else { "OSD_AP" });
                    }
                }
            }
        }
        None
    }
    fn erase(&self, y: &[f32], ee: f64) -> Option<Decision> {
        let mut z = [0.; 174];
        let mut best = None;
        let mut min = 3.;
        for widths in [&[6, 10, 14, 18][..], &[20, 22, 24][..]] {
            let wide = widths[0] == 20;
            if wide && ee >= 15. {
                break;
            }
            for i in (0..58).step_by(2) {
                for &width in widths {
                    if i + width > 58 {
                        break;
                    }
                    z.copy_from_slice(y);
                    z[3 * i..3 * (i + width)].fill(0.);
                    if wide {
                        if let Some((w, d)) = osd(&z, 0) {
                            if d < min {
                                min = d;
                                best = Some(w)
                            }
                        }
                    } else if let Some(w) = bp(&z, None) {
                        return self.accept(w, "BP_ERASE");
                    }
                }
            }
        }
        self.accept(best?, "OSD_ERASE")
    }
    pub fn main(
        &self,
        p: Peak,
        y: &[f32],
        x: &[f32],
        ee: f64,
        early: bool,
        prior: &[Hit],
        ap: bool,
    ) -> Option<Decision> {
        if let Some(r) = self.direct(y, ee, !early, false) {
            return Some(r);
        }
        if ee < 48. && !early {
            let mut tried = HashSet::new();
            for h in prior
                .iter()
                .filter(|h| (h.p.f - p.f).abs() <= 10. && (h.p.dt - p.dt).abs() <= 0.5)
            {
                let b = &h.bits;
                let ranges: &[(usize, usize)] = match value(&b[74..77]) {
                    1 | 2 => &[(0, 58), (29, 58)],
                    4 if b[73] == 0 => &[(0, 71), (12, 70)],
                    4 => &[(12, 70)],
                    _ => continue,
                };
                for &(lo, hi) in ranges {
                    if tried.len() == 256 || !tried.insert((lo, hi, &b[lo..hi], &b[74..77])) {
                        continue;
                    }
                    if let Some(r) = self.pin(y, b, lo, hi, true, false) {
                        return Some(r);
                    }
                }
            }
        }
        if ap && ee < 44. {
            let mut b = [0; 77];
            b[26] = 1;
            b[76] = 1;
            if let Some(r) = self.pin(y, &b, 0, 29, false, early) {
                return Some(r);
            }
        }
        if !early && ee < 30. {
            if let Some(r) = self.erase(y, ee) {
                return Some(r);
            }
        }
        if ee < 69. || p.score >= 16. {
            return coherent(x, ee, p.score).and_then(|w| self.accept(w, "BP_CLASSIC"));
        }
        None
    }
}
// A failed NN observation can still have strong energy in the 8 tone bins.
// Coherently combine up to three symbols and marginalize by Gray-coded bit.
pub(super) fn coherent(x: &[f32], ee: f64, score: f64) -> Option<Word> {
    use rustfft::num_complex::Complex32 as C;
    let mut symbols = [[C::default(); 8]; 58];
    let mut total = 0.;
    let mut strongest = 0.;
    for (k, bins) in symbols.iter_mut().enumerate() {
        let start = 48 * (if k < 29 { k + 7 } else { k + 14 });
        let mut peak = 0f32;
        for (index, tone) in [0, 1, 3, 2, 5, 6, 4, 7].into_iter().enumerate() {
            let p = start + 4 + 2 * tone;
            bins[index] = C::new(x[p], x[p + 24]);
            let power = bins[index].norm_sqr();
            total += power;
            peak = peak.max(power);
        }
        strongest += peak;
    }
    let ratio = 8. * strongest / total.max(1e-12);
    if ratio < 4.5 {
        return None;
    }
    for width in 1..=if ratio >= 5.2 && (ee < 50. || score >= 16.) {
        3
    } else {
        1
    } {
        let mut soft = [0f64; 174];
        let full = symbols.len() / width * width;
        for (offset, group) in symbols[..full]
            .chunks(width)
            .enumerate()
            .map(|(i, g)| (i * width, g))
            .chain(
                symbols[full..]
                    .chunks(1)
                    .enumerate()
                    .map(|(i, g)| (full + i, g)),
            )
        {
            let mut best = [[0f32; 8]; 3];
            for code in 0..(1usize << (group.len() * 3)) {
                let mut sum = C::default();
                for (j, bins) in group.iter().enumerate() {
                    sum += bins[(code >> (3 * j)) & 7]
                }
                let pow = sum.norm_sqr();
                for (j, row) in best.iter_mut().enumerate().take(group.len()) {
                    let v = &mut row[(code >> (3 * j)) & 7];
                    *v = v.max(pow);
                }
            }
            for (j, row) in best.iter().enumerate().take(group.len()) {
                for bit in 0..3 {
                    let mut pair = [0f32; 2];
                    for (t, &p) in row.iter().enumerate() {
                        let v = &mut pair[(t >> (2 - bit)) & 1];
                        *v = v.max(p);
                    }
                    soft[3 * (offset + j) + bit] = (pair[1].sqrt() - pair[0].sqrt()) as f64;
                }
            }
        }
        let mean = soft.iter().sum::<f64>() / 174.;
        let std = (soft.iter().map(|s| (s - mean).powi(2)).sum::<f64>() / 174.).sqrt();
        for v in &mut soft {
            *v *= 2.83 / std.max(1e-10)
        }
        if let Some(w) = bp(&soft.map(|x| x as f32), None) {
            return Some(w);
        }
    }
    None
}

// A presentation-only lookup, rebuilt for each independent recording. It has
// no references to a decoder session and cannot affect candidate decisions.
#[derive(Default)]
pub(super) struct Display(std::collections::HashMap<(usize, usize), String>);
impl Display {
    fn remember(&mut self, call: String) {
        if call.len() < 3 || call.contains(' ') {
            return;
        }
        for width in [10, 12, 22] {
            let number = crate::decode::packjt77::ihashcall(&call, width);
            self.0.insert((width, number), call.clone());
        }
    }
    pub fn text(&mut self, w: &Word, original: &str) -> String {
        let mut keys = vec![];
        let mut msg = original.to_string();
        let mut add = |b: &[u8]| {
            let n = value(b);
            if n >= N_TOKENS + MAX22 {
                if let Some(c) = digits(n - N_TOKENS - MAX22, &[A1, A2, A3, A4, A4, A4]) {
                    self.remember(c)
                }
            } else if n >= N_TOKENS {
                keys.push((22, n - N_TOKENS))
            }
        };
        match value(&w[74..77]) {
            1 | 2 => {
                add(&w[..28]);
                add(&w[29..57]);
            }
            3 => {
                add(&w[1..29]);
                add(&w[29..57]);
            }
            4 => {
                if let Some(c) = digits(value(&w[12..70]), &[&C38[..]; 11]) {
                    self.remember(c)
                }
                if w[73] == 0 {
                    keys.push((12, value(&w[..12])))
                }
            }
            0 if value(&w[71..74]) == 1 => {
                add(&w[..28]);
                add(&w[28..56]);
                keys.push((10, value(&w[56..66])))
            }
            5 => {
                keys.push((12, value(&w[..12])));
                keys.push((22, value(&w[12..34])))
            }
            _ => {}
        }
        if msg.contains("<...>") {
            let mut it = keys.into_iter();
            msg = msg
                .split("<...>")
                .enumerate()
                .map(|(i, s)| {
                    if i == 0 {
                        s.to_string()
                    } else {
                        format!(
                            "<{}>{}",
                            it.next()
                                .and_then(|k| self.0.get(&k))
                                .map(String::as_str)
                                .unwrap_or("..."),
                            s
                        )
                    }
                })
                .collect();
        }
        msg
    }
}
#[cfg(test)]
mod tests {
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
