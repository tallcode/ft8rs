//! B15. The enclosing slot handles audio ownership, final commit and the
//! callback. This interpreter schedules the Gate recipe on its frozen
//! post-SIC spectrum. Based on B14 gate/mod.rs::Receiver::receive.
use super::*;
use crate::flow::Step;

pub(super) fn run(
    job: &mut Slot<'_>,
    samples: &[f32],
    audio: Vec<f32>,
) -> Result<Option<history::Pending>, String> {
    let recipe = &job.net.recipe;
    let mut residual = rounds::run(job, audio)?;
    if job.net.model.is_none() {
        return Ok(None);
    }
    let stable = std::sync::OnceLock::new();
    let input = job.input(&residual.audio);
    let spectrum = || Bank {
        input,
        search: stable.get_or_init(|| (recipe.front.prepare)(&residual.audio)),
    };
    let mut ordered = false;
    let mut pending = None;
    // Freeze must still execute after a deadline. This is a snapshot, not a
    // commit: dropping it on a later stage error discards the pending history.
    let steps = recipe.ports.flow.steps();
    for (index, &phase) in steps.iter().enumerate() {
        match phase {
            Step::Freeze => {
                pending = recipe.history.then(|| history::Pending::seal(job));
            }
            _ if !job.active() => continue,
            Step::Cochannel | Step::Refine | Step::Revisit => {
                if !ordered {
                    job.weak.sort_by(|a, b| a.ee.total_cmp(&b.ee));
                    ordered = true;
                }
                if let Some(step) = recipe.tail.iter().find(|s| s.id == phase) {
                    let _span = recipe.ports.span(step.name);
                    (step.run)(job, spectrum(), &residual.retries)?;
                }
            }
            Step::Supplement => supplement::run(job, spectrum())?,
            Step::Repeat => {
                if job.has_history() {
                    if let Some(compete) = recipe.repeat {
                        let _span = recipe.ports.span("gate.repeat");
                        compete(job, spectrum(), None)?;
                    }
                }
            }
            Step::Focus => {
                // Targeted residual accounting is local to this step even
                // when a custom sequence puts it before REPEAT.
                let previous = job.sic_calls;
                focus::focus(
                    job,
                    samples,
                    spectrum().search,
                    residual.shift,
                    &mut residual.saved,
                    crate::live::stage() >= 2 && !steps[index + 1..].contains(&Step::Focus),
                )?;
                job.sic_calls = previous;
            }
            _ => return Err("post stage incompatible with Gate".into()),
        }
    }
    Ok(pending)
}
