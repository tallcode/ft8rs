//! Resolve only explicit output endpoints. Never follow the system default,
//! even when the user chose the endpoint that happens to be default today.
use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{Device, DeviceType, InterfaceType};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(in crate::app) struct AlertDevice {
    pub id: String,
    // Only a label for a disconnected device. A name is never a selector.
    pub name: String,
}

pub(super) fn list() -> Vec<AlertDevice> {
    let Ok(outputs) = enumerate() else {
        log::warn!("DX alert output enumeration unavailable");
        return Vec::new();
    };
    outputs
        .into_iter()
        .filter_map(|(id, device)| {
            Some(AlertDevice {
                id,
                name: name(&device)?,
            })
        })
        .collect()
}

pub(super) fn selected(id: &str) -> Result<Device, &'static str> {
    enumerate()?
        .remove(id)
        .filter(|device| name(device).is_some())
        .ok_or("selected output missing or ambiguous")
}

fn name(device: &Device) -> Option<String> {
    let info = device.description().ok()?;
    // WASAPI also reports MMDEVAPI endpoint wrappers as virtual interfaces,
    // so that interface flag alone cannot identify software routing.
    if info.interface_type() == InterfaceType::Aggregate
        || info.device_type() == DeviceType::Virtual
    {
        return None;
    }
    let name = info.name().trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn enumerate() -> Result<BTreeMap<String, Device>, &'static str> {
    // CPAL's CoreAudio and WASAPI enumerators return pinned devices. Their
    // default-output handles can migrate mid-stream, even with the same ID.
    let backend = cpal::available_hosts()
        .into_iter()
        .find(|host| matches!(host.name(), "CoreAudio" | "WASAPI" | "ALSA"))
        .ok_or("no supported audio backend")?;
    let host = cpal::host_from_id(backend).map_err(|_| "audio backend unavailable")?;
    let devices = host
        .output_devices()
        .map_err(|_| "could not list outputs")?;
    Ok(pinned(devices.filter_map(|device| {
        let id = device.id().ok()?;
        Some((id.to_string(), device))
    })))
}

fn pinned<T>(devices: impl Iterator<Item = (String, T)>) -> BTreeMap<String, T> {
    let mut entries = BTreeMap::new();
    for (id, device) in devices {
        if is_explicit_output_id(&id) {
            // An ID collision invalidates every occurrence, including the first.
            entries
                .entry(id)
                .and_modify(|entry| *entry = None)
                .or_insert(Some(device));
        }
    }
    // ALSA can expose both raw and format-converting paths to one endpoint.
    // Show plughw once. A saved hw ID is never redirected to a different ID.
    let aliases: Vec<_> = entries
        .keys()
        .filter_map(|id| id.strip_prefix("alsa:plughw:"))
        .map(|tail| format!("alsa:hw:{tail}"))
        .collect();
    for alias in aliases {
        entries.remove(&alias);
    }
    entries
        .into_iter()
        .filter_map(|(id, value)| Some((id, value?)))
        .collect()
}

/// Validate the ID format only. Playback still needs a unique, live device.
pub(in crate::app) fn is_explicit_output_id(id: &str) -> bool {
    let Some((host, endpoint)) = id.split_once(':') else {
        return false;
    };
    match host {
        "coreaudio" | "wasapi" => {
            let endpoint = endpoint.trim();
            !endpoint.is_empty() && !endpoint.eq_ignore_ascii_case("default")
        }
        // Only explicit named ALSA hardware. Numeric card indices can be
        // reassigned on reconnect and virtual PCMs can follow other routes.
        "alsa" => {
            let Some((card, dev)) = endpoint
                .strip_prefix("plughw:CARD=")
                .or_else(|| endpoint.strip_prefix("hw:CARD="))
                .and_then(|tail| tail.split_once(",DEV="))
            else {
                return false;
            };
            card.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && card
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                && !dev.is_empty()
                && dev.bytes().all(|b| b.is_ascii_digit())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_backend_and_id_only_even_for_identical_names() {
        let devices = pinned(
            [
                ("coreaudio:abc:de", "Speakers"),
                ("coreaudio:other", "Speakers"),
                ("wasapi:abc:de", "Headphones"),
                ("wasapi:duplicate", "First"),
                ("wasapi:duplicate", "Second"),
                ("wasapi:duplicate", "Third"),
            ]
            .into_iter()
            .map(|(id, name)| (id.to_owned(), name)),
        );
        assert_eq!(devices.len(), 3);
        assert_eq!(devices["coreaudio:abc:de"], "Speakers");
        assert_eq!(devices["wasapi:abc:de"], "Headphones");
        for id in [
            "",
            "0",
            "Speakers",
            "abc:de",
            "coreaudio:ABC:de",
            "wasapi:duplicate",
            "wasapi:removed",
        ] {
            assert!(!devices.contains_key(id));
        }
    }

    #[test]
    fn aliases_and_unsupported_backends_are_not_selectable() {
        for id in [
            "default",
            "coreaudio:",
            "coreaudio: Default ",
            "wasapi:default",
            "wasapi:DEFAULT",
            "alsa:default",
            "alsa:default:CARD=PCH",
            "alsa:pulse",
            "alsa:pipewire",
            "alsa:hw:0,0",
            "alsa:hw:CARD=0,DEV=0",
            "alsa:plughw:CARD=1,DEV=1",
            "alsa:hw:CARD=USB",
            "alsa:hw:CARD=USB,DEV=0,EXTRA=1",
            "pulseaudio:default",
            "jack:output",
        ] {
            assert!(!is_explicit_output_id(id), "{id}");
        }
    }

    #[test]
    fn named_alsa_endpoints_prefer_one_format_converting_path() {
        let devices = pinned(
            [
                ("alsa:hw:CARD=PCH,DEV=0".to_owned(), 1),
                ("alsa:plughw:CARD=PCH,DEV=0".to_owned(), 2),
                ("alsa:hw:CARD=PCH,DEV=1".to_owned(), 3),
            ]
            .into_iter(),
        );
        assert_eq!(devices.len(), 2);
        assert_eq!(devices["alsa:plughw:CARD=PCH,DEV=0"], 2);
        assert_eq!(devices["alsa:hw:CARD=PCH,DEV=1"], 3);
        assert!(!devices.contains_key("alsa:hw:CARD=PCH,DEV=0"));
    }
}
