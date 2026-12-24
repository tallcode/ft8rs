// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/mod.rs
//! Follow-up searches run on one frozen spectrum. They may append hits,
//! but cannot change the primary residual or the list of SIC seed positions.
use super::*;
use crate::flow::{Kernel, Step as Stage};
pub(super) struct Step {
    pub id: Stage,
    pub name: &'static str,
    pub run: fn(&mut Slot<'_>, Bank<'_>, &[Peak]) -> Result<(), String>,
}
pub(super) fn steps(ports: &Ports) -> Vec<Step> {
    ports
        .flow
        .steps()
        .iter()
        .filter_map(|&id| {
            let step = match id {
                Stage::Cochannel => Step {
                    id,
                    name: "gate.cochannel",
                    run: cochannel,
                },
                Stage::Refine => Step {
                    id,
                    name: "gate.refine",
                    run: refine,
                },
                Stage::Revisit => Step {
                    id,
                    name: "gate.revisit",
                    run: revisit,
                },
                _ => return None,
            };
            ports.enabled(step.name).then_some(step)
        })
        .collect()
}
fn cochannel(job: &mut Slot<'_>, bank: Bank<'_>, peaks: &[Peak]) -> Result<(), String> {
    let channel = job.net.recipe.front.cochannel;
    let mut cc = Vec::new();
    for vv in job.net.dsp.install(|| {
        peaks
            .par_iter()
            .map(|&p| channel(bank.search, p))
            .collect::<Vec<_>>()
    }) {
        if Instant::now() >= job.deadline {
            break;
        }
        for v in vv {
            for df in [0., -0.4, 0.4] {
                for dt in [0., -0.005, 0.005] {
                    cc.push(Peak {
                        origin: 0.,
                        f: v.f + df,
                        dt: v.dt + dt,
                        ..v
                    })
                }
            }
        }
    }
    debug_assert_eq!(cc.len() % peak::WIDTH, 0);
    job.map_batch(bank, cc, "cochannel", true)?;

    Ok(())
}
fn refine(job: &mut Slot<'_>, bank: Bank<'_>, seeds: &[Peak]) -> Result<(), String> {
    let mut peaks = seeds.to_vec();
    let mut centers: Vec<Peak> = vec![];
    for w in &job.weak {
        if w.ee > 46. || centers.len() >= 24 {
            break;
        }
        if !centers
            .iter()
            .any(|p| (w.p.f - p.f).abs() < 0.6 && (w.p.dt - p.dt).abs() < 0.02)
        {
            centers.push(w.p);
        }
    }
    for p in centers {
        for df in [-0.4, 0., 0.4] {
            for dt in [-0.005, 0., 0.005] {
                if df != 0. || dt != 0. {
                    peaks.push(Peak {
                        origin: 0.,
                        f: p.f + df,
                        dt: p.dt + dt,
                        ..p
                    });
                }
            }
        }
    }
    job.map_batch(bank, peaks, "refine", true)?;

    Ok(())
}
fn revisit(job: &mut Slot<'_>, bank: Bank<'_>, _: &[Peak]) -> Result<(), String> {
    if job.config.lft8apon && !job.config.lapcqonly {
        let mut revisit = vec![];
        for r in job.net.memory.prior(job.time) {
            if revisit.len() >= 96 || Instant::now() >= job.deadline {
                break;
            }
            if job.hits.iter().any(|h| {
                (h.row.freq - r.p.f as f64).abs() < 2. && (h.row.dt - r.p.dt as f64).abs() < 0.1
            }) {
                continue;
            }
            if revisit
                .iter()
                .any(|p: &Peak| (p.f - r.p.f).abs() < 1. && (p.dt - r.p.dt).abs() < 0.05)
            {
                continue;
            }
            let mut seed = r.p;
            seed.f = (seed.f * 16.).round() / 16.;
            revisit.push(seed);
            if job.net.recipe.ports.flow.align == Kernel::Gate {
                revisit.extend((job.net.recipe.front.align)(bank.search, seed));
            }
        }
        if job.net.recipe.ports.flow.align != Kernel::Gate {
            let points: Vec<_> = revisit.into_iter().map(bridge::point).collect();
            revisit = acquisition::imported(job.net, bank.input, &points)?;
        }
        job.map_batch(bank, revisit, "revisit", false)?;
    }

    Ok(())
}
