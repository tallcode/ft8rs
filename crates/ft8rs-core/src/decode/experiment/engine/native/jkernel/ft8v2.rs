//! Typed solver ports for JTDX lib/ft8v2 bpdecode174_91 and osd174_91.
//! Capture the final LLR *after* native calibration and AP overlay. Replaying
//! a failed BP call must not trigger OSD, which has its own distinct record.
use crate::decode::lib_jtdx::ft8v2 as native;
use crate::native::fec::Solver;
use crate::native::{current, Stage};
use native::bpdecode174_91::{BpDecodeResult, N};
pub(super) use native::packjt77;
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::{json, Value};

impl Solver {
    fn dispatch(self, llr: &[f32; N], mask: &[i8; N], parameter: usize) -> Option<BpDecodeResult> {
        let lane = current();
        #[cfg(any(test, feature = "receiver-lab"))]
        let forced = super::attempt::target().and_then(|(trial, detail)| {
            crate::intervention::jtdx(lane, trial, detail, self, parameter, llr, mask)
        });
        #[cfg(any(test, feature = "receiver-lab"))]
        let backend = forced.unwrap_or_else(|| lane.jtdx_fec());
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let backend = lane.jtdx_fec();
        let (result, reused) = lane.run(Stage::Fec, || {
            #[cfg(any(test, feature = "receiver-lab"))]
            if forced.is_some() {
                return (backend.solve(self, llr, mask, parameter), false);
            }
            backend.live(self, llr, mask, parameter)
        });
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&reused,);
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            let mut meta = self.input(mask, parameter);
            super::attempt::describe(&mut meta);
            let actual = if forced.is_some() {
                backend.implementation(self)
            } else {
                backend.selected(self)
            };
            meta["preferred"] = json!(lane.jtdx_fec());
            meta["forced"] = json!(forced.is_some());
            meta["fec"] = json!(match actual {
                "plus.bp.f32.v1" => JtdxFec::PlusBp,
                "jtdx.bp.f32.v1" => JtdxFec::Jtdx,
                _ => backend,
            });
            meta["implementation"] = json!(actual);
            meta["reused"] = json!(reused);
            meta["status"] = json!(match result.as_ref() {
                Some(hit) if hit.nharderror < 0 => "signed_crc_reject",
                Some(_) => "candidate_word",
                None => "no_word",
            });
            meta["output"] = output(result.as_ref());
            #[cfg(any(test, feature = "receiver-lab"))]
            crate::capture::pcm("native_jtdx_fec", llr, meta);
        }
        result
    }

    #[cfg(any(test, feature = "receiver-lab"))]
    fn input(self, mask: &[i8; N], parameter: usize) -> Value {
        // ft8apset::build_ap_mask sets 0/1 flags. Record one index per set bit.
        let set: Vec<_> = mask
            .iter()
            .enumerate()
            .filter_map(|(i, &flag)| (flag != 0).then_some(i))
            .collect();
        let kernel = match self {
            Self::Bp => "bp",
            Self::Osd => "osd",
        };
        json!({"kernel":kernel,"parameter":parameter,"apmask":set})
    }
}

#[cfg(any(test, feature = "receiver-lab"))]
fn output(decoded: Option<&BpDecodeResult>) -> Value {
    json!({
        "word":decoded.map(|d| d.cw.as_slice()),
        "dmin_bits":decoded.map(|d| d.dmin.to_bits()),
        "nharderror":decoded.map(|d| d.nharderror),
    })
}

pub(super) mod bpdecode174_91 {
    pub(crate) use super::native::bpdecode174_91::N;
    pub(crate) fn bpdecode174_91(
        llr: &[f32; N],
        mask: &[i8; N],
        iterations: usize,
    ) -> Option<super::BpDecodeResult> {
        super::Solver::Bp.dispatch(llr, mask, iterations)
    }
}
pub(super) mod osd174_91 {
    use super::N;
    pub(crate) fn osd174_91(
        llr: &[f32; N],
        mask: &[i8; N],
        depth: usize,
    ) -> Option<super::BpDecodeResult> {
        super::Solver::Osd.dispatch(llr, mask, depth)
    }
}

/// One solver invocation, independent of any live slot, call book, assignment
/// or recorded answer. Accept only parameters used by the native controller.
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn replay_fec(meta: &Value, bits: &[u32]) -> Result<Value, String> {
    let data: [u32; N] = bits
        .try_into()
        .map_err(|_| "expected 174 JTDX f32 bit patterns")?;
    let llr = data.map(f32::from_bits);
    if !llr.iter().all(|v| v.is_finite()) {
        return Err("nonfinite JTDX LLR".into());
    }
    let (solver, parameter) = match (meta["kernel"].as_str(), meta["parameter"].as_u64()) {
        (Some("bp"), Some(30)) => (Solver::Bp, 30),
        (Some("osd"), Some(depth @ 3..=5)) => (Solver::Osd, depth as usize),
        _ => return Err("invalid JTDX solver/parameter".into()),
    };
    let mut mask = [0i8; N];
    for index in meta["apmask"].as_array().ok_or("missing JTDX AP mask")? {
        let i = index
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .ok_or("invalid JTDX AP index")?;
        let flag = mask.get_mut(i).ok_or("JTDX AP index out of range")?;
        if *flag != 0 {
            return Err("duplicate JTDX AP index".into());
        }
        *flag = 1;
    }
    let backend: JtdxFec = fec::binding(meta)?;
    Ok(output(
        backend
            .frozen(meta, solver, &llr, &mask, parameter)?
            .as_ref(),
    ))
}

#[cfg(any(test, feature = "receiver-lab"))]
use crate::native::fec::{self, JtdxFec};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{Lane, Slot};

    #[test]
    fn b24_jtdx_replay_runs_the_kernel_and_ignores_recorded_answers() {
        let mut payload = [0u8; 77];
        payload[0] = 1;
        payload[76] = 1;
        let word = native::encode174_91::encode174_91(&payload);
        let llr = word.map(|bit| if bit == 0 { -7.0f32 } else { 7.0f32 });
        let mut mask = [0i8; N];
        mask[71..77].fill(1);
        for (solver, param) in [(Solver::Bp, 30), (Solver::Osd, 3)] {
            let mut meta = solver.input(&mask, param);
            meta["output"] = json!({"word":"decoy"});
            let replay = replay_fec(&meta, &llr.map(f32::to_bits)).unwrap();
            let direct = match solver {
                Solver::Bp => native::bpdecode174_91::bpdecode174_91(&llr, &mask, param),
                Solver::Osd => native::osd174_91::osd174_91(&llr, &mask, param),
            };
            assert_eq!(replay, output(direct.as_ref()));
            if matches!(solver, Solver::Bp) {
                assert_eq!(replay["word"], json!(word.as_slice()));
            }
            for agc in [false, true] {
                let lane = Lane::jtdx(agc);
                let slot = Slot::default();
                let live = slot.drive(lane, Stage::Candidate, || {
                    solver.dispatch(&llr, &mask, param)
                });
                assert_eq!(replay, output(live.as_ref()));
                assert_eq!(slot.stats()[lane.label()]["phases"][0]["calls"]["fec"], 1);
            }
        }
    }

    #[test]
    fn b24_jtdx_replay_rejects_corrupt_arrays_and_unsupported_trials() {
        let mut meta = Solver::Bp.input(&[0; N], 30);
        assert!(replay_fec(&meta, &[0; N - 1]).is_err());
        assert!(replay_fec(&meta, &[f32::NAN.to_bits(); N]).is_err());
        for mask in [json!([N]), json!([-1]), json!([3, 3]), Value::Null] {
            meta["apmask"] = mask;
            assert!(replay_fec(&meta, &[0; N]).is_err());
        }
        assert!(replay_fec(&Solver::Osd.input(&[0; N], 99), &[0; N]).is_err());
    }
}
