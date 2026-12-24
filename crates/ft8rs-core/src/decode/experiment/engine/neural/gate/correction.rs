// B14. Adapted from ft8rs 7271a73 decode/experiment/neural/gate/fec.rs, recover.rs
//! Both primary and weak recovery are first-success chains over the
//! same immutable candidate. A component never sees a mutable history or
//! delivery channel. A route is explicit even for unassisted results.
use super::*;

pub(super) type Message = (String, [i32; 79]);
pub(super) type Decision = (String, [i32; 79], &'static str, bool);
pub(super) type Attempt = fn(&Trial<'_>) -> Option<Decision>;
pub(super) struct Trial<'a> {
    pub ports: &'a Ports,
    pub p: Peak,
    pub soft: &'a [f32],
    pub ee: f32,
    pub context: &'a ReadOnly<'a>,
    pub stage: &'static str,
}

pub(super) struct Chain(pub Vec<Attempt>);
impl Chain {
    pub fn decode(
        &self,
        ports: &Ports,
        p: Peak,
        y: &[f32],
        ee: f32,
        view: &ReadOnly<'_>,
        stage: &'static str,
    ) -> Option<Decision> {
        let trial = Trial {
            ports,
            p,
            soft: y,
            ee,
            context: view,
            stage,
        };
        let answer = self.0.iter().find_map(|kernel| kernel(&trial));
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            crate::capture::pcm(
                "gate_soft",
                y,
                serde_json::json!({"phase":stage,"peak":bridge::point(p),"ee":ee,"decision":answer.as_ref().map(|a|(&a.0,a.2,a.3))}),
            );
        }
        answer
    }
    pub fn external() -> Self {
        Self(vec![|t| {
            exchange::decode(t.ports.flow.fec, t.soft, t.stage)
        }])
    }

    pub fn primary(on: impl Fn(&str) -> bool) -> Self {
        let mut v: Vec<Attempt> = vec![fec::blind];
        if on("gate.repeat") {
            v.push(fec::revisit)
        }
        if on("gate.cq") {
            v.push(fec::cq);
        }
        if on("gate.context") {
            v.push(fec::context)
        }
        if on("gate.erase") {
            v.push(fec::erase);
        }
        if on("gate.chase") {
            v.push(fec::chase)
        }
        Self(v)
    }
    pub fn recovery(on: impl Fn(&str) -> bool) -> Self {
        let mut v: Vec<Attempt> = vec![recover::blind];
        if on("gate.cq") {
            v.push(recover::cq);
        }
        if on("gate.context") {
            v.push(recover::context)
        }
        if on("gate.erase") {
            v.push(recover::erase);
        }
        if on("gate.chase") {
            v.push(recover::chase)
        }
        Self(v)
    }
}
