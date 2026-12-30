//! Live audio capture, slot timing, and blocking soundcard decode APIs.

use std::time::Duration;

mod capture;
mod monitor;
mod slots;

pub use capture::{
    list_soundcards, migrate_device_name, InputChannel, SoundcardDeviceInfo, SoundcardFormatInfo,
};
pub use monitor::{
    decode_soundcard_streaming_decodes, decode_soundcard_streaming_tagged,
    decode_soundcard_streaming_tagged_with_dx, SoundcardDecodeOptions,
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

/// Bound the protected DX listener as well as the supplemental receiver.
/// Respect a tighter caller budget. Offline files never pass through here.
pub(crate) fn apply_dx_monitor_budget(config: &mut ft8rs::StreamDecodeConfig) {
    if config.mode == ft8rs::DecodeMode::Ft8 && config.profile == ft8rs::DecodeProfile::Dx {
        let limit = (live_budget(config.mode) - recovery_headroom(config.mode)).as_millis() as u64;
        config.dx_monitor_watchdog_ms =
            Some(config.dx_monitor_watchdog_ms.unwrap_or(limit).min(limit));
    }
}
