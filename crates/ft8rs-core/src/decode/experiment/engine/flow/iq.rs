//! B23. Freeze the actual B15 downconverter result before choosing a mapper.
//! A child of graph::radio so no provider-private workspace escapes.
//!
//! Sources: B14 graph/front.rs (native gain, padded storage), B15 radio/iq.rs
//! (NN unit-gain bridge, oscillator correction), radio/metrics.rs (blind meters).
//! WSJT-X d89fe30c, JTDX 2a0e2bea, ft8rs 7271a73 and ft8-nn Reference
//! still run through their existing providers. No AP, history or SIC is here.
use super::super::front::{Downconvert, Front, Signal};
use super::{bands, batch, fix, iq, jtdx, metrics::Meter, plus, ready, Input, Kernel, Point};
use crate::decode::experiment::neural::reference::bridge as reference;
use rustfft::{num_complex::Complex64, FftPlanner};
use std::{sync::Arc, time::Instant};

pub(super) enum Data {
    Native(Box<Signal>),
    Neural(Vec<Complex64>),
    Reference(Vec<Complex64>),
}

pub(crate) use IQFrame as Envelope;
pub(crate) struct IQFrame {
    pub(super) front: Kernel,
    pub(super) peak: Point,
    pub(super) data: Data,
    groups: Groups,
}

#[derive(Default)]
struct Groups {
    plus: std::sync::OnceLock<Option<Box<[[f64; 174]; 5]>>>,
    jtdx: std::sync::OnceLock<Box<[[[f64; 174]; 4]; 2]>>,
}
impl Envelope {
    pub(super) fn new(front: Kernel, peak: Point, data: Data) -> Self {
        Self {
            front,
            peak,
            data,
            groups: Default::default(),
        }
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn descriptor(&self) -> serde_json::Value {
        let (gain, valid, units) = match &self.data {
            Data::Native(s) => (s.source.gain(), s.end, "producer"),
            Data::Neural(v) => (1., v.len(), "unit"),
            Data::Reference(v) => (192000., v.len(), "reference_scale"),
        };
        serde_json::json!({"center_bits":self.point().origin.to_bits(),"gain_bits":gain.to_bits(),"units":units,
          "valid":valid,"start_sample":0,"zero_pad_to":3200,"phase_zero":0,"rate":200,"precision":"complex64"})
    }
    /// Only a read-only physical view crosses this boundary. Every reader shares
    /// one grouped Plus/JTDX calculation for the same immutable IQ artifact.
    fn traditional(&self, meter: &mut Meter, s: &Signal) -> Option<[f32; 174]> {
        let values = match meter {
            Meter::Plus(view, i) => self
                .groups
                .plus
                .get_or_init(|| s.for_plus(view).map(Box::new))
                .as_ref()?[*i],
            Meter::Jtdx(native, family, i) => {
                self.groups.jtdx.get_or_init(|| Box::new(native.blind(s)))[*family][*i]
            }
            _ => return meter.measure(s),
        };
        super::metrics::narrow(values)
    }
    /// Complex unit gain samples at this frame's actual oscillator.
    /// Only foreign readers pay for conversion from the producer's storage.
    pub(crate) fn samples(&self, scale: Option<f64>) -> Result<Vec<Complex64>, String> {
        match &self.data {
            Data::Reference(v) => {
                let s = scale
                    .filter(|v| v.is_finite() && *v > 0.)
                    .ok_or("missing Reference calibration, resume from audio")?;
                Ok(v.iter().map(|&z| z * (s / 192000.)).collect())
            }
            _ => Ok(self.normalized()),
        }
    }
    pub(crate) fn point(&self) -> Point {
        let origin = match &self.data {
            Data::Reference(_) if self.peak.origin > 0. => self.peak.origin,
            _ => iq::center(self.front, self.peak.f),
        };
        Point {
            origin,
            ..self.peak
        }
    }

    fn normalized(&self) -> Vec<Complex64> {
        match &self.data {
            Data::Native(s) => {
                let mut v = s.for_local().samples;
                v.resize(3200, Complex64::default());
                v
            }
            Data::Neural(v) => v.clone(),
            Data::Reference(_) => unreachable!("native Reference has a dedicated reader"),
        }
    }

    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn capture(&self, meta: serde_json::Value, gains: (f64, f64)) {
        let (meta, samples) = self.freeze(meta, gains);
        #[cfg(any(test, feature = "receiver-lab"))]
        crate::capture::f64s("route_iq", &samples, meta);
    }

    #[cfg(any(test, feature = "receiver-lab"))]
    fn freeze(
        &self,
        mut meta: serde_json::Value,
        (scale, norm): (f64, f64),
    ) -> (serde_json::Value, Vec<f64>) {
        use serde_json::json;
        let (kind, end, samples) = match &self.data {
            Data::Native(s) => (
                "native_padded",
                s.end,
                s.iq.re.iter().chain(&s.iq.im).copied().collect::<Vec<_>>(),
            ),
            Data::Neural(v) | Data::Reference(v) => (
                if matches!(&self.data, Data::Reference(_)) {
                    "reference_native"
                } else {
                    "unit"
                },
                v.len(),
                v.iter()
                    .map(|z| z.re)
                    .chain(v.iter().map(|z| z.im))
                    .collect(),
            ),
        };
        meta["mix"] = self.descriptor();
        meta["iq_contract"] = json!("iq200/1");
        meta["sample_rate_hz"] = json!(200);
        meta["format"] = json!(kind);
        meta["front"] = json!(self.front);
        meta["center_bits"] = json!(self.point().origin.to_bits());
        meta["end"] = json!(end);
        meta["planes"] = json!(["re", "im"]);
        meta["peak_bits"] =
            json!([self.peak.origin, self.peak.f, self.peak.dt, self.peak.score].map(f64::to_bits));
        meta["scale_bits"] = json!(scale.to_bits());
        meta["norm_bits"] = json!(norm.to_bits());
        (meta, samples)
    }
}

/// The common B15 physical-frequency envelope. Used also by frozen IQ benches.
pub(crate) fn down(front: Kernel, input: Input<'_>, peaks: &[Point]) -> Vec<Option<Arc<Envelope>>> {
    if peaks.is_empty() || !ready(input) {
        return vec![None; peaks.len()];
    }
    let run = |provider: &mut dyn Downconvert| {
        batch(input, peaks, |p| {
            Some(Arc::new(Envelope::new(
                front,
                p,
                Data::Native(Box::new(provider.down(0, fix(p)))),
            )))
        })
    };
    match front {
        Kernel::Own => run(&mut bands(input.pcm).as_slice()),
        Kernel::Plus => run(&mut plus::View::new(input.pcm, false)),
        Kernel::Jtdx => run(&mut jtdx::Downconverter::new(input.pcm)),
        _ => neural(front, peaks, iq::rows(front, input, peaks), Data::Neural),
    }
}

fn neural(
    front: Kernel,
    points: &[Point],
    data: Vec<Vec<Complex64>>,
    units: fn(Vec<Complex64>) -> Data,
) -> Vec<Option<Arc<Envelope>>> {
    assert_eq!(points.len(), data.len());
    points
        .iter()
        .zip(data)
        .map(|(&peak, samples)| {
            (samples.len() == 3200).then(|| Arc::new(Envelope::new(front, peak, units(samples))))
        })
        .collect()
}

/// Reference's own feature extractor deliberately follows the search center.
/// Gate narrows the position to f32 *before* selecting its native FFT bin.
pub(crate) fn down_for(
    front: Kernel,
    mapper: Kernel,
    input: Input<'_>,
    peaks: &[Point],
) -> Vec<Option<Arc<Envelope>>> {
    let mix = crate::flow::MixSpec::new(front, mapper);
    if mix.reference_origin {
        return neural(
            front,
            peaks,
            reference::native_iq(input, peaks),
            Data::Reference,
        );
    }
    if mix.gate_round {
        return down(
            front,
            input,
            &peaks.iter().map(|&p| mix.point(p)).collect::<Vec<_>>(),
        );
    }
    down(front, input, peaks)
}
pub(crate) fn soft_named(
    mapper: Kernel,
    metric: Option<crate::data::Map>,
    input: Input<'_>,
    bands: &[Arc<Envelope>],
) -> Vec<Option<[f32; 174]>> {
    if bands.is_empty() || !ready(input) {
        return vec![None; bands.len()];
    }
    let Some(mut meter) = Meter::named(mapper, metric) else {
        return vec![None; bands.len()];
    };
    bands
        .iter()
        .map(|b| {
            let p = b.peak;
            if Instant::now() >= input.deadline || !super::valid(input, p) {
                return None;
            }
            measure(&mut meter, b, None)
        })
        .collect()
}

fn measure(meter: &mut Meter, b: &Envelope, scale: Option<f64>) -> Option<[f32; 174]> {
    let p = b.peak;
    let (values, gain) = match &b.data {
        Data::Native(s) => return b.traditional(meter, s),
        Data::Neural(values) => (values, 1.0),
        Data::Reference(values) => (values, scale? / 192000.),
    };
    // B15 radio::iq::measure. Keep the native center correction
    // downstream, letting another mapper use unrotated input.
    let iq = iq::rotate(values, p.f, b.point().origin, gain);
    b.traditional(
        meter,
        &Signal {
            iq,
            source: Front::Local,
            version: 0,
            fix: fix(p),
            end: 3200,
        },
    )
}

#[path = "iq_replay.rs"]
mod replay;

/// Input envelopes can be reused by every ordinary and neural mapper.
/// Native Reference rows are a separate representation with native gain.
pub(crate) fn features(mapper: Kernel, input: Input<'_>, bands: &[Arc<Envelope>]) -> Vec<Vec<f32>> {
    if bands.is_empty() || !ready(input) || !mapper.neural() {
        return vec![vec![]; bands.len()];
    }
    if mapper == Kernel::Gate {
        let fft = FftPlanner::<f32>::new().plan_fft_forward(64);
        return bands
            .iter()
            .map(|b| {
                if matches!(&b.data, Data::Reference(_)) || Instant::now() >= input.deadline {
                    return vec![];
                }
                iq::gate_features(b.point(), &b.normalized(), &*fft)
            })
            .collect();
    }
    let mut out = vec![vec![]; bands.len()];
    for native in [false, true] {
        let ids: Vec<_> = (0..bands.len())
            .filter(|&i| matches!(&bands[i].data, Data::Reference(_)) == native)
            .collect();
        if ids.is_empty() {
            continue;
        }
        let points: Vec<_> = ids.iter().map(|&i| bands[i].point()).collect();
        let data = ids
            .iter()
            .map(|&i| match &bands[i].data {
                Data::Reference(v) => v.clone(),
                _ => bands[i].normalized(),
            })
            .collect();
        let rows = if native {
            reference::from_native_iq(input, &points, data)
        } else {
            reference::from_iq(input, &points, data)
        };
        assert_eq!(rows.len(), ids.len());
        for (i, row) in ids.into_iter().zip(rows) {
            out[i] = row;
        }
    }
    out
}

#[cfg(any(test, feature = "receiver-lab"))]
use crate::decode::lib_jtdx::ft8_downsample::ComplexC;
