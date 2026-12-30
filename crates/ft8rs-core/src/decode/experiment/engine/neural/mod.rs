//! B14 FT8 neural branch. Source ft8rs 7271a73 neural/mod.rs + B13 detail.
//! The four read-only numerical libraries are compiled directly from ft8rs.
//! Mutable state belongs to the two independent assemblies.
mod dx;
pub(crate) mod gate;
pub(crate) mod kit;
mod lanes;
mod mux;
pub(crate) mod reference;
mod signal;
use kit::{infer, Ports, Resources};
pub(crate) use kit::{read_model, Clock, Stack};
use signal::ghost;
pub(crate) mod channel;
mod hypotheses;
mod model;
mod shared;
use crate::stream::{
    session::{StreamDecodeConfig, StreamDecodedMessage},
    SlotTimestamp,
};
use std::{
    borrow::Cow,
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};
// Sound cards deliver whole blocks. A valid N50 window can end on either
// side of 15 s. Never pad or truncate the audio used by native receivers.
fn full_slot(samples: &[f32]) -> Option<Cow<'_, [f32]>> {
    const SLOT: usize = 15 * 12_000;
    if samples.len() < 172_800 {
        return None;
    }
    if samples.len() >= SLOT {
        return Some(Cow::Borrowed(&samples[..SLOT]));
    }
    let mut padded = vec![0.; SLOT];
    padded[..samples.len()].copy_from_slice(samples);
    Some(Cow::Owned(padded))
}

pub(crate) struct Receiver {
    assets: Resources,
    pub(crate) exchange: Option<std::sync::Arc<crate::flow::Exchange>>,
    stack: Stack,
    gate: Option<gate::Receiver>,
    reference: Option<reference::Receiver>,
}
impl Receiver {
    #[cfg(feature = "receiver-lab")]
    #[expect(dead_code, reason = "adapter for archived receiver comparisons")]
    pub(crate) fn load(path: &Path) -> Result<Self, String> {
        Self::assemble(path, 3, Stack::default())
    }
    pub(crate) fn assemble(path: &Path, workers: usize, stack: Stack) -> Result<Self, String> {
        stack.validate(true, false)?;
        let assets = Resources::load(path, workers)?;
        let gate = stack
            .has_gate()
            .then(|| gate::Receiver::from_resources(&assets));
        let reference = if stack.has_reference() {
            reference::Receiver::from_resources(&assets)
        } else {
            None
        };
        if gate.is_none() && reference.is_none() {
            return Err("reference requires screener.onnx".into());
        }
        Ok(Self {
            assets,
            exchange: None,
            stack,
            gate,
            reference,
        })
    }
    pub(crate) fn has_screener(&self) -> bool {
        self.assets.screen.is_some()
    }
    fn repair(&mut self, config: &StreamDecodeConfig) {
        if self.assets.model.is_none() || self.assets.screen.is_some() {
            return;
        }
        let Some(file) = config.hybrid_nn_model.as_deref() else {
            return;
        };
        self.assets.screen = kit::screener(file).map(std::sync::Arc::new);
        if self.assets.screen.is_none() {
            return;
        }
        if let Some(g) = &mut self.gate {
            g.update_screener(&self.assets);
        }
        if self.stack.has_reference() {
            self.reference = reference::Receiver::from_resources(&self.assets);
        }
    }
    #[cfg(feature = "receiver-lab")]
    #[expect(dead_code, reason = "adapter for archived receiver comparisons")]
    pub(crate) fn receive(
        &mut self,
        samples: &[f32],
        config: &StreamDecodeConfig,
        time: &SlotTimestamp,
        deadline: Instant,
        emit: impl FnMut(StreamDecodedMessage),
    ) -> Result<(), String> {
        self.receive_traced(samples, config, time, deadline, None, None, emit)
    }
    pub(crate) fn receive_traced(
        &mut self,
        samples: &[f32],
        config: &StreamDecodeConfig,
        time: &SlotTimestamp,
        deadline: Instant,
        trace: Option<&mut crate::lineage::Trace>,
        dx: Option<&crate::decode::experiment::pursuit::Tap>,
        mut emit: impl FnMut(StreamDecodedMessage),
    ) -> Result<(), String> {
        crate::stream::validation::validate_frequency_range(config.nfa, config.nfb)?;
        self.repair(config);
        // Truncate/pad only when there is an active full-slot consumer.
        let window = self.reference.as_ref().and_then(|_| full_slot(samples));
        let input = window.as_deref().unwrap_or(samples);
        let gate = self.gate.as_mut().map(|g| g as &mut dyn lanes::Lane);
        let reference = self
            .reference
            .as_mut()
            .filter(|_| window.is_some())
            .map(|r| r as &mut dyn lanes::Lane);
        if window.is_some() && !input.iter().all(|x| x.is_finite()) {
            return Ok(());
        }
        let frame = lanes::Frame {
            dx,
            samples: input,
            config,
            time,
            deadline,
        };
        let exchange = self.exchange.take();
        if let Some(ex) = &exchange {
            if crate::live::MIXED {
                ex.install(
                    self.assets.model.clone().ok_or("missing v5 model")?,
                    self.assets.workers,
                );
            }
            if self.stack.has_reference() && reference.is_none() {
                // A missing screener leaves no Reference producer this slot.
                // Seal its raw port even if the healthy Gate lane continues.
                ex.offer(crate::flow::Kernel::Reference, std::iter::empty());
            }
        }
        lanes::run(
            gate, reference, self.stack, frame, trace, exchange, &mut emit,
        )
    }
}

// Cross-slot state only. Rebuild the immutable engine and all scratch caches.
#[cfg(any(test, feature = "receiver-lab"))]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Frozen {
    screen: bool,
    gate: Option<String>,
    reference: Option<String>,
}
impl Receiver {
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn checkpoint(&self) -> Result<serde_json::Value, String> {
        if self.exchange.is_some() {
            return Err("neural exchange still open".into());
        }
        serde_json::to_value(Frozen {
            screen: self.has_screener(),
            gate: self
                .gate
                .as_ref()
                .map(gate::Receiver::checkpoint)
                .transpose()?,
            reference: self
                .reference
                .as_ref()
                .map(reference::Receiver::checkpoint)
                .transpose()?,
        })
        .map_err(|e| e.to_string())
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn restore(&mut self, state: &serde_json::Value) -> Result<(), String> {
        let data: Frozen = serde_json::from_value(state.clone()).map_err(|e| e.to_string())?;
        if self.has_screener() != data.screen
            || self.reference.is_some() != data.reference.is_some()
            || self.gate.is_some() != data.gate.is_some()
        {
            return Err("incompatible neural assembly".into());
        }
        if let (Some(owner), Some(frame)) = (&mut self.gate, data.gate) {
            owner.restore(&frame)?;
        }
        if let (Some(owner), Some(frame)) = (&mut self.reference, data.reference) {
            owner.restore(&frame)?;
        }
        Ok(())
    }
}
