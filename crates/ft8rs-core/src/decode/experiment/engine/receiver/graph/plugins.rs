//! FT8 B5. In-process module contracts. No global registry, session sharing or
//! dynamic libraries. Band providers implement Downconvert (front.rs).
//! Existing DSP from batches 14/15/21 and ft8rs 7271a73. See SOURCES.md.
use super::profile;
use super::{
    super::{
        super::{field, MetricStats, Spectrum},
        demod as local,
        plus::View,
        Band,
    },
    demod::{self, Align, Fix, Map, Soft, Target},
    front::{Front, Signal},
    native::Native,
    peaks::Peak,
};

pub(super) struct Input<'s, 'a> {
    pub band: &'s Signal,
    pub peak: Peak,
    pub target: &'s mut Target<'a>,
    pub native: Option<&'s Native>,
}
// B8.5. The same mapper runs on a live target or a serialized envelope.
// No mapper has access to PCM, sync, alignment or downconversion via Target.
pub(super) struct BandInput<'s> {
    pub band: &'s Signal,
    pub peak: Peak,
    pub samples: usize,
    pub plus: Option<&'s mut View>,
    pub native: Option<&'s Native>,
}
impl BandInput<'_> {
    fn spectrum(&self) -> Spectrum {
        self.band.for_local().spectra(0., self.band.fix.dt, 0.)
    }
}
type Output<'a> = dyn FnMut(&'static str, Option<Soft>) + 'a;
#[derive(Clone, Copy)]
pub(super) struct Mapper {
    pub name: &'static str,
    run: fn(&mut BandInput<'_>, &mut Output<'_>),
}
impl Mapper {
    pub(super) fn apply(self, input: Input<'_, '_>, emit: impl FnMut(&'static str, Option<Soft>)) {
        assert_eq!(input.band.version, input.target.version);
        self.apply_band(
            BandInput {
                band: input.band,
                peak: input.peak,
                samples: input.target.pcm.len(),
                plus: Some(&mut input.target.plus),
                native: input.native,
            },
            emit,
        )
    }
    pub(super) fn apply_band(
        self,
        mut input: BandInput<'_>,
        mut emit: impl FnMut(&'static str, Option<Soft>),
    ) {
        // Consumer callbacks may perform FEC, admission and immediate publication.
        // Keep those costs out of the soft-demapper total.
        let _timer = profile::enter(profile::Soft);
        (self.run)(&mut input, &mut |id, soft| {
            let _consumer = profile::enter(profile::Other);
            emit(id, soft)
        });
    }
}
// Adapters from batch 21 graph/extensions.rs. Keep the exact original
// per-source FFT, thresholds, vector order and scale.
fn conventional(i: &mut BandInput<'_>, emit: &mut Output<'_>) {
    let spec = i.spectrum();
    for (m, id) in [
        (Map::Amp, "Amp"),
        (Map::Block, "Block"),
        (Map::Phase, "Phase"),
    ] {
        emit(id, demod::local_from_spectrum(&spec, m));
    }
    emit("MaxLog", demod::local(i.band, Map::MaxLog));
}
fn plus(i: &mut BandInput<'_>, emit: &mut Output<'_>) {
    let v = match i.plus.as_deref_mut() {
        Some(view) => i.band.for_plus(view),
        None => i.band.for_plus(&mut View::mapper()),
    };
    for (k, id) in ["PlusA", "PlusB", "PlusC", "PlusD", "PlusE"]
        .iter()
        .enumerate()
    {
        emit(id, v.as_ref().and_then(|v| Soft::new(v[k])));
    }
}
fn jtdx(i: &mut BandInput<'_>, emit: &mut Output<'_>) {
    let v = i
        .native
        .expect("missing JTDX mapper tables")
        .vectors(i.peak, i.band);
    for (id, b) in ["CsA", "CsB", "CsC", "CsD", "CsrA", "CsrB", "CsrC", "CsrD"]
        .iter()
        .zip(v.iter().flatten())
    {
        emit(id, Soft::new(*b));
    }
}
// B5.2 自研相位跟踪. Same three channel/transition variants as B2.3.
// Require a complete frame even when a padded downconverter was selected.
fn track(i: &mut BandInput<'_>, emit: &mut Output<'_>) {
    let spec = i.spectrum();
    let f = i.band.fix;
    let samples = match i.band.source {
        Front::Plus => 172800,
        _ => i.samples,
    };
    if f.start < 0
        || f.start + 79 * 32 > (samples / 60) as isize
        || spec.observed.iter().any(|&v| v != 32)
    {
        for id in ["phase40", "phase16", "phase90"] {
            emit(id, None);
        }
        return;
    }
    for (s, id) in local::phase_bits(&spec) {
        emit(id, Soft::new(s.0));
    }
}
// B5.3 自研多符号解调. Reuse B2.1 prefix sums and split the last
// block of each half-frame exactly like the reference exp implementation.
fn multi(i: &mut BandInput<'_>, emit: &mut Output<'_>) {
    let spec = i.spectrum();
    for metric in [crate::plan::Metric::Double, crate::plan::Metric::Triple] {
        emit(metric.name(), metric.measure(&spec, None));
    }
}
// B5.4 自研软值融合. B2.2 uses four observations of the same spectrum.
fn blend(i: &mut BandInput<'_>, emit: &mut Output<'_>) {
    let spec = i.spectrum();
    let [robust, mix] = local::combine(&spec, &MetricStats::new(&spec));
    emit("Robust", Soft::new(robust.0));
    emit("Blend", Soft::new(mix.0));
}
pub(super) const LOCAL: Mapper = Mapper {
    name: "local",
    run: conventional,
};
pub(super) const PLUS: Mapper = Mapper {
    name: "plus",
    run: plus,
};
pub(super) const JTDX: Mapper = Mapper {
    name: "jtdx",
    run: jtdx,
};
pub(super) const TRACK: Mapper = Mapper {
    name: "track",
    run: track,
};
pub(super) const MULTI: Mapper = Mapper {
    name: "multi",
    run: multi,
};
pub(super) const BLEND: Mapper = Mapper {
    name: "blend",
    run: blend,
};

// Coordinate convention is physical start at 200 Hz, never the Plus display DT.
pub(super) use crate::data::Refine;
impl Refine {
    pub(super) fn fix(self, p: Peak, t: &mut Target, bands: &[Band]) -> Option<Fix> {
        let x = match self {
            Self::Local => t.fix(p, Align::Local),
            Self::Plus => t.fix(p, Align::Plus),
            Self::Field => {
                let _timer = profile::enter(profile::Align);
                let c = p.candidate();
                let q = field::refine_peak(
                    &bands[c.band],
                    field::Peak {
                        f: c.f,
                        dt: c.dt,
                        score: c.score,
                        band: c.band,
                    },
                );
                if q.score.is_nan() || q.score <= 0. {
                    return None;
                }
                Fix {
                    f: q.f,
                    dt: q.dt,
                    band: c.band,
                    start: ((q.dt + 0.5) * 200.).round() as isize,
                }
            }
        };
        ((200.0..=3000.).contains(&x.f) && x.dt.abs() < 3.5).then_some(x)
    }
}
