//! FT8 channel coding for neural recovery. The generator and check equations are read
//! from the existing FT8 tables. CRC is only checked after choosing a winner.
use crate::decode::{
    get_crc14::compute_crc14, ldpc_174_91_c_generator::G_HEX, ldpc_174_91_c_parity::nm,
};
use std::sync::OnceLock;
pub type Word = [u8; 174];
type Packed = [u64; 3];
fn valid(w: &Word) -> bool {
    let crc = w[77..91].iter().fold(0u16, |x, &v| x * 2 + v as u16);
    w[..77].iter().any(|&b| b != 0) && compute_crc14(&w[..77]) == crc
}
fn generator() -> &'static [Packed; 91] {
    static G: OnceLock<[Packed; 91]> = OnceLock::new();
    G.get_or_init(|| {
        std::array::from_fn(|i| {
            let mut row = [0; 3];
            row[i / 64] = 1 << (i % 64);
            for (j, text) in G_HEX.iter().enumerate() {
                let nibble = (text.as_bytes()[i / 4] as char).to_digit(16).unwrap();
                if nibble & (8 >> (i % 4)) != 0 {
                    row[(91 + j) / 64] |= 1 << ((91 + j) % 64);
                }
            }
            row
        })
    })
}
#[inline]
fn plus(a: Packed, b: Packed) -> Packed {
    [a[0] ^ b[0], a[1] ^ b[1], a[2] ^ b[2]]
}
#[inline]
fn bit(a: Packed, i: usize) -> bool {
    a[i / 64] >> (i % 64) & 1 != 0
}
pub fn osd(y: &[f32], order: usize) -> Option<(Word, f64)> {
    let mut idx: [usize; 174] = std::array::from_fn(|i| i);
    idx.sort_by(|&a, &b| y[b].abs().total_cmp(&y[a].abs()));
    let mut basis = *generator();
    let mut hard = [0; 3];
    for (i, &v) in y.iter().enumerate() {
        if v > 0. {
            hard[i / 64] |= 1 << (i % 64)
        }
    }
    // Keep bits in wire order. Select independent columns by reliability.
    let mut n = 0;
    let mut piv = [0; 91];
    for j in idx {
        let Some(k) = (n..91).find(|&i| bit(basis[i], j)) else {
            continue;
        };
        basis.swap(n, k);
        let row = basis[n];
        for v in &mut basis {
            let m = 0u64.wrapping_sub(bit(*v, j) as u64);
            for i in 0..3 {
                v[i] ^= row[i] & m;
            }
        }
        basis[n] = row;
        piv[n] = j;
        n += 1;
        if n == 91 {
            break;
        }
    }
    let mut initial = [0; 3];
    for i in 0..91 {
        if bit(hard, piv[i]) {
            initial = plus(initial, basis[i])
        }
    }
    let distance = |word: Packed, limit: f64| {
        let mut d = 0.;
        for (k, mut bits) in plus(word, hard).into_iter().enumerate() {
            while bits != 0 {
                d += y[k * 64 + bits.trailing_zeros() as usize].abs() as f64;
                bits &= bits - 1;
            }
            if d >= limit {
                break;
            }
        }
        d
    };
    let mut best = initial;
    let mut cost = distance(best, f64::INFINITY);
    let mut check = |w: Packed| {
        let d = distance(w, cost);
        if d < cost {
            cost = d;
            best = w;
        }
    };
    if order >= 1 {
        for row in basis {
            check(plus(initial, row));
        }
    }
    if order >= 2 {
        for i in (if order == 2 { 51 } else { 31 })..91 {
            let one = plus(initial, basis[i]);
            for &v in &basis[i + 1..] {
                check(plus(one, v));
            }
        }
    }
    if order >= 3 {
        for i in 63..91 {
            for j in i + 1..91 {
                let two = plus(initial, plus(basis[i], basis[j]));
                for &v in &basis[j + 1..] {
                    check(plus(two, v));
                }
            }
        }
    }
    let word = std::array::from_fn(|i| bit(best, i) as u8);
    valid(&word).then_some((word, cost))
}
pub fn bp(y: &[f32], mut history: Option<&mut [[f32; 174]; 2]>) -> Option<Word> {
    let input: [f64; 174] = std::array::from_fn(|i| -(y[i] as f64));
    let mut total = input;
    let mut msg = [[0.; 7]; 83];
    let mut last = usize::MAX;
    let mut stalled = 0;
    for iter in 0..=30 {
        let w: Word = total.map(|v| (v < 0.) as u8);
        let bad = (0..83)
            .filter(|&m| nm(m).iter().fold(0, |a, &i| a ^ w[i]) != 0)
            .count();
        if bad == 0 {
            return valid(&w).then_some(w);
        }
        if bad < last {
            stalled = 0;
        } else {
            stalled += 1;
        }
        last = bad;
        if iter == 30 || (iter >= 5 && bad > 15 && stalled >= 8) {
            break;
        }
        let mut next = input;
        for (m, row) in msg.iter_mut().enumerate() {
            let indices = nm(m);
            let mut product = 1.;
            for (r, &i) in row.iter_mut().zip(indices) {
                let t = ((total[i] - *r) * 0.5).tanh();
                *r = if t.abs() < 1e-12 { 1e-12 } else { t };
                product *= *r;
            }
            for (r, &i) in row.iter_mut().zip(indices) {
                *r = 2. * (product / *r).clamp(-0.9999999, 0.9999999).atanh();
                next[i] += *r;
            }
        }
        total = next;
        if iter < 2 {
            if let Some(h) = history.as_mut() {
                for i in 0..174 {
                    h[iter][i] = -total[i] as f32 + if iter > 0 { h[0][i] } else { 0. };
                }
            }
        }
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::encode174_91::encode174_91;
    #[test]
    fn pair_search_and_empty_input() {
        let w = encode174_91(&[1; 77]);
        let mut y: Vec<f32> = w.iter().map(|&v| if v == 1 { 5. } else { -5. }).collect();
        y[89] *= -1.;
        y[90] *= -1.;
        assert!(osd(&y, 0).is_none());
        assert_eq!(osd(&y, 2).unwrap().0[..], w);
        assert!(bp(&[0.; 174], None).is_none());
        assert!(osd(&[0.; 174], 2).is_none());
    }
    #[test]
    fn systematic_and_repair() {
        for off in 0..12 {
            let payload: [u8; 77] = std::array::from_fn(|i| ((i * 13 + off) % 17 < 8) as u8);
            let w = encode174_91(&payload);
            let mut y: Vec<_> = w.iter().map(|&v| if v == 1 { 6. } else { -6. }).collect();
            assert_eq!(osd(&y, 0).unwrap().0[..], w);
            for i in [off, off + 77, off + 145] {
                y[i] *= -0.01;
            }
            assert_eq!(bp(&y, None).unwrap()[..], w);
            assert_eq!(osd(&y, 2).unwrap().0[..], w);
        }
    }
}
