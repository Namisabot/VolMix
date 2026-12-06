//! „Beim Anmelden starten“: Entscheidungen, unabhängig von der macOS-Funktion dahinter.

use serde::{Deserialize, Serialize};

/// Zustand des Anmeldeobjekts, wie macOS ihn meldet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginStatus {
    NotRegistered,
    Enabled,
    RequiresApproval,
    NotFound,
}

/// Die macOS-Funktion, die das Anmeldeobjekt verwaltet.
pub trait LoginService {
    fn status(&self) -> LoginStatus;
    fn register(&self) -> Result<(), String>;
    fn unregister(&self) -> Result<(), String>;
}

/// Was VolMix sich dazu merkt (in `settings.json`).
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoginPrefs {
    /// Wurde der Autostart schon einmal von selbst eingeschaltet (Standard: an)?
    #[serde(default)]
    pub login_default_done: bool,
    /// Für welche Programmversion der Autostart zuletzt eingetragen wurde.
    #[serde(default)]
    pub login_registered_for: Option<String>,
}

impl LoginPrefs {
    /// Kaputte oder fehlende Datei ergibt die Standardwerte.
    pub fn parse(bytes: &[u8]) -> Self {
        serde_json::from_slice(bytes).unwrap_or_default()
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).unwrap_or_default()
    }
}

/// Für die Oberfläche.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LoginState {
    /// Startet VolMix beim Anmelden?
    pub enabled: bool,
    /// macOS wartet auf eine Freigabe in den Systemeinstellungen.
    pub needs_approval: bool,
    /// VolMix läuft nicht aus einem festen Ordner (z. B. direkt aus dem Download).
    pub not_installed: bool,
}

/// Läuft VolMix von einem Ort, der bleibt? Also nicht aus einem Disk-Image, einer
/// abgeschotteten Download-Kopie (App Translocation) oder dem Papierkorb.
pub fn is_installed_path(path: &str) -> bool {
    !(path.starts_with("/Volumes/") || path.contains("/AppTranslocation/") || path.contains("/.Trash/"))
}

/// Erkennungsmerkmal einer Programmdatei. Ändert sich bei jedem Update und jeder neuen
/// Signatur, damit der Autostart danach auf die neue Version zeigt.
pub fn build_id(version: &str, exe: &str, modified_secs: u64) -> String {
    format!("{version} {exe} {modified_secs}")
}

pub fn state(svc: &impl LoginService, installed: bool) -> LoginState {
    let st = svc.status();
    LoginState {
        enabled: st == LoginStatus::Enabled,
        needs_approval: st == LoginStatus::RequiresApproval,
        not_installed: !installed,
    }
}

/// Beim Start: einmalig einschalten (Standard) und nach einem Update den Eintrag
/// erneuern. Wer den Autostart in den Systemeinstellungen ausgeschaltet hat, bei dem
/// bleibt er aus. Gibt zurück, ob sich `prefs` geändert hat (dann speichern).
pub fn on_startup(svc: &impl LoginService, prefs: &mut LoginPrefs, build: Option<String>, installed: bool) -> bool {
    if !installed {
        return false;
    }
    if !prefs.login_default_done {
        prefs.login_default_done = true;
        if svc.register().is_ok() {
            prefs.login_registered_for = build;
        }
        return true;
    }
    if svc.status() == LoginStatus::Enabled && prefs.login_registered_for != build {
        let _ = svc.unregister();
        if svc.register().is_ok() {
            prefs.login_registered_for = build;
        }
        return true;
    }
    false
}

/// Schalter im ⋯-Menü.
pub fn set_enabled(
    svc: &impl LoginService,
    prefs: &mut LoginPrefs,
    enabled: bool,
    build: Option<String>,
    installed: bool,
) -> Result<(), String> {
    if enabled && !installed {
        return Err("Bitte VolMix zuerst in den Ordner „Programme“ ziehen und von dort öffnen.".into());
    }
    prefs.login_default_done = true;
    if enabled {
        svc.register()?;
        prefs.login_registered_for = build;
    } else {
        if let Err(e) = svc.unregister()
            && svc.status() == LoginStatus::Enabled
        {
            return Err(e);
        }
        prefs.login_registered_for = None;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    struct Svc {
        status: Cell<LoginStatus>,
        fail_register: bool,
        fail_unregister: bool,
        calls: RefCell<Vec<&'static str>>,
    }

    impl Svc {
        fn new(status: LoginStatus) -> Self {
            Self { status: Cell::new(status), fail_register: false, fail_unregister: false, calls: RefCell::new(vec![]) }
        }
    }

    impl LoginService for Svc {
        fn status(&self) -> LoginStatus {
            self.status.get()
        }
        fn register(&self) -> Result<(), String> {
            self.calls.borrow_mut().push("register");
            if self.fail_register {
                return Err("geht nicht".into());
            }
            self.status.set(LoginStatus::Enabled);
            Ok(())
        }
        fn unregister(&self) -> Result<(), String> {
            self.calls.borrow_mut().push("unregister");
            if self.fail_unregister {
                return Err("geht nicht".into());
            }
            self.status.set(LoginStatus::NotRegistered);
            Ok(())
        }
    }

    fn id(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    #[test]
    fn paths() {
        assert!(is_installed_path("/Applications/VolMix.app/Contents/MacOS/volmix"));
        assert!(is_installed_path("/Users/x/Applications/VolMix.app/Contents/MacOS/volmix"));
        assert!(!is_installed_path("/Volumes/VolMix/VolMix.app/Contents/MacOS/volmix"));
        assert!(!is_installed_path("/private/var/folders/x/AppTranslocation/ABC/d/VolMix.app/Contents/MacOS/volmix"));
        assert!(!is_installed_path("/Users/x/.Trash/VolMix.app/Contents/MacOS/volmix"));
        assert_eq!(build_id("0.4.0", "/a/b", 7), "0.4.0 /a/b 7");
    }

    #[test]
    fn prefs_file() {
        let p = LoginPrefs { login_default_done: true, login_registered_for: id("x") };
        assert_eq!(LoginPrefs::parse(&p.to_json()), p);
        assert_eq!(LoginPrefs::parse(b"{}"), LoginPrefs::default());
        assert_eq!(LoginPrefs::parse(b"kaputt"), LoginPrefs::default());
    }

    #[test]
    fn first_start_turns_it_on_once() {
        let svc = Svc::new(LoginStatus::NotRegistered);
        let mut p = LoginPrefs::default();
        assert!(on_startup(&svc, &mut p, id("v1"), true));
        assert!(p.login_default_done);
        assert_eq!(p.login_registered_for, id("v1"));
        assert_eq!(state(&svc, true), LoginState { enabled: true, needs_approval: false, not_installed: false });
        // Zweiter Start, gleiche Version: nichts tun.
        assert!(!on_startup(&svc, &mut p, id("v1"), true));
        assert_eq!(*svc.calls.borrow(), ["register"]);
    }

    #[test]
    fn first_start_with_failing_register_is_remembered() {
        let mut svc = Svc::new(LoginStatus::NotRegistered);
        svc.fail_register = true;
        let mut p = LoginPrefs::default();
        assert!(on_startup(&svc, &mut p, id("v1"), true));
        assert!(p.login_default_done);
        assert_eq!(p.login_registered_for, None);
    }

    #[test]
    fn not_installed_does_nothing() {
        let svc = Svc::new(LoginStatus::NotRegistered);
        let mut p = LoginPrefs::default();
        assert!(!on_startup(&svc, &mut p, id("v1"), false));
        assert!(!p.login_default_done);
        assert!(svc.calls.borrow().is_empty());
        assert!(state(&svc, false).not_installed);
        assert!(set_enabled(&svc, &mut p, true, id("v1"), false).is_err());
    }

    #[test]
    fn update_refreshes_registration() {
        let svc = Svc::new(LoginStatus::Enabled);
        let mut p = LoginPrefs { login_default_done: true, login_registered_for: id("v1") };
        assert!(on_startup(&svc, &mut p, id("v2"), true));
        assert_eq!(p.login_registered_for, id("v2"));
        assert_eq!(*svc.calls.borrow(), ["unregister", "register"]);
    }

    #[test]
    fn update_with_failing_register_keeps_old_id() {
        let mut svc = Svc::new(LoginStatus::Enabled);
        svc.fail_register = true;
        let mut p = LoginPrefs { login_default_done: true, login_registered_for: id("v1") };
        assert!(on_startup(&svc, &mut p, id("v2"), true));
        assert_eq!(p.login_registered_for, id("v1"));
    }

    #[test]
    fn switched_off_in_settings_stays_off() {
        for st in [LoginStatus::NotRegistered, LoginStatus::NotFound, LoginStatus::RequiresApproval] {
            let svc = Svc::new(st);
            let mut p = LoginPrefs { login_default_done: true, login_registered_for: id("v1") };
            assert!(!on_startup(&svc, &mut p, id("v2"), true));
            assert!(svc.calls.borrow().is_empty());
        }
        let svc = Svc::new(LoginStatus::RequiresApproval);
        assert!(state(&svc, true).needs_approval);
    }

    #[test]
    fn switch_on_and_off() {
        let svc = Svc::new(LoginStatus::NotRegistered);
        let mut p = LoginPrefs::default();
        set_enabled(&svc, &mut p, true, id("v1"), true).unwrap();
        assert!(p.login_default_done);
        assert_eq!(p.login_registered_for, id("v1"));
        set_enabled(&svc, &mut p, false, id("v1"), true).unwrap();
        assert_eq!(p.login_registered_for, None);
        assert_eq!(svc.status(), LoginStatus::NotRegistered);
        // Ausschalten geht auch außerhalb von „Programme“.
        set_enabled(&svc, &mut p, false, id("v1"), false).unwrap();
    }

    #[test]
    fn switch_errors() {
        let mut svc = Svc::new(LoginStatus::NotRegistered);
        svc.fail_register = true;
        let mut p = LoginPrefs::default();
        assert_eq!(set_enabled(&svc, &mut p, true, id("v1"), true), Err("geht nicht".into()));

        // Abmelden schlägt fehl, ist aber schon aus: kein Fehler.
        let mut svc = Svc::new(LoginStatus::NotRegistered);
        svc.fail_unregister = true;
        assert!(set_enabled(&svc, &mut p, false, id("v1"), true).is_ok());

        // Abmelden schlägt fehl und ist noch an: Fehler.
        let mut svc = Svc::new(LoginStatus::Enabled);
        svc.fail_unregister = true;
        assert!(set_enabled(&svc, &mut p, false, id("v1"), true).is_err());
    }
}
