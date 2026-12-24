//! B25. Causal single-owner checkpoint at the entrance of native block 4.
//! Source contracts: ft8rs 7271a73 lib_jtdx/{mod,history,ft8_mod1}.rs,
//! ft8_downsample.rs, ft8b/state.rs. The captured PCM precedes both half-
//! sample transforms. The same command stream regenerates rounds 4..=9,
//! including candidate order, native hint updates, SIC and final history.
//! No prefix message is re-emitted. Hybrid peers require a joint slot fork.
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize)]
struct Pending {
    utc: String,
    history: Value,
    banks: Vec<String>,
    // Previous emissions influence admission and final average DT. The
    // average calculation only reads dt and the ordered length.
    dt: Vec<u64>,
    allmessages: Vec<String>,
    allsnrs: Vec<i32>,
    allfreq: Vec<f32>,
    ndecodes: usize,
    nmsg: usize,
    nfawide: i32,
    nfbwide: i32,
    forcedt: f32,
    lagcc: bool,
    lagccbail: bool,
    lqsomsgdcd: bool,
    lft8sdec: bool,
    lrepliedother: bool,
    evencopy: Vec<ft8_mod1::OddEvenMessage>,
    oddcopy: Vec<ft8_mod1::OddEvenMessage>,
    msgsrcvd: Vec<String>,
}
fn digest(input: &[f32]) -> String {
    let bytes: Vec<u8> = input.iter().flat_map(|v| v.to_le_bytes()).collect();
    format!("{:x}", Sha256::digest(bytes))
}
fn seal(state: &str, pcm: &[f32]) -> String {
    let mut h = Sha256::new();
    h.update(b"jtdx.block4.v1");
    h.update(state.as_bytes());
    h.update(digest(pcm));
    format!("{:x}", h.finalize())
}
pub(super) fn save(frame: &Frame<'_>, time: &SlotTimestamp) {
    let lane = frame.program;
    if !crate::capture::enabled() || lane.sic() || !lane.enabled(Stage::History) {
        return;
    }
    let owner = &*frame.owner;
    let s = &owner._state;
    let pending = Pending {
        utc: time.format(),
        history: snapshot(owner, &lane),
        banks: owner
            .ft8b_workspaces
            .iter()
            .map(|w| w.b25_pending())
            .collect(),
        dt: frame.decoded.iter().map(|m| m.dt.to_bits()).collect(),
        allmessages: s.allmessages.clone(),
        allsnrs: s.allsnrs.clone(),
        allfreq: s.allfreq.clone(),
        ndecodes: s.ndecodes,
        nmsg: s.nmsg,
        nfawide: s.nfawide,
        nfbwide: s.nfbwide,
        forcedt: s.forcedt,
        lagcc: s.lagcc,
        lagccbail: s.lagccbail,
        lqsomsgdcd: s.lqsomsgdcd,
        lft8sdec: s.lft8sdec,
        lrepliedother: s.lrepliedother,
        evencopy: s.evencopy.clone(),
        oddcopy: s.oddcopy.clone(),
        msgsrcvd: s.msgsrcvd.clone(),
    };
    let state = serde_json::to_string(&pending).expect("finite JTDX pass state");
    #[cfg(any(test, feature = "receiver-lab"))]
    crate::capture::pcm(
        "native_round",
        &s.dd8,
        json!({
            "format":"jtdx.block4.v1","lane":lane.label(),"pass":4,
            "sha256":seal(&state,&s.dd8),"state":state
        }),
    );
}
pub(super) fn done(frame: &Frame<'_>) {
    if crate::capture::enabled() && frame.program.enabled(Stage::History) && !frame.program.sic() {
        frame.program.note(
            Stage::Finish,
            json!({"residual":digest(&frame.owner._state.dd8)}),
        );
    }
}
pub(crate) fn resume(
    owner: &mut Owner,
    lane: &Lane,
    time: &SlotTimestamp,
    checkpoint: &Value,
    pcm: Vec<f32>,
    mut emit: impl FnMut(&Row) -> Result<(), String>,
) -> Result<String, String> {
    let bytes = checkpoint["state"].as_str().ok_or("missing round state")?;
    if lane.cycles() < 2
        || lane.sic()
        || !lane.enabled(Stage::History)
        || checkpoint["format"] != "jtdx.block4.v1"
        || checkpoint["pass"] != 4
        || checkpoint["lane"] != lane.label()
        || pcm.len() != ft8_mod1::NPS
        || !pcm.iter().all(|v| v.is_finite())
        || checkpoint["sha256"] != seal(bytes, &pcm)
    {
        return Err("incompatible JTDX round boundary".into());
    }
    let pending: Pending = serde_json::from_str(bytes).map_err(|e| e.to_string())?;
    if pending.utc != time.format()
        || pending.lagcc != lane.agc()
        || pending.dt.len() != pending.ndecodes
        || pending.dt.iter().any(|&b| !f64::from_bits(b).is_finite())
    {
        return Err("invalid UTC, view, or commit count".into());
    }
    let mut fresh = build(owner._config.clone(), lane);
    restore(&mut fresh, lane, &pending.history)?;
    // Compile first. begin_slot clears the ephemeral banks; repopulate them
    // only afterwards. Neither slot preparation nor prefix scans are called.
    let plan = passes::Plan::compile(&mut fresh);
    if fresh.ft8b_workspaces.len() != pending.banks.len() {
        return Err("JTDX round workspace count".into());
    }
    for (bank, bytes) in fresh.ft8b_workspaces.iter_mut().zip(pending.banks) {
        bank.b25_resume_pending(&bytes)?;
    }
    let s = &mut fresh._state;
    macro_rules! restore_vec {
        ($($id:ident),+) => { $(if pending.$id.len()!=s.$id.len(){return Err(concat!("bad JTDX round state ",stringify!($id)).into())}
        s.$id=pending.$id;)+ };
    }
    restore_vec!(allmessages, allsnrs, allfreq, evencopy, oddcopy, msgsrcvd);
    s.dd8 = pcm;
    s.ndecodes = pending.ndecodes;
    s.nmsg = pending.nmsg;
    s.nfawide = pending.nfawide;
    s.nfbwide = pending.nfbwide;
    s.forcedt = pending.forcedt;
    s.lagcc = pending.lagcc;
    s.lagccbail = pending.lagccbail;
    s.lqsomsgdcd = pending.lqsomsgdcd;
    s.lft8sdec = pending.lft8sdec;
    s.lrepliedother = pending.lrepliedother;
    let decoded = pending
        .dt
        .into_iter()
        .map(|d| StreamDecodedMessage {
            dt: f64::from_bits(d),
            freq: 0.,
            snr: 0.,
            sync: 0.,
            msg: String::new(),
            itone: [0; 79],
        })
        .collect();
    let mut frame = Frame {
        owner: &mut fresh,
        program: *lane,
        interval: IntervalKind::from_timestamp(time),
        decoded,
        emit: &mut emit,
    };
    lane.run(Stage::Passes, || plan.execute(&mut frame, time, 4))?;
    lane.run(Stage::Finish, || frame.finish());
    let residual = digest(&frame.owner._state.dd8);
    *owner = fresh;
    Ok(residual)
}
