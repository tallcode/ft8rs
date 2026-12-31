//! Both tests and notifications open the explicitly selected device off-thread.
use super::devices;
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc, Arc,
};
use std::time::Duration;

/// The controller polls completion without blocking reception.
pub(in crate::app) fn play_alert(id: &str) -> Option<std::thread::JoinHandle<bool>> {
    if !devices::is_explicit_output_id(id) {
        return None;
    }
    // Resolve the pinned endpoint again for every alert, off the receive loop.
    let id = id.to_owned();
    std::thread::Builder::new()
        .name("dx-alert".into())
        .spawn(move || match play(&id) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("DX alert unavailable: {e}");
                false
            }
        })
        .map_err(|e| log::warn!("DX alert thread: {e}"))
        .ok()
}

fn play(id: &str) -> Result<(), &'static str> {
    let device = devices::selected(id)?;
    let config = device
        .default_output_config()
        .map_err(|_| "output format unavailable")?;
    match config.sample_format() {
        SampleFormat::F32 => tone::<f32>(&device, config.into()),
        SampleFormat::I16 => tone::<i16>(&device, config.into()),
        SampleFormat::I24 => tone::<cpal::I24>(&device, config.into()),
        SampleFormat::I32 => tone::<i32>(&device, config.into()),
        SampleFormat::U16 => tone::<u16>(&device, config.into()),
        SampleFormat::F64 => tone::<f64>(&device, config.into()),
        _ => return Err("unsupported output sample format"),
    }
    .map_err(|_| "could not finish playback on the selected output")
}

const BEEP_SECONDS: f32 = 0.22;

fn beep(seconds: f32) -> f32 {
    let gain = (seconds.min(BEEP_SECONDS - seconds) / 0.012).clamp(0., 1.);
    0.18 * gain * (std::f32::consts::TAU * 880. * seconds).sin()
}

fn tone<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
) -> Result<(), cpal::Error> {
    let rate = config.sample_rate as f32;
    let channels = config.channels as usize;
    let mut index = 0;
    let (failed, errors) = mpsc::channel();
    let rendered = Arc::new(AtomicUsize::new(0));
    let progress = Arc::clone(&rendered);
    let stream = device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            for frame in data.chunks_mut(channels) {
                frame.fill(T::from_sample(beep(index as f32 / rate)));
                index += 1;
            }
            progress.store(index, Ordering::Relaxed);
        },
        move |e| {
            let _ = failed.send(e);
        },
        Some(Duration::from_secs(1)),
    )?;
    stream.play()?;
    let result = errors.recv_timeout(Duration::from_millis(500));
    playback_result(result, rendered.load(Ordering::Relaxed), rate)
}

// A stream can open without ever requesting a buffer. Require enough frames
// for the full tone while retaining the drain time of the live output stream.
fn playback_result(
    result: Result<cpal::Error, mpsc::RecvTimeoutError>,
    frames: usize,
    rate: f32,
) -> Result<(), cpal::Error> {
    match result {
        Ok(e) => Err(e),
        Err(mpsc::RecvTimeoutError::Timeout) if frames as f32 >= BEEP_SECONDS * rate => Ok(()),
        Err(_) => Err(cpal::ErrorKind::DeviceNotAvailable.into()),
    }
}

#[test]
fn a_quiet_error_channel_alone_does_not_prove_playback() {
    let timeout = || Err(mpsc::RecvTimeoutError::Timeout);
    assert!(playback_result(timeout(), 0, 48_000.).is_err());
    assert!(playback_result(timeout(), 512, 48_000.).is_err());
    assert!(playback_result(timeout(), 10_560, 48_000.).is_ok());
    assert!(playback_result(Err(mpsc::RecvTimeoutError::Disconnected), 24_000, 48_000.).is_err());
    assert!(playback_result(Ok(cpal::ErrorKind::DeviceBusy.into()), 24_000, 48_000.).is_err());
}

#[test]
fn notification_has_a_short_bounded_envelope() {
    let samples: Vec<_> = (0..24_000).map(|i| beep(i as f32 / 48_000.)).collect();
    assert_eq!(samples[0], 0.);
    assert!(samples.iter().all(|s| s.abs() <= 0.18));
    assert!(samples.iter().any(|s| s.abs() > 0.17));
    assert!(samples[10_560..].iter().all(|s| *s == 0.));
}
