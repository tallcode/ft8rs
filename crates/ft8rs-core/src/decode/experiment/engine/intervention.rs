//! B25. One sealed parent FEC invocation can be recomputed on a causal fork.
//! Match the execution position AND actual numerical input. A different
//! upstream branch must not redirect the request to a later similar call.
//! Only this leaf bypasses the pure-result store. The owner still performs
//! all retry, waveform, history, cancellation and delivery decisions.
use crate::native::{
    fec::{JtdxFec, PlusFec, Solver},
    Lane, Stage,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Choice {
    Repeat,
    Plus,
    Jtdx,
    PlusBp,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    seq: usize,
    solver: Choice,
}

// Deliberately no deserialization of result, word, output or hard decisions.
#[derive(Deserialize)]
struct Row {
    seq: usize,
    stage: String,
    value: Input,
    block: Block,
}
#[derive(Deserialize)]
struct Block {
    kind: String,
    bytes: usize,
    sha256: String,
}
#[derive(Deserialize)]
struct Input {
    lane: String,
    phase: Stage,
    pass: usize,
    band: usize,
    rank: usize,
    trial_id: usize,
    implementation: String,
    fec: String,
    // Plus
    metric: Option<usize>,
    ap: Option<usize>,
    maxosd: Option<isize>,
    mask: Option<Vec<usize>>,
    // JTDX
    kernel: Option<String>,
    parameter: Option<usize>,
    apmask: Option<Vec<usize>>,
    metric_id: Option<usize>,
    isubp1: Option<usize>,
    isubp2: Option<usize>,
    iaptype: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend {
    Plus(PlusFec),
    Jtdx(JtdxFec, Solver),
}
impl Backend {
    fn implementation(self) -> &'static str {
        match self {
            Self::Plus(p) => p.implementation(),
            Self::Jtdx(j, k) => j.implementation(k),
        }
    }
    fn kernel(self) -> &'static str {
        match self {
            Self::Plus(_) => "bp_osd",
            Self::Jtdx(_, Solver::Bp) => "bp",
            Self::Jtdx(_, Solver::Osd) => "osd",
        }
    }
    fn select(self, requested: Choice) -> Result<Self, String> {
        Ok(match (self, requested) {
            (v, Choice::Repeat) => v,
            (Self::Plus(_), Choice::Plus) => Self::Plus(PlusFec::Plus),
            (Self::Plus(_), Choice::Jtdx) => Self::Plus(PlusFec::Jtdx),
            (Self::Jtdx(_, k), Choice::Jtdx) => Self::Jtdx(JtdxFec::Jtdx, k),
            (Self::Jtdx(_, Solver::Bp), Choice::PlusBp) => Self::Jtdx(JtdxFec::PlusBp, Solver::Bp),
            _ => return Err("incompatible native FEC override".into()),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Detail {
    Plus {
        metric: usize,
        ap: usize,
    },
    Jtdx {
        metric_id: usize,
        isubp1: Option<usize>,
        isubp2: usize,
        iaptype: i32,
    },
}

struct Target {
    request: Request,
    slot: usize,
    lane: String,
    phase: Stage,
    position: (usize, usize, usize),
    trial_id: usize,
    original: Backend,
    selected: Backend,
    detail: Detail,
    parameter: isize,
    mask: [i8; 174],
    digest: String,
    calls: usize,
    invalid: Option<&'static str>,
}

impl Target {
    fn load(request: Request, slot: usize, line: &[u8]) -> Result<Self, String> {
        let Row {
            seq,
            stage,
            value: v,
            block,
        } = serde_json::from_slice(line).map_err(|e| e.to_string())?;
        if seq != request.seq
            || block.sha256.len() != 64
            || !block.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("attempt sequence or input digest mismatch".into());
        }
        let (original, detail, parameter, positions) =
            match (stage.as_str(), v.lane.as_str(), v.phase) {
                ("native_plus_fec", "plus", Stage::Early | Stage::Final)
                    if block.kind == "f64le" && block.bytes == 174 * 8 =>
                {
                    let p = match v.fec.as_str() {
                        "plus" => PlusFec::Plus,
                        "jtdx" => PlusFec::Jtdx,
                        _ => return Err("invalid Plus binding".into()),
                    };
                    let param = v
                        .maxosd
                        .filter(|k| matches!(*k, -1 | 2))
                        .ok_or("missing Plus budget")?;
                    let detail = Detail::Plus {
                        metric: v.metric.ok_or("missing metric")?,
                        ap: v.ap.ok_or("missing AP")?,
                    };
                    (
                        Backend::Plus(p),
                        detail,
                        param,
                        v.mask.ok_or("missing Plus mask")?,
                    )
                }
                ("native_jtdx_fec", "jtdx" | "agc", Stage::Finish)
                    if block.kind == "f32le" && block.bytes == 174 * 4 =>
                {
                    let j = match v.fec.as_str() {
                        "jtdx" => JtdxFec::Jtdx,
                        "plus_bp" => JtdxFec::PlusBp,
                        _ => return Err("invalid JTDX binding".into()),
                    };
                    let (k, param) = match (v.kernel.as_deref(), v.parameter) {
                        (Some("bp"), Some(30)) => (Solver::Bp, 30),
                        (Some("osd"), Some(depth @ 3..=5)) => (Solver::Osd, depth as isize),
                        _ => return Err("invalid JTDX kernel or budget".into()),
                    };
                    let detail = Detail::Jtdx {
                        metric_id: v.metric_id.ok_or("missing metric ordinal")?,
                        isubp1: v.isubp1,
                        isubp2: v.isubp2.ok_or("missing subpass")?,
                        iaptype: v.iaptype.ok_or("missing prior")?,
                    };
                    (
                        Backend::Jtdx(j, k),
                        detail,
                        param,
                        v.apmask.ok_or("missing JTDX mask")?,
                    )
                }
                _ => return Err("expected a native Plus, JTDX or AGC FEC attempt".into()),
            };
        if original.implementation() != v.implementation {
            return Err("changed parent solver implementation".into());
        }
        let selected = original.select(request.solver)?;
        let mut mask = [0i8; 174];
        for bit in positions {
            if bit >= mask.len() || mask[bit] != 0 {
                return Err("invalid or repeated AP bit".into());
            }
            mask[bit] = 1;
        }
        Ok(Self {
            request,
            slot,
            lane: v.lane,
            phase: v.phase,
            position: (v.pass, v.band, v.rank),
            trial_id: v.trial_id,
            original,
            selected,
            detail,
            parameter,
            mask,
            digest: block.sha256,
            calls: 0,
            invalid: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn pick(
        &mut self,
        lane: Lane,
        trial_id: usize,
        source: Backend,
        detail: Detail,
        parameter: isize,
        mask: &[i8; 174],
        digest: impl FnOnce() -> String,
    ) -> Option<Backend> {
        if self.lane != lane.label()
            || Some(self.phase) != lane.phase()
            || self.position != lane.position()
            || self.trial_id != trial_id
            || self.original.kernel() != source.kernel()
        {
            return None;
        }
        if self.calls > 0 || self.invalid.is_some() {
            self.invalid = Some("duplicate execution position");
            return None;
        }
        if self.original != source
            || self.detail != detail
            || self.parameter != parameter
            || self.mask != *mask
            || self.digest != digest()
        {
            self.invalid = Some("changed parent algorithm, metric, prior, budget or LLR");
            return None;
        }
        self.calls += 1;
        Some(self.selected)
    }

    fn receipt(self) -> Result<Value, String> {
        if let Some(cause) = self.invalid {
            return Err(format!(
                "attempt {} failed to bind: {cause}",
                self.request.seq
            ));
        }
        if self.calls != 1 {
            return Err(format!(
                "attempt {} not reached exactly once",
                self.request.seq
            ));
        }
        let (pass, band, rank) = self.position;
        Ok(
            json!({"seq":self.request.seq,"solver":self.request.solver,"slot":self.slot,
            "lane":self.lane,"phase":self.phase,"pass":pass,"band":band,"rank":rank,
            "trial_id":self.trial_id,"kernel":self.original.kernel(),"parameter":self.parameter,
            "before":self.original.implementation(),"after":self.selected.implementation(),
            "input_sha256":self.digest,"calls":self.calls,"reused":false}),
        )
    }
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static PENDING: Mutex<Option<Target>> = Mutex::new(None);

pub(crate) fn start(root: &Path, slot: usize, request: &str) -> Result<(), String> {
    let mut guard = PENDING.lock().unwrap();
    if guard.is_some() {
        return Err("another native attempt is already active".into());
    }
    let request: Request =
        serde_json::from_str(request).map_err(|e| format!("invalid attempt: {e}"))?;
    let data = crate::capture::file(root, slot, "stages.jsonl")?;
    let line = data
        .split(|b| *b == b'\n')
        .nth(request.seq)
        .ok_or("attempt seq out of range")?;
    *guard = Some(Target::load(request, slot, line)?);
    ACTIVE.store(true, Ordering::Release);
    Ok(())
}

pub(crate) fn finish() -> Result<Value, String> {
    let mut guard = PENDING.lock().unwrap();
    ACTIVE.store(false, Ordering::Release);
    match guard.take() {
        None => Ok(Value::Null),
        Some(target) => target.receipt(),
    }
}
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub(crate) fn plus(
    lane: Lane,
    trial_id: usize,
    detail: Detail,
    parameter: isize,
    llr: &[f64; 174],
    mask: &[i8; 174],
) -> Option<PlusFec> {
    if !active() {
        return None;
    }
    let mut guard = PENDING.lock().unwrap();
    match guard.as_mut()?.pick(
        lane,
        trial_id,
        Backend::Plus(match lane.plus_fec().selected() {
            "plus.bp_osd.f64.v1" => PlusFec::Plus,
            "jtdx.channel.f64_to_f32.v1" => PlusFec::Jtdx,
            _ => return None,
        }),
        detail,
        parameter,
        mask,
        || {
            format!(
                "{:x}",
                Sha256::digest(llr.map(f64::to_le_bytes).as_flattened())
            )
        },
    )? {
        Backend::Plus(p) => Some(p),
        _ => unreachable!(),
    }
}
pub(crate) fn jtdx(
    lane: Lane,
    trial_id: usize,
    detail: Detail,
    kernel: Solver,
    parameter: usize,
    llr: &[f32; 174],
    mask: &[i8; 174],
) -> Option<JtdxFec> {
    if !active() {
        return None;
    }
    let mut guard = PENDING.lock().unwrap();
    match guard.as_mut()?.pick(
        lane,
        trial_id,
        Backend::Jtdx(
            match lane.jtdx_fec().selected(kernel) {
                "plus.bp.f32.v1" => JtdxFec::PlusBp,
                "jtdx.bp.f32.v1" => JtdxFec::Jtdx,
                _ => lane.jtdx_fec(),
            },
            kernel,
        ),
        detail,
        parameter as isize,
        mask,
        || {
            format!(
                "{:x}",
                Sha256::digest(llr.map(f32::to_le_bytes).as_flattened())
            )
        },
    )? {
        Backend::Jtdx(j, _) => Some(j),
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::Slot;

    fn row() -> Value {
        json!({"seq":7,"stage":"native_jtdx_fec","value":{
            "lane":"jtdx","phase":"finish","pass":3,"band":1,"rank":8,"trial_id":2,
            "implementation":"jtdx.bp.f32.v1","fec":"jtdx","kernel":"bp",
            "parameter":30,"apmask":[1,5],"metric_id":1,"isubp1":2,"isubp2":3,
            "iaptype":1,"output":"unused, intentionally invalid"
        },"block":{"kind":"f32le","bytes":696,"sha256":"a".repeat(64)}})
    }
    fn load(row: Value, solver: Choice) -> Result<Target, String> {
        Target::load(
            Request { seq: 7, solver },
            9,
            &serde_json::to_vec(&row).unwrap(),
        )
    }
    fn attempt(t: &mut Target, lane: Lane, digest: char) -> Option<Backend> {
        let mut mask = [0i8; 174];
        mask[1] = 1;
        mask[5] = 1;
        t.pick(
            lane,
            2,
            Backend::Jtdx(JtdxFec::Jtdx, Solver::Bp),
            Detail::Jtdx {
                metric_id: 1,
                isubp1: Some(2),
                isubp2: 3,
                iaptype: 1,
            },
            30,
            &mask,
            || digest.to_string().repeat(64),
        )
    }

    #[test]
    fn b25_one_attempt_receipt_identifies_exact_owner_and_dispatch() {
        let lane = Lane::jtdx(false);
        Slot::default().drive(lane, Stage::Finish, || {
            lane.round(3, 1);
            lane.index(8);
            for (choice, backend) in [
                (Choice::Repeat, JtdxFec::Jtdx),
                (Choice::PlusBp, JtdxFec::PlusBp),
            ] {
                let mut t = load(row(), choice).unwrap();
                assert_eq!(attempt(&mut t, Lane::jtdx(true), 'a'), None);
                assert_eq!(
                    attempt(&mut t, lane, 'a'),
                    Some(Backend::Jtdx(backend, Solver::Bp))
                );
                let r = t.receipt().unwrap();
                assert_eq!(r["after"], backend.implementation(Solver::Bp));
                assert_eq!(r["before"] == r["after"], matches!(choice, Choice::Repeat));
                assert_eq!(r["calls"], 1);
                assert_eq!(r["reused"], false);
                assert!(r.get("output").is_none());
            }
        });
    }

    #[test]
    fn b25_one_attempt_refuses_retarget_and_duplicate_execution() {
        let lane = Lane::jtdx(false);
        Slot::default().drive(lane, Stage::Finish, || {
            lane.round(3, 1);
            lane.index(8);
            for first in ['a', 'b'] {
                let mut t = load(row(), Choice::Repeat).unwrap();
                assert_eq!(attempt(&mut t, lane, first).is_some(), first == 'a');
                assert_eq!(attempt(&mut t, lane, 'a'), None);
                assert!(t.receipt().is_err());
            }
            let mut v = row();
            v["value"]["apmask"] = json!([1, 4]);
            let mut t = load(v, Choice::Repeat).unwrap();
            assert_eq!(attempt(&mut t, lane, 'a'), None);
            assert!(t.receipt().is_err());
        });
        assert!(load(row(), Choice::Repeat).unwrap().receipt().is_err());
    }

    #[test]
    fn b25_one_attempt_rejects_wrong_abi_scope_or_private_override() {
        assert!(
            serde_json::from_value::<Request>(json!({"seq":7,"solver":"repeat","rank":4})).is_err()
        );
        assert!(load(row(), Choice::Plus).is_err());
        for (field, value) in [
            ("lane", json!("graph/jtdx")),
            ("lane", json!("sic/jtdx")),
            ("phase", json!("early")),
            ("apmask", json!([1, 1])),
            ("parameter", json!(9)),
        ] {
            let mut v = row();
            v["value"][field] = value;
            assert!(load(v, Choice::Repeat).is_err());
        }
        let v = json!({"seq":7,"stage":"native_plus_fec","value":{
            "lane":"plus","phase":"early","pass":1,"band":41,"rank":0,"trial_id":0,
            "implementation":"plus.bp_osd.f64.v1","fec":"plus","metric":1,
            "ap":0,"mask":[],"maxosd":-1
        },"block":{"kind":"f64le","bytes":1392,"sha256":"b".repeat(64)}});
        assert!(load(v.clone(), Choice::PlusBp).is_err());
        assert_eq!(
            load(v, Choice::Jtdx).unwrap().selected,
            Backend::Plus(PlusFec::Jtdx)
        );
    }
}
