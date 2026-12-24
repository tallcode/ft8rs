// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/repeat.rs
//! Isolated historical hypothesis competition. No receiver state is changed here.
use super::super::hypotheses::{get, same, standard};
use super::*;
use crate::decode::{
    encode174_91::encode174_91, genft8::get_ft8_tones_from_codeword, packjt77::unpack77,
};
type Payload = [u8; 77];
struct Station {
    messages: Vec<Payload>,
    centers: Vec<Peak>,
}
struct Trial {
    p: Peak,
    who: usize,
}
struct Win {
    best: f32,
    margin: f32,
    idx: usize,
    p: Peak,
    snr: f64,
    parity: f32,
    body: f32,
}
pub(super) fn compete(
    job: &mut Slot<'_>,
    bank: Bank<'_>,
    aligned: Option<&aligned::Search>,
) -> Result<(), String> {
    let recipe = &job.net.recipe;
    let s = bank.search;
    if !job.config.lft8apon || job.config.lapcqonly {
        return Ok(());
    }
    let mut groups: Vec<Station> = vec![];
    let current: Vec<_> = job
        .hits
        .iter()
        .map(|h| memory::code(&h.row.itone))
        .collect();
    for prior in job.net.memory.trials(job.time) {
        let b = &prior.bits;
        if !standard(b) && get(&b[74..77]) != 4 {
            continue;
        }
        if current.iter().any(|cw| same(cw, b) || cw == b) {
            continue;
        }
        let group = match groups.iter().position(|v| same(&v.messages[0], b)) {
            Some(i) => &mut groups[i],
            None => {
                groups.push(Station {
                    messages: vec![],
                    centers: vec![],
                });
                groups.last_mut().unwrap()
            }
        };
        let payload: Payload = b[..77].try_into().unwrap();
        if !group.messages.contains(&payload) && group.messages.len() < 64 {
            group.messages.push(payload)
        }
        if group.centers.len() < 2
            && !group
                .centers
                .iter()
                .any(|p| (p.f - prior.p.f).abs() < 1. && (p.dt - prior.p.dt).abs() < 0.05)
        {
            group.centers.push(prior.p)
        }
    }
    if groups.is_empty() {
        return Ok(());
    }
    let mut trials = Vec::new();
    for (who, g) in groups.iter().enumerate() {
        if Instant::now() >= job.deadline {
            return Ok(());
        }
        for &center in &g.centers {
            let peaks = if recipe.ports.flow.align != crate::flow::Kernel::Gate {
                vec![Peak {
                    score: 1.,
                    ..center
                }]
            } else if let Some(alt) = aligned {
                (recipe.front.realign)(
                    alt,
                    Peak {
                        score: 1.,
                        ..center
                    },
                )
                .into_iter()
                .filter(|p| p.score > 0.)
                .collect::<Vec<_>>()
            } else {
                let [a, b] = (recipe.front.align)(s, center);
                vec![center, a, b]
            };
            for p in peaks {
                if (job.config.nfa..=job.config.nfb).contains(&(p.f as f64)) {
                    trials.push(Trial { p, who })
                }
            }
        }
    }
    if recipe.ports.flow.align != crate::flow::Kernel::Gate {
        // Keep the trial index (including missing centers) attached to the
        // station, otherwise a dropped point would borrow the next prior.
        let points: Vec<_> = trials.iter().map(|t| bridge::point(t.p)).collect();
        let positions = job
            .net
            .dsp
            .install(|| crate::flow::align(recipe.ports.flow.align, bank.input, &points));
        if positions.len() != trials.len() {
            return Err("REPEAT alignment count mismatch".into());
        }
        trials = trials
            .into_iter()
            .zip(positions)
            .filter_map(|(t, p)| {
                Some(Trial {
                    who: t.who,
                    p: bridge::peak(p?),
                })
            })
            .collect();
    }
    let sets = job.net.dsp.install(|| {
        groups
            .par_iter()
            .map(|g| (recipe.ports.choices)(&g.messages))
            .collect::<Vec<_>>()
    });
    let mut winners: Vec<Option<Win>> = (0..groups.len()).map(|_| None).collect();
    for chunk in trials.chunks(16) {
        if Instant::now() >= job.deadline {
            return Ok(());
        }
        let mut xs = vec![];
        for t in chunk {
            if let Some(alt) = aligned {
                (recipe.front.alternate)(alt, t.p, &mut xs, true)
            } else {
                (recipe.front.extract)(s, t.p, &mut xs, true)
            }
        }
        let ys = bank.soft(job.net, chunk.iter().map(|t| t.p), &xs)?;
        for ((t, y), x) in chunk
            .iter()
            .zip(ys.iter())
            .zip(xs.as_chunks::<FEATURES>().0)
        {
            let Some(y) = y else { continue };
            let cw = &sets[t.who];
            let mut best = -2.;
            let mut next = -2.;
            let mut idx = 0;
            for (i, c) in cw.iter().enumerate() {
                let rho = fec::agreement(y, c);
                if rho > best {
                    next = best;
                    idx = i;
                    best = rho
                } else if rho > next {
                    next = rho
                }
            }
            if cw.len() == 1 || !standard(&cw[0]) {
                next = next.max(0.35)
            }
            if winners[t.who].as_ref().is_none_or(|v| best > v.best) {
                winners[t.who] = Some(Win {
                    best,
                    margin: best - next,
                    idx,
                    p: t.p,
                    snr: estimate_snr(x, &get_ft8_tones_from_codeword(&cw[idx])),
                    parity: fec::agreement(&y[91..], &cw[idx][91..]),
                    body: fec::agreement(&y[..77], &cw[idx][..77]),
                });
            }
        }
    }
    for (i, item) in winners.into_iter().enumerate() {
        let Some(w) = item else { continue };
        let known = w.idx < groups[i].messages.len();
        let (rho, gap) = if known { (0.40, 0.15) } else { (0.55, 0.20) };
        if w.best < rho || w.margin < gap {
            continue;
        }
        let bits = &sets[i][w.idx];
        if encode174_91(&bits[..77]) != bits[..] {
            continue;
        }
        let Some(msg) = unpack77(&bits[..77], None) else {
            continue;
        };
        if msg.is_empty() || msg.contains('?') {
            continue;
        }
        let itone = get_ft8_tones_from_codeword(bits);
        let row = StreamDecodedMessage {
            msg,
            itone,
            freq: w.p.f.into(),
            dt: w.p.dt.into(),
            snr: w.snr,
            sync: w.best.into(),
        };
        if aligned.is_some()
            && (w.parity < 0.33
                || w.body < 0.2
                || job.hits.iter().any(|h| {
                    h.row.itone == itone
                        || memory::same_sender(&itone, &h.row.itone)
                        || ghost(&row, &h.row)
                }))
        {
            continue;
        }
        let stage = if aligned.is_some() {
            "targeted_repeat"
        } else {
            "repeat"
        };
        let method = if known {
            "repeat_known"
        } else {
            "repeat_predicted"
        };
        (job.emit)(
            row.clone(),
            crate::lineage::Site::gate(stage, method, None, job.sic_calls),
        );
        job.hits.push(Observation { row, direct: false });
    }
    Ok(())
}
