//! B25. Save after NativeSnapshot was consumed by Plus. Peer and SIC channels
//! are per-window, never reopened. Includes Field AP native pair observations.
//! Uses B24 src/native/jtdx/checkpoint.rs and ft8rs 7271a73 hybrid/field.rs.
use super::*;

impl Partners {
    pub(crate) fn checkpoint(&self, program: &Execution) -> Result<Value, String> {
        if self.snapshot.is_some() {
            return Err("uncommitted Plus peer update".into());
        }
        Ok(json!({
            "jtdx":self.ordinary.as_ref().map(|s| Jtdx::snapshot(s,&program.lane(Task::Jtdx))),
            "agc":self.agc.as_ref().map(|s| Jtdx::snapshot(s,&program.lane(Task::Agc))),
            "field":self.history.as_ref().map(field::History::b25_save),
        }))
    }

    pub(crate) fn restore(&mut self, state: &Value, parent: &Execution) -> Result<(), String> {
        // Validate with the actual parent lane even if a compatible solver
        // binding changes in this suffix. Never rewrite its configuration id.
        for (name, task, s) in [
            ("jtdx", Task::Jtdx, &mut self.ordinary),
            ("agc", Task::Agc, &mut self.agc),
        ] {
            let frozen = state.get(name).ok_or("missing native lane checkpoint")?;
            match s {
                Some(owner) if parent.lane(task).enabled(crate::native::Stage::History) => {
                    Jtdx::restore(owner, &parent.lane(task), frozen)?;
                }
                _ if frozen.is_null() => (),
                _ => return Err(format!("unexpected {name} history")),
            }
        }
        let field = state.get("field").ok_or("missing Field checkpoint")?;
        match &mut self.history {
            Some(h) => {
                h.b25_load(serde_json::from_value(field.clone()).map_err(|e| e.to_string())?)
            }
            None if field.is_null() => Ok(()),
            None => Err("unexpected Field history".into()),
        }
    }
}
