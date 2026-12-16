//! Test-only adapters: no production visibility changes or modified mirrors.
use crate::decode::{self, lib_jtdx::ft8v2 as jtdx};

#[derive(Clone, Copy, Debug)]
pub enum Backend {
    Wsjtx,
    Jtdx,
}

pub const BACKENDS: [Backend; 2] = [Backend::Wsjtx, Backend::Jtdx];

impl Backend {
    pub fn bp(self, llr: &[f64; 174], mask: &[i8; 174]) -> Option<Vec<u8>> {
        match self {
            Self::Wsjtx => decode::decode174_91::decode174_91(llr, mask, -1).map(|r| r.cw),
            Self::Jtdx => jtdx::bpdecode174_91::bpdecode174_91(&llr.map(|x| x as f32), mask, 30)
                .map(|r| r.cw.to_vec()),
        }
    }

    pub fn osd(self, llr: &[f64; 174], mask: &[i8; 174]) -> Option<Vec<u8>> {
        let llr = llr.map(|x| x as f32);
        match self {
            Self::Wsjtx => decode::osd174_91::osd_decode174_91(&llr, mask, 2).map(|r| r.cw),
            // The native JTDX API returns its candidate even on CRC failure;
            // negative nharderror is the caller's rejection flag.
            Self::Jtdx => jtdx::osd174_91::osd174_91(&llr, mask, 2)
                .filter(|r| r.nharderror >= 0)
                .map(|r| r.cw.to_vec()),
        }
    }
}
