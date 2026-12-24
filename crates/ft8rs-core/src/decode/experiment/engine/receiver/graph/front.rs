//! One aligned complex envelope at 200 Hz. Common storage uses the padded
//! JTDX ComplexC layout. Each provider owns FFT and gain. A frame is scratch,
//! valid for one immutable audio version, coordinate and producer at a time.
//! Local oscillator: exp::Band::spectra (ft8rs 7271a73). Plus and JTDX call
//! the upstream downconverters. No amplitude normalization within a provider.
use super::{
    super::{plus, Band, C},
    demod::Fix,
    jtdx,
};
use crate::decode::lib_jtdx::ft8_downsample::ComplexC;
use std::borrow::Cow;
use std::f64::consts::TAU;

pub(super) use crate::data::Front;

const SIZE: usize = 3200;
fn zero() -> usize {
    ComplexC::idx(0)
}

impl Front {
    // Nominal passband gains for unit analytic input. FFT tapers, finite
    // window, quantization and masks remain specific to each provider.
    pub(super) fn gain(self) -> f64 {
        match self {
            Front::Local => 1.,
            Front::Plus => 192000.0 * f64::from(1.0f32 / (192000f32 * 3200.).sqrt()),
            Front::Jtdx => 32768.0 * 192000.0 * 0.01 / 61440.0_f64.sqrt(),
        }
    }
}
pub(super) struct Signal {
    pub iq: ComplexC,
    pub source: Front,
    pub version: u8,
    pub fix: Fix,
    pub end: usize,
}

impl Signal {
    // B5.5. Each Target owns one immutable recording view. Keep exact
    // coordinates: even an identical starting index may have a different
    // fractional DT. Local oscillators also depend on the chosen band.
    pub(super) fn matches(&self, version: u8, source: Front, fix: Fix) -> bool {
        self.version == version
            && self.source == source
            && self.fix.f.to_bits() == fix.f.to_bits()
            && self.fix.dt.to_bits() == fix.dt.to_bits()
            && self.fix.start == fix.start
            && self.fix.band == fix.band
    }

    fn empty(source: Front, version: u8, fix: Fix, end: usize) -> Self {
        assert!((-600..=800).contains(&fix.start));
        Self {
            iq: ComplexC::zeroed(),
            source,
            version,
            fix,
            end,
        }
    }
    pub fn samples(&self, consumer: Front) -> Cow<'_, ComplexC> {
        if consumer == self.source {
            return Cow::Borrowed(&self.iq);
        }
        let mut copy = self.iq.clone();
        let gain = consumer.gain() / self.source.gain();
        for x in copy.re.iter_mut().chain(&mut copy.im) {
            *x *= gain;
        }
        Cow::Owned(copy)
    }
    pub fn for_plus(&self, plus: &mut plus::View) -> Option<[[f64; 174]; 5]> {
        let seq = self.samples(Front::Plus);
        let span = zero()..zero() + SIZE;
        plus.demap_band(self.fix.start, &seq.re[span.clone()], &seq.im[span])
    }
    pub fn for_local(&self) -> Band {
        let mut samples = Vec::with_capacity(self.end);
        let gain = Front::Local.gain() / self.source.gain();
        for i in zero()..zero() + self.end {
            samples.push(C::new(self.iq.re[i] * gain, self.iq.im[i] * gain));
        }
        Band {
            samples,
            center: 0.,
            observed_end: self.end,
        }
    }
}
pub(super) trait Downconvert {
    fn down(&mut self, version: u8, fix: Fix) -> Signal;
}
impl Downconvert for plus::View {
    fn down(&mut self, version: u8, fix: Fix) -> Signal {
        let mut s = Signal::empty(Front::Plus, version, fix, SIZE);
        let span = zero()..zero() + SIZE;
        self.downconvert(fix.f, &mut s.iq.re[span.clone()], &mut s.iq.im[span]);
        s
    }
}
impl Downconvert for jtdx::Downconverter {
    fn down(&mut self, version: u8, fix: Fix) -> Signal {
        Signal {
            iq: self.band(fix.f, false).clone(),
            source: Front::Jtdx,
            version,
            fix,
            end: SIZE,
        }
    }
}
impl Downconvert for &[Band] {
    fn down(&mut self, version: u8, fix: Fix) -> Signal {
        let b = &self[fix.band];
        let mut s = Signal::empty(Front::Local, version, fix, b.observed_end);
        s.iq = DOWN.run((
            b.samples[..b.observed_end].to_vec(),
            fix.start,
            fix.f,
            b.center,
        ));
        s
    }
}
use crate::foundation::{Port, Registry};
const DOWN: Port<(Vec<C>, isize, f64, f64), ComplexC> = Port::new("down.graph");
pub(super) fn register(r: &mut Registry) {
    r.add(&DOWN, "graph.mix.v1", |(samples, start, f, center)| {
        let mut iq = ComplexC::zeroed();
        for (j, sample) in samples.iter().enumerate() {
            let t = (j as isize - *start) as f64 / 200.;
            let z = *sample * C::from_polar(1., -TAU * ((*f - *center) * t));
            iq.re[zero() + j] = z.re;
            iq.im[zero() + j] = z.im;
        }
        iq
    });
}
