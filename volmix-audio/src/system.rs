//! Systembereich: Ausgabegeräte, Gesamtlautstärke und Stummschaltung des Geräts.

use objc2_core_audio::*;
use serde::Serialize;

use crate::ca;

/// kAudioHardwareServiceDeviceProperty_VirtualMainVolume ('vmvc'): die Lautstärke,
/// die auch die Lautstärketasten und das Kontrollzentrum ändern. Über
/// AudioObjectGet/SetPropertyData erreichbar (so macht es z. B. auch MPD).
const VIRTUAL_MAIN_VOLUME: u32 = u32::from_be_bytes(*b"vmvc");
const OUT: u32 = kAudioObjectPropertyScopeOutput;
const MAIN: u32 = kAudioObjectPropertyElementMain;

/// Präfix der UIDs unserer eigenen (privaten) Aggregate Devices.
pub const OWN_UID_PREFIX: &str = "volmix-";

#[derive(Debug, Clone, Serialize)]
pub struct OutputDevice {
    pub id: u32,
    pub name: String,
    /// "builtin", "bluetooth", "usb", "hdmi", "airplay" oder "other"
    pub kind: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutputState {
    pub devices: Vec<OutputDevice>,
    pub current: Option<u32>,
    /// None, wenn das Gerät keine Lautstärkeregelung hat (z. B. HDMI)
    pub volume: Option<f32>,
    pub muted: bool,
    pub can_mute: bool,
}

fn kind(transport: u32) -> &'static str {
    match transport {
        x if x == kAudioDeviceTransportTypeBuiltIn => "builtin",
        x if x == kAudioDeviceTransportTypeBluetooth || x == kAudioDeviceTransportTypeBluetoothLE => "bluetooth",
        x if x == kAudioDeviceTransportTypeUSB => "usb",
        x if x == kAudioDeviceTransportTypeHDMI || x == kAudioDeviceTransportTypeDisplayPort => "hdmi",
        x if x == kAudioDeviceTransportTypeAirPlay => "airplay",
        _ => "other",
    }
}

pub fn output_devices() -> Vec<OutputDevice> {
    let ids: Vec<AudioObjectID> = ca::get_vec(
        kAudioObjectSystemObject as AudioObjectID,
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
    )
    .unwrap_or_default();

    ids.into_iter()
        .filter(|&id| ca::channel_count(id, OUT) > 0)
        .filter(|&id| ca::get::<u32>(id, kAudioDevicePropertyIsHidden, kAudioObjectPropertyScopeGlobal).unwrap_or(0) == 0)
        .filter(|&id| !ca::device_uid(id).unwrap_or_default().starts_with(OWN_UID_PREFIX))
        .map(|id| OutputDevice {
            id,
            name: ca::get_string(id, kAudioObjectPropertyName, kAudioObjectPropertyScopeGlobal)
                .unwrap_or_else(|_| format!("Gerät {id}")),
            kind: kind(ca::get(id, kAudioDevicePropertyTransportType, kAudioObjectPropertyScopeGlobal).unwrap_or(0)),
        })
        .collect()
}

pub fn set_default_output(id: AudioObjectID) -> Result<(), ca::CaError> {
    ca::set_el(
        kAudioObjectSystemObject as AudioObjectID,
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectPropertyScopeGlobal,
        MAIN,
        id,
    )
}

/// Gesamtlautstärke 0.0 ... 1.0 des Geräts.
pub fn volume(dev: AudioObjectID) -> Option<f32> {
    if let Ok(v) = ca::get_el::<f32>(dev, VIRTUAL_MAIN_VOLUME, OUT, MAIN) {
        return Some(v);
    }
    if let Ok(v) = ca::get_el::<f32>(dev, kAudioDevicePropertyVolumeScalar, OUT, MAIN) {
        return Some(v);
    }
    // Manche Geräte haben nur Lautstärken pro Kanal.
    let l = ca::get_el::<f32>(dev, kAudioDevicePropertyVolumeScalar, OUT, 1).ok();
    let r = ca::get_el::<f32>(dev, kAudioDevicePropertyVolumeScalar, OUT, 2).ok();
    match (l, r) {
        (Some(l), Some(r)) => Some((l + r) / 2.0),
        (Some(v), None) | (None, Some(v)) => Some(v),
        _ => None,
    }
}

pub fn set_volume(dev: AudioObjectID, v: f32) {
    let v = v.clamp(0.0, 1.0);
    if ca::settable(dev, VIRTUAL_MAIN_VOLUME, OUT, MAIN) && ca::set_el(dev, VIRTUAL_MAIN_VOLUME, OUT, MAIN, v).is_ok() {
        return;
    }
    if ca::settable(dev, kAudioDevicePropertyVolumeScalar, OUT, MAIN)
        && ca::set_el(dev, kAudioDevicePropertyVolumeScalar, OUT, MAIN, v).is_ok()
    {
        return;
    }
    for ch in [1, 2] {
        if ca::settable(dev, kAudioDevicePropertyVolumeScalar, OUT, ch) {
            let _ = ca::set_el(dev, kAudioDevicePropertyVolumeScalar, OUT, ch, v);
        }
    }
}

pub fn muted(dev: AudioObjectID) -> bool {
    ca::get_el::<u32>(dev, kAudioDevicePropertyMute, OUT, MAIN).map(|m| m != 0).unwrap_or(false)
}

pub fn can_mute(dev: AudioObjectID) -> bool {
    ca::settable(dev, kAudioDevicePropertyMute, OUT, MAIN)
}

pub fn set_muted(dev: AudioObjectID, m: bool) {
    let _ = ca::set_el::<u32>(dev, kAudioDevicePropertyMute, OUT, MAIN, m as u32);
}

pub fn state() -> OutputState {
    let current = ca::default_output_device().ok().filter(|&d| d != 0);
    OutputState {
        devices: output_devices(),
        current,
        volume: current.and_then(volume),
        muted: current.map(muted).unwrap_or(false),
        can_mute: current.map(can_mute).unwrap_or(false),
    }
}
