//! Generate competing hypotheses for rejection only. All searches use
//! the same observations and cannot provide independent confirmations.
use super::{
    basis, best_word, code_score, codes, flip, pack, packjt77, rms, Bits, Code, Packed,
    LEGACY_RR73, NEGATIVE_REPORTS, REPORTS, WHITE,
};
use std::time::Instant;

mod distribution;
use distribution::{COUNTS, LENGTH};

pub(in super::super) fn gap(d: &[[f32; 4]; 87], word: &Bits, suffix: u16) -> (f32, f32, f32) {
    let test = |c: &Code| {
        best_word(c, d)
            .filter(|(w, _, _)| w == word)
            .map_or((0., 0.), |(_, p, m)| (p, m))
    };
    let (payload, broad) = test(codes().iter().find(|c| c.suffix == suffix).unwrap());
    if broad >= 0.55 || suffix != REPORTS {
        return (payload, broad, 0.);
    }
    let nested = codes()
        .iter()
        .filter(|c| matches!(c.suffix, NEGATIVE_REPORTS | 32402..=32404 | LEGACY_RR73))
        .find(|c| {
            let end = if c.suffix == NEGATIVE_REPORTS { 70 } else { 74 };
            c.base[59..end] == word[59..end]
                && (c.suffix == NEGATIVE_REPORTS || c.base[58] == word[58])
        })
        .map_or(0., |c| test(c).1);
    (payload, broad, nested)
}

// Compare on the complete set of 87 data symbols. Partial payload
// scores of differently constrained subcodes are not comparable.
pub(in super::super) fn opposition(
    d: &[[f32; 4]; 87],
    orig: &Bits,
    pool: &mut Vec<Bits>,
    deadline: Option<Instant>,
) -> Option<(f32, f32)> {
    let scale = rms(d);
    if !scale.is_finite() || scale <= f32::MIN_POSITIVE {
        return None;
    }
    let score = code_score(d, orig) / scale;
    let mut peer = 0f32;
    for code in codes().iter().skip(1) {
        if deadline.is_some_and(|limit| Instant::now() >= limit) {
            return None;
        }
        let Some((w, _, _)) = best_word(code, d) else {
            continue;
        };
        if &w != orig {
            if !pool.contains(&w) {
                pool.push(w)
            }
            peer = peer.max(code_score(d, &w) / scale)
        }
    }
    Some((score, peer))
}

pub(in super::super) fn add_rivals(
    d: &[[f32; 4]; 87],
    orig: &Bits,
    cq: bool,
    pool: &mut Vec<Bits>,
    deadline: Option<Instant>,
) {
    for code in codes().iter().filter(|c| (c.suffix == 0) == cq) {
        if deadline.is_some_and(|lim| Instant::now() >= lim) {
            return;
        }
        if let Some((w, _, _)) = best_word(code, d) {
            if &w != orig && !pool.contains(&w) {
                pool.push(w)
            }
        }
    }
}

// Vary the ordering of reliability pivots deterministically. Keep only
// the best 48 complete words per subcode within 30 of the original cost.
// The outer verifier re-scores them on the unperturbed samples.
pub(in super::super) fn extend(
    d: &[[f32; 4]; 87],
    orig: &Bits,
    pool: &mut Vec<Bits>,
    lim: Option<Instant>,
    alt: usize,
    field: u16,
) {
    for code in codes().iter().skip(1).filter(|c| included(c, alt, field)) {
        if lim.is_some_and(|end| Instant::now() >= end) {
            return;
        }
        let metrics = project(d, alt);
        list(code, &metrics, orig, pool, lim);
    }
}

fn included(c: &Code, alt: usize, field: u16) -> bool {
    alt == 0
        || c.suffix == REPORTS
        || (alt == 1 && c.suffix == NEGATIVE_REPORTS)
        || c.suffix == field
}

fn project(d: &[[f32; 4]; 87], alt: usize) -> [[f32; 4]; 87] {
    let mut metrics = *d;
    if alt != 0 {
        for (i, row) in metrics.iter_mut().enumerate() {
            let h = (((i + 89 * alt) as u32).wrapping_mul(0x9e3779b9)) >> 16;
            for x in row {
                *x *= 0.6 + ((h * h) % 1024) as f32 * 0.00078;
            }
        }
    }
    metrics
}

// Each competitor list is independent. Concatenate in the original
// class and projection order, deduplicate only after full ranking.
// A deadline aborts the entire validation, never just a hard competitor.
pub(in super::super) fn steady_lists(
    d: &[[f32; 4]; 87],
    post: &[[f32; 4]; 87],
    w: &Bits,
    pool: &mut Vec<Bits>,
    limit: Instant,
    field: u16,
) -> Option<()> {
    if Instant::now() >= limit {
        return None;
    }
    let light = project(post, 1);
    let mut tasks = Vec::new();
    for (alt, bank) in [d, &light].into_iter().enumerate() {
        for code in codes().iter().skip(1).filter(|c| included(c, alt, field)) {
            tasks.push((code, bank));
        }
    }
    let compute = |i: usize| {
        let (book, data) = tasks[i];
        let mut out = Vec::new();
        if Instant::now() < limit {
            list(book, data, w, &mut out, Some(limit));
        }
        out
    };
    let mut results = vec![None; tasks.len()];
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4);
    std::thread::scope(|scope| {
        let mut handles = vec![];
        for j in 1..workers {
            let read = &compute;
            let n = tasks.len();
            if let Ok(h) = std::thread::Builder::new().spawn_scoped(scope, move || {
                (j..n)
                    .step_by(workers)
                    .map(|i| (i, read(i)))
                    .collect::<Vec<_>>()
            }) {
                handles.push(h)
            }
        }
        for i in (0..tasks.len()).step_by(workers) {
            results[i] = Some(compute(i));
        }
        for h in handles {
            for (i, result) in h.join().expect("competition worker") {
                results[i] = Some(result)
            }
        }
    });
    for (i, rows) in results.into_iter().enumerate() {
        if Instant::now() >= limit {
            return None;
        }
        // On thread creation failure the caller supplies the missing work.
        for word in rows.unwrap_or_else(|| compute(i)) {
            if !pool.contains(&word) {
                pool.push(word)
            }
        }
    }
    (Instant::now() < limit).then_some(())
}

pub(super) fn list(
    code: &Code,
    d: &[[f32; 4]; 87],
    orig: &Bits,
    pool: &mut Vec<Bits>,
    lim: Option<Instant>,
) {
    let (w, rows) = basis(code, d);
    let mut table = [[0f32; 256]; 22];
    for (i, v) in d.iter().enumerate() {
        let high = v.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        for (byte, x) in table[i / 4].iter_mut().enumerate() {
            *x += high - v[[0, 3, 1, 2][(byte >> (2 * (i % 4))) & 3]]
        }
    }
    let cost = |word: &Packed| {
        word.iter()
            .zip(&table)
            .map(|(&x, t)| t[x as usize])
            .sum::<f32>()
    };
    let mut best = Vec::<(f32, Packed)>::new();
    let mut cutoff = cost(&pack(orig)) + 30.;
    let mut add = |x: &Packed| {
        let s = cost(x);
        if s < cutoff {
            let i = best.partition_point(|z| z.0 < s);
            best.insert(i, (s, *x));
            if best.len() > 48 {
                best.pop();
                cutoff = best.last().unwrap().0
            }
        }
    };
    let mut t = w;
    add(&t);
    for (i, a) in rows.iter().enumerate() {
        if lim.is_some_and(|d| Instant::now() >= d) {
            return;
        }
        flip(&mut t, a);
        add(&t);
        for (j, b) in rows[..i].iter().enumerate() {
            flip(&mut t, b);
            add(&t);
            for (k, c) in rows[..j].iter().enumerate() {
                flip(&mut t, c);
                add(&t);
                for e in &rows[..k] {
                    flip(&mut t, e);
                    add(&t);
                    flip(&mut t, e)
                }
                flip(&mut t, c)
            }
            flip(&mut t, b)
        }
        flip(&mut t, a);
    }
    for (_, packed) in best {
        let word: Bits = std::array::from_fn(|j| packed[j / 8] >> (j % 8) & 1);
        if &word != orig && !pool.contains(&word) {
            pool.push(word)
        }
    }
}

// The joint prior may be large because of one common prefix. Reserve
// the relaxed verification for words whose individual prefix bins have
// support. No station lookup, live callbook, slot history or target list.
pub(in super::super) fn supported(w: &Bits, cq: bool) -> bool {
    [0, 29].into_iter().skip(usize::from(cq)).all(|i| {
        let v = (i..i + 28).fold(0usize, |r, k| 2 * r + usize::from(w[k] ^ (WHITE[k] - b'0')));
        v.checked_sub(packjt77::N_TOKENS + packjt77::MAX22)
            .and_then(|n| COUNTS.get(n / (10 * 27usize.pow(3))))
            .is_some_and(|&n| n >= 3)
    })
}

// Prior over call shapes. Counts have no callsigns or per-station information.
pub(in super::super) fn weight(w: &Bits) -> Option<f32> {
    let payload = |j: usize| w[j] ^ (WHITE[j] - b'0');
    let mut prior = 0.;
    for i in [0, 29] {
        let v = (i..i + 28).fold(0usize, |r, k| 2 * r + payload(k) as usize);
        let n = v.checked_sub(packjt77::N_TOKENS + packjt77::MAX22)?;
        // One area digit, then three base-27 suffix characters.
        let freq = f32::from(*COUNTS.get(n / (10 * 27usize.pow(3)))?);
        let len = if n % 729 == 0 {
            1
        } else if n % 27 == 0 {
            2
        } else {
            3
        };
        prior += (freq + 0.5).ln() + (LENGTH[len] as f32).ln() - len as f32 * 26f32.ln();
    }
    // Mix in an uninformative joint distribution. Aggregate frequency
    // cannot reduce a pair below the flat component.
    let total = LENGTH.iter().sum::<u32>() as f32;
    let prefixes = COUNTS.len() as f32;
    let baseline = (total + 0.5 * prefixes) / prefixes * total / 19683.;
    Some((prior.exp() * 0.99 + 0.01 * baseline * baseline).ln())
}

pub(in super::super) fn standard(w: &Bits) -> bool {
    let b: [u8; 77] = std::array::from_fn(|i| w[i] ^ (WHITE[i] - b'0'));
    let Some(m) = packjt77::unpack77(&b, None) else {
        return false;
    };
    if m.contains('<') || m.split_ascii_whitespace().count() != 3 {
        return false;
    }
    let Some(mut v) = packjt77::pack77_strict(&m) else {
        return false;
    };
    if m.ends_with(" RR73") && b[59..74].iter().fold(0u16, |v, &x| 2 * v + x as u16) == LEGACY_RR73
    {
        v[59..74].copy_from_slice(&b[59..74]);
    }
    v == b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::encode174_91::encode174_91;

    fn word(msg: &str) -> Bits {
        let bits = packjt77::pack77_strict(msg).unwrap();
        let b: [u8; 77] = std::array::from_fn(|i| bits[i] ^ (WHITE[i] - b'0'));
        encode174_91(&b).try_into().unwrap()
    }

    #[test]
    fn ft4_call_shape_is_bounded_and_ignores_station_identity() {
        let a = word("K1ABC G4ABC RR73");
        let b = word("K2XYZ G3XYZ 73");
        assert!(standard(&a) && standard(&b));
        assert!(supported(&a, false) && supported(&b, false));
        assert!(supported(&word("CQ G4ABC IO91"), true));
        assert_eq!(weight(&a), weight(&b));
        assert!(weight(&word("CQ G4ABC IO91")).is_none());
        let rare = word("XZ1ABC ZY4ABC RRR");
        assert!(!supported(&rare, false));
        assert!(!supported(&word("K1ABC ZY4ABC RR73"), false));
        assert!(weight(&rare).is_some_and(f32::is_finite));
        assert_eq!(
            COUNTS.iter().copied().map(u32::from).sum::<u32>(),
            LENGTH.iter().sum::<u32>()
        );
    }

    #[test]
    fn ft4_rival_list_excludes_the_original_and_respects_deadline() {
        let a = word("K1ABC G4ABC RR73");
        let b = word("G4ABC K1ABC 73");
        let d = std::array::from_fn(|i| {
            let k = (2 * b[2 * i] + b[2 * i + 1]) as usize;
            let mut row = [-2.; 4];
            row[k ^ (k >> 1)] = 6.;
            row
        });
        let mut pool = vec![];
        extend(&d, &a, &mut pool, Some(Instant::now()), 0, 0);
        assert!(pool.is_empty());
        extend(&d, &a, &mut pool, None, 0, 0);
        assert!(pool.contains(&b));
        assert!(!pool.contains(&a));
    }
}

#[cfg(test)]
mod ordered_tests {
    use super::*;
    #[test]
    fn parallel_competitors_preserve_order_and_refuse_incomplete_lists() {
        let d = std::array::from_fn(|i| std::array::from_fn(|k| ((i * 7 + k * 11) as f32).sin()));
        let post = d.map(|r| r.map(f32::exp));
        let mut expected = vec![[0; 174]];
        let mut found = expected.clone();
        let w = [1; 174];
        assert!(steady_lists(&d, &post, &w, &mut found, Instant::now(), REPORTS).is_none());
        assert_eq!(expected, found);
        extend(&d, &w, &mut expected, None, 0, REPORTS);
        extend(&post, &w, &mut expected, None, 1, REPORTS);
        steady_lists(
            &d,
            &post,
            &w,
            &mut found,
            Instant::now() + std::time::Duration::from_secs(5),
            REPORTS,
        )
        .unwrap();
        assert_eq!(expected, found);
        assert!(found.len() > 1);
    }
}
