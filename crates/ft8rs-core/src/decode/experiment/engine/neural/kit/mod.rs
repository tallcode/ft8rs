//! Interchangeable v5, BP, ordered statistics and payload proposal kernels.
//! The mutable receiver/frame, publication and history remain outside this interface.
mod inference;
mod plan;
mod resources;
#[cfg(any(test, feature = "receiver-lab"))]
mod timing;
#[cfg(not(any(test, feature = "receiver-lab")))]
mod timing {
    #[derive(Clone, Default)]
    pub(crate) struct Clock {}
    pub(crate) struct Span;
    impl Clock {
        pub fn span(&self, _: &'static str) -> Span {
            Span
        }
    }
}
pub(crate) use inference::{direct as infer, Infer};
pub(crate) use plan::{Binding, Stack};
pub(crate) use resources::{read_model, screener, Resources};
pub(crate) use timing::Clock;

use super::{channel::Word, hypotheses};
use crate::flow::{Exchange, Kernel, Point, Program};
use plan::{Alignment, Disabled, Engine};
type Bp = fn(&[f32], Option<&mut [[f32; 174]; 2]>) -> Option<Word>;
type Osd = fn(&[f32], usize) -> Option<(Word, f64)>;
type Choices = fn(&[[u8; 77]]) -> Vec<Word>;

#[derive(Clone)]
pub(crate) struct Ports {
    pub infer: inference::Infer,
    pub bp: Bp,
    pub osd: Osd,
    pub choices: Choices,
    pub parallel: bool,
    spec: Option<crate::flow::Spec>,
    pub flow: Program,
    pub exchange: Option<std::sync::Arc<Exchange>>,
    disabled: Disabled,
    clock: Clock,
}
impl Default for Ports {
    fn default() -> Self {
        Self::bind(Stack::default(), Binding::default(), Clock::default())
    }
}
impl Ports {
    pub fn bind(config: Stack, lane: Binding, clock: Clock) -> Self {
        Self {
            infer: match lane.inference {
                Engine::Direct => infer,
                Engine::Tiled => inference::tiled,
            },
            bp: crate::native::fec::nn_bp,
            osd: crate::native::fec::nn_osd,
            choices: hypotheses::choices,
            spec: lane.flow,
            flow: Program::compile(Kernel::Gate, None),
            exchange: None,
            parallel: lane.alignment == Alignment::Parallel,
            disabled: config.disabled,
            clock,
        }
    }
    fn resolve(mut self, k: Kernel) -> Self {
        // B17: remove only the private NN channel kernels. The upstream
        // Plus and JTDX blind decoders have independent contracts.
        let (bp, osd) = if k == Kernel::Gate {
            ("gate.bp", "gate.osd")
        } else {
            ("reference.bp", "reference.osd")
        };
        if !self.enabled(bp) {
            self.bp = |_, _| None;
        }
        if !self.enabled(osd) {
            self.osd = |_, _| None;
        }
        self.flow = Program::compile(k, self.spec);
        self
    }
    pub fn for_gate(self) -> Self {
        self.resolve(Kernel::Gate)
    }
    pub fn for_reference(self) -> Self {
        self.resolve(Kernel::Reference)
    }
    pub fn map_soft(
        &self,
        input: crate::flow::Input<'_>,
        peaks: &[Point],
        model: &rten::Model,
        options: &rten::RunOptions,
    ) -> Result<Vec<Option<[f32; 174]>>, String> {
        crate::flow::map(
            self.infer,
            self.flow.spec.down,
            self.flow.soft,
            input,
            peaks,
            model,
            options,
        )
    }
    pub fn gather(
        &self,
        pass: usize,
        input: crate::flow::Input<'_>,
        own: impl FnOnce() -> Vec<Point>,
    ) -> Vec<Point> {
        let borrow = self.flow.spec.borrow.filter(|_| pass == 0);
        if let Some(sources) = borrow {
            let Some(exchange) = &self.exchange else {
                #[cfg(any(test, feature = "receiver-lab"))]
                crate::capture::record(
                    "neural_borrow_gap",
                    serde_json::json!({
                        "pass":pass,"reason":"missing observation exchange"
                    }),
                );
                return vec![];
            };
            return crate::flow::merge(&self.flow, input, own, |k| {
                if sources.items().contains(&k) {
                    let _t = self.span(match k {
                        Kernel::Gate => "borrow.gate",
                        Kernel::Reference => "borrow.reference",
                        Kernel::Own => "borrow.own",
                        Kernel::Plus => "borrow.plus",
                        Kernel::Jtdx => "borrow.jtdx",
                    });
                    match exchange.borrow(k, input.deadline) {
                        Ok(points) => points.to_vec(),
                        Err(reason) => {
                            #[cfg(not(any(test, feature = "receiver-lab")))]
                            let _ = (&reason,);
                            #[cfg(any(test, feature = "receiver-lab"))]
                            crate::capture::record(
                                "neural_borrow_gap",
                                serde_json::json!({
                                    "pass":pass,"source":k,"reason":reason
                                }),
                            );
                            vec![]
                        }
                    }
                } else {
                    crate::flow::scan(k, input)
                }
            });
        }
        crate::flow::gather(&self.flow, input, own)
    }
    pub fn offer(&self, k: Kernel, peaks: impl Iterator<Item = Point>) {
        if let Some(ex) = &self.exchange {
            ex.offer(k, peaks);
        }
    }
    pub fn span(&self, name: &'static str) -> timing::Span {
        self.clock.span(name)
    }
    pub fn enabled(&self, key: &str) -> bool {
        self.disabled.enabled(key)
    }
}
// Bind the executing owner even on a shared Rayon thread. Retain injected solvers.
impl Ports {
    pub(crate) fn run_bp(&self, x: &[f32], h: Option<&mut [[f32; 174]; 2]>) -> Option<Word> {
        let _owner = crate::foundation::enter("gate".into());
        (self.bp)(x, h)
    }
    pub(crate) fn run_osd(&self, x: &[f32], depth: usize) -> Option<(Word, f64)> {
        let _owner = crate::foundation::enter("gate".into());
        (self.osd)(x, depth)
    }
}

#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use inference::tiled;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b14_ports_are_per_lane_but_measurements_are_per_call() {
        let config: Stack = serde_json::from_str(
            r#"{"gate":{"alignment":"serial"},"reference":{"inference":"tiled"}}"#,
        )
        .unwrap();
        let clock = Clock::start(std::time::Instant::now());
        let mut a = Ports::bind(config, config.gate, clock.clone());
        let b = Ports::bind(config, config.reference, clock.clone());
        assert!(!a.parallel && b.parallel);
        assert!(!std::ptr::fn_addr_eq(a.infer, b.infer));
        a.osd = |_, _| Some(([1; 174], 2.));
        assert_eq!((a.osd)(&[0.; 174], 3), Some(([1; 174], 2.)));
        assert!(!std::ptr::fn_addr_eq(a.osd, b.osd));
        {
            let _first = a.span("gate.test");
            let _other = b.span("reference.test");
        }
        assert_eq!(clock.snapshot()["reference.test"]["count"], 1);
        assert_eq!(clock.snapshot()["gate.test"]["count"], 1);
        let empty = Clock::start(std::time::Instant::now());
        assert!(empty.snapshot().as_object().unwrap().is_empty());
    }
}
