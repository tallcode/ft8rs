//! Source: ft8rs 7271a73 neural/reference/fec.rs via B13 detail.
use super::{Bp, Word};
// A failed NN observation can still have strong energy in the 8 tone bins.
// Coherently combine up to three symbols and marginalize by Gray-coded bit.
pub(super) fn coherent(bp: Bp, x: &[f32], ee: f64, score: f64) -> Option<Word> {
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
