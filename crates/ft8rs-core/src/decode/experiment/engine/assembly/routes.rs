//! B23. Inspect the already validated bindings from flow/{routes,schedule}.rs.
//! This presentation layer never drives execution or changes an input order.
//! Pass-zero sharing uses exact task keys. The SIC child has its own Tasks.
use super::{Execution, Routing, Task};
use serde_json::{json, Value};

impl Execution {
    pub(super) fn inputs(&self, task: Task) -> Vec<Task> {
        use Task::*;
        let mut inputs = task.inputs().to_vec();
        match task {
            Unified => {
                if self.enabled(Graph) && self.runtime.routing == Routing::OnDemand {
                    inputs.push(Graph);
                }
                if self.enabled(Neural) {
                    inputs.push(Neural);
                }
            }
            Routes => {
                if let Some(routes) = self.runtime.routes {
                    for (_, _, owner, _) in routes.subscriptions() {
                        if !inputs.contains(&owner) {
                            inputs.push(owner);
                        }
                    }
                }
                if self.runtime.routes.is_some_and(|routes| {
                    routes.needs_neural_source() || (routes.needs_model() && self.enabled(Neural))
                }) {
                    inputs.push(Neural);
                }
            }
            Neural => {
                let stack = self.runtime.stack;
                if [stack.gate, stack.reference].into_iter().any(|binding| {
                    binding
                        .flow
                        .and_then(|f| f.borrow)
                        .is_some_and(|list| list.items().iter().any(|source| !source.neural()))
                }) {
                    inputs.push(Acquisition);
                }
            }
            _ => {}
        }
        inputs
    }

    pub(super) fn routes(&self) -> Value {
        let Some(routes) = self.runtime.routes else {
            return Value::Null;
        };
        let bindings = json!(routes);
        let mut programs = Vec::new();
        for (id, route) in bindings
            .as_array()
            .expect("validated route list")
            .iter()
            .enumerate()
        {
            let source = route["source"].as_str().expect("bound route source");
            let (producer, port) = match source {
                "gate" | "reference" => ("neural_raw", source),
                "single" | "wide" => ("gate_aligned", source),
                "native_plus" | "native_jtdx" | "native_agc" => ("native_scan", source),
                "ft8_ml" => ("ft8_ml", source),
                "own" => ("acquisition", "b"),
                _ => ("acquisition", source),
            };
            let model = match route["soft"].as_str() {
                Some("gate" | "reference") => {
                    Some(if self.neural { "neural" } else { "independent" })
                }
                _ => None,
            };
            let mut requires = vec![Task::Unified];
            for (id, _, owner, _) in routes.subscriptions() {
                if id == source && !requires.contains(&owner) {
                    requires.push(owner)
                }
            }
            if matches!(producer, "neural_raw" | "gate_aligned") || model == Some("neural") {
                requires.push(Task::Neural);
            }
            let retry = route.get("on_miss_of").map(|prior| {
                json!({
                    "route":prior,"pass":0,
                    "match":["candidate","view","rank","seed_bits"],
                    "states":["align_miss","down_miss","soft_miss","fec_miss","rejected"]
                })
            });
            let target = route["target"].as_str().unwrap_or("raw");
            let child = route.get("residual").map(|sic| {
                json!({
                    "pass":1,"when":"verified_hits","cancel":sic["cancel"],"scan":sic["scan"],
                    "audio":"private_copy","parent":target,"shared_with_parent":false,"verification":"original_pcm"
                })
            });
            programs.push(json!({
                "id":id,"requires":requires,"input":{"producer":producer,"source":port,"scan":(producer=="native_scan").then(||route["scan"].as_u64().unwrap_or(0))},
                "target":target,"native_misses":route["native_misses"].as_bool().unwrap_or(false),
                "frozen_mapper":route["frozen_mapper"].as_bool().unwrap_or(false),
                "rank":route.get("order").cloned().unwrap_or(json!("native")),
                "limit":route["limit"],"model":model,"retry":retry,
                "align":route["align"],"down":route.get("down").unwrap_or(&route["soft"]),
                "soft":route["soft"],"fec":route["fec"],"omit":route["omit"],
                "verification":"original_pcm","publish":route["publish"],"residual":child
            }));
        }
        json!({
            "programs":programs, "deadline_ms":self.nn_ms,
            "shared":{"scope":"slot_pass_zero_per_target","keys":{
                "align":["kernel","seed_bits"],
                "down":["kernel","reference_origin_mode","mixer_position_bits"],
                "soft":["kernel","frozen_mapper","down_task"],
                "fec":["decoder","omission_mask","llr_bits"],
                "check":["frequency_bits","dt_bits","word"]
            }},
            "snapshots":["route_target","candidate_misses","route_candidate","route_align","route_iq","route_soft","route_fec","route_check","route_residual"]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Plan;

    #[test]
    fn b23_inspect_describes_shared_tasks_retries_and_private_residuals() {
        let mut v = json!(Plan::default());
        v["branches"]["graph"] = json!(false);
        v["branches"]["residual"] = json!(false);
        v["runtime"]["pool"] = json!(true);
        v["runtime"]["routes"] = json!([
            {"source":"own","align":"plus","soft":"jtdx","fec":["plus"],"limit":4,"publish":false},
            {"source":"own","target":"agc","on_miss_of":0,"align":"plus","down":"own","soft":"gate","fec":["bp","osd"],
             "limit":3,"publish":true,"residual":{"scan":"own","cancel":"jtdx"}}
        ]);
        let p = Plan::parse(&v.to_string()).unwrap();
        let e = p.execution().unwrap();
        assert!(e.enabled(Task::Routes) && e.may_publish(Task::Routes));
        assert!(!e.may_seed(Task::Routes) && !e.holds_priority(Task::Routes));
        let execution = &p.topology()["execution"];
        let programs = &execution["routes"]["programs"];
        assert_eq!(programs[0]["input"]["source"], "b");
        assert_eq!(programs[0]["down"], "jtdx");
        assert_eq!(programs[1]["retry"]["route"], 0);
        assert_eq!(programs[0]["target"], "raw");
        assert_eq!(programs[1]["target"], "agc");
        assert_eq!(programs[1]["residual"]["parent"], "agc");
        assert_eq!(programs[1]["verification"], "original_pcm");
        assert_eq!(programs[1]["residual"]["shared_with_parent"], false);
        assert_eq!(programs[1]["model"], "independent");
        assert_eq!(programs[1]["requires"], json!(["unified"]));
        assert_eq!(
            execution["routes"]["shared"]["keys"]["soft"],
            json!(["kernel", "frozen_mapper", "down_task"])
        );
    }
}
