//! Ton-Prozesse und geöffnete Apps von macOS abfragen. Das Zusammenfassen zu Apps
//! und „System“ übernimmt volmix-core.

use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};
use objc2_core_audio::*;
use volmix_core::grouping::ProcInfo;

use crate::ca;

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
