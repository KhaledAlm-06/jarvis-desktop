pub mod aec;
pub mod capture;
pub mod playback;
pub mod resample;
pub mod vad;
pub mod wake;

use crate::config::resolve_asset;
use cpal::traits::{DeviceTrait, HostTrait};
use ort::environment::Environment;
use serde::Serialize;
use std::sync::OnceLock;

static ORT_ENV: OnceLock<Result<Environment, String>> = OnceLock::new();

pub fn ensure_ort_initialized() -> Result<Environment, String> {
    ORT_ENV
        .get_or_init(|| {
            let dylib = resolve_asset(&["runtime", "sherpa", "onnxruntime.dll"]);
            if !dylib.is_file() {
                return Err(format!("Missing onnxruntime.dll at {}", dylib.display()));
            }
            let builder = ort::init_from(&dylib).map_err(|e| e.to_string())?;
            builder.build().map_err(|e| e.to_string())
        })
        .clone()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
    pub is_bluetooth_handsfree: bool,
    pub is_headset_mic: bool,
    pub sample_rate: u32,
    pub channels: u16,
}

pub fn is_bluetooth_handsfree_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    if (low.contains("stereo") || low.contains("a2dp"))
        && !low.contains("hands-free")
        && !low.contains("handsfree")
    {
        return false;
    }
    low.contains("hands-free")
        || low.contains("handsfree")
        || low.contains("hfp")
        || low.contains("ag audio")
        || (low.contains("bluetooth") && (low.contains("headset") || low.contains("call")))
        || (low.contains("headset")
            && (low.contains("xm")
                || low.contains("qc")
                || low.contains("bose")
                || low.contains("airpods")
                || low.contains("buds")
                || low.contains("sony")
                || low.contains("jabra")
                || low.contains("beats")
                || low.contains("soundcore")
                || low.contains("jbl")
                || low.contains("sennheiser")
                || low.contains("nothing")))
        || (low.contains("airpods") && low.contains("headset"))
        || (low.contains("buds") && low.contains("headset"))
        || (low.contains("soundcore") && low.contains("microphone"))
        || (low.contains("jbl") && low.contains("microphone"))
}

pub fn is_bluetooth_output_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    is_bluetooth_handsfree_name(&low)
        || low.contains("bluetooth")
        || low.contains("a2dp")
        || low.contains("soundcore")
        || low.contains("space one")
        || low.contains("jbl")
        || low.contains("tune510")
        || low.contains("echo pop")
        || low.contains("airpods")
        || low.contains("wh-1000")
        || low.contains("wf-1000")
        || low.contains("buds")
        || (low.contains("bose") && (low.contains("qc") || low.contains("headphones")))
}

pub fn is_headset_mic_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    is_bluetooth_handsfree_name(&low) || (low.contains("headset") && low.contains("microphone"))
}

fn is_virtual_non_speech_input(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("steam")
        || low.contains("stereo mix")
        || low.contains("what u hear")
        || low.contains("cable output")
        || low.contains("vb-audio")
        || low.contains("voicemeeter")
}

pub fn device_display_name(dev: &cpal::Device) -> Option<String> {
    dev.description().ok().map(|d| d.name().to_string())
}

pub fn list_input_devices() -> Vec<AudioDeviceInfo> {
    let host = cpal::default_host();
    let default_name = host
        .default_input_device()
        .and_then(|d| device_display_name(&d))
        .unwrap_or_default();
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dev in devices {
        let Some(name) = device_display_name(&dev) else {
            continue;
        };
        let cfg = dev.default_input_config().ok();
        let (sr, ch) = cfg
            .map(|c| (c.sample_rate(), c.channels()))
            .unwrap_or((48_000, 1));
        out.push(AudioDeviceInfo {
            is_default: !default_name.is_empty() && name == default_name,
            is_bluetooth_handsfree: is_bluetooth_handsfree_name(&name),
            is_headset_mic: is_headset_mic_name(&name),
            name,
            sample_rate: sr,
            channels: ch,
        });
    }
    out
}

pub fn list_output_devices() -> Vec<AudioDeviceInfo> {
    let host = cpal::default_host();
    let default_name = host
        .default_output_device()
        .and_then(|d| device_display_name(&d))
        .unwrap_or_default();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dev in devices {
        let Some(name) = device_display_name(&dev) else {
            continue;
        };
        let cfg = dev.default_output_config().ok();
        let (sr, ch) = cfg
            .map(|c| (c.sample_rate(), c.channels()))
            .unwrap_or((48_000, 2));
        out.push(AudioDeviceInfo {
            is_default: !default_name.is_empty() && name == default_name,
            is_bluetooth_handsfree: is_bluetooth_handsfree_name(&name),
            is_headset_mic: false,
            name,
            sample_rate: sr,
            channels: ch,
        });
    }
    out
}

/// Selects the best capture device name + optional Bluetooth warning if the default device is BT HFP.
pub fn pick_capture_device(
    explicit_name: &str,
    prefer_non_headset: bool,
) -> (Option<String>, Option<String>) {
    let list = list_input_devices();
    let trimmed = explicit_name.trim();
    if !trimmed.is_empty() {
        if let Some(found) = list.iter().find(|d| d.name.eq_ignore_ascii_case(trimmed)) {
            let warn = if found.is_bluetooth_handsfree {
                Some(format!(
                    "Selected microphone '{}' uses Bluetooth Hands-Free (muffled mono audio).",
                    found.name
                ))
            } else {
                None
            };
            return (Some(found.name.clone()), warn);
        }
    }

    let default_dev = list.iter().find(|d| d.is_default).or_else(|| list.first());
    if let Some(def) = default_dev {
        if prefer_non_headset && def.is_headset_mic {
            if let Some(non_hs) = list
                .iter()
                .find(|d| !d.is_headset_mic && !is_virtual_non_speech_input(&d.name))
                .or_else(|| list.iter().find(|d| !d.is_headset_mic))
            {
                let warn = if def.is_bluetooth_handsfree {
                    Some(format!(
                        "Default mic '{}' is Bluetooth Hands-Free; switched to non-headset mic '{}'.",
                        def.name, non_hs.name
                    ))
                } else {
                    None
                };
                return (Some(non_hs.name.clone()), warn);
            }
        }
        let warn = if def.is_bluetooth_handsfree {
            Some(format!(
                "Default mic '{}' is Bluetooth Hands-Free (no non-headset mic available).",
                def.name
            ))
        } else {
            None
        };
        return (Some(def.name.clone()), warn);
    }
    (None, None)
}
