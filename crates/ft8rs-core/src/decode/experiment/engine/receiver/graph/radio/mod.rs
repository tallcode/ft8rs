//! B15 traditional DSP adapters for the shared FT8 flow. These functions
//! operate on one immutable 12 kHz slot version at a time. A batch never
//! carries state, callbooks, AP, cancellation or metric caches across calls.
//!
//! Search and demapping come from B14 graph/{peaks,demod,front,native}.
//! WSJT-X d89fe30c / ft8rs 7271a73 Plus: see receiver/plus/{scan,align,demap}.
//! JTDX 2a0e2bea: see graph/{jtdx,native,native_bridge}. FEC and waveform
//! checks are B14 graph/fec.rs, with unchanged ft8rs protocol functions.
use super::{
    super::{plus, AudioView, Band, Candidate},
    demod::{Fix, Soft},
    fec::{Check, Decoder},
    jtdx,
    peaks::Pool,
    Frame, StreamDecodedMessage,
};
use crate::{
    decode::{chkcrc14a::check_crc14, encode174_91::encode174_91, lib_jtdx::ft8b::Ft8bWorkspace},
    flow::{Input, Kernel, Point},
};
use std::time::Instant;

mod iq;
// B23. The route executor borrows read-only envelopes, never provider state.
#[path = "../../../flow/iq.rs"]
pub(crate) mod route_iq;
pub(crate) use iq::features;
mod subtraction;
pub(crate) use subtraction::cancel;
mod metrics;
pub(crate) use metrics::{soft, soft_with};

/// These traditional providers use a common 28-band, full-slot workspace.
/// Restrict deliverable frequencies to the actual requested sub-band.
fn ready(input: Input<'_>) -> bool {
    Instant::now() < input.deadline
        && input.lo.is_finite()
        && input.hi.is_finite()
        && input.lo <= input.hi
        && input.pcm.len() == 180_000
        && input.pcm.iter().all(|x| x.is_finite())
}

fn valid(input: Input<'_>, p: Point) -> bool {
    (200.0..=3000.).contains(&p.f)
        && (input.lo..=input.hi).contains(&p.f)
        && p.dt.abs() < 3.5
        && p.score.is_finite()
        && p.origin.is_finite()
}

fn batch<T>(
    input: Input<'_>,
    points: &[Point],
    mut work: impl FnMut(Point) -> Option<T>,
) -> Vec<Option<T>> {
    points
        .iter()
        .map(|&p| {
            if Instant::now() < input.deadline && valid(input, p) {
                work(p)
            } else {
                None
            }
        })
        .collect()
}

pub(crate) fn scan(k: Kernel, input: Input<'_>) -> Vec<Point> {
    let provider = match k {
        Kernel::Own => "b",
        Kernel::Plus => "plus",
        Kernel::Jtdx => "jtdx",
        _ => return vec![],
    };
    if !ready(input) {
        return vec![];
    }
    // No cross-source sort. Preserve even the original provider's tie order.
    let frame = Frame::new(input.pcm);
    Pool::configured(&frame, 0, None, &[provider])
        .expect("registered radio synchronizer")
        .all
        .into_iter()
        .map(|p| Point::new(p.f, p.dt, p.score))
        .filter(|&p| valid(input, p))
        .collect()
}

// Same band and sample convention as graph/peaks.rs and graph/demod.rs.
// DT is the physical offset from 0.5 s, not the Plus message display time.
fn fix(p: Point) -> Fix {
    Fix {
        f: p.f,
        dt: p.dt,
        start: ((p.dt + 0.5) * 200.).round() as isize,
        band: (((p.f - 250.) / 100.).round() as usize).min(27),
    }
}

// Build bands directly, without rerunning search on downstream requests.
fn bands(pcm: &[f32]) -> Vec<Band> {
    let view = AudioView::original(pcm);
    (0..28)
        .map(|i| Band::from_fft(&view.spectrum, 250. + 100. * i as f64, view.observed))
        .collect()
}

/// One refined primary position per input. Preserve each provider's original
/// score scale. Plus and JTDX refine position only. Their output carries the
/// measurement from the supplied seed rather than an invented native score.
pub(crate) fn align(k: Kernel, input: Input<'_>, seeds: &[Point]) -> Vec<Option<Point>> {
    if seeds.is_empty() || !ready(input) {
        return vec![None; seeds.len()];
    }
    let position = |f, dt, score| {
        let p = Point::new(f, dt, score);
        valid(input, p).then_some(p)
    };
    match k {
        Kernel::Own => {
            let local = bands(input.pcm);
            batch(input, seeds, |p| {
                let c = Candidate {
                    f: p.f,
                    dt: p.dt,
                    score: p.score,
                    band: fix(p).band,
                };
                let q = super::super::refined(&local[c.band], &c);
                q.first().and_then(|q| position(q.f, q.dt, q.score))
            })
        }
        Kernel::Plus => {
            let mut view = plus::View::new(input.pcm, false);
            batch(input, seeds, |p| {
                let q = view.align(p.f, p.dt);
                position(q.f, q.time(), p.score)
            })
        }
        Kernel::Jtdx => {
            let mut j = jtdx::Downconverter::new(input.pcm);
            batch(input, seeds, |p| {
                let (f, dt) =
                    Ft8bWorkspace::lab_refine(j.band(p.f, false), p.f as f32, p.dt as f32);
                position(f, dt, p.score)
            })
        }
        _ => vec![None; seeds.len()],
    }
}

/// Blind FEC in the common LLR convention. No hidden score normalization,
/// AP, text parsing or presentation decision. Reject invalid and zero words.
pub(crate) fn fec(k: Kernel, soft: &[f32; 174]) -> Option<[u8; 174]> {
    let decoder = match k {
        Kernel::Plus => Decoder::Plus,
        Kernel::Jtdx => Decoder::Jtdx,
        _ => return None,
    };
    let input = Soft::new(soft.map(f64::from))?;
    let word: [u8; 174] = decoder.direct(&input)?.try_into().ok()?;
    (word.iter().all(|&x| x <= 1)
        && word[..77].contains(&1)
        && check_crc14(&word[..91])
        && encode174_91(&word[..77]) == word.as_slice())
    .then_some(word)
}

/// Reuse the mandatory graph gates. 'input' here must be the original slot
/// even if the caller got the proposed word from a private residual.
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn checked(
    input: Input<'_>,
    words: &[(Point, [u8; 174])],
) -> Vec<Option<StreamDecodedMessage>> {
    verify(input, words)
        .into_iter()
        .map(|r| r.and_then(|v| v.message))
        .collect()
}
pub(crate) fn verify(
    input: Input<'_>,
    words: &[(Point, [u8; 174])],
) -> Vec<Option<crate::flow::VerifiedHit>> {
    if words.is_empty() || !ready(input) {
        return vec![None; words.len()];
    }
    let raw = AudioView::original(input.pcm);
    let mut check = Check::configured(&raw, input.deadline, true, Default::default());
    check.use_registered();
    words
        .iter()
        .map(|(p, word)| {
            if Instant::now() >= input.deadline || !valid(input, *p) {
                return None;
            }
            let row = check.verify_word(word, fix(*p));
            let outside = row
                .message
                .as_ref()
                .is_some_and(|m| !(input.lo..=input.hi).contains(&m.freq));
            Some(crate::flow::VerifiedHit {
                message: row.message.filter(|_| !outside),
                reason: if outside {
                    "out_of_band".into()
                } else {
                    format!("{:?}", row.status)
                },
                support: row.support,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
