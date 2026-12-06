//! Systembereich: Ausgabegeräte, Gesamtlautstärke und Stummschaltung des Geräts.

use objc2_core_audio::*;
use serde::Serialize;
use volmix_core::device;

use crate::ca;

/// kAudioHardwareServiceDeviceProperty_VirtualMainVolume ('vmvc'): die Lautstärke,
/// die auch die Lautstärketasten und das Kontrollzentrum ändern. Über
/// AudioObjectGet/SetPropertyData erreichbar (so macht es z. B. auch MPD).
const VIRTUAL_MAIN_VOLUME: u32 = u32::from_be_bytes(*b"vmvc");
const OUT: u32 = kAudioObjectPropertyScopeOutput;
const MAIN: u32 = kAudioObjectPropertyElementMain;

// volmix-core kennt die Gerätearten unter denselben Codes.
const _: () = {
    assert!(device::TRANSPORT_BUILTIN == kAudioDeviceTransportTypeBuiltIn);
    assert!(device::TRANSPORT_BLUETOOTH == kAudioDeviceTransportTypeBluetooth);
    assert!(device::TRANSPORT_BLUETOOTH_LE == kAudioDeviceTransportTypeBluetoothLE);
    assert!(device::TRANSPORT_USB == kAudioDeviceTransportTypeUSB);
    assert!(device::TRANSPORT_HDMI == kAudioDeviceTransportTypeHDMI);
    assert!(device::TRANSPORT_DISPLAYPORT == kAudioDeviceTransportTypeDisplayPort);
    assert!(device::TRANSPORT_AIRPLAY == kAudioDeviceTransportTypeAirPlay);
};

#[derive(Debug, Clone, Serialize)]
pub struct OutputDevice {
    pub id: u32,
    /// Bleibt gleich, auch wenn das Gerät ab- und wieder angesteckt wird.
    pub uid: String,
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

pub fn output_devices() -> Vec<OutputDevice> {
    let ids: Vec<AudioObjectID> = ca::get_vec(
        kAudioObjectSystemObject as AudioObjectID,
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
    )
    .unwrap_or_default();

    ids.into_iter()
        .map(|id| (id, ca::device_uid(id).unwrap_or_default()))
        .filter(|(id, uid)| {
            let hidden = ca::get::<u32>(*id, kAudioDevicePropertyIsHidden, kAudioObjectPropertyScopeGlobal).unwrap_or(0) != 0;
            device::is_listed(ca::channel_count(*id, OUT), hidden, uid)
        })
        .map(|(id, uid)| OutputDevice {
            id,
            uid,
            name: ca::get_string(id, kAudioObjectPropertyName, kAudioObjectPropertyScopeGlobal)
                .unwrap_or_else(|_| volmix_core::i18n::text("device.unnamed", &[("id", &id.to_string())])),
            kind: device::kind(ca::get(id, kAudioDevicePropertyTransportType, kAudioObjectPropertyScopeGlobal).unwrap_or(0)),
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
    device::combine(l, r)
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
