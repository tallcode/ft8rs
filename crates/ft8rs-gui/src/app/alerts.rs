//! Explicit alert playback shared by audio settings and DX reception.
mod devices;
mod playback;
mod state;

pub(super) use devices::{is_explicit_output_id, AlertDevice};
pub(super) use playback::play_alert;
pub(super) use state::AlertOutputs;
