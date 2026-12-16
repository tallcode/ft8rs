//! Live audio capture, slot timing, and blocking soundcard decode APIs.

use std::time::Duration;

mod capture;
mod monitor;
mod slots;

pub use capture::{
    list_soundcards, migrate_device_name, InputChannel, SoundcardDeviceInfo, SoundcardFormatInfo,
};
pub use monitor::{
    decode_soundcard_streaming_decodes, decode_soundcard_streaming_tagged, SoundcardDecodeOptions,
};

#[cfg(test)]
pub(crate) use capture::failed_capture;
pub(crate) use capture::{capture_now_ms, start_input_stream, AudioCapture, CaptureRecvError};
pub(crate) use slots::{peak_level, PeriodAccumulator, SlotStage};

pub(crate) fn capture_timeout(mode: ft8rs::DecodeMode) -> Duration {
    Duration::from_millis(mode.slot_ms() as u64 + 8000)
}

// Live work can use two thirds of a period. Offline file decodes have no
// such deadline. Keep enough margin to finish a native receiver pass.
pub(crate) fn live_budget(mode: ft8rs::DecodeMode) -> Duration {
    Duration::from_millis(mode.slot_ms() as u64 * 2 / 3)
}

pub(crate) fn recovery_headroom(mode: ft8rs::DecodeMode) -> Duration {
    match mode {
        ft8rs::DecodeMode::Ft4 => Duration::from_millis(500),
        ft8rs::DecodeMode::Ft8 => Duration::from_millis(250),
    }
}
