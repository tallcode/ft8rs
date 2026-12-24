//! JTDX lib/ft8b.f90 and lib/ft8v2/subtractft8.f90 via ft8rs 7271a73
//! ft8b::refined_subtract_dt and ft8v2::subtractft8. Mutate one owner's
//! residual immediately. Each native_view is an independent replay anchor.
use super::{Candidate, Ft8bDecodeResult, Ft8bWorkspace};
use crate::decode::lib_jtdx::{ft8b::refined_subtract_dt, ft8v2::subtractft8::subtractft8};
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::{json, Value};
#[cfg(any(test, feature = "receiver-lab"))]
use sha2::{Digest, Sha256};

impl Candidate<'_> {
    /// Use the unrefined channel for timing. Store the exact frequency that
    /// invalidates the native cache, even before downstream duplicate checks.
    pub(super) fn cancel(
        &self,
        ws: &mut Ft8bWorkspace,
        raw: &mut [f32],
        iqso: usize,
        ibest: isize,
        decoded: &Ft8bDecodeResult,
    ) {
        let dt = refined_subtract_dt(self.samples(ws, iqso), &decoded.itone, ibest) as f32;
        subtractft8(raw, &decoded.itone, decoded.freq, dt, self.cfg.swl);
        ws.lsubtracted = true;
        if let Some(next) = ws.freqsub.get_mut(ws.npos) {
            *next = decoded.freq;
            ws.npos += 1;
        }
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            let (pass, band, rank) = self.lane.position();
            self.lane.note(
                Stage::Cancel,
                json!({
                    "lane":self.lane.label(),"pass":pass,"band":band,"rank":rank,"iqso":iqso,
                    "freq":decoded.freq,"freq_bits":decoded.freq.to_bits(),
                    "subtracted_dt_bits":dt.to_bits(),"swl":self.cfg.swl,
                    "iaptype":decoded.iaptype,"source":decoded.source,"msg":decoded.msg37,
                    "tones":decoded.itone.as_slice(),"npos":ws.npos,"output_sha256":digest(raw),
                }),
            );
        }
    }
}

#[cfg(any(test, feature = "receiver-lab"))]
fn digest(raw: &[f32]) -> String {
    let mut hash = Sha256::new();
    let mut block = [0u8; 4096];
    for chunk in raw.chunks(block.len() / 4) {
        for (dst, sample) in block.as_chunks_mut::<4>().0.iter_mut().zip(chunk) {
            dst.copy_from_slice(&sample.to_le_bytes());
        }
        hash.update(&block[..4 * chunk.len()]);
    }
    format!("{:x}", hash.finalize())
}

#[derive(serde::Deserialize)]
#[cfg(any(test, feature = "receiver-lab"))]
struct Action {
    lane: String,
    pass: usize,
    band: usize,
    rank: usize,
    freq_bits: u32,
    subtracted_dt_bits: u32,
    swl: bool,
    tones: Vec<i32>,
}

/// Replay just the ordered subtraction kernels, from that scan's pre-pass
/// native_view f32le block. An action is the data payload of native_stage
/// cancel. No stored result, FFT cache, message text or live state is read.
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn replay_cancel(actions: &Value, bits: &[u32]) -> Result<Value, String> {
    if bits.len() != NPS {
        return Err("invalid JTDX residual length".into());
    }
    let mut pcm: Vec<_> = bits.iter().copied().map(f32::from_bits).collect();
    if !pcm.iter().all(|v| v.is_finite()) {
        return Err("nonfinite JTDX residual".into());
    }
    let history: Vec<Action> =
        serde_json::from_value(actions.clone()).map_err(|e| e.to_string())?;
    for pair in history.windows(2) {
        let a = &pair[0];
        let b = &pair[1];
        if a.lane != b.lane || a.band != b.band || a.pass != b.pass || a.rank >= b.rank {
            return Err("JTDX cancellation requires one scan in increasing candidate order".into());
        }
    }
    let mut hashes = Vec::with_capacity(history.len());
    for action in history {
        let tones: [i32; 79] = action
            .tones
            .try_into()
            .map_err(|_| "expected 79 JTDX tones")?;
        let hz = f32::from_bits(action.freq_bits);
        let dt = f32::from_bits(action.subtracted_dt_bits);
        if !tones.iter().all(|tone| (0..=7).contains(tone))
            || !hz.is_finite()
            || hz.abs() > 6000.0
            || !dt.is_finite()
            || dt.abs() > 15.0
        {
            return Err("invalid JTDX cancellation parameters".into());
        }
        subtractft8(&mut pcm, &tones, hz, dt, action.swl);
        hashes.push(digest(&pcm));
    }
    Ok(json!(hashes))
}

#[cfg(any(test, feature = "receiver-lab"))]
use super::Stage;

#[cfg(any(test, feature = "receiver-lab"))]
use crate::decode::lib_jtdx::ft8_mod1::NPS;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b24_jtdx_cancel_replays_each_step_and_rejects_mixed_scans() {
        let mut raw = vec![0.0f32; NPS];
        raw[12_345] = 5.0;
        let bits = raw.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        let mut actions = vec![];
        let mut expected = vec![];
        for (rank, freq) in [(2, 600.0f32), (7, 900.0f32)] {
            let tones = [1i32; 79];
            actions.push(json!({
                "lane":"jtdx","pass":1,"band":0,"rank":rank,"tones":tones.as_slice(),
                "freq_bits":freq.to_bits(),"subtracted_dt_bits":0.5f32.to_bits(),
                "swl":true, "output_sha256":"ignored"
            }));
            subtractft8(&mut raw, &tones, freq, 0.5, true);
            let bytes = raw.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
            expected.push(format!("{:x}", Sha256::digest(bytes)));
        }
        assert_ne!(expected[0], expected[1]);
        assert_eq!(
            replay_cancel(&json!(actions), &bits).unwrap(),
            json!(expected)
        );
        actions[1]["pass"] = json!(2);
        assert!(replay_cancel(&json!(actions), &bits).is_err());
        actions[1]["pass"] = json!(1);
        actions.reverse();
        assert!(replay_cancel(&json!(actions), &bits).is_err());
        assert!(replay_cancel(&json!([]), &bits[1..]).is_err());
    }
}
