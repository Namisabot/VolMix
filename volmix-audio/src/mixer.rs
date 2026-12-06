//! Der Mixer aus volmix-core mit der echten macOS-Umgebung, dazu der Systembereich
//! (Ausgabegerät, Gesamtlautstärke).

use volmix_core::mixer::{AppInfo, HiddenApp};
use volmix_core::setting::{Output, Store};

use crate::backend::CaBackend;
use crate::system::{self, OutputState};
use crate::{ca, instance};

pub struct Mixer {
    inner: volmix_core::mixer::Mixer<CaBackend>,
}

impl Default for Mixer {
    fn default() -> Self {
        Self::new()
    }
}

impl Mixer {
    /// Lädt die gespeicherten Einstellungen aus ~/Library/Application Support/VolMix.
    pub fn new() -> Self {
        let dir = dirs::data_dir().map(|d| d.join("VolMix"));
        let own_pid = std::process::id() as i32;
        let inner = objc2::rc::autoreleasepool(|_| {
            volmix_core::mixer::Mixer::new(CaBackend, Store::open(dir), own_pid, instance::BUNDLE_ID)
        });
        Self { inner }
    }

    /// Prozessliste neu einlesen und Umleitungen an Einstellungen und Ausgabegerät
    /// anpassen. Etwa einmal pro Sekunde aufrufen.
    pub fn refresh(&mut self) {
        // Eigener Autorelease-Pool, weil wir in einem Hintergrund-Thread laufen.
        objc2::rc::autoreleasepool(|_| self.inner.refresh());
    }

    pub fn apps(&self) -> Vec<AppInfo> {
        self.inner.apps()
    }

    pub fn hidden_apps(&self) -> Vec<HiddenApp> {
        self.inner.hidden_apps()
    }

    pub fn set_hidden(&mut self, key: &str, hidden: bool) {
        self.inner.set_hidden(key, hidden);
    }

    /// Aktuelle Fehlermeldung(en) für die Oberfläche.
    pub fn error(&self) -> Option<String> {
        self.inner.error()
    }

    /// Spielt gerade eine leiser gestellte App Ton ab?
    pub fn busy(&self) -> bool {
        self.inner.busy()
    }

    pub fn set_volume(&mut self, key: &str, volume: f32) {
        objc2::rc::autoreleasepool(|_| self.inner.set_volume(key, volume));
    }

    pub fn set_muted(&mut self, key: &str, muted: bool) {
        objc2::rc::autoreleasepool(|_| self.inner.set_muted(key, muted));
    }

    /// Eigenes Ausgabegerät einer App wählen (`None`: Systemausgabe).
    pub fn set_app_output(&mut self, key: &str, uid: Option<&str>) {
        let output = uid.map(|uid| {
            let name = system::output_devices().into_iter().find(|d| d.uid == uid).map_or_else(|| uid.to_string(), |d| d.name);
            Output { uid: uid.to_string(), name }
        });
        objc2::rc::autoreleasepool(|_| self.inner.set_output(key, output));
    }

    /// Merkt sich VolMix die eigenen Ausgabegeräte über das Beenden der App hinaus?
    pub fn remember_outputs(&self) -> bool {
        self.inner.store().remember_outputs()
    }

    pub fn set_remember_outputs(&mut self, on: bool) {
        self.inner.set_remember_outputs(on);
    }

    /// Zustand des Systembereichs (Ausgabegerät, Gesamtlautstärke).
    pub fn output(&self) -> OutputState {
        system::state()
    }

    pub fn set_output_device(&mut self, id: u32) {
        match system::set_default_output(id) {
            Ok(()) => {
                self.inner.set_output_error(None);
                // Umleitungen sofort auf das neue Gerät umbauen.
                self.refresh();
            }
            Err(e) => {
                let detail = e.to_string();
                self.inner.set_output_error(Some(volmix_core::i18n::text("error.outputDevice", &[("detail", &detail)])));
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
        self.inner.shutdown();
    }
}
