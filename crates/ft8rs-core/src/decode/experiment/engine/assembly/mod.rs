//! FT8 lab only. Bind active producers, permitted consumers and timing before
//! any audio is opened. An edge means a required input, not a thread join.
//! Sources: ft8rs 7271a73 decode/hybrid/{mod,delivery}.rs and
//! decode/experiment/neural/mod.rs. No decoder internals or learned weights.
mod receive;
mod routes;
pub(crate) use receive::{A7Delivery, SicTarget, Tail};
mod passes;
pub(crate) use passes::{Pass, Passes};
mod candidates;
pub(crate) use candidates::Candidates;

use super::{Branches, Plan};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Routing {
    #[default]
    Detached,
    Unified,
    OnDemand,
}

/// B17. Native Plus owner only. The first three fields map directly to
/// StreamDecodeConfig (ft8rs 7271a73 stream/session.rs). The remaining
/// pair selects the same optional workspaces as the B16 stage adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct PlusStages {
    pub ap: bool,
    pub compatibility: bool,
    pub retry: bool,
    pub older: bool,
    pub repeat: bool,
}
impl Default for PlusStages {
    fn default() -> Self {
        Self {
            ap: true,
            compatibility: true,
            retry: true,
            older: true,
            repeat: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Runtime {
    pub tail: Tail,
    pub sic_target: SicTarget,
    pub a7_delivery: A7Delivery,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plus: Option<PlusStages>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<crate::native::Programs>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routes: Option<crate::flow::Routes>,
    pub stack: crate::decode::experiment::neural::Stack,
    pub lineage: bool,
    pub routing: Routing,
    pub shared_fec: bool,
    pub shared_fit: bool,
    pub stream_ms: Option<u64>,
    pub rten_threads: usize,
    pub early_delivery: bool,
    pub protect_tail: bool,
    pub native_a7: bool,
    pub reuse: bool,
    pub hints: bool,
    pub cross_fec: bool,
    pub pool: bool,
    pub v5: bool,
    pub reuse_v5: bool,
    pub reduce: bool,
    pub pool_limit: usize,
    pub pool_decoder: crate::data::Decoder,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            tail: Tail::default(),
            sic_target: SicTarget::default(),
            a7_delivery: A7Delivery::default(),
            plus: None,
            native: None,
            routes: None,
            stack: Default::default(),
            lineage: false,
            routing: Routing::Detached,
            shared_fec: false,
            shared_fit: false,
            stream_ms: None,
            rten_threads: 3,
            early_delivery: true,
            protect_tail: false,
            native_a7: true,
            reuse: false,
            hints: false,
            cross_fec: false,
            pool: false,
            v5: false,
            reuse_v5: false,
            reduce: false,
            pool_limit: 160,
            pool_decoder: crate::data::Decoder::Plus,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Task {
    Plus,
    Jtdx,
    Agc,
    Field,
    Exp,
    ExpTail,
    Sic,
    Acquisition,
    Graph,
    Residual,
    Observer,
    Neural,
    HintRetry,
    CrossFec,
    Unified,
    SoftV5,
    Routes,
}
use Task::*;

const TASKS: [Task; 17] = [
    Plus,
    Jtdx,
    Agc,
    Field,
    Exp,
    ExpTail,
    Sic,
    Acquisition,
    Graph,
    Residual,
    Observer,
    Neural,
    HintRetry,
    CrossFec,
    Unified,
    SoftV5,
    Routes,
];

impl Task {
    fn inputs(self) -> &'static [Task] {
        match self {
            Sic => &[Plus, Jtdx],
            Exp => &[Plus],
            ExpTail => &[Exp],
            Residual => &[Graph, Plus],
            Graph | Observer | Unified => &[Acquisition],
            SoftV5 | Routes => &[Unified],
            HintRetry | CrossFec => &[Graph, Neural],
            // These receive samples directly. Field uses prior slots only.
            Plus | Jtdx | Agc | Field | Acquisition | Neural => &[],
        }
    }

    fn phases(self) -> &'static [&'static str] {
        match self {
            Plus => &["n41", "n47", "n50"],
            _ => &["n50"],
        }
    }
}

/// Immutable per-receiver selection. Contains no sessions, call memory or
/// slot-local data. Only native Plus/JTDX producers may feed the seed bus.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Execution {
    pub branches: Branches,
    pub runtime: Runtime,
    pub deadline_ms: u64,
    pub nn_ms: u64,
    observer: bool,
    neural: bool,
}

impl Plan {
    pub(crate) fn execution(&self) -> Result<Execution, String> {
        let e = Execution {
            branches: self.branches,
            runtime: self.runtime,
            deadline_ms: self.deadline_ms,
            nn_ms: 5000,
            observer: self.observer,
            neural: self.neural.is_some(),
        };
        if let Some(programs) = e.runtime.native {
            programs.validate(&e)?;
        }
        // The isolated no-Plus control has no consumer of native callbacks.
        // SIC, Exp and Residual are rejected by Task::inputs below. Field
        // also consumes native observations when ordinary JTDX is active.
        if !e.enabled(Plus) && (e.enabled(Field) || e.runtime.native_a7 || e.runtime.plus.is_some())
        {
            return Err(
                "no Plus owner: disable Field, native A7 exchange and Plus settings".into(),
            );
        }
        if !(1..=15000).contains(&e.deadline_ms) {
            return Err("invalid candidate deadline".into());
        }
        // RTen delegates to Rayon. Zero selects its environment default and
        // counts beyond the pool limit are silently clamped by the backend.
        let max_workers = rayon::max_num_threads();
        if !(1..=max_workers).contains(&e.runtime.rten_threads) {
            return Err(format!("runtime.rten_threads must be in 1..={max_workers}"));
        }
        let r = e.runtime;
        r.stack
            .validate(e.neural, r.hints || r.cross_fec || r.reuse_v5)?;
        r.stack.validate_sources(self)?;
        if let Some(routes) = r.routes {
            routes.validate(self)?;
        }
        if r.lineage && (!e.neural || r.hints || r.cross_fec) {
            return Err("neural lineage needs an unmodified NN output stream".into());
        }
        if r.routing != Routing::Detached && !r.pool {
            return Err("shared candidate routing requires the pool".into());
        }
        if r.routing == Routing::OnDemand && !r.v5 {
            return Err("on-demand dispatch requires v5".into());
        }
        if (r.shared_fec || r.shared_fit) && !e.enabled(Acquisition) {
            return Err("slot services need an active candidate producer".into());
        }
        if r.stream_ms
            .is_some_and(|ms| ms > e.nn_ms || !e.early_delivery())
        {
            return Err("bounded publication needs streaming NN and a valid interval".into());
        }
        if e.runtime.pool && (e.runtime.hints || e.runtime.cross_fec) {
            return Err("pool has its own neural observation port".into());
        }
        if e.runtime.reuse_v5 && !(e.runtime.v5 && e.neural) {
            return Err("cached v5 requires both live NN and v5".into());
        }
        if e.runtime.reduce && !e.enabled(Graph) {
            return Err("graph reuse requires Graph".into());
        }
        if !(1..=1024).contains(&e.runtime.pool_limit) {
            return Err("invalid unified work limit".into());
        }
        if e.runtime.hints && e.runtime.cross_fec {
            return Err("choose one NN coordinate consumer: hints or cross_fec".into());
        }
        if e.runtime.protect_tail && !e.runtime.early_delivery {
            return Err("protect_tail requires early_delivery".into());
        }
        for task in TASKS.into_iter().filter(|&t| e.enabled(t)) {
            for &input in task.inputs() {
                if !e.enabled(input) {
                    return Err(format!("{task:?} requires {input:?}"));
                }
            }
        }
        Ok(e)
    }
}

impl Execution {
    pub(crate) fn enabled(&self, task: Task) -> bool {
        let b = self.branches;
        match task {
            Plus => b.plus,
            Jtdx => b.jtdx,
            Agc => b.agc,
            Field => b.field,
            Exp => b.exp,
            ExpTail => b.exp && self.runtime.tail.switches().contains(&true),
            Sic => b.sic,
            Acquisition => b.graph || self.runtime.pool,
            Graph => b.graph,
            Residual => b.residual,
            Observer => self.observer,
            Neural => self.neural,
            HintRetry => self.runtime.hints,
            CrossFec => self.runtime.cross_fec,
            Unified => self.runtime.pool,
            SoftV5 => self.runtime.v5,
            Routes => self.runtime.routes.is_some(),
        }
    }

    pub(crate) fn plus_stages(&self) -> Option<PlusStages> {
        self.enabled(Plus)
            .then(|| self.lane(Task::Plus).plus_flags())
    }

    pub(crate) fn native_a7(&self) -> bool {
        self.runtime.native_a7 && self.enabled(Plus) && (self.enabled(Jtdx) || self.enabled(Agc))
    }
    pub(crate) fn native_exchange(&self) -> bool {
        self.native_a7()
            || self.enabled(Sic)
            || self.enabled(Exp)
            || self.enabled(Residual)
            || (self.enabled(Field) && self.enabled(Jtdx))
    }

    pub(crate) fn hints_to_nn(&self) -> bool {
        self.enabled(HintRetry) || self.enabled(CrossFec)
    }

    pub(crate) fn early_delivery(&self) -> bool {
        self.enabled(Neural) && self.runtime.early_delivery
    }

    /// A priority lease only delays NN publication. Ordinary callbacks never
    /// wait for a seal, a tail task, a supplement or another ordinary worker.
    pub(crate) fn holds_priority(&self, task: Task) -> bool {
        self.early_delivery()
            && self.enabled(task)
            && match task {
                Plus | Jtdx | Agc | Field | Exp => true,
                Graph | Residual | Sic | ExpTail => self.runtime.protect_tail,
                Acquisition | Observer | Neural | HintRetry | CrossFec | Unified | SoftV5
                | Routes => false,
            }
    }

    pub(crate) fn resets_on_gap(&self, task: Task) -> bool {
        self.enabled(task) && matches!(task, Plus | Jtdx | Agc | Field | Neural)
    }

    pub(crate) fn may_seed(&self, task: Task) -> bool {
        self.enabled(task) && matches!(task, Plus | Jtdx)
    }

    pub(crate) fn may_publish(&self, task: Task) -> bool {
        self.enabled(task)
            && match task {
                Acquisition | Observer | CrossFec | Unified => false,
                Routes => self.runtime.routes.is_some_and(|r| r.publishes()),
                _ => true,
            }
    }

    // Elapsed from N50. Child tasks reuse the parent's absolute deadline,
    // never a fresh allowance. SIC tests admission only, not completion.
    pub(crate) fn budget_ms(&self, task: Task) -> Option<u64> {
        if !self.enabled(task) {
            return None;
        }
        match task {
            Plus | Jtdx | Agc | Observer => None,
            Acquisition if self.enabled(Unified) => Some(self.nn_ms),
            Acquisition | Graph | Residual => Some(self.deadline_ms),
            Sic => Some(3000),
            Field | Exp | ExpTail => Some(10000),
            Neural | HintRetry | CrossFec | Unified | SoftV5 | Routes => Some(self.nn_ms),
        }
    }

    pub(super) fn topology(&self) -> Value {
        let tasks: Vec<_> = TASKS
            .into_iter()
            .filter(|&t| self.enabled(t))
            .map(|task| {
                json!({
                    "task":task, "phases":task.phases(), "requires":self.inputs(task),
                    "reset_on_gap":self.resets_on_gap(task),
                    "holds_priority":self.holds_priority(task),
                    "budget_ms":self.budget_ms(task),
                    "budget_kind":match task {
                        Sic => "admission",
                        Plus | Jtdx | Agc => "native",
                        Observer => "nonblocking",
                        _ => "shared_n50_deadline",
                    },
                    "may_publish":self.may_publish(task),
                    "native_seed_source":self.may_seed(task),
                })
            })
            .collect();
        json!({"tail":self.enabled(Exp).then_some(self.runtime.tail),"sic_target":self.enabled(Sic).then_some(self.runtime.sic_target),"a7_delivery":self.enabled(Jtdx).then_some(self.runtime.a7_delivery),"routing":self.runtime.routing, "lineage":self.runtime.lineage, "share_fec":self.runtime.shared_fec, "share_fit":self.runtime.shared_fit, "publish_after_ms":self.runtime.stream_ms,"tasks":tasks,"routes":self.routes(),"native_a7":self.native_a7(), "native_exchange":self.native_exchange(),
            "early_delivery":self.early_delivery(),"hints_to_nn":self.hints_to_nn()})
    }
}
