//! Source: ft8rs 7271a73 decode/experiment/neural/reference/post.rs via B13 detail.
use super::*;
pub(super) fn run(f: &mut Frame<'_>, s: &Search) -> Result<(), String> {
    let mut chosen: Vec<Weak> = vec![];
    for w in f.failed() {
        if w.ee >= 45. || chosen.len() == 64 {
            break;
        }
        if !chosen
            .iter()
            .any(|a| (a.p.f - w.p.f).abs() < 1.5 && (a.p.dt - w.p.dt).abs() < 0.04)
        {
            chosen.push(w)
        }
    }
    let peaks: Vec<_> = chosen
        .iter()
        .flat_map(|w| {
            neighbors(Peak {
                origin: w.p.f,
                ..w.p
            })
        })
        .collect();
    let trials = f.evaluate(s, &peaks, false)?;
    for (seed, group) in chosen.iter().zip(trials.as_chunks::<8>().0) {
        let t = group.iter().min_by(|a, b| a.ee.total_cmp(&b.ee)).unwrap();
        if seed.ee - t.ee < 1. {
            continue;
        }
        if let Some(d) = f.net.recipe.decode.direct(&t.soft, t.ee, true, false) {
            f.add(Hit::make(t.p, &t.features, d, 4, "refine", f.sic_calls));
        }
    }
    Ok(())
}
