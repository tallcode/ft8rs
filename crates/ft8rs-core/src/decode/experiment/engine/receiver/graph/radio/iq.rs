//! B15 exchange between three traditional and two NN downconverters.
//! All sources expose a 200 Hz complex envelope at their actual oscillator
//! frequency. Unavailable samples are zero. The caller retains provenance,
//! signal version and rank. See RADIO.md for units and support.
//!
//! Native envelopes, transforms and gains: B14 graph/front.rs, ft8rs
//! 7271a73 gate/signal.rs and reference/signal.rs. Gate's f32 v5 feature
//! adapter below follows Search::extract, including its fractional delay.
//! Reference uses that engine's shared f64 feature extractor directly.
use super::super::front::{Downconvert, Front, Signal};
use super::{bands, batch, fix, jtdx, plus, ready, valid, Input, Kernel, Point};
use crate::decode::{
    experiment::neural::{gate::bridge as gate, reference::bridge as reference},
    lib_jtdx::ft8_downsample::ComplexC,
};
use rustfft::{
    num_complex::{Complex32, Complex64},
    Fft, FftPlanner,
};
use std::time::Instant;

const BASE: usize = 3200;
const GAIN: f64 = 192000.0;

pub(super) fn center(front: Kernel, f: f64) -> f64 {
    match front {
        Kernel::Own => f, // Continuous oscillator on the selected 100 Hz band.
        Kernel::Plus | Kernel::Jtdx => f64::from((f as f32 * 16.).round() / 16.),
        Kernel::Gate | Kernel::Reference => (f * 16.).round_ties_even() / 16.,
    }
}

// One private workspace per stage input. Keep native precision and scale
// through the original traditional-to-traditional routes.
fn traditional<T>(
    front: Kernel,
    input: Input<'_>,
    peaks: &[Point],
    mut consume: impl FnMut(&Signal) -> Option<T>,
) -> Vec<Option<T>> {
    let mut run =
        |down: &mut dyn Downconvert| batch(input, peaks, |p| consume(&down.down(0, fix(p))));
    match front {
        Kernel::Own => run(&mut bands(input.pcm).as_slice()),
        Kernel::Plus => run(&mut plus::View::new(input.pcm, false)),
        Kernel::Jtdx => run(&mut jtdx::Downconverter::new(input.pcm)),
        _ => unreachable!("expected traditional downconverter"),
    }
}

/// Exchange format uses the positive-frequency gain of graph Front::Local.
/// NN adapters remove their original FFT gain and slot-normalization factor.
pub(super) fn rows(front: Kernel, input: Input<'_>, peaks: &[Point]) -> Vec<Vec<Complex64>> {
    match front {
        Kernel::Gate => gate::iq(input, peaks),
        Kernel::Reference => reference::iq(input, peaks),
        _ => traditional(front, input, peaks, |s| {
            let mut samples = s.for_local().samples;
            samples.resize(BASE, Complex64::default());
            Some(samples)
        })
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect(),
    }
}

pub(super) fn measure<T>(
    front: Kernel,
    input: Input<'_>,
    peaks: &[Point],
    mut meter: impl FnMut(&Signal) -> Option<T>,
) -> Vec<Option<T>> {
    if !front.neural() {
        return traditional(front, input, peaks, meter);
    }
    let input_rows = rows(front, input, peaks);
    assert_eq!(input_rows.len(), peaks.len());
    peaks
        .iter()
        .zip(input_rows)
        .map(|(&p, values)| {
            if values.len() != BASE || !valid(input, p) || Instant::now() >= input.deadline {
                return None;
            }
            let iq = rotate(&values, p.f, center(front, p.f), 1.);
            meter(&Signal {
                iq,
                source: Front::Local, // Unit gain, not the search provenance.
                version: 0,
                fix: fix(p),
                end: BASE,
            })
        })
        .collect()
}

/// One v5 tensor per input or an empty placeholder. Never substitute another
/// candidate if the chosen downconverter or feature stage rejects a row.
pub(crate) fn features(
    front: Kernel,
    mapper: Kernel,
    input: Input<'_>,
    peaks: &[Point],
) -> Vec<Vec<f32>> {
    if peaks.is_empty() || !ready(input) || !mapper.neural() {
        return vec![vec![]; peaks.len()];
    }
    let mut data = rows(front, input, peaks);
    assert_eq!(data.len(), peaks.len());
    let actual: Vec<_> = peaks
        .iter()
        .zip(&mut data)
        .map(|(&p, row)| {
            if !valid(input, p) || row.len() != BASE || Instant::now() >= input.deadline {
                row.clear();
                return Point::default();
            }
            Point {
                origin: center(front, p.f),
                ..p
            }
        })
        .collect();
    if mapper == Kernel::Reference {
        return reference::from_iq(input, &actual, data);
    }
    let fft = FftPlanner::<f32>::new().plan_fft_forward(64);
    actual
        .into_iter()
        .zip(data)
        .map(|(p, row)| {
            if row.is_empty() || Instant::now() >= input.deadline {
                return vec![];
            }
            gate_features(p, &row, &*fft)
        })
        .collect()
}

// From ft8rs 7271a73 decode/experiment/neural/gate/signal.rs::Search::extract.
// Original Gate binds a private FFT source. This adapter consumes the given
// envelope, using its actual mixed center instead of inferring the taper from f.
pub(super) fn gate_features(p: Point, row: &[Complex64], _symbol: &dyn Fft<f32>) -> Vec<f32> {
    let raw: Vec<_> = row
        .iter()
        .map(|z| Complex32::new((z.re * GAIN) as f32, (z.im * GAIN) as f32))
        .collect();
    gate::from_center(p, raw)
}

/// Common unit-gain conversion for neural IQ, live bridge and frozen frames.
pub(super) fn rotate(values: &[Complex64], frequency: f64, center: f64, gain: f64) -> ComplexC {
    let omega = -std::f64::consts::TAU * (frequency - center) / 200.;
    let mut iq = ComplexC::zeroed();
    for (i, &z) in values.iter().enumerate() {
        let v = (z * gain) * Complex64::from_polar(1., omega * i as f64);
        let j = ComplexC::idx(i as isize);
        iq.re[j] = v.re;
        iq.im[j] = v.im;
    }
    iq
}
