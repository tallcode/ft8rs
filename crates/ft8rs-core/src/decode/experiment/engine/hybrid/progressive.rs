//! Own the N41 observation and native schedule until the N50 consumer binds.
//! Prefix rows seed the internal peer channel exactly once. The stream client
//! has already observed them and must not wait for the whole slot.
use super::*;
use crate::decode::lib_wsjtx_plus::session::stages::Pending;
use crate::native::{Slot, Stage};
use crate::stream::{
    profile::{A7Snapshot, JtdxRestore, SlotRecovery},
    session::StreamDecodedWithProvenance as Row,
};
pub(crate) struct Progress {
    pub(super) schedule: Slot,
    pub(super) reset: bool,
    pending: Pending,
    prefix: Vec<Row>,
    subtracted: bool,
    pub(super) dx: Option<crate::decode::experiment::pursuit::Tap>,
}
impl Progress {
    /// Move the optional target mailbox with this slot, never with the session.
    pub(crate) fn attach_dx(&mut self, tap: crate::decode::experiment::pursuit::Tap) {
        self.dx = Some(tap);
    }

    pub(super) fn complete(
        self,
        feed: Option<&mpsc::Sender<Notice>>,
        gate: &mut Gate,
    ) -> native::Prepared {
        for row in self.prefix {
            gate.seed(&row.decode);
            if let Some(feed) = feed {
                let _ = feed.send(Notice::Plus(row, true));
            }
        }
        native::Prepared {
            pending: self.pending,
            shown: gate.snapshot(),
            n41: 0.,
            n47: 0.,
            lag: 0.,
        }
    }
}
fn window(samples: &[f32], len: usize) -> std::borrow::Cow<'_, [f32]> {
    if samples.len() >= len {
        return std::borrow::Cow::Borrowed(&samples[..len]);
    }
    let mut padded = vec![0.; len];
    padded[..samples.len()].copy_from_slice(samples);
    std::borrow::Cow::Owned(padded)
}
impl Hybrid {
    pub(crate) fn product_plan(config: &StreamDecodeConfig) -> Plan {
        let mut settings: serde_json::Value =
            serde_json::from_str(include_str!("../configs/current.json"))
                .expect("embedded FT8 plan");
        settings["branches"]["sic"] = json!(config.hybrid_sic);
        settings["branches"]["residual"] = json!(config.hybrid_sic);
        let plus = &mut settings["runtime"]["native"]["plus"];
        plus["ap"] = json!(config.lft8apon);
        plus["compatibility"] = json!(config.wsjtx_plus_compatibility);
        if !config.wsjtx_plus_candidate_retry {
            plus["post"] = json!([]);
        }
        let plan = Plan::parse(&settings.to_string()).expect("validated FT8 reception plan");
        // Waveform recovery and its terminal jobs are excluded from both
        // live FT8 configurations. Field remains part of the common search.
        assert!(!plan.branches.exp && !plan.runtime.tail.switches().into_iter().any(|on| on));
        plan
    }
    pub(crate) fn early(
        &mut self,
        utc: &SlotTimestamp,
        samples: &[f32],
        same_channel: bool,
        mut emit: impl FnMut(&Row),
    ) -> Progress {
        let _window = crate::reuse::Window::open();
        if same_channel {
            self.timeline.declare_continuation();
        }
        let reset = self.open_slot(utc);
        let schedule = Slot::default();
        let lane = self.program.execution.lane(Task::Plus);
        let mut prefix = Vec::new();
        let pending = schedule.drive(lane, Stage::Early, || {
            self.stages
                .as_mut()
                .unwrap()
                .early(utc, &window(samples, 141696), |r| {
                    emit(r);
                    prefix.push(r.clone());
                })
        });
        Progress {
            schedule,
            reset,
            pending,
            prefix,
            subtracted: false,
            dx: None,
        }
    }
    pub(crate) fn subtract(&self, state: &mut Progress, samples: &[f32]) {
        if state.subtracted {
            return;
        }
        let _window = crate::reuse::Window::open();
        let lane = self.program.execution.lane(Task::Plus);
        state.schedule.drive(lane, Stage::Subtract, || {
            self.stages
                .as_ref()
                .unwrap()
                .subtract(&mut state.pending, &window(samples, 162432))
        });
        state.subtracted = true;
    }
    pub(crate) fn finish(
        &mut self,
        time: &SlotTimestamp,
        mut state: Progress,
        samples: &[f32],
        mut recovery: SlotRecovery<'_>,
        mut emit: impl FnMut(Event),
    ) -> serde_json::Value {
        if !state.subtracted {
            self.subtract(&mut state, samples);
        }
        let _window = crate::reuse::Window::open();
        let schedule = state.schedule.clone();
        if recovery.jtdx_checkpoint.is_some() {
            schedule.watch_history();
        }
        self.prefix = Some(state);
        self.native_audio = (samples.len() != 180000).then(|| samples.to_vec());
        if let Some(deadline) = recovery.deadline {
            schedule.set_deadline(deadline);
        }
        // Native checkpoint rows precede admission. Persist them for crash
        // recovery but let the admitted event alone drive live publication.
        let mut flush = || {
            if let Some(callback) = recovery.jtdx_checkpoint.as_mut() {
                schedule.flush_history(|id, row| callback(id, row, false));
            }
        };
        let (_, _, _, stats) = self.run(time, &window(samples, 180000), |e| {
            flush();
            emit(e)
        });
        flush();
        self.native_audio = None;
        if let Some(checkpoint) = recovery.checkpoint {
            checkpoint(self.stages.as_ref().unwrap().live_checkpoint(time));
        }
        if let Some(checkpoint) = recovery.jtdx_checkpoint {
            self.partners
                .as_ref()
                .unwrap()
                .checkpoints(|id, update| checkpoint(id, update, false));
        }
        stats
    }
    pub(crate) fn diagnostics(&self) -> &crate::decode::experiment::ExperimentDiagnostics {
        &self.partners.as_ref().unwrap().diagnostics
    }
    pub(crate) fn restore_a7(&mut self, time: &SlotTimestamp, snapshot: A7Snapshot) {
        self.stages.as_mut().unwrap().restore_live(time, snapshot);
    }
    pub(crate) fn restore_jtdx(
        &mut self,
        primary: Option<JtdxRestore>,
        complement: Option<JtdxRestore>,
    ) {
        self.partners
            .as_mut()
            .unwrap()
            .restore_live(primary, complement);
    }
}
