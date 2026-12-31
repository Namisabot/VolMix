//! Ton-Prozesse und geöffnete Apps von macOS abfragen. Das Zusammenfassen zu Apps
//! und „System“ übernimmt volmix-core.

use std::ptr::NonNull;

use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};
use objc2_core_audio::*;
use volmix_core::grouping::ProcInfo;

use crate::ca::{self, CaError};

unsafe extern "C" {
    /// Liefert die "verantwortliche" PID, also z. B. Chrome für einen Chrome-Helper
    /// oder Safari für einen WebKit-Prozess. Private, aber stabile libSystem-Funktion
    /// (u. a. von Chromium verwendet).
    fn responsibility_get_pid_responsible_for_pid(pid: libc::pid_t) -> libc::pid_t;
}

/// Alle Prozesse, die Core Audio als Ton-Quelle kennt.
pub fn list_processes() -> Vec<ProcInfo> {
    let ids: Vec<AudioObjectID> = ca::get_vec(
        kAudioObjectSystemObject as AudioObjectID,
        kAudioHardwarePropertyProcessObjectList,
        kAudioObjectPropertyScopeGlobal,
    )
    .unwrap_or_default();

    ids.into_iter()
        .filter_map(|id| {
            let pid: i32 = ca::get(id, kAudioProcessPropertyPID, kAudioObjectPropertyScopeGlobal).ok()?;
            let bundle_id =
                ca::get_string(id, kAudioProcessPropertyBundleID, kAudioObjectPropertyScopeGlobal).unwrap_or_default();
            let running: u32 =
                ca::get(id, kAudioProcessPropertyIsRunningOutput, kAudioObjectPropertyScopeGlobal).unwrap_or(0);
            Some(ProcInfo { object_id: id, pid, bundle_id, running_output: running != 0 })
        })
        .collect()
}

/// Das Prozess-Objekt von VolMix selbst.
pub fn own_object() -> Result<AudioObjectID, CaError> {
    object_of(std::process::id() as i32)
}

/// Das Prozess-Objekt zu einer PID.
pub fn object_of(pid: i32) -> Result<AudioObjectID, CaError> {
    let mut a = ca::addr(kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioObjectPropertyScopeGlobal);
    let mut object: AudioObjectID = 0;
    let mut size = size_of::<AudioObjectID>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&mut a),
            size_of::<i32>() as u32,
            (&raw const pid).cast(),
            NonNull::from(&mut size),
            NonNull::from(&mut object).cast(),
        )
    };
    let what = "kAudioHardwarePropertyTranslatePIDToProcessObject";
    ca::check(what, status)?;
    if object == 0 { Err(CaError { what, status: kAudioHardwareBadObjectError as ca::OSStatus }) } else { Ok(object) }
}

/// Prozess-Objekte, die Ton ausgeben, aber nur auf anderen Geräten als `output_uid`.
pub fn playing_elsewhere(output_uid: &str) -> Vec<AudioObjectID> {
    let Ok(output) = ca::device_by_uid(output_uid) else { return Vec::new() };
    let ids: Vec<AudioObjectID> = ca::get_vec(
        kAudioObjectSystemObject as AudioObjectID,
        kAudioHardwarePropertyProcessObjectList,
        kAudioObjectPropertyScopeGlobal,
    )
    .unwrap_or_default();
    ids.into_iter()
        .filter(|&id| {
            let running: u32 = ca::get(id, kAudioProcessPropertyIsRunningOutput, kAudioObjectPropertyScopeGlobal).unwrap_or(0);
            let devices: Vec<AudioObjectID> = ca::get_vec(id, kAudioProcessPropertyDevices, kAudioObjectPropertyScopeOutput).unwrap_or_default();
            running != 0 && !devices.is_empty() && !devices.contains(&output)
        })
        .collect()
}

/// Die App, zu der ein Prozess gehört (0 oder negativ: unbekannt).
pub fn responsible_pid(pid: i32) -> i32 {
    unsafe { responsibility_get_pid_responsible_for_pid(pid) }
}

/// Der Prozess, der `pid` gestartet hat (0: unbekannt, z. B. weil er schon beendet ist).
pub fn parent_pid(pid: i32) -> i32 {
    if pid <= 0 {
        return 0;
    }
    let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdshortinfo>() as libc::c_int;
    let n = unsafe {
        libc::proc_pidinfo(pid, libc::PROC_PIDT_SHORTBSDINFO, 0, (&raw mut info).cast(), size)
    };
    if n == size { info.pbsi_ppid as i32 } else { 0 }
}

/// Alle geöffneten normalen Apps (mit Dock-Symbol) als (Bundle-ID, PID).
pub fn regular_apps() -> Vec<(Option<String>, i32)> {
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter(|a| a.activationPolicy() == NSApplicationActivationPolicy::Regular && !a.isTerminated())
        .map(|a| (a.bundleIdentifier().map(|s| s.to_string()), a.processIdentifier()))
        .collect()
}
