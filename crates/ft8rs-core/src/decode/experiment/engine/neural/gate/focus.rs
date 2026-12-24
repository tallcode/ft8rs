// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/targeted.rs
//! Revisit only the neighbourhoods of direct decodes on the alternate
//! residual. No result updates stable cancellation, history or the weak pool.
use super::*;
// Deep retries read the frozen weak pool. A direct retry can be used for
// local cancellation only; no supplemental rows go back into Memory.
pub(super) fn focus(
    job: &mut Slot<'_>,
    samples: &[f32],
    stable: &Search,
    shift: f32,
    saved: &mut cancel::Waves,
    last_use: bool,
) -> Result<(), String> {
    let mut refs: Vec<_> = job
        .hits
        .iter()
        .filter(|h| h.direct)
        .map(|h| h.row.clone())
        .collect();

    let recipe = &job.net.recipe;
    if let Some(attempt) = recipe.deep {
        let _span = recipe.ports.span("gate.deep");
        deep(job, stable, &mut refs, attempt)?;
    }
    let Some(subtract) = recipe.targeted_sic else {
        return Ok(());
    };
    if !job.active() {
        return Ok(());
    }
    let residual = {
        let _span = recipe.ports.span("gate.targeted_sic");
        if refs.len() < 2 && !job.has_history() {
            return Ok(());
        }
        refs.sort_by(|a, b| b.snr.total_cmp(&a.snr));
        let mut residual = vec![0.; 180000];
        let n = samples.len().min(residual.len());
        residual[..n].copy_from_slice(&samples[..n]);
        for chunk in refs.chunks(6) {
            if Instant::now() >= job.deadline {
                return Ok(());
            }
            let kernel = recipe.ports.flow.cancel;
            if kernel != crate::flow::Kernel::Gate {
                for row in chunk {
                    crate::flow::cancel(kernel, &mut residual, row, &job.net.dsp);
                }
                continue;
            }
            let waves: Vec<_> = job
                .net
                .dsp
                .install(|| chunk.par_iter().map(|r| saved.get(r)).collect());
            for (r, w) in chunk.iter().zip(waves) {
                subtract(&mut residual, r, &w)
            }
        }
        job.sic_calls = refs.len();

        residual
    };
    if last_use {
        *saved = Default::default();
    }
    targeted::run(job, &residual, shift, &refs)
}
fn deep(
    job: &mut Slot<'_>,
    stable: &Search,
    refs: &mut Vec<StreamDecodedMessage>,
    attempt: fn(&[f32]) -> Option<correction::Message>,
) -> Result<(), String> {
    let mut weak: Vec<_> = job.weak.iter().filter(|w| w.ee < 28.).collect();
    weak.sort_by(|a, b| a.ee.total_cmp(&b.ee));

    for batch in weak.chunks(8) {
        if Instant::now() >= job.deadline {
            return Ok(());
        }
        let attempts: Vec<_> = job
            .net
            .dsp
            .install(|| batch.par_iter().map(|w| attempt(&w.soft)).collect());
        for (w, hit) in batch.iter().zip(attempts) {
            let Some((msg, t)) = hit else { continue };
            let mut x = Vec::with_capacity(FEATURES);
            (job.net.recipe.front.extract)(stable, w.p, &mut x, true);
            let n = job.hits.len();
            let site = crate::lineage::Site::gate("targeted_deep", "osd4", None, w.sic_calls);
            (job.net.recipe.publish)(
                &mut job.hits,
                &mut |row| (job.emit)(row, site),
                w.p,
                &x,
                msg,
                t,
            );
            if job.hits.len() > n {
                refs.push(job.hits[n].row.clone())
            }
        }
    }

    Ok(())
}
