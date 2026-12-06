//! Audio-Prozesse von Core Audio auflisten und zu Apps gruppieren.

use std::collections::BTreeMap;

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

/// Systemdienste, die nicht als "App" im Mixer auftauchen sollen.
fn is_system_noise(bundle_id: &str) -> bool {
    matches!(
        bundle_id,
        "com.apple.audio.coreaudiod" | "com.apple.controlcenter" | "com.apple.springboard"
    ) || bundle_id.starts_with("com.apple.audio.")
}

pub fn group_by_app(procs: &[AudioProc]) -> Vec<AppGroup> {
    let mut map: BTreeMap<String, AppGroup> = BTreeMap::new();
    for p in procs {
        if is_system_noise(&p.bundle_id) {
            continue;
        }
        let main_pid = responsible_pid(p.pid);
        let key = crate::icon::bundle_id_for_pid(main_pid)
            .or_else(|| (!p.bundle_id.is_empty()).then(|| p.bundle_id.clone()))
            .unwrap_or_else(|| format!("pid:{main_pid}"));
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
