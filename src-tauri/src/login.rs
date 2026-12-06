//! „Beim Anmelden starten“ mit der offiziellen macOS-Funktion (SMAppService).
//! VolMix steht dann in den Systemeinstellungen unter Allgemein > Anmeldeobjekte.
//! Die Entscheidungen (Standard an, Erneuern nach Updates) trifft volmix-core.

use std::path::PathBuf;
use std::time::UNIX_EPOCH;

use objc2::rc::Retained;
use objc2_service_management::{SMAppService, SMAppServiceStatus};
use volmix_core::login::{self as core, LoginPrefs, LoginService, LoginStatus};
pub use volmix_core::login::LoginState;

/// Das Anmeldeobjekt von VolMix selbst.
struct MainApp(Retained<SMAppService>);

impl MainApp {
    fn new() -> Self {
        Self(unsafe { SMAppService::mainAppService() })
    }
}

impl LoginService for MainApp {
    fn status(&self) -> LoginStatus {
        let st = unsafe { self.0.status() };
        if st == SMAppServiceStatus::Enabled {
            LoginStatus::Enabled
        } else if st == SMAppServiceStatus::RequiresApproval {
            LoginStatus::RequiresApproval
        } else if st == SMAppServiceStatus::NotFound {
            LoginStatus::NotFound
        } else {
            LoginStatus::NotRegistered
        }
    }

    fn register(&self) -> Result<(), String> {
        unsafe { self.0.registerAndReturnError() }.map_err(|e| e.localizedDescription().to_string())
    }

    fn unregister(&self) -> Result<(), String> {
        unsafe { self.0.unregisterAndReturnError() }.map_err(|e| e.localizedDescription().to_string())
    }
}

/// Merkt sich, was beim Autostart schon erledigt ist (neben den Lautstärken).
fn prefs_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("VolMix").join("settings.json"))
}

fn load() -> LoginPrefs {
    prefs_path().and_then(|p| std::fs::read(p).ok()).map(|b| LoginPrefs::parse(&b)).unwrap_or_default()
}

fn save(prefs: &LoginPrefs) {
    let Some(p) = prefs_path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, prefs.to_json());
}

/// Läuft VolMix von einem Ort, der bleibt (nicht aus Disk-Image, Download-Kopie, Papierkorb)?
fn installed() -> bool {
    std::env::current_exe().is_ok_and(|p| core::is_installed_path(&p.to_string_lossy()))
}

/// Erkennungsmerkmal dieser Programmdatei (ändert sich mit jedem Update).
fn build_id() -> Option<String> {
    let p = std::env::current_exe().ok()?;
    let modified = std::fs::metadata(&p).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(core::build_id(env!("CARGO_PKG_VERSION"), &p.display().to_string(), modified))
}

pub fn state() -> LoginState {
    objc2::rc::autoreleasepool(|_| core::state(&MainApp::new(), installed()))
}

/// Beim Start: einmalig auf „an“ stellen (Standard) und nach einem Update den Eintrag
/// erneuern. Wer den Autostart in den Systemeinstellungen ausgeschaltet hat, bei dem
/// bleibt er aus.
pub fn on_startup() {
    objc2::rc::autoreleasepool(|_| {
        let mut prefs = load();
        if core::on_startup(&MainApp::new(), &mut prefs, build_id(), installed()) {
            save(&prefs);
        }
    });
}

/// Schalter im ⋯-Menü.
pub fn set(enabled: bool) -> Result<LoginState, String> {
    objc2::rc::autoreleasepool(|_| {
        let svc = MainApp::new();
        let mut prefs = load();
        core::set_enabled(&svc, &mut prefs, enabled, build_id(), installed())?;
        save(&prefs);
        Ok(core::state(&svc, installed()))
    })
}

/// Öffnet Systemeinstellungen > Allgemein > Anmeldeobjekte.
pub fn open_settings() {
    unsafe { SMAppService::openSystemSettingsLoginItems() };
}
