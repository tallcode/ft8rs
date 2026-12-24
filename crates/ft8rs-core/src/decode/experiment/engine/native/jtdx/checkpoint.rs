//! Exact *slot-boundary* state through ft8rs lib_jtdx/history.rs.
//! Keeps the native serde representation as a string so snapshot tooling
//! never rounds f32 signal matrices via a second JSON number conversion.

use super::*;
use sha2::{Digest, Sha256};

const FORMAT: &str = "jtdx.history.v2";

fn digest(data: &str) -> String {
    format!("{:x}", Sha256::digest(data.as_bytes()))
}

fn config_id(owner: &Owner, program: &Lane) -> String {
    // FEC port is selected for the *next* request. It has no mutable state.
    // Preserve the v2 history schema. A full branch must still validate
    // its upstream run and slot boundary before restoring any private state.
    let mut layout = program.description();
    layout.as_object_mut().unwrap().remove("fec");
    digest(
        &serde_json::to_string(&(&owner._config, layout)).expect("serializable JTDX configuration"),
    )
}

pub(crate) fn snapshot(owner: &Owner, program: &Lane) -> Value {
    if program.sic() || !program.enabled(Stage::History) {
        return Value::Null;
    }
    let data = serde_json::to_string(&owner.history()).expect("serializable JTDX history");
    json!({
        "format": FORMAT, "owner":program.label(), "config":config_id(owner,program),
        "sha256":digest(&data), "native":data,
    })
}

pub(super) fn capture(owner: &Owner, program: &Lane, boundary: &str) {
    #[cfg(any(test, feature = "receiver-lab"))]
    if crate::capture::enabled() {
        program.note(
            Stage::History,
            json!({
                "boundary":boundary, "checkpoint":snapshot(owner, program),
            }),
        );
    }
}

pub(crate) fn restore(owner: &mut Owner, program: &Lane, checkpoint: &Value) -> Result<(), String> {
    if !program.enabled(Stage::History) || program.sic() {
        return Err("JTDX cold and SIC owners do not accept history".into());
    }
    if checkpoint["format"] != FORMAT
        || checkpoint["owner"] != program.label()
        || checkpoint["config"] != config_id(owner, program)
        || owner._config.nagcc != program.agc()
        || owner._config.lft8apon != program.ap()
        || owner._config.nft8cycles != program.cycles()
    {
        return Err("incompatible JTDX history configuration".into());
    }
    let data = checkpoint["native"]
        .as_str()
        .ok_or("missing JTDX history")?;
    if checkpoint["sha256"] != digest(data) {
        return Err("corrupt JTDX history".into());
    }
    // Never merge calls from a previous run. Validate the reconstructed
    // owner before publication, including vector lengths indexed by kernels.
    let mut fresh = build(owner._config.clone(), program);
    fresh.restore_history(JtdxRestore {
        completed: Some(Box::new(
            serde_json::from_str(data).map_err(|err| err.to_string())?,
        )),
        partial: Vec::new(),
    });
    let baseline = ft8_mod1::Ft8Mod1::default();
    let state = &fresh._state;
    let book = serde_json::to_value(fresh.book.snapshot()).map_err(|err| err.to_string())?;
    if state.even.len() != baseline.even.len()
        || state.odd.len() != baseline.odd.len()
        || state.calldteven.len() != baseline.calldteven.len()
        || state.calldtodd.len() != baseline.calldtodd.len()
        || state.incall.len() != baseline.incall.len()
        || book["calls10"].as_array().map(Vec::len) != Some(1 << 10)
        || book["calls12"].as_array().map(Vec::len) != Some(1 << 12)
        || (!fresh.ft8b_workspaces.is_empty()
            && fresh.ft8b_workspaces.len() != jtdx_decode_bands(&fresh._config).len())
    {
        return Err("invalid JTDX history shape".into());
    }
    *owner = fresh;
    Ok(())
}
