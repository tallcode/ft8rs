//! B15. One coordinate/LLR convention for all five blind receive providers.
//! The scheduling/acceptance policies own AP, residual generation and output.
//! Upstream kernels are called at their existing numerical boundaries.
mod plan;
mod routes;
mod schedule;
use crate::{
    decode::{
        encode174_91::encode174_91,
        experiment::neural::{gate::bridge as gate, kit, reference::bridge as reference},
        genft8::get_ft8_tones_from_codeword,
        packjt77::unpack77,
    },
    graph::radio,
    StreamDecodedMessage,
};
pub(crate) use plan::*;
pub(crate) use routes::{Exchange, Routes};
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use schedule::{replay_route_fec, replay_route_iq, resume};
use std::time::Instant;

pub(crate) mod public;
pub(crate) use public::{
    AudioView as Input, MixSpec, RefinedPeak as Point, SoftFrame, VerifiedHit,
};
impl Point {
    pub fn new(f: f64, dt: f64, score: f64) -> Self {
        Self {
            origin: 0.,
            f,
            dt,
            score,
        }
    }
    fn valid(self, input: Input<'_>) -> bool {
        self.origin.is_finite()
            && self.score.is_finite()
            && (input.lo..=input.hi).contains(&self.f)
            && (-3.0..=3.5).contains(&self.dt)
    }
}
type Llr = [f32; 174];
type Word = [u8; 174];

pub(crate) fn scan(k: Kernel, input: Input<'_>) -> Vec<Point> {
    if input.pcm.len() != 180000 || Instant::now() >= input.deadline {
        return vec![];
    }
    match k {
        Kernel::Gate => gate::scan(input),
        Kernel::Reference => reference::scan(input),
        other => radio::scan(other, input),
    }
}

/// Preserve the exact native order on the identity route. For mixed sources
/// interleave *ranks* (not scores), retaining the measured center of each peak.
pub(crate) fn gather(
    p: &Program,
    input: Input<'_>,
    own: impl FnOnce() -> Vec<Point>,
) -> Vec<Point> {
    merge(p, input, own, |k| scan(k, input))
}
pub(crate) fn merge(
    p: &Program,
    input: Input<'_>,
    own: impl FnOnce() -> Vec<Point>,
    mut other: impl FnMut(Kernel) -> Vec<Point>,
) -> Vec<Point> {
    if p.native_only(p.owner) {
        return own();
    }
    let mut local = Some(own);
    let sources = p
        .spec
        .search
        .items()
        .iter()
        .map(|&k| {
            if p.owner == k {
                local.take().expect("unique source")()
            } else {
                other(k)
            }
        })
        .collect::<Vec<_>>();
    let ranks = sources.iter().map(Vec::len).max().unwrap_or(0);
    (0..ranks)
        .flat_map(|i| sources.iter().filter_map(move |s| s.get(i).copied()))
        .filter(|p| p.valid(input))
        .take(p.spec.limit.unwrap_or(usize::MAX))
        .collect()
}

pub(crate) fn align(k: Kernel, input: Input<'_>, seeds: &[Point]) -> Vec<Option<Point>> {
    if seeds.is_empty() {
        return vec![];
    }
    if Instant::now() >= input.deadline {
        return vec![None; seeds.len()];
    }
    let mut result = match k {
        Kernel::Gate => gate::align(input, seeds),
        Kernel::Reference => reference::align(input, seeds),
        other => radio::align(other, input, seeds),
    };
    assert_eq!(result.len(), seeds.len(), "alignment changed lane count");
    for p in &mut result {
        if p.is_some_and(|x| !x.valid(input)) {
            *p = None;
        }
    }
    result
}

pub(crate) fn map(
    infer: kit::Infer,
    down: Option<Kernel>,
    k: Kernel,
    input: Input<'_>,
    peaks: &[Point],
    model: &rten::Model,
    options: &rten::RunOptions,
) -> Result<Vec<Option<Llr>>, String> {
    if peaks.is_empty() {
        return Ok(vec![]);
    }
    if Instant::now() >= input.deadline {
        return Ok(vec![None; peaks.len()]);
    }
    if !k.neural() {
        let rows = match down {
            Some(front) if front != k => radio::soft_with(front, k, input, peaks),
            _ => radio::soft(k, input, peaks),
        };
        if rows.len() != peaks.len() || !rows.iter().flatten().flatten().all(|x| x.is_finite()) {
            return Err("invalid traditional soft output".into());
        }
        return Ok(rows);
    }
    let features = match down {
        Some(front) if front != k => radio::features(front, k, input, peaks),
        _ if k == Kernel::Gate => gate::features(input, peaks),
        _ => reference::features(input, peaks),
    };
    infer_rows(infer, input, peaks.len(), &features, model, options)
}

// Shared by the B15 native bridge and B23 immutable IQ route scheduler.
fn infer_rows(
    infer: kit::Infer,
    input: Input<'_>,
    expected: usize,
    features: &[Vec<f32>],
    model: &rten::Model,
    options: &rten::RunOptions,
) -> Result<Vec<Option<Llr>>, String> {
    if features.len() != expected {
        return Err("wrong feature count".into());
    }
    let mut rows = vec![None; expected];
    for (chunk, part) in features.chunks(16).enumerate() {
        if Instant::now() >= input.deadline {
            break;
        }
        let mut ids = vec![];
        let mut x = Vec::with_capacity(part.len() * 79 * 48);
        for (i, v) in part.iter().enumerate() {
            if v.is_empty() {
                continue;
            }
            if v.len() != 79 * 48 || !v.iter().all(|a| a.is_finite()) {
                return Err(format!("invalid v5 feature row {}", chunk * 16 + i));
            }
            {
                ids.push(chunk * 16 + i);
                x.extend_from_slice(v);
            }
        }
        if ids.is_empty() {
            continue;
        }
        let y = infer(model, options, &x, 174)?;
        if y.len() != ids.len() * 174 || !y.iter().all(|y| y.is_finite()) {
            return Err("v5 adapter changed output shape or returned nonfinite LLR".into());
        }
        for (row, &id) in y.as_chunks::<174>().0.iter().zip(&ids) {
            rows[id] = Some(*row);
        }
    }
    Ok(rows)
}

/// Return the component that actually won. Never tag a foreign word as
/// the owner's native BP/OSD or use native priors on a foreign decoder.
pub(crate) fn decision(k: Fec, soft: &Llr) -> Option<(Word, &'static str)> {
    decision_with(k, soft, None)
}
fn decision_with(
    k: Fec,
    soft: &Llr,
    omit: Option<crate::learning::ldpc::Omit>,
) -> Option<(Word, &'static str)> {
    let v = solve_raw(k, soft, omit)?;
    message(&v.0)?;
    Some(v)
}
fn solve_raw(
    k: Fec,
    soft: &Llr,
    _omit: Option<crate::learning::ldpc::Omit>,
) -> Option<(Word, &'static str)> {
    if soft.iter().any(|v| !v.is_finite()) || soft.iter().all(|v| *v == 0.) {
        return None;
    }
    let (word, method) = match k {
        Fec::Gate => (gate::decode(soft)?, "gate_blind"),
        Fec::Reference => (reference::decode(soft)?, "reference_blind"),
        Fec::Bp => (crate::native::fec::nn_bp(soft, None)?, "BP"),
        Fec::Osd => (crate::native::fec::nn_osd(soft, 2)?.0, "OSD"),
        Fec::Plus => (radio::fec(Kernel::Plus, soft)?, "plus_blind"),
        Fec::Jtdx => (radio::fec(Kernel::Jtdx, soft)?, "jtdx_blind"),
        _ => return None,
    };
    Some((word, method))
}

/// Same re-encoding and unsupported message guard as gate::fec::verify.
/// This has no hash memory and cannot confirm a word independently.
const MESSAGE: crate::foundation::Port<Word, Option<(String, [i32; 79])>> =
    crate::foundation::Port::new("accept.flow");
pub(crate) fn register(r: &mut crate::foundation::Registry) {
    r.add(&MESSAGE, "flow.protocol.v1", protocol);
}
pub(crate) fn message(w: &Word) -> Option<(String, [i32; 79])> {
    MESSAGE.run(*w)
}
fn protocol(w: &Word) -> Option<(String, [i32; 79])> {
    if w.iter().any(|&v| v > 1)
        || !w[..77].contains(&1)
        || (w[74..77] == [0; 3] && w[71..74] == [1, 1, 0])
        || encode174_91(&w[..77]) != w[..]
    {
        return None;
    }
    let text = unpack77(&w[..77], None)?;
    if text.trim().is_empty() || text.contains('?') {
        return None;
    }
    Some((text, get_ft8_tones_from_codeword(w)))
}
pub(crate) fn cancel(
    k: Kernel,
    pcm: &mut [f32],
    row: &StreamDecodedMessage,
    dsp: &rayon::ThreadPool,
) {
    match k {
        Kernel::Reference => reference::cancel(pcm, row, dsp),
        Kernel::Gate => gate::cancel(pcm, row),
        other => radio::cancel(other, pcm, row),
    }
}

#[cfg(test)]
mod tests;
