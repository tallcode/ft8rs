//! A selected Plus AP attempt in the B25 experiment. Includes the original
//! ft8_ap_set table and all scalar inputs. Reuse the same native overlay and
//! typed solver as live rather than deriving priors from the decoded word.
use super::*;
use crate::decode::lib_wsjtx_plus::ft8_decode::{create_decode_workspace, Ft8ApSet};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
struct Prior {
    isolate_book: bool,
    enabled: bool,
    cq_only: bool,
    nqso_progress: usize,
    ncontest: usize,
    nfqso: u64,
    nftx: u64,
    napwid: u64,
    nzhsym: usize,
    mycall: Option<String>,
    hiscall: Option<String>,
    apsym: Vec<i8>,
    aph10: [i8; 10],
}
impl From<&Ft8bApOptions> for Prior {
    fn from(p: &Ft8bApOptions) -> Self {
        Self {
            isolate_book: p.isolate_book,
            enabled: p.enabled,
            cq_only: p.cq_only,
            nqso_progress: p.nqso_progress,
            ncontest: p.ncontest,
            nfqso: p.nfqso.to_bits(),
            nftx: p.nftx.to_bits(),
            napwid: p.napwid.to_bits(),
            nzhsym: p.nzhsym,
            mycall: p.mycall.clone(),
            hiscall: p.hiscall.clone(),
            apsym: p.ap_set.apsym.to_vec(),
            aph10: p.ap_set.aph10,
        }
    }
}
impl TryFrom<Prior> for Ft8bApOptions {
    type Error = String;
    fn try_from(p: Prior) -> Result<Self, String> {
        let [nfqso, nftx, napwid] = [p.nfqso, p.nftx, p.napwid].map(f64::from_bits);
        if ![nfqso, nftx, napwid].iter().all(|x| x.is_finite()) || p.nqso_progress > 5 {
            return Err("invalid Plus prior settings".into());
        }
        Ok(Self {
            isolate_book: p.isolate_book,
            enabled: p.enabled,
            cq_only: p.cq_only,
            nqso_progress: p.nqso_progress,
            ncontest: p.ncontest,
            nfqso,
            nftx,
            napwid,
            nzhsym: p.nzhsym,
            mycall: p.mycall,
            hiscall: p.hiscall,
            ap_set: Ft8ApSet {
                apsym: p.apsym.try_into().map_err(|_| "invalid Plus AP table")?,
                aph10: p.aph10,
            },
        })
    }
}

#[cfg(any(test, feature = "receiver-lab"))]
impl Attempt {
    pub(super) fn capture(
        self,
        lane: Lane,
        trial_id: usize,
        hz: f64,
        ap: &Ft8bApOptions,
        w: &DecodeWorkspace,
        maxosd: isize,
    ) {
        let (pass, band, rank) = lane.position();
        #[cfg(any(test, feature = "receiver-lab"))]
        crate::capture::f64s(
            "native_plus_bare",
            &w.llr,
            json!({
                "lane":lane.label(),"phase":lane.phase(),"pass":pass,"band":band,"rank":rank,
                "trial_id":trial_id,"metric":self.metric,"ap":self.ap,"hz_bits":hz.to_bits(),
                "prior":Prior::from(ap),"maxosd":maxosd,"fec":lane.plus_fec()
            }),
        );
    }
}

#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) fn replay_bare(meta: &Value, bits: &[u64]) -> Result<Value, String> {
    let prior: Prior = serde_json::from_value(meta["prior"].clone()).map_err(|e| e.to_string())?;
    let ap = Ft8bApOptions::try_from(prior)?;
    let hz = f64::from_bits(meta["hz_bits"].as_u64().ok_or("missing AP frequency")?);
    let attempt = Attempt {
        metric: meta["metric"].as_u64().ok_or("missing metric index")? as usize,
        ap: meta["ap"].as_u64().ok_or("missing AP type")? as usize,
    };
    if !hz.is_finite()
        || bits.len() != N_LDPC
        || bits.iter().any(|&x| !f64::from_bits(x).is_finite())
    {
        return Err("invalid Plus channel values".into());
    }
    if attempt.ap == 0 || !attempts(&ap).any(|x| x == attempt) {
        return Err("AP attempt not configured for this window".into());
    }
    let mut workspace = create_decode_workspace();
    for (v, &b) in workspace.llr.iter_mut().zip(bits) {
        *v = f64::from_bits(b);
    }
    if !attempt.overlay(&mut workspace, &ap, hz) {
        return Ok(json!({"eligible":false}));
    }
    let mut input = json!({"maxosd":meta["maxosd"]});
    if let Some(binding) = meta.get("fec") {
        input["fec"] = binding.clone();
    }
    let positions = workspace
        .apmask
        .iter()
        .enumerate()
        .filter_map(|(i, &v)| (v != 0).then_some(i))
        .collect::<Vec<_>>();
    input["mask"] = json!(positions);
    let values = workspace
        .llr
        .iter()
        .map(|v| v.to_bits())
        .collect::<Vec<_>>();
    let result = replay_fec(&input, &values)?;
    Ok(json!({"eligible":true,"mask":positions,"bits":values,"result":result}))
}

crate::foundation::wire::fields!(
    Prior,
    isolate_book,
    enabled,
    cq_only,
    nqso_progress,
    ncontest,
    nfqso,
    nftx,
    napwid,
    nzhsym,
    mycall,
    hiscall,
    apsym,
    aph10
);
type PriorInput = (Vec<f64>, Vec<i8>, Prior, usize, f64, f64);
const AP: Port<PriorInput, (bool, Vec<f64>, Vec<i8>)> = Port::new("prior.plus");
pub(super) fn register(r: &mut Registry) {
    r.add(&AP, "plus.overlay.v1", |(x, m, opts, k, mag, hz)| {
        let mut ws = create_decode_workspace();
        ws.llr.clone_from(x);
        ws.apmask.clone_from(m);
        let prior = Ft8bApOptions::try_from(opts.clone()).expect("valid Plus options");
        let ok = apply_wsjt_ap_mask(&mut ws, &prior, *k, *mag, *hz);
        (ok, ws.llr, ws.apmask)
    });
}
pub(super) fn apply(
    w: &mut DecodeWorkspace,
    ap: &Ft8bApOptions,
    k: usize,
    mag: f64,
    hz: f64,
) -> bool {
    let (ok, x, m) = AP.run((w.llr.clone(), w.apmask.clone(), ap.into(), k, mag, hz));
    w.llr = x;
    w.apmask = m;
    ok
}
