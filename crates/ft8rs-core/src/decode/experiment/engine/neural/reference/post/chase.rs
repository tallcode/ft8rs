//! Source: ft8rs 7271a73 decode/experiment/neural/reference/post.rs via B13 detail.
use super::*;
pub(super) fn nearest(frame: &[Weak], p: Peak) -> Option<&Weak> {
    let mut best = None;
    let mut dist = f64::INFINITY;
    for w in frame {
        let df = (p.f - w.p.f).abs() / 2.5;
        let dt = (p.dt - w.p.dt).abs() / 0.12;
        let d = df * df + dt * dt;
        if df <= 1. && dt <= 1. && d < dist {
            dist = d;
            best = Some(w)
        }
    }
    best
}
fn chase_support(ports: &Ports, y: &[f32], w: &Word) -> (f64, f64) {
    let rho = fec::agreement(y, w);
    let alt = if matches!(fec::value(&w[74..77]), 1 | 2) {
        (ports.choices)(&[prior77(w)])
            .into_iter()
            .skip(1)
            .map(|b| fec::agreement(y, &b))
            .reduce(f64::max)
            .unwrap_or(0.35)
    } else {
        0.35
    };
    (rho, rho - alt)
}
pub(super) fn run(f: &mut Frame<'_>, s: &Search) -> Result<(), String> {
    for w in f.failed() {
        let prior: Vec<_> = f.previous.iter().filter_map(|h| nearest(h, w.p)).collect();
        if prior.is_empty() {
            continue;
        }
        let combinations = if prior.len() == 2 { 3 } else { 1 };
        for mask in 1..=combinations {
            let selected: Vec<_> = prior
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, t)| *t)
                .collect();
            let mut y: Vec<_> = w.soft.iter().map(|v| v.clamp(-4., 4.)).collect();
            for t in &selected {
                for (z, v) in y.iter_mut().zip(&t.soft) {
                    *z += v.clamp(-4., 4.)
                }
            }
            let Some(d) = f.net.recipe.decode.direct(&y, fec::errors(&y), false, true) else {
                continue;
            };
            if !f.unseen(&d.0) || f.hits.iter().any(|h| repeat::same(&h.bits, &d.0)) {
                continue;
            }
            let (rho, margin) = chase_support(&f.net.recipe.ports, &w.soft, &d.0);
            let old = selected
                .iter()
                .map(|t| fec::agreement(&t.soft, &d.0))
                .fold(-1., f64::max);
            if rho < 0.30 || margin < 0.05 || old < 0.20 {
                continue;
            }
            let fixed = Peak {
                f: w.p.f,
                origin: w.p.f,
                dt: (w.p.dt * 200.).round_ties_even() / 200.,
                score: 0.,
            };
            let hit = Hit::make(
                w.p,
                &(f.net.recipe.front.extract)(s, fixed),
                d,
                4,
                "chase",
                w.sic_calls,
            );
            if f.add(hit) {
                break;
            }
        }
    }

    Ok(())
}
