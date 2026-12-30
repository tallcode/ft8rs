// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/mod.rs
//! Multi-pass FT8 receiver. Model, scratch audio and callsign context are
//! independent of every native session. Only Hybrid orders and publishes hits.
mod acquisition;
mod admission;
mod aligned;
pub(crate) mod bridge;
mod pipeline;
use admission::estimate_snr;
mod correction;
mod exchange;
use exchange::Bank;
mod focus;
#[path = "../../branches/hints.rs"]
mod hints;
mod history;
#[cfg(test)]
mod plugs;
mod recipe;
mod rounds;
mod soft;
mod tail;
pub(crate) use super::kit::read_model;
use super::kit::{screener, Ports, Resources};
pub(super) use recipe::OPTIONAL;
mod cancel;
mod fec;
mod memory;
mod peak;
mod recover;
mod repeat;
mod sic;
mod signal;
pub(crate) fn register(r: &mut crate::foundation::Registry) {
    signal::register(r);
    fec::register(r);
}
mod supplement;
mod targeted;

use super::{ghost, infer, model};
use crate::decode;
use crate::stream::{
    session::{StreamDecodeConfig, StreamDecodedMessage},
    SlotTimestamp,
};
use memory::{Memory, Observation};
use rayon::prelude::*;
use signal::{Peak, Search, FEATURES};
use std::{collections::HashSet, sync::Arc, time::Instant};

pub(super) struct Receiver {
    capture: Option<Box<hints::Capture>>,
    pub(super) dsp: Arc<rayon::ThreadPool>,
    model: Option<Arc<rten::Model>>,
    screen: Option<Arc<rten::Model>>,
    options: rten::RunOptions,
    memory: Memory,
    recipe: recipe::Recipe,
}

impl Receiver {
    pub(super) fn from_resources(r: &Resources) -> Self {
        let options = if r.model.is_some() {
            rten::RunOptions::default().with_thread_pool(Some(Arc::new(
                rten::ThreadPool::with_num_threads(r.workers),
            )))
        } else {
            rten::RunOptions::default()
        };
        Self {
            capture: None,
            dsp: r.dsp.clone(),
            model: r.model.clone(),
            screen: r.screen.clone(),
            options,
            memory: Memory::default(),
            recipe: recipe::Recipe::compile(Ports::default()),
        }
    }
    pub(super) fn update_screener(&mut self, r: &Resources) {
        self.screen = r.screen.clone();
    }
    pub(super) fn graphs(&self) -> (Arc<rten::Model>, Option<Arc<rten::Model>>) {
        (
            self.model.clone().expect("Gate inference enabled"),
            self.screen.clone(),
        )
    }
    pub(super) fn install(&mut self, ports: Ports) {
        self.recipe = recipe::Recipe::compile(ports);
        if !self.recipe.history {
            self.memory = Memory::default();
        }
    }
    pub(super) fn receive(
        &mut self,
        frame: super::lanes::Frame<'_>,
        mut emit: impl FnMut(StreamDecodedMessage, crate::lineage::Site),
    ) -> Result<(), String> {
        let _node = crate::foundation::enter("gate".into());
        let super::lanes::Frame {
            samples,
            config,
            time,
            deadline,
            ..
        } = frame;
        let mut audio = vec![0.; 180000];
        let n = samples.len().min(audio.len());
        audio[..n].copy_from_slice(&samples[..n]);
        if !audio.iter().all(|a| a.is_finite()) {
            return Ok(());
        }
        let mut job = Slot {
            dx: super::dx::Capture::new(super::mux::Source::Gate, frame),
            lineage_pass: None,
            sic_calls: 0,
            capture: self.capture.take(),
            net: self,
            config,
            deadline,
            hits: Vec::new(),
            trials: vec![],
            weak: Vec::new(),
            time,
            emit: &mut emit,
        };

        let pending = pipeline::run(&mut job, samples, audio)?;
        let captured = job.capture.take();
        drop(job);
        self.capture = captured;
        if let Some(pending) = pending {
            pending.commit(&mut self.memory, time);
        }
        Ok(())
    }
}

struct ReadOnly<'a> {
    memory: &'a Memory,
    time: &'a SlotTimestamp,
    config: &'a StreamDecodeConfig,
}
struct Slot<'a> {
    dx: Option<super::dx::Capture<'a>>,
    lineage_pass: Option<usize>,
    sic_calls: usize,
    capture: Option<Box<hints::Capture>>,
    net: &'a Receiver,
    config: &'a StreamDecodeConfig,
    deadline: Instant,
    hits: Vec<Observation>,
    trials: Vec<StreamDecodedMessage>,
    weak: Vec<Weak>,
    time: &'a SlotTimestamp,
    emit: &'a mut dyn FnMut(StreamDecodedMessage, crate::lineage::Site),
}
#[derive(Clone)]
struct Weak {
    sic_calls: usize,
    p: Peak,
    soft: Vec<f32>,
    ee: f32,
}
impl Slot<'_> {
    fn has_history(&self) -> bool {
        self.config.lft8apon
            && !self.config.lapcqonly
            && self.net.memory.trials(self.time).next().is_some()
    }

    fn active(&self) -> bool {
        Instant::now() < self.deadline
    }
}
