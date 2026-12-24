//! B13. Shared numerical work for one physical slot. The ft8rs 7271a73
//! blind FEC and waveform algorithms still run through graph/fec.rs.
//! The store cannot read or write calls, messages, priors, or slot history.
use super::super::{demod::Soft, fec::Decoder};
use crate::decode::experiment::receiver::waveform::WaveformFit;
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::{json, Value};
use std::sync::Arc;
mod memo;
use memo::Memo;
pub(in super::super) mod positions;

type Word = Option<Vec<u8>>;
type FitKey = ([i32; 79], u64, u64);
type Input<T> = (Option<u8>, [T; 174]);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in super::super) enum Worker {
    Graph,
    V5,
}

/// Each frame supplies exactly one raw view and a fresh store. Extraction
/// and registration caches with different objective functions remain private.
#[derive(Default)]
pub(crate) struct Admission {
    plus: Memo<Input<u64>, Word, 4096>,
    jtdx: Memo<Input<u32>, Word, 4096>,
    raw: Memo<FitKey, WaveformFit, 2048>,
}

impl Admission {
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn stats(&self) -> Value {
        json!({"plus":self.plus.stats(), "jtdx":self.jtdx.stats(), "raw":self.raw.stats()})
    }
}

pub(in super::super) struct Client {
    slot: Arc<Admission>,
    owner: Worker,
}

impl Client {
    pub(in super::super) fn new(slot: &Arc<Admission>, owner: Worker) -> Self {
        Self {
            slot: Arc::clone(slot),
            owner,
        }
    }

    // Exactly the inputs of Plus depth 2 and JTDX BP 30 / OSD 3, without AP.
    // Decoder, residual generation and all 174 bit patterns form the key.
    pub(in super::super) fn blind(
        &self,
        generation: Option<u8>,
        d: Decoder,
        input: &Soft,
        run: impl FnOnce() -> Word,
    ) -> (Word, bool) {
        if d.external().is_some() {
            return (run(), false);
        }
        let computed = || Some(run()); // a completed NoWord is a valid answer
        let (out, hit) = match d {
            Decoder::Plus => self.slot.plus.lookup(
                self.owner,
                (generation, input.values.map(f64::to_bits)),
                computed,
                Option::is_none,
            ),
            Decoder::Jtdx => {
                let samples = input.values.map(|v| v as f32);
                if samples.iter().any(|v| !v.is_finite()) {
                    return (None, false);
                }
                self.slot.jtdx.lookup(
                    self.owner,
                    (generation, samples.map(f32::to_bits)),
                    computed,
                    Option::is_none,
                )
            }
            _ => unreachable!("external decoders bypass native caches"),
        };
        (out.expect("blind FEC always completes"), hit)
    }

    // Only the original, unmodified FFT of this RawBank is visible here.
    // The expensive measurement is shared. Support, protocol, deadlines,
    // position authority and delivery continue to be decided by the caller.
    pub(in super::super) fn measure(
        &self,
        key: FitKey,
        run: impl FnOnce() -> Option<WaveformFit>,
    ) -> (Option<WaveformFit>, bool) {
        self.slot.raw.lookup(self.owner, key, run, |_| false)
    }
}

#[cfg(test)]
mod tests;
