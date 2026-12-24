//! Resolve external names, dependencies, and bounds before opening
//! audio or creating a session. No lookup by experiment number in the receiver.
#[path = "../assembly/mod.rs"]
mod assembly;
use crate::data::*;
pub(crate) use assembly::{
    A7Delivery, Candidates, Execution, Pass, Passes, PlusStages, Routing, Runtime, SicTarget, Task,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug)]
pub(crate) struct List<T, const N: usize>([Option<T>; N]);
impl<T: Copy, const N: usize> List<T, N> {
    pub(crate) fn iter(self) -> impl Iterator<Item = T> {
        self.0.into_iter().flatten()
    }
    pub(crate) fn one(self) -> T {
        self.0[0].expect("validated nonempty binding")
    }
}
impl<T: Copy + Serialize, const N: usize> Serialize for List<T, N> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.iter())
    }
}
impl<'de, T: Copy + PartialEq + Deserialize<'de>, const N: usize> Deserialize<'de> for List<T, N> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let v = Vec::<T>::deserialize(d)?;
        if v.is_empty() || v.len() > N {
            return Err(D::Error::custom(format!("expected 1..={N} entries")));
        }
        let mut out = [None; N];
        for (i, x) in v.into_iter().enumerate() {
            if out.contains(&Some(x)) {
                return Err(D::Error::custom("duplicate binding"));
            }
            out[i] = Some(x);
        }
        Ok(Self(out))
    }
}
macro_rules! record {
    ($name:ident {$($field:ident:$ty:ty),+ $(,)?})=>{
        #[derive(Debug,Copy,Clone,Serialize,Deserialize)]
        #[serde(deny_unknown_fields)]
        pub(crate) struct $name {$(pub(crate) $field:$ty),+}
    };
}
macro_rules! choices {
    ($name:ident {$($tag:ident),+})=>{
        #[derive(Debug,Clone,Copy,PartialEq,Eq,Serialize,Deserialize)]
        #[serde(rename_all="snake_case")]
        pub(crate) enum $name {$($tag),+}
    };
}
choices!(Sync {
    B,
    Plus,
    Jtdx,
    Agc,
    Exp
});
impl Sync {
    pub fn id(self) -> &'static str {
        match self {
            Self::B => "b",
            Self::Plus => "plus",
            Self::Jtdx => "jtdx",
            Self::Agc => "agc",
            Self::Exp => "exp",
        }
    }
}
choices!(Adapter { Direct, Witness });
choices!(Prior { None, History });
choices!(Family {
    Local,
    Plus,
    Jtdx,
    Track,
    Multi,
    Blend
});
choices!(Metric {
    Amp,
    Double,
    Triple
});
choices!(Route {
    Primary,
    Residual,
    Recovery,
    Refit,
    Early,
    Search,
    Locate,
    Offset
});
pub(crate) const ROUTES: [Route; 8] = [
    Route::Primary,
    Route::Residual,
    Route::Recovery,
    Route::Refit,
    Route::Early,
    Route::Search,
    Route::Locate,
    Route::Offset,
];
pub(crate) type Chain = List<Decoder, { Decoder::COUNT }>;
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Binding {
    Calls(Chain),
    Link(Route),
}
record!(Fec {
    adapter: Adapter,
    prior: Prior,
    primary: Binding,
    residual: Binding,
    recovery: Binding,
    refit: Binding,
    early: Binding,
    search: Binding,
    locate: Binding,
    offset: Binding
});
impl Fec {
    fn resolve(self, mut role: Route) -> Result<Chain, String> {
        use Route::*;
        let mut seen = 0u16;
        loop {
            let mask = 1 << role as usize;
            if seen & mask != 0 {
                return Err(format!("FEC dependency cycle at {role:?}"));
            }
            seen |= mask;
            let spec = match role {
                Primary => self.primary,
                Residual => self.residual,
                Recovery => self.recovery,
                Refit => self.refit,
                Early => self.early,
                Search => self.search,
                Locate => self.locate,
                Offset => self.offset,
            };
            match spec {
                Binding::Calls(v) => return Ok(v),
                Binding::Link(next) => role = next,
            }
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Recipe(pub Align, pub Front, pub Map, pub bool);
record!(Lead {
    b: Recipe,
    plus: Recipe,
    jtdx: Recipe,
    agc: Recipe,
    exp: Recipe
});
record!(Budget {
    groups: usize,
    calls: usize
});
record!(Schedule {lead:Lead,retry:List<Recipe,16>,alternate:Option<Recipe>,main:Budget,residual:Budget});
record!(Branches {
    plus: bool,
    jtdx: bool,
    agc: bool,
    sic: bool,
    graph: bool,
    exp: bool,
    field: bool,
    residual: bool
});
record!(Early {enabled:bool,skip_displayed:bool,peaks:usize,depth:usize,second:Option<Metric>});
record!(Recovery {native:bool,refit:bool,refine:Refine,front:Front,mappers:List<Family,6>,adaptive:bool,alternate:Option<Family>,reacquire:List<Metric,3>,retry:List<Family,5>});
record!(Search {enabled:bool,positions:bool,adaptive_offsets:bool,follow:List<Family,3>,multi_limit:usize,track_limit:usize,blend_limit:usize});
choices!(Neural { V5 });
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    pub branches: Branches,
    #[serde(default)]
    pub runtime: Runtime,
    #[serde(default)]
    pub passes: Option<Passes>,
    pub observer: bool,
    #[serde(default)]
    pub neural: Option<Neural>,
    pub cache: bool,
    pub deadline_ms: u64,
    pub sync: List<Sync, 5>,
    pub residual_sync: List<Sync, 3>,
    pub schedule: Schedule,
    pub early: Early,
    pub recovery: Recovery,
    pub search: Search,
    pub fec: Fec,
    pub record_calls: bool,
    #[serde(skip)]
    compiled: [Option<Chain>; 8],
}
impl Plan {
    pub(crate) fn load(path: &str) -> Result<Self, String> {
        Self::parse(&std::fs::read_to_string(path).map_err(|e| format!("{path} {e}"))?)
    }
    pub(crate) fn parse(s: &str) -> Result<Self, String> {
        let mut p: Self = serde_json::from_str(s).map_err(|e| e.to_string())?;
        p.execution()?;
        p.candidate_passes()?;
        if p.fec.prior != Prior::None {
            return Err("blind FEC cannot consume AP/history".into());
        }
        if p.branches.graph
            && (p.search.enabled || p.search.positions || p.early.enabled)
            && !p.sync.iter().any(|s| s == Sync::B)
        {
            return Err("local peak search requires b synchronization".into());
        }
        if p.residual_sync
            .iter()
            .any(|s| matches!(s, Sync::Agc | Sync::Exp))
        {
            return Err("residual view cannot inherit AGC or clean input".into());
        }
        if p.recovery.refit && !p.recovery.native {
            return Err("refit requires native candidate words".into());
        }
        if p.recovery.retry.iter().any(|f| f == Family::Jtdx) {
            return Err("no native JTDX tables on a fresh fit".into());
        }
        if p.search
            .follow
            .iter()
            .any(|f| !matches!(f, Family::Multi | Family::Track | Family::Blend))
        {
            return Err("follow requires a ranked multi, track or blend family".into());
        }
        if p.early.second == Some(Metric::Amp) {
            return Err("early already ranks amplitude".into());
        }
        if p.schedule.alternate.is_some_and(|r| r.3) {
            return Err("alternate peak needs original target".into());
        }
        if p.early.peaks > 96
            || p.early.depth > 4
            || p.early.enabled && (p.early.peaks == 0 || p.early.depth == 0)
        {
            return Err("invalid early budget".into());
        }
        for limit in [p.schedule.main, p.schedule.residual] {
            if limit.groups == 0 || limit.groups > 4096 || limit.calls == 0 || limit.calls > 65536 {
                return Err("invalid group or FEC budget".into());
            }
        }
        for route in ROUTES {
            let chain = p.fec.resolve(route)?;
            if matches!(
                route,
                Route::Early | Route::Search | Route::Locate | Route::Offset
            ) && chain.iter().count() != 1
            {
                return Err(format!("{route:?} requires one blind kernel"));
            }
            p.compiled[route as usize] = Some(chain);
        }
        Ok(p)
    }
    pub fn chain(&self, route: Route) -> Chain {
        self.compiled[route as usize].expect("resolved before execution")
    }
    pub fn topology(&self) -> Value {
        let mut kernels = json!({});
        for route in ROUTES {
            kernels[serde_json::to_value(route).unwrap().as_str().unwrap()] =
                json!(self.chain(route));
        }
        let e = self.execution().expect("validated plan");
        let c: Candidates = self.candidates();
        let r = &self.runtime;
        let ext =
            |s: Option<crate::flow::Spec>| s.is_some_and(|flow| flow.fec.external().is_some());
        let ldpc = (self.branches.graph
            && ROUTES
                .iter()
                .any(|key| self.chain(*key).iter().any(|d| d.external().is_some())))
            || (r.v5 && r.pool_decoder.external().is_some())
            || (self.neural.is_some()
                && ((r.stack.has_gate() && ext(r.stack.gate.flow))
                    || (r.stack.has_reference() && ext(r.stack.reference.flow))))
            || r.routes.is_some_and(|routes| routes.uses_ldpc());
        let xgb = r.routes.is_some_and(|routes| routes.uses_xgb());
        json!({
            "plan":self, "candidate_passes":self.candidate_passes().unwrap(), "execution":e.topology(), "bound_fec":kernels,
            "views":{"original":0,"agc":1,"clean":2,"residual":[3,4]},
            "candidates":{
                "primary":c.primary().collect::<Vec<_>>(),
                "residual":c.residual().collect::<Vec<_>>(),
                "agc_target":c.agc_target(),
                "neural_raw": if e.enabled(Task::Neural) && r.pool { r.stack.raw_sources().collect::<Vec<_>>() } else { vec![] },
                "gate_aligned":e.enabled(Task::Neural) && r.pool && r.stack.has_gate()
            },
            "native_owner":e.plus_stages().map(|_|"Plus N41/N47/N50"),
            "plus_stages":e.plus_stages(), "native_programs":e.native_description(),
            "candidate_gate":["protocol","raw_waveform"],
            "candidate_history":false, "candidate_seeds":false,
            "residual_input":"sealed native Regular",
            "extra_publish":if !e.enabled(Task::Neural) {
                "disabled"
            } else if e.early_delivery() {
                "after priority release"
            } else {
                "after base delivery"
            },
            "nn":e.enabled(Task::Neural), "hints_to_nn":e.hints_to_nn(),
            "ft8_ldpc":ldpc, "xgboost":xgb,"nn_components":self.runtime.stack.describe(),
        })
    }
}
impl Default for Plan {
    fn default() -> Self {
        Self::parse(include_str!("../configs/receiver.json")).unwrap()
    }
}
