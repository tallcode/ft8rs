//! B14 lab adapter. Component assembly lives in src/neural and isolated
//! history belongs to each selected branch. B13 runtime clock and FIFO.
use super::supplement::{Input, Session, Supplement};
use crate::plan::{Execution, Task};
use crate::{
    decode::experiment::neural::{Frame, Receiver},
    DecodeProfile, StreamDecodeConfig, StreamDecodedMessage,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

pub(super) fn branch(
    path: PathBuf,
    screen: Arc<AtomicBool>,
    plan: crate::plan::Plan,
) -> Supplement {
    for_stream(
        StreamDecodeConfig {
            hybrid_nn_model: Some(path),
            ..Default::default()
        },
        screen,
        plan,
    )
}
pub(super) fn for_stream(
    cfg: StreamDecodeConfig,
    screen: Arc<AtomicBool>,
    plan: crate::plan::Plan,
) -> Supplement {
    let execution = plan.execution().expect("validated neural plan");
    Supplement::new(
        "NN",
        Duration::from_millis(execution.budget_ms(Task::Neural).unwrap()),
        execution.hints_to_nn(),
        move || {
            screen.store(false, Ordering::Release);
            Neural {
                model: None,
                plan,
                execution,
                screen: screen.clone(),
                cfg: StreamDecodeConfig {
                    profile: DecodeProfile::Hybrid,
                    hybrid_nn_model: cfg.hybrid_nn_model.clone(),
                    cooperative_realtime: true,
                    ..cfg.clone()
                },
            }
        },
    )
    .streaming()
}

struct Neural {
    plan: crate::plan::Plan,
    execution: Execution,
    model: Option<Box<Receiver>>,
    cfg: StreamDecodeConfig,
    screen: Arc<AtomicBool>,
}
impl Session for Neural {
    #[cfg(any(test, feature = "receiver-lab"))]
    fn checkpoint(&self) -> Result<serde_json::Value, String> {
        self.model
            .as_ref()
            .ok_or("uninitialized NN owner")?
            .checkpoint()
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    fn restore(&mut self, state: &serde_json::Value) -> Result<(), String> {
        let mut model = Receiver::assemble(
            self.cfg
                .hybrid_nn_model
                .as_deref()
                .ok_or("missing restore model")?,
            self.execution.runtime.rten_threads,
            self.execution.runtime.stack,
        )?;
        model.restore(state)?;
        self.screen.store(model.has_screener(), Ordering::Release);
        self.model = Some(Box::new(model));
        Ok(())
    }

    fn receive(&mut self, input: &mut Input<'_>) -> Result<Vec<StreamDecodedMessage>, String> {
        let (audio, utc, deadline) = (input.samples, input.utc, input.deadline);
        // On load failure keep the common DSP candidate feeds alive.
        let mut fallback;
        let mut model_error = None;
        let receiver = match &mut self.model {
            Some(r) => r,
            None => match Receiver::assemble(
                self.cfg.hybrid_nn_model.as_deref().unwrap_or(Path::new("")),
                self.execution.runtime.rten_threads,
                self.execution.runtime.stack,
            ) {
                Ok(r) => self.model.insert(Box::new(r)),
                Err(err) => {
                    model_error = Some(err);
                    fallback = Box::new(Receiver::assemble(
                        Path::new(""),
                        self.execution.runtime.rten_threads,
                        self.execution.runtime.stack,
                    )?);
                    &mut fallback
                }
            },
        };
        // The upstream receiver manages the private reference screener,
        // the 4.25s forwarding cap and soft deadline checkpoints itself.
        if self.execution.enabled(Task::CrossFec) {
            receiver.enable_soft_audit();
        }
        receiver.exchange = input.exchange.take();
        if let Some(feed) = input.feed.take() {
            receiver.collect_first_pass(feed);
        }
        let mut blind = Vec::new();
        // Only one invocation owns this sidecar. Both receivers and their
        // inner hash wait use the same clock, before Hybrid priority gating.
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let mut trace = None;
        #[cfg(any(test, feature = "receiver-lab"))]
        let mut trace = self.execution.runtime.lineage.then(|| {
            crate::lineage::Trace::new(
                deadline - Duration::from_millis(self.execution.budget_ms(Task::Neural).unwrap()),
            )
        });
        let dx = input.dx.take();
        let frame = Frame {
            samples: audio,
            config: &self.cfg,
            time: utc,
            deadline,
            dx: dx.as_ref(),
        };
        let result = receiver.receive_traced(frame, trace.as_mut(), |row| {
            if self.execution.enabled(Task::HintRetry) {
                blind.push(row.clone());
            }
            input.emit(row)
        });
        #[cfg(any(test, feature = "receiver-lab"))]
        if let Some(record) = trace {
            record.attach(&mut input.trace);
        }
        self.screen
            .store(receiver.has_screener(), Ordering::Release);
        result?;
        if let Some(err) = model_error {
            return Err(err);
        }
        if self.execution.hints_to_nn() {
            // Only after both original blind searches close. Their callback
            // order, history commits, deadlines and FIFO are independent.
            let coordinates = input.take_hints().unwrap_or_default();
            if self.execution.enabled(Task::CrossFec) {
                // No access to input.emit, native seeds or publication from this adapter.
                input.trace = Some(
                    serde_json::json!({"soft":receiver.soft_audit(audio,&self.cfg,&coordinates,deadline,self.plan)}),
                );
                return Ok(vec![]);
            }
            let trace = receiver.retry_positions(
                audio,
                utc,
                &self.cfg,
                deadline,
                &coordinates,
                blind,
                |row| input.emit(row),
            );
            input.trace = Some(trace);
        }
        Ok(vec![])
    }
}

#[cfg(test)]
mod b9_neural {
    use super::*;
    use crate::new_hybrid::{runtime, Hybrid};
    use crate::{plan::Plan, SlotTimestamp};
    use std::{thread, time::Instant};
    #[test]
    fn isolated_errors_and_no_model_on_disabled_path() {
        assert!(Hybrid::new(Plan::default()).supplement.is_none());
        let mut joint = serde_json::to_value(Plan::default()).unwrap();
        joint["neural"] = serde_json::json!("v5");
        joint["observer"] = serde_json::json!(true);
        let plan = Plan::parse(&joint.to_string()).unwrap();
        assert!(Hybrid::new(plan).supplement.is_some());
        let screen = Arc::new(AtomicBool::new(false));
        let mut branch = branch(PathBuf::from("missing.onnx"), screen.clone(), plan);
        let utc = SlotTimestamp::parse("230208_140300").unwrap();
        let a = vec![0.; 180000];
        thread::scope(|scope| {
            let t = Instant::now();
            let (job, hints) =
                runtime::launch_n50(scope, Some(&mut branch), &utc, &a, t, true, None);
            assert!(hints.is_none());
            let outcome = job.unwrap().finish(t);
            assert_eq!(outcome.status, "error");
            assert!(
                outcome.error.is_some()
                    && outcome.rows.is_empty()
                    && !screen.load(Ordering::Acquire)
            );
        });
    }
}
