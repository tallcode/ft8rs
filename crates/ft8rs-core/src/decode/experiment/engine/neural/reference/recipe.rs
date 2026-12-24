//! B15 ordered composition of ft8rs 7271a73 neural/reference/{mod,post,retry}.rs.
//! Main hits are published before removal. The four post stages consume
//! successive residuals. Retry sees an immutable frame and cannot seed history.
use super::*;
use crate::flow::Step;

pub(in super::super) const OPTIONAL: &[&str] = &[
    "reference.bp",
    "reference.osd",
    "reference.screener",
    "reference.history",
    "reference.context",
    "reference.cq",
    "reference.erase",
    "reference.coherent",
    "reference.deep",
    "reference.sic",
    "reference.alternate",
    "reference.cochannel",
    "reference.refine",
    "reference.chase",
    "reference.repeat",
    "reference.rescan",
    "reference.retry",
];

pub(super) type Retry = fn(&Frame<'_>) -> Result<Vec<Hit>, String>;
pub(super) type Pass = fn(&mut Frame<'_>, usize, &[f64]) -> Result<(), String>;
pub(super) struct Recipe {
    pub(super) ports: Ports,
    pub(super) history: Option<history::Memory>,
    pub(super) front: pass::Front,
    pub(super) decode: fec::Decoder,
    pub(super) cancel: Option<frame::Cancel>,
    pub(super) reject: admission::Rejection,
    pub(super) accept: admission::Batch,
    pub(super) publish: admission::Publisher,
    pub(super) post: Vec<post::Stage>,
    pub(super) retry: Option<Retry>,
    pub(super) primary: Pass,
    pub(super) rescan: Option<Pass>,
}

impl Recipe {
    pub(super) fn bind(ports: Ports) -> Self {
        let ports = ports.for_reference();
        let steps = ports.flow.steps();
        Self {
            history: ports
                .enabled("reference.history")
                .then(history::Memory::default),
            front: pass::Front::bind(&ports),
            decode: fec::Decoder::bind(&ports),
            cancel: ports
                .enabled("reference.sic")
                .then_some(sic::remove as frame::Cancel),
            reject: ghost,
            accept: admission::accept,
            publish: admission::publish,
            post: post::stages(&ports),
            retry: (steps.contains(&Step::Retry) && ports.enabled("reference.retry"))
                .then_some(retry::run as Retry),
            primary: pass::run,
            rescan: (steps.contains(&Step::Rescan) && ports.enabled("reference.rescan"))
                .then_some(pass::run as Pass),
            ports,
        }
    }
    fn rounds(
        &self,
        f: &mut Frame<'_>,
        display: &mut display::Display,
        emit: &mut Publish<'_>,
    ) -> Result<(), String> {
        for pass in 0..self.ports.flow.passes {
            if Instant::now() >= f.deadline {
                break;
            }
            let start = f.hits.len();
            {
                let _phase = self.ports.span("reference.primary");
                (self.primary)(f, pass, &[])?;
            }
            if start == f.hits.len() {
                break;
            }
            (self.publish)(&mut f.hits[start..], display, emit, true);
            f.subtract(start);
        }
        Ok(())
    }
    /// Run a data-dependent stage on one exact residual. Replacements can
    /// add observations but cannot reuse a stale transform after SIC.
    fn recover(&self, stage: &post::Stage, f: &mut Frame<'_>) -> Result<(), String> {
        if Instant::now() >= f.deadline || !(stage.ready)(f) {
            return Ok(());
        }
        let from = f.hits.len();
        {
            let _phase = self.ports.span(stage.name);
            #[cfg(any(test, feature = "receiver-lab"))]
            if crate::capture::enabled() {
                crate::capture::f64s(
                    "reference_post",
                    f.samples(),
                    serde_json::json!({"stage":stage.name,"sic":f.sic_calls,"scale_bits":f.scale_bits()}),
                );
            }
            let search = f.spectrum();
            (stage.run)(f, &search)?;
        }
        f.subtract(from);
        Ok(())
    }
    pub(super) fn run(
        &self,
        mut f: Frame<'_>,
        display: &mut display::Display,
        emit: &mut Publish<'_>,
    ) -> Result<(Vec<Hit>, Vec<Weak>), String> {
        self.rounds(&mut f, display, emit)?;
        let before = f.hits.len();
        let mut frozen = None;
        for &step in self.ports.flow.steps() {
            match step {
                Step::Rescan => {
                    if let Some(rescan) = self.rescan {
                        let post: Vec<_> = f.hits[before..].iter().map(|h| h.p.f).collect();
                        if !post.is_empty() && Instant::now() < f.deadline {
                            let _phase = self.ports.span("reference.rescan");
                            rescan(&mut f, 5, &post)?;
                        }
                    }
                }
                Step::Publish => {
                    admission::retain_context(&mut f.hits, 0);
                    (self.publish)(&mut f.hits, display, emit, false);
                    frozen = Some(if self.history.is_some() {
                        f.failed()
                    } else {
                        vec![]
                    });
                }
                Step::Retry => {
                    if let Some(retry) = self.retry {
                        let _phase = self.ports.span("reference.retry");
                        for h in retry(&f)? {
                            emit(h.row, h.site);
                        }
                    }
                }
                stage => {
                    if let Some(op) = self.post.iter().find(|s| s.step == stage) {
                        self.recover(op, &mut f)?;
                    }
                }
            }
        }
        Ok((f.hits, frozen.ok_or("missing Reference publication step")?))
    }
}
