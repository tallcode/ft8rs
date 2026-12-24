// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/recover.rs
//! Check codeword integrity first, then measure support on unpinned bits.
use super::{
    fec::{agreement, errors},
    Ports,
};
use crate::decode::{decode174_91::DecodeResult, genft8::get_ft8_tones_from_codeword};
use crate::native::fec::classic as decode174_91;
type Message = (String, [i32; 79]);
fn verify(hit: DecodeResult, raw: &[f32], max: usize) -> Option<Message> {
    check(&hit.cw, raw, max)
}
fn check(cw: &[u8], raw: &[f32], max: usize) -> Option<Message> {
    let msg = super::fec::accepted(cw, raw, max)?;
    Some((msg, get_ft8_tones_from_codeword(cw)))
}
fn direct(ports: &Ports, y: &[f32], ee: f32) -> Option<(String, [i32; 79], &'static str)> {
    if ee >= 86.9 {
        return None;
    }
    let mut snaps = [[0.; 174]; 2];
    if let Some(h) = ports
        .run_bp(y, Some(&mut snaps))
        .and_then(|w| check(&w, y, 40))
    {
        return Some((h.0, h.1, "BP"));
    }
    if ee < 40. {
        for z in [y, &snaps[0], &snaps[1]]
            .into_iter()
            .take(if ports.enabled("gate.bp") { 3 } else { 1 })
        {
            if let Some(h) = ports.run_osd(z, 2).and_then(|(w, _)| check(&w, y, 40)) {
                return Some((h.0, h.1, "OSD2"));
            }
        }
        // Independent fallback for the WSJT-X reliability ordering.
        let z = y.iter().map(|&v| v as f64).collect::<Vec<_>>();
        if let Some(h) = decode174_91(&z, &[0; 174], 2).and_then(|h| verify(h, y, 40)) {
            return Some((h.0, h.1, "hybrid"));
        }
    }
    None
}
fn assisted(
    ports: &Ports,
    y: &[f32],
    bits: &[u8],
    lo: usize,
    hi: usize,
    kind: bool,
) -> Option<(String, [i32; 79], &'static str)> {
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
    ports
        .run_bp(&soft, None)
        .and_then(accept)
        .map(|(m, t)| (m, t, "BP"))
        .or_else(|| {
            ports
                .run_osd(&soft, 2)
                .and_then(|(w, _)| accept(w))
                .map(|(m, t)| (m, t, "OSD2"))
        })
        .or_else(|| {
            if kind {
                ports
                    .run_osd(&soft, 3)
                    .and_then(|(w, _)| accept(w))
                    .map(|(m, t)| (m, t, "OSD3"))
            } else {
                None
            }
        })
}
fn burst(ports: &Ports, y: &[f32], ee: f32) -> Option<(String, [i32; 79], &'static str)> {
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
        .find_map_first(|r| {
            ports
                .run_bp(&erased(r), None)
                .and_then(|w| check(&w, y, 40))
        });
    if hit.is_some() || ee >= 15. {
        return hit.map(|(m, t)| (m, t, "BP"));
    }
    let (w, _) = windows(&[20, 22, 24])
        .into_par_iter()
        .filter_map(|r| ports.run_osd(&erased(r), 0))
        .filter(|x| x.1 < 3.)
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    check(&w, y, 40).map(|(m, t)| (m, t, "OSD0"))
}
pub(super) fn blind(trial: &super::correction::Trial<'_>) -> Option<super::correction::Decision> {
    let y = trial.soft;
    let ee = trial.ee;

    if let Some((m, t, route)) = direct(trial.ports, y, ee) {
        return Some((
            m,
            t,
            match route {
                "BP" => "recover_direct_BP",
                "OSD0" => "recover_direct_OSD0",
                "OSD2" => "recover_direct_OSD2",
                "OSD3" => "recover_direct_OSD3",
                "hybrid" => "recover_direct_hybrid",
                _ => "unknown",
            },
            false,
        ));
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
        bits[76] = 1;
        if let Some((m, t, route)) =
            assisted(trial.ports, y, &bits, 0, 29, false).filter(|(m, _, _)| m.starts_with("CQ "))
        {
            return Some((
                m,
                t,
                match route {
                    "BP" => "recover_cq_BP",
                    "OSD0" => "recover_cq_OSD0",
                    "OSD2" => "recover_cq_OSD2",
                    "OSD3" => "recover_cq_OSD3",
                    "hybrid" => "recover_cq_hybrid",
                    _ => "unknown",
                },
                false,
            ));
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
                if let Some((m, t, route)) = assisted(trial.ports, y, &old.bits, a, b, true) {
                    return Some((
                        m,
                        t,
                        match route {
                            "BP" => "recover_context_BP",
                            "OSD0" => "recover_context_OSD0",
                            "OSD2" => "recover_context_OSD2",
                            "OSD3" => "recover_context_OSD3",
                            "hybrid" => "recover_context_hybrid",
                            _ => "unknown",
                        },
                        false,
                    ));
                }
            }
        }
    }
    None
}
pub(super) fn erase(trial: &super::correction::Trial<'_>) -> Option<super::correction::Decision> {
    let ee = trial.ee;
    let y = trial.soft;

    if ee < 30. {
        if let Some((m, t, route)) = burst(trial.ports, y, ee) {
            return Some((
                m,
                t,
                match route {
                    "BP" => "recover_burst_BP",
                    "OSD0" => "recover_burst_OSD0",
                    "OSD2" => "recover_burst_OSD2",
                    "OSD3" => "recover_burst_OSD3",
                    "hybrid" => "recover_burst_hybrid",
                    _ => "unknown",
                },
                false,
            ));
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
            if let Some((m, t, route)) =
                direct(trial.ports, &joined, errors(&joined)).or_else(|| {
                    if errors(&joined) < 40. {
                        trial
                            .ports
                            .run_osd(&joined, 3)
                            .and_then(|(w, _)| check(&w, &joined, 40))
                            .map(|(m, t)| (m, t, "OSD3"))
                    } else {
                        None
                    }
                })
            {
                let bits = super::memory::code(&t);
                if agreement(y, &bits) > 0.41
                    && agreement(&earlier.soft, &bits) > 0.3
                    && agreement(&y[91..], &bits[91..]) > 0.34
                {
                    return Some((
                        m,
                        t,
                        match route {
                            "BP" => "recover_chase_BP",
                            "OSD0" => "recover_chase_OSD0",
                            "OSD2" => "recover_chase_OSD2",
                            "OSD3" => "recover_chase_OSD3",
                            "hybrid" => "recover_chase_hybrid",
                            _ => "unknown",
                        },
                        false,
                    ));
                }
            }
        }
    }
    None
}
