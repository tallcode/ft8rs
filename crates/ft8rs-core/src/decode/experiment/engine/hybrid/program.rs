//! B13. Immutable assembly plus per-slot ports. Sessions, model instances
//! and raw audio never enter the reusable program. One instance binds one
//! input; queue endpoints are moved, not retained in a registry.
use super::*;
use crate::StreamDecodedMessage;
use std::sync::mpsc::{Receiver, Sender};

pub(super) struct Program {
    pub plan: Plan,
    pub execution: Execution,
    pub acquisition: Option<graph::Acquisition>,
    pub graph: Option<graph::Assembly>,
}
type Seeds = Vec<StreamDecodedMessage>;
pub(super) struct Ports<'a> {
    pub acquisition: Option<(&'a graph::Acquisition, Frame<'a>)>,
    pub graph: Option<&'a graph::Assembly>,
    pub union: Option<pool::Job>,
    pub native: Option<(Sender<Notice>, Receiver<Notice>)>,
    pub residual: Option<(Sender<Seeds>, Receiver<Seeds>)>,
    pub hints: Coordinates,
    pub observer: Option<Receiver<Vec<CandidateHint>>>,
}
impl Program {
    pub fn compile(plan: Plan) -> Self {
        let execution = plan.execution().expect("validated receiver plan");
        let acquisition = execution
            .enabled(Task::Acquisition)
            .then(|| graph::Acquisition::new(plan));
        let graph = execution
            .enabled(Task::Graph)
            .then(|| graph::Assembly::new(plan));
        Self {
            plan,
            execution,
            acquisition,
            graph,
        }
    }
    pub fn bind<'a>(&'a self, audio: &'a [f32], supplement: Option<&mut Supplement>) -> Ports<'a> {
        let e = self.execution;
        let mut acquisition = self.acquisition.as_ref().map(|w| (w, Frame::new(audio)));
        let union = e.enabled(Task::Unified).then(|| {
            let (mut job, producer, source) =
                pool::Job::channels(e.enabled(Task::Neural) && e.runtime.stack.has_gate());
            let frame = &mut acquisition.as_mut().expect("validated acquisition input").1;
            frame.candidate_feed = Some(producer);

            if e.runtime.routes.is_some() || e.enabled(Task::Neural) {
                let exchange = std::sync::Arc::new(crate::flow::Exchange::default());
                if e.runtime.stack.needs_exchange() {
                    frame.exchange = Some(exchange.clone());
                }
                job.exchange = Some(exchange.clone());
            }
            if let Some(nn) = supplement {
                nn.feed = source;
                nn.exchange = job.exchange.clone();
            }
            job
        });
        let mut hints = Coordinates::default();
        let observer = e.enabled(Task::Observer).then(|| hints.subscribe());
        Ports {
            acquisition,
            graph: self.graph.as_ref(),
            union,
            native: e.native_exchange().then(mpsc::channel),
            residual: e.enabled(Task::Residual).then(mpsc::channel),
            hints,
            observer,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn catalog_only() -> serde_json::Value {
        let mut value = json!(Plan::default());
        for switch in value["branches"].as_object_mut().unwrap().values_mut() {
            *switch = json!(false);
        }
        value["sync"] = json!(["plus"]);
        value["runtime"] = json!({"pool":true,"native_a7":false,"routing":"unified"});
        value["observer"] = json!(true);
        value
    }

    #[test]
    fn b23_acquisition_is_a_service_without_traditional_permissions() {
        let mut value = catalog_only();
        let p = Plan::parse(&value.to_string()).unwrap();
        let e = p.execution().unwrap();
        assert!(e.enabled(Task::Acquisition) && e.enabled(Task::Unified));
        assert!(!e.enabled(Task::Graph) && !e.enabled(Task::SoftV5));
        assert!(!e.may_publish(Task::Acquisition) && !e.may_seed(Task::Acquisition));
        assert!(!e.holds_priority(Task::Acquisition) && !e.native_exchange());
        assert_eq!(p.candidates().primary().collect::<Vec<_>>(), ["plus"]);
        assert!(!p.candidates().agc_target());
        assert!(p.candidate_passes().unwrap().is_empty());
        let program = Program::compile(p);
        assert!(program.graph.is_none() && program.acquisition.is_some());
        value["runtime"]["pool"] = json!(false);
        value["runtime"]["routing"] = json!("detached");
        assert!(Plan::parse(&value.to_string()).is_err()); // No source for observer.
        value["observer"] = json!(false);
        let muted = Program::compile(Plan::parse(&value.to_string()).unwrap());
        assert!(muted.graph.is_none() && muted.acquisition.is_none());
    }

    #[test]
    fn b23_catalog_and_route_do_not_construct_graph_or_hold_a_native_worker() {
        let mut value = catalog_only();
        value["runtime"]["routes"] = json!([{"source":"plus","align":"plus","soft":"own",
                                               "fec":["plus"],"limit":4,"publish":false}]);
        let p = Plan::parse(&value.to_string()).unwrap();
        let mut hybrid = Hybrid::new(p);
        let utc = SlotTimestamp::parse("230208_235945").unwrap();
        let (_, _, _, s) = hybrid.run(&utc, &vec![0.; 180_000], |_| panic!("no publisher"));
        assert!(s["graph"].is_null() && s["partners"].is_null() && s["supplement"].is_null());
        assert_eq!(s["acquisition"]["reads"], json!([0, 0, 0]));
        assert_eq!(s["pool"]["status"], "ok", "{s}");
        assert_eq!(s["pool"]["routes"].as_array().unwrap().len(), 1);
        assert_eq!(s["pool"]["routing"]["jobs"], json!([]));
        assert_eq!(
            s["pool"]["catalog"]["eligible"],
            s["acquisition"]["observations"]
        );
        assert_eq!(s["observer"]["status"], "ok");
        assert!(hybrid.models.0.get().is_none());
    }
}
