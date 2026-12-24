//! B15 adapters for the Gate algorithms used by other FT8 flow programs.
//! Implementations are the original ft8rs 7271a73 gate/signal, gate/cancel
//! and the experimental gate/fec. No receiver, history, or model is needed.
use super::*;
use crate::flow::{Input, Point};

pub(super) fn point(p: Peak) -> Point {
    Point {
        origin: p.origin.into(),
        f: p.f.into(),
        dt: p.dt.into(),
        score: p.score.into(),
    }
}
pub(super) fn peak(p: Point) -> Peak {
    Peak {
        origin: p.origin as f32,
        f: p.f as f32,
        dt: p.dt as f32,
        score: p.score as f32,
    }
}

pub(crate) fn scan(input: Input<'_>) -> Vec<Point> {
    // signal::spectra uses precisely the first 180000 samples. Its scan bank
    // reserves 14 bins above the upper edge for the other seven tones.
    if input.pcm.len() < 180_000
        || !(0.0 <= input.lo && input.lo < input.hi && input.hi <= 5950.0)
        || Instant::now() >= input.deadline
    {
        return Vec::new();
    }
    let spectrum = signal::spectra(input.pcm);
    signal::scan(
        &spectrum,
        input.lo as f32,
        input.hi as f32,
        0.,
        input.deadline,
    )
    .into_iter()
    .map(point)
    .collect()
}

pub(crate) fn align(input: Input<'_>, seeds: &[Point]) -> Vec<Option<Point>> {
    let bank = Search::new(input.pcm);
    seeds
        .par_iter()
        .map(|&p| {
            if !(0.0..=6000.).contains(&p.f)
                || !(-15.0..=15.).contains(&p.dt)
                || !p.score.is_finite()
                || Instant::now() >= input.deadline
            {
                return None;
            }
            let [primary, _] = bank.align(peak(p));
            (primary.score > 0. && (input.lo..=input.hi).contains(&f64::from(primary.f)))
                .then(|| point(primary))
        })
        .collect()
}

/// Extract the same precise 79 × 48 input that the Gate wide search uses.
/// Inference, caller-specific screening and acceptance remain outside.
pub(crate) fn features(input: Input<'_>, peaks: &[Point]) -> Vec<Vec<f32>> {
    let bank = Search::new(input.pcm);
    peaks
        .par_iter()
        .map(|&p| {
            let mut x = Vec::with_capacity(FEATURES);
            bank.extract(peak(p), &mut x, true);
            x
        })
        .collect()
}

pub(crate) fn cancel(pcm: &mut [f32], row: &StreamDecodedMessage) {
    cancel::subtract(pcm, row, &cancel::wave(row));
}

pub(crate) fn decode(llr: &[f32; 174]) -> Option<[u8; 174]> {
    if !llr.iter().all(|x| x.is_finite()) {
        return None;
    }
    let (_, word) = fec::blind_word(llr, fec::errors(llr))?;
    word.try_into().ok()
}

/// Primary Gate 200 Hz baseband for the traditional mapper bridge. Return
/// the positive half of the real spectrum, in the common unit-gain PCM
/// convention. Neither coarse search origin nor timing compensation belongs
/// in this operation. Both inverse FFT gain and frequency grid follow
/// ft8rs 7271a73 gate/signal.rs::Search::downsample.
pub(crate) fn iq(input: Input<'_>, peaks: &[Point]) -> Vec<Vec<rustfft::num_complex::Complex64>> {
    use rustfft::num_complex::Complex64;
    if peaks.is_empty() {
        return vec![];
    }
    if input.pcm.len() != 180_000 || Instant::now() >= input.deadline {
        return vec![vec![]; peaks.len()];
    }
    let s = Search::new(input.pcm);
    peaks
        .par_iter()
        .map(|&p| {
            if !(input.lo..=input.hi).contains(&p.f)
                || !(0.0..=6000.).contains(&p.f)
                || !p.dt.is_finite()
                || !p.score.is_finite()
                || Instant::now() >= input.deadline
            {
                return vec![];
            }
            let center = (p.f * 16.).round_ties_even() / 16.;
            s.downsample(center as f32)
                .iter()
                .map(|x| Complex64::new(x.re as f64 / 192000., x.im as f64 / 192000.))
                .collect()
        })
        .collect()
}

pub(crate) fn from_center(p: Point, row: Vec<rustfft::num_complex::Complex32>) -> Vec<f32> {
    signal::SOFT.run((row, peak(p), p.origin as f32, true))
}
