//! Read-only FT4 stage boundaries. No decoder state or callback enters the pool.
use super::{measure, Carrier, Points, C, SYMBOL};
use std::{sync::OnceLock, time::Instant};

/// Frequencies are Hz at slot origin. Linear exclusions are not observations.
pub(crate) struct SearchInput<'a> {
    pub original: &'a [f32],
    pub residual: Option<&'a [f32]>,
    pub occupied: &'a [f32],
    pub linear: &'a [f32],
    pub deadline: Option<Instant>,
}

pub(super) use super::super::pool::AudioView;
use super::super::pool::Point;
pub(super) type SoftFrame = super::super::pool::SoftFrame<f64>;

/// Unscaled forward FFT over the zero-padded [BEGIN, END) aperture.
/// Power is the positive half. Floor has one estimate per 8*STEP bins.
pub(super) struct SpectrumView {
    pub bins: Vec<C>,
    pub power: Vec<f32>,
    pub floor: Vec<f32>,
}

/// The position in the owning pool is the original detector rank. The cache
/// key is this exact observation, including its borrowed PCM and carrier fit.
/// In particular, nearby frequencies and equal ranks in other scans never alias.
pub(super) struct PeakObservation<'a> {
    pub point: Point,
    view: AudioView<'a>,
    carrier: Carrier,
    initial: OnceLock<(Points, Vec<f32>)>,
}

impl<'a> PeakObservation<'a> {
    pub(super) fn new(point: Point, view: AudioView<'a>, carrier: Carrier) -> Self {
        Self {
            point,
            view,
            carrier,
            initial: OnceLock::new(),
        }
    }
    pub(super) fn view(&self) -> AudioView<'a> {
        self.view
    }
    pub(super) fn carrier(&self) -> Carrier {
        Carrier {
            freq: self.point.hz,
            score: self.point.score,
            ..self.carrier
        }
    }
    pub(super) fn offset(&self) -> i32 {
        (self.carrier.offset.round() as i32).rem_euclid(SYMBOL as i32)
    }
    pub(super) fn projections(&self) -> &(Points, Vec<f32>) {
        self.initial
            .get_or_init(|| measure(self.view.pcm, &self.carrier(), self.offset()))
    }
}

// Reuse the verifier's sample coordinate, Hz and noise estimate.
pub(super) use super::verify::Observation as RefinedPeak;

/// Real, mean-removed projections, in transmitted data-symbol order.
/// These are not complex baseband samples or FT8 IQ.
pub(super) struct ToneFrame<'a> {
    pub peak: RefinedPeak<'a>,
    pub data: [[f32; 4]; 87],
    pub quality: f32,
    pub energy: f32,
}

pub(super) enum FecResult {
    Blind {
        msg: String,
        score: f32,
        word: [u8; 174],
    },
    Assisted {
        msg: String,
        score: f32,
    },
    Subcode(super::super::subcode::Candidate),
}
