//! Candidate-level experiment, separate from the two live JTDX sessions.
//! Source map: ft8rs 7271a73 decode/lib_jtdx, upstream 2a0e2bea
//! lib/{agccft8,sync8,ft8_downsample,four2a,ft8b}.f90 and
//! lib/ft8v2/{bpdecode174_91,osd174_91}.f90. Call the unchanged Rust APIs.
//! Downconversion only. Soft decisions are in mapper.rs and native_bridge.rs.
//! No JTDX callbook, AP, assisted decoding, history or SIC state enters here.
use crate::decode::lib_jtdx::{
    ft8_decode::decode_passes,
    ft8_downsample::{ComplexC, DownsampleOutput},
    ft8_params::NMAX,
    sync8::candidate_sort_metric,
};
use crate::stream::session::StreamDecodeConfig;

// The public FT8 PCM has unit full scale. JTDX dd8 is in signed 16-bit units.
// See lib_jtdx/mod.rs::decode_slot_inner and apply_agc_state.
pub(super) const SCALE: f32 = 32768.0;

pub(super) fn dd8(samples: &[f32]) -> Vec<f32> {
    assert_eq!(samples.len(), NMAX);
    crate::foundation::dd8(samples, NMAX)
}

/// Return private PCM in the original units and whether compensation ran.
/// A bypassed AGC view is not independent evidence. Do not apply AGC twice.
pub(super) fn agc(samples: &[f32]) -> (Vec<f32>, bool) {
    let (mut audio, bail, _) = crate::foundation::AGC.run((dd8(samples), 200, 3000, false));
    for x in &mut audio {
        *x /= SCALE;
    }
    (audio, !bail)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Peak {
    pub(super) f: f64,
    pub(super) dt: f64,
    pub(super) score: f64,
    pub(super) lcq: bool,
    pub(super) rank: f64,
}

/// Cold, independent first amplitude pass at the original threshold and order.
/// Input is the *selected* view. effective_agc is the status returned by agc.
/// No virtual QSO requests are measurements. The receiver uses an offset
/// relative to the nominal 0.5 s FT8 start, as does sync8::SyncCandidate.
pub(super) fn scan(samples: &[f32], effective_agc: bool) -> Vec<Peak> {
    let mut cfg = StreamDecodeConfig::default().clone_for_profile_jtdx_high_sensitivity();
    cfg.nagcc = effective_agc;
    let settings = decode_passes(&cfg, 0.0)[0].sync8;
    crate::foundation::scan_jtdx(&dd8(samples), settings)
        .into_iter()
        .filter(|c| c.sync > 0.0 && c.sync.is_finite())
        .map(|c| Peak {
            f: c.freq as f64,
            dt: c.dt as f64,
            score: c.sync as f64,
            lcq: c.lcq,
            rank: candidate_sort_metric(&c, settings) as f64,
        })
        .collect()
}

/// A fresh Downconverter owns exactly one immutable audio version. The upstream
/// downsampler reuses its own 192000-point FFT only within this object.
pub(super) struct Downconverter {
    pcm: Vec<f32>,
    fft: crate::foundation::JBank,
    band: DownsampleOutput,
}

impl Downconverter {
    pub(super) fn new(samples: &[f32]) -> Self {
        Self {
            pcm: dd8(samples),
            fft: Default::default(),
            band: DownsampleOutput::default(),
        }
    }

    pub fn band(&mut self, f: f64, high: bool) -> &ComplexC {
        // Standard c0 only. No virtual receiver, no previous subtractions.
        // ft8_downsample also runs its FFT when the workspace is still empty.
        let (mut subtracted, mut npos) = (false, 0);
        self.band = self.fft.down(
            &self.pcm,
            false,
            f as f32,
            1,
            high,
            &mut subtracted,
            &mut npos,
            &[],
        );
        &self.band.c0
    }
}
/// Accept signed, already calibrated LLRs. Positive means binary one.
/// Regular blind BP followed by OSD per lib_jtdx/ft8b/regular.rs.
/// Only a codeword is returned. The graph still validates protocol and wave.
pub(super) fn fec(llr: &[f64; 174]) -> Option<Vec<u8>> {
    let soft = llr.map(|v| v as f32);
    if !soft.iter().all(|v| v.is_finite()) {
        return None;
    }
    let blind = [0i8; 174];
    // The cold bridge shares exact numeric operations with the live JTDX
    // kernel. Its sign/CRC checks, state and evidence stay private.
    use crate::native::fec::{JtdxFec, Solver};
    let result = JtdxFec::Jtdx
        .live(Solver::Bp, &soft, &blind, 30)
        .0
        .or_else(|| JtdxFec::Jtdx.live(Solver::Osd, &soft, &blind, 3).0)?;
    // JTDX osd174_91.rs indicates a failed CRC by a negative distance.
    // Zero still needs the independent word/CRC check in verify::parse.
    if result.nharderror < 0 {
        return None;
    }
    result
        .cw
        .iter()
        .any(|&bit| bit != 0)
        .then(|| result.cw.to_vec())
}
