// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/fec.rs
//! Check codeword integrity first, then measure support on unpinned bits.
use super::{Peak, ReadOnly};
use crate::decode::{
    decode174_91::DecodeResult, encode174_91::encode174_91, genft8::get_ft8_tones_from_codeword,
    packjt77::unpack77,
};
use crate::native::fec::classic as decode174_91;
use crate::native::fec::classic_osd as osd_decode174_91;
type Message = (String, [i32; 79]);
pub(super) fn errors(llr: &[f32]) -> f32 {
    llr.iter().map(|x| 1. / (1. + x.abs().exp())).sum()
}
fn verify(hit: DecodeResult, raw: &[f32], max: usize) -> Option<Message> {
    let (text, cw) = checked_word(hit, raw, max)?;
    Some((text, get_ft8_tones_from_codeword(&cw)))
}
// B15 exposes the verified codeword directly instead of reconstructing
// the payload from its display text. Private Gate and other flows use the
// same validation, including unsupported message types and hard distance.
fn checked_word(hit: DecodeResult, raw: &[f32], max: usize) -> Option<(String, Vec<u8>)> {
    Some((accepted(&hit.cw, raw, max)?, hit.cw))
}
const CHECK: crate::foundation::Port<(Vec<u8>, Vec<f32>, usize), Option<String>> =
    crate::foundation::Port::new("accept.gate");
pub(super) fn accepted(cw: &[u8], raw: &[f32], max: usize) -> Option<String> {
    CHECK.run((cw.to_vec(), raw.to_vec(), max))
}
pub(super) fn register(r: &mut crate::foundation::Registry) {
    r.add(&CHECK, "gate.word.v1", |(cw, raw, max)| {
        validate(cw, raw, *max)
    });
}
fn validate(cw: &[u8], raw: &[f32], max: usize) -> Option<String> {
    if cw
        .iter()
        .zip(raw)
        .filter(|(b, x)| (**b == 1) != (**x > 0.))
        .count()
        > max
        || cw[..77].iter().all(|&b| b == 0)
        || encode174_91(&cw[..77]) != *cw
    {
        return None;
    }
    if cw[74..77] == [0, 0, 0] && cw[71..74] == [1, 1, 0] {
        return None;
    }
    let msg = unpack77(&cw[..77], None)?;
    if msg.trim().is_empty() || msg.contains('?') {
        return None;
    }
    Some(msg)
}
pub(super) fn agreement(llr: &[f32], cw: &[u8]) -> f32 {
    let mut den = 0.;
    let mut sum = 0.;
    for (&x, &b) in llr.iter().zip(cw) {
        let v = x.clamp(-2., 2.);
        den += v.abs();
        sum += if b == 1 { v } else { -v };
    }
    sum / den.max(1e-6)
}

pub(super) fn deeper(y: &[f32]) -> Option<Message> {
    verify(osd_decode174_91(y, &[0; 174], 4)?, y, 40)
}
fn direct(y: &[f32], ee: f32) -> Option<Message> {
    let (text, cw) = blind_word(y, ee)?;
    Some((text, get_ft8_tones_from_codeword(&cw)))
}
pub(super) fn blind_word(y: &[f32], ee: f32) -> Option<(String, Vec<u8>)> {
    if ee >= 69. {
        return None;
    }
    let llr = y.iter().map(|&v| f64::from(v)).collect::<Vec<_>>();
    let mask = [0; 174];
    if let Some(m) = decode174_91(&llr, &mask, if ee < 40. { 2 } else { -1 })
        .and_then(|h| checked_word(h, y, 40))
    {
        return Some(m);
    }
    if ee < 40. {
        if let Some(m) = osd_decode174_91(y, &mask, 2).and_then(|h| checked_word(h, y, 40)) {
            return Some(m);
        }
    }
    None
}
fn assisted(y: &[f32], bits: &[u8], lo: usize, hi: usize, kind: bool) -> Option<Message> {
    let mut soft = y.to_vec();
    let mut mask = [0i8; 174];
    for k in (lo..hi).chain(if kind { 74..77 } else { 77..77 }) {
        mask[k] = 1;
        soft[k] = if bits[k] == 1 { 20. } else { -20. };
    }
    let d = soft.iter().map(|&v| f64::from(v)).collect::<Vec<_>>();
    let h = decode174_91(&d, &mask, 2).or_else(|| osd_decode174_91(&soft, &mask, 2))?;
    if h.cw[lo..hi] != bits[lo..hi] || (kind && h.cw[74..77] != bits[74..77]) {
        return None;
    }
    if agreement(&y[91..], &h.cw[91..]) < 0.47 || agreement(y, &h.cw) < 0.47 {
        return None;
    }
    verify(h, y, if kind { 51 } else { 43 })
}
pub(super) fn blind(trial: &super::correction::Trial<'_>) -> Option<super::correction::Decision> {
    let y = trial.soft;
    let ee = trial.ee;
    let stage = trial.stage;

    if let Some((m, t)) = direct(y, ee) {
        return Some((m, t, stage, true));
    }
    None
}
pub(super) fn revisit(trial: &super::correction::Trial<'_>) -> Option<super::correction::Decision> {
    let y = trial.soft;
    let p = trial.p;
    let stage = trial.stage;
    let ee = trial.ee;
    let job = trial.context;

    if stage == "revisit" && ee < 72. {
        if let Some((m, t)) = repeat(y, p, job) {
            return Some((m, t, "repeat", false));
        }
    }
    None
}
pub(super) fn cq(trial: &super::correction::Trial<'_>) -> Option<super::correction::Decision> {
    let ee = trial.ee;
    let job = trial.context;
    let y = trial.soft;

    if job.config.lft8apon && ee < 44. {
        let mut bits = [0; 77];
        bits[26] = 1;
        if let Some((m, t)) = assisted(y, &bits, 0, 29, false).filter(|(m, _)| m.starts_with("CQ "))
        {
            return Some((m, t, "cq", false));
        }
    }
    None
}
pub(super) fn context(trial: &super::correction::Trial<'_>) -> Option<super::correction::Decision> {
    let ee = trial.ee;
    let job = trial.context;
    let y = trial.soft;
    let p = trial.p;
    let history = job.memory;
    if job.config.lft8apon && !job.config.lapcqonly && ee < 48. {
        for old in history
            .prior(job.time)
            .filter(|r| (r.p.f - p.f).abs() <= 10. && (r.p.dt - p.dt).abs() <= 0.5)
            .take(5)
        {
            let ranges = match old.bits[74..77] {
                [0, 0, 1] | [0, 1, 0] => [(0, 58), (29, 58)],
                [1, 0, 0] => [(0, 71), (12, 70)],
                _ => continue,
            };
            for (a, b) in ranges {
                if let Some((m, t)) = assisted(y, &old.bits, a, b, true) {
                    return Some((m, t, "context", false));
                }
            }
        }
    }
    None
}
pub(super) fn erase(trial: &super::correction::Trial<'_>) -> Option<super::correction::Decision> {
    let ee = trial.ee;
    let y = trial.soft;

    if ee < 28. {
        for from in (0..=144).step_by(18) {
            let mut clean = y.iter().map(|&v| f64::from(v)).collect::<Vec<_>>();
            clean[from..from + 24].fill(0.);
            if let Some((m, t)) = decode174_91(&clean, &[0; 174], -1).and_then(|h| verify(h, y, 38))
            {
                return Some((m, t, "erase", false));
            }
        }
    }
    None
}
pub(super) fn chase(trial: &super::correction::Trial<'_>) -> Option<super::correction::Decision> {
    let ee = trial.ee;
    let job = trial.context;
    let y = trial.soft;
    let p = trial.p;
    let history = job.memory;
    if ee < 68. && job.config.lft8apon && !job.config.lapcqonly {
        for earlier in history.weak(job.time, p).take(4) {
            let joined = y
                .iter()
                .zip(&earlier.soft)
                .map(|(a, b)| a.clamp(-4., 4.) + b.clamp(-4., 4.))
                .collect::<Vec<_>>();
            if let Some((m, t)) = direct(&joined, errors(&joined)) {
                let bits = super::memory::code(&t);
                if agreement(y, &bits) > 0.41
                    && agreement(&earlier.soft, &bits) > 0.3
                    && agreement(&y[91..], &bits[91..]) > 0.34
                {
                    return Some((m, t, "chase", false));
                }
            }
        }
    }
    None
}
// Compare full codewords, including the parity and CRC bits for each alternative.
// Never replay a historical payload without support from the current waveform.
fn repeat(y: &[f32], p: Peak, job: &ReadOnly<'_>) -> Option<Message> {
    let mut choices = Vec::new();
    for old in job
        .memory
        .prior(job.time)
        .filter(|r| (r.p.f - p.f).abs() < 3. && (r.p.dt - p.dt).abs() < 0.2)
    {
        if !matches!(old.bits[74..77], [0, 0, 1] | [0, 1, 0] | [1, 0, 0])
            || choices.contains(&old.bits)
        {
            continue;
        }
        choices.push(old.bits);
    }
    let &best = choices
        .iter()
        .max_by(|a, b| agreement(y, &a[..]).total_cmp(&agreement(y, &b[..])))?;
    let rho = agreement(y, &best);
    if rho < 0.45
        || agreement(&y[91..], &best[91..]) < 0.33
        || agreement(&y[..77], &best[..77]) < 0.2
    {
        return None;
    }
    let mut runner = choices
        .iter()
        .filter(|v| **v != best)
        .map(|b| agreement(y, b))
        .fold(0.0f32, f32::max);
    if best[74] == 0 {
        let mut bits = best[..77].to_vec();
        for report in [1, 2, 3, 4].into_iter().chain(5..=65) {
            for reply in [0, 1] {
                bits[58] = reply;
                for i in 0..15 {
                    bits[59 + i] = (((32400 + report) >> (14 - i)) & 1) as u8;
                }
                if bits[..] == best[..77] {
                    continue;
                }
                let cw = super::super::hypotheses::predict(&bits);
                runner = runner.max(agreement(y, &cw));
            }
        }
    } else {
        runner = runner.max(0.35)
    }
    if rho - runner < 0.16 {
        return None;
    }
    let msg = unpack77(&best[..77], None)?;
    Some((msg, get_ft8_tones_from_codeword(&best)))
}

// A failed NN observation can still have strong energy in the 8 tone bins.
// Coherently combine up to three symbols and marginalize by Gray-coded bit.
pub(super) fn coherent(x: &[f32], ee: f32) -> Option<Message> {
    use rustfft::num_complex::Complex32 as C;
    let mut symbols = [[C::default(); 8]; 58];
    let mut total = 0.;
    let mut strongest = 0.;
    for (k, bins) in symbols.iter_mut().enumerate() {
        let start = 48 * (if k < 29 { k + 7 } else { k + 14 });
        let mut peak = 0f32;
        for (index, tone) in [0, 1, 3, 2, 5, 6, 4, 7].into_iter().enumerate() {
            let p = start + 4 + 2 * tone;
            bins[index] = C::new(x[p], x[p + 24]);
            let power = bins[index].norm_sqr();
            total += power;
            peak = peak.max(power);
        }
        strongest += peak;
    }
    let ratio = 8. * strongest / total.max(1e-12);
    if ratio < 4.5 {
        return None;
    }
    for width in 1..=if ratio > 5.2 && ee < 50. { 3 } else { 1 } {
        let mut soft = [0f64; 174];
        for (i, group) in symbols.chunks(width).enumerate() {
            let mut best = [[0f32; 8]; 3];
            for code in 0..(1usize << (group.len() * 3)) {
                let mut sum = C::default();
                for (j, bins) in group.iter().enumerate() {
                    sum += bins[(code >> (3 * j)) & 7]
                }
                let pow = sum.norm_sqr();
                for (j, row) in best.iter_mut().enumerate().take(group.len()) {
                    let v = &mut row[(code >> (3 * j)) & 7];
                    *v = v.max(pow);
                }
            }
            for (j, row) in best.iter().enumerate().take(group.len()) {
                for bit in 0..3 {
                    let mut pair = [0f32; 2];
                    for (t, &p) in row.iter().enumerate() {
                        let v = &mut pair[(t >> (2 - bit)) & 1];
                        *v = v.max(p);
                    }
                    soft[3 * (i * width + j) + bit] = (pair[1].sqrt() - pair[0].sqrt()) as f64;
                }
            }
        }
        let mean = soft.iter().sum::<f64>() / 174.;
        let std = (soft.iter().map(|s| (s - mean).powi(2)).sum::<f64>() / 174.).sqrt();
        for v in &mut soft {
            *v *= 2.83 / std.max(1e-10)
        }
        if let Some(h) = decode174_91(&soft, &[0; 174], -1) {
            if let Some(result) = verify(h, &soft.map(|x| x as f32), 40) {
                return Some(result);
            }
        }
    }
    None
}
