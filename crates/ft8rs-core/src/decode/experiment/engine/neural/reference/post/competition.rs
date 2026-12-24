//! Source: ft8rs 7271a73 decode/experiment/neural/reference/post.rs via B13 detail.
use super::*;
use crate::decode::encode174_91::encode174_91;
struct Station {
    codes: Vec<[u8; 77]>,
    centers: Vec<Peak>,
}
pub(super) fn run(f: &mut Frame<'_>, s: &Search) -> Result<(), String> {
    let mut groups: Vec<Station> = vec![];
    for h in &f.prior {
        let b = &h.bits;
        if !matches!(fec::value(&b[74..77]), 1 | 2 | 4)
            || !f.unseen(b)
            || f.hits.iter().any(|k| repeat::same(b, &k.bits))
        {
            continue;
        }
        let i = groups
            .iter()
            .position(|g| repeat::same(&g.codes[0], b))
            .unwrap_or_else(|| {
                groups.push(Station {
                    codes: vec![],
                    centers: vec![],
                });
                groups.len() - 1
            });
        let g = &mut groups[i];
        let code = prior77(b);
        if g.codes.len() < 64 && !g.codes.contains(&code) {
            g.codes.push(code)
        }
        if g.centers.len() < 2
            && !g
                .centers
                .iter()
                .any(|q| (h.p.f - q.f).abs() < 1. && (h.p.dt - q.dt).abs() < 0.05)
        {
            g.centers.push(Peak { score: 1., ..h.p })
        }
    }
    let candidates: Vec<_> = if f.net.recipe.ports.flow.align == crate::flow::Kernel::Reference {
        f.net.dsp.install(|| {
            groups
                .par_iter()
                .map(|g| {
                    let peaks: Vec<_> = g
                        .centers
                        .iter()
                        .flat_map(|&p| (f.net.recipe.front.align)(s, p))
                        .filter(|p| p.score > 0.)
                        .collect();
                    ((f.net.recipe.ports.choices)(&g.codes), peaks)
                })
                .collect()
        })
    } else {
        // One FFT per batch. Consume exactly one outcome for each station
        // center before dropping rejected alignments, preserving ownership.
        let centers: Vec<_> = groups
            .iter()
            .flat_map(|g| g.centers.iter().copied())
            .collect();
        let mut aligned = f.foreign_align(&centers)?.into_iter();
        groups
            .iter()
            .map(|g| {
                let peaks = aligned
                    .by_ref()
                    .take(g.centers.len())
                    .flatten()
                    .filter(|p| p.score > 0.)
                    .collect();
                ((f.net.recipe.ports.choices)(&g.codes), peaks)
            })
            .collect()
    };
    let peaks: Vec<_> = candidates
        .iter()
        .flat_map(|(_, p)| p.iter().copied())
        .collect();
    let trials = f.evaluate(s, &peaks, false)?;
    let mut it = trials.into_iter();
    for (g, (words, locs)) in groups.iter().zip(candidates) {
        let mut best = -2.;
        let mut winner = None;
        for t in it.by_ref().take(locs.len()) {
            if t.soft.is_empty() {
                continue;
            }
            let mut scores = words
                .iter()
                .enumerate()
                .map(|(i, w)| (i, fec::agreement(&t.soft, w)))
                .collect::<Vec<_>>();
            scores.sort_by(|a, b| b.1.total_cmp(&a.1));
            let Some(&(k, v)) = scores.first() else {
                continue;
            };
            let mut runner = scores.get(1).map_or(0.35, |r| r.1);
            if fec::value(&words[0][74..77]) == 4 {
                runner = runner.max(0.35)
            }
            if v > best {
                best = v;
                winner = Some((k, v - runner, t))
            }
        }
        let Some((k, gap, t)) = winner else { continue };
        let known = k < g.codes.len();
        let (rho, min_gap) = if known { (0.40, 0.15) } else { (0.55, 0.20) };
        let w = words[k];
        if best < rho
            || gap < min_gap
            || !f.unseen(&w)
            || encode174_91(&w[..77]) != w[..]
            || unpack77(&w[..77], None).is_none()
        {
            continue;
        }
        let mut h = Hit::make(t.p, &t.features, (w, "REPEAT"), 4, "repeat", f.sic_calls);
        let detail = if known {
            "repeat_known"
        } else {
            "repeat_predicted"
        };
        h.site = crate::lineage::Site::reference("repeat", detail, 4, f.sic_calls);
        f.hits.push(h);
    }
    Ok(())
}
