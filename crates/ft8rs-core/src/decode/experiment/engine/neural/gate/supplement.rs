// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/supplement.rs
//! The stable stream, its hit order and both history queues are frozen first.
//! Revisit failures on a private residual. No supplemental observation can be
//! used as the basis for another recovery or alter subsequent base slots.
use super::*;
pub(super) fn run(job: &mut Slot<'_>, bank: Bank<'_>) -> Result<(), String> {
    let recipe = &job.net.recipe;
    let Some(recover) = recipe.weak else {
        return Ok(());
    };
    let mut seeds = Vec::new();
    {
        let _span = recipe.ports.span("gate.weak");
        recover(job, bank, &mut seeds)?;
    }
    if let Some(align) = recipe.realign {
        if !seeds.is_empty() && job.active() {
            let _span = recipe.ports.span("gate.realign");
            align(job, bank, &mut seeds)?;
        }
    }
    Ok(())
}
pub(super) fn weak(
    job: &mut Slot<'_>,
    bank: Bank<'_>,
    seeds: &mut Vec<Peak>,
) -> Result<(), String> {
    let recipe = &job.net.recipe;
    let mut pool: Vec<_> = job.weak.iter().filter(|w| w.ee < 48.).collect();
    pool.sort_by(|a, b| a.ee.total_cmp(&b.ee));
    let view = ReadOnly {
        memory: &job.net.memory,
        time: job.time,
        config: job.config,
    };

    let pool: Vec<_> = pool
        .into_iter()
        .filter(|w| {
            !job.hits.iter().any(|h| {
                (h.row.freq - w.p.f as f64).abs() < 1. && (h.row.dt - w.p.dt as f64).abs() < 0.04
            })
        })
        .collect();
    let answers: Vec<_> = job.net.dsp.install(|| {
        pool.par_iter()
            .map(|w| {
                recipe
                    .recovery
                    .decode(&recipe.ports, w.p, &w.soft, w.ee, &view, "supplement")
            })
            .collect()
    });
    for (w, result) in pool.into_iter().zip(answers) {
        if Instant::now() >= job.deadline {
            return Ok(());
        }
        let p = w.p;
        if job
            .hits
            .iter()
            .any(|h| (h.row.freq - p.f as f64).abs() < 1. && (h.row.dt - p.dt as f64).abs() < 0.04)
        {
            continue;
        }
        if seeds.len() < 32
            && !seeds
                .iter()
                .any(|q| (q.f - p.f).abs() < 1. && (q.dt - p.dt).abs() < 0.04)
        {
            seeds.push(p);
        }
        if let Some((msg, tones, method, _)) = result {
            // SNR is measured below on a fresh spectrum, not inferred from LLR confidence.
            let mut x = vec![];
            (recipe.front.extract)(bank.search, p, &mut x, true);
            let site = crate::lineage::Site::gate("supplement", method, None, w.sic_calls);
            (recipe.publish)(
                &mut job.hits,
                &mut |row| (job.emit)(row, site),
                p,
                &x,
                msg,
                tones,
            );
        }
    }

    Ok(())
}
pub(super) fn realign(
    job: &mut Slot<'_>,
    bank: Bank<'_>,
    seeds: &mut [Peak],
) -> Result<(), String> {
    let recipe = &job.net.recipe;
    let view = ReadOnly {
        memory: &job.net.memory,
        time: job.time,
        config: job.config,
    };

    if seeds.is_empty() {
        return Ok(());
    }
    let s = aligned::Search::from_stable(bank.search);
    let centers: Vec<_> = seeds
        .iter()
        .map(|&p| Peak {
            f: (p.f / 3.125).round_ties_even() * 3.125,
            dt: (p.dt * 25.).round_ties_even() / 25.,
            ..p
        })
        .collect();
    let aligned: Vec<_> = if recipe.ports.flow.align == crate::flow::Kernel::Gate {
        job.net
            .dsp
            .install(|| {
                centers
                    .par_iter()
                    .map(|&p| (recipe.front.realign)(&s, p))
                    .collect::<Vec<_>>()
            })
            .into_iter()
            .flatten()
            .collect()
    } else {
        let points: Vec<_> = centers.into_iter().map(bridge::point).collect();
        acquisition::imported(job.net, bank.input, &points)?
    };
    let mut peaks: Vec<Peak> = vec![];
    for p in aligned {
        if p.score > 0.
            && (job.config.nfa..=job.config.nfb).contains(&(p.f as f64))
            && !peaks
                .iter()
                .any(|q| (p.f - q.f).abs() < 0.02 && (p.dt - q.dt).abs() < 0.001)
        {
            peaks.push(p)
        }
    }
    for chunk in peaks.chunks(16) {
        if Instant::now() >= job.deadline {
            break;
        }
        let xs: Vec<f32> = job.net.dsp.install(|| {
            chunk
                .par_iter()
                .map(|&p| {
                    let mut v = Vec::with_capacity(FEATURES);
                    (recipe.front.alternate)(&s, p, &mut v, true);
                    v
                })
                .collect::<Vec<_>>()
                .into_iter()
                .flatten()
                .collect()
        });
        let ys = bank.soft(job.net, chunk.iter().copied(), &xs)?;
        for ((&p, y), x) in chunk
            .iter()
            .zip(ys.iter())
            .zip(xs.as_chunks::<FEATURES>().0)
        {
            let Some(y) = y else { continue };
            let ee = fec::errors(y);
            if ee >= 48. {
                continue;
            }
            if let Some((msg, t, method, _)) = job.net.dsp.install(|| {
                recipe
                    .recovery
                    .decode(&recipe.ports, p, y, ee, &view, "supplement_aligned")
            }) {
                let site =
                    crate::lineage::Site::gate("supplement_aligned", method, None, job.sic_calls);
                (recipe.publish)(
                    &mut job.hits,
                    &mut |row| (job.emit)(row, site),
                    p,
                    x,
                    msg,
                    t,
                );
            }
        }
    }
    Ok(())
}

pub(super) fn emit(
    hits: &mut Vec<Observation>,
    callback: &mut dyn FnMut(StreamDecodedMessage),
    p: Peak,
    x: &[f32],
    msg: String,
    itone: [i32; 79],
) {
    let row = StreamDecodedMessage {
        msg,
        itone,
        freq: p.f.into(),
        dt: p.dt.into(),
        sync: p.score.into(),
        snr: estimate_snr(x, &itone),
    };
    if hits.iter().any(|o| {
        o.row.itone == itone || memory::same_sender(&itone, &o.row.itone) || ghost(&row, &o.row)
    }) {
        return;
    }
    callback(row.clone());
    hits.push(Observation { row, direct: false });
}
