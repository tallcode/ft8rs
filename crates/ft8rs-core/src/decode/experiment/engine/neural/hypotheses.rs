//! Isolated historical hypothesis competition. No receiver state is changed here.
use crate::decode::encode174_91::encode174_91;
use std::collections::{BTreeSet, HashSet};
type Payload = [u8; 77];
type Cw = [u8; 174];
pub(super) fn get(a: &[u8]) -> u32 {
    a.iter().fold(0, |n, &v| n * 2 + u32::from(v))
}
fn set(a: &mut [u8], mut n: u32) {
    for b in a.iter_mut().rev() {
        *b = (n & 1) as u8;
        n >>= 1
    }
}
pub(super) fn standard(b: &[u8]) -> bool {
    matches!(get(&b[74..77]), 1 | 2)
}
pub(super) fn same(a: &[u8], b: &[u8]) -> bool {
    if standard(a) && standard(b) {
        return a[29..58] == b[29..58];
    }
    if get(&a[74..77]) != 4 || get(&b[74..77]) != 4 {
        return false;
    }
    let sends_long = |v: &[u8]| v[73] == 1 || v[70] == 0;
    sends_long(a) == sends_long(b)
        && a[12..70] == b[12..70]
        && (sends_long(a) || a[..12] == b[..12])
}
// CRC and LDPC are linear in the 77 input bits. Cache the unmodified
// encoder's responses to single bits; still re-encode any winner before use.
pub(super) fn predict(bits: &[u8]) -> Cw {
    static COLUMNS: std::sync::OnceLock<[Cw; 77]> = std::sync::OnceLock::new();
    let matrix = COLUMNS.get_or_init(|| {
        std::array::from_fn(|i| {
            let mut p = [0; 77];
            p[i] = 1;
            encode174_91(&p).try_into().unwrap()
        })
    });
    let mut out = [0u8; 174];
    for (v, col) in bits.iter().zip(matrix) {
        if *v != 0 {
            for (b, &z) in out.iter_mut().zip(col) {
                *b ^= z
            }
        }
    }
    out
}
pub(super) fn choices(priors: &[Payload]) -> Vec<Cw> {
    let mut used: HashSet<_> = priors.iter().copied().collect();
    let mut out = priors.to_vec();
    let mut push = |bits: Payload| {
        if out.len() < 2048 && used.insert(bits) {
            out.push(bits)
        }
    };
    let grids: BTreeSet<_> = priors
        .iter()
        .map(|p| get(&p[59..74]))
        .filter(|&g| g < 32400)
        .collect();
    for p in priors {
        if !standard(p) {
            if p[73] != 0 {
                continue;
            }
            for n in 0..4 {
                let mut b = *p;
                set(&mut b[71..73], n);
                push(b)
            }
            if p[70] == 0 {
                let mut b = *p;
                b[..12].fill(0);
                b[70..73].fill(0);
                b[73] = 1;
                push(b)
            }
            continue;
        }
        for &grid in &grids {
            let mut b = *p;
            set(&mut b[..28], 2);
            b[28] = 0;
            b[58] = 0;
            set(&mut b[59..74], grid);
            push(b)
        }
        let g = get(&p[59..74]);
        let cq = (2..2063592).contains(&get(&p[..28]));
        for next in (g < 32400).then_some(g).into_iter().chain(32402..=32465) {
            for reply in 0..=1 {
                if cq && (reply != 0 || next > 32401) {
                    continue;
                }
                let mut b = *p;
                b[58] = reply;
                set(&mut b[59..74], next);
                push(b)
            }
        }
    }
    out.iter().map(|b| predict(b)).collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::packjt77::pack77;
    fn bits(s: &str) -> Payload {
        pack77(s).try_into().unwrap()
    }
    #[test]
    fn linear_matches_reference() {
        for n in 1..103 {
            let bits: [u8; 77] = std::array::from_fn(|j| ((j * 17 + n * 31) % 103 < 49) as u8);
            assert_eq!(predict(&bits)[..], encode174_91(&bits));
        }
    }
    #[test]
    fn next_standard() {
        let seed = bits("K1ABC W9XYZ FN20");
        let v = choices(&[seed]);
        for text in [
            "CQ W9XYZ FN20",
            "K1ABC W9XYZ RR73",
            "K1ABC W9XYZ R-10",
            "K1ABC W9XYZ +20",
            "K1ABC W9XYZ 73",
        ] {
            assert!(v.iter().any(|b| b[..77] == bits(text)), "{text}")
        }
        assert!(!v.iter().any(|b| b[..77] == bits("CQ K1ABC FN20")));
        assert_eq!(choices(&[bits("CQ W9XYZ FN20")]).len(), 1);
    }
}
