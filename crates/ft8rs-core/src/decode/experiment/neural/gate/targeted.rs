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
    saved: &cancel::Waves,
) -> Result<(), String> {
    let mut refs: Vec<_> = job
        .hits
        .iter()
        .filter(|h| h.direct)
        .map(|h| h.row.clone())
        .collect();
    let mut weak: Vec<_> = job.weak.iter().filter(|w| w.ee < 28.).collect();
    weak.sort_by(|a, b| a.ee.total_cmp(&b.ee));

    for batch in weak.chunks(8) {
        if Instant::now() >= job.deadline {
            return Ok(());
        }
        let attempts: Vec<_> = job
            .net
            .dsp
            .install(|| batch.par_iter().map(|w| fec::deeper(&w.soft)).collect());
        for (w, hit) in batch.iter().zip(attempts) {
            let Some((msg, t)) = hit else { continue };
            let mut x = Vec::with_capacity(FEATURES);
            stable.extract(w.p, &mut x, true);
            let n = job.hits.len();
            supplement::emit(&mut job.hits, job.emit, w.p, &x, msg, t);
            if job.hits.len() > n {
                refs.push(job.hits[n].row.clone())
            }
        }
    }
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
        let waves: Vec<_> = job
            .net
            .dsp
            .install(|| chunk.par_iter().map(|r| saved.get(r)).collect());
        for (r, w) in chunk.iter().zip(waves) {
            sic::remove(&mut residual, r, &w)
        }
    }
    run(job, &residual, shift, &refs)
}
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
fn run(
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
    let s = Search::new(audio);
    let alt = aligned::Search::from_stable(&s);
    if history && Instant::now() < job.deadline {
        repeat::compete(job, &s, Some(&alt))?;
    }
    if references.is_empty() || Instant::now() >= job.deadline {
        return Ok(());
    }
    let cfg = job.config;
    let dense: Vec<_> = job.net.dsp.install(|| {
        references
            .par_iter()
            .map(|&p| s.dense_channel(p))
            .collect::<Vec<_>>()
            .into_iter()
            .flatten()
            .filter(|p| in_band(cfg, *p))
            .collect()
    });
    let mut grid = Vec::new();
    evaluate(job, &s, &dense, "q_cc", false, &mut grid)?;
    if Instant::now() >= job.deadline {
        return Ok(());
    }
    let deadline = job.deadline;
    let local: Vec<_> = job
        .net
        .dsp
        .install(|| {
            signal::scan(
                &signal::spectra(audio),
                cfg.nfa as f32,
                cfg.nfb as f32,
                shift,
                deadline,
            )
        })
        .into_iter()
        .filter(|p| references.iter().any(|r| (p.f - r.f).abs() < 50.))
        .take(72)
        .collect();
    let pairs = job
        .net
        .dsp
        .install(|| local.par_iter().map(|&p| s.align(p)).collect::<Vec<_>>());
    let mut scan = Vec::new();
    for [a, b] in pairs {
        if in_band(cfg, a) && a.score > 0. {
            scan.push(a)
        }
        if b.score > 0.75 * a.score && a.score > 2. && in_band(cfg, b) {
            scan.push(b)
        }
    }
    evaluate(job, &s, &scan, "q_scan", true, &mut vec![])?;
    evaluate(job, &s, &grid, "q_grid", true, &mut vec![])?;
    Ok(())
}
fn evaluate(
    job: &mut Slot<'_>,
    s: &Search,
    peaks: &[Peak],
    stage: &str,
    filter: bool,
    grid: &mut Vec<Peak>,
) -> Result<(), String> {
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
                    s.extract(p, &mut x, true);
                    x
                })
                .collect()
        });
        let features = xs.concat();
        let scores = if filter {
            job.net
                .screen
                .as_ref()
                .map(|model| infer(model, &job.net.options, &features, 1))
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
            let ys = infer(&job.net.model, &job.net.options, &x, 174)?;
            let answers: Vec<_> = job.net.dsp.install(|| {
                batch
                    .par_iter()
                    .zip(ys.par_chunks_exact(174))
                    .map(|((p, _), y)| {
                        let ee = fec::errors(y);
                        let hit = fec::decode(*p, y, ee, &view, stage)
                            .map(|(m, t, _, _)| (m, t))
                            .or_else(|| {
                                if ee < 48. {
                                    recover::decode(*p, y, ee, &view).or_else(|| {
                                        if ee < 28. {
                                            fec::deeper(y)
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
                if let Some((msg, t)) = hit {
                    supplement::emit(&mut job.hits, job.emit, *p, x, msg, t);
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
