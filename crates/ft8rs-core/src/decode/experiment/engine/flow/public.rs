//! B27 shared contracts. These borrowed/immutable objects carry no session handles.
//! Physical units are seconds relative to FT8 start and Hz, including oscillator origin.
//! Score is producer-local, never comparable across different detectors.
pub(crate) type PeakObservation = super::routes::PeakObservation;
use super::{Kernel, Llr, StreamDecodedMessage};
use crate::data::Map;
pub(crate) type SpectrumView = crate::decode::experiment::receiver::route_b::SpectrumView;
pub(crate) use crate::graph::radio::route_iq::IQFrame;
pub(crate) type FecResult = crate::native::fec::FecResult;
use serde::Serialize;
use std::time::Instant;
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub(crate) struct RefinedPeak {
    pub origin: f64,
    pub f: f64,
    pub dt: f64,
    pub score: f64,
}
/// Normalized real 12 kHz PCM. Slice extent is the valid interval.
#[derive(Clone, Copy)]
pub(crate) struct AudioView<'a> {
    pub pcm: &'a [f32],
    pub lo: f64,
    pub hi: f64,
    pub deadline: Instant,
}

/// Positive = one, codeword order, blind f32 LLR. AP/posteriors do not enter this port.
#[derive(Clone, Copy)]
pub(crate) struct SoftFrame {
    pub values: Llr,
    pub mapper: Kernel,
    pub metric: Option<Map>,
}
#[derive(Clone)]
pub(crate) struct VerifiedHit {
    pub message: Option<StreamDecodedMessage>,
    pub reason: String,
    pub support: Option<[f64; 3]>,
}
/// The same mixer request drives live, lookup, freeze and restore.
#[derive(Clone, Copy)]
pub(crate) struct MixSpec {
    pub reference_origin: bool,
    pub gate_round: bool,
}
impl MixSpec {
    pub fn new(front: Kernel, reader: Kernel) -> Self {
        Self {
            reference_origin: front == Kernel::Reference && reader == Kernel::Reference,
            gate_round: front == Kernel::Gate && reader == Kernel::Gate,
        }
    }
    pub fn point(self, mut p: RefinedPeak) -> RefinedPeak {
        if self.gate_round {
            p.f = f64::from(p.f as f32);
        }
        p
    }
    pub fn dependency(self, p: RefinedPeak) -> RefinedPeak {
        let mut q = self.point(p);
        q.score = 0.;
        if !self.reference_origin {
            q.origin = 0.;
        }
        q
    }
}
pub(crate) fn metric(k: Kernel, m: Option<Map>) -> Result<Option<Map>, String> {
    use Map::*;
    let v = match k {
        Kernel::Own => m.unwrap_or(Amp),
        Kernel::Plus => m.unwrap_or(PlusA),
        Kernel::Jtdx => m.unwrap_or(CsA),
        _ if m.is_none() => return Ok(None),
        _ => return Err("v5 expects calibrated IQ, not a traditional metric".into()),
    };
    let family = match v {
        Amp | Block | Phase | MaxLog => Kernel::Own,
        PlusA | PlusB | PlusC | PlusD | PlusE => Kernel::Plus,
        CsA | CsB | CsC | CsD | CsrA | CsrB | CsrC | CsrD => Kernel::Jtdx,
        _ => return Err(format!("unsupported blind metric {v:?}")),
    };
    if k != family {
        return Err(format!("{v:?} requires {family:?}, got {k:?}"));
    }
    Ok(Some(v))
}
