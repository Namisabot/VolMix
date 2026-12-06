//! Audio-Prozesse von Core Audio auflisten und zu Apps gruppieren.

use std::collections::BTreeMap;

use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};
use objc2_core_audio::*;

use crate::ca;

unsafe extern "C" {
    /// Liefert die "verantwortliche" PID, also z. B. Chrome für einen Chrome-Helper
    /// oder Safari für einen WebKit-Prozess. Private, aber stabile libSystem-Funktion
    /// (u. a. von Chromium verwendet).
    fn responsibility_get_pid_responsible_for_pid(pid: libc::pid_t) -> libc::pid_t;
}

#[derive(Debug, Clone)]
pub struct AudioProc {
    pub object_id: AudioObjectID,
    pub pid: i32,
    pub bundle_id: String,
    pub running_output: bool,
}

/// Eine App mit all ihren Audio-Prozessen.
#[derive(Debug, Clone)]
pub struct AppGroup {
    /// Stabiler Schlüssel zum Speichern (Bundle-ID der Haupt-App, sonst Prozessname).
    pub key: String,
    pub main_pid: i32,
    pub objects: Vec<AudioObjectID>,
    pub running_output: bool,
}

pub fn list_processes() -> Vec<AudioProc> {
    let ids: Vec<AudioObjectID> = ca::get_vec(
        kAudioObjectSystemObject as AudioObjectID,
        kAudioHardwarePropertyProcessObjectList,
        kAudioObjectPropertyScopeGlobal,
    )
    .unwrap_or_default();

    let own_pid = std::process::id() as i32;
    ids.into_iter()
        .filter_map(|id| {
            let pid: i32 = ca::get(id, kAudioProcessPropertyPID, kAudioObjectPropertyScopeGlobal).ok()?;
            if pid == own_pid {
                return None;
            }
            let bundle_id =
                ca::get_string(id, kAudioProcessPropertyBundleID, kAudioObjectPropertyScopeGlobal).unwrap_or_default();
            let running: u32 =
                ca::get(id, kAudioProcessPropertyIsRunningOutput, kAudioObjectPropertyScopeGlobal).unwrap_or(0);
            Some(AudioProc { object_id: id, pid, bundle_id, running_output: running != 0 })
        })
        .collect()
}

fn responsible_pid(pid: i32) -> i32 {
    let r = unsafe { responsibility_get_pid_responsible_for_pid(pid) };
    if r > 0 { r } else { pid }
}

/// Schlüssel des Sammel-Eintrags "System" (Systemtöne, loginwindow, Hintergrunddienste …).
pub const SYSTEM_KEY: &str = "system";

/// Prozesse, die gar nicht auftauchen sollen (der Audio-Dienst selbst).
fn is_ignored(bundle_id: &str) -> bool {
    bundle_id == "com.apple.audio.coreaudiod" || bundle_id.starts_with("com.apple.audio.")
}

pub fn group_by_app(procs: &[AudioProc]) -> Vec<AppGroup> {
    let own_pid = std::process::id() as i32;
    let mut map: BTreeMap<String, AppGroup> = BTreeMap::new();
    for p in procs {
        if is_ignored(&p.bundle_id) {
            continue;
        }
        let main_pid = responsible_pid(p.pid);
        let meta = crate::icon::app_meta(main_pid);
        let bundle = meta
            .as_ref()
            .and_then(|m| m.bundle_id.clone())
            .or_else(|| (!p.bundle_id.is_empty()).then(|| p.bundle_id.clone()));

        // VolMix selbst (auch eine zweite, ältere Instanz und unsere Web-Prozesse)
        // macht keinen eigenen Ton und gehört nicht in die Liste.
        if main_pid == own_pid
            || bundle.as_deref() == Some(crate::instance::BUNDLE_ID)
            || p.bundle_id == crate::instance::BUNDLE_ID
        {
            continue;
        }

        // Zu "System" zählt alles, was keine eigene App ist (z. B. systemsoundserverd),
        // und Apple-Dienste ohne Dock-Symbol (z. B. loginwindow). Menüleisten-Apps
        // anderer Hersteller bleiben eigene Einträge.
        let is_system = match &meta {
            None => true,
            Some(m) => !m.regular && bundle.as_deref().is_none_or(|b| b.starts_with("com.apple.")),
        };
        let key = if is_system {
            SYSTEM_KEY.to_string()
        } else {
            bundle.unwrap_or_else(|| format!("pid:{main_pid}"))
        };

        let g = map.entry(key.clone()).or_insert_with(|| AppGroup {
            key,
            main_pid,
            objects: Vec::new(),
            running_output: false,
        });
        g.objects.push(p.object_id);
        g.running_output |= p.running_output;
    }
    for g in map.values_mut() {
        g.objects.sort_unstable();
    }
    map.into_values().collect()
}

/// Alle geöffneten normalen Apps (mit Dock-Symbol) als (Schlüssel, PID), auch wenn sie
/// noch keinen Ton hatten. Der Schlüssel passt zu dem aus `group_by_app`.
pub fn regular_apps() -> Vec<(String, i32)> {
    let own_pid = std::process::id() as i32;
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter(|a| a.activationPolicy() == NSApplicationActivationPolicy::Regular && !a.isTerminated())
        .filter_map(|a| {
            let pid = a.processIdentifier();
            if pid <= 0 || pid == own_pid {
                return None;
            }
            let key = a.bundleIdentifier().map(|s| s.to_string()).unwrap_or_else(|| format!("pid:{pid}"));
            (key != crate::instance::BUNDLE_ID).then_some((key, pid))
        })
        .collect()
}
