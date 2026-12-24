//! B25 Plus window recovery. Only the branch replay can install a sealed
//! prefix. Rebuild the delivery and peer cursors exactly once, then resume
//! with the ordinary B24 assignment in hybrid/native.rs and cycle.rs.
//! Causal inputs are read only through the boundary, never from N50 output.
use super::*;
#[cfg(any(test, feature = "receiver-lab"))]
use crate::capture;
use crate::decode::lib_wsjtx_plus::session::stages::Pending;
use crate::native::Outcome;
use crate::stream::session::StreamDecodedWithProvenance;
use serde_json::Value;
use sha2::{Digest, Sha256};
#[cfg(any(test, feature = "receiver-lab"))]
use std::path::Path;

pub(super) type Receipts = Vec<(f64, StreamDecodedWithProvenance)>;
pub(super) struct EarlyScan {
    pass: usize,
    band: usize,
    points: Vec<[u64; 3]>,
    outcomes: Option<Vec<Outcome>>,
}

impl EarlyScan {
    fn read(data: &Value, ordinal: usize) -> Result<Self, String> {
        if data["phase"] != "early" || data["scan"] != ordinal {
            return Err("inconsistent early scan order".into());
        }
        Ok(Self {
            pass: data["pass"].as_u64().ok_or("missing scan pass")? as usize,
            band: data["band"].as_u64().ok_or("missing scan band")? as usize,
            points: serde_json::from_value(data["points"].clone()).map_err(|e| e.to_string())?,
            // Scans without a recorded decision keep the scheduler's Unknown
            // entries. Missing evidence cannot authorize a miss-only retry.
            outcomes: None,
        })
    }

    fn attach(scans: &mut [Self], data: &Value) -> Result<(), String> {
        let ordinal = data["scan"].as_u64().ok_or("missing outcome ordinal")? as usize;
        let scan = scans.get_mut(ordinal).ok_or("outcomes before scan")?;
        if data["phase"] != "early"
            || data["pass"] != scan.pass
            || data["band"] != scan.band
            || scan.outcomes.is_some()
        {
            return Err("inconsistent early scan outcomes".into());
        }
        let outcomes: Vec<Outcome> =
            serde_json::from_value(data["outcomes"].clone()).map_err(|e| e.to_string())?;
        if outcomes.len() != scan.points.len() {
            return Err("early scan outcome count mismatch".into());
        }
        scan.outcomes = Some(outcomes);
        Ok(())
    }

    pub(super) fn publish(self, lane: crate::native::Lane) {
        lane.round(self.pass, self.band);
        lane.peaks(self.points.into_iter().map(|bits| {
            let [f, dt, score] = bits.map(f64::from_bits);
            (f, dt, score)
        }));
        if let Some(outcomes) = self.outcomes {
            lane.restore_outcomes(outcomes);
        }
    }
}

pub(super) struct Loaded {
    pub index: usize,
    pub stages: History,
    pub pending: Pending,
    pub prefix: Receipts,
    pub scans: Vec<EarlyScan>,
    pub n41: f64,
    pub n47: Option<f64>,
}

fn input(samples: &[f32], window: usize) -> String {
    let mut h = Sha256::new();
    for sample in &samples[..window * 3456] {
        h.update(sample.to_le_bytes());
    }
    format!("{:x}", h.finalize())
}
#[cfg(any(test, feature = "receiver-lab"))]
pub(super) fn save_early(
    stages: &History,
    pending: &Pending,
    lane: crate::native::Lane,
    utc: &SlotTimestamp,
    audio: &[f32],
    prefix: &Receipts,
    n41: f64,
) {
    #[cfg(any(test, feature = "receiver-lab"))]
    capture::record(
        "window_state",
        json!({
            "window":41,"utc":utc.format(),"prefix":prefix,"input":input(audio,41),
            "duration":n41,"program":lane.description(),"state":stages.window_state(pending)
        }),
    );
}
#[cfg(any(test, feature = "receiver-lab"))]
pub(super) fn save_delta(pending: &Pending, utc: &SlotTimestamp, audio: &[f32], n47: f64) {
    let (used, dd1) = pending.n47();
    // capture::Tape references the already-recorded native_view buffer.
    #[cfg(any(test, feature = "receiver-lab"))]
    capture::f64s(
        "window_delta",
        dd1,
        json!({
            "window":47,"utc":utc.format(),"input":input(audio,47),
            "duration":n47,"subtracted":used,
        }),
    );
}
#[cfg(any(test, feature = "receiver-lab"))]
fn block(root: &Path, slot: usize, meta: &Value) -> Result<Vec<f64>, String> {
    let offset = meta["offset"].as_u64().ok_or("missing N47 offset")? as usize;
    let end = offset.checked_add(180_000 * 8).ok_or("N47 overflow")?;
    if meta["kind"] != "f64le" || meta["bytes"] != 180_000 * 8 {
        return Err("invalid N47 PCM block".into());
    }
    let samples = capture::file(root, slot, "samples.bin")?;
    let bytes = samples.get(offset..end).ok_or("out of range N47 block")?;
    if meta["sha256"] != format!("{:x}", Sha256::digest(bytes)) {
        return Err("N47 PCM digest mismatch".into());
    }
    Ok(bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|b| f64::from_le_bytes(*b))
        .collect())
}
#[cfg(any(test, feature = "receiver-lab"))]
fn validate(v: &Value, utc: &SlotTimestamp, audio: &[f32], n: usize) -> Result<f64, String> {
    if v["window"] != n || v["utc"] != utc.format() || v["input"] != input(audio, n) {
        return Err(format!("incompatible N{n} time or input"));
    }
    v["duration"]
        .as_f64()
        .filter(|&t| t >= 0. && t.is_finite())
        .ok_or("missing window duration".into())
}
#[cfg(any(test, feature = "receiver-lab"))]
impl Hybrid {
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn resume_window(
        &mut self,
        root: &Path,
        slot: usize,
        utc: &SlotTimestamp,
        audio: &[f32],
        window: usize,
    ) -> Result<(), String> {
        if !matches!(window, 41 | 47) || self.resume.is_some() || audio.len() != 180_000 {
            return Err("expected one fresh N41 or N47 input".into());
        }
        let lane = self.program.execution.lane(Task::Plus);
        let mut stages = plus_owner(self.program.execution).ok_or("no Plus owner")?;
        if !self.timeline.resets(utc) && lane.enabled(Stage::History) {
            let prior = self
                .stages
                .as_ref()
                .ok_or("missing Plus base")?
                .checkpoint()?;
            stages.restore(&prior)?;
        }
        let mut scans = vec![];
        let mut early = None;
        let mut delta = None;
        let mut n47 = None;
        let stream = capture::file(root, slot, "stages.jsonl")?;
        for line in stream.split(|&c| c == b'\n').filter(|s| !s.is_empty()) {
            let mut row: Value = serde_json::from_slice(line).map_err(|e| e.to_string())?;
            let data = row["value"].take();
            match row["stage"].as_str() {
                Some("native_scan") if data["lane"] == "plus" => {
                    scans.push(EarlyScan::read(&data, scans.len())?);
                }
                Some("native_scan_outcomes") if data["lane"] == "plus" => {
                    EarlyScan::attach(&mut scans, &data)?;
                }
                Some("window_state") => {
                    if early.is_some() {
                        return Err("duplicate early checkpoint".into());
                    }
                    early = Some(data);
                    if window == 41 {
                        break;
                    }
                }
                Some("window_delta") => {
                    n47 = Some(validate(&data, utc, audio, 47)?);
                    delta = Some((
                        serde_json::from_value(data["subtracted"].clone())
                            .map_err(|e| e.to_string())?,
                        block(root, slot, &row["block"])?,
                    ));
                    break;
                }
                _ => (),
            }
        }
        let mut state = early.ok_or("missing N41 checkpoint")?;
        let n41 = validate(&state, utc, audio, 41)?;
        if state["program"] != lane.description() || delta.is_some() != (window == 47) {
            return Err("missing N47 or incompatible Plus program, return to slot boundary".into());
        }
        let prefix = serde_json::from_value(state["prefix"].take()).map_err(|e| e.to_string())?;
        let pending = stages.load_window(utc, state["state"].take(), delta)?;
        self.resume = Some(Box::new(Loaded {
            index: window,
            stages,
            pending,
            prefix,
            scans,
            n41,
            n47,
        }));
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn b25_early_scan_outcomes_follow_original_rank_and_reject_bad_links() {
    let data = json!({"phase":"early","scan":0,"pass":1,"band":2,
                     "points":[[10,20,30],[40,50,60],[70,80,90]]});
    let mut scans = [EarlyScan::read(&data, 0).unwrap()];
    assert!(scans[0].outcomes.is_none());
    assert!(EarlyScan::read(&data, 1).is_err());
    let receipt = json!({"phase":"early","scan":0,"pass":1,"band":2,
                        "outcomes":["hit","unknown","miss"]});
    for (field, value) in [
        ("phase", json!("final")),
        ("scan", json!(1)),
        ("pass", json!(2)),
        ("band", json!(1)),
        ("outcomes", json!(["miss"])),
        ("outcomes", json!(["hit", "other", "miss"])),
    ] {
        let mut bad = receipt.clone();
        bad[field] = value;
        assert!(EarlyScan::attach(&mut scans, &bad).is_err());
        assert!(scans[0].outcomes.is_none());
    }
    EarlyScan::attach(&mut scans, &receipt).unwrap();
    assert_eq!(json!(scans[0].outcomes), receipt["outcomes"]);
    assert!(EarlyScan::attach(&mut scans, &receipt).is_err());

    let slot = crate::native::Slot::default();
    let plan = Plan::parse(include_str!("../configs/plus.json")).unwrap();
    let lane = plan.execution().unwrap().lane(Task::Plus);
    slot.drive(lane, Stage::Early, || {
        let [scan] = scans;
        scan.publish(lane);
        // Legacy prefix with no decision log must never count as a miss.
        EarlyScan::read(&data, 0).unwrap().publish(lane);
    });
    let first = slot.peek("plus", 0).unwrap().unwrap();
    assert_eq!((first.pass, first.band), (1, 2));
    assert_eq!(
        first.completed.unwrap().as_ref(),
        &[Outcome::Hit, Outcome::Unknown, Outcome::Miss]
    );
    let second = slot.peek("plus", 1).unwrap().unwrap();
    assert_eq!(second.completed.unwrap().as_ref(), &[Outcome::Unknown; 3]);
}

#[cfg(any(test, feature = "receiver-lab"))]
use crate::native::Stage;
