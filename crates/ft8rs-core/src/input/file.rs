use std::path::Path;

use crate::input::audio::{downsample_12k, read_wav_mono_f32};
use crate::stream::session::{StreamDecodeConfig, StreamDecodedMessage};
use crate::stream::slot::{
    decode_12k_slots, decode_12k_slots_streaming, decode_12k_slots_streaming_decodes,
    TimestampedDecode,
};
use crate::stream::time::SlotTimestamp;

const SAMPLE_RATE: u32 = 12_000;

#[derive(Clone, Debug)]
pub struct FileDecodeOptions {
    pub start_time: SlotTimestamp,
    pub config: StreamDecodeConfig,
}

pub fn decode_wav_file(
    path: impl AsRef<Path>,
    options: FileDecodeOptions,
) -> Result<Vec<TimestampedDecode>, String> {
    if !options.config.mode.supports(options.config.profile) {
        return Err("DX is only available for FT8".into());
    }
    let samples_12k = read_wav_12k(path)?;
    Ok(decode_12k_slots(
        &samples_12k,
        options.start_time,
        options.config,
    ))
}

pub fn decode_wav_file_streaming<F>(
    path: impl AsRef<Path>,
    options: FileDecodeOptions,
    on_slot: F,
) -> Result<(), String>
where
    F: FnMut(SlotTimestamp, Vec<StreamDecodedMessage>) -> Result<(), String>,
{
    let samples_12k = read_wav_12k(path)?;
    decode_12k_slots_streaming(&samples_12k, options.start_time, options.config, on_slot)
}

pub fn decode_wav_file_streaming_decodes<F, G>(
    path: impl AsRef<Path>,
    options: FileDecodeOptions,
    on_decode: F,
    on_slot_complete: G,
) -> Result<(), String>
where
    F: FnMut(SlotTimestamp, &StreamDecodedMessage) -> Result<(), String>,
    G: FnMut(SlotTimestamp, usize) -> Result<(), String>,
{
    let samples_12k = read_wav_12k(path)?;
    decode_12k_slots_streaming_decodes(
        &samples_12k,
        options.start_time,
        options.config,
        on_decode,
        on_slot_complete,
    )
}

/// Decode a WAV while retaining the source tag for console/UI presentation.
pub fn decode_wav_file_streaming_tagged<F, G>(
    path: impl AsRef<Path>,
    options: FileDecodeOptions,
    on_decode: F,
    on_slot_complete: G,
) -> Result<(), String>
where
    F: FnMut(
        SlotTimestamp,
        &crate::stream::session::StreamDecodedWithProvenance,
    ) -> Result<(), String>,
    G: FnMut(SlotTimestamp, usize) -> Result<(), String>,
{
    let samples = read_wav_12k(path)?;
    crate::stream::slot::decode_12k_slots_streaming_tagged(
        &samples,
        options.start_time,
        options.config,
        on_decode,
        on_slot_complete,
    )
}

pub fn infer_start_time_from_path(path: impl AsRef<Path>) -> Option<SlotTimestamp> {
    let stem = path.as_ref().file_stem()?.to_string_lossy();
    let stem = stem.as_ref();
    let suffix = stem
        .as_bytes()
        .windows(13)
        .rposition(is_timestamp_bytes)
        .map(|idx| &stem[idx..])?;
    let timestamp = if suffix[13..].starts_with(".5") {
        &suffix[..15]
    } else {
        &suffix[..13]
    };
    // WSJT-X sample files use a zero date. Keep the six-digit time only.
    SlotTimestamp::parse(timestamp.strip_prefix("000000_").unwrap_or(timestamp)).ok()
}

/// Read a mono 12 kHz buffer for callers managing their own staged session
/// or DX observer. Uses the same conversion as the WAV streaming helpers.
pub fn read_wav_12k(path: impl AsRef<Path>) -> Result<Vec<f32>, String> {
    let audio = read_wav_mono_f32(path)?;
    if audio.sample_rate == SAMPLE_RATE {
        return Ok(audio.samples);
    }
    Ok(downsample_12k(&audio.samples, audio.sample_rate))
}

fn is_timestamp_bytes(window: &[u8]) -> bool {
    window.len() == 13
        && window[6] == b'_'
        && window[..6].iter().all(u8::is_ascii_digit)
        && window[7..].iter().all(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests {
    use super::infer_start_time_from_path;

    #[test]
    fn infers_start_time_from_timestamped_filename() {
        let ts = infer_start_time_from_path("recordings/261103_140300.wav").unwrap();
        assert_eq!(ts.format(), "261103_140300");
        assert_eq!(
            infer_start_time_from_path("g1_261231_235952.5.wav")
                .unwrap()
                .format(),
            "261231_235952.5"
        );
    }
}
