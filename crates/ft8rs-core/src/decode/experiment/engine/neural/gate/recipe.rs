// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/mod.rs
//! Gate composition root. Resolve optional steps before starting any worker.
//! Algorithms only receive typed inputs. The caller retains the deadline,
//! ordered publication, and history transaction.
use super::*;
use correction::{Chain, Message};
use rustfft::num_complex::Complex32;

pub(in super::super) const OPTIONAL: &[&str] = &[
    "gate.bp",
    "gate.osd",
    "gate.screener",
    "gate.single",
    "gate.alternate",
    "gate.sic",
    "gate.cochannel",
    "gate.refine",
    "gate.revisit",
    "gate.history",
    "gate.cq",
    "gate.erase",
    "gate.coherent",
    "gate.context",
    "gate.chase",
    "gate.repeat",
    "gate.weak",
    "gate.realign",
    "gate.deep",
    "gate.targeted_sic",
    "gate.targeted_repeat",
    "gate.targeted_cc",
    "gate.targeted_scan",
    "gate.targeted_grid",
];

type Subtract = fn(&mut [f32], &StreamDecodedMessage, &[Complex32]);
type Compete = fn(&mut Slot<'_>, Bank<'_>, Option<&aligned::Search<'_>>) -> Result<(), String>;
type Recovery = fn(&mut Slot<'_>, Bank<'_>, &mut Vec<Peak>) -> Result<(), String>;
type Realign = fn(&mut Slot<'_>, Bank<'_>, &mut [Peak]) -> Result<(), String>;
type Narrow = fn(&[Vec<f32>], f32, f32, Instant) -> Vec<Peak>;
type CoherentDecode = fn(&[f32], f32) -> Option<Message>;
type DeepDecode = fn(&[f32]) -> Option<Message>;
type Decide = fn(&[f32], bool) -> Option<(String, [i32; 79], bool)>;
type Admission = fn(
    &mut Vec<Observation>,
    &mut dyn FnMut(StreamDecodedMessage),
    Peak,
    &[f32],
    String,
    [i32; 79],
);
pub(super) struct Recipe {
    pub ports: Ports,
    pub history: bool,
    pub cq: bool,
    pub front: acquisition::Front,
    pub single: Option<Narrow>,
    pub alternate: Option<fn(Peak, Peak) -> bool>,
    pub decide: Decide,
    pub primary: Chain,
    pub recovery: Chain,
    pub coherent: Option<CoherentDecode>,
    pub commit: fn(&mut Slot<'_>, &mut peak::Winners, admission::Candidate<'_>),
    pub publish: Admission,
    pub sic: Option<Subtract>,
    pub tail: Vec<tail::Step>,
    pub weak: Option<Recovery>,
    pub realign: Option<Realign>,
    pub repeat: Option<Compete>,
    pub deep: Option<DeepDecode>,
    pub targeted_sic: Option<Subtract>,
    pub targeted_repeat: Option<Compete>,
    pub target: Vec<targeted::Step>,
}
impl Recipe {
    pub fn compile(ports: Ports) -> Self {
        let ports = ports.for_gate();
        let on = |name: &str| ports.enabled(name);
        let native = ports.flow.fec == crate::flow::Fec::Gate;
        Self {
            front: acquisition::Front::bind(ports.parallel),
            history: on("gate.history"),
            cq: on("gate.cq"),
            single: on("gate.single").then_some(signal::candidates),
            alternate: on("gate.alternate")
                .then_some(|a, b| b.score > 0.7 * a.score && a.score > 1.65),
            decide: soft::decide,
            primary: if native {
                Chain::primary(on)
            } else {
                Chain::external()
            },
            recovery: if native {
                Chain::recovery(on)
            } else {
                Chain::external()
            },
            coherent: (native && on("gate.coherent")).then_some(fec::coherent),
            commit: admission::commit,
            publish: supplement::emit,
            sic: on("gate.sic").then_some(cancel::subtract),
            tail: tail::steps(&ports),
            weak: on("gate.weak").then_some(supplement::weak),
            realign: on("gate.realign").then_some(supplement::realign),
            repeat: on("gate.repeat").then_some(repeat::compete),
            deep: (native && on("gate.deep")).then_some(fec::deeper),
            targeted_sic: on("gate.targeted_sic").then_some(sic::remove),
            targeted_repeat: (on("gate.repeat") && on("gate.targeted_repeat"))
                .then_some(repeat::compete),
            target: targeted::steps(on),
            ports,
        }
    }
}
