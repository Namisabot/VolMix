//! Der Mixer: hält pro App den Zustand und baut Taps nur bei Bedarf.

use std::collections::{HashMap, HashSet};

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

#[derive(Default)]
pub struct Mixer {
    store: Store,
    groups: Vec<AppGroup>,
    taps: HashMap<String, AppTap>,
    /// Apps, die in dieser Sitzung schon einmal Ton abgespielt haben.
    seen_playing: HashSet<String>,
    names: HashMap<String, String>,
    icons: HashMap<String, String>,
    pub last_error: Option<String>,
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
        self.groups = procs::group_by_app(&procs);

        let current_uid = ca::default_output_device().and_then(ca::device_uid).unwrap_or_default();
        let live: HashSet<String> = self.groups.iter().map(|g| g.key.clone()).collect();

        // Taps von beendeten Apps entfernen.
        self.taps.retain(|k, _| live.contains(k));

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
            self.reconcile(&g, &current_uid);
        }
    }

    /// Sorgt dafür, dass genau dann ein (passender) Tap existiert, wenn nötig.
    fn reconcile(&mut self, g: &AppGroup, current_uid: &str) {
        let setting = self.store.get(&g.key);
        if setting.is_neutral() {
            self.taps.remove(&g.key);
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
        match AppTap::new(&g.key, &g.objects, setting.gain()) {
            Ok(t) => {
                self.taps.insert(g.key.clone(), t);
                self.last_error = None;
            }
            Err(e) => self.last_error = Some(format!("{}: {e}", g.key)),
        }
    }

    pub fn apps(&self) -> Vec<AppInfo> {
        let mut v: Vec<AppInfo> = self
            .groups
            .iter()
            .filter(|g| g.key == SYSTEM_KEY || self.seen_playing.contains(&g.key) || self.taps.contains_key(&g.key))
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
            objc2::rc::autoreleasepool(|_| self.reconcile(&g, &uid));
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
            // Taps sofort auf das neue Gerät umbauen.
            Ok(()) => self.refresh(),
            Err(e) => self.last_error = Some(format!("Ausgabegerät: {e}")),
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
