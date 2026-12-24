//! B25. Slot-local streaming registry. Each publication is immutable and
//! wakes one dispatch loop, which checks each subscriber independently.
//! B13 Graph and pool v5 keep their frozen ranking and admission rules.
use crate::{
    decode::experiment::receiver::route_b::graph::{soft, Frame, SyncOrigin},
    ms,
    plan::Plan,
    Event,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        mpsc::{self, Receiver, SyncSender},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};
mod agenda;
mod directory;
mod group;
mod stream;
pub(crate) use directory::{Detector, Directory};
#[cfg(any(test, feature = "receiver-lab"))]
mod snapshot;
pub(crate) use agenda::{Agenda, Front};
pub(crate) use group::associate;
use group::Catalog;
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use snapshot::{replay_front, replay_selection};

#[derive(Debug, Clone, Copy, Ord, PartialOrd, PartialEq, Eq, Serialize)]
pub(crate) enum Source {
    Graph(SyncOrigin),
    Single,
    Wide,
}
impl Source {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Graph(g) => match g {
                SyncOrigin::B => "b",
                SyncOrigin::Plus => "plus",
                SyncOrigin::Jtdx => "jtdx",
                SyncOrigin::Agc => "agc",
                SyncOrigin::Exp => "exp",
            },
            Self::Single => "single",
            Self::Wide => "wide",
        }
    }
}
#[derive(Clone)]
pub(crate) struct Node {
    pub src: Source,
    pub view: u8,
    pub index: usize,
    pub f: f64,
    pub dt: f64,
    pub score: f64,
    // A sample belongs exclusively to this node. A neighbor can never
    // inherit the soft bits by proximity, even in the same group.
    pub value: Option<Box<[f32; 174]>>,
}
impl Node {
    pub(crate) fn graph(
        src: SyncOrigin,
        view: u8,
        index: usize,
        f: f64,
        dt: f64,
        score: f64,
    ) -> Self {
        Self {
            src: Source::Graph(src),
            view,
            index,
            f,
            dt,
            score,
            value: None,
        }
    }
    pub(crate) fn valid(&self) -> bool {
        self.view <= 2
            && self.score.is_finite()
            && (200.0..=3000.).contains(&self.f)
            && (-3.0..=3.5).contains(&self.dt)
    }
}
pub(crate) struct Mapping {
    pub local: usize,
    pub f: f64,
    pub dt: f64,
    pub values: [f32; 174],
    pub reused: bool,
}
pub(crate) trait Mapper: Send {
    fn map(&self, nodes: &[&Node], reuse: bool, deadline: Instant) -> Result<Vec<Mapping>, String>;
}
pub(crate) struct Weights {
    pub model: Arc<rten::Model>,
    pub screen: Option<Arc<rten::Model>>,
    pub options: rten::RunOptions,
}
#[derive(Default)]
pub(crate) struct Models(pub OnceLock<Weights>);
pub(crate) struct Burst {
    pub nodes: Vec<Node>,
    pub mapper: Option<Box<dyn Mapper>>,
}
// The bounded wake channel coalesces signals. Its contents have no causal
// meaning. Consumers always inspect the authoritative ledgers after wakeup.
#[derive(Clone)]
pub(crate) struct Wake(SyncSender<()>);
impl Wake {
    pub(crate) fn signal(&self) {
        let _ = self.0.try_send(());
    }
}
pub(crate) struct NeuralPort {
    sender: Option<SyncSender<Burst>>,
    wake: Wake,
}
impl NeuralPort {
    pub(crate) fn try_send(&self, burst: Burst) -> Result<(), mpsc::TrySendError<Burst>> {
        let status = self.sender.as_ref().unwrap().try_send(burst);
        self.wake.signal();
        status
    }
}
impl Drop for NeuralPort {
    fn drop(&mut self) {
        self.sender.take();
        self.wake.signal();
    }
}
pub(crate) struct GraphPort {
    sender: Option<SyncSender<Front>>,
    preview: SyncSender<Vec<Node>>,
    wake: Wake,
}
impl GraphPort {
    // OnDemand waits for Graph occupancy only in the v5 selector. A route
    // subscribing to unmodified coordinates can run as soon as search ends.
    pub(crate) fn publish(&self, nodes: &[Node]) {
        let _ = self.preview.try_send(nodes.to_vec());
        self.wake.signal();
    }
    fn submit(&self, front: Front) -> Result<(), String> {
        let result = self
            .sender
            .as_ref()
            .unwrap()
            .try_send(front)
            .map_err(|_| String::from("closed"));
        self.wake.signal();
        result
    }

    #[cfg(test)]
    pub fn send(&self, nodes: Vec<Node>) -> Result<(), String> {
        let groups = associate(
            nodes.len(),
            |i| (nodes[i].index, nodes[i].src),
            |i| (nodes[i].f, nodes[i].dt),
        );
        self.submit(Front::prepare(nodes, &groups, 1024))
    }
}
impl Drop for GraphPort {
    fn drop(&mut self) {
        self.sender.take();
        self.wake.signal();
    }
}

pub(crate) struct Job {
    pub(crate) native: Option<crate::native::Slot>,
    pub(crate) exchange: Option<Arc<crate::flow::Exchange>>,
    primary: Receiver<Front>,
    preview: Receiver<Vec<Node>>,
    neural: Option<Receiver<Burst>>,
    wake: Wake,
    signals: Receiver<()>,
}
impl Job {
    pub(crate) fn channels(neural: bool) -> (Self, GraphPort, Option<NeuralPort>) {
        let (g, primary) = mpsc::sync_channel(1);
        let (p, preview) = mpsc::sync_channel(1);
        let (tx, signals) = mpsc::sync_channel(1);
        let wake = Wake(tx);
        let (n, neural) = neural.then(|| mpsc::sync_channel(1)).unzip();
        (
            Self {
                primary,
                preview,
                neural,
                signals,
                wake: wake.clone(),
                exchange: None,
                native: None,
            },
            GraphPort {
                sender: Some(g),
                preview: p,
                wake: wake.clone(),
            },
            n.map(|sender| NeuralPort {
                sender: Some(sender),
                wake,
            }),
        )
    }
}
