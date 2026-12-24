//! B25. Supplemental checkpoint methods in the experimental child of
//! lib_jtdx/ft8b/state.rs (ft8rs 7271a73). Parent state and kernels unchanged.
//! Before a new pass, rank 0 rebuilds the FFT and new_pass clears npos.
//! The temporary signal banks and the lsubtracted flag must survive.
use super::{DecodedSignalEntry, Ft8bWorkspace, SignalEntry};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Pending {
    cqdec: Vec<(f32, f32)>,
    mycdec: Vec<(f32, f32)>,
    cq: Vec<SignalEntry>,
    myc: Vec<SignalEntry>,
    qso: Option<SignalEntry>,
    subtracted: bool,
    freqsub: Vec<f32>,
    npos: usize,
}
fn unpack(v: Vec<(f32, f32)>) -> Vec<DecodedSignalEntry> {
    v.into_iter()
        .map(|(freq, xdt)| DecodedSignalEntry { freq, xdt })
        .collect()
}
impl Ft8bWorkspace {
    pub(crate) fn b25_pending(&self) -> String {
        let m = &self.signal_memory;
        serde_json::to_string(&Pending {
            cqdec: m.tmpcqdec.iter().map(|s| (s.freq, s.xdt)).collect(),
            mycdec: m.tmpmyc.iter().map(|s| (s.freq, s.xdt)).collect(),
            cq: m.tmpcqsig.clone(),
            myc: m.tmpmycsig.clone(),
            qso: m.tmpqsosig.clone(),
            subtracted: self.lsubtracted,
            freqsub: self.freqsub.clone(),
            npos: self.npos,
        })
        .expect("JTDX signal checkpoint")
    }
    pub(crate) fn b25_resume_pending(&mut self, bytes: &str) -> Result<(), String> {
        let s: Pending = serde_json::from_str(bytes).map_err(|e| e.to_string())?;
        if s.freqsub.len() != self.freqsub.len()
            || s.npos > s.freqsub.len()
            || s.cqdec.len() > super::NUM_DEC_CQ
            || s.mycdec.len() > super::NUM_DEC_MYC
            || s.cq.len() > super::NUM_CQ_SIG
            || s.myc.len() > super::NUM_MYC_SIG
        {
            return Err("invalid temporary JTDX signal banks".into());
        }
        self.lsubtracted = s.subtracted;
        self.freqsub = s.freqsub;
        self.npos = s.npos;
        let m = &mut self.signal_memory;
        m.tmpcqdec = unpack(s.cqdec);
        m.tmpmyc = unpack(s.mycdec);
        m.tmpcqsig = s.cq;
        m.tmpmycsig = s.myc;
        m.tmpqsosig = s.qso;
        Ok(())
    }
}
