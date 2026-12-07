//! Effekte (Plugins) pro App: was gewählt ist, wie es gespeichert wird und wie die Kette
//! im Audio-Thread läuft.
//!
//! Hier steht nichts über ein bestimmtes Plugin-Format. Ein Plugin hat eine Kennung mit
//! dem Format vorne („au:…“ für Audio Units, „clap:…“ und „vst3:…“), und die macOS-Seite
//! liefert für jedes geladene Plugin ein [`Effect`]. So passen weitere Formate dazu, ohne
//! dass sich hier etwas ändert.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, TryLockError};

use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::dsp::{self, ChanRef, Route};

/// Höchstens so viele Plugins pro App.
pub const MAX_SLOTS: usize = 8;
/// Gespeicherter Zustand eines Plugins höchstens so groß (Zeichen); größere werden nicht
/// gespeichert, damit plugins.json klein bleibt.
pub const MAX_STATE: usize = 4 << 20;
/// Längste Kennung, längster Name.
const MAX_ID: usize = 200;
/// Höchstens so viele eigene Ordner für VST3 und CLAP, mit höchstens so langem Pfad.
pub const MAX_FOLDERS: usize = 32;
const MAX_PATH: usize = 1024;
const MAX_NAME: usize = 200;
/// So viele Frames verarbeiten die Plugins höchstens auf einmal (längere Puffer in Stücken).
pub const MAX_FRAMES: usize = 4096;
/// Längster Puffer, der durch die Plugins geht; was darüber liegt, bleibt still.
pub const MAX_BUFFER: usize = 4 * MAX_FRAMES;

/// Ein Plugin, wie es auf dem Mac gefunden wurde.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct PluginInfo {
    /// z. B. „au:aufx:nbeq:appl“
    pub id: String,
    pub name: String,
    /// Hersteller
    pub maker: String,
}

/// Ein Plugin in der Kette einer App.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub id: String,
    pub name: String,
    pub maker: String,
    /// Aus: Ton geht unverändert daran vorbei.
    pub on: bool,
    /// Einstellungen des Plugins, wie das Format sie liefert (Text, z. B. Base64).
    pub state: Option<String>,
}

/// Die Plugins einer App.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppFx {
    /// Liste in der App-Bubble aufgeklappt?
    pub open: bool,
    /// In dieser Reihenfolge läuft der Ton durch.
    pub chain: Vec<Slot>,
}

impl AppFx {
    /// Läuft mindestens ein Plugin (eingeschaltet und auf dem Mac vorhanden)?
    pub fn active(&self, installed: &HashSet<String>) -> bool {
        self.chain.iter().any(|s| s.on && installed.contains(&s.id))
    }
}

/// Alles aus plugins.json.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FxConfig {
    /// Plugins pro App über das Beenden hinaus merken? (Standard: ja)
    pub remember: bool,
    /// In den Einstellungen aktivierte Plugins: nur sie stehen beim Puzzleteil zur Wahl.
    pub enabled: BTreeSet<String>,
    pub apps: BTreeMap<String, AppFx>,
    /// Eigene Ordner, in denen zusätzlich nach VST3- und CLAP-Plugins gesucht wird (die
    /// Standardordner von macOS gehören immer dazu und stehen hier nicht).
    pub folders: Vec<String>,
}

impl Default for FxConfig {
    fn default() -> Self {
        Self {
            remember: true,
            enabled: BTreeSet::new(),
            apps: BTreeMap::new(),
            folders: Vec::new(),
        }
    }
}

/// Die Standardordner von macOS für VST3 und CLAP (zum Anzeigen; „~“ = Benutzerordner).
/// Dort sucht VolMix immer.
pub const STANDARD_FOLDERS: [&str; 4] = [
    "/Library/Audio/Plug-Ins/VST3",
    "~/Library/Audio/Plug-Ins/VST3",
    "/Library/Audio/Plug-Ins/CLAP",
    "~/Library/Audio/Plug-Ins/CLAP",
];

/// Pfad zum Anzeigen: der Benutzerordner `home` wird zu „~“.
pub fn shown_path(path: &str, home: Option<&str>) -> String {
    match home
        .map(|h| h.trim_end_matches('/'))
        .filter(|h| h.len() > 1)
    {
        Some(h) if path == h => "~".into(),
        Some(h)
            if path
                .strip_prefix(h)
                .is_some_and(|rest| rest.starts_with('/')) =>
        {
            format!("~{}", &path[h.len()..])
        }
        _ => path.to_string(),
    }
}

/// Pfad eines eigenen Plugin-Ordners prüfen: vollständig (beginnt mit „/“), ohne
/// Steuerzeichen, nicht zu lang. Gibt ihn ohne „/“ am Ende zurück.
pub fn clean_folder(path: &str) -> Option<String> {
    let p = path.trim();
    let p = if p.len() > 1 {
        p.trim_end_matches('/')
    } else {
        p
    };
    let ok = p.starts_with('/')
        && p.len() > 1
        && p.len() <= MAX_PATH
        && !p.chars().any(char::is_control);
    let no_dots = p.split('/').all(|part| part != "." && part != "..");
    (ok && no_dots).then(|| p.to_string())
}

/// Kennung prüfen: Format vorne, nur einfache Zeichen, nicht zu lang.
pub fn valid_id(id: &str) -> bool {
    let format_ok = ["au:", "clap:", "vst3:"].iter().any(|p| id.starts_with(p) && id.len() > p.len());
    format_ok && id.len() <= MAX_ID && id.chars().all(|c| !c.is_control())
}

fn text(v: Option<&Value>, max: usize) -> Option<String> {
    let s = v?.as_str()?.trim();
    (!s.is_empty()).then(|| s.chars().take(max).collect())
}

fn parse_slot(v: &Value) -> Option<Slot> {
    let id = text(v.get("id"), MAX_ID)?;
    if !valid_id(&id) {
        return None;
    }
    Some(Slot {
        name: text(v.get("name"), MAX_NAME).unwrap_or_else(|| id.clone()),
        maker: text(v.get("maker"), MAX_NAME).unwrap_or_default(),
        on: v.get("on").and_then(Value::as_bool).unwrap_or(true),
        state: v.get("state").and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= MAX_STATE).map(str::to_string),
        id,
    })
}

impl FxConfig {
    /// Liest plugins.json. Kaputte Teile fallen weg, der Rest bleibt.
    pub fn parse(bytes: &[u8]) -> Self {
        serde_json::from_slice::<Value>(bytes).map(|v| Self::from_value(&v)).unwrap_or_default()
    }

    pub fn from_value(v: &Value) -> Self {
        let d = Self::default();
        let Value::Object(map) = v else { return d };
        let enabled = map
            .get("enabled")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| text(Some(x), MAX_ID)).filter(|id| valid_id(id)).collect())
            .unwrap_or_default();
        let mut apps = BTreeMap::new();
        if let Some(Value::Object(m)) = map.get("apps") {
            for (key, app) in m {
                if key.is_empty() {
                    continue;
                }
                let mut chain: Vec<Slot> = Vec::new();
                for slot in app.get("chain").and_then(Value::as_array).into_iter().flatten().filter_map(parse_slot) {
                    if chain.len() < MAX_SLOTS && !chain.iter().any(|s| s.id == slot.id) {
                        chain.push(slot);
                    }
                }
                let open = app.get("open").and_then(Value::as_bool).unwrap_or(false);
                if !chain.is_empty() {
                    apps.insert(key.clone(), AppFx { open, chain });
                }
            }
        }
        let remember = map
            .get("remember")
            .and_then(Value::as_bool)
            .unwrap_or(d.remember);
        let mut folders: Vec<String> = Vec::new();
        for f in map
            .get("folders")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(clean_folder)
        {
            if folders.len() < MAX_FOLDERS && !folders.contains(&f) {
                folders.push(f);
            }
        }
        // Ohne „merken“ bringt die Datei keine Plugins pro App mit.
        Self {
            remember,
            enabled,
            apps: if remember { apps } else { BTreeMap::new() },
            folders,
        }
    }

    /// Inhalt von plugins.json (ohne „merken“ nur die Einstellungen, keine Apps).
    pub fn to_json(&self) -> Vec<u8> {
        let apps: Map<String, Value> = self
            .apps
            .iter()
            .filter(|_| self.remember)
            .map(|(k, a)| {
                let chain: Vec<Value> = a
                    .chain
                    .iter()
                    .map(|s| {
                        let mut o = json!({ "id": s.id, "name": s.name, "maker": s.maker, "on": s.on });
                        if let Some(st) = &s.state {
                            o["state"] = json!(st);
                        }
                        o
                    })
                    .collect();
                (k.clone(), json!({ "open": a.open, "chain": chain }))
            })
            .collect();
        let v = json!({ "remember": self.remember, "enabled": self.enabled, "folders": self.folders, "apps": apps });
        serde_json::to_vec_pretty(&v).unwrap_or_default()
    }

    pub fn app(&self, key: &str) -> Option<&AppFx> {
        self.apps.get(key)
    }

    /// Plugins einer App setzen (leer: alle weg). Gibt `true` zurück, wenn sich etwas ändert.
    pub fn set_app(&mut self, key: &str, mut fx: AppFx) -> bool {
        if key.is_empty() {
            return false;
        }
        let mut seen = HashSet::new();
        fx.chain.retain(|s| valid_id(&s.id) && seen.insert(s.id.clone()));
        fx.chain.truncate(MAX_SLOTS);
        for s in &mut fx.chain {
            if s.state.as_ref().is_some_and(|st| st.is_empty() || st.len() > MAX_STATE) {
                s.state = None;
            }
        }
        let old = self.apps.get(key);
        if fx.chain.is_empty() {
            return self.apps.remove(key).is_some();
        }
        if old == Some(&fx) {
            return false;
        }
        self.apps.insert(key.to_string(), fx);
        true
    }

    /// Ohne „merken“ gelten Plugins nur, solange die App läuft.
    pub fn forget_except(&mut self, running: &HashSet<String>) -> bool {
        if self.remember {
            return false;
        }
        let before = self.apps.len();
        self.apps.retain(|k, _| running.contains(k));
        self.apps.len() != before
    }

    /// Gesicherte Einstellungen eines Plugins einer App eintragen. `true`, wenn neu.
    pub fn set_state(&mut self, key: &str, id: &str, state: Option<String>) -> bool {
        let state = state.filter(|s| !s.is_empty() && s.len() <= MAX_STATE);
        let Some(slot) = self.apps.get_mut(key).and_then(|a| a.chain.iter_mut().find(|s| s.id == id)) else {
            return false;
        };
        if state.is_none() || slot.state == state {
            return false;
        }
        slot.state = state;
        true
    }

    /// Eigenen Plugin-Ordner hinzufügen. `true`, wenn er neu ist.
    pub fn add_folder(&mut self, path: &str) -> bool {
        let Some(p) = clean_folder(path) else {
            return false;
        };
        if self.folders.len() >= MAX_FOLDERS || self.folders.contains(&p) {
            return false;
        }
        self.folders.push(p);
        true
    }

    /// Eigenen Plugin-Ordner entfernen. `true`, wenn es ihn gab.
    pub fn remove_folder(&mut self, path: &str) -> bool {
        let before = self.folders.len();
        let p = clean_folder(path).unwrap_or_default();
        self.folders.retain(|f| *f != p);
        self.folders.len() != before
    }

    pub fn set_enabled(&mut self, id: &str, on: bool) -> bool {
        if !valid_id(id) {
            return false;
        }
        if on { self.enabled.insert(id.to_string()) } else { self.enabled.remove(id) }
    }
}

// ---------- Echtzeit ----------

/// Ein geladenes Plugin im Audio-Thread, egal welches Format.
pub trait Effect: Send {
    /// Vor dem Einsatz, nicht im Audio-Thread: Abtastrate und größte Pufferlänge.
    fn prepare(&mut self, sample_rate: f64, max_frames: usize) -> Result<(), String>;
    /// Im Audio-Thread: Stereo an Ort und Stelle verarbeiten. Nicht blockieren, keinen
    /// Speicher anfordern. `false`: hat nicht geklappt, der Ton bleibt unverändert.
    fn process(&mut self, left: &mut [f32], right: &mut [f32]) -> bool;
    /// Verzögerung in Sekunden.
    fn latency(&self) -> f64 {
        0.0
    }
}

/// Wie es einem geladenen Plugin geht (für die Anzeige und den Fehlerbericht).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Health {
    /// Lässt es sich nicht einstellen, oder schlägt seine Rechnung fehl? Dann läuft der
    /// Ton unverändert an ihm vorbei.
    pub broken: bool,
    /// Einzelheiten für den Fehlerbericht (Englisch).
    pub detail: String,
}

/// Dasselbe Plugin von außen bedient (nicht im Audio-Thread): Einstellungen sichern,
/// Fenster öffnen. Fällt es weg, schließt sich sein Fenster.
pub trait Control: Send {
    /// Aktuelle Einstellungen als Text (für plugins.json).
    fn state(&self) -> Option<String>;
    /// Fenster des Plugins zeigen. Kehrt sofort zurück; das Fenster erscheint kurz danach.
    fn open_window(&self, title: &str) -> Result<(), String>;
    /// Wie es dem Plugin gerade geht. Muss schnell sein (wird oft gefragt).
    fn health(&self) -> Health {
        Health::default()
    }
}

/// Ein frisch geladenes Plugin: der Teil für den Ton und der Teil für die Bedienung.
pub struct Loaded {
    pub effect: Box<dyn Effect>,
    pub control: Box<dyn Control>,
}

/// Ein Glied der Kette im Audio-Thread.
struct Link {
    effect: Box<dyn Effect>,
    on: bool,
    /// Für die aktuelle Abtastrate eingestellt.
    ready: bool,
}

/// Die Plugins einer App, wie sie gerade laufen, mit Platz für den Ton.
#[derive(Default)]
pub struct Chain {
    links: Vec<Link>,
    left: Vec<f32>,
    right: Vec<f32>,
    sample_rate: f64,
}

impl Chain {
    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn len(&self) -> usize {
        self.links.len()
    }

    pub fn is_empty(&self) -> bool {
        self.links.is_empty()
    }

    /// Alle Plugins auf eine (neue) Abtastrate einstellen. Nicht im Audio-Thread.
    pub fn prepare(&mut self, sample_rate: f64) {
        self.sample_rate = sample_rate;
        for l in &mut self.links {
            l.ready = sample_rate > 0.0 && l.effect.prepare(sample_rate, MAX_FRAMES).is_ok();
        }
    }

    /// Plugin an Stelle `at` einfügen (ist die Abtastrate bekannt, wird es gleich
    /// eingestellt). Gibt zurück, ob es bereit ist.
    pub fn insert(&mut self, at: usize, mut effect: Box<dyn Effect>, on: bool) -> bool {
        if self.left.is_empty() {
            self.left = vec![0.0; MAX_BUFFER];
            self.right = vec![0.0; MAX_BUFFER];
            self.links.reserve(MAX_SLOTS);
        }
        let ready = self.sample_rate > 0.0 && effect.prepare(self.sample_rate, MAX_FRAMES).is_ok();
        self.links.insert(at.min(self.links.len()), Link { effect, on, ready });
        ready
    }

    /// Plugin an Stelle `at` herausnehmen (zum Wegwerfen außerhalb der Sperre).
    pub fn remove(&mut self, at: usize) -> Option<Box<dyn Effect>> {
        (at < self.links.len()).then(|| self.links.remove(at).effect)
    }

    /// Neu ordnen: Das i-te Glied danach ist das bisherige an Stelle `order[i]`. Ohne
    /// gültige Reihenfolge (keine Umstellung aller Glieder) bleibt alles, wie es ist.
    pub fn reorder(&mut self, order: &[usize]) -> bool {
        let n = self.links.len();
        let mut seen = vec![false; n];
        if order.len() != n || order.iter().any(|&i| i >= n || std::mem::replace(&mut seen[i], true)) {
            return false;
        }
        let mut old: Vec<Option<Link>> = self.links.drain(..).map(Some).collect();
        self.links.extend(order.iter().filter_map(|&i| old[i].take()));
        true
    }

    pub fn set_on(&mut self, at: usize, on: bool) {
        if let Some(l) = self.links.get_mut(at) {
            l.on = on;
        }
    }

    /// Ist das Plugin an Stelle `at` für die aktuelle Abtastrate eingestellt?
    pub fn ready(&self, at: usize) -> bool {
        self.links.get(at).is_some_and(|l| l.ready)
    }

    /// Läuft gerade etwas?
    pub fn active(&self) -> bool {
        self.links.iter().any(|l| l.on && l.ready)
    }

    /// Gesamte Verzögerung der laufenden Plugins in Sekunden.
    pub fn latency(&self) -> f64 {
        let each = self.links.iter().filter(|l| l.on && l.ready).map(|l| l.effect.latency());
        each.filter(|x| x.is_finite() && *x > 0.0).sum()
    }

    /// Tap-Kanäle kopieren, durch die Plugins schicken. Gibt die Zahl der Frames zurück.
    fn run(&mut self, tap_l: Option<ChanRef>, tap_r: Option<ChanRef>) -> usize {
        let frames = tap_l.map_or(0, |c| c.frames()).min(self.left.len()).min(self.right.len());
        for f in 0..frames {
            let l = tap_l.and_then(|c| c.get(f)).filter(|x| x.is_finite()).unwrap_or(0.0);
            self.left[f] = l;
            self.right[f] = tap_r.and_then(|c| c.get(f)).filter(|x| x.is_finite()).unwrap_or(l);
        }
        let (left, right) = (&mut self.left[..frames], &mut self.right[..frames]);
        for (l, r) in left.chunks_mut(MAX_FRAMES).zip(right.chunks_mut(MAX_FRAMES)) {
            for link in self.links.iter_mut().filter(|l| l.on && l.ready) {
                link.effect.process(l, r);
            }
        }
        // Ein Plugin, das Unsinn liefert, darf nicht laut knallen.
        for x in left.iter_mut().chain(right.iter_mut()) {
            *x = if x.is_finite() { x.clamp(-4.0, 4.0) } else { 0.0 };
        }
        frames
    }
}

/// Zähler einer Kette für den Fehlerbericht.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChainStats {
    /// Puffer, die durch die Kette kamen.
    pub calls: u64,
    /// Davon mit laufenden Plugins.
    pub with_plugins: u64,
    /// Davon ohne Plugins, weil die Kette gerade geändert wurde.
    pub busy: u64,
}

/// Die Kette, geteilt zwischen Mixer und Audio-Thread.
///
/// Der Audio-Thread wartet nie: Ist die Kette gerade gesperrt (der Mixer ändert sie),
/// läuft der Ton für diesen einen Puffer ohne Plugins weiter. Der Mixer sperrt sie
/// deshalb nur, wenn sich wirklich etwas ändert.
#[derive(Default)]
pub struct SharedChain {
    inner: Mutex<Chain>,
    calls: AtomicU64,
    with_plugins: AtomicU64,
    busy: AtomicU64,
}

impl fmt::Debug for SharedChain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SharedChain")
    }
}

impl SharedChain {
    /// Für Änderungen (nicht im Audio-Thread).
    pub fn with<R>(&self, f: impl FnOnce(&mut Chain) -> R) -> R {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g)
    }

    /// Beim Bauen einer Umleitung: Plugins auf die Abtastrate des Geräts einstellen,
    /// falls sie sich geändert hat.
    pub fn set_sample_rate(&self, sample_rate: f64) {
        self.with(|c| {
            if c.sample_rate() != sample_rate {
                c.prepare(sample_rate);
            }
        });
    }

    /// Zähler für den Fehlerbericht.
    pub fn stats(&self) -> ChainStats {
        ChainStats {
            calls: self.calls.load(Ordering::Relaxed),
            with_plugins: self.with_plugins.load(Ordering::Relaxed),
            busy: self.busy.load(Ordering::Relaxed),
        }
    }

    /// Im Audio-Thread: wie [`dsp::render_all`], aber mit den Plugins dazwischen.
    pub fn render_all<'a, 'b, I, O>(&self, inputs: I, outputs: O, skip_in: usize, route: Route, start: f32, target: f32) -> f32
    where
        I: IntoIterator<Item = (&'a [f32], usize)> + Clone,
        O: IntoIterator<Item = (&'b mut [f32], usize)>,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let mut guard = match self.inner.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                self.busy.fetch_add(1, Ordering::Relaxed);
                return dsp::render_all(inputs, outputs, skip_in, route, start, target);
            }
        };
        if !guard.active() {
            drop(guard);
            return dsp::render_all(inputs, outputs, skip_in, route, start, target);
        }
        self.with_plugins.fetch_add(1, Ordering::Relaxed);
        let (tap_l, tap_r) = dsp::tap_pair(inputs, skip_in);
        let frames = guard.run(tap_l, tap_r);
        let l = ChanRef::new(&guard.left[..frames], 1, 0);
        let r = ChanRef::new(&guard.right[..frames], 1, 0);
        dsp::render_sources(outputs, route, l, r, start, target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test-Effekt: multipliziert, zählt Aufrufe.
    struct Times(f32, usize);
    impl Effect for Times {
        fn prepare(&mut self, sr: f64, _: usize) -> Result<(), String> {
            if sr > 0.0 { Ok(()) } else { Err("keine Rate".into()) }
        }
        fn process(&mut self, l: &mut [f32], r: &mut [f32]) -> bool {
            self.1 += 1;
            l.iter_mut().chain(r.iter_mut()).for_each(|x| *x *= self.0);
            true
        }
        fn latency(&self) -> f64 {
            0.002
        }
    }

    fn slot(id: &str, on: bool) -> Slot {
        Slot { id: id.into(), name: "N".into(), maker: "M".into(), on, state: None }
    }

    #[test]
    fn ids() {
        assert!(valid_id("au:aufx:nbeq:appl"));
        assert!(valid_id("clap:com.u-he.diva"));
        assert!(!valid_id("au:"));
        assert!(!valid_id("aufx:nbeq"));
        assert!(!valid_id("au:a\nb"));
        assert!(!valid_id(&format!("au:{}", "x".repeat(300))));
    }

    #[test]
    fn plugin_folders() {
        assert_eq!(
            clean_folder("/Users/a/Plugins/").as_deref(),
            Some("/Users/a/Plugins")
        );
        assert_eq!(
            clean_folder(" /Volumes/Studio ").as_deref(),
            Some("/Volumes/Studio")
        );
        for bad in [
            "",
            "/",
            "relative/path",
            "~/Music",
            "/a/../b",
            "/a/./b",
            "/a\nb",
            &format!("/{}", "x".repeat(1100)),
        ] {
            assert_eq!(clean_folder(bad), None, "{bad:?}");
        }
        let mut c = FxConfig::default();
        assert!(c.add_folder("/Users/a/Plugins/"));
        assert!(!c.add_folder("/Users/a/Plugins"), "schon da");
        assert!(!c.add_folder("Plugins"), "kein ganzer Pfad");
        assert!(c.add_folder("/Volumes/Studio"));
        assert_eq!(c.folders, ["/Users/a/Plugins", "/Volumes/Studio"]);
        assert_eq!(FxConfig::parse(&c.to_json()), c);
        // Auch ohne „merken“ bleiben die Ordner
        c.remember = false;
        assert_eq!(FxConfig::parse(&c.to_json()).folders, c.folders);
        assert!(c.remove_folder("/Users/a/Plugins/"));
        assert!(!c.remove_folder("/Users/a/Plugins"));
        assert_eq!(c.folders, ["/Volumes/Studio"]);
        for i in 0..MAX_FOLDERS + 3 {
            c.add_folder(&format!("/f{i}"));
        }
        assert_eq!(c.folders.len(), MAX_FOLDERS);
        // Kaputtes in der Datei fällt weg, doppelte auch
        let raw = br#"{"folders": ["/a", "/a/", 3, "rel", "/b"]}"#;
        assert_eq!(FxConfig::parse(raw).folders, ["/a", "/b"]);
        // Anzeige mit „~“
        let home = Some("/Users/someone/");
        assert_eq!(
            shown_path("/Users/someone/Music/Plugins", home),
            "~/Music/Plugins"
        );
        assert_eq!(shown_path("/Users/someone", home), "~");
        assert_eq!(shown_path("/Users/someone2/x", home), "/Users/someone2/x");
        assert_eq!(shown_path("/Volumes/Studio", home), "/Volumes/Studio");
        assert_eq!(shown_path("/x", Some("/")), "/x");
        assert_eq!(shown_path("/x", None), "/x");
    }

    #[test]
    fn file_roundtrip_and_repair() {
        let d = FxConfig::default();
        assert!(d.remember && d.enabled.is_empty() && d.apps.is_empty());
        assert_eq!(FxConfig::parse(b"kaputt"), d);
        assert_eq!(FxConfig::parse(b"[]"), d);
        let mut c = d.clone();
        c.enabled.insert("au:aufx:nbeq:appl".into());
        let mut s = slot("au:aufx:nbeq:appl", true);
        s.state = Some("QUJD".into());
        c.apps.insert("a.app".into(), AppFx { open: true, chain: vec![s, slot("au:aufx:dely:appl", false)] });
        assert_eq!(FxConfig::parse(&c.to_json()), c);
        // Ohne „merken“: keine Apps in der Datei, und eine solche Datei bringt keine mit
        c.remember = false;
        let back = FxConfig::parse(&c.to_json());
        assert!(!back.remember && back.apps.is_empty() && back.enabled == c.enabled);
        let raw = json!({"remember": false, "apps": {"a": {"chain": [{"id": "au:x"}]}}}).to_string();
        assert!(FxConfig::parse(raw.as_bytes()).apps.is_empty());
        // Kaputte Einträge fallen weg, der Rest bleibt
        let raw = br#"{"remember": "ja", "enabled": ["au:x", 3, "bad", ""],
            "apps": {"": {"chain": [{"id": "au:x"}]}, "b.app": {"chain": [{"id": "au:x", "on": "nein", "state": ""}, {"id": 5}, {"name": "ohne id"}]},
                     "c.app": {"chain": []}, "d.app": 7}}"#;
        let p = FxConfig::parse(raw);
        assert!(p.remember);
        assert_eq!(p.enabled.iter().collect::<Vec<_>>(), vec!["au:x"]);
        assert_eq!(p.apps.len(), 1);
        let b = &p.apps["b.app"];
        assert_eq!(b.chain, vec![Slot { id: "au:x".into(), name: "au:x".into(), maker: String::new(), on: true, state: None }]);
        assert!(!b.open);
        // Doppelte fallen weg
        let p = FxConfig::parse(br#"{"apps": {"a": {"chain": [{"id": "au:x"}, {"id": "au:y"}, {"id": "au:x"}]}}}"#);
        assert_eq!(p.apps["a"].chain.len(), 2);
        // Höchstens MAX_SLOTS
        let many: Vec<Value> = (0..20).map(|i| json!({"id": format!("au:{i}")})).collect();
        let p = FxConfig::parse(json!({"apps": {"a": {"chain": many}}}).to_string().as_bytes());
        assert_eq!(p.apps["a"].chain.len(), MAX_SLOTS);
    }

    #[test]
    fn changes() {
        let mut c = FxConfig::default();
        let fx = AppFx { open: false, chain: vec![slot("au:a", true)] };
        assert!(c.set_app("a", fx.clone()));
        assert!(!c.set_app("a", fx.clone()), "gleich: nichts zu speichern");
        let mut big = fx.clone();
        big.chain[0].state = Some("x".repeat(MAX_STATE + 1));
        big.chain.push(slot("ungültig", true));
        big.chain.push(slot("au:a", false));
        assert!(!c.set_app("a", big), "zu großer Zustand, ungültige Kennung und Doppelte fallen weg");
        // Zustand sichern
        assert!(c.set_state("a", "au:a", Some("S1".into())));
        assert!(!c.set_state("a", "au:a", Some("S1".into())));
        assert!(!c.set_state("a", "au:a", None), "nichts geliefert: alten behalten");
        assert!(!c.set_state("a", "au:a", Some("x".repeat(MAX_STATE + 1))));
        assert!(!c.set_state("a", "au:fehlt", Some("S".into())));
        assert!(!c.set_state("b", "au:a", Some("S".into())));
        assert_eq!(c.app("a").unwrap().chain[0].state.as_deref(), Some("S1"));
        assert!(!c.set_app("", fx.clone()), "ohne Schlüssel: nichts");
        assert!(c.set_app("a", AppFx::default()));
        assert!(c.app("a").is_none());
        assert!(!c.set_app("a", AppFx::default()));
        // merken aus: nur laufende Apps behalten
        c.set_app("a", fx.clone());
        c.set_app("b", fx);
        let running: HashSet<String> = ["a".to_string()].into();
        assert!(!c.forget_except(&running), "merken an: alles bleibt");
        c.remember = false;
        assert!(c.forget_except(&running));
        assert!(c.app("a").is_some() && c.app("b").is_none());
        // aktivieren
        assert!(c.set_enabled("au:a", true));
        assert!(!c.set_enabled("au:a", true));
        assert!(!c.set_enabled("kaputt", true));
        assert!(c.set_enabled("au:a", false));
        // aktiv nur, wenn eingeschaltet und vorhanden
        let installed: HashSet<String> = ["au:a".to_string()].into();
        assert!(AppFx { open: false, chain: vec![slot("au:a", true)] }.active(&installed));
        assert!(!AppFx { open: false, chain: vec![slot("au:a", false)] }.active(&installed));
        assert!(!AppFx { open: false, chain: vec![slot("au:b", true)] }.active(&installed));
    }

    #[test]
    fn chain_in_realtime() {
        let shared = SharedChain::default();
        let route = Route { out_l: 0, out_r: 1 };
        let tap = [0.5f32, -0.5, 0.25, -0.25];
        let mut out = [9.0f32; 4];
        let render = |shared: &SharedChain, tap: &[f32], ch: usize, out: &mut [f32]| {
            shared.render_all([(tap, ch)], [(out, 2usize)], 0, route, 1.0, 1.0)
        };
        // Ohne Plugins: wie bisher
        assert_eq!(render(&shared, &tap, 2, &mut out), 1.0);
        assert_eq!(out, tap);
        // Eingefügt, bevor die Abtastrate bekannt ist: noch nicht bereit, Ton unverändert
        shared.with(|c| {
            assert!(c.is_empty());
            assert!(!c.insert(0, Box::new(Times(2.0, 0)), true));
            assert!(!c.insert(9, Box::new(Times(10.0, 0)), false), "Stelle zu groß: ans Ende");
            assert_eq!(c.len(), 2);
            assert!(!c.active() && c.latency() == 0.0);
        });
        render(&shared, &tap, 2, &mut out);
        assert_eq!(out, tap);
        shared.set_sample_rate(48_000.0);
        shared.with(|c| {
            assert_eq!(c.sample_rate(), 48_000.0);
            assert!(c.ready(0) && c.ready(1) && !c.ready(2));
            assert!((c.latency() - 0.002).abs() < 1e-12, "nur das eingeschaltete zählt");
        });
        render(&shared, &tap, 2, &mut out);
        assert_eq!(out, [1.0, -1.0, 0.5, -0.5]);
        // Gesperrt: Ton läuft ohne Plugins weiter, nichts hängt
        let guard = shared.inner.lock().unwrap();
        render(&shared, &tap, 2, &mut out);
        assert_eq!(out, tap);
        drop(guard);
        // Plugin liefert Unsinn: wird begrenzt bzw. still
        shared.with(|c| {
            assert!(c.remove(0).is_some() && c.remove(5).is_none());
            assert!(c.insert(0, Box::new(Times(100.0, 0)), true), "Abtastrate bekannt: sofort bereit");
        });
        render(&shared, &tap, 2, &mut out);
        assert_eq!(out, [4.0, -4.0, 4.0, -4.0]);
        shared.with(|c| {
            c.remove(0);
            c.insert(0, Box::new(Times(f32::INFINITY, 0)), true);
        });
        render(&shared, &tap, 2, &mut out);
        assert_eq!(out, [0.0; 4]);
        // Lässt sich nicht einstellen: läuft nicht mit
        shared.with(|c| {
            c.remove(0);
            c.insert(0, Box::new(Times(2.0, 0)), true);
            c.prepare(0.0);
            assert!(!c.active());
        });
        render(&shared, &tap, 2, &mut out);
        assert_eq!(out, tap);
        // Aus- und einschalten
        shared.set_sample_rate(44_100.0);
        shared.with(|c| c.set_on(0, false));
        render(&shared, &tap, 2, &mut out);
        assert_eq!(out, tap);
        shared.with(|c| {
            c.set_on(0, true);
            c.set_on(7, true);
        });
        // Mono-Tap: rechts wie links; lange Puffer in Stücken, zu lange auf MAX_BUFFER begrenzt
        let long = vec![0.25f32; MAX_BUFFER + 10];
        let mut out = vec![1.0f32; (MAX_BUFFER + 10) * 2];
        render(&shared, &long, 1, &mut out);
        assert!(out[..MAX_BUFFER * 2].iter().all(|&x| x == 0.5));
        assert!(out[MAX_BUFFER * 2..].iter().all(|&x| x == 0.0), "ohne Quelle still");
        // Zähler für den Fehlerbericht
        assert_eq!(shared.stats(), ChainStats { calls: 9, with_plugins: 4, busy: 1 });
        assert_eq!(format!("{shared:?}"), "SharedChain");
    }

    #[test]
    fn reorder_chain() {
        let shared = SharedChain::default();
        shared.set_sample_rate(48_000.0);
        // Reihenfolge sichtbar machen: „mal 2“ und „plus 0,25“ vertauscht ergeben anderes.
        struct Plus(f32);
        impl Effect for Plus {
            fn prepare(&mut self, _: f64, _: usize) -> Result<(), String> {
                Ok(())
            }
            fn process(&mut self, l: &mut [f32], r: &mut [f32]) -> bool {
                l.iter_mut().chain(r.iter_mut()).for_each(|x| *x += self.0);
                true
            }
        }
        shared.with(|c| {
            c.insert(0, Box::new(Times(2.0, 0)), true);
            c.insert(1, Box::new(Plus(0.25)), true);
            c.insert(2, Box::new(Times(1.0, 0)), false);
        });
        let route = Route { out_l: 0, out_r: 1 };
        let render = |shared: &SharedChain| {
            let mut out = [0.0f32; 2];
            shared.render_all([(&[0.5f32, 0.5][..], 2usize)], [(&mut out[..], 2usize)], 0, route, 1.0, 1.0);
            out[0]
        };
        assert_eq!(render(&shared), 1.25, "0,5 · 2 + 0,25");
        assert!(shared.with(|c| c.reorder(&[1, 0, 2])));
        assert_eq!(render(&shared), 1.5, "(0,5 + 0,25) · 2");
        shared.with(|c| {
            assert!(c.ready(0) && c.ready(1) && c.ready(2), "bleiben eingestellt");
            assert!(!c.reorder(&[0, 0, 1]), "doppelt");
            assert!(!c.reorder(&[0, 1]), "zu kurz");
            assert!(!c.reorder(&[0, 1, 3]), "zu groß");
            assert_eq!(c.len(), 3);
        });
        assert_eq!(render(&shared), 1.5, "ungültig: nichts geändert");
    }

    #[test]
    fn health_by_default() {
        struct Plain;
        impl Control for Plain {
            fn state(&self) -> Option<String> {
                None
            }
            fn open_window(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
        }
        let p = Plain;
        assert_eq!(p.health(), Health::default());
        assert!(!p.health().broken && p.state().is_none() && p.open_window("x").is_ok());
    }
}
