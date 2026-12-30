//! Der Mixer aus volmix-core mit der echten macOS-Umgebung, dazu der Systembereich
//! (Ausgabegerät, Gesamtlautstärke).

use volmix_core::mixer::{AppInfo, HiddenApp, PluginList};
use volmix_core::setting::{Output, Store};

use std::time::{Duration, Instant};

use volmix_core::mixer::TapHandle;
use volmix_core::visfeed;

use crate::backend::CaBackend;
use crate::listen::{self, ListenTap};
use crate::system::{self, OutputState};
use crate::{ca, instance};

pub struct Mixer {
    inner: volmix_core::mixer::Mixer<CaBackend>,
    /// Läuft der Visualizer? Dann bekommt er den Ton des ganzen Macs.
    visualizer: bool,
    listen: Option<ListenTap>,
    /// Wann das Mithören zuletzt nicht ging (dann wird nicht jede Sekunde neu versucht)
    listen_failed: Option<Instant>,
}

/// Nach einem Fehler beim Mithören so lange warten bis zum nächsten Versuch.
const LISTEN_RETRY: Duration = Duration::from_secs(10);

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
            volmix_core::mixer::Mixer::new(
                CaBackend::default(),
                Store::open(dir),
                own_pid,
                instance::BUNDLE_ID,
            )
        });
        Self { inner, visualizer: false, listen: None, listen_failed: None }
    }

    /// Den Visualizer mit Ton versorgen oder damit aufhören.
    pub fn set_visualizer(&mut self, on: bool) {
        if on != self.visualizer {
            self.visualizer = on;
            self.listen_failed = None;
            objc2::rc::autoreleasepool(|_| self.feed_visualizer());
        }
    }

    /// Passt das Mithören an: am ganzen Mac ohne VolMix selbst und ohne die umgeleiteten
    /// Apps; deren Ton schicken die Umleitungen, so wie man ihn hört.
    fn feed_visualizer(&mut self) {
        let socket = if self.visualizer { visfeed::default_socket() } else { None };
        for tap in self.inner.taps_mut() {
            tap.feed_visualizer(socket.as_deref());
        }
        let Some(socket) = socket else {
            self.listen = None;
            return;
        };
        let mut exclude: Vec<u32> = self.inner.taps().flat_map(|t| t.objects().iter().copied()).chain(listen::own_object()).collect();
        exclude.sort_unstable();
        exclude.dedup();
        let output_uid = ca::default_output_device().and_then(ca::device_uid).unwrap_or_default();
        if self.listen.as_ref().is_some_and(|l| l.exclude == exclude && l.output_uid == output_uid) {
            return;
        }
        // Erst den alten Tap weg, dann den neuen.
        self.listen = None;
        if output_uid.is_empty() || self.listen_failed.is_some_and(|at| at.elapsed() < LISTEN_RETRY) {
            return;
        }
        match ListenTap::new(&exclude, &output_uid, &socket) {
            Ok(tap) => {
                log::info!("visualizer: listening to the whole Mac, leaving out {} processes", exclude.len());
                self.listen = Some(tap);
                self.listen_failed = None;
            }
            Err(e) => {
                log::warn!("visualizer: cannot listen to the whole Mac: {e}");
                self.listen_failed = Some(Instant::now());
            }
        }
    }

    /// Prozessliste neu einlesen und Umleitungen an Einstellungen und Ausgabegerät
    /// anpassen. Etwa einmal pro Sekunde aufrufen.
    pub fn refresh(&mut self) {
        // Eigener Autorelease-Pool, weil wir in einem Hintergrund-Thread laufen.
        objc2::rc::autoreleasepool(|_| {
            self.inner.refresh();
            if self.visualizer {
                self.feed_visualizer();
            }
        });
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

    /// Gefundene Plugins für die Einstellungen (`rescan`: vorher neu suchen).
    pub fn plugins(&mut self, rescan: bool) -> PluginList {
        objc2::rc::autoreleasepool(|_| self.inner.plugins(rescan))
    }

    /// Stand der Plugin-Suche (läuft für VST3 und CLAP im Hintergrund).
    pub fn plugin_scan(&self) -> volmix_core::mixer::PluginScan {
        self.inner.plugin_scan()
    }

    /// Eigenen Ordner für VST3- und CLAP-Plugins hinzufügen (`false`: ging nicht).
    pub fn add_plugin_folder(&mut self, path: &str) -> bool {
        objc2::rc::autoreleasepool(|_| self.inner.add_plugin_folder(path))
    }

    pub fn remove_plugin_folder(&mut self, path: &str) {
        objc2::rc::autoreleasepool(|_| self.inner.remove_plugin_folder(path));
    }

    pub fn set_plugin_enabled(&mut self, id: &str, on: bool) {
        self.inner.set_plugin_enabled(id, on);
    }

    pub fn set_remember_plugins(&mut self, on: bool) {
        self.inner.set_remember_plugins(on);
    }

    /// Plugin ans Ende der Kette einer App hängen (`false`: ging nicht).
    pub fn add_plugin(&mut self, key: &str, id: &str) -> bool {
        objc2::rc::autoreleasepool(|_| self.inner.add_plugin(key, id))
    }

    pub fn remove_plugin(&mut self, key: &str, id: &str) {
        objc2::rc::autoreleasepool(|_| self.inner.remove_plugin(key, id));
    }

    /// Zustand für den Fehlerbericht.
    pub fn diagnostics(&self) -> String {
        objc2::rc::autoreleasepool(|_| self.inner.diagnostics())
    }

    pub fn set_plugin_on(&mut self, key: &str, id: &str, on: bool) {
        objc2::rc::autoreleasepool(|_| self.inner.set_plugin_on(key, id, on));
    }

    /// Plugin an eine andere Stelle der Kette schieben.
    pub fn move_plugin(&mut self, key: &str, id: &str, to: usize) {
        objc2::rc::autoreleasepool(|_| self.inner.move_plugin(key, id, to));
    }

    pub fn set_plugins_open(&mut self, key: &str, open: bool) {
        self.inner.set_plugins_open(key, open);
    }

    /// Fenster eines Plugins öffnen.
    pub fn open_plugin(&mut self, key: &str, id: &str) -> Result<(), String> {
        objc2::rc::autoreleasepool(|_| self.inner.open_plugin(key, id))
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

    /// Vor dem Beenden: Plugin-Einstellungen sichern, speichern und alle Umleitungen
    /// sauber entfernen.
    pub fn shutdown(&mut self) {
        self.listen = None;
        objc2::rc::autoreleasepool(|_| self.inner.shutdown());
    }
}
