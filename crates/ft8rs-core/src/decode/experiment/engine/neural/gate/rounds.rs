// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/mod.rs
//! One owner for residual PCM, cancellation references and local retries.
//! Every round builds a fresh search object over its exact input version.
use super::*;
pub(super) struct Residual {
    pub audio: Vec<f32>,
    pub saved: cancel::Waves,
    pub retries: Vec<Peak>,
    pub shift: f32,
}

pub(super) fn run(job: &mut Slot<'_>, audio: Vec<f32>) -> Result<Residual, String> {
    let dsp = &job.net.dsp;
    let recipe = &job.net.recipe;
    let mut state = Residual {
        audio,
        saved: cancel::Waves::default(),
        retries: Vec::new(),
        shift: 0.,
    };
    let mut visited = acquisition::Visited::default();
    let mut changed = Vec::new();
    let mut start = 0;
    let deadline = job.deadline;
    for (pass, name) in ["gate.pass0", "gate.pass1", "gate.pass2", "gate.pass3"]
        .into_iter()
        .take(recipe.ports.flow.passes)
        .enumerate()
    {
        job.lineage_pass = Some(pass);
        if !job.active() {
            break;
        }
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            crate::capture::pcm(
                "gate_pass",
                &state.audio,
                serde_json::json!({"pass":pass,"shift":state.shift,"changed":changed,"sic":job.sic_calls}),
            );
        }
        let _pass = recipe.ports.span(name);
        acquisition::search(job, &state.audio, pass, &mut visited, &changed, state.shift)?;
        if job.hits.len() == start {
            break;
        }
        let Some(subtract) = recipe.sic else { break };
        let _sic = recipe.ports.span("gate.sic");
        changed.clear();
        let mut times = job.hits.iter().map(|h| h.row.dt as f32).collect::<Vec<_>>();
        if times.len() >= 6 {
            times.sort_by(f32::total_cmp);
            let t = times[times.len() / 2];
            if t.abs() >= 0.8 {
                state.shift = t.clamp(-2.5, 2.5)
            }
        }
        for group in job.hits[start..].chunks(6) {
            if Instant::now() >= deadline {
                break;
            }
            let kernel = recipe.ports.flow.cancel;
            let native = kernel == crate::flow::Kernel::Gate;
            let waves: Vec<_> = dsp.install(|| {
                group
                    .par_iter()
                    .map(|h| (h.direct && native).then(|| cancel::wave(&h.row)))
                    .collect()
            });
            for (hit, wave) in group.iter().zip(waves) {
                if Instant::now() >= deadline {
                    break;
                }
                if hit.direct {
                    if let Some(w) = wave {
                        subtract(&mut state.audio, &hit.row, &w);
                        if crate::live::stage() < 2
                            || (recipe.targeted_sic.is_some()
                                && recipe
                                    .ports
                                    .flow
                                    .steps()
                                    .contains(&crate::flow::Step::Focus))
                        {
                            state.saved.insert(&hit.row, w);
                        }
                    } else {
                        crate::flow::cancel(kernel, &mut state.audio, &hit.row, dsp);
                    }
                    job.sic_calls += 1;

                    let f = hit.row.freq as f32;
                    changed.push(f);
                    state.retries.push(Peak {
                        origin: 0.,
                        f,
                        dt: hit.row.dt as f32,
                        score: 0.,
                    });
                }
            }
        }
        start = job.hits.len();
        if changed.is_empty() {
            break;
        }
    }

    job.lineage_pass = None;
    Ok(state)
}
