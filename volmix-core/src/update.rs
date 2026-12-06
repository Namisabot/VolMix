//! Automatische Updates: Einstellungen (in `update.json`) und Entscheidungen, also welche
//! Version genommen wird, wann gesucht wird und wann VolMix neu starten darf.
//! Laden, Prüfen der Signatur und Installieren erledigt tauri-plugin-updater.

use semver::Version;
use serde::Serialize;
use serde_json::Value;

/// Offizielle Versionen: `latest.json` am neuesten Release.
pub const STABLE_URL: &str = "https://github.com/Namisabot/VolMix/releases/latest/download/latest.json";
/// Testversionen: `latest.json` am Pre-Release „snapshot“.
pub const SNAPSHOT_URL: &str = "https://github.com/Namisabot/VolMix/releases/download/snapshot/latest.json";
/// So oft wird automatisch gesucht (6 Stunden).
pub const CHECK_INTERVAL_SECS: u64 = 6 * 60 * 60;
/// Die erste Suche kommt erst eine Minute nach dem Start, damit der Start schnell bleibt.
pub const FIRST_CHECK_DELAY_SECS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct UpdatePrefs {
    /// Automatisch nach Updates suchen und sie laden (Standard: an)
    pub auto: bool,
    /// Gefundene Updates gleich installieren (an) oder nur laden und vorher fragen
    /// (aus, Standard). Gilt nur, wenn `auto` an ist.
    pub install_now: bool,
    /// Auch Testversionen bekommen (Standard: aus)
    pub snapshots: bool,
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        Self { auto: true, install_now: false, snapshots: false }
    }
}

impl UpdatePrefs {
    /// Liest `update.json`. Fehlende oder kaputte Werte ergeben den Standard, jeder für sich.
    pub fn parse(bytes: &[u8]) -> Self {
        let d = Self::default();
        let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(bytes) else { return d };
        let flag = |k: &str, def: bool| map.get(k).and_then(Value::as_bool).unwrap_or(def);
        Self {
            auto: flag("auto", d.auto),
            install_now: flag("install_now", d.install_now),
            snapshots: flag("snapshots", d.snapshots),
        }
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).unwrap_or_default()
    }

    /// Ein gefundenes Update ohne Nachfrage installieren?
    pub fn installs_silently(&self) -> bool {
        self.auto && self.install_now
    }
}

/// Woher ein Update kommt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Snapshot,
}

impl Channel {
    pub fn url(self) -> &'static str {
        match self {
            Channel::Stable => STABLE_URL,
            Channel::Snapshot => SNAPSHOT_URL,
        }
    }
}

fn parse_version(v: &str) -> Option<Version> {
    Version::parse(v.trim().trim_start_matches('v')).ok()
}

/// Welches gefundene Update nehmen? Das neueste, das neuer ist als die laufende Version.
/// Testversionen nur, wenn sie eingeschaltet sind. Ungültige Nummern zählen nicht.
/// Bei gleicher Nummer gewinnt die offizielle Version.
pub fn choose(current: &str, stable: Option<&str>, snapshot: Option<&str>, snapshots: bool) -> Option<Channel> {
    let current = parse_version(current)?;
    let newer = |v: Option<&str>| v.and_then(parse_version).filter(|v| *v > current);
    let stable = newer(stable);
    let snapshot = if snapshots { newer(snapshot) } else { None };
    match (stable, snapshot) {
        (Some(s), Some(t)) if t > s => Some(Channel::Snapshot),
        (Some(_), _) => Some(Channel::Stable),
        (None, Some(_)) => Some(Channel::Snapshot),
        (None, None) => None,
    }
}

/// Ist das eine Testversion (z. B. „0.6.1-snapshot.57“)?
pub fn is_snapshot(version: &str) -> bool {
    parse_version(version).is_some_and(|v| v.pre.as_str().starts_with("snapshot"))
}

/// Versionsnummer für die Anzeige: ohne Zusatz („0.6.1-snapshot.57“ → „0.6.1“).
pub fn display_version(version: &str) -> String {
    match parse_version(version) {
        Some(v) => format!("{}.{}.{}", v.major, v.minor, v.patch),
        None => version.trim().to_string(),
    }
}

/// Ist eine automatische Suche fällig? `last_check` und `now` in Sekunden.
/// Geht die Uhr zurück (z. B. nach Umstellen), wird sicherheitshalber gesucht.
pub fn check_due(prefs: &UpdatePrefs, last_check: Option<u64>, now: u64) -> bool {
    prefs.auto
        && match last_check {
            None => true,
            Some(t) => now < t || now - t >= CHECK_INTERVAL_SECS,
        }
}

/// Darf VolMix jetzt neu starten, um ein installiertes Update zu nutzen? Nicht, solange
/// das Fenster offen ist, und nicht, solange eine leiser gestellte App Ton abspielt
/// (sonst wäre sie während des Neustarts kurz in voller Lautstärke zu hören).
pub fn may_restart(window_visible: bool, busy: bool) -> bool {
    !window_visible && !busy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_defaults_and_files() {
        let d = UpdatePrefs::default();
        assert!(d.auto && !d.install_now && !d.snapshots && !d.installs_silently());
        assert_eq!(UpdatePrefs::parse(b"kaputt"), d);
        assert_eq!(UpdatePrefs::parse(b"[]"), d);
        let p = UpdatePrefs::parse(br#"{"auto": false, "install_now": true, "snapshots": "ja"}"#);
        assert_eq!(p, UpdatePrefs { auto: false, install_now: true, snapshots: false });
        assert!(!p.installs_silently(), "ohne Auto-Update wird nie von selbst installiert");
        let p = UpdatePrefs { auto: true, install_now: true, snapshots: true };
        assert!(p.installs_silently());
        assert_eq!(UpdatePrefs::parse(&p.to_json()), p);
    }

    #[test]
    fn picks_the_newest_allowed_version() {
        use Channel::*;
        assert_eq!(choose("0.5.0", Some("0.6.0"), None, false), Some(Stable));
        assert_eq!(choose("0.5.0", Some("v0.6.0"), Some("0.6.1-snapshot.3"), false), Some(Stable));
        assert_eq!(choose("0.5.0", Some("0.6.0"), Some("0.6.1-snapshot.3"), true), Some(Snapshot));
        assert_eq!(choose("0.5.0", Some("0.6.0"), Some("0.6.0-snapshot.9"), true), Some(Stable));
        assert_eq!(choose("0.5.0", Some("0.6.0"), Some("0.6.0"), true), Some(Stable));
        assert_eq!(choose("0.5.0", None, Some("0.6.0-snapshot.1"), true), Some(Snapshot));
        assert_eq!(choose("0.6.0", Some("0.6.0"), Some("0.5.9"), true), None);
        assert_eq!(choose("0.6.1-snapshot.3", Some("0.6.0"), Some("0.6.1-snapshot.10"), true), Some(Snapshot));
        assert_eq!(choose("0.6.1-snapshot.3", Some("0.6.1"), None, false), Some(Stable));
        assert_eq!(choose("0.6.1-snapshot.3", Some("0.6.0"), None, false), None);
        assert_eq!(choose("kaputt", Some("9.0.0"), None, true), None);
        assert_eq!(choose("0.5.0", Some("neu"), Some(""), true), None);
        assert_eq!(Stable.url(), STABLE_URL);
        assert_eq!(Snapshot.url(), SNAPSHOT_URL);
    }

    #[test]
    fn versions_for_display() {
        assert!(is_snapshot("0.6.1-snapshot.57"));
        assert!(!is_snapshot("0.6.1"));
        assert!(!is_snapshot("0.6.1-beta.1"));
        assert!(!is_snapshot("kaputt"));
        assert_eq!(display_version("0.6.1-snapshot.57"), "0.6.1");
        assert_eq!(display_version("v1.2.3"), "1.2.3");
        assert_eq!(display_version(" kaputt "), "kaputt");
    }

    #[test]
    fn when_to_check_and_restart() {
        let on = UpdatePrefs::default();
        let off = UpdatePrefs { auto: false, ..on };
        assert!(check_due(&on, None, 100));
        assert!(!check_due(&off, None, 100));
        assert!(!check_due(&on, Some(1000), 1000 + CHECK_INTERVAL_SECS - 1));
        assert!(check_due(&on, Some(1000), 1000 + CHECK_INTERVAL_SECS));
        assert!(check_due(&on, Some(1000), 10), "Uhr zurückgestellt");
        assert!(may_restart(false, false));
        assert!(!may_restart(true, false));
        assert!(!may_restart(false, true));
    }
}
