//! Source: ft8rs 7271a73 decode/experiment/neural/reference/post.rs via B13 detail.
use super::*;
pub(super) fn run(f: &mut Frame<'_>, s: &Search) -> Result<(), String> {
    let peaks: Vec<_> = f.net.dsp.install(|| {
        f.hits
            .par_iter()
            .map(|h| (f.net.recipe.front.dense)(s, h.p))
            .collect::<Vec<_>>()
            .into_iter()
            .flatten()
            .collect()
    });
    let centers = f.evaluate(s, &peaks, false)?;
    let retry: Vec<_> = centers
        .iter()
        .filter(|t| t.ee < 66.)
        .flat_map(|t| neighbors(t.p))
        .collect();
    let around = f.evaluate(s, &retry, false)?;
    let mut it = around.into_iter();
    let mut jobs = vec![];
    for (i, t) in centers.into_iter().enumerate() {
        let expand = t.ee < 66.;
        jobs.push((i, t));
        if expand {
            jobs.extend(it.by_ref().take(8).map(|t| (i, t)))
        }
    }
    let answers: Vec<_> = f.net.dsp.install(|| {
        jobs.par_iter()
            .map(|(_, t)| f.net.recipe.decode.direct(&t.soft, t.ee, true, false))
            .collect()
    });
    let mut last = None;
    for ((i, t), a) in jobs.into_iter().zip(answers) {
        if last == Some(i) {
            continue;
        }
        if let Some(d) = a {
            if f.add(Hit::make(t.p, &t.features, d, 4, "cochannel", f.sic_calls)) {
                last = Some(i)
            }
        }
    }
    Ok(())
}
