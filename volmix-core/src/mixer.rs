//! Der Mixer: hält pro App den Zustand und baut Umleitungen (Taps) nur bei Bedarf.
//!
//! Er kennt macOS nicht direkt, sondern spricht über [`Backend`] mit dem System. So
//! lässt er sich mit einer simulierten Umgebung testen (siehe `fake`).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::grouping::{self, AppGroup, Own, ProcEnv, ProcInfo, SYSTEM_KEY};
use crate::setting::{Output, Setting, Store};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppInfo {
    pub key: String,
    pub name: String,
    /// PNG als data:-URL (oder leer)
    pub icon: String,
    /// 0.0 ... 1.0
    pub volume: f32,
    pub muted: bool,
    /// Spielt die App gerade Ton ab?
    pub playing: bool,
    /// Eigenes Ausgabegerät (`None`: Systemausgabe)
    pub output: Option<AppOutput>,
}

/// Das eigene Ausgabegerät einer App für die Oberfläche.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppOutput {
    pub uid: String,
    pub name: String,
    /// Ist das Gerät gerade da? Sonst spielt die App auf der Systemausgabe.
    pub connected: bool,
}

/// Eine ausgeblendete App für das ⋯-Menü.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HiddenApp {
    pub key: String,
    pub name: String,
    /// PNG als data:-URL, falls die App gerade läuft (sonst leer)
    pub icon: String,
}

/// Eine aktive Umleitung für eine App. Beim Verwerfen (`Drop`) wird sie abgebaut.
pub trait TapHandle {
    /// Die Prozess-Objekte, auf die sie zeigt (um Änderungen zu erkennen).
    fn objects(&self) -> &[u32];
    /// Das Ausgabegerät, für das sie gebaut wurde.
    fn output_uid(&self) -> &str;
    fn set_gain(&self, gain: f32);
}

/// Alles, was der Mixer vom System braucht.
pub trait Backend: ProcEnv {
    type Tap: TapHandle;
    /// Alle Prozesse, die Core Audio als Ton-Quelle kennt.
    fn processes(&mut self) -> Vec<ProcInfo>;
    /// Geöffnete normale Apps (mit Dock-Symbol) als (Bundle-ID, PID).
    fn regular_apps(&mut self) -> Vec<(Option<String>, i32)>;
    /// UID des aktuellen Ausgabegeräts (leer, wenn keins da ist).
    fn default_output_uid(&mut self) -> String;
    /// UIDs aller Ausgabegeräte, die gerade da sind.
    fn output_uids(&mut self) -> Vec<String>;
    fn app_name(&mut self, pid: i32) -> Option<String>;
    fn app_icon(&mut self, pid: i32) -> Option<String>;
    fn system_icon(&mut self) -> Option<String>;
    /// Baut eine Umleitung für die Prozess-Objekte einer App, die auf dem Gerät
    /// `output_uid` ausgibt.
    fn create_tap(&mut self, key: &str, objects: &[u32], gain: f32, output_uid: &str) -> Result<Self::Tap, String>;
    fn now(&self) -> Instant;
}

/// Höchstens so viele neue Umleitungen pro Durchgang, damit jeder Durchgang kurz bleibt.
pub const MAX_NEW_TAPS_PER_REFRESH: usize = 3;
/// Nach einem Fehler: frühester neuer Versuch, wenn der Nutzer etwas ändert.
pub const USER_RETRY: Duration = Duration::from_secs(1);
/// Längste Pause zwischen automatischen Versuchen.
pub const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Schlüssel für Fehler beim Ausgabegerät.
const OUTPUT_ERROR_KEY: &str = "\u{0}output";

/// Welche Ausgabegeräte gerade da sind (einmal pro Durchgang gelesen).
struct Outputs {
    /// Die Systemausgabe
    default: String,
    available: HashSet<String>,
}

/// Ein fehlgeschlagener Versuch. Danach wird erst nach einer Pause erneut versucht
/// (2 s, 4 s, 8 s … höchstens 30 s), damit ein Fehler den Mac nicht belastet.
struct Failure {
    at: Instant,
    count: u32,
}

impl Failure {
    fn wait(&self) -> Duration {
        Duration::from_secs(1u64 << self.count.min(5)).min(MAX_BACKOFF)
    }
}

pub struct Mixer<B: Backend> {
    backend: B,
    store: Store,
    own_pid: i32,
    own_bundle: String,
    groups: Vec<AppGroup>,
    taps: HashMap<String, B::Tap>,
    /// Apps, die schon einmal Ton abgespielt haben (solange sie laufen).
    seen_playing: HashSet<String>,
    /// Geöffnete normale Apps. Sie stehen immer in der Liste.
    regular: HashSet<String>,
    names: HashMap<String, String>,
    icons: HashMap<String, String>,
    failures: HashMap<String, Failure>,
    /// Aktuelle Fehlermeldungen pro App.
    errors: HashMap<String, String>,
    /// Neu gebaute Umleitungen im aktuellen Durchgang.
    new_taps: usize,
    /// Ausgabegeräte, die beim letzten Durchgang da waren.
    connected: HashSet<String>,
}

impl<B: Backend> Mixer<B> {
    pub fn new(backend: B, store: Store, own_pid: i32, own_bundle: &str) -> Self {
        let mut m = Self {
            backend,
            store,
            own_pid,
            own_bundle: own_bundle.to_string(),
            groups: Vec::new(),
            taps: HashMap::new(),
            seen_playing: HashSet::new(),
            regular: HashSet::new(),
            names: HashMap::new(),
            icons: HashMap::new(),
            failures: HashMap::new(),
            errors: HashMap::new(),
            new_taps: 0,
            connected: HashSet::new(),
        };
        m.refresh();
        m
    }

    /// Prozesse und Apps neu einlesen und Umleitungen an Einstellungen und
    /// Ausgabegerät anpassen. Etwa einmal pro Sekunde aufrufen.
    pub fn refresh(&mut self) {
        self.store.flush();
        let own = Own { pid: self.own_pid, bundle_id: &self.own_bundle };
        let procs = self.backend.processes();
        let groups = grouping::group_by_app(&procs, &self.backend, own);
        // Alle geöffneten Apps zeigen, auch die, die noch keinen Ton hatten. Ihre
        // Einstellung greift, sobald sie Ton ausgeben.
        let regular = grouping::regular_keys(&self.backend.regular_apps(), own);
        self.groups = grouping::with_regular_apps(groups, &regular);
        self.regular = regular.into_iter().map(|(k, _)| k).collect();

        // Beendete Apps vergessen (hält den Speicher klein).
        let live: HashSet<String> = self.groups.iter().map(|g| g.key.clone()).collect();
        self.taps.retain(|k, _| live.contains(k));
        self.failures.retain(|k, _| live.contains(k));
        self.errors.retain(|k, _| k == OUTPUT_ERROR_KEY || live.contains(k));
        self.names.retain(|k, _| live.contains(k));
        self.icons.retain(|k, _| live.contains(k));
        self.seen_playing.retain(|k| live.contains(k));
        // Ohne „merken“ gilt ein eigenes Gerät nur, solange die App läuft.
        self.store.forget_outputs_except(&live);

        let outs = self.outputs();
        self.connected = outs.available.clone();
        self.new_taps = 0;
        for g in self.groups.clone() {
            if g.running_output {
                self.seen_playing.insert(g.key.clone());
            }
            let is_system = g.key == SYSTEM_KEY;
            if !self.names.contains_key(&g.key) {
                let name = if is_system {
                    "System".to_string()
                } else {
                    self.backend.app_name(g.main_pid).unwrap_or_else(|| fallback_name(&g.key))
                };
                self.names.insert(g.key.clone(), name);
            }
            if !self.icons.contains_key(&g.key) {
                let icon = if is_system { self.backend.system_icon() } else { self.backend.app_icon(g.main_pid) };
                self.icons.insert(g.key.clone(), icon.unwrap_or_default());
            }
            self.reconcile(&g, &outs, false);
        }
    }

    fn outputs(&mut self) -> Outputs {
        Outputs { default: self.backend.default_output_uid(), available: self.backend.output_uids().into_iter().collect() }
    }

    /// Wohin der Ton der App gehen soll: auf ihr eigenes Gerät, wenn es da ist, sonst
    /// auf die Systemausgabe.
    fn target<'a>(&'a self, key: &str, outs: &'a Outputs) -> &'a str {
        match self.store.output(key) {
            Some(o) if outs.available.contains(&o.uid) => &o.uid,
            _ => &outs.default,
        }
    }

    /// Sorgt dafür, dass genau dann eine passende Umleitung existiert, wenn nötig.
    fn reconcile(&mut self, g: &AppGroup, outs: &Outputs, by_user: bool) {
        let setting = self.store.get(&g.key);
        let uid = self.target(&g.key, outs).to_string();
        // Nichts zu tun: App auf 100 % und auf der Systemausgabe, oder (noch) ohne Ton-Prozess.
        if (setting.is_neutral() && uid == outs.default) || g.objects.is_empty() {
            self.taps.remove(&g.key);
            self.failures.remove(&g.key);
            self.errors.remove(&g.key);
            return;
        }
        if let Some(t) = self.taps.get(&g.key) {
            if t.objects() == g.objects.as_slice() && t.output_uid() == uid {
                t.set_gain(setting.gain());
                return;
            }
            // Prozesse oder Ausgabegerät haben sich geändert: neu bauen.
            self.taps.remove(&g.key);
        }
        // Nach einem Fehler erst nach einer Pause erneut versuchen.
        if let Some(f) = self.failures.get(&g.key) {
            let wait = if by_user { USER_RETRY } else { f.wait() };
            if self.backend.now().saturating_duration_since(f.at) < wait {
                return;
            }
        }
        if !by_user && self.new_taps >= MAX_NEW_TAPS_PER_REFRESH {
            return; // im nächsten Durchgang
        }
        self.new_taps += 1;
        match self.backend.create_tap(&g.key, &g.objects, setting.gain(), &uid) {
            Ok(t) => {
                self.taps.insert(g.key.clone(), t);
                self.failures.remove(&g.key);
                self.errors.remove(&g.key);
            }
            Err(e) => {
                let count = self.failures.get(&g.key).map_or(0, |f| f.count) + 1;
                self.failures.insert(g.key.clone(), Failure { at: self.backend.now(), count });
                let name = self.names.get(&g.key).cloned().unwrap_or_else(|| fallback_name(&g.key));
                let detail = e.to_string();
                let text = crate::i18n::text("error.cantControl", &[("name", &name), ("detail", &detail)]);
                self.errors.insert(g.key.clone(), text);
            }
        }
    }

    /// Die Liste für die Oberfläche: „System“ zuerst, dann Apps, die gerade Ton
    /// abspielen, dann alphabetisch. Ausgeblendete Apps fehlen.
    pub fn apps(&self) -> Vec<AppInfo> {
        let mut v: Vec<AppInfo> = self
            .groups
            .iter()
            .filter(|g| !self.store.is_hidden(&g.key))
            .filter(|g| {
                g.key == SYSTEM_KEY
                    || self.regular.contains(&g.key)
                    || self.seen_playing.contains(&g.key)
                    || self.taps.contains_key(&g.key)
            })
            .map(|g| {
                let s = self.store.get(&g.key);
                let output = self.store.output(&g.key).map(|o| AppOutput {
                    uid: o.uid.clone(),
                    name: o.name.clone(),
                    connected: self.connected.contains(&o.uid),
                });
                AppInfo {
                    key: g.key.clone(),
                    name: self.names.get(&g.key).cloned().unwrap_or_else(|| fallback_name(&g.key)),
                    icon: self.icons.get(&g.key).cloned().unwrap_or_default(),
                    volume: s.volume,
                    muted: s.muted,
                    playing: g.running_output,
                    output,
                }
            })
            .collect();
        v.sort_by(|a, b| {
            (b.key == SYSTEM_KEY)
                .cmp(&(a.key == SYSTEM_KEY))
                .then_with(|| b.playing.cmp(&a.playing))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.key.cmp(&b.key))
        });
        v
    }

    /// Ausgeblendete Apps für das ⋯-Menü (auch solche, die gerade nicht laufen).
    pub fn hidden_apps(&self) -> Vec<HiddenApp> {
        self.store
            .hidden()
            .into_iter()
            .map(|(key, name)| {
                let icon = self.icons.get(&key).cloned().unwrap_or_default();
                let name = self.names.get(&key).cloned().unwrap_or(name);
                HiddenApp { key, name, icon }
            })
            .collect()
    }

    /// App aus- oder wieder einblenden. Ihre Lautstärke-Einstellung gilt weiter.
    pub fn set_hidden(&mut self, key: &str, hidden: bool) {
        let name = self.names.get(key).cloned().unwrap_or_else(|| fallback_name(key));
        self.store.set_hidden(key, &name, hidden);
    }

    /// Aktuelle Fehlermeldung(en) für die Oberfläche.
    pub fn error(&self) -> Option<String> {
        let mut v: Vec<&String> = self.errors.values().collect();
        v.sort();
        (!v.is_empty()).then(|| v.into_iter().cloned().collect::<Vec<_>>().join("\n"))
    }

    /// Fehler beim Ausgabegerät melden (`None` löscht ihn).
    pub fn set_output_error(&mut self, msg: Option<String>) {
        match msg {
            Some(m) => self.errors.insert(OUTPUT_ERROR_KEY.to_string(), m),
            None => self.errors.remove(OUTPUT_ERROR_KEY),
        };
    }

    pub fn set_volume(&mut self, key: &str, volume: f32) {
        let mut s = self.store.get(key);
        s.volume = volume;
        self.apply(key, s);
    }

    pub fn set_muted(&mut self, key: &str, muted: bool) {
        let mut s = self.store.get(key);
        s.muted = muted;
        self.apply(key, s);
    }

    /// Eigenes Ausgabegerät der App wählen (`None`: zurück auf die Systemausgabe).
    pub fn set_output(&mut self, key: &str, output: Option<Output>) {
        // Ohne „merken“ gilt die Wahl nur für laufende Apps.
        if output.is_some() && !self.store.remember_outputs() && !self.groups.iter().any(|g| g.key == key) {
            return;
        }
        self.store.set_output(key, output);
        self.reconcile_now(key);
    }

    /// Eigene Ausgabegeräte über das Beenden der App hinaus merken (Standard) oder nicht.
    pub fn set_remember_outputs(&mut self, on: bool) {
        self.store.set_remember_outputs(on);
    }

    fn apply(&mut self, key: &str, s: Setting) {
        self.store.set(key, s);
        self.reconcile_now(key);
    }

    /// Nach einer Änderung durch den Nutzer: diese App sofort anpassen.
    fn reconcile_now(&mut self, key: &str) {
        let outs = self.outputs();
        self.connected = outs.available.clone();
        if let Some(g) = self.groups.iter().find(|g| g.key == key).cloned() {
            self.reconcile(&g, &outs, true);
        }
    }

    /// Vor dem Beenden: speichern und alle Umleitungen sauber entfernen.
    pub fn shutdown(&mut self) {
        self.store.flush();
        self.taps.clear();
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn groups(&self) -> &[AppGroup] {
        &self.groups
    }

    pub fn tap(&self, key: &str) -> Option<&B::Tap> {
        self.taps.get(key)
    }

    /// Spielt gerade eine App Ton ab, die VolMix leiser oder stumm stellt (auch eine
    /// ausgeblendete)? Dann wäre ein Neustart von VolMix kurz laut zu hören.
    pub fn busy(&self) -> bool {
        self.groups.iter().any(|g| g.running_output && self.taps.contains_key(&g.key))
    }

    pub fn tap_count(&self) -> usize {
        self.taps.len()
    }

    /// Größe der inneren Merklisten (für Tests: darf nicht endlos wachsen).
    pub fn memory_footprint(&self) -> usize {
        self.names.len().max(self.icons.len()).max(self.seen_playing.len()).max(self.failures.len())
    }

    /// Wird für diese App gerade wegen eines Fehlers pausiert?
    pub fn is_failing(&self, key: &str) -> bool {
        self.failures.contains_key(key)
    }
}

fn fallback_name(key: &str) -> String {
    key.rsplit('.').next().unwrap_or(key).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeBackend, OWN_BUNDLE, OWN_PID};

    fn mixer(b: FakeBackend) -> Mixer<FakeBackend> {
        Mixer::new(b, Store::open(None), OWN_PID, OWN_BUNDLE)
    }

    #[test]
    fn fallback_names() {
        assert_eq!(fallback_name("com.spotify.client"), "client");
        assert_eq!(fallback_name("pid:42"), "pid:42");
    }

    #[test]
    fn regular_apps_are_listed_and_taps_follow_settings() {
        let mut b = FakeBackend::new();
        b.add_app(10, Some("com.spotify.client"), true, "Spotify");
        b.add_app(20, Some("com.hnc.Discord"), true, "Discord");
        b.add_proc(10, 10, "com.spotify.client", true);
        let mut m = mixer(b);

        let apps = m.apps();
        let keys: Vec<&str> = apps.iter().map(|a| a.key.as_str()).collect();
        assert_eq!(keys, ["com.spotify.client", "com.hnc.Discord"]);
        assert!(apps[0].playing && !apps[1].playing);
        assert_eq!(apps[0].name, "Spotify");
        assert_eq!(apps[0].icon, "icon:10");
        assert_eq!(m.tap_count(), 0);

        // Discord hat noch keinen Ton-Prozess: Einstellung wird gemerkt, kein Tap.
        m.set_volume("com.hnc.Discord", 0.5);
        assert_eq!(m.tap_count(), 0);
        assert_eq!(m.apps()[1].volume, 0.5);
        // Sobald Discord Ton macht, greift sie.
        m.backend_mut().add_proc(21, 20, "com.hnc.Discord.helper", true);
        m.refresh();
        let t = m.tap("com.hnc.Discord").expect("Tap für Discord");
        assert_eq!(t.gain(), 0.25);

        // Lautstärke ändern: gleicher Tap, neue Verstärkung.
        m.set_volume("com.hnc.Discord", 0.2);
        assert!((m.tap("com.hnc.Discord").unwrap().gain() - 0.04).abs() < 1e-6);
        assert_eq!(m.backend().attempts_for("com.hnc.Discord"), 1);

        // Stumm, dann zurück auf 100 %: Tap verschwindet.
        m.set_muted("com.hnc.Discord", true);
        assert_eq!(m.tap("com.hnc.Discord").unwrap().gain(), 0.0);
        m.set_muted("com.hnc.Discord", false);
        m.set_volume("com.hnc.Discord", 1.0);
        assert_eq!(m.tap_count(), 0);
        assert_eq!(m.backend().live_taps(), 0);
    }

    #[test]
    fn own_output_per_app() {
        let mut b = FakeBackend::new();
        b.devices = vec!["Lautsprecher".into(), "Kopfhörer".into()];
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        let mut m = mixer(b);
        let phones = Output { uid: "Kopfhörer".into(), name: "Meine Kopfhörer".into() };

        // Auf 100 %, aber eigenes Gerät: Umleitung nötig, ohne leiser zu machen.
        m.set_output("a.app", Some(phones.clone()));
        assert_eq!(m.tap("a.app").unwrap().output_uid(), "Kopfhörer");
        assert_eq!(m.tap("a.app").unwrap().gain(), 1.0);
        assert!(m.busy(), "ein Neustart wäre zu hören");
        let o = m.apps()[0].output.clone().unwrap();
        assert_eq!((o.uid.as_str(), o.name.as_str(), o.connected), ("Kopfhörer", "Meine Kopfhörer", true));

        // Abgesteckt: zurück auf die Systemausgabe, bei 100 % ganz ohne Umleitung.
        m.backend_mut().devices.retain(|d| d != "Kopfhörer");
        m.refresh();
        assert!(m.tap("a.app").is_none());
        assert!(!m.apps()[0].output.as_ref().unwrap().connected);
        // Leiser: Umleitung auf die Systemausgabe.
        m.set_volume("a.app", 0.5);
        assert_eq!(m.tap("a.app").unwrap().output_uid(), "Lautsprecher");
        // Wieder angesteckt: Die Umleitung wechselt aufs eigene Gerät.
        m.backend_mut().devices.push("Kopfhörer".into());
        m.refresh();
        assert_eq!(m.tap("a.app").unwrap().output_uid(), "Kopfhörer");
        assert!((m.tap("a.app").unwrap().gain() - 0.25).abs() < 1e-6);

        // Ist der Kopfhörer selbst die Systemausgabe, braucht 100 % keine Umleitung.
        m.set_volume("a.app", 1.0);
        assert!(m.tap("a.app").is_some());
        m.backend_mut().output_uid = "Kopfhörer".into();
        m.refresh();
        assert!(m.tap("a.app").is_none());
        m.backend_mut().output_uid = "Lautsprecher".into();
        m.refresh();
        assert_eq!(m.tap("a.app").unwrap().output_uid(), "Kopfhörer");

        // Ohne „merken“: Wird die App beendet, ist die Wahl weg.
        m.set_remember_outputs(false);
        m.refresh();
        assert!(m.store().output("a.app").is_some(), "läuft noch");
        m.backend_mut().remove_app(10);
        m.refresh();
        assert!(m.store().output("a.app").is_none());
        m.set_output("a.app", Some(phones.clone()));
        assert!(m.store().output("a.app").is_none(), "läuft nicht: nichts zu merken");
        m.backend_mut().add_app(10, Some("a.app"), true, "A");
        m.backend_mut().add_proc(10, 10, "a.app", true);
        m.refresh();
        assert!(m.tap("a.app").is_none() && m.apps()[0].output.is_none());
        m.set_remember_outputs(true);
        m.set_output("a.app", Some(phones.clone()));

        // Zurück auf die Systemausgabe.
        m.set_output("a.app", None);
        assert!(m.tap("a.app").is_none());
        assert!(m.apps()[0].output.is_none());
        assert_eq!(m.backend().live_taps(), 0);
    }

    #[test]
    fn busy_only_while_a_turned_down_app_plays() {
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        let mut m = mixer(b);
        assert!(!m.busy(), "100 %: keine Umleitung");
        m.set_volume("a.app", 0.5);
        assert!(m.busy());
        m.set_hidden("a.app", true);
        assert!(m.busy(), "ausgeblendet, aber weiter leiser");
        m.backend_mut().set_playing(10, false);
        m.refresh();
        assert!(!m.busy());
    }

    #[test]
    fn system_entry_comes_first_and_own_app_is_hidden() {
        let mut b = FakeBackend::new();
        b.add_proc(30, 30, "com.apple.systemsoundserverd", false);
        b.add_app(40, Some("com.apple.Safari"), true, "Safari");
        b.add_proc(41, 40, "com.apple.WebKit.GPU", true);
        b.add_proc(OWN_PID, OWN_PID, OWN_BUNDLE, true);
        b.add_app(2, Some(OWN_BUNDLE), false, "VolMix (alt)");
        b.add_proc(2, 2, OWN_BUNDLE, true);
        let m = mixer(b);
        let apps = m.apps();
        let keys: Vec<&str> = apps.iter().map(|a| a.key.as_str()).collect();
        assert_eq!(keys, [SYSTEM_KEY, "com.apple.Safari"]);
        assert_eq!(apps[0].name, "System");
        assert_eq!(apps[0].icon, "system-icon");
    }

    #[test]
    fn rebuilds_tap_when_processes_or_output_change() {
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        let mut m = mixer(b);
        m.set_volume("a.app", 0.5);
        assert_eq!(m.tap("a.app").unwrap().objects().len(), 1);

        m.backend_mut().add_proc(11, 10, "a.app.helper", false);
        m.refresh();
        assert_eq!(m.tap("a.app").unwrap().objects().len(), 2);

        m.backend_mut().output_uid = "Kopfhörer".into();
        m.refresh();
        assert_eq!(m.tap("a.app").unwrap().output_uid(), "Kopfhörer");
        assert_eq!(m.backend().attempts_for("a.app"), 3);
        assert_eq!(m.backend().live_taps(), 1);

        // App beendet: Tap und Merklisten weg.
        m.backend_mut().remove_app(10);
        m.refresh();
        assert_eq!(m.tap_count(), 0);
        assert_eq!(m.backend().live_taps(), 0);
        assert_eq!(m.memory_footprint(), 0);
    }

    #[test]
    fn failing_taps_back_off() {
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        b.fail_all = true;
        let mut m = mixer(b);
        m.set_volume("a.app", 0.5); // Versuch 1 (Nutzer)
        assert_eq!(m.backend().attempts_for("a.app"), 1);
        assert!(m.is_failing("a.app"));
        let err = m.error().unwrap();
        // Sprache wie eingestellt: der Name der App und der Grund stehen auf jeden Fall drin
        assert!(err.contains("A") && err.contains("Absicht") && err.len() > 20, "{err}");

        // 120 Sekunden lang jede Sekunde ein Durchgang: ohne Pausen wären das 120 Versuche.
        for _ in 0..120 {
            m.backend_mut().advance(Duration::from_secs(1));
            m.refresh();
        }
        let attempts = m.backend().attempts_for("a.app");
        assert!((5..=8).contains(&attempts), "Versuche: {attempts}");

        // Der Nutzer darf nach 1 s sofort neu versuchen lassen.
        m.backend_mut().advance(Duration::from_secs(1));
        let before = m.backend().attempts_for("a.app");
        m.set_volume("a.app", 0.4);
        assert_eq!(m.backend().attempts_for("a.app"), before + 1);
        m.set_volume("a.app", 0.3); // sofort nochmal: zu früh
        assert_eq!(m.backend().attempts_for("a.app"), before + 1);

        // Klappt es wieder, verschwinden Fehler und Pause.
        m.backend_mut().fail_all = false;
        m.backend_mut().advance(MAX_BACKOFF);
        m.refresh();
        assert!(m.tap("a.app").is_some());
        assert!(!m.is_failing("a.app"));
        assert_eq!(m.error(), None);
    }

    #[test]
    fn at_most_three_new_taps_per_refresh() {
        let mut b = FakeBackend::new();
        let mut store = Store::open(None);
        for i in 0..7 {
            let key = format!("app.{i}");
            b.add_app(100 + i, Some(&key), true, &key);
            b.add_proc(100 + i, 100 + i, &key, true);
            store.set(&key, Setting { volume: 0.5, muted: false });
        }
        let mut m = Mixer::new(b, store, OWN_PID, OWN_BUNDLE);
        assert_eq!(m.tap_count(), 3);
        m.refresh();
        assert_eq!(m.tap_count(), 6);
        m.refresh();
        assert_eq!(m.tap_count(), 7);
    }

    #[test]
    fn errors_for_output_and_shutdown() {
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        let mut m = mixer(b);
        m.set_output_error(Some("Ausgabegerät: weg".into()));
        m.refresh();
        assert_eq!(m.error().as_deref(), Some("Ausgabegerät: weg"));
        m.set_output_error(None);
        assert_eq!(m.error(), None);

        m.set_muted("a.app", true);
        assert_eq!(m.backend().live_taps(), 1);
        assert_eq!(m.store().len(), 1);
        assert_eq!(m.groups().len(), 1);
        m.shutdown();
        assert_eq!(m.backend().live_taps(), 0);
        // Einstellung bleibt gespeichert.
        assert!(m.store().get("a.app").muted);
    }

    #[test]
    fn hiding_apps() {
        let mut b = FakeBackend::new();
        b.add_app(10, Some("com.apple.Terminal"), true, "Terminal");
        b.add_app(20, Some("com.spotify.client"), true, "Spotify");
        b.add_proc(20, 20, "com.spotify.client", true);
        let mut m = mixer(b);
        m.set_volume("com.spotify.client", 0.5);
        m.set_hidden("com.apple.Terminal", true);
        m.set_hidden("com.spotify.client", true);
        assert!(m.apps().is_empty());
        let hidden = m.hidden_apps();
        assert_eq!(hidden.len(), 2);
        assert_eq!(hidden[0].name, "Spotify");
        assert_eq!(hidden[0].icon, "icon:20");
        // Ausgeblendet heißt nicht stumm: Spotify bleibt auf 50 %.
        assert!(m.tap("com.spotify.client").is_some());

        // Terminal beendet: bleibt im Menü, mit gemerktem Namen, ohne Symbol.
        m.backend_mut().remove_app(10);
        m.refresh();
        let hidden = m.hidden_apps();
        assert_eq!(hidden[1].name, "Terminal");
        assert_eq!(hidden[1].icon, "");

        m.set_hidden("com.spotify.client", false);
        assert_eq!(m.apps().len(), 1);
        m.set_hidden("unbekannt.app", true);
        assert_eq!(m.hidden_apps().iter().find(|h| h.key == "unbekannt.app").unwrap().name, "app");
    }

    #[test]
    fn unknown_names_and_seen_apps() {
        let mut b = FakeBackend::new();
        // Menüleisten-App eines Herstellers ohne Namen, spielt kurz Ton.
        b.add_app(50, Some("com.example.Menubar"), false, "");
        b.add_proc(50, 50, "com.example.Menubar", true);
        b.add_proc(60, 60, "", false); // Prozess ohne App -> System
        let mut m = mixer(b);
        let apps = m.apps();
        assert!(apps.iter().any(|a| a.key == "com.example.Menubar" && a.name == "Menubar"));
        // Ton aus: bleibt sichtbar, weil sie schon gespielt hat.
        m.backend_mut().set_playing(50, false);
        m.refresh();
        assert!(m.apps().iter().any(|a| a.key == "com.example.Menubar" && !a.playing));
        // Lautstärke für eine unbekannte App: nur gespeichert.
        m.set_volume("gibt.es.nicht", 0.3);
        assert_eq!(m.store().get("gibt.es.nicht").volume, 0.3);
    }
}
