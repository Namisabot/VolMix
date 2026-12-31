//! Der Mixer: hält pro App den Zustand und baut Umleitungen (Taps) nur bei Bedarf.
//!
//! Er kennt macOS nicht direkt, sondern spricht über [`Backend`] mit dem System. So
//! lässt er sich mit einer simulierten Umgebung testen (siehe `fake`).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::bus::{Bus, Feed};
use crate::fx::{AppFx, Control, Loaded, MAX_SLOTS, PluginInfo, SharedChain, Slot};
use log::{info, warn};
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
    /// Gewählte Plugins, in der Reihenfolge, in der der Ton durchläuft
    pub fx: Vec<FxInfo>,
    /// Plugin-Liste in der App-Bubble aufgeklappt?
    pub fx_open: bool,
}

/// Unter diesem Schlüssel stehen die Plugins am Master („Ton“), die auf alles wirken, was
/// über die Systemausgabe läuft. Keine App heißt so (Bundle-IDs haben keinen Doppelpunkt).
pub const MASTER_KEY: &str = "volmix:master";

/// Die Plugins am Master für die Oberfläche.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MasterFx {
    /// [`MASTER_KEY`], für dieselben Befehle wie bei einer App
    pub key: String,
    pub fx: Vec<FxInfo>,
    pub fx_open: bool,
}

/// Ein Plugin in der Liste einer App, für die Oberfläche.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FxInfo {
    pub id: String,
    pub name: String,
    pub maker: String,
    pub on: bool,
    pub status: FxStatus,
}

/// Wie es einem gewählten Plugin gerade geht.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FxStatus {
    /// Geladen (läuft, sobald die App Ton macht und es eingeschaltet ist).
    Ok,
    /// Wird gleich geladen.
    Loading,
    /// Nicht (mehr) auf dem Mac.
    Missing,
    /// Ließ sich nicht laden oder funktioniert nicht (der Ton geht unverändert vorbei).
    Failed,
}

/// Ein gefundenes Plugin für die Einstellungen.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PluginEntry {
    pub id: String,
    pub name: String,
    pub maker: String,
    /// In den Einstellungen aktiviert (steht beim Puzzleteil zur Wahl)
    pub enabled: bool,
}

/// Alles für den Abschnitt „Plugins“ in den Einstellungen.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PluginList {
    pub remember: bool,
    /// Sucht VolMix gerade (im Hintergrund) nach Plugins?
    pub scanning: bool,
    /// Nach Hersteller und Name sortiert
    pub plugins: Vec<PluginEntry>,
    /// Ordner für VST3 und CLAP: zuerst die Standardordner von macOS, dann die eigenen.
    pub folders: Vec<PluginFolder>,
}

/// Ein Ordner, in dem VolMix nach VST3- und CLAP-Plugins sucht.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PluginFolder {
    /// Die Standardordner von macOS (immer dabei, nicht zu entfernen)
    pub standard: bool,
    /// Pfad eines eigenen Ordners (leer bei den Standardordnern)
    pub path: String,
    /// Zum Anzeigen: Benutzerordner als „~“
    pub shown: String,
    /// Bei den Standardordnern: welche es sind
    pub paths: Vec<String>,
}

/// Stand der Plugin-Suche.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PluginScan {
    /// Steigt, sobald eine Suche Neues gefunden haben kann.
    pub version: u64,
    /// Läuft gerade eine Suche (im Hintergrund)?
    pub running: bool,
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
/// Der Ton läuft dabei durch die Plugin-Kette der App (leer: unverändert).
pub trait TapHandle {
    /// Die Prozess-Objekte, auf die sie zeigt (um Änderungen zu erkennen).
    fn objects(&self) -> &[u32];
    /// Das Ausgabegerät, für das sie gebaut wurde.
    fn output_uid(&self) -> &str;
    fn set_gain(&self, gain: f32);
    /// Einzelheiten für den Fehlerbericht (Englisch, ohne Gerätenamen und -kennungen).
    fn describe(&self) -> String {
        String::new()
    }
    /// Wie lange am Eingang schon völlige Stille ankommt (`None`: unbekannt).
    fn silence(&self) -> Option<Duration> {
        None
    }
    /// Kam seit dem Bau schon einmal Ton an (`None`: unbekannt)?
    fn heard(&self) -> Option<bool> {
        None
    }
}

/// Die Umleitung am Master: der Ton des ganzen Macs auf der Systemausgabe, ohne VolMix
/// selbst und ohne einzelne Prozesse. Beim Verwerfen (`Drop`) wird sie abgebaut.
pub trait MasterHandle {
    /// Das Ausgabegerät, für das sie gebaut wurde.
    fn output_uid(&self) -> &str;
    /// Die Prozess-Objekte, die sie auslässt (VolMix selbst kommt immer dazu).
    fn excluded(&self) -> &[u32];
    /// Andere Prozesse auslassen, ohne dass der Ton aussetzt. Geht das nicht, baut der
    /// Mixer sie neu.
    fn set_excluded(&mut self, objects: &[u32]) -> Result<(), String>;
    /// Anhalten, bis wieder eine App spielt (sonst bliebe der Mac wach).
    fn rest(&mut self) -> Result<(), String>;
    /// Einzelheiten für den Fehlerbericht (Englisch, ohne Gerätenamen und -kennungen).
    fn describe(&self) -> String {
        String::new()
    }
}

/// Was die Umleitung am Master braucht.
pub struct MasterSetup<'a> {
    /// Prozess-Objekte, die sie auslässt (zusätzlich zu VolMix selbst)
    pub exclude: &'a [u32],
    pub output_uid: &'a str,
    pub chain: &'a Arc<SharedChain>,
    pub bus: &'a Arc<Bus>,
    /// Erst loslaufen, wenn eine App spielt. Sonst sofort (es gibt schon Umleitungen von
    /// Apps, deren Ton sie braucht).
    pub wait: bool,
}

/// Alles, was der Mixer vom System braucht.
pub trait Backend: ProcEnv {
    type Tap: TapHandle;
    type Master: MasterHandle;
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
    /// `output_uid` ausgibt. Der Ton läuft durch `chain`; die Umleitung stellt deren
    /// Plugins auf die Abtastrate des Geräts ein ([`SharedChain::set_sample_rate`]). Ist
    /// `feed` aktiv, geht der fertige Ton dorthin statt aufs Gerät.
    fn create_tap(&mut self, key: &str, objects: &[u32], gain: f32, output_uid: &str, chain: &Arc<SharedChain>, feed: &Arc<Feed>) -> Result<Self::Tap, String>;
    /// Baut die Umleitung am Master.
    fn create_master(&mut self, setup: MasterSetup) -> Result<Self::Master, String>;
    /// Prozess-Objekte, die nur auf anderen Geräten als `output_uid` spielen (z. B. ein
    /// Musikprogramm mit eigenem Interface). Der Master lässt sie in Ruhe.
    fn playing_elsewhere(&mut self, output_uid: &str) -> Vec<u32>;
    /// Die bekannten Effekt-Plugins, die VolMix laden kann (schnell: das Ergebnis der
    /// letzten Suche).
    fn plugins(&mut self) -> Vec<PluginInfo>;
    /// Neu suchen, VST3 und CLAP auch in den eigenen Ordnern `folders`. Kehrt sofort
    /// zurück; was im Hintergrund gefunden wird, meldet [`Backend::plugin_scan`].
    fn scan_plugins(&mut self, folders: &[String]);
    fn plugin_scan(&self) -> PluginScan;
    /// Ein Plugin laden, mit seinen gespeicherten Einstellungen (`slot.state`).
    fn load_plugin(&mut self, slot: &Slot) -> Result<Loaded, String>;
    fn now(&self) -> Instant;
}

/// Höchstens so viele neue Umleitungen pro Durchgang, damit jeder Durchgang kurz bleibt.
pub const MAX_NEW_TAPS_PER_REFRESH: usize = 3;
/// Nach einem Fehler: frühester neuer Versuch, wenn der Nutzer etwas ändert.
pub const USER_RETRY: Duration = Duration::from_secs(1);
/// Längste Pause zwischen automatischen Versuchen.
pub const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// So lange nach dem letzten Ton läuft die Umleitung am Master noch weiter.
pub const MASTER_REST: Duration = Duration::from_secs(30);
/// Spielt etwas, muss die Umleitung am Master spätestens nach dieser Zeit laufen. Sonst
/// wird sie neu gebaut, ohne auf den ersten Ton zu warten. Hilft auch das nicht, gilt sie
/// als fehlgeschlagen, und der Ton geht ohne sie weiter.
pub const MASTER_WAKE: Duration = Duration::from_secs(3);
/// Schlüssel für Fehler beim Ausgabegerät.
const OUTPUT_ERROR_KEY: &str = "\u{0}output";
/// Schlüssel für den Hinweis „kein Zugriff auf den Ton anderer Apps“.
const NO_ACCESS_KEY: &str = "\u{0}access";
/// Nach einer zurückgenommenen Umleitung (siehe [`Mixer::watch_access`]): frühester
/// neuer Versuch von selbst (ändert der Nutzer etwas an der App, sofort). Jeder Versuch
/// lässt die App bis zu [`SILENCE_NOTE`] lang verstummen, darum selten.
pub const NO_ACCESS_RETRY: Duration = Duration::from_secs(300);
/// Höchstens so viele Plugins pro Durchgang laden (beim Start mit vielen gemerkten).
/// Ab so viel völliger Stille an der Umleitung einer spielenden App steht es im Protokoll.
pub const SILENCE_NOTE: Duration = Duration::from_secs(5);
pub const MAX_NEW_LOADS_PER_REFRESH: usize = 2;
/// So oft werden die Einstellungen geladener Plugins gesichert.
pub const SAVE_STATES_EVERY: Duration = Duration::from_secs(15);

/// Ein geladenes Plugin einer App (die Bedienseite; der Tonteil steckt in der Kette).
struct LoadedFx {
    id: String,
    on: bool,
    control: Box<dyn Control>,
    /// Zuletzt gemeldet: funktioniert nicht (um Änderungen ins Protokoll zu schreiben).
    broken: bool,
}

/// Die laufenden Plugins einer App. Bleibt bestehen, solange die App läuft, damit die
/// Umleitung immer dieselbe Kette benutzt.
struct FxRuntime {
    chain: Arc<SharedChain>,
    /// Der Weg der App zu den Plugins am Master.
    feed: Arc<Feed>,
    /// In derselben Reihenfolge wie in der Kette.
    loaded: Vec<LoadedFx>,
    /// Ließen sich nicht laden: erst wieder versuchen, wenn der Nutzer etwas tut.
    failed: HashSet<String>,
}

impl FxRuntime {
    fn new(bus: &Bus) -> Self {
        Self { chain: Arc::default(), feed: bus.feed(), loaded: Vec::new(), failed: HashSet::new() }
    }
}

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
    /// Apps, deren Umleitung nur Stille bekommt, obwohl sie spielen (fürs Protokoll).
    silent: HashSet<String>,
    /// Apps, die schon einmal Ton abgespielt haben (solange sie laufen).
    seen_playing: HashSet<String>,
    /// Ist an einer Umleitung schon einmal Ton angekommen (seit dem Start von VolMix)?
    /// Dann gibt macOS Zugriff auf den Ton anderer Apps.
    heard_ever: bool,
    /// Apps, deren Umleitung zurückgenommen wurde, weil nur Stille ankam, obwohl sie
    /// spielten (siehe [`Mixer::watch_access`]), mit Zeitpunkt.
    released: HashMap<String, Instant>,
    /// Apps aus `released`, bei denen der Nutzer etwas geändert hat (neuer Versuch).
    user_retried: HashSet<String>,
    /// Gibt macOS anscheinend keinen Zugriff auf den Ton anderer Apps (Hinweis zeigen)?
    no_access: bool,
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
    /// Laufende Plugins pro App (und am Master unter [`MASTER_KEY`]).
    fx: HashMap<String, FxRuntime>,
    /// Sammelstelle und Umleitung für die Plugins am Master (nur, wenn welche laufen).
    bus: Arc<Bus>,
    master: Option<B::Master>,
    /// Prozesse, die auf anderen Geräten spielen (nur gefüllt, wenn der Master läuft).
    elsewhere: Vec<u32>,
    /// Wann zuletzt etwas für den Master spielte.
    master_heard: Instant,
    /// Seit wann etwas spielt, ohne dass die Umleitung am Master läuft.
    master_stuck: Option<Instant>,
    /// Wartet sie auf den ersten Ton (frisch gebaut oder angehalten)?
    master_waits: bool,
    /// Das Warten auf den ersten Ton hat hier schon einmal nicht geklappt: nie mehr warten.
    master_no_wait: bool,
    /// Gefundene Plugins und ihre Kennungen.
    plugins: Vec<PluginInfo>,
    installed: HashSet<String>,
    /// Stand der Suche, den `plugins` zeigt.
    scan_seen: u64,
    /// Neu geladene Plugins im aktuellen Durchgang.
    new_loads: usize,
    /// Wann die Plugin-Einstellungen zuletzt gesichert wurden.
    states_saved: Instant,
    /// Erst nach dem ersten Durchgang Plugins laden: [`Mixer::new`] läuft oft im
    /// Haupt-Thread, und dort darf nicht auf ein Plugin gewartet werden.
    loads_allowed: bool,
}

impl<B: Backend> Mixer<B> {
    pub fn new(mut backend: B, store: Store, own_pid: i32, own_bundle: &str) -> Self {
        let states_saved = backend.now();
        backend.scan_plugins(&store.fx().folders);
        let plugins = backend.plugins();
        let scan_seen = backend.plugin_scan().version;
        let mut m = Self {
            backend,
            store,
            own_pid,
            own_bundle: own_bundle.to_string(),
            groups: Vec::new(),
            taps: HashMap::new(),
            silent: HashSet::new(),
            seen_playing: HashSet::new(),
            heard_ever: false,
            released: HashMap::new(),
            user_retried: HashSet::new(),
            no_access: false,
            regular: HashSet::new(),
            names: HashMap::new(),
            icons: HashMap::new(),
            failures: HashMap::new(),
            errors: HashMap::new(),
            new_taps: 0,
            connected: HashSet::new(),
            fx: HashMap::new(),
            bus: Arc::default(),
            master: None,
            elsewhere: Vec::new(),
            master_heard: states_saved,
            master_stuck: None,
            master_waits: false,
            master_no_wait: false,
            installed: HashSet::new(),
            plugins: Vec::new(),
            scan_seen,
            new_loads: 0,
            states_saved,
            loads_allowed: false,
        };
        m.set_plugins(plugins);
        info!("mixer started, {} plugins found", m.plugins.len());
        m.refresh();
        m.loads_allowed = true;
        m
    }

    /// Prozesse und Apps neu einlesen und Umleitungen an Einstellungen und
    /// Ausgabegerät anpassen. Etwa einmal pro Sekunde aufrufen.
    pub fn refresh(&mut self) {
        self.store.flush();
        self.take_scan();
        let own = Own { pid: self.own_pid, bundle_id: &self.own_bundle };
        let procs = self.backend.processes();
        let apps = self.backend.regular_apps();
        let groups = grouping::group_by_app(&procs, &apps, &self.backend, own);
        // Alle geöffneten Apps zeigen, auch die, die noch keinen Ton hatten. Ihre
        // Einstellung greift, sobald sie Ton ausgeben.
        let regular = grouping::regular_keys(&apps, own);
        self.groups = grouping::with_regular_apps(groups, &regular);
        self.regular = regular.into_iter().map(|(k, _)| k).collect();

        // Beendete Apps vergessen (hält den Speicher klein). Ihre Plugins vorher sichern.
        // Der Master gehört zu VolMix selbst und ist immer da.
        let live: HashSet<String> = self.groups.iter().map(|g| g.key.clone()).chain([MASTER_KEY.to_string()]).collect();
        let gone: Vec<String> = self.fx.keys().filter(|k| !live.contains(*k)).cloned().collect();
        for key in gone {
            self.save_states_of(&key);
            self.fx.remove(&key);
        }
        self.taps.retain(|k, _| live.contains(k));
        self.failures.retain(|k, _| live.contains(k));
        self.released.retain(|k, _| live.contains(k));
        self.user_retried.retain(|k| live.contains(k));
        self.errors.retain(|k, _| k == OUTPUT_ERROR_KEY || k == NO_ACCESS_KEY || live.contains(k));
        self.names.retain(|k, _| live.contains(k));
        self.icons.retain(|k, _| live.contains(k));
        self.seen_playing.retain(|k| live.contains(k));
        // Ohne „merken“ gelten ein eigenes Gerät und Plugins nur, solange die App läuft.
        self.store.forget_outputs_except(&live);
        self.store.update_fx(|c| c.forget_except(&live));

        let outs = self.outputs();
        self.connected = outs.available.clone();
        self.new_taps = 0;
        self.new_loads = 0;
        self.sync_fx(MASTER_KEY, false);
        self.elsewhere = if self.fx_running(MASTER_KEY) { self.backend.playing_elsewhere(&outs.default) } else { Vec::new() };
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
            self.sync_fx(&g.key, false);
            if self.reconcile(&g, &outs, false) {
                self.sync_master(&outs, false);
            }
        }
        self.sync_master(&outs, false);
        self.watch_health();
        let now = self.backend.now();
        if now.saturating_duration_since(self.states_saved) >= SAVE_STATES_EVERY {
            self.save_plugin_states();
            self.states_saved = now;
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
    /// `true`, wenn sich dabei eine Umleitung geändert hat.
    fn reconcile(&mut self, g: &AppGroup, outs: &Outputs, by_user: bool) -> bool {
        let setting = self.store.get(&g.key);
        let uid = self.target(&g.key, outs).to_string();
        // Nichts zu tun: App auf 100 %, auf der Systemausgabe und ohne eingeschaltete
        // Plugins, oder (noch) ohne Ton-Prozess.
        if (setting.is_neutral() && uid == outs.default && !self.fx_running(&g.key)) || g.objects.is_empty() {
            let changed = self.taps.remove(&g.key).is_some();
            if changed {
                info!("{}: routing off", self.label(&g.key));
            }
            self.failures.remove(&g.key);
            self.errors.remove(&g.key);
            return changed;
        }
        if let Some(t) = self.taps.get(&g.key)
            && t.objects() == g.objects.as_slice()
            && t.output_uid() == uid
        {
            t.set_gain(setting.gain());
            return false;
        }
        // Prozesse oder Ausgabegerät haben sich geändert: neu bauen.
        let changed = self.taps.remove(&g.key).is_some();
        // Nach einem Fehler erst nach einer Pause erneut versuchen.
        if let Some(f) = self.failures.get(&g.key) {
            let wait = if by_user { USER_RETRY } else { f.wait() };
            if self.backend.now().saturating_duration_since(f.at) < wait {
                return changed;
            }
        }
        // Kam an der Umleitung dieser App nur Stille an: nur selten von selbst neu versuchen.
        if let Some(&at) = self.released.get(&g.key) {
            if !by_user && self.backend.now().saturating_duration_since(at) < NO_ACCESS_RETRY {
                return;
            }
            self.released.remove(&g.key);
            if by_user {
                self.user_retried.insert(g.key.clone());
            }
        }
        if !by_user && self.new_taps >= MAX_NEW_TAPS_PER_REFRESH {
            return changed; // im nächsten Durchgang
        }
        self.new_taps += 1;
        let rt = self.fx.entry(g.key.clone()).or_insert_with(|| FxRuntime::new(&self.bus));
        let (chain, feed) = (rt.chain.clone(), rt.feed.clone());
        match self.backend.create_tap(&g.key, &g.objects, setting.gain(), &uid, &chain, &feed) {
            Ok(t) => {
                let own = if uid == outs.default { "system output" } else { "own output" };
                let loaded = self.fx.get(&g.key).map_or(0, |rt| rt.loaded.len());
                info!("{}: routing on ({own}, {loaded} plugins loaded) {}", self.label(&g.key), t.describe());
                self.taps.insert(g.key.clone(), t);
                self.failures.remove(&g.key);
                self.errors.remove(&g.key);
                true
            }
            Err(e) => {
                let count = self.failures.get(&g.key).map_or(0, |f| f.count) + 1;
                self.failures.insert(g.key.clone(), Failure { at: self.backend.now(), count });
                let name = self.names.get(&g.key).cloned().unwrap_or_else(|| fallback_name(&g.key));
                warn!("{name}: routing failed ({count}x): {e}");
                let detail = e.to_string();
                let text = crate::i18n::text("error.cantControl", &[("name", &name), ("detail", &detail)]);
                self.errors.insert(g.key.clone(), text);
                changed
            }
        }
    }

    /// Sorgt dafür, dass die Umleitung am Master genau dann läuft, wenn dort ein Plugin
    /// eingeschaltet ist, und dass kein Ton doppelt oder gar nicht ankommt: Apps mit eigener
    /// Umleitung lässt sie aus; geben die auf der Systemausgabe aus, kommt ihr Ton über
    /// ihren [`Feed`] dazu. Apps auf einem anderen Gerät gehen nicht durch den Master.
    fn sync_master(&mut self, outs: &Outputs, by_user: bool) {
        if !self.fx_running(MASTER_KEY) || outs.default.is_empty() {
            if self.master.is_some() {
                info!("master: routing off");
            }
            self.drop_master();
            self.failures.remove(MASTER_KEY);
            self.errors.remove(MASTER_KEY);
            return;
        }
        let mut exclude: Vec<u32> = self.taps.values().flat_map(|t| t.objects().iter().copied()).chain(self.elsewhere.iter().copied()).collect();
        exclude.sort_unstable();
        exclude.dedup();
        let mut keys: Vec<&String> = self.taps.iter().filter(|(_, t)| t.output_uid() == outs.default).map(|(k, _)| k).collect();
        keys.sort_unstable();
        let feeds: Vec<Arc<Feed>> = keys.into_iter().filter_map(|k| self.fx.get(k)).map(|rt| rt.feed.clone()).collect();
        let has_feeds = !feeds.is_empty();
        let now = self.backend.now();
        // Spielt etwas, das die Umleitung selbst hören müsste?
        let playing = self.groups.iter().any(|g| g.running_output && g.objects.iter().any(|o| exclude.binary_search(o).is_err()));
        if playing || has_feeds {
            self.master_heard = now;
        }

        if self.keep_master(&exclude, &outs.default, playing, has_feeds) {
            self.bus.connect(feeds);
            return;
        }
        self.drop_master();

        // Nach einem Fehler erst nach einer Pause erneut versuchen.
        if let Some(f) = self.failures.get(MASTER_KEY) {
            let wait = if by_user { USER_RETRY } else { f.wait() };
            if now.saturating_duration_since(f.at) < wait {
                return;
            }
        }
        let Some(rt) = self.fx.get(MASTER_KEY) else { return };
        let chain = rt.chain.clone();
        self.bus.prepare();
        let wait = !has_feeds && !self.master_no_wait;
        let setup = MasterSetup { exclude: &exclude, output_uid: &outs.default, chain: &chain, bus: &self.bus, wait };
        match self.backend.create_master(setup) {
            Ok(m) => {
                info!("master: routing on ({} processes left out) {}", exclude.len(), m.describe());
                self.master = Some(m);
                self.master_waits = wait;
                self.bus.connect(feeds);
            }
            Err(e) => self.master_failed(&e),
        }
    }

    fn master_failed(&mut self, e: &str) {
        let count = self.failures.get(MASTER_KEY).map_or(0, |f| f.count) + 1;
        self.failures.insert(MASTER_KEY.to_string(), Failure { at: self.backend.now(), count });
        warn!("master: routing failed ({count}x): {e}");
        self.errors.insert(MASTER_KEY.to_string(), crate::i18n::text("error.masterPlugins", &[("detail", e)]));
    }

    /// Die bestehende Umleitung am Master anpassen. `false`: Es gibt keine, oder sie muss
    /// neu gebaut werden.
    fn keep_master(&mut self, exclude: &[u32], output_uid: &str, playing: bool, has_feeds: bool) -> bool {
        let now = self.backend.now();
        let Some(m) = &mut self.master else { return false };
        if m.output_uid() != output_uid {
            return false;
        }
        if m.excluded() != exclude
            && let Err(e) = m.set_excluded(exclude)
        {
            warn!("master: processes not changed in place: {e}");
            return false;
        }
        if self.bus.is_live() {
            self.master_waits = false;
            self.master_stuck = None;
            self.failures.remove(MASTER_KEY);
            self.errors.remove(MASTER_KEY);
            // Lange still: anhalten, bis wieder etwas spielt.
            if !self.master_no_wait && now.saturating_duration_since(self.master_heard) >= MASTER_REST {
                let rested = m.rest();
                self.bus.stopped();
                if let Err(e) = rested {
                    warn!("master: could not rest: {e}");
                    self.master_no_wait = true;
                    return false;
                }
                info!("master: resting until something plays");
                self.master_waits = true;
            }
            return true;
        }
        // Sie läuft (noch) nicht. Der Ton von Apps mit eigener Umleitung weckt sie nicht.
        if has_feeds && self.master_waits {
            return false;
        }
        if !(playing || has_feeds) {
            self.master_stuck = None;
            return true;
        }
        let since = *self.master_stuck.get_or_insert(now);
        if now.saturating_duration_since(since) < MASTER_WAKE {
            return true;
        }
        if self.master_waits {
            warn!("master: did not start with the first sound");
            self.master_no_wait = true;
        } else {
            self.master_failed("AudioDeviceStart: no callbacks");
        }
        false
    }

    /// Umleitung am Master abbauen: Alle Apps geben wieder selbst aus.
    fn drop_master(&mut self) {
        self.bus.connect(Vec::new());
        self.master = None;
        self.bus.stopped();
        self.master_stuck = None;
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
                let fx_app = self.store.fx().app(&g.key);
                AppInfo {
                    key: g.key.clone(),
                    name: self.names.get(&g.key).cloned().unwrap_or_else(|| fallback_name(&g.key)),
                    icon: self.icons.get(&g.key).cloned().unwrap_or_default(),
                    volume: s.volume,
                    muted: s.muted,
                    playing: g.running_output,
                    output,
                    fx: fx_app.map(|a| a.chain.iter().map(|slot| self.fx_info(&g.key, slot)).collect()).unwrap_or_default(),
                    fx_open: fx_app.is_some_and(|a| a.open),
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

    /// Die Plugins am Master für die Oberfläche.
    pub fn master_fx(&self) -> MasterFx {
        let app = self.store.fx().app(MASTER_KEY);
        MasterFx {
            key: MASTER_KEY.to_string(),
            fx: app.map(|a| a.chain.iter().map(|slot| self.fx_info(MASTER_KEY, slot)).collect()).unwrap_or_default(),
            fx_open: app.is_some_and(|a| a.open),
        }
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
        if key == MASTER_KEY && self.fx_running(MASTER_KEY) && self.master.is_none() {
            self.elsewhere = self.backend.playing_elsewhere(&outs.default);
        }
        self.sync_master(&outs, true);
    }

    /// Vor dem Beenden: Plugin-Einstellungen sichern, speichern und alle Umleitungen
    /// sauber entfernen.
    pub fn shutdown(&mut self) {
        self.save_plugin_states();
        self.store.flush();
        self.drop_master();
        self.taps.clear();
        self.fx.clear();
    }

    // ---------- Plugins ----------

    fn set_plugins(&mut self, mut plugins: Vec<PluginInfo>) {
        plugins.retain(|p| crate::fx::valid_id(&p.id));
        plugins.sort_by(|a, b| {
            (a.maker.to_lowercase(), a.name.to_lowercase(), &a.id).cmp(&(b.maker.to_lowercase(), b.name.to_lowercase(), &b.id))
        });
        plugins.dedup_by(|a, b| a.id == b.id);
        self.installed = plugins.iter().map(|p| p.id.clone()).collect();
        self.plugins = plugins;
    }

    /// Hat die Suche im Hintergrund etwas Neues? Dann die Liste übernehmen.
    fn take_scan(&mut self) -> bool {
        let scan = self.backend.plugin_scan();
        if scan.version == self.scan_seen {
            return false;
        }
        self.scan_seen = scan.version;
        let found = self.backend.plugins();
        self.set_plugins(found);
        info!(
            "plugin search: {} found{}",
            self.plugins.len(),
            if scan.running {
                ", still searching"
            } else {
                ""
            }
        );
        true
    }

    /// Stand der Plugin-Suche (für die Oberfläche: Liste neu holen, wenn er sich ändert).
    pub fn plugin_scan(&self) -> PluginScan {
        PluginScan {
            version: self.scan_seen,
            running: self.backend.plugin_scan().running,
        }
    }

    /// Die gefundenen Plugins für die Einstellungen. `rescan`: neu suchen (dabei werden
    /// auch Plugins, die sich nicht laden ließen, wieder versucht).
    pub fn plugins(&mut self, rescan: bool) -> PluginList {
        if rescan {
            self.rescan();
        }
        let enabled = &self.store.fx().enabled;
        let plugins = self
            .plugins
            .iter()
            .map(|p| PluginEntry { id: p.id.clone(), name: p.name.clone(), maker: p.maker.clone(), enabled: enabled.contains(&p.id) })
            .collect();
        PluginList {
            remember: self.store.fx().remember,
            scanning: self.backend.plugin_scan().running,
            plugins,
            folders: self.plugin_folders(),
        }
    }

    fn rescan(&mut self) {
        for rt in self.fx.values_mut() {
            rt.failed.clear();
        }
        let folders = self.store.fx().folders.clone();
        self.backend.scan_plugins(&folders);
        self.take_scan();
        // Gleich anpassen: Verschwundene entladen, Neue laden.
        self.refresh();
    }

    fn plugin_folders(&self) -> Vec<PluginFolder> {
        let home = std::env::var("HOME").ok();
        let standard = PluginFolder {
            standard: true,
            path: String::new(),
            shown: String::new(),
            paths: crate::fx::STANDARD_FOLDERS
                .iter()
                .map(|s| s.to_string())
                .collect(),
        };
        let own = self.store.fx().folders.iter().map(|f| PluginFolder {
            standard: false,
            path: f.clone(),
            shown: crate::fx::shown_path(f, home.as_deref()),
            paths: Vec::new(),
        });
        std::iter::once(standard).chain(own).collect()
    }

    /// Eigenen Ordner für VST3- und CLAP-Plugins hinzufügen und darin suchen. `false`,
    /// wenn das nicht geht (kein ganzer Pfad, schon da, zu viele).
    pub fn add_plugin_folder(&mut self, path: &str) -> bool {
        if !self.store.update_fx(|c| c.add_folder(path)) {
            return false;
        }
        info!(
            "plugin folder added ({} own)",
            self.store.fx().folders.len()
        );
        self.rescan();
        true
    }

    /// Eigenen Plugin-Ordner entfernen. Plugins, die nur dort lagen, fehlen danach.
    pub fn remove_plugin_folder(&mut self, path: &str) {
        if self.store.update_fx(|c| c.remove_folder(path)) {
            info!(
                "plugin folder removed ({} own)",
                self.store.fx().folders.len()
            );
            self.rescan();
        }
    }

    /// Plugin in den Einstellungen aktivieren (steht dann beim Puzzleteil zur Wahl).
    pub fn set_plugin_enabled(&mut self, id: &str, on: bool) {
        self.store.update_fx(|c| c.set_enabled(id, on));
    }

    /// Plugins pro App über das Beenden hinaus merken (Standard) oder nicht.
    pub fn set_remember_plugins(&mut self, on: bool) {
        self.store.update_fx(|c| std::mem::replace(&mut c.remember, on) != on);
    }

    fn is_live(&self, key: &str) -> bool {
        key == MASTER_KEY || self.groups.iter().any(|g| g.key == key)
    }

    /// Plugin ans Ende der Kette einer App hängen. `false`, wenn das nicht geht (nicht
    /// gefunden, schon drin, Kette voll, oder ohne „merken“ eine App, die nicht läuft).
    pub fn add_plugin(&mut self, key: &str, id: &str) -> bool {
        let Some(info) = self.plugins.iter().find(|p| p.id == id).cloned() else { return false };
        if key.is_empty() || (!self.store.fx().remember && !self.is_live(key)) {
            return false;
        }
        let mut app = self.store.fx().app(key).cloned().unwrap_or_default();
        if app.chain.len() >= MAX_SLOTS || app.chain.iter().any(|s| s.id == id) {
            return false;
        }
        app.chain.push(Slot { id: info.id, name: info.name, maker: info.maker, on: true, state: None });
        app.open = true;
        self.store.update_fx(|c| c.set_app(key, app));
        self.fx_changed(key, id);
        true
    }

    /// Plugin aus der Kette einer App nehmen (sein Fenster schließt sich).
    pub fn remove_plugin(&mut self, key: &str, id: &str) {
        let Some(mut app) = self.store.fx().app(key).cloned() else { return };
        app.chain.retain(|s| s.id != id);
        self.store.update_fx(|c| c.set_app(key, app));
        self.fx_changed(key, id);
    }

    /// Plugin einer App ein- oder ausschalten (aus: Ton geht unverändert vorbei).
    pub fn set_plugin_on(&mut self, key: &str, id: &str, on: bool) {
        let Some(mut app) = self.store.fx().app(key).cloned() else { return };
        let Some(slot) = app.chain.iter_mut().find(|s| s.id == id) else { return };
        slot.on = on;
        self.store.update_fx(|c| c.set_app(key, app));
        self.fx_changed(key, id);
    }

    /// Plugin einer App an Stelle `to` verschieben (⌘ + Ziehen). Die Reihenfolge der
    /// Liste ist die, in der der Ton durch die Plugins läuft.
    pub fn move_plugin(&mut self, key: &str, id: &str, to: usize) {
        let Some(mut app) = self.store.fx().app(key).cloned() else { return };
        let Some(from) = app.chain.iter().position(|s| s.id == id) else { return };
        let slot = app.chain.remove(from);
        app.chain.insert(to.min(app.chain.len()), slot);
        if self.store.update_fx(|c| c.set_app(key, app)) {
            self.fx_changed(key, id);
        }
    }

    /// Plugin-Liste in der App-Bubble auf- oder zuklappen.
    pub fn set_plugins_open(&mut self, key: &str, open: bool) {
        let Some(mut app) = self.store.fx().app(key).cloned() else { return };
        app.open = open;
        self.store.update_fx(|c| c.set_app(key, app));
    }

    /// Fenster eines Plugins öffnen (lädt es nötigenfalls).
    pub fn open_plugin(&mut self, key: &str, id: &str) -> Result<(), String> {
        let Some(slot) = self.store.fx().app(key).and_then(|a| a.chain.iter().find(|s| s.id == id)).cloned() else {
            return Err(crate::i18n::text("error.pluginGone", &[]));
        };
        let failed = || crate::i18n::text("error.pluginLoad", &[("name", &slot.name)]);
        if !self.is_live(key) || !self.installed.contains(id) {
            return Err(failed());
        }
        if let Some(rt) = self.fx.get_mut(key) {
            rt.failed.remove(id);
        }
        self.sync_fx(key, true);
        let app = self.label(key);
        let shown = if key == MASTER_KEY { crate::i18n::text("sound.title", &[]) } else { app.clone() };
        let title = format!("{} – {shown}", slot.name);
        let r = match self.fx.get(key).and_then(|rt| rt.loaded.iter().find(|l| l.id == id)) {
            Some(l) => l.control.open_window(&title),
            None => Err(failed()),
        };
        match &r {
            Ok(()) => info!("{app}: open window of plugin {id}"),
            Err(e) => warn!("{app}: window of plugin {id} not opened: {e}"),
        }
        r
    }

    /// Einstellungen aller geladenen Plugins sichern (gespeichert wird beim nächsten
    /// Durchgang, wenn sich etwas geändert hat).
    pub fn save_plugin_states(&mut self) {
        let keys: Vec<String> = self.fx.keys().cloned().collect();
        for key in keys {
            self.save_states_of(&key);
        }
    }

    fn save_states_of(&mut self, key: &str) {
        let Some(rt) = self.fx.get(key) else { return };
        let states: Vec<(String, Option<String>)> = rt.loaded.iter().map(|l| (l.id.clone(), l.control.state())).collect();
        self.store.update_fx(|c| states.into_iter().fold(false, |changed, (id, st)| c.set_state(key, &id, st) | changed));
    }

    /// Nach einer Änderung durch den Nutzer: Plugins und Umleitung der App sofort anpassen.
    fn fx_changed(&mut self, key: &str, id: &str) {
        if let Some(rt) = self.fx.get_mut(key) {
            rt.failed.remove(id);
        }
        if self.is_live(key) {
            self.sync_fx(key, true);
        }
        self.reconcile_now(key);
    }

    /// Läuft für die App mindestens ein eingeschaltetes Plugin?
    fn fx_running(&self, key: &str) -> bool {
        self.fx.get(key).is_some_and(|rt| rt.loaded.iter().any(|l| l.on))
    }

    /// Lädt und entlädt die Plugins einer laufenden App passend zu ihrer Liste. Die Kette
    /// wird nur gesperrt, wenn sich wirklich etwas ändert (der Audio-Thread läuft sonst
    /// für einen Puffer ohne Plugins).
    fn sync_fx(&mut self, key: &str, by_user: bool) {
        let want: Vec<Slot> = self
            .store
            .fx()
            .app(key)
            .map(|a| a.chain.iter().filter(|s| self.installed.contains(&s.id)).cloned().collect())
            .unwrap_or_default();
        let Some(mut rt) = self.fx.remove(key).or_else(|| (!want.is_empty()).then(|| FxRuntime::new(&self.bus))) else { return };
        // 1. Weg, was nicht mehr in der Liste steht (oder nicht mehr auf dem Mac ist).
        let mut i = 0;
        while i < rt.loaded.len() {
            if want.iter().any(|s| s.id == rt.loaded[i].id) {
                i += 1;
                continue;
            }
            let gone = rt.loaded.remove(i);
            info!("{}: plugin {} unloaded", self.label(key), gone.id);
            let state = gone.control.state();
            self.store.update_fx(|c| c.set_state(key, &gone.id, state));
            let effect = rt.chain.with(|c| c.remove(i));
            drop((effect, gone)); // außerhalb der Sperre: Entladen kann dauern
        }
        // 2. Fehlendes laden, an seiner Stelle in der Liste.
        for (n, s) in want.iter().enumerate() {
            if rt.loaded.iter().any(|l| l.id == s.id) || rt.failed.contains(&s.id) {
                continue;
            }
            if !self.loads_allowed || (!by_user && self.new_loads >= MAX_NEW_LOADS_PER_REFRESH) {
                break; // im nächsten Durchgang
            }
            self.new_loads += 1;
            match self.backend.load_plugin(s) {
                Ok(Loaded { effect, control }) => {
                    let before: HashSet<&str> = want[..n].iter().map(|w| w.id.as_str()).collect();
                    let at = rt.loaded.iter().take_while(|l| before.contains(l.id.as_str())).count();
                    let (ready, rate) = rt.chain.with(|c| (c.insert(at, effect, s.on), c.sample_rate()));
                    info!("{}: plugin {} loaded at {at} (on: {}, ready: {ready} at {rate} Hz)", self.label(key), s.id, s.on);
                    rt.loaded.insert(at, LoadedFx { id: s.id.clone(), on: s.on, control, broken: false });
                }
                Err(e) => {
                    warn!("{}: plugin {} could not be loaded: {e}", self.label(key), s.id);
                    rt.failed.insert(s.id.clone());
                }
            }
        }
        // 3. Reihenfolge angleichen (der Nutzer hat umsortiert). Eine Sperre für alles.
        let pos = |id: &str| want.iter().position(|s| s.id == id).unwrap_or(usize::MAX);
        let mut order: Vec<usize> = (0..rt.loaded.len()).collect();
        order.sort_by_key(|&i| pos(&rt.loaded[i].id));
        if order.iter().enumerate().any(|(n, &i)| n != i) && rt.chain.with(|c| c.reorder(&order)) {
            let mut old: Vec<Option<LoadedFx>> = rt.loaded.drain(..).map(Some).collect();
            rt.loaded.extend(order.iter().filter_map(|&i| old[i].take()));
            let ids: Vec<&str> = rt.loaded.iter().map(|l| l.id.as_str()).collect();
            info!("{}: plugin order {ids:?}", self.label(key));
        }
        // 4. Ein/Aus angleichen.
        for (i, l) in rt.loaded.iter_mut().enumerate() {
            let on = want.iter().any(|s| s.id == l.id && s.on);
            if l.on != on {
                l.on = on;
                rt.chain.with(|c| c.set_on(i, on));
            }
        }
        self.fx.insert(key.to_string(), rt);
    }

    fn fx_info(&self, key: &str, slot: &Slot) -> FxInfo {
        let rt = self.fx.get(key);
        let status = if !self.installed.contains(&slot.id) {
            // Solange noch gesucht wird, kann es gleich auftauchen.
            if self.backend.plugin_scan().running {
                FxStatus::Loading
            } else {
                FxStatus::Missing
            }
        } else if rt.is_some_and(|rt| rt.failed.contains(&slot.id)) {
            FxStatus::Failed
        } else if let Some(l) = rt.and_then(|rt| rt.loaded.iter().find(|l| l.id == slot.id)) {
            if l.control.health().broken { FxStatus::Failed } else { FxStatus::Ok }
        } else {
            FxStatus::Loading
        };
        FxInfo { id: slot.id.clone(), name: slot.name.clone(), maker: slot.maker.clone(), on: slot.on, status }
    }

    /// Name einer App für das Protokoll.
    fn label(&self, key: &str) -> String {
        if key == MASTER_KEY {
            return "Master".to_string();
        }
        self.names.get(key).cloned().unwrap_or_else(|| fallback_name(key))
    }

    /// Plugins, die zu funktionieren aufhören (oder wieder gehen), ins Protokoll schreiben.
    fn watch_health(&mut self) {
        let mut notes = Vec::new();
        for (key, rt) in &mut self.fx {
            for l in &mut rt.loaded {
                let h = l.control.health();
                if h.broken != l.broken {
                    l.broken = h.broken;
                    notes.push((key.clone(), l.id.clone(), h));
                }
            }
        }
        for (key, id, h) in notes {
            let app = self.label(&key);
            if h.broken {
                warn!("{app}: plugin {id} does not work: {}", h.detail);
            } else {
                info!("{app}: plugin {id} works again");
            }
        }
        self.watch_access();
        self.watch_silence();
    }

    /// Schutz, falls macOS keinen Zugriff auf den Ton anderer Apps gibt (Erlaubnis
    /// „Nur Systemaudioaufnahme“ fehlt, etwa nach einem Update). Dann kommt an jeder
    /// Umleitung nur Stille an, ohne Fehler, und die App wäre stumm, weil macOS ihren
    /// eigenen Ton während der Umleitung abschaltet.
    ///
    /// Erkennung: Seit dem Start von VolMix kam an keiner Umleitung je Ton an, und eine
    /// App spielt seit dem Bau ihrer Umleitung [`SILENCE_NOTE`] lang nur Stille. Dann
    /// nimmt VolMix nur die Umleitung DIESER App zurück, damit sie hörbar bleibt. Alle
    /// anderen Apps behalten ihre Einstellung: Eine App, die nur Stille abspielt (etwa
    /// eine Webseite oder ein Sprachchat im Leerlauf), kann so nicht die Lautstärken
    /// und Stummschaltungen der anderen Apps abschalten. Stumm geschaltete Apps bleiben
    /// immer umgeleitet (ohne Zugriff sind sie ohnehin still, wie gewünscht).
    ///
    /// Der Hinweis mit dem Knopf zu den Systemeinstellungen erscheint erst, wenn zwei
    /// Apps betroffen sind oder der Nutzer an einer betroffenen App etwas geändert hat
    /// und wieder nur Stille ankam. Neu versucht wird, wenn der Nutzer an der App etwas
    /// ändert, sonst nach [`NO_ACCESS_RETRY`]. Sobald irgendwo Ton ankommt, ist alles
    /// wieder normal und die zurückgenommenen Apps werden wieder umgeleitet.
    fn watch_access(&mut self) {
        if self.taps.values().any(|t| t.heard() == Some(true)) {
            self.heard_ever = true;
            if self.no_access || !self.released.is_empty() {
                info!("sound arrives at a routing: access to the sound of other apps works");
            }
            self.released.clear();
            self.user_retried.clear();
            self.no_access = false;
            self.errors.remove(NO_ACCESS_KEY);
        }
        if self.heard_ever {
            return;
        }
        let stuck: Vec<String> = self
            .taps
            .iter()
            .filter(|(key, t)| {
                t.heard() == Some(false)
                    && t.silence().is_some_and(|d| d >= SILENCE_NOTE)
                    && self.store.get(key).gain() > 0.0
                    && self.groups.iter().any(|g| &g.key == *key && g.running_output)
            })
            .map(|(k, _)| k.clone())
            .collect();
        let now = self.backend.now();
        for key in stuck {
            warn!(
                "{}: routing never received sound although the app plays, routing off so the app stays audible (macOS may give no access to app sound: System Audio Recording)",
                self.label(&key)
            );
            self.taps.remove(&key);
            let tried = self.user_retried.remove(&key);
            self.released.insert(key, now);
            if tried || self.released.len() >= 2 {
                self.no_access = true;
            }
        }
        if self.no_access {
            self.errors.insert(NO_ACCESS_KEY.to_string(), crate::i18n::text("error.noAccess", &[]));
        }
    }

    /// Gibt macOS anscheinend keinen Zugriff auf den Ton anderer Apps?
    pub fn no_access(&self) -> bool {
        self.no_access
    }

    /// Ins Protokoll: Eine App spielt, aber an ihrer Umleitung kommt nur völlige Stille an
    /// (so verstummt sie, denn macOS schaltet ihren eigenen Ton während der Umleitung ab).
    fn watch_silence(&mut self) {
        self.silent.retain(|k| self.taps.contains_key(k));
        let mut changes = Vec::new();
        for (key, tap) in &self.taps {
            let playing = self.groups.iter().any(|g| &g.key == key && g.running_output);
            let quiet = tap.silence().filter(|_| playing);
            let flagged = self.silent.contains(key);
            match quiet {
                Some(d) if d >= SILENCE_NOTE && !flagged => changes.push((key.clone(), Some(d))),
                Some(d) if d < SILENCE_NOTE && flagged => changes.push((key.clone(), None)),
                None if flagged => changes.push((key.clone(), None)),
                _ => {}
            }
        }
        for (key, quiet) in changes {
            let app = self.label(&key);
            let playing = self.groups.iter().any(|g| g.key == key && g.running_output);
            match quiet {
                Some(d) => {
                    warn!("{app}: routing receives only silence for {} s while the app is playing", d.as_secs());
                    self.silent.insert(key);
                }
                None => {
                    info!("{app}: {}", if playing { "sound arrives at the routing again" } else { "stopped playing" });
                    self.silent.remove(&key);
                }
            }
        }
    }

    /// Zustand für den Fehlerbericht: Einstellungen und alle Apps, an denen VolMix etwas
    /// ändert (andere nur gezählt). Ohne Gerätenamen und -kennungen.
    pub fn diagnostics(&self) -> String {
        let yes = |b: bool| if b { "yes" } else { "no" };
        let fx = self.store.fx();
        let mut out = String::new();
        let _ = writeln!(out, "plugins found: {}, enabled: {}", self.plugins.len(), fx.enabled.len());
        let _ = writeln!(out, "remember plugins: {}, remember outputs: {}", yes(fx.remember), yes(self.store.remember_outputs()));
        let _ = writeln!(out, "output devices: {}, routings: {}", self.connected.len(), self.taps.len());
        let _ = writeln!(out, "sound arrived at a routing: {}, routings off for silence: {}, looks like no access: {}", yes(self.heard_ever), self.released.len(), yes(self.no_access));
        if let Some(e) = self.errors.get(OUTPUT_ERROR_KEY) {
            let _ = writeln!(out, "output error: {e}");
        }
        if let Some(app_fx) = fx.app(MASTER_KEY) {
            let _ = writeln!(out, "\n### Master ({MASTER_KEY})");
            match &self.master {
                Some(m) => {
                    let (left_out, joined) = (m.excluded().len(), self.bus.connected());
                    let running = yes(self.bus.is_live());
                    let _ = writeln!(out, "routing: on, running: {running}, processes left out: {left_out}, routed apps joined: {joined} {}", m.describe());
                }
                None => {
                    let _ = writeln!(out, "routing: off");
                }
            }
            if let Some(f) = self.failures.get(MASTER_KEY) {
                let _ = writeln!(out, "routing failures: {}", f.count);
            }
            if let Some(e) = self.errors.get(MASTER_KEY) {
                let _ = writeln!(out, "error: {e}");
            }
            self.describe_plugins(MASTER_KEY, app_fx, &mut out);
        }
        let mut quiet = 0;
        for g in &self.groups {
            let s = self.store.get(&g.key);
            let app_fx = fx.app(&g.key);
            let tap = self.taps.get(&g.key);
            let own = self.store.output(&g.key);
            if s.is_neutral() && app_fx.is_none() && tap.is_none() && own.is_none() && !self.errors.contains_key(&g.key) {
                quiet += 1;
                continue;
            }
            let _ = writeln!(out, "\n### {} ({})", self.label(&g.key), g.key);
            let own = own.map(|o| if self.connected.contains(&o.uid) { "connected" } else { "not connected" });
            let _ = writeln!(
                out,
                "volume {:.0} %, muted: {}, playing: {}, processes: {}, own output: {}, hidden: {}",
                s.volume * 100.0,
                yes(s.muted),
                yes(g.running_output),
                g.objects.len(),
                own.unwrap_or("none"),
                yes(self.store.is_hidden(&g.key)),
            );
            match tap {
                Some(t) => {
                    let _ = writeln!(out, "routing: on {}", t.describe());
                }
                None => {
                    let _ = writeln!(out, "routing: off");
                }
            }
            if let Some(f) = self.failures.get(&g.key) {
                let _ = writeln!(out, "routing failures: {}", f.count);
            }
            if let Some(e) = self.errors.get(&g.key) {
                let _ = writeln!(out, "error: {e}");
            }
            if let Some(app_fx) = app_fx {
                self.describe_plugins(&g.key, app_fx, &mut out);
            }
        }
        let _ = writeln!(out, "\nother apps (100 %, nothing changed): {quiet}");
        out
    }

    /// Teil des Fehlerberichts: die Plugins einer App oder des Masters.
    fn describe_plugins(&self, key: &str, app_fx: &AppFx, out: &mut String) {
        let yes = |b: bool| if b { "yes" } else { "no" };
        let rt = self.fx.get(key);
        if let Some(rt) = rt {
            let st = rt.chain.stats();
            let (rate, ready): (f64, Vec<bool>) = rt.chain.with(|c| (c.sample_rate(), (0..c.len()).map(|i| c.ready(i)).collect()));
            let _ = writeln!(
                out,
                "chain: {} loaded, {rate} Hz, buffers {}, with plugins {}, skipped while changing {}",
                rt.loaded.len(),
                st.calls,
                st.with_plugins,
                st.busy
            );
            for (i, l) in rt.loaded.iter().enumerate() {
                let h = l.control.health();
                let _ = writeln!(
                    out,
                    "  [{i}] {} on: {}, ready: {}, broken: {} {}",
                    l.id,
                    yes(l.on),
                    yes(ready.get(i).copied().unwrap_or(false)),
                    yes(h.broken),
                    h.detail
                );
            }
        }
        let _ = writeln!(out, "plugins (list open: {}):", yes(app_fx.open));
        for slot in &app_fx.chain {
            let info = self.fx_info(key, slot);
            let _ = writeln!(out, "  - {} ({}) {} on: {}, status: {:?}", slot.name, slot.maker, slot.id, yes(slot.on), info.status);
        }
    }

    /// Die Plugin-Kette einer App, falls sie eine hat (für Tests).
    pub fn chain(&self, key: &str) -> Option<&Arc<SharedChain>> {
        self.fx.get(key).map(|rt| &rt.chain)
    }

    /// Kennungen der geladenen Plugins einer App, in Ketten-Reihenfolge (für Tests).
    pub fn loaded_plugins(&self, key: &str) -> Vec<&str> {
        self.fx.get(key).map(|rt| rt.loaded.iter().map(|l| l.id.as_str()).collect()).unwrap_or_default()
    }

    /// Kennt der Mixer das Plugin (aus der letzten Suche)? Für Tests.
    pub fn knows_plugin(&self, id: &str) -> bool {
        self.installed.contains(id)
    }

    /// Alle geladenen Plugins zusammen (für Tests: darf nicht lecken).
    pub fn loaded_plugin_count(&self) -> usize {
        self.fx.values().map(|rt| rt.loaded.len()).sum()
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
    /// ausgeblendete) oder die durch Plugins läuft? Dann wäre ein Neustart von VolMix kurz laut zu hören.
    pub fn busy(&self) -> bool {
        self.groups.iter().any(|g| g.running_output && (self.master.is_some() || self.taps.contains_key(&g.key)))
    }

    /// Die Umleitung am Master, falls sie gerade steht (für Tests).
    pub fn master(&self) -> Option<&B::Master> {
        self.master.as_ref()
    }

    pub fn bus(&self) -> &Bus {
        &self.bus
    }

    pub fn tap_count(&self) -> usize {
        self.taps.len()
    }

    /// Größe der inneren Merklisten (für Tests: darf nicht endlos wachsen).
    pub fn memory_footprint(&self) -> usize {
        let most = self.names.len().max(self.icons.len()).max(self.seen_playing.len()).max(self.failures.len());
        most.max(self.fx.len())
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
    fn muting_a_game_started_by_a_launcher_mutes_its_sound() {
        // Der Launcher (10) startet per Skript (11) das Spiel-Fenster (12) und den
        // Ton-Prozess (13); macOS rechnet beide dem Launcher zu.
        let mut b = FakeBackend::new();
        b.add_app(10, Some("com.example.launcher"), true, "Launcher");
        b.add_app(12, Some("com.example.launcher.game.Racing"), true, "Racing");
        let sound = b.add_proc(13, 10, "", true);
        b.parents.extend([(11, 10), (12, 11), (13, 11)]);
        let mut m = mixer(b);

        let apps = m.apps();
        let racing = apps.iter().find(|a| a.key == "com.example.launcher.game.Racing").unwrap();
        assert!(racing.playing);
        m.set_muted("com.example.launcher.game.Racing", true);
        let t = m.tap("com.example.launcher.game.Racing").expect("Tap für das Spiel");
        assert_eq!(t.gain(), 0.0);
        assert_eq!(t.objects(), [sound]);
        assert!(m.tap("com.example.launcher").is_none());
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
    fn plugin_health_and_report() {
        use crate::fake::PLUGINS;
        let (eq, verb) = (PLUGINS[0].0, PLUGINS[1].0);
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        b.add_app(11, Some("quiet.app"), true, "Quiet");
        b.add_proc(11, 11, "quiet.app", true);
        let mut m = mixer(b);
        assert!(m.add_plugin("a.app", eq) && m.add_plugin("a.app", verb));
        m.set_plugin_on("a.app", verb, false);
        let status = |m: &Mixer<FakeBackend>| m.apps().iter().find(|a| a.key == "a.app").unwrap().fx.iter().map(|f| f.status).collect::<Vec<_>>();
        assert_eq!(status(&m), [FxStatus::Ok, FxStatus::Ok]);
        // Meldet ein geladenes Plugin, dass es nicht funktioniert: „kaputt“ anzeigen
        m.backend().sick_plugins.lock().unwrap().insert(eq.to_string());
        m.refresh();
        assert_eq!(status(&m), [FxStatus::Failed, FxStatus::Ok]);
        let report = m.diagnostics();
        assert!(report.contains("plugins found: 3, enabled: 0\nremember plugins: yes, remember outputs: yes\n"), "{report}");
        assert!(report.contains("\n### A (a.app)\nvolume 100 %, muted: no, playing: yes, processes: 1, own output: none, hidden: no\n"));
        assert!(report.contains("routing: on (fake, 48000 Hz)\nchain: 2 loaded, 48000 Hz, buffers 0, with plugins 0, skipped while changing 0\n"));
        assert!(report.contains(&format!("  [0] {eq} on: yes, ready: yes, broken: yes render error -1\n")));
        assert!(report.contains(&format!("  [1] {verb} on: no, ready: yes, broken: no fine\n")));
        assert!(report.contains(&format!("plugins (list open: yes):\n  - EQ (Fake Audio) {eq} on: yes, status: Failed\n")));
        assert!(!report.contains("Quiet") && report.ends_with("other apps (100 %, nothing changed): 1\n"), "{report}");
        // Wieder heil
        m.backend().sick_plugins.lock().unwrap().clear();
        m.refresh();
        assert_eq!(status(&m), [FxStatus::Ok, FxStatus::Ok]);
        // Eigenes Gerät, stumm, Fehler beim Umleiten: steht im Bericht
        m.backend_mut().devices.push("Kopfhörer".into());
        m.refresh();
        m.set_output("quiet.app", Some(Output { uid: "Kopfhörer".into(), name: "Kopfhörer".into() }));
        assert!(m.diagnostics().contains("own output: connected"));
        m.backend_mut().devices.clear();
        m.backend_mut().failing.insert("quiet.app".into());
        m.set_muted("quiet.app", true);
        let report = m.diagnostics();
        assert!(report.contains("### Quiet (quiet.app)\nvolume 100 %, muted: yes, playing: yes, processes: 1, own output: not connected, hidden: no\nrouting: off\nrouting failures: 1\nerror: "), "{report}");
    }

    #[test]
    fn plugins_per_app() {
        use crate::fake::PLUGINS;
        let (eq, verb, delay) = (PLUGINS[0].0, PLUGINS[1].0, PLUGINS[2].0);
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        let mut m = mixer(b);

        // Einstellungen: alle gefundenen, nach Hersteller sortiert, keins aktiviert
        let list = m.plugins(false);
        assert!(list.remember);
        let makers: Vec<&str> = list.plugins.iter().map(|p| p.maker.as_str()).collect();
        assert_eq!(makers, ["Fake Audio", "Fake Audio", "Other"]);
        assert!(list.plugins.iter().all(|p| !p.enabled));
        m.set_plugin_enabled(eq, true);
        assert!(m.plugins(false).plugins.iter().any(|p| p.id == eq && p.enabled));

        // Hinzufügen: sofort geladen, Liste aufgeklappt, Umleitung trotz 100 %
        assert!(m.add_plugin("a.app", eq));
        assert!(!m.add_plugin("a.app", eq), "schon drin");
        assert!(!m.add_plugin("a.app", "au:aufx:none:none"), "nicht installiert");
        assert!(!m.add_plugin("", eq));
        let a = &m.apps()[0];
        assert!(a.fx_open);
        assert_eq!(a.fx.len(), 1);
        assert_eq!((a.fx[0].name.as_str(), a.fx[0].on, a.fx[0].status), ("EQ", true, FxStatus::Ok));
        let t = m.tap("a.app").expect("Umleitung für das Plugin");
        assert_eq!(t.render(&[0.5, -0.5]), [0.25, -0.25]);
        // Zweites Plugin: läuft dahinter
        assert!(m.add_plugin("a.app", delay));
        assert_eq!(m.loaded_plugins("a.app"), [eq, delay]);
        assert_eq!(m.tap("a.app").unwrap().render(&[0.5, -0.5]), [0.5, -0.5]);
        m.set_volume("a.app", 0.5);
        assert_eq!(m.tap("a.app").unwrap().render(&[1.0, 1.0]), [0.25, 0.25]);
        m.set_volume("a.app", 1.0);

        // Ausschalten: Ton geht vorbei; alle aus bei 100 %: keine Umleitung mehr
        m.set_plugin_on("a.app", delay, false);
        assert_eq!(m.tap("a.app").unwrap().render(&[0.5, -0.5]), [0.25, -0.25]);
        m.set_plugin_on("a.app", eq, false);
        assert!(m.tap("a.app").is_none());
        assert_eq!(m.loaded_plugins("a.app").len(), 2, "bleiben geladen, Fenster geht weiter");
        m.set_plugin_on("a.app", eq, true);
        assert!(m.tap("a.app").is_some());

        // Zuklappen wird gemerkt; Fenster öffnen mit Plugin- und App-Namen
        m.set_plugins_open("a.app", false);
        assert!(!m.apps()[0].fx_open);
        assert!(m.open_plugin("a.app", eq).is_ok());
        assert_eq!(m.backend().windows.lock().unwrap().as_slice(), ["EQ – A"]);
        assert!(m.open_plugin("a.app", "au:aufx:none:none").is_err());
        assert!(m.open_plugin("b.app", eq).is_err());

        // Einstellungen werden regelmäßig gesichert
        m.backend().tweaks.store(3, std::sync::atomic::Ordering::Relaxed);
        m.backend_mut().advance(SAVE_STATES_EVERY);
        m.refresh();
        let state = |m: &Mixer<FakeBackend>, id: &str| {
            m.store().fx().app("a.app").and_then(|a| a.chain.iter().find(|s| s.id == id)).and_then(|s| s.state.clone())
        };
        assert_eq!(state(&m, eq).as_deref(), Some("au:aufx:eqlz:fake#3"));
        // … und beim Beenden der App; beim nächsten Start kommen sie wieder mit
        m.backend().tweaks.store(4, std::sync::atomic::Ordering::Relaxed);
        m.backend_mut().remove_app(10);
        m.refresh();
        assert_eq!(m.loaded_plugin_count(), 0);
        assert_eq!(m.backend().live_plugins(), 0);
        assert_eq!(state(&m, eq).as_deref(), Some("au:aufx:eqlz:fake#4"));
        m.backend_mut().loads.clear();
        m.backend_mut().add_app(10, Some("a.app"), true, "A");
        m.backend_mut().add_proc(10, 10, "a.app", true);
        m.refresh();
        assert_eq!(m.backend().loads[0], (eq.to_string(), Some("au:aufx:eqlz:fake#4".to_string())));
        assert_eq!(m.loaded_plugins("a.app"), [eq, delay]);

        // Kaputtes Plugin: „Failed“, kein neuer Versuch bei jedem Durchgang
        m.backend_mut().broken_plugins.insert(verb.to_string());
        assert!(m.add_plugin("a.app", verb));
        assert_eq!(m.apps()[0].fx[2].status, FxStatus::Failed);
        let loads = m.backend().loads.len();
        m.refresh();
        m.refresh();
        assert_eq!(m.backend().loads.len(), loads);
        // Der Nutzer versucht es erneut (Einschalten oder Fenster): neuer Versuch
        m.backend_mut().broken_plugins.clear();
        m.set_plugin_on("a.app", verb, true);
        assert_eq!(m.loaded_plugins("a.app"), [eq, delay, verb]);

        // Deinstalliert: „Missing“, entladen, Einstellungen vorher gesichert
        m.backend().tweaks.store(5, std::sync::atomic::Ordering::Relaxed);
        m.backend_mut().plugins.retain(|p| p.id != delay);
        m.plugins(true);
        assert_eq!(m.loaded_plugins("a.app"), [eq, verb]);
        assert_eq!(m.apps()[0].fx[1].status, FxStatus::Missing);
        assert_eq!(state(&m, delay).as_deref(), Some("au:aufx:dely:othr#5"));
        // Wieder da: an seiner alten Stelle in der Kette
        m.backend_mut().plugins = FakeBackend::new().plugins;
        m.plugins(true);
        assert_eq!(m.loaded_plugins("a.app"), [eq, delay, verb]);

        // Entfernen: entladen und aus der Liste
        m.remove_plugin("a.app", delay);
        assert_eq!(m.loaded_plugins("a.app"), [eq, verb]);
        assert_eq!(m.apps()[0].fx.len(), 2);
        m.remove_plugin("a.app", eq);
        m.remove_plugin("a.app", verb);
        assert!(m.apps()[0].fx.is_empty() && m.tap("a.app").is_none());
        assert_eq!(m.backend().live_plugins(), 0);

        // Ohne „merken“: nur solange die App läuft
        m.set_remember_plugins(false);
        assert!(!m.plugins(false).remember);
        assert!(!m.add_plugin("b.app", eq), "läuft nicht");
        assert!(m.add_plugin("a.app", eq));
        m.backend_mut().remove_app(10);
        m.refresh();
        assert!(m.store().fx().app("a.app").is_none());
        m.set_remember_plugins(true);
        assert!(m.add_plugin("b.app", eq), "mit „merken“ auch für Apps, die gerade nicht laufen");
        assert_eq!(m.loaded_plugin_count(), 0, "geladen wird erst, wenn sie läuft");

        // Beenden: Einstellungen sichern, alles entladen
        m.backend_mut().add_app(20, Some("b.app"), true, "B");
        m.refresh();
        assert_eq!(m.loaded_plugins("b.app"), [eq]);
        m.backend().tweaks.store(9, std::sync::atomic::Ordering::Relaxed);
        m.shutdown();
        assert_eq!(m.backend().live_plugins(), 0);
        let saved = m.store().fx().app("b.app").unwrap().chain[0].state.clone();
        assert_eq!(saved.as_deref(), Some("au:aufx:eqlz:fake#9"));
    }

    #[test]
    fn silence_at_routing_is_noted() {
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        let mut m = mixer(b);
        m.set_volume("a.app", 0.5);
        let quiet = |m: &Mixer<FakeBackend>, d: Duration| m.tap("a.app").expect("Umleitung").set_silence(d);

        // Kurze Stille (Pause im Lied): nichts. Lange Stille, während die App spielt: notiert, einmal.
        quiet(&m, Duration::from_secs(2));
        m.refresh();
        assert!(m.silent.is_empty());
        quiet(&m, SILENCE_NOTE);
        m.refresh();
        assert!(m.silent.contains("a.app"));
        m.refresh();
        assert_eq!(m.silent.len(), 1);
        // Ton kommt wieder an
        quiet(&m, Duration::ZERO);
        m.refresh();
        assert!(m.silent.is_empty());
        // Die App hört auf zu spielen: keine Stille mehr, die auffällt
        quiet(&m, Duration::from_secs(60));
        m.refresh();
        assert!(m.silent.contains("a.app"));
        m.backend_mut().set_playing(10, false);
        m.refresh();
        assert!(m.silent.is_empty());
        // Umleitung weg (100 %): vergessen
        m.backend_mut().set_playing(10, true);
        m.refresh();
        assert!(m.silent.contains("a.app"));
        m.set_volume("a.app", 1.0);
        m.refresh();
        assert!(m.tap("a.app").is_none() && m.silent.is_empty());
    }

    #[test]
    fn without_access_apps_stay_audible() {
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        b.add_app(20, Some("b.app"), true, "B");
        b.add_proc(20, 20, "b.app", false);
        b.set_no_access(true);
        let mut m = mixer(b);
        m.set_volume("a.app", 0.5);
        m.set_volume("b.app", 0.3);
        assert_eq!(m.tap_count(), 2);
        let quiet = |m: &Mixer<FakeBackend>, k: &str, d: Duration| m.tap(k).expect("Umleitung").set_silence(d);

        // Kurz still: noch nichts
        quiet(&m, "a.app", Duration::from_secs(2));
        m.refresh();
        assert!(!m.no_access() && m.tap_count() == 2);
        // Lange nur Stille, obwohl A spielt: nur die Umleitung von A weg, noch kein Hinweis
        quiet(&m, "a.app", SILENCE_NOTE);
        m.refresh();
        assert!(m.tap("a.app").is_none() && m.tap("b.app").is_some());
        assert!(!m.no_access() && m.error().is_none(), "{:?}", m.error());
        // Von selbst kein neuer Versuch für A, erst nach NO_ACCESS_RETRY
        m.backend_mut().advance(Duration::from_secs(60));
        m.refresh();
        assert!(m.tap("a.app").is_none());
        // Jetzt spielt auch B, und auch dort kommt nur Stille an: zweite App, Hinweis da
        m.backend_mut().set_playing(20, true);
        quiet(&m, "b.app", SILENCE_NOTE);
        m.refresh();
        assert_eq!(m.tap_count(), 0);
        assert!(m.no_access());
        assert!(m.error().is_some_and(|e| e.contains("System")), "{:?}", m.error());
        m.backend_mut().advance(NO_ACCESS_RETRY);
        m.refresh();
        assert_eq!(m.tap_count(), 2);
        quiet(&m, "a.app", SILENCE_NOTE);
        quiet(&m, "b.app", SILENCE_NOTE);
        m.refresh();
        assert_eq!(m.tap_count(), 0);

        // Der Nutzer erlaubt es und bewegt einen Regler: sofort neuer Versuch, Ton kommt an
        m.backend_mut().set_no_access(false);
        m.set_volume("a.app", 0.4);
        assert!(m.tap("a.app").is_some());
        m.refresh();
        assert!(!m.no_access() && m.error().is_none());
        // B kommt gleich wieder dazu, ohne auf NO_ACCESS_RETRY zu warten
        m.refresh();
        assert_eq!(m.tap_count(), 2);
        // Kam einmal Ton an, gilt Stille nicht mehr als fehlender Zugriff (Pause, Fehler von macOS)
        m.tap("b.app").unwrap().set_heard(false);
        m.tap("b.app").unwrap().set_silence(Duration::from_secs(60));
        m.refresh();
        assert!(!m.no_access() && m.tap_count() == 2);
    }

    #[test]
    fn without_access_hint_after_user_retry() {
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        b.set_no_access(true);
        let mut m = mixer(b);
        m.set_volume("a.app", 0.5);
        m.tap("a.app").unwrap().set_silence(SILENCE_NOTE);
        m.refresh();
        assert!(m.tap("a.app").is_none() && !m.no_access());
        // Der Nutzer bewegt den Regler: neuer Versuch, wieder nur Stille, jetzt mit Hinweis
        m.set_volume("a.app", 0.4);
        assert!(m.tap("a.app").is_some());
        m.tap("a.app").unwrap().set_silence(SILENCE_NOTE);
        m.refresh();
        assert!(m.tap("a.app").is_none() && m.no_access());
        assert!(m.error().is_some_and(|e| e.contains("System")), "{:?}", m.error());
    }

    /// Red-Team (15.12.): Zugriff ist da, aber eine App spielt nur digitale Stille (etwa
    /// eine Webseite mit stillem Ton). Das darf die Einstellungen der anderen Apps nicht
    /// abschalten, vor allem keine Stummschaltung.
    #[test]
    fn silent_player_keeps_other_apps_settings() {
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        b.add_app(20, Some("b.app"), true, "B");
        b.add_proc(20, 20, "b.app", false);
        b.add_app(30, Some("c.app"), true, "C");
        b.add_proc(30, 30, "c.app", true);
        let mut m = mixer(b);
        m.set_volume("a.app", 0.5);
        m.set_muted("b.app", true);
        m.set_muted("c.app", true);
        assert_eq!(m.tap_count(), 3);
        for k in ["a.app", "b.app", "c.app"] {
            m.tap(k).unwrap().set_heard(false);
        }
        // A und die stumm geschaltete C spielen nur Stille, B ist leise
        m.tap("a.app").unwrap().set_silence(SILENCE_NOTE);
        m.tap("c.app").unwrap().set_silence(SILENCE_NOTE);
        m.refresh();
        assert!(m.tap("a.app").is_none(), "nur A wird zurückgenommen");
        assert!(m.tap("b.app").is_some(), "B bleibt stumm");
        assert!(m.tap("c.app").is_some(), "stumm geschaltete Apps bleiben immer umgeleitet");
        assert!(!m.no_access());
        // Sobald an irgendeiner Umleitung Ton ankommt, bekommt A seine Einstellung zurück
        m.tap("b.app").unwrap().set_heard(true);
        m.refresh();
        m.refresh();
        assert!(m.tap("a.app").is_some() && m.tap_count() == 3);
    }

    #[test]
    fn silence_without_playing_is_not_missing_access() {
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", false);
        b.set_no_access(true);
        let mut m = mixer(b);
        m.set_volume("a.app", 0.5);
        m.tap("a.app").unwrap().set_silence(Duration::from_secs(60));
        m.refresh();
        assert!(!m.no_access() && m.tap_count() == 1);
    }

    #[test]
    fn plugin_search_in_background_and_folders() {
        let clap = "clap:org.example.wide";
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        b.slow_scan = true;
        // Gemerkt: ein CLAP-Plugin, das die Suche erst noch finden muss
        let mut store = Store::open(None);
        let slot = Slot {
            id: clap.into(),
            name: "Wide".into(),
            maker: "Example".into(),
            on: true,
            state: None,
        };
        store.update_fx(|c| {
            c.set_app(
                "a.app",
                crate::fx::AppFx {
                    open: true,
                    chain: vec![slot],
                },
            ) | c.add_folder("/Volumes/Studio/Plugins")
        });
        let mut m = Mixer::new(b, store, OWN_PID, OWN_BUNDLE);
        assert_eq!(
            m.backend().scans,
            [vec!["/Volumes/Studio/Plugins".to_string()]],
            "Suche beim Start, mit eigenem Ordner"
        );
        // Solange gesucht wird: „wird geladen“ statt „fehlt“
        assert!(m.plugin_scan().running && m.plugins(false).scanning);
        assert_eq!(m.apps()[0].fx[0].status, FxStatus::Loading);
        assert!(m.loaded_plugins("a.app").is_empty());
        // Gefunden: beim nächsten Durchgang geladen, die Liste zeigt es
        let before = m.plugin_scan().version;
        m.backend_mut().plugins.push(PluginInfo {
            id: clap.into(),
            name: "Wide".into(),
            maker: "Example".into(),
        });
        m.backend_mut().finish_scan();
        m.refresh();
        assert!(m.plugin_scan().version > before && !m.plugin_scan().running);
        assert_eq!(m.loaded_plugins("a.app"), [clap]);
        assert_eq!(m.apps()[0].fx[0].status, FxStatus::Ok);
        assert!(m.plugins(false).plugins.iter().any(|p| p.id == clap));

        // Ordner: Standard zuerst, dann die eigenen; Hinzufügen und Entfernen sucht neu
        let list = m.plugins(false);
        assert!(
            list.folders[0].standard
                && list.folders[0].paths.len() == 4
                && list.folders[0].path.is_empty()
        );
        assert_eq!(list.folders[1].path, "/Volumes/Studio/Plugins");
        assert!(!list.folders[1].standard);
        m.backend_mut().slow_scan = false;
        assert!(m.add_plugin_folder("/Users/someone/Music/Plugins/"));
        assert!(
            !m.add_plugin_folder("/Users/someone/Music/Plugins"),
            "schon da"
        );
        assert!(!m.add_plugin_folder("Music"), "kein ganzer Pfad");
        assert_eq!(
            m.backend().scans.last().unwrap(),
            &["/Volumes/Studio/Plugins", "/Users/someone/Music/Plugins"]
        );
        let scans = m.backend().scans.len();
        m.remove_plugin_folder("/Volumes/Studio/Plugins");
        m.remove_plugin_folder("/nicht/da");
        assert_eq!(m.backend().scans.len(), scans + 1, "nur eine neue Suche");
        assert_eq!(
            m.backend().scans.last().unwrap(),
            &["/Users/someone/Music/Plugins"]
        );
        // Weg nach der Suche: fehlt
        m.backend_mut().plugins.retain(|p| p.id != clap);
        m.plugins(true);
        assert_eq!(m.apps()[0].fx[0].status, FxStatus::Missing);
        assert!(m.loaded_plugins("a.app").is_empty());
    }

    #[test]
    fn move_plugins() {
        use crate::fake::PLUGINS;
        let (eq, verb, delay) = (PLUGINS[0].0, PLUGINS[1].0, PLUGINS[2].0);
        let mut b = FakeBackend::new();
        b.add_app(10, Some("a.app"), true, "A");
        b.add_proc(10, 10, "a.app", true);
        let mut m = mixer(b);
        for id in [eq, verb, delay] {
            assert!(m.add_plugin("a.app", id));
        }
        m.set_plugin_on("a.app", verb, false);
        let loads = m.backend().loads.len();
        let shown = |m: &Mixer<FakeBackend>| m.apps()[0].fx.iter().map(|f| (f.id.clone(), f.on)).collect::<Vec<_>>();

        // Nach hinten, nach vorn, über das Ende hinaus: Liste, Kette und Ein/Aus wandern mit
        m.move_plugin("a.app", eq, 2);
        assert_eq!(m.loaded_plugins("a.app"), [verb, delay, eq]);
        assert_eq!(shown(&m), [(verb.into(), false), (delay.into(), true), (eq.into(), true)]);
        m.move_plugin("a.app", delay, 0);
        assert_eq!(m.loaded_plugins("a.app"), [delay, verb, eq]);
        m.move_plugin("a.app", delay, 99);
        assert_eq!(m.loaded_plugins("a.app"), [verb, eq, delay]);
        let ids: Vec<&str> = m.store().fx().app("a.app").unwrap().chain.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, [verb, eq, delay], "gespeichert");
        assert_eq!(m.backend().loads.len(), loads, "nichts neu geladen");
        let t = m.tap("a.app").expect("Umleitung bleibt");
        assert_eq!(t.render(&[0.5, -0.5]), [0.5, -0.5], "EQ und Delay an, Hall aus");

        // Gleiche Stelle, unbekannt, fremde App: nichts passiert
        m.move_plugin("a.app", verb, 0);
        m.move_plugin("a.app", "au:aufx:none:none", 1);
        m.move_plugin("b.app", eq, 0);
        assert_eq!(m.loaded_plugins("a.app"), [verb, eq, delay]);

        // App läuft nicht: nur die Liste; beim nächsten Start in neuer Reihenfolge geladen
        m.backend_mut().remove_app(10);
        m.refresh();
        m.move_plugin("a.app", delay, 0);
        m.backend_mut().add_app(10, Some("a.app"), true, "A");
        m.backend_mut().add_proc(10, 10, "a.app", true);
        m.refresh();
        assert_eq!(m.loaded_plugins("a.app"), [delay, verb], "höchstens zwei je Durchgang");
        m.refresh();
        assert_eq!(m.loaded_plugins("a.app"), [delay, verb, eq]);
    }

    #[test]
    fn plugins_load_gradually_at_start() {
        use crate::fake::PLUGINS;
        let mut store = Store::open(None);
        let mut b = FakeBackend::new();
        for (i, key) in ["a.app", "b.app", "c.app"].into_iter().enumerate() {
            let pid = 10 + i as i32;
            b.add_app(pid, Some(key), true, key);
            b.add_proc(pid, pid, key, true);
            let chain = PLUGINS.iter().map(|p| Slot { id: p.0.into(), name: p.1.into(), maker: p.2.into(), on: true, state: None }).collect();
            store.update_fx(|c| c.set_app(key, crate::fx::AppFx { open: false, chain }));
        }
        let mut m = Mixer::new(b, store, OWN_PID, OWN_BUNDLE);
        assert_eq!(m.loaded_plugin_count(), 0, "nicht schon beim Erstellen (Haupt-Thread)");
        assert!(m.apps().iter().flat_map(|a| a.fx.iter()).all(|f| f.status == FxStatus::Loading));
        m.refresh();
        assert_eq!(m.loaded_plugin_count(), MAX_NEW_LOADS_PER_REFRESH);
        for _ in 0..5 {
            m.refresh();
        }
        assert_eq!(m.loaded_plugin_count(), 9);
        assert!(m.apps().iter().flat_map(|a| a.fx.iter()).all(|f| f.status == FxStatus::Ok));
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

    // ---------- Plugins am Master ----------

    const EQ: &str = "au:aufx:eqlz:fake"; // × 0,5
    const VERB: &str = "au:aufx:verb:fake"; // × 0,25
    const SPOTIFY: &str = "com.spotify.client";
    const DISCORD: &str = "com.hnc.Discord";

    /// Spotify und Discord spielen; gibt ihre Prozess-Objekte mit zurück.
    fn two_playing() -> (Mixer<FakeBackend>, u32, u32) {
        let mut b = FakeBackend::new();
        b.add_app(10, Some(SPOTIFY), true, "Spotify");
        b.add_app(20, Some(DISCORD), true, "Discord");
        let s = b.add_proc(10, 10, SPOTIFY, true);
        let d = b.add_proc(20, 20, DISCORD, true);
        (mixer(b), s, d)
    }

    fn pass(m: &mut Mixer<FakeBackend>, secs: u64) {
        m.backend_mut().advance(Duration::from_secs(secs));
        m.refresh();
    }

    /// Core Audio ruft die Umleitung am Master auf (ein Puffer mit dem Ton aller Apps ohne
    /// eigene Umleitung).
    fn play(m: &Mixer<FakeBackend>, x: f32) -> f32 {
        m.master().expect("keine Umleitung am Master").render(&[x; 8])[0]
    }

    #[test]
    fn master_plugins_act_on_everything() {
        let (mut m, spotify, _) = two_playing();
        assert_eq!(m.master_fx(), MasterFx { key: MASTER_KEY.into(), fx: vec![], fx_open: false });
        assert!(m.master().is_none() && !m.busy());

        assert!(m.add_plugin(MASTER_KEY, EQ));
        let fx = m.master_fx();
        assert_eq!((fx.fx.len(), fx.fx[0].status, fx.fx_open), (1, FxStatus::Ok, true));
        // Keine App braucht dafür eine eigene Umleitung.
        assert_eq!((m.tap_count(), m.master().unwrap().excluded().len()), (0, 0));
        assert!((play(&m, 0.8) - 0.4).abs() < 1e-6);
        assert!(m.busy(), "ein Neustart wäre zu hören");

        // Spotify leiser: Es bekommt eine eigene Umleitung, der Master lässt es aus und
        // bekommt den fertigen Ton von dort.
        m.set_volume(SPOTIFY, 0.5);
        assert_eq!(m.master().unwrap().excluded(), [spotify]);
        let feed = m.tap(SPOTIFY).unwrap().feed().clone();
        assert!(feed.active());
        for _ in 0..2 {
            let out = m.tap(SPOTIFY).unwrap().render(&[0.4; 8]);
            assert!(feed.push([(&out[..], 2)], crate::dsp::Route { out_l: 0, out_r: 1 }));
        }
        let gain = m.tap(SPOTIFY).unwrap().gain();
        assert!(gain > 0.0 && gain < 1.0);
        assert!((play(&m, 0.6) - (0.6 + 0.4 * gain) * 0.5).abs() < 1e-6);

        // Wieder auf 100 %: zurück in den gemeinsamen Ton.
        m.set_volume(SPOTIFY, 1.0);
        assert!(m.master().unwrap().excluded().is_empty() && !feed.is_on());

        // Aus und entfernen: alles wie vorher.
        m.set_plugin_on(MASTER_KEY, EQ, false);
        assert!(m.master().is_none());
        m.set_plugin_on(MASTER_KEY, EQ, true);
        assert!(m.master().is_some());
        m.remove_plugin(MASTER_KEY, EQ);
        assert!(m.master().is_none() && m.master_fx().fx.is_empty());
        assert_eq!(m.backend().live_plugins(), 0);
    }

    #[test]
    fn app_plugins_come_before_master_plugins() {
        let (mut m, spotify, _) = two_playing();
        assert!(m.add_plugin(SPOTIFY, VERB));
        assert!(m.add_plugin(MASTER_KEY, VERB));
        assert_eq!(m.master().unwrap().excluded(), [spotify]);
        let t = m.tap(SPOTIFY).unwrap();
        for _ in 0..2 {
            assert!(t.feed().push([(&t.render(&[0.8; 8])[..], 2)], crate::dsp::Route { out_l: 0, out_r: 1 }));
        }
        assert!((play(&m, 0.0) - 0.8 * 0.25 * 0.25).abs() < 1e-6);
        // Eigene Einstellungen und Fenster je Stelle
        m.open_plugin(MASTER_KEY, VERB).unwrap();
        m.open_plugin(SPOTIFY, VERB).unwrap();
        let titles = m.backend().windows.lock().unwrap().clone();
        assert!(titles[0].starts_with("Hall – ") && !titles[0].contains("volmix"), "{titles:?}");
        assert_eq!(titles[1], "Hall – Spotify");
        let report = m.diagnostics();
        assert!(report.contains("### Master") && report.contains("routed apps joined: 1"), "{report}");
    }

    #[test]
    fn other_devices_do_not_pass_the_master() {
        let (mut m, spotify, discord) = two_playing();
        m.backend_mut().devices = vec!["Kopfhörer".into()];
        // Discord spielt von sich aus auf einem anderen Gerät, Spotify über VolMix.
        m.backend_mut().elsewhere = vec![discord];
        m.set_volume(SPOTIFY, 0.5);
        m.set_output(SPOTIFY, Some(Output { uid: "Kopfhörer".into(), name: "K".into() }));
        assert!(m.add_plugin(MASTER_KEY, EQ));
        assert_eq!(m.master().unwrap().excluded(), [spotify, discord]);
        assert!(!m.tap(SPOTIFY).unwrap().feed().is_on());
        // Wird der Kopfhörer zur Systemausgabe, zieht der Master um und Spotify gehört dazu.
        m.backend_mut().output_uid = "Kopfhörer".into();
        m.backend_mut().elsewhere.clear();
        m.refresh();
        assert_eq!(m.master().unwrap().output_uid(), "Kopfhörer");
        assert!(m.tap(SPOTIFY).unwrap().feed().is_on());
        // Kein Ausgabegerät: nichts zu tun.
        m.backend_mut().output_uid.clear();
        m.refresh();
        assert!(m.master().is_none());
    }

    #[test]
    fn the_master_rests_when_nothing_plays() {
        let (mut m, ..) = two_playing();
        assert!(m.add_plugin(MASTER_KEY, EQ));
        play(&m, 0.1);
        m.backend_mut().set_playing(10, false);
        m.backend_mut().set_playing(20, false);
        pass(&mut m, 1);
        assert_eq!(m.master().unwrap().rests, 0, "nicht gleich in der ersten Pause");
        pass(&mut m, 31);
        pass(&mut m, 60);
        assert_eq!(m.master().unwrap().rests, 1);
        assert!(!m.bus().is_live() && !m.busy());
        // Der nächste Ton weckt sie, ohne dass etwas neu gebaut wird.
        m.backend_mut().set_playing(20, true);
        play(&m, 0.1);
        pass(&mut m, 1);
        assert_eq!((m.master().unwrap().rests, m.backend().attempts_for(MASTER_KEY)), (1, 1));
        // Ruht sie, und eine App mit eigener Umleitung kommt dazu, läuft sie sofort los.
        m.backend_mut().set_playing(20, false);
        pass(&mut m, 31);
        pass(&mut m, 31);
        assert!(!m.bus().is_live());
        m.set_volume(SPOTIFY, 0.5);
        assert!(m.bus().is_live() && m.tap(SPOTIFY).unwrap().feed().active());
        assert_eq!(m.backend().attempts_for(MASTER_KEY), 2);
        pass(&mut m, 60);
        assert!(m.bus().is_live(), "mit einer Umleitung ruht sie nicht");
    }

    #[test]
    fn a_master_that_does_not_start_lets_the_sound_pass() {
        let (mut m, ..) = two_playing();
        // Sie wartet auf den ersten Ton und verpasst ihn: neu, ohne Warten.
        assert!(m.add_plugin(MASTER_KEY, EQ));
        assert!(!m.bus().is_live());
        pass(&mut m, 1);
        pass(&mut m, 3);
        assert!(m.master().is_some() && m.bus().is_live());
        assert_eq!(m.backend().attempts_for(MASTER_KEY), 2);
        // Kommt sie gar nicht in Gang, wird sie abgebaut (der Ton geht direkt weiter), mit
        // immer längeren Pausen zwischen den Versuchen.
        m.remove_plugin(MASTER_KEY, EQ);
        m.backend_mut().dead_master = true;
        assert!(m.add_plugin(MASTER_KEY, EQ));
        let before = m.backend().attempts_for(MASTER_KEY);
        for _ in 0..120 {
            pass(&mut m, 1);
        }
        let tries = m.backend().attempts_for(MASTER_KEY) - before;
        assert!((2..=8).contains(&tries), "{tries} Versuche");
        assert!(m.error().is_some() && m.is_failing(MASTER_KEY));
        // Geht es wieder, verschwindet die Meldung.
        m.backend_mut().dead_master = false;
        pass(&mut m, 31);
        pass(&mut m, 4);
        pass(&mut m, 1);
        assert!(m.bus().is_live() && m.error().is_none());
    }

    #[test]
    fn a_master_that_cannot_change_is_rebuilt() {
        let (mut m, spotify, _) = two_playing();
        m.backend_mut().rigid_master = true;
        assert!(m.add_plugin(MASTER_KEY, EQ));
        m.set_muted(SPOTIFY, true);
        assert_eq!(m.master().unwrap().excluded(), [spotify]);
        assert_eq!(m.backend().live_masters(), 1);
        m.set_muted(SPOTIFY, false);
        play(&m, 0.1);
        m.backend_mut().set_playing(10, false);
        m.backend_mut().set_playing(20, false);
        pass(&mut m, 1);
        pass(&mut m, 31);
        // Anhalten ging nicht: neu gebaut, danach kein weiterer Versuch.
        let n = m.backend().attempts_for(MASTER_KEY);
        pass(&mut m, 60);
        assert_eq!((m.backend().attempts_for(MASTER_KEY), m.backend().live_masters()), (n, 1));
    }

    #[test]
    fn master_failure_is_reported_and_remembered_plugins_come_back() {
        let dir = std::env::temp_dir().join(format!("volmix-master-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut b = FakeBackend::new();
        b.failing.insert(MASTER_KEY.into());
        let mut m = Mixer::new(b, Store::open(Some(dir.clone())), OWN_PID, OWN_BUNDLE);
        assert!(m.add_plugin(MASTER_KEY, EQ));
        assert!(m.master().is_none() && m.error().unwrap().contains("Test-Fehler"));
        m.backend_mut().failing.clear();
        pass(&mut m, 5);
        assert!(m.master().is_some());
        m.shutdown();
        assert_eq!((m.backend().live_masters(), m.backend().live_plugins()), (0, 0));

        let mut m = Mixer::new(FakeBackend::new(), Store::open(Some(dir.clone())), OWN_PID, OWN_BUNDLE);
        assert_eq!(m.master_fx().fx.len(), 1);
        m.refresh();
        assert!(m.master().is_some());
        // Ohne „merken“ gelten sie, solange VolMix läuft.
        m.set_remember_plugins(false);
        m.refresh();
        assert_eq!(m.master_fx().fx.len(), 1);
        m.shutdown();
        let m = Mixer::new(FakeBackend::new(), Store::open(Some(dir.clone())), OWN_PID, OWN_BUNDLE);
        assert!(m.master_fx().fx.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
