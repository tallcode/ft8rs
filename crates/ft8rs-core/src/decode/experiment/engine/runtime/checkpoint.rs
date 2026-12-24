//! B25, atomic slot-boundary checkpoint for B21 continuity and B24 lane state.
//! Save before select() and after all previous workers joined. Never serialize
//! event queue addresses, callbacks, live workspaces, clocks or model weights.
//! Shared asset hashes and the parent tape are checked by the replay CLI.
use super::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const FORMAT: &str = "b25.ft8.boundary.v1";

fn digest(value: &Value) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(value).expect("JSON value"))
    )
}

fn state_compatibility(mut plan: Value) -> Value {
    // Routes own no cross-slot state and have no write access to native
    // history. Only solver bindings may change within the native programs.
    // Everything else, including AP scope, history and cycles, must match.
    if let Some(runtime) = plan["runtime"].as_object_mut() {
        runtime.remove("routes");
        if let Some(native) = runtime.get_mut("native").and_then(Value::as_object_mut) {
            native.remove("graph_fec");
            for owner in ["plus", "jtdx", "agc"] {
                if let Some(fields) = native.get_mut(owner).and_then(Value::as_object_mut) {
                    fields.remove("fec");
                }
            }
        }
    }
    plan
}

fn hashes(state: &Value) -> Value {
    if state.is_null() {
        return Value::Null;
    }
    let mut signatures = json!({});
    for (key, input) in [
        ("plus", &state["plus"]),
        ("jtdx", &state["partners"]["jtdx"]),
        ("agc", &state["partners"]["agc"]),
        ("field", &state["partners"]["field"]),
        ("gate", &state["supplement"]["state"]["gate"]),
        ("reference", &state["supplement"]["state"]["reference"]),
    ] {
        signatures[key] = if input.is_null() {
            Value::Null
        } else {
            Value::String(digest(input))
        };
    }
    signatures
}

impl<'a> Replay<'a> {
    fn history_as(&self, plan: Plan) -> Result<Value, String> {
        let Some(owner) = &self.session else {
            return Ok(Value::Null);
        };
        let (channel, dial) = self.channel.ok_or("missing session channel")?;
        if owner.timeline.declared || owner.period == 0 {
            return Err("receiver is not between slots".into());
        }
        let last = owner
            .timeline
            .last
            .as_ref()
            .ok_or("missing previous time")?;
        let program = plan.execution()?;
        Ok(json!({
            "source":channel, "dial":dial,"last":last.format(), "period":owner.period,
            "plus":owner.stages.as_ref().map(|s|s.checkpoint()).transpose()?,
            "partners":owner.partners.as_ref().map(|p|p.checkpoint(&program)).transpose()?,
            "supplement":owner.supplement.as_ref().map(|s|s.checkpoint()).transpose()?,
        }))
    }
    pub(crate) fn state_hash(&self) -> Result<String, String> {
        Ok(digest(&self.history_as(self.plan)?))
    }
    pub(crate) fn history_hashes(&self) -> Result<Value, String> {
        Ok(hashes(&self.history_as(self.plan)?))
    }

    pub(crate) fn checkpoint(&self, slot: usize, line: &str) -> Result<Value, String> {
        let history = self.history_as(self.plan)?;
        let mut body = json!({"format":FORMAT,"slot":slot,"line":line,"plan":self.plan,
                            "state_sha256":digest(&history),"owners":hashes(&history)});
        body["history"] = history;
        let sha = digest(&body);
        let mut v = json!({"sha256":sha});
        v["body"] = body;
        Ok(v)
    }

    pub(crate) fn restore(
        &mut self,
        slot: usize,
        line: &str,
        group: &'a str,
        dial: Option<u64>,
        checkpoint: &Value,
    ) -> Result<(), String> {
        if self.channel.is_some() || self.session.is_some() {
            return Err("restore requires a fresh Replay owner".into());
        }
        let body = &checkpoint["body"];
        if body["format"] != FORMAT
            || body["slot"] != slot
            || body["line"] != line
            || checkpoint["sha256"] != digest(body)
        {
            return Err("incompatible or damaged slot boundary".into());
        }
        let parent = Plan::parse(&body["plan"].to_string())?;
        if json!(parent) != body["plan"] {
            return Err("inconsistent parent plan".into());
        }
        // A reset removes every history dependency. It does not discard the
        // parent numerical index. Its RTEN keys identify backend and batch,
        // while the worker count is pinned here for the entire fork.
        if self.plan.runtime.rten_threads != parent.runtime.rten_threads {
            return Err("incompatible RTEN worker count for imported computations".into());
        }
        let state = &body["history"];
        if body["state_sha256"] != digest(state) || hashes(state) != body["owners"] {
            return Err("damaged receiver history".into());
        }
        let columns: Vec<_> = line.split('\t').collect();
        if columns.len() != 5 || columns[0] != group {
            return Err("source does not match slot".into());
        }
        match columns[3] {
            // select() will create a fresh owner under the new validated
            // plan. No state from an earlier channel crosses this boundary.
            "0" => return Ok(()),
            "1" => (),
            _ => return Err("invalid continuity flag".into()),
        }
        if state_compatibility(json!(parent)) != state_compatibility(json!(self.plan)) {
            return Err("incompatible historical configuration".into());
        }
        if state["source"] != group || state["dial"] != json!(dial) {
            return Err("session channel mismatch".into());
        }
        let mut owner = Hybrid::new(self.plan);
        owner.period = state["period"]
            .as_u64()
            .filter(|&n| n > 0 && n <= slot as u64)
            .ok_or("invalid period")?;
        owner.timeline.last = Some(SlotTimestamp::parse(
            state["last"].as_str().ok_or("missing last UTC")?,
        )?);
        if let Some(s) = &mut owner.stages {
            s.restore(state["plus"].as_str().ok_or("missing Plus checkpoint")?)?;
        }
        if let Some(p) = &mut owner.partners {
            p.restore(&state["partners"], &parent.execution()?)?;
        }
        if let Some(n) = &mut owner.supplement {
            n.restore(&state["supplement"])?;
        }
        let candidate = Self {
            plan: self.plan,
            channel: Some((group, dial)),
            session: Some(owner),
        };
        // Compare the *reconstructed* memory to the exact parent state before
        // publishing the replacement. This also detects missing or extra lanes.
        // The fingerprint must be computed with the producer's binding.
        // The new solver is selected only when the suffix starts running.
        if digest(&candidate.history_as(parent)?) != body["state_sha256"] {
            return Err("restored owner state differs from checkpoint".into());
        }
        *self = candidate;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SOURCE: &str = "fixture";
    const LINE: &str = "fixture\t1\t230208_140315\t1\tunused.wav";

    fn baseline() -> Replay<'static> {
        let mut replay = Replay::new(Plan::parse(include_str!("../configs/plus.json")).unwrap());
        let (s, _) = replay.select(SOURCE, None, false).unwrap();
        assert!(!s.open_slot(&SlotTimestamp::parse("230208_140300").unwrap()));
        s.period = 1;
        replay
    }
    #[test]
    fn b25_restore_is_exact_and_one_time() {
        let r = baseline();
        let saved = r.checkpoint(1, LINE).unwrap();
        let mut copy = Replay::new(r.plan);
        copy.restore(1, LINE, SOURCE, None, &saved).unwrap();
        assert_eq!(copy.state_hash().unwrap(), r.state_hash().unwrap());
        assert!(copy.restore(1, LINE, SOURCE, None, &saved).is_err());
        let (session, reset) = copy.select(SOURCE, None, true).unwrap();
        assert!(!reset);
        assert!(!session.open_slot(&SlotTimestamp::parse("230208_140315").unwrap()));
    }
    #[test]
    fn b25_wrong_slot_channel_plan_and_corruption_are_rejected_atomically() {
        let r = baseline();
        let mut saved = r.checkpoint(1, LINE).unwrap();
        let mut copy = Replay::new(r.plan);
        assert!(copy.restore(2, LINE, SOURCE, None, &saved).is_err());
        assert!(copy
            .restore(1, LINE, SOURCE, Some(14074000), &saved)
            .is_err());
        let mut other = Replay::new(Plan::default());
        assert!(other.restore(1, LINE, SOURCE, None, &saved).is_err());
        saved["body"]["history"]["last"] = json!("230208_140315");
        assert!(copy.restore(1, LINE, SOURCE, None, &saved).is_err());
        assert!(copy.session.is_none() && copy.channel.is_none());
    }
    #[test]
    fn b25_reset_fork_has_no_history_dependency_but_keeps_the_rten_pin() {
        let reset = "fixture\t0\t230208_140300\t0\tunused.wav";
        let plan = Plan::parse(include_str!("../configs/plus.json")).unwrap();
        let source = Replay::new(plan);
        let saved = source.checkpoint(0, reset).unwrap();
        let mut alternate = Plan::parse(include_str!("../configs/current.json")).unwrap();
        let mut fork = Replay::new(alternate);
        fork.restore(0, reset, SOURCE, None, &saved).unwrap();
        assert!(fork.session.is_none() && fork.channel.is_none());
        let (owner, reset_owner) = fork.select(SOURCE, None, false).unwrap();
        assert!(reset_owner && owner.period == 0 && owner.timeline.last.is_none());
        assert!(owner.supplement.is_some());

        alternate.runtime.rten_threads = 2;
        let mut other = Replay::new(alternate);
        assert!(other.restore(0, reset, SOURCE, None, &saved).is_err());
        assert!(other.session.is_none() && other.channel.is_none());

        // Even an explicit reset must verify the sealed parent state.
        let mut corrupt = saved;
        corrupt["body"]["state_sha256"] = json!("wrong digest");
        corrupt["sha256"] = json!(digest(&corrupt["body"]));
        let mut pristine = Replay::new(plan);
        assert!(pristine.restore(0, reset, SOURCE, None, &corrupt).is_err());
    }
    #[test]
    fn b25_suffix_changes_never_allow_an_ap_or_history_rewrite() {
        let p = Plan::parse(include_str!("../configs/current.json")).unwrap();
        let original = json!(p);
        let mut updated = original.clone();
        updated["runtime"]["native"]["plus"]["fec"] = json!("other");
        updated["runtime"]["routes"] = json!([]);
        assert_eq!(
            state_compatibility(original.clone()),
            state_compatibility(updated.clone())
        );
        updated["runtime"]["native"]["jtdx"]["history"] = json!("cold");
        assert_ne!(state_compatibility(original), state_compatibility(updated));
    }
}
