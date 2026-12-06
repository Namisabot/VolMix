//! „Beim Anmelden starten“ mit der offiziellen macOS-Funktion (SMAppService).
//! VolMix steht dann in den Systemeinstellungen unter Allgemein > Anmeldeobjekte.

use std::path::PathBuf;
use std::time::UNIX_EPOCH;

use objc2::rc::Retained;
use objc2_service_management::{SMAppService, SMAppServiceStatus};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub struct LoginState {
    /// Startet VolMix beim Anmelden?
    pub enabled: bool,
    /// macOS wartet auf eine Freigabe in den Systemeinstellungen.
    pub needs_approval: bool,
    /// VolMix läuft nicht aus dem Programme-Ordner (z. B. direkt aus dem Download).
    pub not_installed: bool,
}

/// Merkt sich, was VolMix beim Autostart schon erledigt hat.
#[derive(Default, Serialize, Deserialize)]
struct Prefs {
    /// Wurde der Autostart schon einmal von selbst eingeschaltet (Standard: an)?
    #[serde(default)]
    login_default_done: bool,
    /// Für welche Programmversion der Autostart zuletzt eingetragen wurde.
    #[serde(default)]
    login_registered_for: Option<String>,
}

fn prefs_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("VolMix").join("settings.json"))
}

impl Prefs {
    fn load() -> Self {
        prefs_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        let Some(p) = prefs_path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(p, json);
        }
    }
}

/// Läuft VolMix von einem Ort, der bleibt? Also nicht aus einem Disk-Image, einer
/// abgeschotteten Download-Kopie (App Translocation) oder dem Papierkorb.
pub fn installed() -> bool {
    let Ok(p) = std::env::current_exe() else { return false };
    let s = p.to_string_lossy();
    !(s.starts_with("/Volumes/") || s.contains("/AppTranslocation/") || s.contains("/.Trash/"))
}

/// Erkennungsmerkmal dieser Programmdatei. Ändert sich bei jedem Update und jeder
/// neuen Signatur, damit der Autostart danach auf die neue Version zeigt.
fn build_id() -> Option<String> {
    let p = std::env::current_exe().ok()?;
    let modified = std::fs::metadata(&p).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(format!("{} {} {modified}", env!("CARGO_PKG_VERSION"), p.display()))
}

fn service() -> Retained<SMAppService> {
    unsafe { SMAppService::mainAppService() }
}

fn status(svc: &SMAppService) -> SMAppServiceStatus {
    unsafe { svc.status() }
}

fn register(svc: &SMAppService) -> Result<(), String> {
    unsafe { svc.registerAndReturnError() }.map_err(|e| e.localizedDescription().to_string())
}

fn unregister(svc: &SMAppService) -> Result<(), String> {
    unsafe { svc.unregisterAndReturnError() }.map_err(|e| e.localizedDescription().to_string())
}

pub fn state() -> LoginState {
    objc2::rc::autoreleasepool(|_| {
        let st = status(&service());
        LoginState {
            enabled: st == SMAppServiceStatus::Enabled,
            needs_approval: st == SMAppServiceStatus::RequiresApproval,
            not_installed: !installed(),
        }
    })
}

/// Beim Start: einmalig auf „an“ stellen (Standard) und nach einem Update den Eintrag
/// erneuern. Wer den Autostart in den Systemeinstellungen ausgeschaltet hat, bei dem
/// bleibt er aus.
pub fn on_startup() {
    if !installed() {
        return;
    }
    objc2::rc::autoreleasepool(|_| {
        let svc = service();
        let mut p = Prefs::load();
        let id = build_id();
        if !p.login_default_done {
            p.login_default_done = true;
            if register(&svc).is_ok() {
                p.login_registered_for = id;
            }
            p.save();
        } else if status(&svc) == SMAppServiceStatus::Enabled && p.login_registered_for != id {
            let _ = unregister(&svc);
            if register(&svc).is_ok() {
                p.login_registered_for = id;
            }
            p.save();
        }
    });
}

/// Schalter im ⋯-Menü.
pub fn set(enabled: bool) -> Result<LoginState, String> {
    if enabled && !installed() {
        return Err("Bitte VolMix zuerst in den Ordner „Programme“ ziehen und von dort öffnen.".into());
    }
    objc2::rc::autoreleasepool(|_| {
        let svc = service();
        let mut p = Prefs::load();
        p.login_default_done = true;
        if enabled {
            register(&svc)?;
            p.login_registered_for = build_id();
        } else {
            if let Err(e) = unregister(&svc) {
                if status(&svc) == SMAppServiceStatus::Enabled {
                    return Err(e);
                }
            }
            p.login_registered_for = None;
        }
        p.save();
        Ok::<(), String>(())
    })?;
    Ok(state())
}

/// Öffnet Systemeinstellungen > Allgemein > Anmeldeobjekte.
pub fn open_settings() {
    unsafe { SMAppService::openSystemSettingsLoginItems() };
}
