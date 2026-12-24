//! B15 adapters for the ft8-nn-aligned kernels in this module. They expose
//! only blind, stateless operations. Input and residual ownership stays with
//! the caller. No Receiver, AP history, hash book or display channel is needed.
use super::*;
use crate::flow::{Input, Point};

fn ready(input: Input<'_>) -> bool {
    input.pcm.len() == 180_000
        && input.pcm.iter().all(|x| x.is_finite())
        && input.lo >= 0.
        && input.lo < input.hi
        && input.hi <= 5_950.
        && Instant::now() < input.deadline
}
fn valid(p: Point) -> bool {
    (0.0..=6000.).contains(&p.f)
        && (0.0..=6000.).contains(&p.origin)
        && (-15.0..=15.0).contains(&p.dt)
        && p.score.is_finite()
}
pub(crate) fn scan(input: Input<'_>) -> Vec<Point> {
    if !ready(input) {
        return vec![];
    }
    let (audio, _) = frame::normalize(input.pcm);
    signal::scan(&audio, input.lo, input.hi, 0., input.deadline)
}

fn spectrum(input: Input<'_>) -> Search {
    let (audio, _) = frame::normalize(input.pcm);
    Search::new(&audio, input.lo, input.hi)
}

/// A common alignment request has exactly one primary output per seed.
/// Reference's native secondary-peak competition remains a separate stage.
pub(crate) fn align(input: Input<'_>, seeds: &[Point]) -> Vec<Option<Point>> {
    if seeds.is_empty() || !ready(input) {
        return vec![None; seeds.len()];
    }
    let s = spectrum(input);
    seeds
        .par_iter()
        .map(|&p| {
            if !valid(p) || Instant::now() >= input.deadline {
                return None;
            }
            let [a, _] = s.align(p);
            (a.score > 0. && a.f.is_finite() && a.dt.is_finite()).then_some(a)
        })
        .collect()
}

pub(crate) fn features(input: Input<'_>, peaks: &[Point]) -> Vec<Vec<f32>> {
    if peaks.is_empty() || !ready(input) {
        return vec![Vec::new(); peaks.len()];
    }
    let s = spectrum(input);
    peaks
        .par_iter()
        .map(|&p| if valid(p) { s.extract(p).input } else { vec![] })
        .collect()
}

/// The receiver's normal blind BP → OSD-2 → saved BP posteriors order.
/// No CQ, context, prior hit, CHASE or cross-slot data is available here.
pub(crate) fn decode(llr: &[f32; 174]) -> Option<[u8; 174]> {
    use std::sync::OnceLock;
    if !llr.iter().all(|v| v.is_finite()) {
        return None;
    }
    static BLIND: OnceLock<fec::Decoder> = OnceLock::new();
    BLIND
        .get_or_init(|| fec::Decoder::bind(&Ports::default().for_reference()))
        .direct(llr, fec::errors(llr), true, false)
        .map(|(word, _)| word)
}

/// Decode-domain F64 normalization is local to Reference. A foreign residual
/// is converted only at this boundary and restored to its original PCM scale.
pub(crate) fn cancel(pcm: &mut [f32], row: &StreamDecodedMessage, dsp: &rayon::ThreadPool) {
    if pcm.is_empty() {
        return;
    }
    let (mut audio, scale) = frame::normalize(pcm);
    sic::remove(&mut audio, row, dsp);
    for (dst, v) in pcm.iter_mut().zip(audio) {
        *dst = (v * scale) as f32;
    }
}

use rustfft::num_complex::Complex64;

/// Return raw analytic baseband samples in original input units. The mixed
/// carrier is round_ties_even(16 * f) / 16, with no time/phase correction.
pub(crate) fn iq(input: Input<'_>, peaks: &[Point]) -> Vec<Vec<Complex64>> {
    mixed(input, peaks, false)
}

// B23. Same as signal::Search::extract (B15, ft8-nn Reference). Preserve
// the original taper center and f64 scale until the symbol FFT. Foreign
// mappers continue to receive physical frequency and unit gain.
pub(crate) fn native_iq(input: Input<'_>, peaks: &[Point]) -> Vec<Vec<Complex64>> {
    mixed(input, peaks, true)
}

fn mixed(input: Input<'_>, peaks: &[Point], native: bool) -> Vec<Vec<Complex64>> {
    if peaks.is_empty() || !ready(input) {
        return vec![Vec::new(); peaks.len()];
    }
    let (audio, scale) = frame::normalize(input.pcm);
    let search = Search::new(&audio, input.lo, input.hi);
    let gain = scale / signal::FFT as f64;
    peaks
        .par_iter()
        .map(|&p| {
            if !valid(p) || Instant::now() >= input.deadline {
                return Vec::new();
            }
            if native {
                let center = if p.origin > 0. { p.origin } else { p.f };
                search.downsample(center).as_ref().clone()
            } else {
                search.downsample(p.f).iter().map(|z| *z * gain).collect()
            }
        })
        .collect()
}

/// A radio adapter supplies the actual mixer center in Point::origin.
/// Invalid observations leave a hole at exactly the submitted index.
pub(crate) fn from_iq(
    input: Input<'_>,
    peaks: &[Point],
    rows: Vec<Vec<Complex64>>,
) -> Vec<Vec<f32>> {
    extract_rows(input, peaks, rows, false)
}

pub(crate) fn from_native_iq(
    input: Input<'_>,
    peaks: &[Point],
    rows: Vec<Vec<Complex64>>,
) -> Vec<Vec<f32>> {
    extract_rows(input, peaks, rows, true)
}

fn extract_rows(
    input: Input<'_>,
    peaks: &[Point],
    rows: Vec<Vec<Complex64>>,
    native: bool,
) -> Vec<Vec<f32>> {
    if peaks.is_empty() || peaks.len() != rows.len() || !ready(input) {
        return vec![Vec::new(); peaks.len()];
    }
    let (audio, scale) = frame::normalize(input.pcm);
    let search = Search::new(&audio, input.lo, input.hi);
    let gain = signal::FFT as f64 / scale;
    peaks
        .par_iter()
        .zip(rows.into_par_iter())
        .map(|(&p, mut row)| {
            if !valid(p)
                || Instant::now() >= input.deadline
                || row.len() != signal::BASE
                || !row.iter().all(|v| v.re.is_finite() && v.im.is_finite())
            {
                return Vec::new();
            }
            if !native {
                for z in &mut row {
                    *z *= gain;
                }
            }
            search.extract_iq(p, p.origin, row).input
        })
        .collect()
}

/// Slot-dependent gains needed to remap a fixed IQ row without loading PCM.
pub(crate) fn gains(input: Input<'_>) -> (f64, f64) {
    let (audio, scale) = frame::normalize(input.pcm);
    (
        scale,
        Search::new(&audio, input.lo, input.hi).snapshot_norm(),
    )
}

pub(crate) fn frozen_features(p: Point, row: Vec<Complex64>, norm: f64) -> Vec<f32> {
    Search::frozen_input(p, row, norm)
}
