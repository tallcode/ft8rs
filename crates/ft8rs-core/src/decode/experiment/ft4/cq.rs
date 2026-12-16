//! A standard CQ with grid has 43 free bits (28 station, 15 grid).
//! Build the affine code directly with the original CRC+LDPC encoder.
//! No call list, grid list or previous observations enter the search.
use super::coherent::{code_score, rms, WHITE};
use crate::decode::{encode174_91::encode174_91, packjt77};
use std::sync::OnceLock;

const FREE: usize = 43;
type Word = [u8; 174];
struct Code {
    offset: Word,
    rows: [Word; FREE],
}
fn code() -> &'static Code {
    static CODE: OnceLock<Code> = OnceLock::new();
    CODE.get_or_init(|| {
        let mut zero = WHITE.map(|x| x - b'0');
        zero[26] ^= 1; // CQ
        zero[76] ^= 1; // type 1
        let offset: Word = encode174_91(&zero).try_into().unwrap();
        let rows = std::array::from_fn(|i| {
            let mut basis = zero;
            basis[if i < 28 { 29 + i } else { 59 + i - 28 }] ^= 1;
            let encoded = encode174_91(&basis);
            std::array::from_fn(|k| encoded[k] ^ offset[k])
        });
        Code { offset, rows }
    })
}

fn toggle(w: &mut Word, row: &Word) {
    for (x, &r) in w.iter_mut().zip(row) {
        *x ^= r;
    }
}

// Select independent, reliable received coordinates, eliminating their
// contribution from all other basis vectors. Each row then flips exactly
// one selected decision, including its induced CRC and parity changes.
fn basis(llr: &[f64; 174]) -> (Word, [Word; FREE]) {
    let mut rows = code().rows;
    let mut word = code().offset;
    let mut columns: [usize; 174] = std::array::from_fn(|i| i);
    columns.sort_unstable_by(|&a, &b| llr[b].abs().total_cmp(&llr[a].abs()));
    let mut k = 0;
    for col in columns {
        let Some(pivot) = (k..FREE).find(|&i| rows[i][col] != 0) else {
            continue;
        };
        rows.swap(k, pivot);
        let pivot = rows[k];
        for (j, row) in rows.iter_mut().enumerate() {
            if j != k && row[col] != 0 {
                toggle(row, &pivot);
            }
        }
        if word[col] != u8::from(llr[col] > 0.) {
            toggle(&mut word, &pivot);
        }
        k += 1;
        if k == FREE {
            break;
        }
    }
    (word, rows)
}

pub(super) fn search(d: &[[f32; 4]; 87], llr: &[f64; 174], sync: f32) -> Option<(String, f32)> {
    let cq = code_score(&d[..14], &code().offset);
    if cq < 3.8 || (cq + sync) * std::f32::consts::FRAC_1_SQRT_2 < 5.7 {
        return None;
    }
    let (mut word, rows) = basis(llr);
    let mut best = (f32::NEG_INFINITY, word);
    let mut second = f32::NEG_INFINITY;
    let mut try_word = |w: &Word| {
        // Score only the symbols outside the fixed prefix, using the
        // received four-tone likelihoods, without any AP contributions.
        let score = code_score(&d[14..], &w[28..]);
        if score > best.0 {
            second = best.0;
            best = (score, *w);
        } else {
            second = second.max(score);
        }
    };
    try_word(&word);
    for (i, a) in rows.iter().enumerate() {
        toggle(&mut word, a);
        try_word(&word);
        for (j, b) in rows[..i].iter().enumerate() {
            toggle(&mut word, b);
            try_word(&word);
            for c in &rows[..j] {
                toggle(&mut word, c);
                try_word(&word);
                toggle(&mut word, c);
            }
            toggle(&mut word, b);
        }
        toggle(&mut word, a);
    }
    // CRC is part of this codebook by construction. Require a
    // scale-independent match on the variable portion and a gap to
    // the runner-up, even if the received power is very high.
    let scale = rms(&d[14..]).max(1.);
    if best.0 < 10.5 || best.0 < 8.5 * scale || best.0 - second < 0.75 * scale {
        return None;
    }
    let bits: [u8; 77] = std::array::from_fn(|i| best.1[i] ^ (WHITE[i] - b'0'));
    let msg = packjt77::unpack77(&bits, None)?;
    if msg.contains('<') || !msg.starts_with("CQ ") || packjt77::pack77_strict(&msg)? != bits {
        return None;
    }
    Some((msg, code_score(d, &best.1)))
}
