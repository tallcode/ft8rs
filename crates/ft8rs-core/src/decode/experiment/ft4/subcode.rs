//! Ordered-statistics search on standard-message subcodes. Each four-tone
//! observation supplies three possible binary partitions, including XOR.
//! Select a full-rank information set from the most reliable partitions.
//! CRC is embedded in the generator and cannot validate these hypotheses.
use super::coherent::{code_score, rms, WHITE};
use crate::decode::{encode174_91::encode174_91, packjt77};
use std::sync::OnceLock;

type Bits = [u8; 174];
type Packed = [u8; 22];
const LEGACY_RR73: u16 = 32373;
const REPORTS: u16 = 32384;
const NEGATIVE_REPORTS: u16 = 32416;

struct Code {
    suffix: u16,
    base: Bits,
    rows: Vec<Bits>,
    fixed: std::ops::Range<usize>,
    threshold: f32,
}
fn codes() -> &'static [Code] {
    static CODES: OnceLock<Vec<Code>> = OnceLock::new();
    CODES.get_or_init(|| {
        let white = WHITE.map(|x| x - b'0');
        let columns: Vec<Bits> = (0..77)
            .map(|i| {
                let mut b = [0; 77];
                b[i] = 1;
                encode174_91(&b).try_into().unwrap()
            })
            .collect();
        [
            0,
            32403,
            32404,
            32402,
            REPORTS,
            LEGACY_RR73,
            NEGATIVE_REPORTS,
        ]
        .into_iter()
        .map(|suffix| {
            let mut b = white;
            b[76] ^= 1;
            let (free, fixed, threshold) = if suffix == 0 {
                b[26] ^= 1;
                ((29..57).chain(59..74).collect::<Vec<_>>(), 0..14, 8.0)
            } else {
                for (i, v) in b[59..74].iter_mut().enumerate() {
                    *v ^= ((suffix >> (14 - i)) & 1) as u8;
                }
                let mut free: Vec<_> = (0..28).chain(29..57).collect();
                if suffix == NEGATIVE_REPORTS {
                    // A narrower information set for reports -19 through -04.
                    // Neither callsign nor the reply flag is prescribed.
                    free.push(58);
                    free.extend(70..74);
                    (free, 30..35, 8.9)
                } else if suffix == REPORTS {
                    // The upper eight bits of standard signal reports are
                    // fixed. The R bit and the remaining seven bits vary.
                    free.push(58);
                    free.extend(67..74);
                    (free, 30..33, 8.8)
                } else {
                    (free, 29..38, 8.9)
                }
            };
            Code {
                suffix,
                base: encode174_91(&b).try_into().unwrap(),
                rows: free.into_iter().map(|i| columns[i]).collect(),
                fixed,
                threshold,
            }
        })
        .collect()
    })
}
fn pack(bits: &Bits) -> Packed {
    let mut p = [0; 22];
    for (i, &b) in bits.iter().enumerate() {
        p[i / 8] |= b << (i % 8);
    }
    p
}
fn flip<const N: usize>(a: &mut [u8; N], b: &[u8; N]) {
    for (x, y) in a.iter_mut().zip(b) {
        *x ^= *y;
    }
}
fn basis(code: &Code, d: &[[f32; 4]; 87]) -> (Packed, Vec<Packed>) {
    project::<false>(code, d)
}
fn project<const SUM: bool>(code: &Code, d: &[[f32; 4]; 87]) -> (Packed, Vec<Packed>) {
    let mut rows = code.rows.clone();
    let mut word = code.base;
    let mut choices = Vec::with_capacity(261);
    for (i, &[a, b, c, e]) in d.iter().enumerate() {
        let pair = |x: f32, y: f32| {
            if SUM {
                x.max(y) + (-(x - y).abs()).exp().ln_1p()
            } else {
                x.max(y)
            }
        };
        for (kind, value) in [
            pair(c, e) - pair(a, b),
            pair(b, c) - pair(a, e),
            pair(b, e) - pair(a, c),
        ]
        .into_iter()
        .enumerate()
        {
            choices.push((value, 2 * i, kind));
        }
    }
    choices.sort_unstable_by(|a, b| b.0.abs().total_cmp(&a.0.abs()));
    let mut k = 0;
    for (value, i, kind) in choices {
        let bit = |r: &Bits| match kind {
            0 => r[i],
            1 => r[i + 1],
            _ => r[i] ^ r[i + 1],
        };
        let Some(j) = (k..rows.len()).find(|&j| bit(&rows[j]) != 0) else {
            continue;
        };
        rows.swap(j, k);
        let pivot = rows[k];
        for (j, r) in rows.iter_mut().enumerate() {
            if j != k && bit(r) != 0 {
                flip(r, &pivot);
            }
        }
        if bit(&word) != u8::from(value > 0.) {
            flip(&mut word, &pivot);
        }
        k += 1;
        if k == rows.len() {
            break;
        }
    }
    (pack(&word), rows.iter().map(pack).collect())
}

// Score four adjacent symbols with one lookup. Do not count evidence
// from the prescribed CQ or closing field toward the payload score.
fn best_word(code: &Code, d: &[[f32; 4]; 87]) -> Option<(Bits, f32, f32)> {
    search_basis::<false>(code, d)
}
fn search_basis<const SUM: bool>(code: &Code, d: &[[f32; 4]; 87]) -> Option<(Bits, f32, f32)> {
    let (word, rows) = project::<SUM>(code, d);
    let mut table = [[0f32; 256]; 22];
    let mut energy = 0.;
    for (i, v) in d.iter().enumerate() {
        if code.fixed.contains(&i) {
            continue;
        }
        energy += v.iter().map(|a| a * a).sum::<f32>();
        for (b, s) in table[i / 4].iter_mut().enumerate() {
            *s += v[[0, 3, 1, 2][(b >> (2 * (i % 4))) & 3]];
        }
    }
    #[inline(never)]
    fn rank(mut word: Packed, rows: &[Packed], table: &[[f32; 256]; 22]) -> ((f32, Packed), f32) {
        #[inline(always)]
        fn value(w: &Packed, t: &[[f32; 256]; 22]) -> f32 {
            w.iter().zip(t).map(|(&j, r)| r[j as usize]).sum::<f32>()
        }
        let mut best = (f32::NEG_INFINITY, word);
        let mut second = f32::NEG_INFINITY;
        macro_rules! record {
            ($v:expr,$w:expr) => {{
                let value = $v;
                if value > second {
                    if value > best.0 {
                        second = best.0;
                        best = (value, *$w);
                    } else {
                        second = value;
                    }
                }
            }};
        }
        // For every possible j the third and fourth changes are exactly
        // the same prefix. Keep their order, including ties and remainders.
        let mut pairs = Vec::with_capacity(rows.len() * (rows.len() + 1) / 2);
        let mut end = Vec::with_capacity(rows.len());
        for (k, c) in rows.iter().enumerate() {
            end.push(pairs.len());
            pairs.push(*c);
            for e in &rows[rows.len().saturating_sub(46).min(k)..k] {
                let mut x = *c;
                flip(&mut x, e);
                pairs.push(x);
            }
        }
        record!(value(&word, table), &word);
        for (i, a) in rows.iter().enumerate() {
            flip(&mut word, a);
            record!(value(&word, table), &word);
            for (j, b) in rows[..i].iter().enumerate() {
                flip(&mut word, b);
                record!(value(&word, table), &word);
                let (chunks, remainder) = pairs[..end[j]].as_chunks::<8>();
                for group in chunks {
                    let mut sums = [0.; 8];
                    for col in 0..22 {
                        for j in 0..8 {
                            sums[j] += table[col][(word[col] ^ group[j][col]) as usize];
                        }
                    }
                    for j in 0..8 {
                        let mut w = word;
                        flip(&mut w, &group[j]);
                        record!(sums[j], &w);
                    }
                }
                for e in remainder {
                    let mut w = word;
                    flip(&mut w, e);
                    record!(value(&w, table), &w);
                }
                flip(&mut word, b);
            }
            flip(&mut word, a);
        }
        (best, second)
    }
    let (best, second) = rank(word, &rows, &table);
    let scale = 0.5 * energy.sqrt();
    if scale <= f32::MIN_POSITIVE || best.0 < 7.2 * scale || best.0 - second < 0.07 * scale {
        return None;
    }
    let bits = std::array::from_fn(|i| (best.1[i / 8] >> (i % 8)) & 1);
    Some((bits, best.0 / scale, (best.0 - second) / scale))
}

// Nearby projections reuse the same observations. Check local stability
// of a marginal optimum, never count those trials as independent decodes.
#[derive(Default)]
pub(super) struct Stability {
    peaks: Vec<(Bits, usize, usize, f32)>,
    trial: usize,
}
impl Stability {
    fn stable(&mut self, word: Bits, margin: f32, cq: bool) -> bool {
        if let Some((_, last, n, max_margin)) = self.peaks.iter_mut().find(|p| p.0 == word) {
            if *last != self.trial {
                *last = self.trial;
                *n += 1;
            }
            *max_margin = max_margin.max(margin);
            return if cq {
                *n >= 2 && *max_margin >= 0.55
            } else {
                *n >= 3 && *max_margin >= 0.37
            };
        }
        self.peaks.push((word, self.trial, 1, margin));
        false
    }
}

mod rivals;
pub(super) use rivals::{
    add_rivals, extend, gap, opposition, standard, steady_lists, supported, weight,
};

pub(super) struct Candidate {
    pub msg: String,
    pub score: f32,
    pub word: Bits,
    pub suffix: u16,
    pub check_margin: bool,
}

pub(super) fn search(
    d: &[[f32; 4]; 87],
    sync: f32,
    cq_only: bool,
    peaks: &mut Stability,
) -> Option<Candidate> {
    let scale = rms(d);
    if sync < 2.55 || !(0.01..=2.5).contains(&scale) {
        return None;
    }
    peaks.trial += 1;
    for code in codes() {
        let cq = code.suffix == 0;
        let legacy = code.suffix == LEGACY_RR73;
        let report = matches!(code.suffix, REPORTS | NEGATIVE_REPORTS);
        if !cq && cq_only {
            break;
        }
        let evidence =
            code_score(&d[code.fixed.clone()], &code.base[2 * code.fixed.start..]) / scale;
        let floor = match code.suffix {
            0 => 1.,
            REPORTS => -0.55,
            LEGACY_RR73 => 0.1,
            NEGATIVE_REPORTS => 0.5,
            _ => 1.6,
        };
        if evidence < floor {
            continue;
        }
        let Some((word, payload, margin)) = best_word(code, d) else {
            continue;
        };
        let score = code_score(d, &word);
        let normalized = score / scale;
        let minimum = if cq { 8.7 } else { 9.1 };
        // Low sync requires more evidence from the payload. Preserve
        // the stronger field check for short acknowledgements, which
        // otherwise compete with ordinary signal reports during fades.
        let strong = payload >= code.threshold
            && margin >= 0.55
            && normalized >= minimum
            && score >= 9.8
            && (normalized >= 9.1 || sync / scale >= 3.55)
            && (sync >= 3.4 || normalized >= 9.45)
            && (evidence >= 1.6 || normalized >= 9.5 || legacy || cq)
            && (cq || legacy || report || normalized >= 9.45 || evidence >= 2.3);
        // A stable solution with little support for the fixed field
        // needs stronger normalized pilot evidence, especially on
        // crowded channels where the absolute score is inflated.
        let repeat = sync >= 3.35
            && sync / scale >= if evidence < 0.5 { 4. } else { 3.7 }
            && score >= 8.5
            && if cq {
                payload >= 7.35 && normalized >= 8.15 && margin >= 0.3
            } else {
                (legacy || report) && payload >= 8.45 && normalized >= 8.8
            };
        if !(strong || repeat && peaks.stable(word, margin, cq)) {
            continue;
        }
        let bits: [u8; 77] = std::array::from_fn(|i| word[i] ^ (WHITE[i] - b'0'));
        let Some(msg) = packjt77::unpack77(&bits, None) else {
            continue;
        };
        if !msg.contains('<')
            && packjt77::pack77_strict(&msg).is_some_and(|mut b| {
                // Older senders encode RR73 as the grid 32373. Repack
                // that field explicitly while verifying both calls and flags.
                if legacy && msg.ends_with(" RR73") {
                    for (j, v) in b[59..74].iter_mut().enumerate() {
                        *v = ((LEGACY_RR73 >> (14 - j)) & 1) as u8;
                    }
                }
                b == bits
            })
        {
            // The report subcode also admits non-report fields. Recheck
            // marginal candidates against the unconstrained payload.
            let field = bits[59..74].iter().fold(0u16, |v, &b| 2 * v + b as u16);
            let clear = if cq {
                margin >= 0.55 && margin * (sync / scale).min(6.0) >= 3.0
            } else {
                (payload >= 9.0 || strong && payload >= 8.9 && sync >= 3.7 * scale)
                    && (32402..=32505).contains(&field)
            };
            return Some(Candidate {
                msg,
                score,
                word,
                suffix: code.suffix,
                check_margin: !clear && matches!(code.suffix, 0 | REPORTS | 32402..=32404),
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ft4_nested_subcodes_share_a_single_projection() {
        let mut peaks = Stability::default();
        let word = [1; 174];
        // A report can be a member of both the broad and narrow code.
        // Encountering it twice at one setting cannot count as a new trial.
        for _ in 0..4 {
            assert!(!peaks.stable(word, 0.5, false));
        }
        peaks.trial += 1;
        assert!(!peaks.stable(word, 0.2, false));
        peaks.trial += 1;
        assert!(peaks.stable(word, 0.2, false));
        assert!(!peaks.stable([0; 174], 0.9, false));
    }

    #[test]
    fn ft4_information_sets_reconstruct_each_standard_format() {
        // These noiseless likelihoods test the GF(2) basis and packed
        // four-tone scoring, independently of frequency acquisition.
        for (msg, code) in [
            "CQ K1ABC FN42",
            "G4ABC K1ABC RR73",
            "K1ABC G4ABC 73",
            "G4ABC K1ABC RRR",
            "K1ABC G4ABC R-12",
            "G4ABC K1ABC RR73",
            "K1ABC G4ABC -10",
        ]
        .into_iter()
        .zip(codes())
        {
            let mut bits = packjt77::pack77_strict(msg).unwrap();
            if code.suffix == LEGACY_RR73 {
                for (i, v) in bits[59..74].iter_mut().enumerate() {
                    *v = ((LEGACY_RR73 >> (14 - i)) & 1) as u8;
                }
            }
            let scrambled: [u8; 77] = std::array::from_fn(|i| bits[i] ^ (WHITE[i] - b'0'));
            let word: Bits = encode174_91(&scrambled).try_into().unwrap();
            let d = std::array::from_fn(|i| {
                let mut row = [-0.5; 4];
                let key = (word[2 * i] * 2 + word[2 * i + 1]) as usize;
                row[key ^ (key >> 1)] = 1.5;
                row
            });
            assert_eq!(best_word(code, &d).map(|a| a.0), Some(word), "{msg}");
            assert_eq!(
                search(&d, 6., false, &mut Stability::default())
                    .unwrap()
                    .msg,
                msg
            );
        }
    }
}
pub(super) fn hypotheses(
    d: &[[f32; 4]; 87],
    cq: bool,
    lim: Option<std::time::Instant>,
    quick: bool,
) -> Vec<(Bits, u16, f32, f32, String)> {
    let mut out = vec![];
    for code in codes() {
        if cq && code.suffix != 0 || lim.is_some_and(|l| std::time::Instant::now() >= l) {
            break;
        }
        if quick {
            let support = code_score(&d[code.fixed.clone()], &code.base[2 * code.fixed.start..]);
            if support < 0. {
                continue;
            }
        }
        let Some((word, score, margin)) = best_word(code, d) else {
            continue;
        };
        if score < 7.8 || !standard(&word) {
            continue;
        }
        let b = std::array::from_fn::<_, 77, _>(|i| word[i] ^ (WHITE[i] - b'0'));
        if let Some(msg) = packjt77::unpack77(&b, None) {
            out.push((word, code.suffix, score, margin, msg))
        }
    }
    out
}

// Use only the CQ subcode. The original candidate remains the only
// possible output. A truncated list cannot establish a conflict.
pub(super) fn cq_alternatives(
    d: &[[f32; 4]; 87],
    w: &Bits,
    lim: Option<std::time::Instant>,
) -> Vec<Bits> {
    let mut pool = vec![];
    rivals::list(&codes()[0], d, w, &mut pool, lim);
    pool
}

// The report subcode includes short acknowledgements. Check the actual
// 15-bit grid/report field of the already verified standard message.
pub(super) fn numeric_report(w: &Bits) -> bool {
    let field = (59..74).fold(0usize, |n, i| 2 * n + usize::from(w[i] ^ (WHITE[i] - b'0')));
    field > packjt77::MAXGRID4 + 4
}

#[cfg(test)]
mod report_tests {
    use super::*;
    #[test]
    fn distinguish_numeric_reports_from_closing_fields() {
        for (last, is_report) in [
            ("RRR", false),
            ("73", false),
            ("RR73", false),
            ("FN42", false),
            ("-12", true),
            ("R-17", true),
            ("+07", true),
        ] {
            let b = packjt77::pack77_strict(&format!("G4ABC K1ABC {last}")).unwrap();
            let b = std::array::from_fn::<_, 77, _>(|i| b[i] ^ (WHITE[i] - b'0'));
            let w: Bits = encode174_91(&b).try_into().unwrap();
            assert_eq!(numeric_report(&w), is_report, "{last}");
        }
    }
}

// Terminal search only. Keep the full- and narrow-report codebooks of
// the first pass unchanged. Condition on the reply flag and high bits of
// the 15-bit report. Both stations and the four low bits remain unknown.
fn partitions() -> &'static [Code] {
    static BOOK: OnceLock<Vec<Code>> = OnceLock::new();
    BOOK.get_or_init(|| {
        let parent = codes()
            .iter()
            .find(|c| c.suffix == NEGATIVE_REPORTS)
            .unwrap();
        let mut rows = parent.rows.clone();
        rows.remove(56); // flag at bit 58
        let mut book = Vec::new();
        for high in [32416u16, 32400, 32432, 32448] {
            for reply in [0, 1] {
                let mut b = WHITE.map(|v| v - b'0');
                b[76] ^= 1;
                b[58] ^= reply;
                for (i, v) in b[59..74].iter_mut().enumerate() {
                    *v ^= ((high >> (14 - i)) & 1) as u8;
                }
                book.push(Code {
                    suffix: REPORTS,
                    base: encode174_91(&b).try_into().unwrap(),
                    rows: rows.clone(),
                    fixed: 29..35,
                    threshold: parent.threshold,
                });
            }
        }
        book
    })
}
// Alternative binary reliabilities order pivots only. Codeword scores
// are always measured on the original four-tone observation.
pub(super) fn marginal(
    d: &[[f32; 4]; 87],
    cq: bool,
    limit: std::time::Instant,
) -> Vec<(Bits, u16, f32, f32, String)> {
    let mut out = vec![];
    for code in partitions()
        .iter()
        .filter(|_| !cq)
        .chain(codes().iter().filter(|c| !cq || c.suffix == 0))
    {
        if std::time::Instant::now() >= limit {
            break;
        }
        let support = code_score(&d[code.fixed.clone()], &code.base[2 * code.fixed.start..]);
        if support < 0. {
            continue;
        }
        let Some((w, score, margin)) = search_basis::<true>(code, d) else {
            continue;
        };
        if score < 7.8 || !standard(&w) || (code.suffix == REPORTS && !numeric_report(&w)) {
            continue;
        }
        let b = std::array::from_fn::<_, 77, _>(|i| w[i] ^ (WHITE[i] - b'0'));
        if let Some(msg) = packjt77::unpack77(&b, None) {
            out.push((w, code.suffix, score, margin, msg));
        }
    }
    out
}

#[cfg(test)]
mod marginal_tests {
    use super::*;
    #[test]
    fn flag_and_field_are_conditioned_but_no_station_is_fixed() {
        assert_eq!(partitions().len(), 8);
        for code in partitions() {
            assert_eq!(code.rows.len(), 60);
            assert!(code.rows.iter().all(|w| w[58..70].iter().all(|&x| x == 0)));
        }
        for suffix in ["-30", "R-23", "-12", "R-06", "+05", "R+08", "+16", "R+22"] {
            let msg = format!("K1ABC G4ABC {suffix}");
            let b = packjt77::pack77_strict(&msg).unwrap();
            let scrambled = std::array::from_fn::<_, 77, _>(|i| b[i] ^ (WHITE[i] - b'0'));
            let w: Bits = encode174_91(&scrambled).try_into().unwrap();
            let code = partitions()
                .iter()
                .find(|c| c.base[58..70] == w[58..70])
                .unwrap();
            let d = std::array::from_fn(|i| {
                let mut r = [-0.5; 4];
                let k = (w[2 * i] * 2 + w[2 * i + 1]) as usize;
                r[k ^ (k >> 1)] = 1.5;
                r
            });
            assert_eq!(search_basis::<true>(code, &d).unwrap().0, w);
        }
        assert!(marginal(&[[0.; 4]; 87], false, std::time::Instant::now()).is_empty());
    }
}
