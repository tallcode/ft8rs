//! The only complete receiver invocations in B24 native code. Accessible
//! only to the original-control CLI. No routes, fallback or Hybrid here.
use super::{Jtdx, Slot, Stage};
use crate::stream::{
    session::StreamDecodedWithProvenance as Row, DecodeProfile, SlotTimestamp, StreamDecodeConfig,
};
use serde_json::{json, Value};
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn restore(v: &Value) -> Result<Value, String> {
    let plan: crate::plan::Plan =
        serde_json::from_value(v["plan"].clone()).map_err(|e| e.to_string())?;
    let e = plan.execution()?;
    let task = match v["lane"].as_str() {
        Some("jtdx") => crate::plan::Task::Jtdx,
        Some("agc") => crate::plan::Task::Agc,
        _ => return Err("invalid owner".into()),
    };
    if !e.enabled(task) {
        return Err("missing owner".into());
    }
    let lane = e.lane(task);
    let cfg = StreamDecodeConfig {
        profile: DecodeProfile::Jtdx,
        cooperative_realtime: true,
        hybrid_sic: e.branches.sic,
        hybrid_nn_model: None,
        nagcc: lane.agc(),
        ..Default::default()
    };
    let utc = SlotTimestamp::parse(v["utc"].as_str().ok_or("utc")?).map_err(|_| "invalid UTC")?;
    let bits: Vec<u32> = serde_json::from_value(v["bits"].clone()).map_err(|e| e.to_string())?;
    if bits.len() != 180000 {
        return Err("invalid PCM".into());
    }
    let pcm: Vec<_> = bits.into_iter().map(f32::from_bits).collect();
    let mut owner = Jtdx::build(cfg, &lane);
    if v["stage"] == "native_round" {
        let mut events = vec![];
        let schedule = Slot::default();
        let residual = schedule.drive(lane, Stage::Finish, || {
            Jtdx::resume_round(&mut owner, &lane, &utc, &v["value"], pcm, |r| {
                events.push(describe(r));
                Ok(())
            })
        })?;
        // Compare every ordered observation, including the actual AGC/bypass
        // pair. A matching batch length alone cannot certify a pass restart.
        let mut scans = Vec::new();
        loop {
            match schedule.peek_misses(lane.label(), scans.len()) {
                Some(Ok(scan)) => scans.push(json!([
                    scan.pass,
                    scan.band,
                    scan.agc,
                    scan.points
                        .iter()
                        .map(|p| [p.f.to_bits(), p.dt.to_bits(), p.score.to_bits()])
                        .collect::<Vec<_>>(),
                    scan.completed.as_deref()
                ])),
                Some(Err("not_triggered")) => break,
                _ => return Err("incomplete native round".into()),
            }
        }
        return Ok(
            json!({"events":events,"after":Jtdx::snapshot(&owner,&lane)["sha256"],
            "residual":residual,"scans":scans}),
        );
    }
    Jtdx::restore(&mut owner, &lane, &v["history"])?;
    let mut events = vec![];
    Slot::default().drive(lane, Stage::Finish, || {
        Jtdx::receive(&mut owner, &lane, &utc, &pcm, |r| {
            events.push(describe(r));
            Ok(())
        })
    })?;
    Ok(json!({"events":events,"after":Jtdx::snapshot(&owner,&lane)["sha256"]}))
}
fn describe(r: &Row) -> Value {
    let m = &r.decode;
    json!({"msg":m.msg,"f":m.freq,"dt":m.dt,"snr":m.snr,"tones":crate::digits(&m.itone),"provenance":format!("{:?}",r.provenance)})
}
