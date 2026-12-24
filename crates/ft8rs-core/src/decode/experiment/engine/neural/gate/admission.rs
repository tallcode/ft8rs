// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/mod.rs
//! Ordered result sink. Worker kernels return candidates without access
//! to mutable slot history, winners or the delivery callback.
use super::*;
pub(super) struct Candidate<'a> {
    pub original: usize,
    pub p: Peak,
    pub x: &'a [f32],
    pub y: &'a [f32],
    pub ee: f32,
    pub hit: Option<correction::Decision>,
    pub public_cq: bool,
    pub stage: &'static str,
}
pub(super) fn commit(job: &mut Slot<'_>, winners: &mut peak::Winners, candidate: Candidate<'_>) {
    let Candidate {
        original,
        p,
        x,
        y,
        ee,
        hit,
        public_cq,
        stage,
    } = candidate;
    if let Some((msg, itone, method, direct)) = hit {
        if matches!(method, "chase" | "context" | "repeat")
            && job
                .hits
                .iter()
                .any(|h| memory::same_sender(&itone, &h.row.itone))
        {
            return;
        }
        let row = StreamDecodedMessage {
            freq: p.f.into(),
            dt: p.dt.into(),
            sync: p.score.into(),
            snr: estimate_snr(x, &itone),
            msg,
            itone,
        };
        if let Some(old) = job.hits.iter_mut().find(|o| {
            o.row.itone == itone
                && (o.row.freq - row.freq).abs() <= 5.
                && (o.row.dt - row.dt).abs() <= 0.3
        }) {
            if direct && !old.direct {
                old.row = row;
                old.direct = true;
            }
            return;
        }
        if stage != "single"
            && job
                .hits
                .iter()
                .any(|h| h.row.itone == itone && (h.row.freq - row.freq).abs() < 50.)
        {
            return;
        }
        if stage == "cochannel" && !winners.accept(original) {
            return;
        }
        if method == "cq" {
            job.trials.push(row.clone());
        }
        let origin = if public_cq {
            "single_cq"
        } else if stage == "single" && method == "single" {
            "single"
        } else if method == stage {
            "direct"
        } else {
            method
        };
        let site = crate::lineage::Site::gate(stage, origin, job.lineage_pass, job.sic_calls)
            .direct(direct, original);
        (job.emit)(row.clone(), site);
        job.hits.push(Observation { row, direct });
    } else if stage != "single" && ee < 68. {
        job.weak.push(Weak {
            sic_calls: job.sic_calls,
            p,
            ee,
            soft: y.to_vec(),
        });
    }
}
// The feature normalization sets median bin power to one. Estimate mean
// noise power for exponential FFT-bin power and refer a tone to 2500 Hz.
pub(super) fn estimate_snr(features: &[f32], tones: &[i32; 79]) -> f64 {
    let power = features
        .as_chunks::<48>()
        .0
        .iter()
        .zip(tones)
        .map(|(s, t)| {
            let k = 4 + 2 * (*t as usize);
            f64::from(s[k]).powi(2) + f64::from(s[k + 24]).powi(2)
        })
        .sum::<f64>()
        / 79.;
    10. * ((power * std::f64::consts::LN_2 - 1.).max(0.01) * 6.25 / 2500.).log10()
}
