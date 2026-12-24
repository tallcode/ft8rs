// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/targeted.rs
//! Alternate-residual searches. The dense pass owns grid generation and
//! later consumers cannot feed the frozen history or the original residual.
use super::*;
use crate::flow::{self, Fec, Kernel};
fn neighbors(p: Peak) -> impl Iterator<Item = Peak> {
    let dt = p.dt;
    (-1..=1).flat_map(move |a| {
        (-1..=1).filter_map(move |b| {
            (a != 0 || b != 0).then_some(Peak {
                f: p.f + 0.4 * a as f32,
                dt: dt + 0.005 * b as f32,
                ..p
            })
        })
    })
}
fn in_band(config: &StreamDecodeConfig, p: Peak) -> bool {
    (config.nfa..=config.nfb).contains(&(p.f as f64)) && p.dt.is_finite()
}

struct Context<'a> {
    audio: &'a [f32],
    search: &'a Search,
    references: &'a [Peak],
    shift: f32,
}
pub(super) struct Step {
    name: &'static str,
    run: fn(&mut Slot<'_>, &Context<'_>, &mut Vec<Peak>) -> Result<(), String>,
}
pub(super) fn steps(enabled: impl Fn(&str) -> bool) -> Vec<Step> {
    [
        Step {
            name: "gate.targeted_cc",
            run: dense,
        },
        Step {
            name: "gate.targeted_scan",
            run: scan,
        },
        Step {
            name: "gate.targeted_grid",
            run: |job, ctx, peaks| grid(job, ctx, peaks),
        },
    ]
    .into_iter()
    .filter(|step| enabled(step.name))
    .collect()
}
pub(super) fn run(
    job: &mut Slot<'_>,
    audio: &[f32],
    shift: f32,
    refs: &[StreamDecodedMessage],
) -> Result<(), String> {
    let references: Vec<_> = refs
        .iter()
        .map(|h| Peak {
            f: h.freq as f32,
            dt: h.dt as f32,
            origin: 0.,
            score: 1.,
        })
        .collect();
    let history = job.has_history();
    if references.is_empty() && !history {
        return Ok(());
    }
    let recipe = &job.net.recipe;
    let s = (recipe.front.prepare)(audio);
    let alt = aligned::Search::from_stable(&s);
    let bank = Bank {
        input: job.input(audio),
        search: &s,
    };
    if history && Instant::now() < job.deadline {
        if let Some(compete) = recipe.targeted_repeat {
            let _span = recipe.ports.span("gate.targeted_repeat");
            compete(job, bank, Some(&alt))?;
        }
    }
    if references.is_empty() || Instant::now() >= job.deadline {
        return Ok(());
    }

    let ctx = Context {
        audio,
        search: &s,
        references: &references,
        shift,
    };
    let mut grid = vec![];
    for step in &recipe.target {
        if !job.active() {
            break;
        }
        let _span = recipe.ports.span(step.name);
        (step.run)(job, &ctx, &mut grid)?;
    }
    Ok(())
}
fn dense(job: &mut Slot<'_>, ctx: &Context<'_>, grid: &mut Vec<Peak>) -> Result<(), String> {
    let front = &job.net.recipe.front;
    let cfg = job.config;
    let dense: Vec<_> = job.net.dsp.install(|| {
        ctx.references
            .par_iter()
            .map(|&p| (front.dense)(ctx.search, p))
            .collect::<Vec<_>>()
            .into_iter()
            .flatten()
            .filter(|p| in_band(cfg, *p))
            .collect()
    });

    evaluate(job, ctx, &dense, "q_cc", false, grid)
}
fn scan(job: &mut Slot<'_>, ctx: &Context<'_>, _: &mut Vec<Peak>) -> Result<(), String> {
    let front = &job.net.recipe.front;
    let cfg = job.config;
    let deadline = job.deadline;
    let input = job.input(ctx.audio);
    let program = &job.net.recipe.ports.flow;
    let local: Vec<_> = job
        .net
        .dsp
        .install(|| {
            flow::gather(program, input, || {
                (front.scan)(
                    &(front.spectrum)(ctx.audio),
                    cfg.nfa as f32,
                    cfg.nfb as f32,
                    ctx.shift,
                    deadline,
                )
                .into_iter()
                .map(bridge::point)
                .collect()
            })
        })
        .into_iter()
        .filter(|p| {
            ctx.references
                .iter()
                .any(|r| (p.f as f32 - r.f).abs() < 50.)
        })
        .take(72)
        .collect();
    let mut scan = Vec::new();
    if program.align == Kernel::Gate {
        let seeds: Vec<_> = local.into_iter().map(bridge::peak).collect();
        let pairs = job
            .net
            .dsp
            .install(|| (front.pairs)(front, ctx.search, &seeds));
        for [a, b] in pairs {
            if in_band(cfg, a) && a.score > 0. {
                scan.push(a)
            }
            if b.score > 0.75 * a.score && a.score > 2. && in_band(cfg, b) {
                scan.push(b)
            }
        }
    } else {
        scan = acquisition::imported(job.net, input, &local)?;
    }
    evaluate(job, ctx, &scan, "q_scan", true, &mut vec![])
}
fn grid(job: &mut Slot<'_>, ctx: &Context<'_>, grid: &mut [Peak]) -> Result<(), String> {
    evaluate(job, ctx, grid, "q_grid", true, &mut vec![])
}
fn evaluate(
    job: &mut Slot<'_>,
    ctx: &Context<'_>,
    peaks: &[Peak],
    stage: &'static str,
    filter: bool,
    grid: &mut Vec<Peak>,
) -> Result<(), String> {
    let recipe = &job.net.recipe;
    let bank = Bank {
        input: job.input(ctx.audio),
        search: ctx.search,
    };
    let view = ReadOnly {
        memory: &job.net.memory,
        time: job.time,
        config: job.config,
    };
    for group in peaks.chunks(48) {
        if Instant::now() >= job.deadline {
            return Ok(());
        }
        let xs: Vec<_> = job.net.dsp.install(|| {
            group
                .par_iter()
                .map(|&p| {
                    let mut x = Vec::with_capacity(FEATURES);
                    (recipe.front.extract)(bank.search, p, &mut x, true);
                    x
                })
                .collect()
        });
        let features = xs.concat();
        let scores =
            if filter && recipe.ports.enabled("gate.screener") && exchange::local(&recipe.ports) {
                job.net
                    .screen
                    .as_ref()
                    .map(|model| job.net.evaluate(model, &features, 1))
                    .transpose()?
            } else {
                None
            };
        let kept: Vec<_> = group
            .iter()
            .copied()
            .zip(xs)
            .enumerate()
            .filter_map(|(i, (p, x))| {
                if scores.as_ref().is_some_and(|v| v[i] >= 69.) && p.score < 16. {
                    return None;
                }
                Some((p, x))
            })
            .collect();
        for batch in kept.chunks(16) {
            if Instant::now() >= job.deadline {
                return Ok(());
            }
            let x: Vec<f32> = batch.iter().flat_map(|(_, x)| x.iter().copied()).collect();
            let ys = bank.soft(job.net, batch.iter().map(|(p, _)| *p), &x)?;
            let answers: Vec<_> = job.net.dsp.install(|| {
                batch
                    .par_iter()
                    .zip(ys.par_iter())
                    .map(|((p, _), y)| {
                        let Some(y) = y else {
                            return (f32::INFINITY, None);
                        };
                        let ee = fec::errors(y);
                        let hit = recipe
                            .primary
                            .decode(&recipe.ports, *p, y, ee, &view, stage)
                            .map(|(m, t, method, _)| {
                                (m, t, if method == stage { "direct" } else { method })
                            })
                            .or_else(|| {
                                if ee < 48. && recipe.ports.flow.fec == Fec::Gate {
                                    recipe
                                        .recovery
                                        .decode(&recipe.ports, *p, y, ee, &view, stage)
                                        .map(|(m, t, origin, _)| (m, t, origin))
                                        .or_else(|| {
                                            if ee < 28. {
                                                recipe
                                                    .deep
                                                    .and_then(|attempt| attempt(y))
                                                    .map(|(m, t)| (m, t, "osd4"))
                                            } else {
                                                None
                                            }
                                        })
                                } else {
                                    None
                                }
                            });
                        (ee, hit)
                    })
                    .collect()
            });
            for ((p, x), (ee, hit)) in batch.iter().zip(answers) {
                if let Some((msg, t, method)) = hit {
                    let site = crate::lineage::Site::gate(stage, method, None, job.sic_calls);
                    (recipe.publish)(
                        &mut job.hits,
                        &mut |row| (job.emit)(row, site),
                        *p,
                        x,
                        msg,
                        t,
                    );
                } else if stage == "q_cc" && ee < 66. {
                    grid.extend(neighbors(*p).filter(|&q| in_band(job.config, q)));
                }
            }
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn eight_neighbors_inside_band() {
        let p = Peak {
            origin: 0.,
            score: 1.,
            f: 1500.,
            dt: 0.,
        };
        let cfg = StreamDecodeConfig::default();
        assert_eq!(neighbors(p).filter(|q| in_band(&cfg, *q)).count(), 8);
        assert!(neighbors(p).all(|q| q.dt != 0. || q.f != p.f));
        assert_eq!(
            neighbors(Peak {
                f: cfg.nfa as f32,
                ..p
            })
            .filter(|q| in_band(&cfg, *q))
            .count(),
            5
        );
    }
}
