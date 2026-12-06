//! Der Mixer: hält pro App den Zustand und baut Taps nur bei Bedarf.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::procs::{self, AppGroup, SYSTEM_KEY};
use crate::store::{Setting, Store};
use crate::system::{self, OutputState};
use crate::tap::AppTap;
use crate::{ca, icon};

#[derive(Debug, Clone, Serialize)]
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
}

/// Ein fehlgeschlagener Versuch, eine App zu regeln. Danach wird es erst nach einer
/// Pause erneut versucht (2 s, 4 s, 8 s … höchstens 30 s), damit ein Fehler den Mac
/// nicht im Sekundentakt belastet.
struct Failure {
    at: Instant,
    count: u32,
}

impl Failure {
    fn wait(&self) -> Duration {
        Duration::from_secs((1u64 << self.count.min(5)).min(30))
    }
}

/// Höchstens so viele neue Umleitungen pro Durchgang, damit jeder Durchgang kurz bleibt.
const MAX_NEW_TAPS_PER_REFRESH: usize = 3;
/// Schlüssel für Fehler beim Ausgabegerät.
const OUTPUT_KEY: &str = "\u{0}output";

#[derive(Default)]
pub struct Mixer {
    store: Store,
    groups: Vec<AppGroup>,
    taps: HashMap<String, AppTap>,
    /// Apps, die in dieser Sitzung schon einmal Ton abgespielt haben.
    seen_playing: HashSet<String>,
    /// Geöffnete normale Apps (mit Dock-Symbol). Sie stehen immer in der Liste.
    regular: HashSet<String>,
    names: HashMap<String, String>,
    icons: HashMap<String, String>,
    failures: HashMap<String, Failure>,
    /// Aktuelle Fehlermeldungen pro App.
    errors: HashMap<String, String>,
    /// Neu gebaute Umleitungen im aktuellen Durchgang.
    new_taps: usize,
}

impl Mixer {
    pub fn new() -> Self {
        let mut m = Self { store: Store::load(), ..Default::default() };
        m.refresh();
        m
    }

    /// Prozessliste neu einlesen und Taps an Einstellungen/Ausgabegerät anpassen.
    /// Etwa einmal pro Sekunde aufrufen.
    pub fn refresh(&mut self) {
        // Eigener Autorelease-Pool, weil wir in einem Hintergrund-Thread laufen.
        objc2::rc::autoreleasepool(|_| self.refresh_inner());
    }

    fn refresh_inner(&mut self) {
        self.store.flush();
        let procs = procs::list_processes();
        let mut groups = procs::group_by_app(&procs);

        // Alle geöffneten Apps zeigen, auch die, die noch keinen Ton hatten. Ihre
        // Einstellung greift, sobald sie Ton ausgeben.
        let regular = procs::regular_apps();
        let mut known: HashSet<String> = groups.iter().map(|g| g.key.clone()).collect();
        for (key, pid) in &regular {
            if known.insert(key.clone()) {
                groups.push(AppGroup { key: key.clone(), main_pid: *pid, objects: Vec::new(), running_output: false });
            }
        }
        self.regular = regular.into_iter().map(|(k, _)| k).collect();
        self.groups = groups;

        let current_uid = ca::default_output_device().and_then(ca::device_uid).unwrap_or_default();

        // Beendete Apps vergessen.
        self.taps.retain(|k, _| known.contains(k));
        self.failures.retain(|k, _| known.contains(k));
        self.errors.retain(|k, _| k == OUTPUT_KEY || known.contains(k));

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
                    icon::name_for_pid(g.main_pid).unwrap_or_else(|| fallback_name(&g.key))
                };
                self.names.insert(g.key.clone(), name);
            }
            if !self.icons.contains_key(&g.key) {
                let icon = if is_system { icon::system_icon_data_url() } else { icon::icon_data_url(g.main_pid) };
                self.icons.insert(g.key.clone(), icon.unwrap_or_default());
            }
            self.reconcile(&g, &current_uid, false);
        }
    }

    /// Sorgt dafür, dass genau dann ein (passender) Tap existiert, wenn nötig.
    fn reconcile(&mut self, g: &AppGroup, current_uid: &str, by_user: bool) {
        let setting = self.store.get(&g.key);
        // Nichts zu tun: App auf 100 % oder (noch) ohne Ton-Prozess.
        if setting.is_neutral() || g.objects.is_empty() {
            self.taps.remove(&g.key);
            self.failures.remove(&g.key);
            self.errors.remove(&g.key);
            return;
        }
        if let Some(t) = self.taps.get(&g.key) {
            if t.objects == g.objects && t.output_uid == current_uid {
                t.shared.set_gain(setting.gain());
                return;
            }
            // Prozesse oder Ausgabegerät haben sich geändert: neu bauen.
            self.taps.remove(&g.key);
        }
        // Nach einem Fehler erst nach einer Pause erneut versuchen.
        if let Some(f) = self.failures.get(&g.key) {
            let wait = if by_user { Duration::from_secs(1) } else { f.wait() };
            if f.at.elapsed() < wait {
                return;
            }
        }
        if !by_user && self.new_taps >= MAX_NEW_TAPS_PER_REFRESH {
            return; // im nächsten Durchgang
        }
        self.new_taps += 1;
        match AppTap::new(&g.key, &g.objects, setting.gain()) {
            Ok(t) => {
                self.taps.insert(g.key.clone(), t);
                self.failures.remove(&g.key);
                self.errors.remove(&g.key);
            }
            Err(e) => {
                let count = self.failures.get(&g.key).map_or(0, |f| f.count) + 1;
                self.failures.insert(g.key.clone(), Failure { at: Instant::now(), count });
                let name = self.names.get(&g.key).cloned().unwrap_or_else(|| fallback_name(&g.key));
                self.errors.insert(g.key.clone(), format!("„{name}“ lässt sich gerade nicht regeln ({e})."));
            }
        }
    }

    pub fn apps(&self) -> Vec<AppInfo> {
        let mut v: Vec<AppInfo> = self
            .groups
            .iter()
            .filter(|g| {
                g.key == SYSTEM_KEY
                    || self.regular.contains(&g.key)
                    || self.seen_playing.contains(&g.key)
                    || self.taps.contains_key(&g.key)
            })
            .map(|g| {
                let s = self.store.get(&g.key);
                AppInfo {
                    key: g.key.clone(),
                    name: self.names.get(&g.key).cloned().unwrap_or_else(|| fallback_name(&g.key)),
                    icon: self.icons.get(&g.key).cloned().unwrap_or_default(),
                    volume: s.volume,
                    muted: s.muted,
                    playing: g.running_output,
                }
            })
            .collect();
        // "System" zuerst, dann Apps, die gerade Ton abspielen, dann alphabetisch.
        v.sort_by(|a, b| {
            (b.key == SYSTEM_KEY)
                .cmp(&(a.key == SYSTEM_KEY))
                .then_with(|| b.playing.cmp(&a.playing))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        v
    }

    /// Aktuelle Fehlermeldung(en) für die Oberfläche.
    pub fn error(&self) -> Option<String> {
        let mut v: Vec<&String> = self.errors.values().collect();
        v.sort();
        (!v.is_empty()).then(|| v.into_iter().cloned().collect::<Vec<_>>().join("\n"))
    }

    pub fn set_volume(&mut self, key: &str, volume: f32) {
        let mut s = self.store.get(key);
        s.volume = volume.clamp(0.0, 1.0);
        self.apply(key, s);
    }

    pub fn set_muted(&mut self, key: &str, muted: bool) {
        let mut s = self.store.get(key);
        s.muted = muted;
        self.apply(key, s);
    }

    fn apply(&mut self, key: &str, s: Setting) {
        self.store.set(key, s);
        let uid = ca::default_output_device().and_then(ca::device_uid).unwrap_or_default();
        if let Some(g) = self.groups.iter().find(|g| g.key == key).cloned() {
            objc2::rc::autoreleasepool(|_| self.reconcile(&g, &uid, true));
        }
    }
}

impl Mixer {
    /// Zustand des Systembereichs (Ausgabegerät, Gesamtlautstärke).
    pub fn output(&self) -> OutputState {
        system::state()
    }

    pub fn set_output_device(&mut self, id: u32) {
        match system::set_default_output(id) {
            Ok(()) => {
                self.errors.remove(OUTPUT_KEY);
                // Taps sofort auf das neue Gerät umbauen.
                self.refresh();
            }
            Err(e) => {
                self.errors.insert(OUTPUT_KEY.to_string(), format!("Ausgabegerät: {e}"));
            }
        }
    }

    pub fn set_output_volume(&self, volume: f32) {
        if let Ok(dev) = ca::default_output_device() {
            system::set_volume(dev, volume);
        }
    }

    pub fn set_output_muted(&self, muted: bool) {
        if let Ok(dev) = ca::default_output_device() {
            system::set_muted(dev, muted);
        }
    }

    /// Vor dem Beenden: speichern und alle Umleitungen sauber entfernen.
    pub fn shutdown(&mut self) {
        self.store.flush();
        self.taps.clear();
    }
}

fn fallback_name(key: &str) -> String {
    key.rsplit('.').next().unwrap_or(key).to_string()
}
