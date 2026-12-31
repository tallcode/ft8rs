//! Local receiver notification on an explicitly chosen output only.
mod outputs;

use super::{DxSignal, DxStatus};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
pub(in crate::app) use outputs::{alert_devices, fixed_endpoint as is_alert_endpoint};
use std::time::Duration;

pub(super) fn direct_call(signal: &DxSignal, target: &str, operator: &str) -> bool {
    if operator.is_empty()
        || target.is_empty()
        || target.eq_ignore_ascii_case(operator)
        || signal.status != DxStatus::Formal
        || signal.identity_conflict
        || signal.hash_bits.is_some()
        || !signal.freq.is_finite()
        || !signal.dt.is_finite()
    {
        return false;
    }
    // Compare full, literal call fields. In particular a Fox reply with
    // <sender> can identify several stations and must not sound the alarm.
    let body: Vec<_> = signal.text.split_whitespace().collect();
    let own = |call: &str| call.eq_ignore_ascii_case(operator);
    let from = |call: &str| call.eq_ignore_ascii_case(target);
    match body.as_slice() {
        [first, "RR73;", second, sender, _] => from(sender) && (own(first) || own(second)),
        [to, sender] | [to, sender, _] | [to, sender, "R", _] => {
            !matches!(*to, "CQ" | "QRZ" | "DE") && own(to) && from(sender)
        }
        _ => false,
    }
}

/// A manual test observes the result. DX notifications can detach immediately.
pub(in crate::app) fn play_alert(id: &str) -> Option<std::thread::JoinHandle<bool>> {
    if !is_alert_endpoint(id) {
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
    let device = outputs::selected(id)?;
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
    .map_err(|_| "could not open or start the selected output")
}

fn beep(seconds: f32) -> f32 {
    let gain = (seconds.min(0.22 - seconds) / 0.012).clamp(0., 1.);
    0.18 * gain * (std::f32::consts::TAU * 880. * seconds).sin()
}

fn tone<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
) -> Result<(), cpal::Error> {
    let rate = config.sample_rate as f32;
    let channels = config.channels as usize;
    let mut index = 0;
    let (failed, errors) = std::sync::mpsc::channel();
    let stream = device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            for frame in data.chunks_mut(channels) {
                frame.fill(T::from_sample(beep(index as f32 / rate)));
                index += 1;
            }
        },
        move |e| {
            let _ = failed.send(e);
        },
        Some(Duration::from_secs(1)),
    )?;
    stream.play()?;
    match errors.recv_timeout(Duration::from_millis(500)) {
        Ok(e) => Err(e),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Ok(()),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err(cpal::ErrorKind::DeviceNotAvailable.into())
        }
    }
}

#[test]
fn notification_has_a_short_bounded_envelope() {
    let samples: Vec<_> = (0..24_000).map(|i| beep(i as f32 / 48_000.)).collect();
    assert_eq!(samples[0], 0.);
    assert!(samples.iter().all(|s| s.abs() <= 0.18));
    assert!(samples.iter().any(|s| s.abs() > 0.17));
    assert!(samples[10_560..].iter().all(|s| *s == 0.));
}
