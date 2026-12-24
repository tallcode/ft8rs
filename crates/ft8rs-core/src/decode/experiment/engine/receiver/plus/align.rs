//! Source mapping: ft8rs 7271a73 lib_wsjtx_plus/{session,ft8_decode}.rs,
//! WSJT-X d89fe30c lib/ft8_decode.f90. Private lab adapter for the first
//! unsuppressed N50 pass. Same lengths, FFT, alignment, and timings.
//! No early subtraction, memory or book. Full-tail control changes PCM only.
use super::{create_decode_workspace, ft8b, DecodeWorkspace, DT2};
#[path = "scan.rs"]
mod scan;
#[derive(Clone, Copy)]
pub(crate) struct Fix {
    pub(crate) f: f64,
    pub(crate) start: isize,
}
impl Fix {
    pub(crate) fn time(self) -> f64 {
        self.start as f64 * DT2 - 0.5
    }
}
pub(crate) struct View {
    pcm: Vec<f64>,
    iq: super::b24::Iq,
    ws: DecodeWorkspace,
}
impl View {
    pub(crate) fn new(samples: &[f32], full: bool) -> Self {
        let (raw, partial) =
            super::super::session::stages::windowed(samples, 50, super::NMAX, super::NMAX);
        let pcm = if full { raw } else { partial };
        let spectra = super::b24::spectrum(&pcm);
        Self {
            pcm,
            iq: crate::foundation::Block::from_arc(spectra),
            ws: create_decode_workspace(),
        }
    }
    pub(crate) fn align(&mut self, f: f64, dt: f64) -> Fix {
        let (f, start) = ft8b::b24::locate(&self.iq, f, dt, &mut self.ws);
        Fix { f, start }
    }
}

// Batch 21. Expose the original 200 Hz band as a value independent of WS
// state. Rehydrating the workspace never uses a previous candidate's band.
impl View {
    pub(crate) fn downconvert(&mut self, f: f64, re: &mut [f64], im: &mut [f64]) {
        ft8b::b24::mix(&self.iq, f, &mut self.ws);
        re.copy_from_slice(&self.ws.cd0_re);
        im.copy_from_slice(&self.ws.cd0_im);
    }
    // B8.5. Only demap_band is used for a frozen envelope. No PCM, FFT or
    // alignment state from another trial is reconstructed or reused.
    pub(crate) fn mapper() -> Self {
        Self {
            pcm: Vec::new(),
            iq: crate::foundation::Block::new((Vec::new(), Vec::new())),
            ws: create_decode_workspace(),
        }
    }

    pub(crate) fn demap_band(
        &mut self,
        start: isize,
        re: &[f64],
        im: &[f64],
    ) -> Option<[[f64; 174]; 5]> {
        self.ws.cd0_re.copy_from_slice(re);
        self.ws.cd0_im.copy_from_slice(im);
        ft8b::lab::soft(&mut self.ws, start, false).1
    }
}
