//! B13 experiment. Private adapters retain the original source module access
//! required by Plus and Hybrid (see stages.rs and partners/mod.rs).
//! Only native N41 and N50 callbacks enter the peer/seed exchange.
#[path = "../branches/coordinates.rs"]
mod coordinates;
#[path = "../delivery/mod.rs"]
mod delivery;
#[path = "../branches/neural.rs"]
mod neural;
#[path = "../pool/mod.rs"]
pub(crate) mod pool;
// Isolated replay tools bind a single immutable model per process.
// Live streams always take their model from StreamDecodeConfig.
static REPLAY_MODEL: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
pub(crate) fn bind_replay_model(path: &std::path::Path) -> Result<(), String> {
    if path.as_os_str().is_empty() || REPLAY_MODEL.get_or_init(|| path.to_owned()) != path {
        return Err("invalid or conflicting replay weights".into());
    }
    Ok(())
}
pub(crate) fn model_path() -> std::path::PathBuf {
    REPLAY_MODEL.get().cloned().unwrap_or_default()
}
pub(crate) use coordinates::Coordinates;
#[path = "../runtime/mod.rs"]
pub(crate) mod runtime;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
#[path = "../branches/supplement.rs"]
pub(crate) mod supplement;
use crate::decode::experiment::receiver::route_b::graph::{self, Frame};
use crate::{
    decode::{
        hybrid::partners::{Notice, Partners},
        lib_wsjtx_plus::session::stages::History,
    },
    ms,
    plan::{Execution, Plan, Task},
    Event, SlotTimestamp, StreamDecodeConfig,
};
mod progressive;
pub(crate) use progressive::Progress;
mod cycle;
mod native;
mod program;
mod window;
use delivery::Gate;
use runtime::Timeline;
use serde_json::json;
use std::{sync::mpsc, thread, time::Instant};
pub(crate) use supplement::{CandidateHint, Supplement};

pub(crate) struct Hybrid {
    native_audio: Option<Vec<f32>>,
    settings: StreamDecodeConfig,
    pub(crate) prefix: Option<Progress>,
    program: program::Program,
    period: u64,
    timeline: Timeline,
    stages: Option<History>,
    partners: Option<Partners>,
    supplement: Option<Supplement>,
    screener: Option<Arc<AtomicBool>>,
    models: pool::Models,
    resume: Option<Box<window::Loaded>>,
}

fn plus_owner(e: Execution) -> Option<History> {
    e.plus_stages()
        .map(|s| History::configured(s, e.lane(Task::Plus)))
}
impl Hybrid {
    pub(crate) fn new(plan: Plan) -> Self {
        Self::configured(plan, &StreamDecodeConfig::default())
    }
    pub(crate) fn configured(plan: Plan, config: &StreamDecodeConfig) -> Self {
        let program = program::Program::compile(plan);
        let execution = program.execution;
        let mut session = Self {
            settings: config.clone(),
            prefix: None,
            native_audio: None,
            program,
            period: 0,
            timeline: Timeline::default(),
            stages: execution
                .plus_stages()
                .map(|s| History::for_stream(s, execution.lane(Task::Plus), config)),
            partners: Partners::for_stream(plan, config),
            supplement: None,
            screener: None,
            models: pool::Models::default(),
            resume: None,
        };
        if execution.enabled(Task::Neural) {
            let screen = Arc::new(AtomicBool::new(false));
            session.register_supplement(neural::for_stream(config.clone(), screen.clone(), plan));
            session.screener = Some(screen);
        }
        session
    }

    // The factory creates its private session inside the N50 worker. No DSP,
    // weights or scratch state are allocated for an absent branch.
    pub(crate) fn register_supplement(&mut self, branch: Supplement) -> runtime::Cancellation {
        assert!(self.supplement.is_none(), "supplement already configured");
        let handle = runtime::cancellation(&branch);
        self.supplement = Some(branch);
        handle
    }

    fn open_slot(&mut self, utc: &SlotTimestamp) -> bool {
        let reset = self.timeline.open(utc);
        if reset {
            self.stages = self.program.execution.plus_stages().map(|s| {
                History::for_stream(s, self.program.execution.lane(Task::Plus), &self.settings)
            });
            self.partners = Partners::for_stream(self.program.plan, &self.settings);
            if let Some(branch) = &mut self.supplement {
                branch.reset();
            }
        }
        reset
    }

    pub(crate) fn run(
        &mut self,
        utc: &SlotTimestamp,
        audio: &[f32],
        on_event: impl FnMut(Event),
    ) -> (f64, f64, f64, serde_json::Value) {
        assert_eq!(audio.len(), 180_000);
        let reset = if let Some(ref p) = self.prefix {
            p.reset
        } else {
            self.open_slot(utc)
        };
        self.period += 1;
        let schedule = self
            .prefix
            .as_ref()
            .map(|p| p.schedule.clone())
            .unwrap_or_default();
        let lane = self.program.execution.lane(Task::Plus);
        if self.stages.is_some() && !lane.enabled(crate::native::Stage::History) {
            self.stages = self.program.execution.plus_stages().map(|s| {
                History::for_stream(s, self.program.execution.lane(Task::Plus), &self.settings)
            });
        }
        let mut outcome = self.receive(utc, audio, on_event, &schedule);
        // Only the typed native exchange can produce an A7 commit.
        if let Some(snapshot) = self.partners.as_mut().and_then(Partners::take_snapshot) {
            schedule.drive(lane, crate::native::Stage::Peer, || {
                lane.run(crate::native::Stage::Peer, || {
                    self.stages
                        .as_mut()
                        .expect("native evidence requires Plus")
                        .commit_native(utc, snapshot)
                })
            });
        }
        #[cfg(any(test, feature = "receiver-lab"))]
        {
            outcome.stats["native"] = schedule.stats();
        }
        outcome.stats["history_reset"] = json!(reset);
        outcome.stats["period"] = json!(self.period);
        outcome.stats["nn_screener"] = json!(self
            .screener
            .as_ref()
            .is_some_and(|s| s.load(Ordering::Acquire)));
        outcome.finish()
    }
}
#[cfg(test)]
mod tests;
