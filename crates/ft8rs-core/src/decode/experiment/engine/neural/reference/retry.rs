//! Source: ft8rs 7271a73 decode/experiment/neural/reference/retry.rs via B13 detail.
//! Preserve full-slot hits and freeze all histories before
//! revisiting a rejected alternate of a candidate that passed screening.
use super::*;
pub(super) fn adjacent(a: Peak, b: Peak) -> bool {
    (a.f - b.f).abs() <= 3.125 && (a.dt - b.dt).abs() <= 0.04
}
pub(super) fn run(f: &Frame<'_>) -> Result<Vec<Hit>, String> {
    let mut pending = Vec::new();
    for &p in f.deferred.iter().rev() {
        if !f.hits.iter().any(|h| h.close(p))
            && !pending
                .iter()
                .any(|q: &Peak| (q.f - p.f).abs() < 0.4 && (q.dt - p.dt).abs() < 0.005)
        {
            pending.push(p);
        }
    }
    pending.sort_by(|a, b| b.score.total_cmp(&a.score));
    pending.truncate(128);
    if pending.is_empty() || Instant::now() >= f.deadline {
        return Ok(vec![]);
    }
    let s = f.spectrum();
    let centers = f.evaluate(&s, &pending, false)?;
    let mut out = Vec::new();
    let mut check = |t: &Trial, stage: &'static str| {
        let Some(hit) = f.net.recipe.decode.retry(&t.soft, t.ee) else {
            return;
        };
        let h = Hit::make(t.p, &t.features, hit, 4, stage, f.sic_calls);
        if !f.hits.iter().chain(&out).any(|r| {
            r.bits[..77] == h.bits[..77] || (f.net.recipe.reject)(&r.row, &h.row) || r.close(h.p)
        }) {
            out.push(h);
        }
    };
    let mut weak: Vec<_> = centers.iter().filter(|c| c.ee < 45.).collect();
    weak.sort_by(|a, b| a.ee.total_cmp(&b.ee));
    weak.truncate(16);
    for w in &weak {
        check(w, "retry_center")
    }
    let p: Vec<_> = weak
        .iter()
        .flat_map(|w| {
            post::neighbors(Peak {
                origin: w.p.f,
                ..w.p
            })
        })
        .collect();
    if !p.is_empty() && Instant::now() < f.deadline {
        let trials = f.evaluate(&s, &p, false)?;
        for (w, nb) in weak.iter().zip(trials.as_chunks::<8>().0) {
            let best = nb.iter().min_by(|a, b| a.ee.total_cmp(&b.ee)).unwrap();
            if w.ee - best.ee >= 1. {
                check(best, "retry_neighbor")
            }
        }
    }
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_dimensions_within_one_coarse_step() {
        let p = Peak {
            origin: 0.,
            f: 1000.,
            dt: 0.,
            score: 4.,
        };
        assert!(adjacent(
            p,
            Peak {
                f: 1003.125,
                dt: 0.04,
                ..p
            }
        ));
        assert!(!adjacent(p, Peak { f: 1003.126, ..p }));
        assert!(!adjacent(p, Peak { dt: -0.041, ..p }));
    }
}
