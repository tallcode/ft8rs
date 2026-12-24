//! Protocol validation and original-waveform measurements shared by the
//! candidate graph. Admission and publication are handled by the caller.
mod protocol;
pub(crate) use protocol::register;
mod reposition;
mod waveform;

use super::{
    super::waveform::{FitTemplate, WaveformFit},
    Band, Row, C,
};
pub(super) use protocol::parse;
use std::time::Instant;
pub(super) use waveform::fit_cached;

mod inputs;
pub(super) use inputs::Inputs;
