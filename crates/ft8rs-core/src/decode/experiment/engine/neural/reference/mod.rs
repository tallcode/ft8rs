//! B15 Reference state and kernel bindings. Adapted from B14 and ft8rs 7271a73
//! decode/experiment/neural/reference/mod.rs and B13 detail instrumentation.
//! Only read-only weights and a DSP pool come from shared Resources.
//! A recipe has no permission to write outside this branch.
mod admission;
pub(crate) mod bridge;
mod candidates;
mod demod;
mod display;
mod fec;
mod frame;
mod history;
mod noise;
mod pass;
mod post;
mod recipe;
mod retry;
mod sic;
mod signal;

use super::{channel, ghost, hypotheses as repeat, kit::Ports};
use crate::{
    decode::{genft8::get_ft8_tones_from_codeword, packjt77::unpack77},
    stream::{
        session::{StreamDecodeConfig, StreamDecodedMessage},
        SlotTimestamp,
    },
};
use admission::Hit;
use channel::Word;
use demod::Trial;
use frame::Frame;
use history::{History, Weak};
use rayon::prelude::*;
use recipe::Recipe;
pub(super) use recipe::OPTIONAL;
use signal::{Features, Peak, Search, FEATURES};
use std::{collections::HashMap, sync::Arc, time::Instant};

type Cell = (i32, i32, bool);
type CandidateKey = (Cell, usize);
type Publish<'a> = dyn FnMut(StreamDecodedMessage, crate::lineage::Site) + 'a;

pub(super) struct Receiver {
    net: Engine,
    display: display::Display,
    history: Vec<History>,
}

/// No writable cross-slot state or callback is visible to DSP, SIC or FEC jobs.
struct Engine {
    model: Option<Arc<rten::Model>>,
    screen: Option<Arc<rten::Model>>,
    options: rten::RunOptions,
    dsp: Arc<rayon::ThreadPool>,
    recipe: Recipe,
}

impl Receiver {
    pub(super) fn from_resources(r: &super::kit::Resources) -> Option<Self> {
        let model = r.model.clone();
        if r.model.is_some() && r.screen.is_none() {
            return None;
        }
        let screen = r.screen.clone();
        let options = if r.model.is_some() {
            rten::RunOptions::default().with_thread_pool(Some(Arc::new(
                rten::ThreadPool::with_num_threads(r.workers),
            )))
        } else {
            rten::RunOptions::default()
        };
        Some(Self {
            net: Engine {
                model,
                options,
                screen,
                dsp: r.dsp.clone(),
                recipe: Recipe::bind(Ports::default()),
            },
            display: Default::default(),
            history: vec![],
        })
    }

    pub(super) fn install(&mut self, ports: Ports) {
        self.net.recipe = Recipe::bind(ports);
    }

    pub(super) fn receive(
        &mut self,
        samples: &[f32],
        config: &StreamDecodeConfig,
        time: &SlotTimestamp,
        deadline: Instant,
        mut emit: impl FnMut(StreamDecodedMessage, crate::lineage::Site),
    ) -> Result<(), String> {
        let _node = crate::foundation::enter("reference".into());
        let plan = &self.net.recipe;
        let frame = Frame::open(&self.net, &self.history, samples, config, time, deadline);
        // B33: publish real Reference peaks to R9, with no neural passes.
        if self.net.model.is_none() {
            let _scan = plan.ports.span("reference.b34_search_only");
            let mut frame = frame;
            let _ = frame.select(0, &[]);
            return Ok(());
        }
        let (hits, failed) = plan.run(frame, &mut self.display, &mut emit)?;
        let _phase = plan.ports.span("reference.commit");
        // Frozen observations are committed only after retry returned cleanly.
        if let Some(history) = plan.history {
            (history.commit)(
                &mut self.history,
                History {
                    time: time.clone(),
                    hits,
                    failed,
                },
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod plugs;

#[cfg(any(test, feature = "receiver-lab"))]
mod checkpoint;
const NORMALIZE: crate::foundation::Port<Vec<f32>, (Vec<f64>, f64)> =
    crate::foundation::Port::new("audio.reference");
pub(crate) fn register(r: &mut crate::foundation::Registry) {
    r.add(&NORMALIZE, "reference.normalize.v1", |samples| {
        frame::kernel(samples)
    });
    signal::register(r);
    fec::admit::register(r);
}
