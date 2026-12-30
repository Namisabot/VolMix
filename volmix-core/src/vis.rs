//! Visualizer: Bilder zur Musik auf dem Desktop.
//!
//! Hier steht, was dazu gespeichert wird (visualizer.json), was davon beim Zeichnen
//! gilt, wie VolMix mit seinem Hilfsprogramm spricht (das zeichnet, damit ein Fehler der
//! Grafik den Mixer nicht mitreißt) und wie die große Preset-Sammlung heißt und geprüft
//! wird. Gezeichnet wird in `volmix-visualizer` mit der Engine Lactea.
//!
//! Die Einstellungen und ihre Standardwerte, das Verzeichnis der Sammlung und deren
//! Prüfung folgen dem Musikplayer infrasonic
//! (<https://github.com/FionaPreroll/infrasonic>).

use std::io::{self, BufRead, Read};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::fx::clean_folder;

/// Kennung des mitgelieferten CLAP-Plugins. Hängt es an einer App, bewegt nur deren Ton
/// das Bild; sonst der Ton des ganzen Macs.
pub const PLUGIN_ID: &str = "clap:com.namisabot.volmix.visualizer";

/// So lange bleibt ein Preset höchstens (Sekunden); 0 = bis man selbst wechselt.
pub const MAX_SECONDS: u32 = 120;
/// Längstes Überblenden, in Zehntelsekunden.
pub const MAX_BLEND: u32 = 100;
pub const MIN_FPS: u32 = 15;
pub const MAX_FPS: u32 = 60;
/// So lange wartet das Bild höchstens auf den Ton (Millisekunden), für Ausgaben mit
/// Verzögerung wie Bluetooth.
pub const MAX_DELAY_MS: u32 = 500;
/// Ohne „Volle Auflösung“ ist die längere Seite des Bildes höchstens so lang (Pixel).
pub const MAX_SIDE: u32 = 1280;
/// Sparmodus: so viele Bilder pro Sekunde, in halber Auflösung.
pub const SAVER_FPS: u32 = 15;
/// Höchstens so viele eigene Preset-Ordner.
pub const MAX_FOLDERS: usize = 16;
/// Längster Name eines Bildschirms.
const MAX_SCREEN: usize = 200;

/// Alles aus visualizer.json.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VisConfig {
    /// Auf dem Desktop anzeigen?
    pub on: bool,
    /// Presets wechseln von selbst (nach `seconds`)? Aus: das Preset bleibt.
    pub auto: bool,
    /// Sekunden, die ein Preset bleibt; 0 = bis man selbst wechselt.
    pub seconds: u32,
    /// Zehntelsekunden, in denen ein Preset ins nächste übergeht; 0 = harter Schnitt.
    pub blend: u32,
    /// Bilder pro Sekunde
    pub fps: u32,
    /// Millisekunden, die das Bild auf den Ton wartet
    pub delay_ms: u32,
    /// Volle Auflösung des Bildschirms statt höchstens [`MAX_SIDE`] Pixel
    pub hd: bool,
    /// Sparmodus: [`SAVER_FPS`] Bilder pro Sekunde in halber Auflösung
    pub saver: bool,
    /// Auch im Akkubetrieb zeichnen
    pub battery: bool,
    /// Bildrate in den Einstellungen anzeigen
    pub show_fps: bool,
    /// Beim Start nach einer neueren Preset-Sammlung suchen
    pub updates: bool,
    /// Name des Bildschirms; leer = Hauptbildschirm
    pub screen: String,
    /// Eigene Ordner mit Presets (.milk) oder ZIP-Dateien mit Presets
    pub folders: Vec<String>,
}

impl Default for VisConfig {
    fn default() -> Self {
        Self {
            on: false,
            auto: true,
            seconds: 30,
            blend: 25,
            fps: 30,
            delay_ms: 0,
            hd: false,
            saver: false,
            battery: false,
            show_fps: false,
            updates: false,
            screen: String::new(),
            folders: Vec::new(),
        }
    }
}

/// Name eines Bildschirms prüfen: ohne Steuerzeichen, nicht zu lang.
fn clean_screen(name: &str) -> Option<String> {
    let name = name.trim();
    (name.chars().count() <= MAX_SCREEN && !name.chars().any(char::is_control)).then(|| name.to_string())
}

/// Ganze Zahl aus JSON im Bereich `min..=max` (Kommazahlen werden gerundet, alles andere
/// zählt nicht).
fn number(v: &Value, min: u32, max: u32) -> Option<u32> {
    let n = v.as_f64().filter(|n| n.is_finite())?;
    Some((n.round().clamp(f64::from(min), f64::from(max))) as u32)
}

impl VisConfig {
    /// Liest visualizer.json. Was fehlt oder kaputt ist, bekommt den Standardwert.
    pub fn parse(bytes: &[u8]) -> Self {
        let mut config = Self::default();
        if let Ok(value) = serde_json::from_slice::<Value>(bytes) {
            config.apply(&value);
            if let Some(list) = value.get("folders").and_then(Value::as_array) {
                for path in list.iter().filter_map(Value::as_str) {
                    config.add_folder(path);
                }
            }
        }
        config
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).unwrap_or_default()
    }

    /// Übernimmt einzelne Werte aus `change` (von der Oberfläche oder aus der Datei), jeden
    /// in seinem gültigen Bereich. Unbekanntes und Falsches bleibt ohne Wirkung. Die Ordner
    /// ändern nur [`Self::add_folder`] und [`Self::remove_folder`]. `true`, wenn sich etwas
    /// geändert hat.
    pub fn apply(&mut self, change: &Value) -> bool {
        let Some(map) = change.as_object() else { return false };
        let before = self.clone();
        let flag = |map: &Map<String, Value>, key: &str, to: &mut bool| {
            if let Some(v) = map.get(key).and_then(Value::as_bool) {
                *to = v;
            }
        };
        flag(map, "on", &mut self.on);
        flag(map, "auto", &mut self.auto);
        flag(map, "hd", &mut self.hd);
        flag(map, "saver", &mut self.saver);
        flag(map, "battery", &mut self.battery);
        flag(map, "show_fps", &mut self.show_fps);
        flag(map, "updates", &mut self.updates);
        let num = |map: &Map<String, Value>, key: &str, min: u32, max: u32, to: &mut u32| {
            if let Some(n) = map.get(key).and_then(|v| number(v, min, max)) {
                *to = n;
            }
        };
        num(map, "seconds", 0, MAX_SECONDS, &mut self.seconds);
        num(map, "blend", 0, MAX_BLEND, &mut self.blend);
        num(map, "fps", MIN_FPS, MAX_FPS, &mut self.fps);
        num(map, "delay_ms", 0, MAX_DELAY_MS, &mut self.delay_ms);
        if let Some(name) = map.get("screen").and_then(Value::as_str).and_then(clean_screen) {
            self.screen = name;
        }
        *self != before
    }

    /// Eigenen Preset-Ordner dazunehmen. `false`, wenn der Pfad nicht taugt, schon dabei
    /// ist oder die Liste voll ist.
    pub fn add_folder(&mut self, path: &str) -> bool {
        let Some(path) = clean_folder(path) else { return false };
        if self.folders.len() >= MAX_FOLDERS || self.folders.contains(&path) {
            return false;
        }
        self.folders.push(path);
        true
    }

    pub fn remove_folder(&mut self, path: &str) -> bool {
        let before = self.folders.len();
        self.folders.retain(|f| f != path);
        self.folders.len() != before
    }

    /// Was davon beim Zeichnen gilt.
    pub fn draw(&self) -> Draw {
        Draw {
            auto: self.auto,
            seconds: self.seconds,
            blend: self.blend,
            fps: if self.saver { SAVER_FPS } else { self.fps },
            max_side: if self.hd { 0 } else { MAX_SIDE },
            half: self.saver,
            delay_ms: self.delay_ms,
            battery: self.battery,
            screen: self.screen.clone(),
        }
    }
}

/// Die Einstellungen, wie das Hilfsprogramm sie zum Zeichnen braucht.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draw {
    pub auto: bool,
    pub seconds: u32,
    /// Zehntelsekunden
    pub blend: u32,
    pub fps: u32,
    /// Längere Seite des Bildes höchstens so lang; 0 = wie der Bildschirm
    pub max_side: u32,
    /// Halbe Auflösung (Sparmodus)
    pub half: bool,
    pub delay_ms: u32,
    /// Auch im Akkubetrieb zeichnen
    pub battery: bool,
    pub screen: String,
}

impl Default for Draw {
    fn default() -> Self {
        VisConfig::default().draw()
    }
}

impl Draw {
    /// Größe des gezeichneten Bildes für ein Fenster von `width` × `height` Pixeln: nie
    /// größer als das Fenster, im selben Seitenverhältnis, mindestens 16 Pixel.
    pub fn picture(&self, width: u32, height: u32) -> (u32, u32) {
        let (w, h) = (width.max(1), height.max(1));
        let longest = w.max(h);
        let mut limit = if self.max_side == 0 { longest } else { self.max_side.min(longest) };
        if self.half {
            limit = limit.div_ceil(2);
        }
        let limit = limit.clamp(16.min(longest), longest);
        let scale = f64::from(limit) / f64::from(longest);
        let side = |v: u32| ((f64::from(v) * scale).round() as u32).clamp(1, v);
        (side(w), side(h))
    }
}

/// Was VolMix seinem Hilfsprogramm sagt: je eine Zeile JSON auf dessen Eingabe. Endet die
/// Eingabe (VolMix ist weg), beendet sich das Hilfsprogramm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Einstellungen zum Zeichnen
    Draw(Draw),
    /// Woher die Presets kommen: die große Sammlung (ZIP-Datei, wenn geladen) und die
    /// eigenen Ordner. Die mitgelieferten Presets sind immer dabei.
    Sources { collection: Option<String>, folders: Vec<String> },
    /// Nächstes (1) oder voriges (−1) Preset
    Step { dir: i32 },
    Quit,
}

impl Command {
    /// Eine Zeile für die Eingabe des Hilfsprogramms (mit Zeilenende).
    pub fn line(&self) -> String {
        let mut line = serde_json::to_string(self).unwrap_or_default();
        line.push('\n');
        line
    }

    pub fn parse(line: &str) -> Option<Self> {
        (line.len() <= MAX_LINE).then(|| serde_json::from_str(line.trim()).ok())?
    }
}

/// Längste Zeile zwischen VolMix und dem Hilfsprogramm (die Ordnerliste passt hinein).
pub const MAX_LINE: usize = 64 * 1024;

/// Liest die nächste Zeile aus `from`, ohne ihr Zeilenende; `None` am Ende. Die Gegenseite
/// ist ein anderer Prozess: Zeilen über [`MAX_LINE`] werden überlesen, statt Speicher zu
/// füllen.
pub fn read_line(from: &mut impl BufRead) -> io::Result<Option<String>> {
    loop {
        let mut line = Vec::new();
        if from.by_ref().take(MAX_LINE as u64 + 1).read_until(b'\n', &mut line)? == 0 {
            return Ok(None);
        }
        let whole = line.last() == Some(&b'\n');
        if whole || line.len() <= MAX_LINE {
            if whole {
                line.pop();
            }
            return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
        }
        // Zu lang: den Rest der Zeile überlesen.
        loop {
            let rest = from.fill_buf()?;
            if rest.is_empty() {
                return Ok(None);
            }
            let end = rest.iter().position(|b| *b == b'\n');
            let used = end.map_or(rest.len(), |at| at + 1);
            from.consume(used);
            if end.is_some() {
                break;
            }
        }
    }
}

/// Nach so langer Stille verschwindet das Bild.
pub const SILENCE: Duration = Duration::from_secs(3);
/// So lange dauert das Ein- und Ausblenden.
const FADE: Duration = Duration::from_millis(600);

/// Soll das Bild zu sehen sein? Nur solange Ton läuft und, wenn nicht anders gewünscht,
/// nicht im Akkubetrieb.
pub fn wanted(silent_for: Duration, on_battery: bool, draw: &Draw) -> bool {
    silent_for < SILENCE && (draw.battery || !on_battery)
}

/// Blendet das Bild weich ein und aus.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Curtain {
    alpha: f32,
}

impl Curtain {
    /// Ein Schritt nach `passed` Zeit in Richtung „zu sehen“ (`show`) oder „weg“. Liefert
    /// die Deckkraft von 0 (weg) bis 1.
    pub fn step(&mut self, show: bool, passed: Duration) -> f32 {
        let change = (passed.as_secs_f32() / FADE.as_secs_f32()).clamp(0.0, 1.0);
        self.alpha = if show { (self.alpha + change).min(1.0) } else { (self.alpha - change).max(0.0) };
        self.alpha
    }

    pub fn alpha(&self) -> f32 {
        self.alpha
    }
}
/// Längster Name eines Presets und längste Fehlermeldung in einer Meldung.
const MAX_TEXT: usize = 300;

/// Was das Hilfsprogramm meldet: je eine Zeile JSON auf seiner Ausgabe, höchstens einmal
/// pro Sekunde und wenn sich etwas ändert.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// Name des Presets auf dem Bildschirm (leer: keins)
    pub preset: String,
    /// Bilder pro Sekunde in der letzten Sekunde
    pub fps: f32,
    /// Ist das Bild gerade zu sehen? (Nicht bei Stille oder im Akkubetrieb.)
    pub showing: bool,
    /// So viele Presets stehen zur Wahl.
    pub presets: u32,
    /// Warum nichts gezeichnet wird, falls es nicht geht (Englisch, fürs Protokoll)
    pub error: Option<String>,
}

fn short(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect()
}

impl Status {
    pub fn line(&self) -> String {
        let mut line = serde_json::to_string(self).unwrap_or_default();
        line.push('\n');
        line
    }

    /// Liest eine Meldung. Sie kommt aus einem anderen Prozess, darum werden Texte gekürzt
    /// und Zahlen begrenzt.
    pub fn parse(line: &str) -> Option<Self> {
        if line.len() > MAX_LINE {
            return None;
        }
        let s: Status = serde_json::from_str(line.trim()).ok()?;
        Some(Self {
            preset: short(&s.preset),
            fps: if s.fps.is_finite() { s.fps.clamp(0.0, 1000.0) } else { 0.0 },
            showing: s.showing,
            presets: s.presets,
            error: s.error.as_deref().map(short).filter(|e| !e.is_empty()),
        })
    }
}

/// Größte Sammlung, die VolMix lädt (Bytes).
pub const MAX_ARCHIVE: u64 = 128 << 20;
/// Größtes Verzeichnis der Sammlung (lactea-presets.json), das gelesen wird.
pub const MAX_INDEX: usize = 64 * 1024;
/// Von hier kommt die Sammlung: die Releases von Lactea, wie infrasonic sie nutzt.
pub const RELEASES: &str = "https://github.com/FionaPreroll/lactea/releases";

/// Das Verzeichnis der großen Preset-Sammlung (lactea-presets.json).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collection {
    pub version: u32,
    /// Name der ZIP-Datei
    pub archive: String,
    /// SHA-256 der ZIP-Datei (64 kleine Hex-Zeichen)
    pub sha256: String,
    /// Größe der ZIP-Datei
    pub bytes: u64,
    /// So viele Presets sind darin.
    pub presets: u32,
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Name der ZIP-Datei der Sammlung `version`.
pub fn collection_file(version: u32) -> String {
    format!("lactea-presets-{version}.zip")
}

impl Collection {
    /// Das Verzeichnis in `json`, wenn es eins nach Schema 1 ist und seine eigene Datei
    /// nennt. Alles andere wird nicht geladen.
    pub fn parse(json: &str) -> Option<Self> {
        if json.len() > MAX_INDEX {
            return None;
        }
        let value: Value = serde_json::from_str(json).ok()?;
        if value.get("schema").and_then(Value::as_u64) != Some(1) {
            return None;
        }
        let c: Collection = serde_json::from_value(value).ok()?;
        (c.version > 0 && is_sha256(&c.sha256) && (1..=MAX_ARCHIVE).contains(&c.bytes) && c.archive == collection_file(c.version)).then_some(c)
    }

    /// Adresse des Verzeichnisses der neuesten Sammlung.
    pub fn index_url() -> String {
        format!("{RELEASES}/latest/download/lactea-presets.json")
    }

    /// Adresse der ZIP-Datei dieser Sammlung.
    pub fn url(&self) -> String {
        format!("{RELEASES}/download/presets-v{}/{}", self.version, self.archive)
    }

    /// Ist eine geladene Datei mit `bytes` Bytes und der Prüfsumme `sha256` (32 Bytes)
    /// genau die Sammlung aus dem Verzeichnis?
    pub fn matches(&self, bytes: u64, sha256: &[u8]) -> bool {
        let hex: String = sha256.iter().map(|b| format!("{b:02x}")).collect();
        bytes == self.bytes && hex == self.sha256
    }
}

/// Wann das Hilfsprogramm nach einem Absturz neu gestartet wird: erst schnell, dann immer
/// seltener, damit ein Fehler, der sofort wiederkommt (Grafik geht nicht), den Mac nicht
/// beschäftigt. Nach einem langen Lauf beginnt das Zählen neu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Restarts {
    failures: u32,
    wait_until: Option<Duration>,
}

/// Lief das Hilfsprogramm so lange, gilt sein Ende nicht als Folge des vorigen.
const HEALTHY: Duration = Duration::from_secs(60);
/// Pausen vor dem 1., 2., … Neustart in Folge; danach bleibt es bei der letzten.
const PAUSES: [u64; 5] = [1, 5, 15, 60, 300];

impl Restarts {
    /// Das Hilfsprogramm ist zum Zeitpunkt `now` (seit dem Start von VolMix) zu Ende
    /// gegangen, nachdem es `ran` lang lief.
    pub fn ended(&mut self, ran: Duration, now: Duration) {
        self.failures = if ran >= HEALTHY { 1 } else { self.failures.saturating_add(1) };
        let pause = PAUSES[(self.failures as usize - 1).min(PAUSES.len() - 1)];
        self.wait_until = Some(now + Duration::from_secs(pause));
    }

    /// Darf es jetzt (wieder) gestartet werden?
    pub fn may_start(&self, now: Duration) -> bool {
        self.wait_until.is_none_or(|until| now >= until)
    }

    /// Der Benutzer hat etwas geändert: sofort wieder versuchen.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Version der Sammlung in einer Datei dieses Namens (0: keine Sammlung, auch nicht eine
/// halb geladene „….zip.part“).
pub fn collection_version(file_name: &str) -> u32 {
    file_name
        .strip_prefix("lactea-presets-")
        .and_then(|rest| rest.strip_suffix(".zip"))
        .filter(|v| !v.is_empty() && v.len() <= 9 && v.bytes().all(|b| b.is_ascii_digit()) && !v.starts_with('0'))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Die neueste Sammlung unter den Dateien eines Ordners (0: keine).
pub fn installed_collection<'a>(file_names: impl IntoIterator<Item = &'a str>) -> u32 {
    file_names.into_iter().map(collection_version).max().unwrap_or(0)
}

/// Stand der großen Sammlung für die Oberfläche.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct CollectionState {
    /// So viele Presets hat die geladene Sammlung (0: keine geladen).
    pub installed: u32,
    /// Eine Sammlung zum Laden (noch keine da, oder eine neuere): Zahl der Presets und Größe.
    pub offer: Option<Offer>,
    /// Läuft gerade ein Download? Dann der Fortschritt in Prozent.
    pub percent: Option<u8>,
    /// Das letzte Nachsehen oder Laden ist fehlgeschlagen.
    pub error: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Offer {
    pub presets: u32,
    pub bytes: u64,
}

/// Fortschritt in Prozent, nie über 100.
pub fn percent(done: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    (done.min(total) as u128 * 100 / total as u128) as u8
}

/// Kurzer Stand für die Ton-Bubble (jede Sekunde in `get_state`).
pub fn now_json(config: &VisConfig, status: Option<&Status>, percent: Option<u8>) -> Value {
    let showing = status.filter(|_| config.on);
    json!({
        "on": config.on,
        "auto": config.auto,
        "preset": showing.map(|s| s.preset.as_str()).unwrap_or(""),
        "fps": showing.filter(|s| config.show_fps && s.showing).map(|s| s.fps.round() as u32),
        "percent": percent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_the_draft() {
        let c = VisConfig::default();
        assert!(!c.on && c.auto);
        assert_eq!((c.seconds, c.blend, c.fps, c.delay_ms), (30, 25, 30, 0));
        assert!(!c.hd && !c.saver && !c.battery && !c.show_fps && !c.updates);
        assert_eq!(VisConfig::parse(b""), c);
        assert_eq!(VisConfig::parse(b"kaputt"), c);
        assert_eq!(VisConfig::parse(b"[1, 2]"), c);
        assert_eq!(VisConfig::parse(&c.to_json()), c);
    }

    #[test]
    fn save_and_load() {
        let c = VisConfig {
            on: true,
            auto: false,
            seconds: 0,
            blend: 100,
            fps: 60,
            delay_ms: 250,
            hd: true,
            saver: true,
            battery: true,
            show_fps: true,
            updates: true,
            screen: "Studio Display".into(),
            folders: vec!["/Users/a/Presets".into(), "/Volumes/X/milk".into()],
        };
        assert_eq!(VisConfig::parse(&c.to_json()), c);
    }

    #[test]
    fn values_stay_in_range() {
        let mut c = VisConfig::default();
        assert!(c.apply(&json!({"seconds": 999, "blend": -4, "fps": 2, "delay_ms": 1e9})));
        assert_eq!((c.seconds, c.blend, c.fps, c.delay_ms), (MAX_SECONDS, 0, MIN_FPS, MAX_DELAY_MS));
        assert!(c.apply(&json!({"fps": 200, "seconds": 12.4, "blend": 7.5})));
        assert_eq!((c.seconds, c.blend, c.fps), (12, 8, MAX_FPS));
        // Falsches bleibt ohne Wirkung.
        let before = c.clone();
        for bad in [json!({"fps": "30"}), json!({"on": 1}), json!({"seconds": null}), json!({"fps": f64::NAN}), json!([]), json!("on"), json!({"unbekannt": true})] {
            assert!(!c.apply(&bad), "{bad}");
            assert_eq!(c, before);
        }
        // Derselbe Wert ist keine Änderung.
        assert!(!c.apply(&json!({"fps": MAX_FPS})));
        assert!(c.apply(&json!({"on": true, "auto": false, "hd": true, "saver": true, "battery": true, "show_fps": true, "updates": true})));
        assert!(c.on && !c.auto && c.hd && c.saver && c.battery && c.show_fps && c.updates);
    }

    #[test]
    fn screen_names() {
        let mut c = VisConfig::default();
        assert!(c.apply(&json!({"screen": "  LG UltraFine  "})));
        assert_eq!(c.screen, "LG UltraFine");
        assert!(!c.apply(&json!({"screen": "a\u{7}b"})));
        assert!(!c.apply(&json!({"screen": "x".repeat(MAX_SCREEN + 1)})));
        assert_eq!(c.screen, "LG UltraFine");
        assert!(c.apply(&json!({"screen": ""})));
        assert_eq!(c.screen, "");
    }

    #[test]
    fn folders() {
        let mut c = VisConfig::default();
        assert!(c.add_folder("/Users/a/Presets/"));
        assert!(!c.add_folder("/Users/a/Presets"), "schon dabei");
        assert!(!c.add_folder("Presets"), "kein ganzer Pfad");
        assert!(!c.add_folder("/a/../b"));
        assert_eq!(c.folders, ["/Users/a/Presets"]);
        // Die Oberfläche ändert Ordner nicht über apply.
        assert!(!c.apply(&json!({"folders": ["/x"]})));
        for i in 0..MAX_FOLDERS + 3 {
            c.add_folder(&format!("/f/{i}"));
        }
        assert_eq!(c.folders.len(), MAX_FOLDERS);
        assert!(c.remove_folder("/Users/a/Presets"));
        assert!(!c.remove_folder("/Users/a/Presets"));
        assert_eq!(c.folders.len(), MAX_FOLDERS - 1);
        // Aus der Datei: nur brauchbare Pfade, höchstens MAX_FOLDERS.
        let c = VisConfig::parse(br#"{"folders": ["/a", 7, "b", "/a", "/c/"], "on": true}"#);
        assert_eq!(c.folders, ["/a", "/c"]);
        assert!(c.on);
    }

    #[test]
    fn what_counts_for_drawing() {
        let c = VisConfig::default();
        let d = c.draw();
        assert_eq!(d, Draw::default());
        assert_eq!((d.fps, d.max_side, d.half), (30, MAX_SIDE, false));
        let saver = VisConfig { saver: true, fps: 60, ..c.clone() }.draw();
        assert_eq!((saver.fps, saver.max_side, saver.half), (SAVER_FPS, MAX_SIDE, true));
        let hd = VisConfig { hd: true, ..c }.draw();
        assert_eq!((hd.max_side, hd.half), (0, false));
    }

    #[test]
    fn picture_sizes() {
        let d = Draw::default();
        assert_eq!(d.picture(2880, 1864), (1280, 828));
        assert_eq!(d.picture(1000, 600), (1000, 600), "nie größer als das Fenster");
        assert_eq!(d.picture(1080, 1920), (720, 1280), "Hochformat");
        let hd = Draw { max_side: 0, ..d.clone() };
        assert_eq!(hd.picture(2880, 1864), (2880, 1864));
        let saver = Draw { half: true, ..d.clone() };
        assert_eq!(saver.picture(2880, 1864), (640, 414));
        let both = Draw { max_side: 0, half: true, ..d.clone() };
        assert_eq!(both.picture(2880, 1864), (1440, 932));
        // Winzige und leere Fenster
        assert_eq!(d.picture(0, 0), (1, 1));
        assert_eq!(saver.picture(20, 10), (16, 8));
        assert_eq!(saver.picture(8, 4), (8, 4));
        assert_eq!(d.picture(5000, 1), (1280, 1));
    }

    #[test]
    fn commands_as_lines() {
        let all = [
            Command::Draw(Draw { screen: "Büro \"links\"".into(), ..Draw::default() }),
            Command::Sources { collection: Some("/a/lactea-presets-1.zip".into()), folders: vec!["/x".into()] },
            Command::Sources { collection: None, folders: vec![] },
            Command::Step { dir: -1 },
            Command::Quit,
        ];
        for c in all {
            let line = c.line();
            assert!(line.ends_with('\n') && !line.trim_end().contains('\n'), "{line:?}");
            assert_eq!(Command::parse(&line), Some(c));
        }
        assert_eq!(Command::parse(r#"{"cmd":"step","dir":1}"#), Some(Command::Step { dir: 1 }));
        // Diese Zeilen schickt der Ablauf „VolMix bauen“ dem Hilfsprogramm (Schritt „Visualizer prüfen“).
        let draw = r#"{"cmd":"draw","auto":true,"seconds":30,"blend":25,"fps":30,"max_side":1280,"half":false,"delay_ms":0,"battery":true,"screen":""}"#;
        assert_eq!(Command::parse(draw), Some(Command::Draw(Draw { battery: true, ..Draw::default() })));
        assert_eq!(Command::parse(r#"{"cmd":"sources","collection":null,"folders":[]}"#), Some(Command::Sources { collection: None, folders: vec![] }));
        assert_eq!(Command::parse(r#"{"cmd":"quit"}"#), Some(Command::Quit));
        for bad in ["", "{}", r#"{"cmd":"fly"}"#, "quit", r#"{"cmd":"step"}"#] {
            assert_eq!(Command::parse(bad), None, "{bad:?}");
        }
        let long = format!(r#"{{"cmd":"quit","x":"{}"}}"#, "a".repeat(MAX_LINE));
        assert_eq!(Command::parse(&long), None);
    }

    #[test]
    fn status_as_lines() {
        let s = Status { preset: "Geiss - Reaction Diffusion 2".into(), fps: 29.6, showing: true, presets: 24, error: None };
        assert_eq!(Status::parse(&s.line()), Some(s));
        // Fremde Texte werden gekürzt, Zahlen begrenzt.
        let wild = format!(r#"{{"preset":"{}\u0007x","fps":1e30,"error":"{}"}}"#, "p".repeat(400), "e".repeat(400));
        let s = Status::parse(&wild).unwrap();
        assert_eq!(s.preset.chars().count(), MAX_TEXT);
        assert!(!s.preset.contains('\u{7}'));
        assert_eq!(s.fps, 1000.0);
        assert_eq!(s.error.unwrap().len(), MAX_TEXT);
        assert_eq!(Status::parse("{}"), Some(Status::default()));
        assert_eq!(Status::parse(r#"{"error":""}"#).unwrap().error, None);
        assert_eq!(Status::parse(r#"{"fps":-3}"#).unwrap().fps, 0.0);
        assert_eq!(Status::parse("nein"), None);
        assert_eq!(Status::parse(&" ".repeat(MAX_LINE + 1)), None);
    }

    const INDEX: &str = r#"{"archive":"lactea-presets-1.zip","bytes":31454222,"expanded_bytes":112416346,"presets":9192,
        "schema":1,"sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "url":"https://example.invalid/anderswo.zip","version":1}"#;

    #[test]
    fn collection_index() {
        let c = Collection::parse(INDEX).expect("Verzeichnis");
        assert_eq!((c.version, c.presets, c.bytes), (1, 9192, 31_454_222));
        assert_eq!(c.archive, collection_file(1));
        // Die Adresse baut VolMix selbst, nie die aus dem Verzeichnis.
        assert_eq!(c.url(), "https://github.com/FionaPreroll/lactea/releases/download/presets-v1/lactea-presets-1.zip");
        assert_eq!(Collection::index_url(), "https://github.com/FionaPreroll/lactea/releases/latest/download/lactea-presets.json");
        for (from, to) in [
            ("\"schema\":1", "\"schema\":2"),
            ("lactea-presets-1.zip\",\"bytes", "../x.zip\",\"bytes"),
            ("\"version\":1", "\"version\":0"),
            ("\"version\":1", "\"version\":2"),
            ("0123456789abcdef0", "0123456789ABCDEF0"),
            ("\"bytes\":31454222", "\"bytes\":0"),
            ("\"bytes\":31454222", "\"bytes\":999999999999"),
            ("\"presets\":9192", "\"presets\":-1"),
        ] {
            assert!(INDEX.contains(from));
            assert_eq!(Collection::parse(&INDEX.replacen(from, to, 1)), None, "{to}");
        }
        assert_eq!(Collection::parse("kaputt"), None);
        assert_eq!(Collection::parse(&format!("{INDEX}{}", " ".repeat(MAX_INDEX))), None);
    }

    #[test]
    fn installed_collections() {
        assert_eq!(collection_version("lactea-presets-12.zip"), 12);
        for bad in ["lactea-presets-12.zip.part", "lactea-presets-x.zip", "lactea-presets-.zip", "lactea-presets-01.zip", "lactea-presets--1.zip", "lactea-presets-9999999999.zip", "presets.json", ""] {
            assert_eq!(collection_version(bad), 0, "{bad:?}");
        }
        let files = ["lactea-presets-2.zip", "lactea-presets-10.zip", "lactea-presets-11.zip.part", "x"];
        assert_eq!(installed_collection(files), 10);
        assert_eq!(installed_collection([]), 0);
    }

    #[test]
    fn progress() {
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(3, 3), 100);
        assert_eq!(percent(9, 3), 100);
        assert_eq!(percent(u64::MAX, u64::MAX), 100);
    }

    #[test]
    fn short_state_for_the_sound_bubble() {
        let mut c = VisConfig::default();
        let s = Status { preset: "A".into(), fps: 29.6, showing: true, presets: 24, error: None };
        // Aus: kein Preset, auch wenn das Hilfsprogramm noch eins meldet.
        assert_eq!(now_json(&c, Some(&s), None), json!({"on": false, "auto": true, "preset": "", "fps": null, "percent": null}));
        c.on = true;
        assert_eq!(now_json(&c, Some(&s), Some(40)), json!({"on": true, "auto": true, "preset": "A", "fps": null, "percent": 40}));
        c.show_fps = true;
        c.auto = false;
        assert_eq!(now_json(&c, Some(&s), None), json!({"on": true, "auto": false, "preset": "A", "fps": 30, "percent": null}));
        let hidden = Status { showing: false, ..s };
        assert_eq!(now_json(&c, Some(&hidden), None)["fps"], Value::Null);
        assert_eq!(now_json(&c, None, None)["preset"], "");
    }
    #[test]
    fn lines_from_the_other_process() {
        let long = "x".repeat(MAX_LINE + 10);
        let text = format!("one\n\n{long}\ntwo\r\n{}\nlast", "y".repeat(MAX_LINE));
        let mut from = io::BufReader::with_capacity(7, text.as_bytes());
        assert_eq!(read_line(&mut from).unwrap().as_deref(), Some("one"));
        assert_eq!(read_line(&mut from).unwrap().as_deref(), Some(""));
        // Die zu lange Zeile fehlt, die nächste kommt ganz.
        assert_eq!(read_line(&mut from).unwrap().as_deref(), Some("two\r"));
        assert_eq!(read_line(&mut from).unwrap().map(|l| l.len()), Some(MAX_LINE));
        assert_eq!(read_line(&mut from).unwrap().as_deref(), Some("last"));
        assert_eq!(read_line(&mut from).unwrap(), None);
        // Eine zu lange Zeile ohne Ende
        let mut from = io::BufReader::new(long.as_bytes());
        assert_eq!(read_line(&mut from).unwrap(), None);
        // Kein UTF-8: wird ersetzt, kein Fehler
        let mut from = io::BufReader::new(&b"a\xffb\n"[..]);
        assert_eq!(read_line(&mut from).unwrap().as_deref(), Some("a\u{fffd}b"));
    }

    #[test]
    fn the_picture_shows_while_sound_plays() {
        let draw = Draw::default();
        assert!(wanted(Duration::ZERO, false, &draw));
        assert!(wanted(SILENCE - Duration::from_millis(1), false, &draw));
        assert!(!wanted(SILENCE, false, &draw));
        // Im Akkubetrieb nur auf Wunsch
        assert!(!wanted(Duration::ZERO, true, &draw));
        assert!(wanted(Duration::ZERO, true, &Draw { battery: true, ..draw.clone() }));
        assert!(!wanted(SILENCE, true, &Draw { battery: true, ..draw }));
    }

    #[test]
    fn the_picture_fades_in_and_out() {
        let mut curtain = Curtain::default();
        assert_eq!(curtain.alpha(), 0.0);
        assert_eq!(curtain.step(false, Duration::from_secs(1)), 0.0);
        let half = curtain.step(true, FADE / 2);
        assert!((half - 0.5).abs() < 1e-3, "{half}");
        assert_eq!(curtain.step(true, FADE), 1.0);
        assert_eq!(curtain.step(true, Duration::from_secs(60)), 1.0);
        let less = curtain.step(false, FADE / 4);
        assert!((less - 0.75).abs() < 1e-3, "{less}");
        assert_eq!(curtain.step(false, Duration::from_secs(60)), 0.0);
        assert_eq!(curtain.alpha(), 0.0);
    }
    #[test]
    fn downloaded_collections_are_checked() {
        let sum: Vec<u8> = (0..32).collect();
        let c = Collection { version: 3, archive: collection_file(3), sha256: sum.iter().map(|b| format!("{b:02x}")).collect(), bytes: 1000, presets: 5 };
        assert!(c.matches(1000, &sum));
        assert!(!c.matches(999, &sum));
        let mut other = sum.clone();
        other[31] ^= 1;
        assert!(!c.matches(1000, &other));
        assert!(!c.matches(1000, &sum[..31]));
    }

    #[test]
    fn the_helper_restarts_less_and_less_often() {
        let s = Duration::from_secs;
        let mut r = Restarts::default();
        assert!(r.may_start(s(0)));
        // Sofort wieder zu Ende: erst 1 s Pause, dann 5, 15, 60 und schließlich 300.
        let mut now = s(10);
        for pause in [1, 5, 15, 60, 300, 300] {
            r.ended(s(2), now);
            assert!(!r.may_start(now + s(pause) - Duration::from_millis(1)), "{pause}");
            assert!(r.may_start(now + s(pause)), "{pause}");
            now += s(pause);
        }
        // Nach einem langen Lauf zählt es wieder von vorn.
        r.ended(s(3600), now);
        assert!(r.may_start(now + s(1)));
        // Der Benutzer schaltet neu ein: sofort.
        r.ended(s(1), now);
        r.reset();
        assert!(r.may_start(now));
        assert_eq!(r, Restarts::default());
    }
}
