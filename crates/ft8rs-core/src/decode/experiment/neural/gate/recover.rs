//! Check codeword integrity first, then measure support on unpinned bits.
use super::{
    channel::{bp, osd},
    fec::{agreement, errors},
    Peak, ReadOnly,
};
use crate::decode::{
    decode174_91::{decode174_91, DecodeResult},
    encode174_91::encode174_91,
    genft8::get_ft8_tones_from_codeword,
    packjt77::unpack77,
};
type Message = (String, [i32; 79]);
fn verify(hit: DecodeResult, raw: &[f32], max: usize) -> Option<Message> {
    check(&hit.cw, raw, max)
}
fn check(cw: &[u8], raw: &[f32], max: usize) -> Option<Message> {
    if cw
        .iter()
        .zip(raw)
        .filter(|(b, x)| (**b == 1) != (**x > 0.))
        .count()
        > max
        || cw[..77].iter().all(|&b| b == 0)
        || encode174_91(&cw[..77]) != cw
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
    Some((msg, get_ft8_tones_from_codeword(cw)))
}
fn direct(y: &[f32], ee: f32) -> Option<Message> {
    if ee >= 86.9 {
        return None;
    }
    let mut snaps = [[0.; 174]; 2];
    if let Some(h) = bp(y, Some(&mut snaps)).and_then(|w| check(&w, y, 40)) {
        return Some(h);
    }
    if ee < 40. {
        for z in [y, &snaps[0], &snaps[1]] {
            if let Some(h) = osd(z, 2).and_then(|(w, _)| check(&w, y, 40)) {
                return Some(h);
            }
        }
        // Independent fallback for the WSJT-X reliability ordering.
        let z = y.iter().map(|&v| v as f64).collect::<Vec<_>>();
        if let Some(h) = decode174_91(&z, &[0; 174], 2).and_then(|h| verify(h, y, 40)) {
            return Some(h);
        }
    }
    None
}
fn assisted(y: &[f32], bits: &[u8], lo: usize, hi: usize, kind: bool) -> Option<Message> {
    let mut soft = y.to_vec();
    let pin = 1.01 * y.iter().map(|v| v.abs()).fold(0., f32::max);
    for k in (lo..hi).chain(74..77) {
        soft[k] = if bits[k] == 1 { pin } else { -pin };
    }
    let accept = |w: [u8; 174]| {
        if w[lo..hi] != bits[lo..hi]
            || w[74..77] != bits[74..77]
            || agreement(&y[91..], &w[91..]) < 0.47
            || agreement(y, &w) < 0.47
        {
            return None;
        }
        check(&w, y, if kind { 52 } else { 43 })
    };
    bp(&soft, None)
        .and_then(accept)
        .or_else(|| osd(&soft, 2).and_then(|(w, _)| accept(w)))
        .or_else(|| {
            if kind {
                osd(&soft, 3).and_then(|(w, _)| accept(w))
            } else {
                None
            }
        })
}
fn burst(y: &[f32], ee: f32) -> Option<Message> {
    use rayon::prelude::*;
    let windows = |widths: &[usize]| {
        (0..58)
            .step_by(2)
            .flat_map(|a| {
                widths.iter().copied().filter_map(move |w| {
                    if a + w <= 58 {
                        Some(3 * a..3 * (a + w))
                    } else {
                        None
                    }
                })
            })
            .collect::<Vec<_>>()
    };
    let erased = |r: std::ops::Range<usize>| {
        let mut z = [0.; 174];
        z.copy_from_slice(y);
        z[r].fill(0.);
        z
    };
    let hit = windows(&[6, 10, 14, 18])
        .into_par_iter()
        .find_map_first(|r| bp(&erased(r), None).and_then(|w| check(&w, y, 40)));
    if hit.is_some() || ee >= 15. {
        return hit;
    }
    let (w, _) = windows(&[20, 22, 24])
        .into_par_iter()
        .filter_map(|r| osd(&erased(r), 0))
        .filter(|x| x.1 < 3.)
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    check(&w, y, 40)
}
pub(super) fn decode(p: Peak, y: &[f32], ee: f32, job: &ReadOnly<'_>) -> Option<Message> {
    if let Some((m, t)) = direct(y, ee) {
        return Some((m, t));
    }
    let history = job.memory;
    if job.config.lft8apon && ee < 44. {
        let mut bits = [0; 77];
        bits[26] = 1;
        bits[76] = 1;
        if let Some((m, t)) = assisted(y, &bits, 0, 29, false).filter(|(m, _)| m.starts_with("CQ "))
        {
            return Some((m, t));
        }
    }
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
                    return Some((m, t));
                }
            }
        }
    }
    if ee < 30. {
        if let Some((m, t)) = burst(y, ee) {
            return Some((m, t));
        }
    }
    if ee < 68. && job.config.lft8apon && !job.config.lapcqonly {
        for earlier in history.weak(job.time, p).take(4) {
            let joined = y
                .iter()
                .zip(&earlier.soft)
                .map(|(a, b)| a.clamp(-4., 4.) + b.clamp(-4., 4.))
                .collect::<Vec<_>>();
            if let Some((m, t)) = direct(&joined, errors(&joined)).or_else(|| {
                if errors(&joined) < 40. {
                    osd(&joined, 3).and_then(|(w, _)| check(&w, &joined, 40))
                } else {
                    None
                }
            }) {
                let bits = super::memory::code(&t);
                if agreement(y, &bits) > 0.41
                    && agreement(&earlier.soft, &bits) > 0.3
                    && agreement(&y[91..], &bits[91..]) > 0.34
                {
                    return Some((m, t));
                }
            }
        }
    }
    None
}
