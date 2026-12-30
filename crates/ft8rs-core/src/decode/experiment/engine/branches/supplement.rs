//! Private N50 extension. The observer consumes time/frequency hints only.
//! A B9 streaming session can forward completed rows without waiting for
//! its worker to finish. Source: ft8rs 7271a73 decode/hybrid/mod.rs nn_worker.
use crate::{SlotTimestamp, StreamDecodedMessage};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender},
        Arc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct CandidateHint {
    pub(crate) frequency: f64,
    pub(crate) dt: f64,
}

pub(super) type ReadyRow = (Instant, StreamDecodedMessage);

/// Inputs contain no reference to Plus, JTDX, the seed channel or the gate.
/// A receiver owns its history and must checkpoint between bounded DSP jobs.
pub(crate) struct Input<'s> {
    pub(super) dx: Option<crate::decode::experiment::pursuit::Tap>,
    pub(crate) utc: &'s SlotTimestamp,
    pub(crate) samples: &'s [f32],
    pub(crate) deadline: Instant,
    pub(super) cancel: &'s AtomicBool,
    pub(super) feed: Option<crate::pool::NeuralPort>,
    pub(super) exchange: Option<Arc<crate::flow::Exchange>>,
    pub(super) hints: Option<Receiver<Vec<CandidateHint>>>,
    pub(super) received: usize,
    pub(super) trace: Option<serde_json::Value>,
    pub(super) ready: Option<Sender<ReadyRow>>,
}

impl Input<'_> {
    /// The deadline is checked by the upstream receiver at its own task
    /// boundaries. Keep callbacks from a running stage even on a soft overrun.
    /// No sender for the ordinary delivery or native seed queues is accessible.
    pub(crate) fn emit(&mut self, row: StreamDecodedMessage) {
        let ready = self
            .ready
            .as_ref()
            .expect("emit requires a streaming supplement");
        if !self.cancel.load(Ordering::Acquire) {
            let _ = ready.send((Instant::now(), row));
        }
    }

    pub(crate) fn stopped(&self) -> Option<&'static str> {
        if self.cancel.load(Ordering::Acquire) {
            Some("cancelled")
        } else if Instant::now() >= self.deadline {
            Some("timeout")
        } else {
            None
        }
    }

    // Blocking is local to this private worker. Recheck cancellation even when
    // the graph is busy. Take at most one complete snapshot in source order.
    pub(crate) fn take_hints(&mut self) -> Option<Vec<CandidateHint>> {
        let hints = self.hints.take()?;
        while self.stopped().is_none() {
            let wait = self.deadline.saturating_duration_since(Instant::now());
            match hints.recv_timeout(wait.min(Duration::from_millis(10))) {
                Ok(hint) => {
                    self.received = hint.len();
                    return Some(hint);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        None
    }
}

pub(crate) trait Session: Send {
    // Each streaming implementation defines its own immutable image.
    // Unknown sessions must not turn an unsupported history into a cold start.
    #[cfg(any(test, feature = "receiver-lab"))]
    fn checkpoint(&self) -> Result<serde_json::Value, String> {
        Err("session has no checkpoint codec".into())
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    fn restore(&mut self, _state: &serde_json::Value) -> Result<(), String> {
        Err("session has no checkpoint codec".into())
    }

    fn receive(&mut self, input: &mut Input<'_>) -> Result<Vec<StreamDecodedMessage>, String>;
}

pub(crate) struct Supplement {
    pub(super) id: &'static str,
    pub(super) budget: Duration,
    pub(super) deadline: Option<Instant>,
    pub(super) feed: Option<crate::pool::NeuralPort>,
    pub(super) exchange: Option<Arc<crate::flow::Exchange>>,
    pub(super) accepts_hints: bool,
    pub(super) streaming: bool,
    pub(super) cancel: Arc<AtomicBool>,
    factory: Box<dyn Fn() -> Box<dyn Session> + Send>,
    state: Option<Box<dyn Session>>,
}

impl Supplement {
    pub(crate) fn new<S: Session + 'static>(
        id: &'static str,
        budget: Duration,
        accepts_hints: bool,
        factory: impl Fn() -> S + Send + 'static,
    ) -> Self {
        assert!(!id.is_empty() && !id.contains('/'));
        Self {
            id,
            budget,
            deadline: None,
            feed: None,
            exchange: None,
            accepts_hints,
            streaming: false,
            cancel: Arc::default(),
            factory: Box::new(move || Box::new(factory())),
            state: None,
        }
    }

    /// Keep the atomic batch contract by default. Opt in only for receivers
    /// that expose final, individually publishable observations.
    pub(crate) fn streaming(mut self) -> Self {
        self.streaming = true;
        self
    }

    #[cfg(any(test, feature = "receiver-lab"))]
    pub(in crate::decode::experiment::engine::new_hybrid) fn checkpoint(
        &self,
    ) -> Result<serde_json::Value, String> {
        if self.feed.is_some() || self.exchange.is_some() || self.cancel.load(Ordering::Acquire) {
            return Err("supplement is not at a committed boundary".into());
        }
        Ok(serde_json::json!({
            "owner":self.id,
            "state":self.state.as_ref().map(|s|s.checkpoint()).transpose()?,
        }))
    }

    #[cfg(any(test, feature = "receiver-lab"))]
    pub(in crate::decode::experiment::engine::new_hybrid) fn restore(
        &mut self,
        data: &serde_json::Value,
    ) -> Result<(), String> {
        if data["owner"] != self.id || self.state.is_some() {
            return Err("unexpected supplement owner".into());
        }
        let state = data.get("state").ok_or("missing supplement checkpoint")?;
        if !state.is_null() {
            let mut session = (self.factory)();
            session.restore(state)?;
            self.state = Some(session);
        }
        Ok(())
    }

    pub(super) fn reset(&mut self) {
        self.state = None;
    }

    pub(super) fn run(
        &mut self,
        input: &mut Input<'_>,
    ) -> Result<Vec<StreamDecodedMessage>, String> {
        let factory = &self.factory;
        self.state.get_or_insert_with(factory).receive(input)
    }
}

#[cfg(test)]
struct Observer;
#[cfg(test)]
impl Session for Observer {
    fn receive(&mut self, input: &mut Input<'_>) -> Result<Vec<StreamDecodedMessage>, String> {
        if input.samples.len() != 180_000 || input.utc.subsec_millis() != 0 {
            return Err("expected an FT8 N50 frame".into());
        }
        for hint in input.take_hints().unwrap_or_default() {
            if !hint.frequency.is_finite() || !hint.dt.is_finite() {
                return Err("invalid observation".into());
            }
        }
        Ok(vec![])
    }
}

#[cfg(test)]
pub(super) fn observer() -> Supplement {
    Supplement::new("observer", Duration::from_secs(10), true, || Observer)
}
