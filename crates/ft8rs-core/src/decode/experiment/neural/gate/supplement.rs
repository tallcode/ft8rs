//! The stable stream, its hit order and both history queues are frozen first.
//! Revisit failures on a private residual. No supplemental observation can be
//! used as the basis for another recovery or alter subsequent base slots.
use super::*;
pub(super) fn run(job: &mut Slot<'_>, stable: &Search) -> Result<(), String> {
    let mut seeds: Vec<Peak> = vec![];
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
            .map(|w| recover::decode(w.p, &w.soft, w.ee, &view))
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
        if let Some((msg, tones)) = result {
            // SNR is measured below on a fresh spectrum, not inferred from LLR confidence.
            let mut x = vec![];
            stable.extract(p, &mut x, true);
            emit(&mut job.hits, job.emit, p, &x, msg, tones);
        }
    }
    if seeds.is_empty() {
        return Ok(());
    }
    let s = aligned::Search::from_stable(stable);
    let pairs: Vec<_> = job.net.dsp.install(|| {
        seeds
            .par_iter()
            .map(|&p| {
                let seed = Peak {
                    f: (p.f / 3.125).round_ties_even() * 3.125,
                    dt: (p.dt * 25.).round_ties_even() / 25.,
                    ..p
                };
                s.align(seed)
            })
            .collect()
    });
    let mut peaks: Vec<Peak> = vec![];
    for &p in pairs.iter().flatten() {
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
                    s.extract(p, &mut v, true);
                    v
                })
                .collect::<Vec<_>>()
                .into_iter()
                .flatten()
                .collect()
        });
        let ys = infer(&job.net.model, &job.net.options, &xs, 174)?;
        for ((&p, y), x) in chunk
            .iter()
            .zip(ys.chunks_exact(174))
            .zip(xs.chunks_exact(FEATURES))
        {
            let ee = fec::errors(y);
            if ee >= 48. {
                continue;
            }
            if let Some((msg, t)) = job.net.dsp.install(|| recover::decode(p, y, ee, &view)) {
                emit(&mut job.hits, job.emit, p, x, msg, t);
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
