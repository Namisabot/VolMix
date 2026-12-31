//! Simulierte Umgebung: Apps, Ton-Prozesse, Ausgabegeräte und Umleitungen, ganz ohne
//! macOS. Benutzt von den Unit-Tests, dem Dauertest (Soak) und den Zufallstests (Fuzz).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::bus::{Bus, Feed};
use crate::dsp::{self, Route, RAMP_STEP};
use crate::fx::{self, AppFx, Control, Effect, FxConfig, Health, Loaded, MAX_SLOTS, PluginInfo, SharedChain, Slot};
use crate::grouping::{self, AppGroup, AppMeta, Own, ProcEnv, ProcInfo, SYSTEM_KEY};
use crate::mixer::{
    Backend, FxStatus, MASTER_KEY, MAX_NEW_LOADS_PER_REFRESH, MAX_NEW_TAPS_PER_REFRESH, MasterHandle, MasterSetup, Mixer, PluginScan, TapHandle,
};
use crate::setting::{self, Output, Setting, Store};
use crate::view::{self, ViewPrefs};
use crate::i18n::{self, Lang};
use crate::{abl, device, instance};

/// Ausgabegeräte der simulierten Welt: Lautsprecher (anfangs die Systemausgabe) und
/// weitere, die sich an- und abstecken lassen.
pub const DEVICES: [&str; 5] = ["Lautsprecher", "Gerät 0", "Gerät 1", "Gerät 2", "Kopfhörer"];

/// Plugins der simulierten Welt: (Kennung, Name, Hersteller, Verstärkung).
pub const PLUGINS: [(&str, &str, &str, f32); 3] = [
    ("au:aufx:eqlz:fake", "EQ", "Fake Audio", 0.5),
    ("au:aufx:verb:fake", "Hall", "Fake Audio", 0.25),
    ("au:aufx:dely:othr", "Delay", "Other", 2.0),
];

pub const OWN_PID: i32 = 1;
pub const OWN_BUNDLE: &str = "com.namisabot.volmix";

#[derive(Debug, Clone)]
pub struct FakeApp {
    pub pid: i32,
    pub bundle_id: Option<String>,
    pub regular: bool,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct FakeProc {
    pub object_id: u32,
    pub pid: i32,
    /// Die App, zu der der Prozess gehört.
    pub responsible: i32,
    pub bundle_id: String,
    pub playing: bool,
}

/// Eine simulierte Umleitung. Zählt beim Abbauen herunter, damit Tests Lecks finden.
#[derive(Debug)]
pub struct FakeTap {
    objects: Vec<u32>,
    output_uid: String,
    gain: AtomicU32,
    live: Arc<AtomicUsize>,
    chain: Arc<SharedChain>,
    feed: Arc<Feed>,
    silence_ms: AtomicU64,
    heard: AtomicBool,
}

impl FakeTap {
    /// Ob schon Ton angekommen ist (ohne Erlaubnis für den Ton anderer Apps: nie).
    pub fn set_heard(&self, heard: bool) {
        self.heard.store(heard, Ordering::Relaxed);
    }

    /// Wie lange schon nur Stille ankommt (als hinge der Ton bei macOS).
    pub fn set_silence(&self, d: Duration) {
        self.silence_ms.store(d.as_millis() as u64, Ordering::Relaxed);
    }

    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }

    /// Die Plugin-Kette, durch die der Ton läuft.
    pub fn chain(&self) -> &Arc<SharedChain> {
        &self.chain
    }

    /// Der Weg zu den Plugins am Master.
    pub fn feed(&self) -> &Arc<Feed> {
        &self.feed
    }

    /// Ein Stereo-Puffer durch die Umleitung (wie der Audio-Thread es tut), ohne den Weg
    /// zum Master.
    pub fn render(&self, input: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0; input.len()];
        let g = self.gain();
        self.chain.render_all([(input, 2usize)], [(&mut out[..], 2usize)], 0, Route { out_l: 0, out_r: 1 }, g, g);
        out
    }
}

/// Die simulierte Umleitung am Master.
#[derive(Debug)]
pub struct FakeMaster {
    excluded: Vec<u32>,
    output_uid: String,
    chain: Arc<SharedChain>,
    bus: Arc<Bus>,
    /// Lässt sich nicht im Betrieb ändern (wie wenn macOS es ablehnt)
    rigid: bool,
    /// Kommt nie in Gang
    dead: bool,
    /// Wie oft sie angehalten wurde
    pub rests: u32,
    live: Arc<AtomicUsize>,
}

impl FakeMaster {
    /// Die Plugin-Kette am Master.
    pub fn chain(&self) -> &Arc<SharedChain> {
        &self.chain
    }

    /// Ein Stereo-Puffer durch die Umleitung (wie der Audio-Thread es tut).
    pub fn render(&self, input: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0; input.len()];
        if !self.dead {
            self.bus.render(&self.chain, [(input, 2usize)], [(&mut out[..], 2usize)], input.len() / 2, 0, Route { out_l: 0, out_r: 1 });
        }
        out
    }
}

impl MasterHandle for FakeMaster {
    fn output_uid(&self) -> &str {
        &self.output_uid
    }
    fn excluded(&self) -> &[u32] {
        &self.excluded
    }
    fn set_excluded(&mut self, objects: &[u32]) -> Result<(), String> {
        if self.rigid {
            return Err("Absicht: nicht änderbar".into());
        }
        self.excluded = objects.to_vec();
        Ok(())
    }
    fn rest(&mut self) -> Result<(), String> {
        self.rests += 1;
        if self.rigid { Err("Absicht: hält nicht an".into()) } else { Ok(()) }
    }
    fn describe(&self) -> String {
        "(fake)".into()
    }
}

impl Drop for FakeMaster {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Simuliertes Plugin: verstärkt um einen festen Faktor. Zählt beim Entladen herunter.
struct FakeEffect {
    factor: f32,
    live: Arc<AtomicUsize>,
}

impl Effect for FakeEffect {
    fn prepare(&mut self, sample_rate: f64, _max_frames: usize) -> Result<(), String> {
        if sample_rate > 0.0 { Ok(()) } else { Err("keine Abtastrate".into()) }
    }
    fn process(&mut self, left: &mut [f32], right: &mut [f32]) -> bool {
        left.iter_mut().chain(right.iter_mut()).for_each(|x| *x *= self.factor);
        true
    }
}

impl Drop for FakeEffect {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Bedienseite des simulierten Plugins. Seine Einstellungen sind „<Kennung>#<Stand>“; der
/// Stand lässt sich in Tests weiterdrehen (als hätte jemand im Fenster etwas verstellt).
struct FakeControl {
    id: String,
    tweaks: Arc<AtomicU32>,
    windows: Arc<Mutex<Vec<String>>>,
    sick: Arc<Mutex<HashSet<String>>>,
}

impl Control for FakeControl {
    fn state(&self) -> Option<String> {
        Some(format!("{}#{}", self.id, self.tweaks.load(Ordering::Relaxed)))
    }
    fn open_window(&self, title: &str) -> Result<(), String> {
        self.windows.lock().unwrap().push(title.to_string());
        Ok(())
    }
    fn health(&self) -> Health {
        let broken = self.sick.lock().unwrap().contains(&self.id);
        Health { broken, detail: if broken { "render error -1".into() } else { "fine".into() } }
    }
}

impl TapHandle for FakeTap {
    fn objects(&self) -> &[u32] {
        &self.objects
    }
    fn output_uid(&self) -> &str {
        &self.output_uid
    }
    fn set_gain(&self, gain: f32) {
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
    }
    fn describe(&self) -> String {
        format!("(fake, {} Hz)", self.chain.with(|c| c.sample_rate()))
    }
    fn silence(&self) -> Option<Duration> {
        Some(Duration::from_millis(self.silence_ms.load(Ordering::Relaxed)))
    }
    fn heard(&self) -> Option<bool> {
        Some(self.heard.load(Ordering::Relaxed))
    }
}

impl Drop for FakeTap {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct FakeBackend {
    pub apps: Vec<FakeApp>,
    pub procs: Vec<FakeProc>,
    pub output_uid: String,
    /// Angeschlossene Ausgabegeräte (die Systemausgabe zählt immer dazu).
    pub devices: Vec<String>,
    /// Schlüssel, für die das Bauen einer Umleitung fehlschlägt.
    pub failing: HashSet<String>,
    /// Alle Umleitungen schlagen fehl (z. B. fehlende Erlaubnis).
    pub fail_all: bool,
    /// Installierte Plugins
    pub plugins: Vec<PluginInfo>,
    /// Mit welchen eigenen Ordnern gesucht wurde
    pub scans: Vec<Vec<String>>,
    /// Suche läuft im Hintergrund weiter, bis [`FakeBackend::finish_scan`]
    pub slow_scan: bool,
    scan: PluginScan,
    /// Plugins, die sich nicht laden lassen
    pub broken_plugins: HashSet<String>,
    /// Geladene Plugins, die melden, dass sie nicht funktionieren
    pub sick_plugins: Arc<Mutex<HashSet<String>>>,
    /// Mit welchen gespeicherten Einstellungen Plugins geladen wurden (Kennung, Zustand)
    pub loads: Vec<(String, Option<String>)>,
    /// Dreht die Einstellungen aller Plugins weiter (siehe `FakeControl`)
    pub tweaks: Arc<AtomicU32>,
    /// Geöffnete Plugin-Fenster (Titel)
    pub windows: Arc<Mutex<Vec<String>>>,
    /// Prozesse, die nur auf einem anderen Gerät spielen
    pub elsewhere: Vec<u32>,
    /// Neue Umleitungen am Master lassen sich nicht im Betrieb ändern und nicht anhalten
    pub rigid_master: bool,
    /// Neue Umleitungen am Master kommen nie in Gang
    pub dead_master: bool,
    live_masters: Arc<AtomicUsize>,
    live_fx: Arc<AtomicUsize>,
    attempts: HashMap<String, u32>,
    live: Arc<AtomicUsize>,
    start: Instant,
    elapsed: Duration,
    next_object: u32,
    /// Wer welchen Prozess gestartet hat (PID → Eltern-PID).
    pub parents: HashMap<i32, i32>,
    /// Kein Zugriff auf den Ton anderer Apps (siehe [`FakeBackend::set_no_access`]).
    no_access: bool,
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeBackend {
    pub fn new() -> Self {
        Self {
            apps: Vec::new(),
            procs: Vec::new(),
            output_uid: "Lautsprecher".into(),
            devices: Vec::new(),
            failing: HashSet::new(),
            fail_all: false,
            plugins: PLUGINS
                .iter()
                .map(|(id, name, maker, _)| PluginInfo {
                    id: id.to_string(),
                    name: name.to_string(),
                    maker: maker.to_string(),
                })
                .collect(),
            scans: Vec::new(),
            slow_scan: false,
            scan: PluginScan::default(),
            broken_plugins: HashSet::new(),
            sick_plugins: Arc::new(Mutex::new(HashSet::new())),
            loads: Vec::new(),
            tweaks: Arc::new(AtomicU32::new(0)),
            windows: Arc::new(Mutex::new(Vec::new())),
            elsewhere: Vec::new(),
            rigid_master: false,
            dead_master: false,
            live_masters: Arc::new(AtomicUsize::new(0)),
            live_fx: Arc::new(AtomicUsize::new(0)),
            attempts: HashMap::new(),
            live: Arc::new(AtomicUsize::new(0)),
            start: Instant::now(),
            elapsed: Duration::ZERO,
            next_object: 1000,
            parents: HashMap::new(),
            no_access: false,
        }
    }

    /// macOS gibt VolMix (k)einen Zugriff auf den Ton anderer Apps: Neue Umleitungen
    /// bekommen dann nur Stille, ohne Fehler.
    pub fn set_no_access(&mut self, no_access: bool) {
        self.no_access = no_access;
    }

    /// Eine langsame Suche ist fertig.
    pub fn finish_scan(&mut self) {
        self.scan = PluginScan {
            version: self.scan.version + 1,
            running: false,
        };
    }

    /// Simulierte Zeit vergeht.
    pub fn advance(&mut self, d: Duration) {
        self.elapsed += d;
    }

    pub fn add_app(&mut self, pid: i32, bundle: Option<&str>, regular: bool, name: &str) {
        self.apps.retain(|a| a.pid != pid);
        self.apps.push(FakeApp { pid, bundle_id: bundle.map(str::to_string), regular, name: name.to_string() });
    }

    /// Neuer Ton-Prozess `pid`, der zur App `responsible` gehört. Gibt seine Objekt-ID zurück.
    pub fn add_proc(&mut self, pid: i32, responsible: i32, bundle: &str, playing: bool) -> u32 {
        self.next_object += 1;
        let object_id = self.next_object;
        self.procs.push(FakeProc { object_id, pid, responsible, bundle_id: bundle.to_string(), playing });
        object_id
    }

    /// App beendet: sie und alle ihre Prozesse verschwinden.
    pub fn remove_app(&mut self, pid: i32) {
        self.apps.retain(|a| a.pid != pid);
        self.remove_procs_of(pid);
    }

    pub fn remove_procs_of(&mut self, responsible: i32) {
        self.procs.retain(|p| p.responsible != responsible && p.pid != responsible);
    }

    pub fn set_playing(&mut self, responsible: i32, playing: bool) {
        for p in self.procs.iter_mut().filter(|p| p.responsible == responsible) {
            p.playing = playing;
        }
    }

    /// Wie viele Umleitungen gerade existieren (gebaut und nicht abgebaut).
    pub fn live_taps(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }

    /// Wie viele Umleitungen am Master gerade existieren (höchstens eine).
    pub fn live_masters(&self) -> usize {
        self.live_masters.load(Ordering::SeqCst)
    }

    /// Wie viele Plugins gerade geladen sind.
    pub fn live_plugins(&self) -> usize {
        self.live_fx.load(Ordering::SeqCst)
    }

    pub fn attempts_for(&self, key: &str) -> u32 {
        self.attempts.get(key).copied().unwrap_or(0)
    }

    pub fn total_attempts(&self) -> u32 {
        self.attempts.values().sum()
    }
}

impl ProcEnv for FakeBackend {
    fn responsible_pid(&self, pid: i32) -> i32 {
        self.procs.iter().find(|p| p.pid == pid).map_or(-1, |p| p.responsible)
    }
    fn app_meta(&self, pid: i32) -> Option<AppMeta> {
        self.apps.iter().find(|a| a.pid == pid).map(|a| AppMeta { bundle_id: a.bundle_id.clone(), regular: a.regular })
    }
    fn parent_pid(&self, pid: i32) -> i32 {
        self.parents.get(&pid).copied().unwrap_or(1)
    }
}

impl Backend for FakeBackend {
    type Tap = FakeTap;
    type Master = FakeMaster;

    fn processes(&mut self) -> Vec<ProcInfo> {
        self.procs
            .iter()
            .map(|p| ProcInfo {
                object_id: p.object_id,
                pid: p.pid,
                bundle_id: p.bundle_id.clone(),
                running_output: p.playing,
            })
            .collect()
    }

    fn regular_apps(&mut self) -> Vec<(Option<String>, i32)> {
        self.apps.iter().filter(|a| a.regular).map(|a| (a.bundle_id.clone(), a.pid)).collect()
    }

    fn default_output_uid(&mut self) -> String {
        self.output_uid.clone()
    }

    fn output_uids(&mut self) -> Vec<String> {
        let mut v = self.devices.clone();
        if !v.contains(&self.output_uid) {
            v.push(self.output_uid.clone());
        }
        v
    }

    fn app_name(&mut self, pid: i32) -> Option<String> {
        self.apps.iter().find(|a| a.pid == pid).map(|a| a.name.clone()).filter(|n| !n.is_empty())
    }

    fn app_icon(&mut self, pid: i32) -> Option<String> {
        self.apps.iter().any(|a| a.pid == pid).then(|| format!("icon:{pid}"))
    }

    fn system_icon(&mut self) -> Option<String> {
        Some("system-icon".into())
    }

    fn create_tap(&mut self, key: &str, objects: &[u32], gain: f32, output_uid: &str, chain: &Arc<SharedChain>, feed: &Arc<Feed>) -> Result<FakeTap, String> {
        *self.attempts.entry(key.to_string()).or_default() += 1;
        if self.fail_all || self.failing.contains(key) {
            return Err("Absicht: Test-Fehler".into());
        }
        if !self.output_uids().iter().any(|u| u == output_uid) {
            return Err("Absicht: Gerät fehlt".into());
        }
        self.live.fetch_add(1, Ordering::SeqCst);
        // Der Kopfhörer läuft mit einer anderen Abtastrate.
        chain.set_sample_rate(if output_uid == "Kopfhörer" { 44_100.0 } else { 48_000.0 });
        Ok(FakeTap {
            objects: objects.to_vec(),
            output_uid: output_uid.to_string(),
            gain: AtomicU32::new(gain.to_bits()),
            live: self.live.clone(),
            chain: chain.clone(),
            feed: feed.clone(),
            silence_ms: AtomicU64::new(0),
            heard: AtomicBool::new(!self.no_access),
        })
    }

    fn create_master(&mut self, s: MasterSetup) -> Result<FakeMaster, String> {
        *self.attempts.entry(MASTER_KEY.to_string()).or_default() += 1;
        if self.fail_all || self.failing.contains(MASTER_KEY) {
            return Err("Absicht: Test-Fehler".into());
        }
        s.chain.set_sample_rate(if s.output_uid == "Kopfhörer" { 44_100.0 } else { 48_000.0 });
        self.live_masters.fetch_add(1, Ordering::SeqCst);
        let m = FakeMaster {
            excluded: s.exclude.to_vec(),
            output_uid: s.output_uid.to_string(),
            chain: s.chain.clone(),
            bus: s.bus.clone(),
            rigid: self.rigid_master,
            dead: self.dead_master,
            rests: 0,
            live: self.live_masters.clone(),
        };
        if !s.wait {
            m.render(&[0.0; 2]); // läuft sofort los
        }
        Ok(m)
    }

    fn playing_elsewhere(&mut self, _output_uid: &str) -> Vec<u32> {
        self.elsewhere.clone()
    }

    fn plugins(&mut self) -> Vec<PluginInfo> {
        self.plugins.clone()
    }

    fn scan_plugins(&mut self, folders: &[String]) {
        self.scans.push(folders.to_vec());
        if self.slow_scan {
            self.scan.running = true;
        } else {
            self.finish_scan();
        }
    }

    fn plugin_scan(&self) -> PluginScan {
        self.scan
    }

    fn load_plugin(&mut self, slot: &Slot) -> Result<Loaded, String> {
        self.loads.push((slot.id.clone(), slot.state.clone()));
        if self.broken_plugins.contains(&slot.id) || !self.plugins.iter().any(|p| p.id == slot.id) {
            return Err("Absicht: Plugin kaputt".into());
        }
        let factor = PLUGINS.iter().find(|p| p.0 == slot.id).map_or(1.0, |p| p.3);
        self.live_fx.fetch_add(1, Ordering::SeqCst);
        Ok(Loaded {
            effect: Box::new(FakeEffect { factor, live: self.live_fx.clone() }),
            control: Box::new(FakeControl {
                id: slot.id.clone(),
                tweaks: self.tweaks.clone(),
                windows: self.windows.clone(),
                sick: self.sick_plugins.clone(),
            }),
        })
    }

    fn now(&self) -> Instant {
        self.start + self.elapsed
    }
}

// ---------------------------------------------------------------------------------
// Simulierter Betrieb: zufällige Ereignisse und Prüfungen nach jedem Schritt
// ---------------------------------------------------------------------------------

/// Ein Schritt im simulierten Betrieb. Die Zahl ist der „Platz“ einer App.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Launch(u8),
    Quit(u8),
    /// Neuer Ton-Prozess (Helfer) der App
    StartAudio(u8),
    /// Alle Ton-Prozesse der App enden
    StopAudio(u8),
    Playing(u8, bool),
    /// Lautstärke in Prozent (Werte über 100 prüfen die Begrenzung)
    Volume(u8, u8),
    Mute(u8, bool),
    Hide(u8, bool),
    /// Anderes Ausgabegerät
    Output(u8),
    /// Eigenes Ausgabegerät der App (0: Systemausgabe)
    AppOutput(u8, u8),
    /// Gerät an- oder abstecken
    Plug(u8, bool),
    /// Eigene Ausgabegeräte merken oder nur, solange die App läuft
    Remember(bool),
    /// Umleitungen dieser App schlagen fehl bzw. klappen wieder
    Break(u8, bool),
    BreakAll(bool),
    /// Zeit vergeht (Sekunden), dann ein Durchgang
    Tick(u8),
    /// Plugin (Nummer in `PLUGINS`, eine mehr: nicht installiert) zur App hinzufügen
    AddFx(u8, u8),
    RemoveFx(u8, u8),
    /// Plugin ein-/ausschalten: unterstes Bit an/aus, Rest Plugin-Nummer
    FxOn(u8, u8),
    /// Fenster öffnen
    OpenFx(u8, u8),
    /// Plugin verschieben: untere drei Bits Plugin-Nummer, Rest Zielstelle
    MoveFx(u8, u8),
    /// Rund um Plugins: merken an/aus, deinstallieren, alle wieder da + neu suchen,
    /// kaputt machen, Einstellungen verstellen, aktivieren
    FxSystem(u8),
    /// Plugin-Suche: langsam starten, fertig werden, eigenen Ordner hinzufügen/entfernen
    Scan(u8),
}

impl Op {
    /// Aus drei beliebigen Bytes (für Zufallstests).
    pub fn decode(tag: u8, a: u8, b: u8) -> Op {
        let on = b & 1 == 1;
        match tag % 22 {
            0 => Op::Launch(a),
            1 => Op::Quit(a),
            2 => Op::StartAudio(a),
            3 => Op::StopAudio(a),
            4 => Op::Playing(a, on),
            5 => Op::Volume(a, b),
            6 => Op::Mute(a, on),
            7 => Op::Hide(a, on),
            8 => Op::Output(a),
            9 => Op::Break(a, on),
            10 => Op::BreakAll(on),
            11 => Op::AppOutput(a, b),
            12 => Op::Plug(a, on),
            13 => Op::Remember(on),
            14 => Op::Tick(b),
            15 => Op::AddFx(a, b),
            16 => Op::RemoveFx(a, b),
            17 => Op::FxOn(a, b),
            18 => Op::OpenFx(a, b),
            19 => Op::MoveFx(a, b),
            20 => Op::FxSystem(b),
            _ => Op::Scan(b),
        }
    }
}

/// Liest Schritte aus beliebigen Bytes (je drei Bytes ein Schritt).
pub fn ops_from_bytes(data: &[u8]) -> impl Iterator<Item = Op> + '_ {
    data.chunks_exact(3).map(|c| Op::decode(c[0], c[1], c[2]))
}

/// Einfacher, reproduzierbarer Zufallsgenerator (xorshift64*).
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self((seed ^ 0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn op(&mut self) -> Op {
        let x = self.next_u64();
        Op::decode(x as u8, (x >> 8) as u8, (x >> 16) as u8)
    }

    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next_u64() as u8).collect()
    }
}

/// Liest Werte aus beliebigen Bytes; sind sie aufgebraucht, kommt 0.
pub struct ByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn u8(&mut self) -> u8 {
        let b = self.data.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        b
    }

    /// Zahl von 0 bis `n - 1` (0, wenn `n` 0 ist).
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { self.u8() as usize % n }
    }

    pub fn bool(&mut self) -> bool {
        self.u8() & 1 == 1
    }

    /// Beliebiger f32-Wert, auch NaN, unendlich oder winzig.
    pub fn f32(&mut self) -> f32 {
        f32::from_bits(u32::from_le_bytes([self.u8(), self.u8(), self.u8(), self.u8()]))
    }
}

/// Die simulierte Welt: ein Mixer mit Apps auf festen „Plätzen“, dazu VolMix selbst,
/// eine alte VolMix-Kopie und ein Systemdienst (die nie als eigene App erscheinen dürfen).
pub struct World {
    pub mixer: Mixer<FakeBackend>,
    slots: u8,
    running: Vec<bool>,
    next_helper: i32,
}

impl World {
    pub fn new(slots: u8) -> Self {
        let slots = slots.clamp(1, 32);
        let mut b = FakeBackend::new();
        b.add_app(OWN_PID, Some(OWN_BUNDLE), false, "VolMix");
        b.add_proc(OWN_PID, OWN_PID, OWN_BUNDLE, true);
        b.add_app(2, Some(OWN_BUNDLE), false, "VolMix (alte Kopie)");
        b.add_proc(2, 2, OWN_BUNDLE, true);
        b.add_proc(3, 3, "com.apple.systemsoundserverd", false);
        b.devices = DEVICES.iter().map(|d| d.to_string()).collect();
        let mixer = Mixer::new(b, Store::open(None), OWN_PID, OWN_BUNDLE);
        Self { mixer, slots, running: vec![false; slots as usize], next_helper: 50_000 }
    }

    fn slot(&self, s: u8) -> u8 {
        s % self.slots
    }

    fn pid(slot: u8) -> i32 {
        100 + slot as i32
    }

    /// Platz 0: Finder (gehört zu „System“), 1: Apple-Dienst ohne Dock-Symbol,
    /// 2: Menüleisten-App, jeder fünfte ohne Bundle-ID, sonst normale Apps.
    fn bundle(slot: u8) -> Option<String> {
        match slot {
            0 => Some("com.apple.finder".into()),
            1 => Some("com.apple.loginwindow".into()),
            s if s % 5 == 4 => None,
            s => Some(format!("app.slot{s}")),
        }
    }

    fn regular(slot: u8) -> bool {
        slot != 1 && slot != 2
    }

    /// Der Schlüssel, unter dem die App im Mixer steht.
    pub fn key(slot: u8) -> String {
        match (slot, Self::bundle(slot)) {
            (0 | 1, _) => SYSTEM_KEY.to_string(),
            (_, Some(b)) => b,
            (s, None) => format!("pid:{}", Self::pid(s)),
        }
    }

    /// Wie [`World::key`], aber eine Nummer mehr als Plätze steht für den Master (nur er
    /// hat Plugins, ohne eine App zu sein).
    fn fx_key(&self, s: u8) -> String {
        match s % (self.slots + 1) {
            s if s == self.slots => MASTER_KEY.to_string(),
            s => Self::key(s),
        }
    }

    pub fn apply(&mut self, op: Op) -> Result<(), String> {
        match op {
            Op::Launch(s) => {
                let s = self.slot(s);
                if !self.running[s as usize] {
                    let bundle = Self::bundle(s);
                    let name = format!("App {s}");
                    self.mixer.backend_mut().add_app(Self::pid(s), bundle.as_deref(), Self::regular(s), &name);
                    self.running[s as usize] = true;
                }
            }
            Op::Quit(s) => {
                let s = self.slot(s);
                self.mixer.backend_mut().remove_app(Self::pid(s));
                self.running[s as usize] = false;
            }
            Op::StartAudio(s) => {
                let s = self.slot(s);
                if self.running[s as usize] {
                    self.next_helper += 1;
                    let helper = self.next_helper;
                    let bundle = Self::bundle(s).map(|b| format!("{b}.helper")).unwrap_or_default();
                    self.mixer.backend_mut().add_proc(helper, Self::pid(s), &bundle, true);
                }
            }
            Op::StopAudio(s) => {
                let s = self.slot(s);
                self.mixer.backend_mut().remove_procs_of(Self::pid(s));
            }
            Op::Playing(s, on) => {
                let s = self.slot(s);
                self.mixer.backend_mut().set_playing(Self::pid(s), on);
            }
            Op::Volume(s, v) => {
                let key = Self::key(self.slot(s));
                self.mixer.set_volume(&key, v as f32 / 100.0);
            }
            Op::Mute(s, on) => {
                let key = Self::key(self.slot(s));
                self.mixer.set_muted(&key, on);
            }
            Op::Hide(s, on) => {
                let key = Self::key(self.slot(s));
                self.mixer.set_hidden(&key, on);
            }
            Op::Output(d) => self.mixer.backend_mut().output_uid = format!("Gerät {}", d % 3),
            Op::AppOutput(s, d) => {
                let key = Self::key(self.slot(s));
                let output = match d as usize % (DEVICES.len() + 1) {
                    0 => None,
                    i => Some(Output { uid: DEVICES[i - 1].to_string(), name: format!("Name {i}") }),
                };
                self.mixer.set_output(&key, output);
            }
            Op::Remember(on) => self.mixer.set_remember_outputs(on),
            Op::Plug(d, on) => {
                let uid = DEVICES[d as usize % DEVICES.len()].to_string();
                let devices = &mut self.mixer.backend_mut().devices;
                devices.retain(|u| *u != uid);
                if on {
                    devices.push(uid);
                }
            }
            Op::Break(s, on) => {
                let key = self.fx_key(s);
                let failing = &mut self.mixer.backend_mut().failing;
                if on {
                    failing.insert(key);
                } else {
                    failing.remove(&key);
                }
            }
            Op::BreakAll(on) => self.mixer.backend_mut().fail_all = on,
            Op::Tick(secs) => {
                let before = self.mixer.backend().total_attempts();
                let loads = self.mixer.backend().loads.len();
                self.mixer.backend_mut().advance(Duration::from_secs(secs.clamp(1, 60) as u64));
                self.mixer.refresh();
                // Spielt etwas, läuft die Umleitung am Master los (wie Core Audio es tut).
                if let Some(master) = self.mixer.master()
                    && self.mixer.groups().iter().any(|g| g.running_output)
                {
                    master.render(&[0.0; 2]);
                }
                let new = self.mixer.backend().total_attempts() - before;
                // Dazu die am Master: neu gebaut höchstens nach jeder Änderung einer Umleitung.
                if new as usize > 2 * MAX_NEW_TAPS_PER_REFRESH + 1 {
                    return Err(format!("{new} neue Umleitungen in einem Durchgang"));
                }
                let new = self.mixer.backend().loads.len() - loads;
                if new > MAX_NEW_LOADS_PER_REFRESH {
                    return Err(format!("{new} Plugins in einem Durchgang geladen"));
                }
                self.check_fresh()?;
            }
            Op::AddFx(s, p) => {
                let key = self.fx_key(s);
                let id = Self::plugin_id(p);
                let had = self.mixer.store().fx().app(&key).map_or(0, |a| a.chain.len());
                let installed = self.mixer.backend().plugins.iter().any(|x| x.id == id);
                let added = self.mixer.add_plugin(&key, &id);
                let allowed = key == MASTER_KEY || self.mixer.store().fx().remember || self.mixer.groups().iter().any(|g| g.key == key);
                if added && (!installed || !allowed || had >= MAX_SLOTS) {
                    return Err(format!("{key}: {id} hinzugefügt, obwohl nicht erlaubt"));
                }
                if added && !self.mixer.apps().iter().filter(|a| a.key == key).all(|a| a.fx_open) {
                    return Err(format!("{key}: Liste nach dem Hinzufügen zugeklappt"));
                }
            }
            Op::RemoveFx(s, p) => {
                let key = self.fx_key(s);
                let id = Self::plugin_id(p);
                self.mixer.remove_plugin(&key, &id);
                if self.mixer.loaded_plugins(&key).contains(&id.as_str()) {
                    return Err(format!("{key}: {id} nach dem Entfernen noch geladen"));
                }
            }
            Op::FxOn(s, b) => {
                let key = self.fx_key(s);
                self.mixer.set_plugin_on(&key, &Self::plugin_id(b >> 1), b & 1 == 1);
                self.mixer.set_plugins_open(&key, b & 2 == 2);
            }
            Op::MoveFx(s, b) => {
                let key = self.fx_key(s);
                let (id, to) = (Self::plugin_id(b & 7), usize::from(b >> 3));
                let ids = |m: &Mixer<FakeBackend>| m.store().fx().app(&key).map(|a| a.chain.iter().map(|s| s.id.clone()).collect::<Vec<_>>()).unwrap_or_default();
                let before = ids(&self.mixer);
                self.mixer.move_plugin(&key, &id, to);
                let after = ids(&self.mixer);
                let (mut a, mut b) = (before.clone(), after.clone());
                a.sort();
                b.sort();
                if a != b {
                    return Err(format!("{key}: Verschieben hat die Liste geändert: {before:?} → {after:?}"));
                }
                if before.contains(&id) && after.iter().position(|x| *x == id) != Some(to.min(after.len() - 1)) {
                    return Err(format!("{key}: {id} nicht an Stelle {to}: {after:?}"));
                }
            }
            Op::OpenFx(s, p) => {
                let key = self.fx_key(s);
                let id = Self::plugin_id(p);
                let windows = self.mixer.backend().windows.lock().unwrap().len();
                let opened = self.mixer.open_plugin(&key, &id).is_ok();
                let now = self.mixer.backend().windows.lock().unwrap().len();
                if opened != (now == windows + 1) {
                    return Err(format!("{key}: Fenster von {id} geöffnet={opened}, aber {} neue", now - windows));
                }
                if opened && !self.mixer.loaded_plugins(&key).contains(&id.as_str()) {
                    return Err(format!("{key}: Fenster von {id} offen, Plugin nicht geladen"));
                }
            }
            Op::Scan(b) => {
                let folder = format!("/Volumes/Plugins {}", b >> 2);
                match b % 4 {
                    0 => {
                        self.mixer.backend_mut().slow_scan = true;
                        self.mixer.plugins(true);
                        self.mixer.backend_mut().slow_scan = false;
                    }
                    1 => {
                        self.mixer.backend_mut().finish_scan();
                        self.mixer.refresh();
                    }
                    2 => {
                        let had = self.mixer.store().fx().folders.len();
                        let added = self.mixer.add_plugin_folder(&folder);
                        if added != (self.mixer.store().fx().folders.len() == had + 1) {
                            return Err(format!(
                                "Ordner {folder}: hinzugefügt={added}, aber {had} → {}",
                                self.mixer.store().fx().folders.len()
                            ));
                        }
                    }
                    _ => {
                        self.mixer.remove_plugin_folder(&folder);
                        if self.mixer.store().fx().folders.contains(&folder) {
                            return Err(format!("Ordner {folder} nicht entfernt"));
                        }
                    }
                }
                let folders = self.mixer.store().fx().folders.clone();
                let list = self.mixer.plugins(false);
                let shown: Vec<&String> = list
                    .folders
                    .iter()
                    .filter(|f| !f.standard)
                    .map(|f| &f.path)
                    .collect();
                if !list.folders[0].standard || shown != folders.iter().collect::<Vec<_>>() {
                    return Err(format!("Ordnerliste {shown:?} passt nicht zu {folders:?}"));
                }
            }
            Op::FxSystem(b) => {
                let p = Self::plugin_id(b >> 3);
                match b % 8 {
                    0 | 1 => self.mixer.set_remember_plugins(b % 8 == 0),
                    2 => {
                        self.mixer.backend_mut().plugins.retain(|x| x.id != p);
                        self.mixer.plugins(true);
                    }
                    3 => {
                        self.mixer.backend_mut().plugins = FakeBackend::new().plugins;
                        self.mixer.plugins(true);
                    }
                    4 => {
                        let broken = &mut self.mixer.backend_mut().broken_plugins;
                        if !broken.remove(&p) {
                            broken.insert(p);
                        }
                    }
                    5 => {
                        self.mixer.backend().tweaks.fetch_add(1, Ordering::Relaxed);
                    }
                    6 => {
                        let mut sick = self.mixer.backend().sick_plugins.lock().unwrap();
                        if !sick.remove(&p) {
                            sick.insert(p);
                        }
                    }
                    _ => {
                        let on = !self.mixer.store().fx().enabled.contains(&p);
                        self.mixer.set_plugin_enabled(&p, on);
                        let list = self.mixer.plugins(false);
                        if list.plugins.iter().any(|x| x.id == p && x.enabled != on) {
                            return Err(format!("{p}: aktiviert={on} nicht übernommen"));
                        }
                    }
                }
            }
        }
        self.check()
    }

    /// Kennung des Plugins Nummer `p` (eine Nummer mehr: eins, das es nicht gibt).
    pub fn plugin_id(p: u8) -> String {
        match PLUGINS.get(p as usize % (PLUGINS.len() + 1)) {
            Some(x) => x.0.to_string(),
            None => "au:aufx:none:none".to_string(),
        }
    }

    /// Läuft für die App ein eingeschaltetes Plugin?
    fn fx_running(&self, key: &str) -> bool {
        let loaded = self.mixer.loaded_plugins(key);
        self.mixer.store().fx().app(key).is_some_and(|a| a.chain.iter().any(|s| s.on && loaded.contains(&s.id.as_str())))
    }

    /// Was immer gelten muss.
    pub fn check(&self) -> Result<(), String> {
        let m = &self.mixer;
        let b = m.backend();
        if b.live_taps() != m.tap_count() {
            return Err(format!("Leck: {} Umleitungen leben, Mixer kennt {}", b.live_taps(), m.tap_count()));
        }
        if b.live_plugins() != m.loaded_plugin_count() {
            return Err(format!("Leck: {} Plugins geladen, Mixer kennt {}", b.live_plugins(), m.loaded_plugin_count()));
        }
        if b.live_masters() != usize::from(m.master().is_some()) {
            return Err(format!("Leck: {} Umleitungen am Master", b.live_masters()));
        }
        // Eine App gibt ihren Ton genau dann an den Master weiter, wenn er auf demselben
        // Gerät läuft, und dann lässt der Master ihre Prozesse aus (sonst käme sie doppelt).
        for g in m.groups() {
            let Some(t) = m.tap(&g.key) else { continue };
            let joined = m.master().is_some_and(|x| x.output_uid() == t.output_uid());
            if t.feed().is_on() != joined {
                return Err(format!("{}: zum Master={} statt {joined}", g.key, t.feed().is_on()));
            }
            if let Some(x) = m.master()
                && !t.objects().iter().all(|o| x.excluded().contains(o))
            {
                return Err(format!("{}: Ton käme am Master doppelt an", g.key));
            }
        }
        if let Some(x) = m.master() {
            let known = |o: &u32| b.elsewhere.contains(o) || m.groups().iter().any(|g| m.tap(&g.key).is_some_and(|t| t.objects().contains(o)));
            if !x.excluded().iter().all(known) {
                return Err(format!("Master lässt zu viel aus: {:?}", x.excluded()));
            }
            if !self.fx_running(MASTER_KEY) {
                return Err("Umleitung am Master ohne Plugin".into());
            }
        }
        let apps = m.apps();
        let mut keys = HashSet::new();
        for (i, a) in apps.iter().enumerate() {
            if a.key == OWN_BUNDLE || a.name.starts_with("VolMix") {
                return Err("VolMix steht selbst in der Liste".into());
            }
            if !keys.insert(a.key.clone()) {
                return Err(format!("{} doppelt in der Liste", a.key));
            }
            if a.key == SYSTEM_KEY && i != 0 {
                return Err("„System“ steht nicht oben".into());
            }
            if m.store().is_hidden(&a.key) {
                return Err(format!("{} ist ausgeblendet, steht aber in der Liste", a.key));
            }
            if !(0.0..=1.0).contains(&a.volume) {
                return Err(format!("{}: Lautstärke {} außerhalb 0..1", a.key, a.volume));
            }
        }
        let master = m.master_fx();
        for (key, fx) in apps.iter().map(|a| (&a.key, &a.fx)).chain([(&master.key, &master.fx)]) {
            if fx.len() > MAX_SLOTS || fx.iter().enumerate().any(|(i, f)| fx[..i].iter().any(|g| g.id == f.id)) {
                return Err(format!("{}: Plugin-Liste zu lang oder doppelt", key));
            }
            let loaded = m.loaded_plugins(key);
            let sick = b.sick_plugins.lock().unwrap().clone();
            let scanning = b.plugin_scan().running;
            for f in fx {
                // Was der Mixer kennt; bei fertiger Suche genau das, was installiert ist.
                let installed = m.knows_plugin(&f.id);
                if !scanning && installed != b.plugins.iter().any(|p| p.id == f.id) {
                    return Err(format!(
                        "{}: Suche fertig, aber {} bekannt={installed}",
                        key, f.id
                    ));
                }
                let is_loaded = loaded.contains(&f.id.as_str());
                let ok = match f.status {
                    FxStatus::Ok => is_loaded && !sick.contains(&f.id),
                    FxStatus::Missing => !installed && !scanning,
                    FxStatus::Failed => installed && (!is_loaded || sick.contains(&f.id)),
                    FxStatus::Loading => (installed || scanning) && !is_loaded,
                };
                if !ok {
                    return Err(format!("{}: {} als {:?} gemeldet", key, f.id, f.status));
                }
            }
        }
        for key in m.groups().iter().map(|g| g.key.as_str()).chain([MASTER_KEY]) {
            // Geladen ist nur, was in der Liste steht und installiert ist, in derselben Reihenfolge.
            let chain = m
                .store()
                .fx()
                .app(key)
                .map(|a| a.chain.as_slice())
                .unwrap_or_default();
            let wanted: Vec<&str> = chain
                .iter()
                .map(|s| s.id.as_str())
                .filter(|id| m.knows_plugin(id))
                .collect();
            let loaded = m.loaded_plugins(key);
            if !loaded.iter().all(|id| wanted.contains(id)) || !wanted.iter().filter(|id| loaded.contains(id)).eq(loaded.iter()) {
                return Err(format!("{}: geladen {loaded:?}, gewünscht {wanted:?}", key));
            }
        }
        for g in m.groups() {
            if let Some(t) = m.tap(&g.key) {
                let s = m.store().get(&g.key);
                if (s.is_neutral() && m.store().output(&g.key).is_none() && !self.fx_running(&g.key)) || g.objects.is_empty() {
                    return Err(format!("{}: Umleitung, obwohl nicht nötig", g.key));
                }
                if (t.gain() - s.gain()).abs() > 1e-6 {
                    return Err(format!("{}: Verstärkung {} statt {}", g.key, t.gain(), s.gain()));
                }
            }
        }
        if m.memory_footprint() > m.groups().len() + 2 {
            return Err(format!("Merklisten wachsen: {} bei {} Apps", m.memory_footprint(), m.groups().len()));
        }
        Ok(())
    }

    /// Was direkt nach einem Durchgang gelten muss: Umleitungen passen zum aktuellen Stand.
    pub fn check_fresh(&self) -> Result<(), String> {
        let m = &self.mixer;
        for g in m.groups() {
            if let Some(t) = m.tap(&g.key) {
                if t.objects() != g.objects.as_slice() {
                    return Err(format!("{}: Umleitung zeigt auf alte Prozesse", g.key));
                }
                if t.output_uid() != self.target(&g.key) {
                    return Err(format!("{}: Umleitung auf {} statt {}", g.key, t.output_uid(), self.target(&g.key)));
                }
                if !m.chain(&g.key).is_some_and(|c| Arc::ptr_eq(c, t.chain())) {
                    return Err(format!("{}: Umleitung mit fremder Plugin-Kette", g.key));
                }
                // Der Ton läuft durch die eingeschalteten Plugins, dann die Lautstärke.
                let factor: f32 = m
                    .store()
                    .fx()
                    .app(&g.key)
                    .map(|a| a.chain.iter().filter(|s| s.on && m.loaded_plugins(&g.key).contains(&s.id.as_str())))
                    .into_iter()
                    .flatten()
                    .map(|s| PLUGINS.iter().find(|p| p.0 == s.id).map_or(1.0, |p| p.3))
                    .product();
                let out = t.render(&[0.5, -0.5, 0.25, -0.25]);
                let want: Vec<f32> = [0.5f32, -0.5, 0.25, -0.25].iter().map(|x| (x * factor).clamp(-4.0, 4.0) * t.gain()).collect();
                if out.iter().zip(&want).any(|(a, b)| (a - b).abs() > 1e-5) {
                    return Err(format!("{}: Ton {out:?} statt {want:?}", g.key));
                }
            }
            if m.tap(&g.key).is_some() && !self.needs_tap(g) {
                return Err(format!("{}: Umleitung, obwohl nicht nötig", g.key));
            }
        }
        if let Some(x) = m.master() {
            if x.output_uid() != m.backend().output_uid {
                return Err(format!("Master auf {} statt {}", x.output_uid(), m.backend().output_uid));
            }
            if !m.chain(MASTER_KEY).is_some_and(|c| Arc::ptr_eq(c, x.chain())) {
                return Err("Master mit fremder Plugin-Kette".into());
            }
        } else if self.fx_running(MASTER_KEY) && !m.is_failing(MASTER_KEY) {
            return Err("Plugin am Master eingeschaltet, aber keine Umleitung".into());
        }
        // Der Fehlerbericht nennt jede App, an der VolMix etwas ändert, und den Master.
        let report = m.diagnostics();
        if m.store().fx().app(MASTER_KEY).is_some() != report.contains(MASTER_KEY) {
            return Err("Master fehlt im Fehlerbericht".into());
        }
        for g in m.groups() {
            if (m.tap(&g.key).is_some() || m.store().fx().app(&g.key).is_some()) && !report.contains(&format!("({})", g.key)) {
                return Err(format!("{}: fehlt im Fehlerbericht", g.key));
            }
        }
        // Ohne „merken“ hat nur eine laufende App Plugins.
        if !m.store().fx().remember
            && let Some(k) = m.store().fx().apps.keys().find(|k| *k != MASTER_KEY && !m.groups().iter().any(|g| &g.key == *k))
        {
            return Err(format!("{k}: Plugins nach dem Beenden noch gemerkt"));
        }
        // Ohne „merken“ hat nur eine laufende App ein eigenes Gerät.
        if !m.store().remember_outputs()
            && let Some((k, _)) = m.store().outputs().find(|(k, _)| !m.groups().iter().any(|g| &g.key == *k))
        {
            return Err(format!("{k}: eigenes Gerät nach dem Beenden noch gemerkt"));
        }
        // Ein eigenes Gerät gilt als verbunden, genau wenn es angeschlossen ist.
        for a in m.apps() {
            if let Some(o) = &a.output {
                let plugged = m.backend().devices.contains(&o.uid) || m.backend().output_uid == o.uid;
                if o.connected != plugged {
                    return Err(format!("{}: {} als verbunden={} gemeldet", a.key, o.uid, o.connected));
                }
            }
        }
        Ok(())
    }

    /// Wohin der Ton einer App jetzt gehört: eigenes Gerät, wenn angeschlossen, sonst
    /// die Systemausgabe.
    pub fn target(&self, key: &str) -> String {
        let b = self.mixer.backend();
        match self.mixer.store().output(key) {
            Some(o) if b.devices.contains(&o.uid) || b.output_uid == o.uid => o.uid.clone(),
            _ => b.output_uid.clone(),
        }
    }

    /// Braucht die App gerade eine Umleitung (leiser, stumm oder auf einem eigenen Gerät)?
    fn needs_tap(&self, g: &AppGroup) -> bool {
        let s = self.mixer.store().get(&g.key);
        let changed = !s.is_neutral() || self.target(&g.key) != self.mixer.backend().output_uid || self.fx_running(&g.key);
        !g.objects.is_empty() && changed
    }

    /// Ruhephase ohne Fehler: Danach muss jede App, die eine Umleitung braucht, eine haben.
    pub fn settle(&mut self) -> Result<(), String> {
        self.mixer.backend_mut().fail_all = false;
        self.mixer.backend_mut().failing.clear();
        self.mixer.backend_mut().broken_plugins.clear();
        self.mixer.backend().sick_plugins.lock().unwrap().clear();
        self.apply(Op::FxSystem(3))?; // alle Plugins wieder da, neu suchen
        for _ in 0..45 {
            self.apply(Op::Tick(1))?;
        }
        let m = &self.mixer;
        if self.fx_running(MASTER_KEY) && m.master().is_none() {
            return Err("Master: keine Umleitung nach der Ruhephase".into());
        }
        for g in m.groups() {
            if self.needs_tap(g) && m.tap(&g.key).is_none() {
                return Err(format!("{}: keine Umleitung nach der Ruhephase", g.key));
            }
            let chain = m.store().fx().app(&g.key).map(|a| a.chain.len()).unwrap_or(0);
            if m.loaded_plugins(&g.key).len() != chain {
                return Err(format!("{}: {} von {chain} Plugins geladen nach der Ruhephase", g.key, m.loaded_plugins(&g.key).len()));
            }
        }
        Ok(())
    }

    /// Dauerfehler (z. B. keine Erlaubnis): In 120 Sekunden darf VolMix es pro App nur
    /// wenige Male versuchen (ohne Pausen wären es 120 Versuche).
    pub fn check_backoff(&mut self) -> Result<(), String> {
        self.mixer.backend_mut().fail_all = true;
        let keys: Vec<String> = self.mixer.groups().iter().map(|g| g.key.clone()).chain([MASTER_KEY.to_string()]).collect();
        let before: Vec<u32> = keys.iter().map(|k| self.mixer.backend().attempts_for(k)).collect();
        for _ in 0..120 {
            self.apply(Op::Tick(1))?;
        }
        for (k, b) in keys.iter().zip(before) {
            let n = self.mixer.backend().attempts_for(k) - b;
            if n > 8 {
                return Err(format!("{k}: {n} Versuche in 120 s trotz Dauerfehler"));
            }
        }
        self.mixer.backend_mut().fail_all = false;
        Ok(())
    }
}

/// Ein Testfall für die Tonverarbeitung aus beliebigen Bytes: beliebige Pufferformen,
/// Kanalnummern und Werte (auch NaN). Prüft, dass nichts abstürzt, nur gültige Werte
/// herauskommen, nichts lauter wird als das Original und die Rampe sanft bleibt.
pub fn check_render(r: &mut ByteReader) -> Result<(), String> {
    let mut inputs: Vec<(Vec<f32>, usize)> = Vec::new();
    for _ in 0..r.below(4) {
        let channels = r.below(5);
        let len = channels * r.below(70) + r.below(2);
        inputs.push(((0..len).map(|_| r.f32()).collect(), channels));
    }
    let mut outputs: Vec<(Vec<f32>, usize)> = Vec::new();
    for _ in 0..r.below(4) {
        let channels = r.below(5);
        let len = channels * r.below(70) + r.below(2);
        outputs.push((vec![f32::NAN; len], channels));
    }
    let skip_in = r.below(6);
    let route = Route { out_l: r.below(8), out_r: r.below(8) };
    let (start, target) = (r.f32(), r.f32());

    let loudest = inputs.iter().flat_map(|(d, _)| d.iter()).filter(|x| x.is_finite()).fold(0f32, |m, x| m.max(x.abs()));
    let max_frames = outputs.iter().filter(|(_, c)| *c > 0).map(|(d, c)| d.len() / c).max().unwrap_or(0);

    let end = dsp::render_all(
        inputs.iter().map(|(d, c)| (d.as_slice(), *c)),
        outputs.iter_mut().map(|(d, c)| (d.as_mut_slice(), *c)),
        skip_in,
        route,
        start,
        target,
    );
    if !(0.0..=1.0).contains(&end) {
        return Err(format!("Verstärkung {end} außerhalb 0..1"));
    }
    if (end - dsp::sane(start)).abs() > max_frames as f32 * RAMP_STEP + 1e-4 {
        return Err(format!("Rampe springt: {} -> {end} in {max_frames} Frames", dsp::sane(start)));
    }
    for (d, _) in &outputs {
        if let Some(x) = d.iter().find(|x| !x.is_finite() || x.abs() > loudest) {
            return Err(format!("Ausgabe {x} ungültig oder lauter als das Original ({loudest})"));
        }
    }

    // Dasselbe durch eine Plugin-Kette mit beliebigen (auch unsinnigen) Plugins: nur
    // gültige Werte, nie über 4 (laufen keine Plugins: nie lauter als das Original), und
    // die Rampe bleibt sanft.
    let chain = SharedChain::default();
    let live = Arc::new(AtomicUsize::new(0));
    chain.with(|c| {
        for i in 0..r.below(4) {
            live.fetch_add(1, Ordering::SeqCst);
            c.insert(i, Box::new(FakeEffect { factor: r.f32(), live: live.clone() }), r.bool());
        }
    });
    chain.set_sample_rate([0.0, 44_100.0, 48_000.0][r.below(3)]);
    let end = chain.render_all(
        inputs.iter().map(|(d, c)| (d.as_slice(), *c)),
        outputs.iter_mut().map(|(d, c)| (d.as_mut_slice(), *c)),
        skip_in,
        route,
        start,
        target,
    );
    if !(0.0..=1.0).contains(&end) || (end - dsp::sane(start)).abs() > max_frames as f32 * RAMP_STEP + 1e-4 {
        return Err(format!("mit Plugins: Verstärkung {end} ungültig"));
    }
    for (d, _) in &outputs {
        if let Some(x) = d.iter().find(|x| !x.is_finite() || x.abs() > loudest.max(4.0)) {
            return Err(format!("mit Plugins: Ausgabe {x} ungültig oder zu laut"));
        }
    }
    drop(chain);
    if live.load(Ordering::SeqCst) != 0 {
        return Err("Plugins nach dem Wegwerfen der Kette noch geladen".into());
    }

    // Dasselbe am Master: eine App reicht ihre Ausgabe weiter, der Master zählt sie zu
    // seinem Eingang dazu. Nur gültige Werte, nie lauter als beide zusammen.
    let bus = Bus::default();
    let feed = bus.feed();
    bus.prepare();
    bus.connect(vec![feed.clone()]);
    let dry = SharedChain::default();
    for _ in 0..1 + r.below(4) {
        for (d, c) in &mut outputs {
            for x in d.iter_mut() {
                *x = if *c == 0 { 0.0 } else { 0.5 };
            }
        }
        for _ in 0..r.below(3) {
            feed.push(outputs.iter().map(|(d, c)| (d.as_slice(), *c)), route);
        }
        let frames = r.below(90);
        bus.render(
            &dry,
            inputs.iter().map(|(d, c)| (d.as_slice(), *c)),
            outputs.iter_mut().map(|(d, c)| (d.as_mut_slice(), *c)),
            frames,
            skip_in,
            route,
        );
        let most = loudest + 0.5;
        for (d, _) in &outputs {
            if let Some(x) = d.iter().find(|x| !x.is_finite() || x.abs() > most) {
                return Err(format!("Master: {x} ungültig oder lauter als alles zusammen ({most})"));
            }
        }
    }
    Ok(())
}

/// Gespeicherte Dateien aus beliebigen Bytes: Lesen darf nie abstürzen, nur gültige
/// Werte liefern, und Speichern + Lesen ergibt wieder dasselbe.
pub fn check_settings(data: &[u8]) -> Result<(), String> {
    // 1. Die Bytes direkt als Datei.
    for (key, s) in setting::parse(data) {
        if !(0.0..=1.0).contains(&s.volume) || s.is_neutral() {
            return Err(format!("{key:?}: ungültiger oder überflüssiger Eintrag {s:?}"));
        }
    }
    for (key, name) in setting::parse_hidden(data) {
        if key.is_empty() || name.is_empty() {
            return Err(format!("ausgeblendete App ohne Schlüssel oder Namen: {key:?} {name:?}"));
        }
    }

    // 2. Eine Datei mit vielen Sonderfällen bauen (kaputte Werte, fremde Felder, leere
    //    Namen), lesen, speichern und wieder lesen.
    let mut r = ByteReader::new(data);
    let mut file = serde_json::Map::new();
    let mut hidden_file = serde_json::Map::new();
    for _ in 0..r.below(24) {
        let key: String = (0..r.below(6)).map(|_| char::from(b'a' + r.u8() % 26)).collect();
        let value = match r.u8() % 6 {
            0 => serde_json::json!({ "volume": r.f32() as f64, "muted": r.bool() }),
            1 => serde_json::json!({ "volume": (r.u8() as f64) / 200.0, "muted": r.bool(), "extra": 1 }),
            2 => serde_json::json!({ "volume": "laut" }),
            3 => serde_json::json!({ "muted": true }),
            4 => serde_json::Value::Null,
            _ => serde_json::json!([r.u8()]),
        };
        file.insert(key.clone(), value);
        let name = match r.u8() % 3 {
            0 => serde_json::Value::String(String::new()),
            1 => serde_json::Value::from(r.u8()),
            _ => serde_json::Value::String(format!("App {}", r.u8())),
        };
        hidden_file.insert(key, name);
    }
    let bytes = serde_json::to_vec(&file).map_err(|e| e.to_string())?;
    let parsed = setting::parse(&bytes);
    let mut store = Store::open(None);
    for (key, s) in &parsed {
        store.set(key, *s);
    }
    let again = setting::parse(&store.to_json());
    if again.len() != parsed.len() {
        return Err(format!("{} Einträge gespeichert, {} wieder gelesen", parsed.len(), again.len()));
    }
    for (key, s) in &parsed {
        let back: Setting = again.get(key).copied().ok_or_else(|| format!("{key:?} verloren"))?;
        if back.muted != s.muted || (back.volume - s.volume).abs() > 1e-6 {
            return Err(format!("{key:?}: {s:?} gespeichert, {back:?} gelesen"));
        }
    }

    let hidden_bytes = serde_json::to_vec(&hidden_file).map_err(|e| e.to_string())?;
    let hidden = setting::parse_hidden(&hidden_bytes);
    for (key, name) in &hidden {
        store.set_hidden(key, name, true);
    }
    if setting::parse_hidden(&store.hidden_json()) != hidden {
        return Err("ausgeblendete Apps nach Speichern verändert".into());
    }
    // Eigene Ausgabegeräte (outputs.json): dieselbe Prüfung.
    let file = setting::parse_output_file(data);
    if !file.remember && !file.apps.is_empty() {
        return Err("Geräte geladen, obwohl „nicht merken“".into());
    }
    let outputs = serde_json::from_slice::<serde_json::Value>(data).map(|v| setting::parse_outputs(&v)).unwrap_or_default();
    for (key, o) in &outputs {
        if key.is_empty() || o.uid.is_empty() || o.name.is_empty() {
            return Err(format!("unvollständiges Ausgabegerät {key:?}: {o:?}"));
        }
        store.set_output(key, Some(o.clone()));
    }
    let saved = setting::parse_output_file(&store.outputs_json()).apps;
    if outputs.iter().any(|(k, o)| saved.get(k) != Some(o)) {
        return Err("Ausgabegeräte nach Speichern verändert".into());
    }

    // 3. Darstellung (view.json): immer in den Grenzen, und Speichern ändert nichts.
    check_view(ViewPrefs::parse(data))?;
    let accent = (r.bool()).then(|| view::Rgb(r.u8(), r.u8(), r.u8()));
    let wild = ViewPrefs {
        scale: r.f32() as f64 * 4.0 - 1.0,
        gap: r.f32() as f64 * 60.0 - 10.0,
        expanded: r.bool(),
        accent,
        bubbles: r.bool(),
        lang: [None, Some(Lang::De), Some(Lang::En)][r.below(3)],
        app_open: r.bool(),
        look_open: r.bool(),
        update_open: r.bool(),
        plugins_open: r.bool(),
        hidden_open: r.bool(),
        fx_apple_open: r.bool(),
        fx_au_open: r.bool(),
        fx_vst3_open: r.bool(),
        fx_clap_open: r.bool(),
    };
    check_view(wild.sanitized())?;
    let text: String = (0..r.below(9)).map(|_| char::from(b"#0123456789abcdefABCDEFxyz "[r.below(27)])).collect();
    let lang: String = (0..r.below(6)).map(|_| char::from(b"deEN-_fr x"[r.below(10)])).collect();
    let raw = serde_json::json!({
        "scale": wild.scale, "gap": wild.gap, "expanded": wild.expanded, "accent": text, "bubbles": wild.bubbles,
        "lang": lang, "app_open": wild.app_open, "look_open": wild.look_open, "update_open": wild.update_open,
        "plugins_open": wild.plugins_open, "hidden_open": wild.hidden_open, "fx_apple_open": wild.fx_apple_open,
        "fx_au_open": wild.fx_au_open, "fx_vst3_open": wild.fx_vst3_open, "fx_clap_open": wild.fx_clap_open
    });
    let parsed = ViewPrefs::parse(raw.to_string().as_bytes());
    check_view(parsed)?;
    if let Some(c) = parsed.accent
        && view::Rgb::parse(&c.hex()) != Some(c)
    {
        return Err(format!("Farbe {text:?} nach Speichern verändert"));
    }

    // 4. Fensterlage: auf dem Bildschirm, wenn er groß genug ist.
    // Bildschirm und Symbol wie von macOS (endliche Zahlen), Inhalt beliebig.
    let num = |r: &mut ByteReader, max: f64| f64::from(u16::from_le_bytes([r.u8(), r.u8()])) / 65535.0 * max;
    let area = view::Area { x: num(&mut r, 3000.0) - 1500.0, y: num(&mut r, 60.0), w: num(&mut r, 3000.0), h: num(&mut r, 2000.0) };
    let anchor = view::Anchor { x: area.x + num(&mut r, area.w), y: area.y + num(&mut r, 40.0), area: Some(area) };
    check_place(parsed, anchor, r.f32() as f64, r.f32() as f64)?;
    check_place(parsed, anchor, num(&mut r, 1500.0) - 100.0, num(&mut r, 600.0) - 50.0)?;

    // 5. Texte: Platzhalter mit beliebigen Werten (auch mit Klammern) füllen.
    let keys: Vec<&String> = Lang::En.texts().keys().collect();
    let key = keys[r.below(keys.len())];
    let lang = Lang::ALL[r.below(Lang::ALL.len())];
    let raw: Vec<u8> = (0..r.below(16)).map(|_| b"{}deEN-_ x\xc3\xa4ma"[r.below(14)] ^ (r.u8() & 0x80)).collect();
    let wild: String = String::from_utf8_lossy(&raw).into_owned();
    let names = ["name", "detail", "version", "device", "id", "commit"];
    let vars: Vec<(&str, &str)> = names.iter().map(|n| (*n, wild.as_str())).collect();
    let text = i18n::text_in(lang, key, &vars);
    if names.iter().any(|n| text.contains(&format!("{{{n}}}")) && !wild.contains(&format!("{{{n}}}"))) {
        return Err(format!("{key}: Platzhalter nicht ersetzt: {text:?}"));
    }
    if let Some(l) = Lang::from_code(&wild)
        && !wild.trim().to_ascii_lowercase().starts_with(l.code())
    {
        return Err(format!("Sprache {wild:?} als {} erkannt", l.code()));
    }

    // 6. Plugins (plugins.json): die Bytes direkt und eine gebaute Datei voller
    //    Sonderfälle. Nur gültige Einträge, und Speichern + Lesen ändert nichts.
    let check_fx = |c: &FxConfig| -> Result<(), String> {
        if c.enabled.iter().any(|id| !fx::valid_id(id)) {
            return Err(format!("ungültige aktivierte Plugins: {:?}", c.enabled));
        }
        if !c.remember && !c.apps.is_empty() {
            return Err("ohne „merken“ Plugins pro App gelesen".into());
        }
        for (key, a) in &c.apps {
            let dup = a.chain.iter().enumerate().any(|(i, s)| a.chain[..i].iter().any(|t| t.id == s.id));
            if key.is_empty() || a.chain.is_empty() || a.chain.len() > MAX_SLOTS || dup {
                return Err(format!("{key:?}: ungültige Plugin-Liste ({} Einträge, doppelt={dup})", a.chain.len()));
            }
            if let Some(s) = a.chain.iter().find(|s| !fx::valid_id(&s.id) || s.name.is_empty() || s.state.as_ref().is_some_and(|x| x.is_empty() || x.len() > fx::MAX_STATE)) {
                return Err(format!("{key:?}: ungültiges Plugin {s:?}"));
            }
        }
        let dup = c
            .folders
            .iter()
            .enumerate()
            .any(|(i, f)| c.folders[..i].contains(f));
        if dup
            || c.folders.len() > fx::MAX_FOLDERS
            || c.folders
                .iter()
                .any(|f| fx::clean_folder(f).as_ref() != Some(f))
        {
            return Err(format!("ungültige Plugin-Ordner: {:?}", c.folders));
        }
        let back = FxConfig::parse(&c.to_json());
        if &back != c {
            return Err(format!("plugins.json ändert sich beim Speichern: {c:?} -> {back:?}"));
        }
        Ok(())
    };
    check_fx(&FxConfig::parse(data))?;
    let ids = ["au:aufx:eqlz:fake", "au:", "clap:x", "vst3:y", "aufx", "", " au:z ", "au:\u{1}"];
    let mut apps = serde_json::Map::new();
    for _ in 0..r.below(6) {
        let key: String = (0..r.below(4)).map(|_| char::from(b'a' + r.u8() % 26)).collect();
        let chain: Vec<serde_json::Value> = (0..r.below(12))
            .map(|_| match r.u8() % 4 {
                0 => {
                    let state = ["", "QUJD", "x"][r.below(3)];
                    serde_json::json!({ "id": ids[r.below(ids.len())], "on": r.bool(), "state": state })
                }
                1 => serde_json::json!({ "id": ids[r.below(ids.len())], "name": wild, "maker": 3 }),
                2 => serde_json::json!(ids[r.below(ids.len())]),
                _ => serde_json::json!({ "id": format!("au:{}", r.u8() % 4), "on": "ja" }),
            })
            .collect();
        apps.insert(key, serde_json::json!({ "open": r.bool(), "chain": chain }));
    }
    let enabled: Vec<&str> = (0..r.below(5)).map(|_| ids[r.below(ids.len())]).collect();
    let paths = [
        "/Volumes/Studio",
        "/Volumes/Studio/",
        "rel",
        "",
        "/",
        "/a/../b",
        "/x\u{7}y",
        "~/Music",
        " /Users/a/P ",
    ];
    let folders: Vec<serde_json::Value> = (0..r.below(6))
        .map(|_| {
            if r.below(8) == 0 {
                serde_json::json!(r.u8())
            } else {
                serde_json::json!(paths[r.below(paths.len())])
            }
        })
        .collect();
    let file = serde_json::json!({ "remember": r.bool(), "enabled": enabled, "folders": folders, "apps": apps });
    let mut c = FxConfig::parse(file.to_string().as_bytes());
    check_fx(&c)?;
    // Ändern über die öffentlichen Wege hält die Regeln ein.
    let key = ["a", "b", ""][r.below(3)];
    let chain = (0..r.below(12)).map(|_| Slot { id: ids[r.below(ids.len())].into(), name: "N".into(), maker: String::new(), on: r.bool(), state: None }).collect();
    c.remember = true;
    c.set_app(key, AppFx { open: r.bool(), chain });
    c.set_state(key, ids[r.below(ids.len())], Some(wild.clone()));
    c.set_enabled(ids[r.below(ids.len())], r.bool());
    if c.apps.contains_key("") {
        return Err("Plugins unter leerem Schlüssel gespeichert".into());
    }
    check_fx(&c)?;
    Ok(())
}

fn check_place(p: ViewPrefs, a: view::Anchor, height: f64, side: f64) -> Result<(), String> {
    let f = p.place(&a, height, side);
    let room = p.room(Some(&a));
    let area = a.area.unwrap_or(view::Area { x: f.x, y: f.y, w: f.w, h: f.h });
    let fail = |what: &str| Err(format!("Fenster {what}: {f:?} für {p:?}, {a:?}, Höhe {height}, Seite {side}"));
    if ![f.x, f.y, f.w, f.h].iter().all(|v| v.is_finite()) || f.w < view::WIDTH * p.scale - 1.0 || f.h <= 0.0 {
        return fail("unsinnig");
    }
    if !(view::MIN_HEIGHT..=view::MAX_HEIGHT).contains(&room) || f.h > room * p.scale + 0.5 {
        return fail("zu hoch");
    }
    let fits_wide = f.w + 2.0 * view::MARGIN <= area.w;
    if fits_wide && (f.x < area.x + view::MARGIN - 0.5 || f.x + f.w > area.x + area.w - view::MARGIN + 0.5) {
        return fail("seitlich nicht auf dem Bildschirm");
    }
    if !fits_wide && (f.x - (area.x + view::MARGIN)).abs() > 0.5 {
        return fail("ohne sichtbaren linken Rand");
    }
    let fits_high = a.y + view::MIN_HEIGHT * p.scale + view::MARGIN <= area.y + area.h;
    if fits_high && f.y + f.h > area.y + area.h - view::MARGIN + 1.0 {
        return fail("unten nicht auf dem Bildschirm");
    }
    Ok(())
}

fn check_view(p: ViewPrefs) -> Result<(), String> {
    if !(view::MIN_SCALE..=view::MAX_SCALE).contains(&p.scale) || !(view::MIN_GAP..=view::MAX_GAP).contains(&p.gap) {
        return Err(format!("Darstellung außerhalb der Grenzen: {p:?}"));
    }
    if ViewPrefs::parse(&p.to_json()) != p {
        return Err(format!("Darstellung nach Speichern verändert: {p:?}"));
    }
    let blind = view::Anchor { x: 0.0, y: 0.0, area: None };
    let f = p.place(&blind, p.gap * 40.0, 0.0);
    if !(f.w > 0.0 && f.h > 0.0 && f.w <= view::WIDTH * view::MAX_SCALE && f.h <= view::MAX_HEIGHT * view::MAX_SCALE) {
        return Err(format!("Fenstergröße {}×{} für {p:?}", f.w, f.h));
    }
    Ok(())
}

/// Gruppierung aus beliebigen Bytes: Prozesse, Zuständigkeiten und Apps zufällig.
pub fn check_grouping(r: &mut ByteReader) -> Result<(), String> {
    const BUNDLES: [&str; 10] = [
        "",
        "com.apple.audio.coreaudiod",
        "com.apple.finder",
        "com.apple.ActivityMonitor",
        "com.apple.loginwindow",
        OWN_BUNDLE,
        "app.a",
        "app.a.helper",
        "app.b",
        SYSTEM_KEY,
    ];
    let own = Own { pid: OWN_PID, bundle_id: OWN_BUNDLE };
    let mut b = FakeBackend::new();
    let mut procs = Vec::new();
    for _ in 0..r.below(40) {
        procs.push(ProcInfo {
            object_id: r.u8() as u32,
            pid: r.below(10) as i32 - 1,
            bundle_id: BUNDLES[r.below(BUNDLES.len())].to_string(),
            running_output: r.bool(),
        });
    }
    for pid in -1..9 {
        if r.bool() {
            b.procs.push(FakeProc {
                object_id: 0,
                pid,
                responsible: r.below(10) as i32 - 1,
                bundle_id: String::new(),
                playing: false,
            });
        }
        if r.bool() {
            let bundle = BUNDLES[r.below(BUNDLES.len())];
            b.add_app(pid, (!bundle.is_empty()).then_some(bundle), r.bool(), "");
        }
        if r.bool() {
            // Auch Kreise und unbekannte Eltern, die macOS so nie liefert.
            b.parents.insert(pid, r.below(10) as i32 - 1);
        }
    }

    let launched = b.regular_apps();
    let groups = grouping::group_by_app(&procs, &launched, &b, own);
    let mut keys = HashSet::new();
    for g in &groups {
        if !keys.insert(g.key.clone()) {
            return Err(format!("{} doppelt", g.key));
        }
        if g.key == OWN_BUNDLE || g.main_pid == OWN_PID || g.key.is_empty() {
            return Err(format!("VolMix oder leerer Schlüssel in der Liste: {g:?}"));
        }
        if grouping::SYSTEM_APPS.contains(&g.key.as_str()) {
            return Err(format!("{} gehört zu „System“", g.key));
        }
        if g.objects.is_empty() || g.objects.windows(2).any(|w| w[0] >= w[1]) {
            return Err(format!("{}: Ton-Objekte leer, unsortiert oder doppelt", g.key));
        }
    }

    let apps: Vec<(Option<String>, i32)> = (0..r.below(12))
        .map(|_| {
            let bundle = BUNDLES[r.below(BUNDLES.len())];
            ((!bundle.is_empty()).then(|| bundle.to_string()), r.below(10) as i32 - 1)
        })
        .collect();
    let regular = grouping::regular_keys(&apps, own);
    let mut seen = HashSet::new();
    for (key, pid) in &regular {
        if *pid <= 0 || *pid == OWN_PID || key == OWN_BUNDLE || !seen.insert(key.clone()) {
            return Err(format!("ungültige geöffnete App {key} ({pid})"));
        }
    }
    let all = grouping::with_regular_apps(groups.clone(), &regular);
    if all[..groups.len()] != groups[..] {
        return Err("vorhandene Einträge verändert".into());
    }
    let mut all_keys = HashSet::new();
    if !all.iter().all(|g| all_keys.insert(g.key.clone())) {
        return Err("Eintrag doppelt nach dem Ergänzen geöffneter Apps".into());
    }
    if regular.iter().any(|(k, _)| !all_keys.contains(k)) {
        return Err("geöffnete App fehlt".into());
    }
    Ok(())
}

/// Rohdaten von Core Audio und macOS aus beliebigen Bytes.
pub fn check_device_data(data: &[u8]) -> Result<(), String> {
    let n = abl::channel_count(data);
    if n > 0 && data.len() < abl::FIRST_BUFFER + 4 {
        return Err(format!("{n} Kanäle aus {} Bytes", data.len()));
    }

    let mut r = ByteReader::new(data);
    let status = i32::from_be_bytes([r.u8(), r.u8(), r.u8(), r.u8()]);
    let text = device::status_text(status);
    if text.is_empty() || !(text.starts_with('\'') || text.parse::<i32>() == Ok(status)) {
        return Err(format!("Fehlertext {text:?} für {status}"));
    }
    let (l, rr) = (r.bool().then(|| r.f32()), r.bool().then(|| r.f32()));
    if device::combine(l, rr).is_some() != (l.is_some() || rr.is_some()) {
        return Err("Gesamtlautstärke fehlt".into());
    }
    let _ = device::kind(u32::from_be_bytes([r.u8(), r.u8(), r.u8(), r.u8()]));

    let me = r.below(5) as i32 - 1;
    let mine = r.bool().then(|| r.below(4) as f64);
    let others: Vec<(i32, Option<f64>)> =
        (0..r.below(8)).map(|_| (r.below(6) as i32 - 1, r.bool().then(|| r.below(4) as f64))).collect();
    for pid in instance::older_instances(me, mine, &others) {
        if pid == me || pid <= 0 || !others.iter().any(|(p, _)| *p == pid) {
            return Err(format!("würde PID {pid} beenden"));
        }
    }
    Ok(())
}

/// Simulierter Betrieb aus beliebigen Bytes: erstes Byte = Anzahl Plätze, Rest = Schritte.
pub fn check_world(data: &[u8]) -> Result<(), String> {
    let (first, rest) = data.split_first().unwrap_or((&8, &[]));
    let mut w = World::new(*first % 24);
    for (i, op) in ops_from_bytes(rest).enumerate() {
        w.apply(op).map_err(|e| format!("Schritt {i}, {op:?}: {e}"))?;
    }
    w.settle()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_from_random_bytes() {
        let mut rng = Rng::new(9);
        for n in [0usize, 3, 4, 7, 8, 12, 24, 40, 300, 2000] {
            for _ in 0..60 {
                let bytes = rng.bytes(n);
                check_settings(&bytes).unwrap();
                check_grouping(&mut ByteReader::new(&bytes)).unwrap();
                check_device_data(&bytes).unwrap();
                check_world(&bytes).unwrap();
            }
        }
        check_settings(br#"{"a":{"volume":0.5,"muted":false},"b":{"volume":1,"muted":true}}"#).unwrap();
        check_settings(br#"{"spotify":"Spotify","":"leer","x":3}"#).unwrap();
        check_settings(br#"{"a":{"uid":"bt","name":"Box"},"b":{"uid":""},"c":{"uid":"x","name":4}}"#).unwrap();
        check_device_data(&[0, 0, 0, 2, 0, 0, 0, 0, 2, 0, 0, 0]).unwrap();
        check_device_data(b"who?").unwrap();
    }

    #[test]
    fn decode_covers_all_ops() {
        let ops: Vec<Op> = (0..15u8).map(|t| Op::decode(t, 3, 1)).collect();
        assert_eq!(ops[0], Op::Launch(3));
        assert_eq!(ops[4], Op::Playing(3, true));
        assert_eq!(ops[5], Op::Volume(3, 1));
        assert_eq!(ops[11], Op::AppOutput(3, 1));
        assert_eq!(ops[12], Op::Plug(3, true));
        assert_eq!(ops[13], Op::Remember(true));
        assert_eq!(ops[14], Op::Tick(1));
        assert_eq!(ops_from_bytes(&[1, 2, 3, 4, 5, 6, 7]).count(), 2);
    }

    #[test]
    fn rng_and_reader() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        assert_eq!(a.next_u64(), b.next_u64());
        assert_eq!(a.bytes(5).len(), 5);
        let mut r = ByteReader::new(&[5, 1, 0, 0, 128, 63]);
        assert_eq!(r.below(3), 2);
        assert!(r.bool());
        assert_eq!(r.f32(), 1.0);
        assert_eq!(r.below(0), 0);
        assert_eq!(r.u8(), 0); // aufgebraucht
    }

    #[test]
    fn short_soak_keeps_all_rules() {
        for seed in 0..6u64 {
            let mut w = World::new(12);
            let mut rng = Rng::new(seed);
            for i in 0..1500 {
                let op = rng.op();
                w.apply(op).unwrap_or_else(|e| panic!("Seed {seed}, Schritt {i}, {op:?}: {e}"));
            }
            w.settle().unwrap_or_else(|e| panic!("Seed {seed}: {e}"));
            w.check_backoff().unwrap_or_else(|e| panic!("Seed {seed}: {e}"));
        }
    }

    #[test]
    fn world_basics() {
        assert_eq!(World::key(0), SYSTEM_KEY);
        assert_eq!(World::key(1), SYSTEM_KEY);
        assert_eq!(World::key(4), "pid:104");
        assert_eq!(World::key(3), "app.slot3");
        assert_eq!(World::new(0).slots, 1); // mindestens ein Platz

        let mut w = World::new(4);
        for op in [Op::Launch(3), Op::StartAudio(3), Op::Volume(3, 50), Op::Tick(1), Op::Output(1), Op::Tick(1)] {
            w.apply(op).unwrap();
        }
        assert_eq!(w.mixer.tap_count(), 1);
        assert_eq!(w.mixer.tap("app.slot3").unwrap().output_uid(), "Gerät 1");
        w.apply(Op::Quit(3)).unwrap();
        w.apply(Op::Tick(1)).unwrap();
        assert_eq!(w.mixer.tap_count(), 0);

        // „System“ behält seine Umleitung, solange ein Systemdienst Ton-Prozesse hat,
        // auch wenn der Finder beendet wird.
        for op in [Op::Launch(0), Op::Volume(0, 30), Op::Tick(1), Op::Quit(0), Op::Tick(1)] {
            w.apply(op).unwrap();
        }
        assert!(w.mixer.tap(SYSTEM_KEY).is_some());
        w.apply(Op::Hide(0, true)).unwrap();
        assert!(w.mixer.apps().iter().all(|a| a.key != SYSTEM_KEY));
    }

    #[test]
    fn render_cases_from_random_bytes() {
        let mut rng = Rng::new(42);
        for _ in 0..3000 {
            let bytes = rng.bytes(600);
            check_render(&mut ByteReader::new(&bytes)).unwrap();
        }
        // Gezielter Fall: Stereo-Puffer mit Rampe.
        let mut bytes = vec![1, 2, 20, 0, 1, 2, 20, 0, 0, 0, 1];
        bytes.extend((0..160).map(|i| (i * 7) as u8));
        check_render(&mut ByteReader::new(&bytes)).unwrap();
    }
}
