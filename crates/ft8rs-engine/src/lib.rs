//! ft8rs live runtime.
//!
//! Owns the real-time audio path (cpal soundcard capture) and the shared output
//! sinks (UDP decode reports), built on top of the UI-independent `ft8rs` core.
//! Offline WAV decoding stays in the core crate; this crate is for live monitor.
//!
//! FT8 DX uses the same staged session from N41 through N50. The raw
//! [`protocol::EngineEvent::Decode`] stream includes callers of the target for
//! compatibility. For a local target view consume [`protocol::EngineEvent::DxUpdate`]
//! independently, replacing rows by timestamp and id until the closing update.
//! Only formal rows accepted by [`report::DxReportFilter`] may be reported
//! over UDP. The capture loop retains the original target for late callbacks
//! when another profile or target is selected at a slot boundary.

pub mod engine;
mod events;
pub mod protocol;
pub mod reconfig;
pub mod report;
pub mod soundcard;
mod worker;

pub use worker::run_decode_worker_if_requested;

pub use engine::EngineHandle;

pub use soundcard::{
    decode_soundcard_streaming_decodes, decode_soundcard_streaming_tagged,
    decode_soundcard_streaming_tagged_with_dx, list_soundcards, InputChannel,
    SoundcardDecodeOptions, SoundcardDeviceInfo, SoundcardFormatInfo,
};
