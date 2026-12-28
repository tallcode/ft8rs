//! The long FFT is a frozen per-round input. An IQ cache belongs to
//! exactly one such FFT. Do not key by displayed Hz or by detector rank.
use super::{spectrum, sync, FftPlanner, Native, Point, SoftFrame, C};
use std::{collections::HashMap, sync::Arc};

/// Complex f32 at 12000/18 Hz. Coarse and final scaling are distinct
/// types. Only fine frames can be passed to a mapper.
pub(super) struct IQFrame<P> {
    pub peak: P,
    samples: Arc<Vec<C>>,
}

pub(super) struct SpectrumView {
    bins: Vec<C>,
    // The native downsampler uses only the rounded mixer bin of the
    // frequency. Its other dependencies are the FFT, D and normalization.
    channels: HashMap<(bool, bool, isize), Arc<Vec<C>>>,
}

impl SpectrumView {
    pub fn new(audio: &[f32], planner: &mut FftPlanner<f32>) -> Self {
        let mut bins: Vec<_> = audio.iter().copied().map(C::from).collect();
        planner.plan_fft_forward(bins.len()).process(&mut bins);
        Self {
            bins,
            channels: HashMap::new(),
        }
    }

    fn down<D: Native>(
        &mut self,
        hz: f32,
        fine: bool,
        planner: &mut FftPlanner<f32>,
    ) -> Arc<Vec<C>> {
        let df = 12000. / self.bins.len() as f32;
        let key = (D::JTDX, fine, (hz / df).round() as isize);
        if let Some(samples) = self.channels.get(&key) {
            return samples.clone();
        }
        let samples = Arc::new(spectrum::downsample::<D>(&self.bins, hz, fine, planner));
        if self.channels.len() == 32 {
            self.channels.clear();
        }
        self.channels.insert(key, samples.clone());
        samples
    }

    pub fn fine<D: Native>(
        &mut self,
        peak: RefinedPeak,
        planner: &mut FftPlanner<f32>,
    ) -> IQFrame<RefinedPeak> {
        IQFrame {
            peak,
            samples: self.down::<D>(peak.hz, true, planner),
        }
    }
}

pub(super) struct Channel {
    iq: IQFrame<Point>,
    first: Option<f32>,
}

impl Channel {
    pub fn acquire<D: Native>(
        band: &mut SpectrumView,
        point: Point,
        planner: &mut FftPlanner<f32>,
    ) -> Self {
        Self {
            iq: IQFrame {
                peak: point,
                samples: band.down::<D>(point.hz, false, planner),
            },
            first: None,
        }
    }

    pub fn align(&mut self, range: (i32, i32)) -> Option<RefinedPeak> {
        let (sync, df, start) = sync::search(&self.iq.samples, range);
        let reference = *self.first.get_or_insert(sync);
        let parent = self.iq.peak;
        let hz = parent.hz + df as f32;
        if sync < 1.2 || sync < reference || hz <= 10. || hz >= 4990. {
            return None;
        }
        Some(RefinedPeak {
            parent,
            hz,
            start,
            sync,
        })
    }
}

/// Time is a signed index into 12000/18 Hz IQ, before the 0.5 s lead-in.
/// Retain the upstream f32 conversions at the native commit boundary.
#[derive(Clone, Copy)]
pub(super) struct RefinedPeak {
    pub parent: Point,
    pub hz: f32,
    pub start: i32,
    pub sync: f32,
}
impl RefinedPeak {
    pub fn seconds(self) -> f32 {
        self.start as f32 / 666.67
    }
    pub fn snr(self) -> f32 {
        (10. * (self.parent.score - 1.).log10() - 14.8).max(-21.)
    }
}

pub(super) type Metrics = [SoftFrame<f32>; 3];
impl IQFrame<RefinedPeak> {
    pub fn demod<D: Native>(&self, planner: &mut FftPlanner<f32>) -> Option<Metrics> {
        sync::metrics::<D>(&self.samples, self.peak.start, planner)
            .map(|bank| bank.map(|values| SoftFrame { values }))
    }
}
