//! Named, in-process ports. Soft input carries no AP channel. The native
//! single-candidate adapter never enters this trait or its memo table.
#[cfg(any(test, feature = "receiver-lab"))]
use super::diagnostics::Calls;
use super::{
    super::{
        super::{MetricStats, Spectrum},
        demod as local,
    },
    demod::Soft,
    plugins::{self, Mapper},
    profile,
    views::admission::Client,
};
use crate::{
    data::Decoder,
    plan::{Adapter, Family, Metric, Plan, Prior, Route},
};
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::{json, Value};
use std::cell::Cell;
mod witness;
type Run = fn(&Port, Route, Decoder, &Soft) -> Option<Vec<u8>>;
pub(super) struct Port {
    pub plan: Plan,
    pub(super) client: Option<Client>,
    // A new generation is assigned by residual.rs for each private child.
    pub(super) residual: Option<u8>,
    run: Run,
    #[cfg(any(test, feature = "receiver-lab"))]
    calls: Calls,
    checked: Cell<u32>,
}
impl Port {
    pub fn new(plan: Plan) -> Self {
        let run: Run = match plan.fec.adapter {
            Adapter::Direct => |p, r, d, s| p.blind(r, d, s),
            Adapter::Witness => witness::run,
        };
        Self {
            plan,
            client: None,
            residual: None,
            run,
            #[cfg(any(test, feature = "receiver-lab"))]
            calls: Calls::default(),
            checked: Cell::new(0),
        }
    }
    /// Shared only for the two direct no-AP kernels. The witness,
    /// historical hypotheses and standalone tests retain their own scopes.
    pub(super) fn blind(&self, path: Route, d: Decoder, v: &Soft) -> Option<Vec<u8>> {
        #[cfg(any(test, feature = "receiver-lab"))]
        if self.plan.record_calls {
            if let Some(k) = d.external() {
                let _timer = profile::enter(profile::Fec);
                let (word, method) = crate::flow::decision(k, &v.values.map(|x| x as f32))?;
                self.calls.component(path, d, v.id, method, &word);
                return Some(word.to_vec());
            }
        }
        let Some(client) = self.client.as_ref().filter(|_| {
            self.plan.runtime.shared_fec
                && self.plan.fec.prior == Prior::None
                && self.plan.fec.adapter == Adapter::Direct
        }) else {
            return d.decode(v);
        };
        if (path == Route::Residual) != self.residual.is_some() {
            return d.direct(v);
        }
        let (out, hit) = client.blind(self.residual, d, v, || d.direct(v));
        if hit {
            profile::hit(profile::Fec)
        }
        out
    }

    pub fn decode(&self, path: Route, d: Decoder, v: &Soft) -> Option<Vec<u8>> {
        let word = (self.run)(self, path, d, v);
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            crate::capture::f64s(
                "graph_fec",
                &v.values,
                json!({"id":v.id,"path":path,"fec":d,"word":word,"residual":self.residual}),
            );
        }
        #[cfg(any(test, feature = "receiver-lab"))]
        if self.plan.record_calls {
            self.calls.record(path, d, v.id, word.as_deref())
        }
        word
    }
    pub fn single(&self, path: Route, v: &Soft) -> Option<Vec<u8>> {
        self.decode(path, self.plan.chain(path).one(), v)
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub fn snapshot(&self) -> Value {
        if !self.plan.record_calls && self.checked.get() == 0 {
            return Value::Null;
        }
        json!({"adapter":self.plan.fec.adapter,"checked":self.checked.get(),"calls":self.calls.snapshot()})
    }
}
impl Metric {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Amp => "Amp",
            Self::Double => "Double",
            Self::Triple => "Triple",
        }
    }
    pub(super) fn measure(self, s: &Spectrum, stats: Option<&MetricStats>) -> Option<Soft> {
        let frame = match self {
            Self::Amp => match stats {
                Some(stats) => local::amp_frame(s, stats),
                None => local::amp_frame(s, &MetricStats::new(s)),
            },
            Self::Double => local::block(s, 2),
            Self::Triple => local::block(s, 3),
        };
        Soft::new(frame.0)
    }
}
impl Family {
    pub(super) fn mapper(self) -> Mapper {
        match self {
            Self::Local => plugins::LOCAL,
            Self::Plus => plugins::PLUS,
            Self::Jtdx => plugins::JTDX,
            Self::Track => plugins::TRACK,
            Self::Multi => plugins::MULTI,
            Self::Blend => plugins::BLEND,
        }
    }
}
// The primary and residual scheduler may request a single metric from a
// registered family. Only the Cs/Csr family needs per-slot native tables.
use super::{demod::Target, front::Signal, native::Native, peaks::Peak};
use crate::data::Map;
pub(super) struct Tables {
    even: bool,
    native: std::cell::OnceCell<Native>,
}
impl Tables {
    pub fn new(even: bool) -> Self {
        Self {
            even,
            native: Default::default(),
        }
    }
    pub fn select(&self, metric: Map, p: Peak, t: &mut Target, band: &Signal) -> Option<Soft> {
        use Map::*;
        let (group, id) = match metric {
            CsA => (Family::Jtdx, "CsA"),
            CsB => (Family::Jtdx, "CsB"),
            CsC => (Family::Jtdx, "CsC"),
            CsD => (Family::Jtdx, "CsD"),
            CsrA => (Family::Jtdx, "CsrA"),
            CsrB => (Family::Jtdx, "CsrB"),
            CsrC => (Family::Jtdx, "CsrC"),
            CsrD => (Family::Jtdx, "CsrD"),
            Phase40 => (Family::Track, "phase40"),
            Phase16 => (Family::Track, "phase16"),
            Phase90 => (Family::Track, "phase90"),
            Double => (Family::Multi, "Double"),
            Triple => (Family::Multi, "Triple"),
            Robust => (Family::Blend, "Robust"),
            Blend => (Family::Blend, "Blend"),
            Amp | Block | Phase | MaxLog | PlusA | PlusB | PlusC | PlusD | PlusE => {
                unreachable!("native fast path in Target::soft")
            }
        };
        let native = (group == Family::Jtdx)
            .then(|| self.native.get_or_init(|| Native::new(self.even, None)));
        let mut values = None;
        group.mapper().apply(
            plugins::Input {
                band,
                peak: p,
                target: t,
                native,
            },
            |name, v| {
                if name == id {
                    values = Some(v);
                }
            },
        );
        values.expect("registered mapper omitted its declared metric")
    }
}
#[cfg(test)]
mod b8_ports {
    use super::*;

    #[test]
    fn arbitrary_kernel_receives_only_the_requested_soft_frame() {
        let mut port = Port::new(Plan::default());
        port.run = |p, r, d, v| {
            assert_eq!(r, Route::Early);
            assert_eq!(d, Decoder::Plus);
            assert_eq!(v.values, [1.; 174]);
            p.checked.set(p.checked.get() + 1);
            None
        };
        assert!(port
            .single(Route::Early, &Soft::new([1.; 174]).unwrap())
            .is_none());
        assert_eq!(port.checked.get(), 1);
    }
}
