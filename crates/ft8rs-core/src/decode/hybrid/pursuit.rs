//! The DX profile owns one private Hybrid receiver. Only that receiver's native
//! stream and neural observations can enter its supplemental search.
use super::{HybridSlotDecodeState, HybridStreamDecodeSession};
pub(crate) use crate::decode::experiment::pursuit::{annotate, parties, tones};
use crate::{
    decode::{
        dx::{dx_a8_config, dx_focus_config},
        experiment::pursuit::{History, Plan},
    },
    stream::{
        profile::SlotRecovery,
        session::{StreamDecodeProvenance as Source, StreamDecodedWithProvenance as Row},
        DecodeProfile, SlotTimestamp, StreamDecodeConfig,
    },
};
use serde_json::{json, Value};
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub(crate) struct Branch {
    hybrid: HybridStreamDecodeSession,
    history: History,
    previous: Option<SlotTimestamp>,
    config: StreamDecodeConfig,
    pub(crate) request: Value,
}

pub(crate) struct Stage {
    slot: HybridSlotDecodeState,
    plan: Option<Plan>,
    rows: Vec<Value>,
}

impl Stage {
    pub(crate) fn declare_continuation(&mut self) {
        self.slot.declare_continuation();
    }
    pub(crate) fn prepared(&self) -> bool {
        self.plan.is_some()
    }
    pub(crate) fn has_early(&self) -> bool {
        self.slot.progress.is_some()
    }
}

pub(crate) fn describe(row: &Row) -> Value {
    let d = &row.decode;
    let (sender, recipients, identity) = parties(d.msg.trim());
    let method = format!("{:?}", row.provenance);
    let source = match row.provenance {
        Source::Neural => "NN",
        Source::Experiment => "exp",
        _ => &method,
    };
    json!({"kind":"formal","text":d.msg.trim(),"freq":d.freq,"dt":d.dt,"snr":d.snr,
        "tones":d.itone.iter().map(ToString::to_string).collect::<String>(),
        "source":source,"method":method,"score":d.sync,"sender":sender,"recipients":recipients,
        "identity":identity,"metrics":{"sync":d.sync}})
}

impl Branch {
    pub(crate) fn new(config: &StreamDecodeConfig) -> Self {
        let clean =
            |s: &Option<String>| s.as_deref().unwrap_or_default().trim().to_ascii_uppercase();
        let request = json!({"target":clean(&config.hiscall),"my":clean(&config.mycall),
            "grid":clean(&config.hisgrid),"rx":config.nfqso,"nfa":config.nfa,
            "nfb":config.nfb,"fox":config.lhound});
        let mut primary = config.clone();
        primary.profile = DecodeProfile::Hybrid;
        primary.hybrid_callsign_filter = false;
        Self {
            hybrid: HybridStreamDecodeSession::new(primary),
            history: History::default(),
            previous: None,
            config: config.clone(),
            request,
        }
    }

    pub(crate) fn reconfigured(&self, config: &StreamDecodeConfig, reset: bool) -> Self {
        let mut next = Self::new(config);
        if !reset
            && next.request["target"] == self.request["target"]
            && next.request["my"] == self.request["my"]
            && self.config.nfa == config.nfa
            && self.config.nfb == config.nfb
        {
            next.history = self.history.clone();
            next.previous.clone_from(&self.previous);
        }
        next
    }

    pub(crate) fn learned_grid(&self) -> Option<String> {
        self.history.learned_grid()
    }

    fn search_request(&self) -> Value {
        let mut request = self.request.clone();
        let rx = self.config.nfqso;
        // Reuse the Fox search's low-audio region. A pinned low RX and
        // a direct operator call above that region in the preceding slot
        // justify trying both recipient positions on this slot only.
        if rx > 0.
            && rx <= 1000.
            && (self.config.nfa..=self.config.nfb).contains(&rx)
            && self
                .history
                .previous_operator_frequency()
                .is_some_and(|f| f > 1000.)
        {
            request["fox"] = Value::Bool(true);
        }
        request
    }

    pub(crate) fn start(&mut self) -> Stage {
        Stage {
            slot: self.hybrid.start_slot(),
            plan: None,
            rows: Vec::new(),
        }
    }

    pub(crate) fn early(
        &mut self,
        timestamp: &SlotTimestamp,
        stage: &mut Stage,
        samples: &[f32],
        mut send: impl FnMut(&Row) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.previous.as_ref().is_some_and(|prev| {
            prev.add_seconds(15) != *timestamp
                && !(stage.slot.same_channel && prev.add_seconds(30) == *timestamp)
        }) {
            self.history = History::default();
        }
        self.hybrid
            .decode_slot_nzhsym41_tagged(timestamp, &mut stage.slot, samples, |row| {
                stage.rows.push(describe(row));
                send(row)
            })
            .map(|_| ())
    }

    pub(crate) fn prepare(&mut self, stage: &mut Stage, samples: &[f32]) {
        self.hybrid.subtract_slot_nzhsym47(&mut stage.slot, samples);
        if samples.len() >= 141696 && self.request["target"] != "" {
            stage.plan = Some(Plan::prepare(
                &self.history,
                &self.search_request(),
                samples,
            ));
        }
    }

    fn focused(&self, plan: &Plan) -> Vec<StreamDecodeConfig> {
        let mut tasks = Vec::new();
        if plan.has_operator() && self.request["my"] != self.request["target"] {
            for &focus in plan.foci.iter().take(3) {
                if !plan.grid.is_empty() {
                    let mut a8 = dx_a8_config(&self.config, focus, &plan.grid);
                    a8.profile = DecodeProfile::WsjtxPlus;
                    tasks.push(a8);
                }
                tasks.push(dx_focus_config(&self.config, focus));
            }
        }
        tasks
    }

    pub(crate) fn neural(&self) -> (Option<Duration>, Option<String>) {
        let d = self.hybrid.last_diagnostics();
        (d.nn_finish, d.nn_error.clone())
    }

    pub(crate) fn finish(
        &mut self,
        timestamp: &SlotTimestamp,
        mut stage: Stage,
        samples: &[f32],
        deadline: Option<Instant>,
        send: impl Fn(&Row) + Sync,
        candidate: impl Fn(Value),
    ) -> Result<(), String> {
        let start = Instant::now();
        let Some(plan) = stage.plan.take() else {
            return self
                .hybrid
                .finish_slot_nzhsym50(
                    timestamp,
                    stage.slot,
                    samples,
                    SlotRecovery {
                        deadline,
                        ..Default::default()
                    },
                    |r| {
                        send(r);
                        Ok(())
                    },
                )
                .map(|_| ());
        };
        let (tap, inputs) = plan.register();
        if let Some(p) = stage.slot.progress.as_mut() {
            p.attach_dx(tap.clone());
        }
        for row in &stage.rows {
            tap.observe(row.clone());
        }
        let tasks = self.focused(&plan);
        let (tx, rx) = mpsc::channel();
        let hybrid = &mut self.hybrid;
        let rows = &mut stage.rows;
        let deliver = &send;
        let (shadows, result) = thread::scope(|scope| {
            let search =
                scope.spawn(move || plan.run(samples.to_vec(), inputs, start, 0., tx, deadline));
            let native = scope.spawn(move || {
                hybrid.finish_slot_nzhsym50(
                    timestamp,
                    stage.slot,
                    samples,
                    SlotRecovery {
                        deadline,
                        ..Default::default()
                    },
                    |row| {
                        let event = describe(row);
                        tap.observe(event.clone());
                        rows.push(event);
                        deliver(row);
                        Ok(())
                    },
                )
            });
            let focus = scope.spawn(move || {
                for task in tasks {
                    if start.elapsed() >= Duration::from_millis(2900)
                        || deadline.is_some_and(|d| Instant::now() >= d)
                    {
                        break;
                    }
                    let emit = |row: &Row| {
                        let mut row = row.clone();
                        row.provenance = Source::ContextRecovery;
                        deliver(&row);
                        Ok(())
                    };
                    if task.profile == DecodeProfile::Jtdx {
                        crate::stream::session::seeded_jtdx_session(task.clone_for_profile_jtdx())
                            .decode_slot_tagged(timestamp, samples, None, emit)?;
                    } else {
                        crate::decode::lib_wsjtx_plus::session::StreamDecodeSession::new_standalone(task)
                            .decode_slot_streaming_tagged_at(timestamp, samples, emit)?;
                    }
                }
                Ok::<_, String>(())
            });
            for row in rx {
                candidate(row);
            }
            let result = native
                .join()
                .expect("Hybrid worker")
                .map(|_| ())
                .and(focus.join().expect("focused worker"));
            (search.join().expect("target search").shadows, result)
        });
        self.history
            .update(&self.request, &mut stage.rows, samples, shadows);
        self.previous = Some(timestamp.clone());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{
        encode174_91::encode174_91, genft8::get_ft8_tones_from_codeword, packjt77::pack77_strict,
    };

    #[test]
    fn only_direct_previous_operator_contact_hints_at_split_reply() {
        let mut cfg = StreamDecodeConfig {
            profile: DecodeProfile::Dx,
            hiscall: Some("ZL7AA".into()),
            mycall: Some("K1ABC".into()),
            ..Default::default()
        };
        let mut branch = Branch::new(&cfg);
        let msg = "ZL7AA K1ABC R-11";
        let payload = pack77_strict(msg).unwrap();
        let mut row = Row {
            decode: crate::stream::StreamDecodedMessage {
                msg: msg.into(),
                freq: 1880.,
                dt: 0.3,
                snr: -11.,
                sync: 1.,
                itone: get_ft8_tones_from_codeword(&encode174_91(&payload)),
            },
            provenance: Source::Experiment,
        };
        branch
            .history
            .update(&branch.request, &mut [describe(&row)], &[], vec![]);
        cfg.nfqso = 450.;
        assert_eq!(
            branch.reconfigured(&cfg, false).search_request()["fox"],
            false
        );
        row.provenance = Source::Regular;
        branch
            .history
            .update(&branch.request, &mut [describe(&row)], &[], vec![]);
        assert_eq!(branch.search_request()["fox"], false);
        let mut moved = branch.reconfigured(&cfg, false);
        assert_eq!(moved.search_request()["fox"], true);
        assert_eq!(
            moved.reconfigured(&cfg, true).search_request()["fox"],
            false
        );
        cfg.mycall = Some("K1ABD".into());
        assert_eq!(
            moved.reconfigured(&cfg, false).search_request()["fox"],
            false
        );
        moved.history.update(&moved.request, &mut [], &[], vec![]);
        assert_eq!(moved.search_request()["fox"], false);
    }
}
