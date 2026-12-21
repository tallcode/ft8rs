//! Bound the achievable evidence before FEC. Hinted results must also pass
//! with every symbol touched by a hint marginalized out.
use super::*;

pub(super) fn held(model: &Model, tones: &[i32; 79], hint: &polar::Hint, free: f64) -> bool {
    // Marginalize every symbol touched by prior bits. Condition the remaining
    // transitions on the proposed data only, with no LDPC feedback.
    let Model::Fixed(m) = model else {
        unreachable!()
    };
    let mut a = [0.; 8];
    a[COSTAS[0]] = 1.;
    let mut fixed = 0.;
    let mut n = 0;
    for (i, e) in m.iter().enumerate() {
        let mut w = weights(i + 1, &[0.; 174]);
        if let Some(j) = data_index(i + 1) {
            if hint.mask[j..j + 3] == [0; 3] {
                w = [0.; 8];
                w[tones[i + 1] as usize] = 1.;
                n += 1;
            }
        }
        a = std::array::from_fn(|q| w[q] * (0..8).map(|j| e[j][q] * a[j]).sum::<f64>());
        fixed += normalize_tones(&mut a);
    }
    (fixed - free) / LN_2 >= MIN_EVIDENCE_BITS * (n as f64) / 58.
}

// Max over all compatible tone paths, including those that aren't codewords.
// For held-out evidence, allow a separate max along each marginalized path.
pub(super) fn upper(model: &Model, free: f64, hint: Option<&polar::Hint>, held_out: bool) -> bool {
    let Model::Fixed(m) = model else {
        unreachable!()
    };
    let mut x = [0.; 8];
    x[COSTAS[0]] = 1.;
    let mut exact = 0.;
    let mut count = 0;
    let mut marginalized = false;
    for (i, e) in m.iter().enumerate() {
        // Each state bounds all compatible fixed-tone prefixes. If the previous
        // tone was hidden, one prefix has mass at *all* predecessor states.
        // Sum these contributions, including the first step leaving a mask.
        let advance = |q: usize| {
            let vals = (0..8).map(|j| x[j] * e[j][q]);
            if marginalized {
                vals.sum::<f64>()
            } else {
                vals.fold(0., f64::max)
            }
        };
        let mut y = [0f64; 8];
        let mut hidden = false;
        if let Some(k) = data_index(i + 1) {
            let masked = hint.is_some_and(|h| h.mask[k..k + 3] != [0; 3]);
            hidden = held_out && masked;
            if hidden {
                for (q, weight) in y.iter_mut().enumerate() {
                    *weight = advance(q) * 0.125;
                }
            } else {
                count += 1;
                for (word, &q) in GRAY.iter().enumerate() {
                    if masked
                        && hint.is_some_and(|h| {
                            (0..3).any(|b| {
                                h.mask[k + b] != 0
                                    && ((word >> (2 - b)) & 1) != h.bits[k + b] as usize
                            })
                        })
                    {
                        continue;
                    }
                    y[q] = advance(q);
                }
            }
        } else {
            let q = pilot_tone(i + 1);
            y[q] = advance(q);
        }
        marginalized = hidden;
        let scale = y.into_iter().fold(0., f64::max);
        if scale <= 0. || !scale.is_finite() {
            return true;
        }
        exact += scale.ln();
        x = y.map(|z| z / scale);
    }
    (exact - free) / LN_2 + 1.0e-6 >= MIN_EVIDENCE_BITS * (count as f64) / 58.
}
