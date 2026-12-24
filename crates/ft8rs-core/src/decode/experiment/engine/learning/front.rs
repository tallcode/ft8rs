//! frontend.py::search through the feature matrix. That local reproduction
//! uses the historical feature descriptions from dchristle/ft8-ml 38554ff
//! (candidate-screening/FEATURES.md). It is not an upstream receiver port.
//! No labels, decoded messages, model or cross-slot state enter this stage.

mod features;
mod spectrum;
#[cfg(test)]
mod tests;

use crate::flow::Point;
use rustfft::num_complex::Complex32;

pub(crate) const FEATURES: [&str; 29] = [
    "snr",
    "abs_dt",
    "freq",
    "nsync",
    "nsync2",
    "sync_quality",
    "nsync_score",
    "nsync_score_a",
    "nsync_score_b",
    "nsync_score_c",
    "nsync_score_wild",
    "score_ratio",
    "score_ratio_a",
    "score_ratio_b",
    "score_ratio_c",
    "rscq",
    "rrxdt",
    "dfqso",
    "freq_curvature",
    "timing_curvature",
    "nsmax_rank_1",
    "nsmax_rank_2",
    "nsmax_rank_3",
    "nsmax_rank_4",
    "nsmax_rank_5",
    "nsmax_rank_6",
    "nsmax_rank_7",
    "nsmax_rank_8",
    "alt_tone_energy_skip",
];
const PEAKS: usize = 64;
const SLOT: usize = 180_000;
const WINDOW: usize = 1920;
const HOP: usize = 480;
const FFT: usize = 7680;
const BINS: usize = 2020;
const FRAMES: usize = (SLOT - WINDOW) / HOP + 1;
const GRID: usize = FRAMES - 4 * 78;
const LOW: usize = 127;
const WIDTH: usize = 1922 - LOW;
const COSTAS: [usize; 7] = [3, 1, 4, 0, 6, 5, 2];
const START: [usize; 3] = [0, 36, 72];

#[derive(Debug, Clone, Copy)]
pub(crate) struct Candidate {
    pub point: Point,
    pub features: [f32; 29],
}

/// The original synchronization ranking defines the candidate identity. Any
/// ranking by a model, work limit or band restriction belongs to the caller.
pub(crate) fn search(pcm: &[f32]) -> Result<Vec<Candidate>, String> {
    if pcm.len() != SLOT || pcm.iter().any(|x| !x.is_finite()) {
        return Err("FT8 candidate features require 180000 finite 12 kHz samples".into());
    }
    let p = spectrum::power(pcm)?;
    let q = spectrum::quality(&p);
    let cells = spectrum::peaks(&q);
    if cells.len() != PEAKS {
        return Err(format!("FT8 feature scan found only {} peaks", cells.len()));
    }
    let mut out = Vec::with_capacity(PEAKS);
    for (t, b) in cells {
        let next = features::extract(&p, &q, t, b);
        if next.features.iter().any(|v| !v.is_finite()) {
            return Err("non-finite FT8 candidate features".into());
        }
        out.push(next);
    }
    Ok(out)
}
