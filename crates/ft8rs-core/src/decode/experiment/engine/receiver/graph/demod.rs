//! B4.4. Search origin, target PCM, refinement and mapper are distinct.
//! Reuse unmodified Plus align/metrics via batch 16, 7271a73 exp refine,
//! per-band spectra, metrics and coherent_metrics. J uses JTDX subbands
//! with our max-log mapper. Every target owns its own mutable workspaces.
use super::profile;
use super::{
    super::{
        super::{coherent_metrics, metrics, MetricStats, Spectrum},
        plus, Band, Candidate,
    },
    front::{Downconvert, Front, Signal},
    jtdx, mapper,
    peaks::Peak,
};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

// B5.5. Keep the neighboring demappers' immutable envelopes, up to
// 8 * 2 * 4801 f64 samples per Target. Eviction never mutates a reader.
const BAND_LIMIT: usize = 8;

pub(super) use crate::data::Align;
pub(super) use crate::data::Map;
use Map::*;
#[derive(Clone, Copy)]
pub(super) struct Fix {
    pub f: f64,
    pub dt: f64,
    pub start: isize,
    pub band: usize,
}
pub(super) struct Soft {
    pub values: [f64; 174],
    pub id: u64,
    pub conf: f64,
}
impl Soft {
    pub fn new(values: [f64; 174]) -> Option<Self> {
        if !values.iter().all(|x| x.is_finite()) {
            return None;
        }
        // Diagnostic ID only. Never used to decide equality.
        let id = values.iter().fold(0xcbf29ce484222325u64, |acc, x| {
            (acc ^ x.to_bits()).wrapping_mul(1099511628211)
        });
        let conf = values.iter().map(|v| v.abs()).sum::<f64>() / 174.;
        (conf > 0.).then_some(Self { values, id, conf })
    }
}
type PlusMetrics = Option<Box<[[f64; 174]; 5]>>;
pub(super) struct Target<'a> {
    pub version: u8,
    pub plus: plus::View,
    pub j: jtdx::Downconverter,
    bands: &'a [Band],
    pub pcm: &'a [f32],
    reuse: bool,
    fixes: HashMap<(u64, u64, Align), Fix>,
    plus_values: HashMap<(Front, u64, isize, usize), PlusMetrics>,
    envelopes: Option<VecDeque<Rc<Signal>>>,
    requests: usize,
    hits: usize,
    pub counters: [usize; 4],
}
impl<'a> Target<'a> {
    pub fn new(version: u8, pcm: &'a [f32], bands: &'a [Band], reuse: bool) -> Self {
        Self {
            version,
            plus: plus::View::new(pcm, false),
            j: jtdx::Downconverter::new(pcm),
            pcm,
            bands,
            reuse,
            fixes: HashMap::new(),
            plus_values: HashMap::new(),
            envelopes: None,
            requests: 0,
            hits: 0,
            counters: [0; 4],
        }
    }
    pub fn fix(&mut self, p: Peak, align: Align) -> Fix {
        let key = (p.f.to_bits(), p.dt.to_bits(), align);
        if let Some(x) = self.fixes.get(&key) {
            profile::hit(profile::Align);
            self.counters[1] += 1;
            return *x;
        }
        let _timer = profile::enter(profile::Align);
        self.counters[0] += 1;
        let c: Candidate = p.candidate();
        let (f, dt, start) = match align {
            Align::Local => {
                let x = &super::super::refined(&self.bands[c.band], &c)[0];
                (x.f, x.dt, ((x.dt + 0.5) * 200.).round() as isize)
            }
            Align::Plus => {
                let x = self.plus.align(p.f, p.dt);
                (x.f, x.time(), x.start)
            }
        };
        let fix = Fix {
            f,
            dt,
            start,
            band: c.band,
        };
        if self.reuse {
            self.fixes.insert(key, fix);
        }
        fix
    }
    pub fn receive(&mut self, x: Fix, front: Front) -> Signal {
        let _timer = profile::enter(profile::Down);
        match front {
            Front::Local => self.bands.down(self.version, x),
            Front::Plus => self.plus.down(self.version, x),
            Front::Jtdx => self.j.down(self.version, x),
        }
    }

    pub fn enable_cache(&mut self) {
        self.envelopes
            .get_or_insert_with(|| VecDeque::with_capacity(BAND_LIMIT));
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub fn reuse_stats(&self) -> [usize; 3] {
        [self.requests, self.hits, self.requests - self.hits]
    }
    // Only the Downconvert contract in front.rs can produce a cached band.
    // The JTDX native path retains its own high-sensitivity decision, and
    // neither its scratch output nor Plus's workspace is held by the cache.
    pub fn cached_receive(&mut self, x: Fix, front: Front) -> Rc<Signal> {
        self.requests += 1;
        if let Some(q) = &self.envelopes {
            if let Some(s) = q.iter().rev().find(|s| s.matches(self.version, front, x)) {
                profile::hit(profile::Down);
                self.hits += 1;
                return Rc::clone(s);
            }
        }
        let s = Rc::new(self.receive(x, front));
        if let Some(q) = &mut self.envelopes {
            if q.len() == BAND_LIMIT {
                q.pop_front();
            }
            q.push_back(Rc::clone(&s));
        }
        s
    }

    // Typed route supplied by the scheduler, not chosen by the mapper.
    pub fn soft(
        &mut self,
        p: Peak,
        x: Fix,
        front: Front,
        m: Map,
        tables: &super::components::Tables,
    ) -> Option<Soft> {
        if !(200.0..=3000.).contains(&x.f) || x.dt.abs() >= 3.5 {
            return None;
        }
        match m {
            Amp | Block | Phase | MaxLog => {
                let band = self.cached_receive(x, front);
                profile::measure(profile::Soft, || local(&band, m))
            }
            PlusA | PlusB | PlusC | PlusD | PlusE => {
                let idx = m as usize - PlusA as usize;
                let key = (
                    front,
                    x.f.to_bits(),
                    x.start,
                    if front == Front::Local { x.band } else { 0 },
                );
                if let Some(v) = self.plus_values.get(&key) {
                    profile::hit(profile::Soft);
                    self.counters[3] += 1;
                    return Soft::new(v.as_ref()?[idx]);
                }
                self.counters[2] += 1;
                let band = self.cached_receive(x, front);
                let _timer = profile::enter(profile::Soft);
                let v = band.for_plus(&mut self.plus);
                if self.reuse {
                    self.plus_values.insert(key, v.map(Box::new));
                }
                Soft::new(v?[idx])
            }
            _ => {
                let band = self.cached_receive(x, front);
                tables.select(m, p, self, &band)
            }
        }
    }
}
pub(super) fn local(s: &Signal, m: Map) -> Option<Soft> {
    if m == MaxLog {
        return Soft::new(RMS.run((s.iq.clone(), s.fix.start))?);
    }
    let band = s.for_local();
    let spec = band.spectra(0., s.fix.dt, 0.);
    local_from_spectrum(&spec, m)
}
pub(super) fn local_from_spectrum(spec: &Spectrum, m: Map) -> Option<Soft> {
    let index = match m {
        Amp => 0,
        Block => 1,
        Phase => 2,
        _ => return None,
    };
    Soft::new(SOFT.run((
        Spectrum {
            values: spec.values,
            observed: spec.observed,
        },
        index,
    ))?)
}
crate::foundation::wire::fields!(Spectrum, values, observed);
use crate::foundation::{Port, Registry};
const SOFT: Port<(Spectrum, usize), Option<[f64; 174]>> = Port::new("soft.graph");
const RMS: Port<(crate::decode::lib_jtdx::ft8_downsample::ComplexC, isize), Option<[f64; 174]>> =
    Port::new("soft.graph.maxlog");
pub(super) fn register(r: &mut Registry) {
    r.add(&RMS, "graph.rms.v1", |(iq, start)| mapper::rms(iq, *start));
    r.add(&SOFT, "graph.metrics.v1", |(spec, i)| {
        measure(spec, [Amp, Block, Phase][*i])
    });
}
fn measure(spec: &Spectrum, m: Map) -> Option<[f64; 174]> {
    let v = match m {
        Phase => coherent_metrics(spec),
        Amp | Block => metrics(
            spec,
            &MetricStats::new(spec),
            if m == Block { 3 } else { 1 },
            "amp",
        ),
        _ => return None,
    };
    v.try_into().ok()
}

#[cfg(test)]
mod stage22 {
    use super::*;
    use crate::decode::lib_jtdx::ft8_params::NMAX;

    const FIX: Fix = Fix {
        f: 1200.,
        dt: 0.,
        start: 100,
        band: 0,
    };

    #[test]
    fn cache_matches_every_coordinate_and_is_bounded_per_target() {
        let pcm = vec![0.; NMAX];
        let band = || Band {
            samples: vec![Default::default(); 4],
            center: 1200.,
            observed_end: 3,
        };
        let bands = [band(), band()];
        let mut t = Target::new(0, &pcm, &bands, true);
        let a = t.cached_receive(FIX, Front::Local);
        let b = t.cached_receive(FIX, Front::Local);
        assert!(!Rc::ptr_eq(&a, &b));
        assert_eq!(t.reuse_stats(), [2, 0, 2]);

        t.enable_cache();
        let saved = t.cached_receive(FIX, Front::Local);
        assert_eq!(saved.end, 3);
        assert!(!saved.matches(1, Front::Local, FIX));
        assert!(!saved.matches(0, Front::Plus, FIX));
        assert!(Rc::ptr_eq(&saved, &t.cached_receive(FIX, Front::Local)));
        for changed in [
            Fix {
                f: f64::from_bits(FIX.f.to_bits() + 1),
                ..FIX
            },
            Fix { dt: 0.0001, ..FIX },
            Fix { start: 101, ..FIX },
            Fix { band: 1, ..FIX },
        ] {
            assert!(!Rc::ptr_eq(
                &saved,
                &t.cached_receive(changed, Front::Local)
            ));
        }
        assert_eq!(t.reuse_stats(), [8, 1, 7]);
        for i in 1..=BAND_LIMIT {
            t.cached_receive(
                Fix {
                    f: FIX.f + i as f64,
                    ..FIX
                },
                Front::Local,
            );
        }
        assert_eq!(t.envelopes.as_ref().unwrap().len(), BAND_LIMIT);
        assert!(!Rc::ptr_eq(&saved, &t.cached_receive(FIX, Front::Local)));
        assert_eq!(t.counters, [0; 4]);
    }

    #[test]
    fn cached_iq_is_independent_of_mutable_native_workspaces() {
        let mut pcm = vec![0.; NMAX];
        pcm[1200] = 1.;
        let mut t = Target::new(1, &pcm, &[], true);
        t.enable_cache();
        for provider in [Front::Plus, Front::Jtdx] {
            let hit = t.cached_receive(FIX, provider);
            t.j.band(FIX.f, true);
            t.receive(Fix { f: 1800., ..FIX }, Front::Plus);
            let next = t.cached_receive(FIX, provider);
            let fresh = t.receive(FIX, provider);
            assert!(Rc::ptr_eq(&hit, &next));
            assert!(next.matches(1, provider, FIX));
            for (a, b) in [(&next.iq.re, &fresh.iq.re), (&next.iq.im, &fresh.iq.im)] {
                assert!(a
                    .iter()
                    .map(|v| v.to_bits())
                    .eq(b.iter().map(|v| v.to_bits())));
            }
        }
        assert_eq!(t.reuse_stats(), [4, 2, 2]);
    }
}
