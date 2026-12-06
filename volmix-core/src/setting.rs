//! Gespeicherte Einstellungen pro App (JSON-Dateien): Lautstärke, ausgeblendet,
//! eigenes Ausgabegerät und Plugins.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::fx::FxConfig;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Setting {
    /// 0.0 ... 1.0 (Reglerstellung)
    pub volume: f32,
    pub muted: bool,
}

impl Default for Setting {
    fn default() -> Self {
        Self { volume: 1.0, muted: false }
    }
}

impl Setting {
    /// Ist die App unverändert (dann braucht sie keine Umleitung)?
    pub fn is_neutral(&self) -> bool {
        !self.muted && self.volume >= 0.999
    }

    /// Reglerstellung -> Verstärkung. Quadratische Kurve, damit sich der Regler
    /// gleichmäßiger anfühlt (unser Gehör ist logarithmisch).
    pub fn gain(&self) -> f32 {
        if self.muted { 0.0 } else { self.sanitized().volume.powi(2) }
    }

    /// Bringt Werte aus Datei oder Oberfläche in den gültigen Bereich.
    pub fn sanitized(self) -> Self {
        let volume = if self.volume.is_finite() { self.volume.clamp(0.0, 1.0) } else { 1.0 };
        Self { volume, muted: self.muted }
    }
}

/// Liest gespeicherte Einstellungen. Kaputte Einträge werden übersprungen, eine
/// kaputte Datei ergibt eine leere Liste. VolMix startet also immer.
pub fn parse(bytes: &[u8]) -> HashMap<String, Setting> {
    let Ok(map) = serde_json::from_slice::<HashMap<String, serde_json::Value>>(bytes) else {
        return HashMap::new();
    };
    map.into_iter()
        .filter_map(|(key, value)| {
            let s = serde_json::from_value::<Setting>(value).ok()?.sanitized();
            (!s.is_neutral()).then_some((key, s))
        })
        .collect()
}

/// Liest die Liste ausgeblendeter Apps (Schlüssel -> Name). Kaputte Datei: leer.
pub fn parse_hidden(bytes: &[u8]) -> BTreeMap<String, String> {
    let Ok(map) = serde_json::from_slice::<BTreeMap<String, serde_json::Value>>(bytes) else {
        return BTreeMap::new();
    };
    map.into_iter()
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, value)| {
            let name = value.as_str().filter(|n| !n.is_empty()).unwrap_or(&key).to_string();
            (key, name)
        })
        .collect()
}

/// Eigenes Ausgabegerät einer App. Der Name steht dabei, damit die Oberfläche ihn auch
/// zeigen kann, wenn das Gerät gerade nicht verbunden ist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    pub uid: String,
    pub name: String,
}

/// Inhalt von `outputs.json`: ob VolMix sich die Geräte merkt, und welche.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutputFile {
    /// Aus: Die Wahl gilt nur, bis die App (oder VolMix) beendet wird.
    pub remember: bool,
    pub apps: BTreeMap<String, Output>,
}

impl Default for OutputFile {
    fn default() -> Self {
        Self { remember: true, apps: BTreeMap::new() }
    }
}

/// Liest `outputs.json`. Kaputte Einträge werden übersprungen, eine kaputte Datei ergibt
/// den Standard (merken, keine Geräte).
pub fn parse_output_file(bytes: &[u8]) -> OutputFile {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return OutputFile::default();
    };
    let remember = map.get("remember").and_then(|v| v.as_bool()).unwrap_or(true);
    let apps = map.get("apps").map_or_else(BTreeMap::new, parse_outputs);
    OutputFile { remember, apps: if remember { apps } else { BTreeMap::new() } }
}

/// Liest die eigenen Ausgabegeräte (Schlüssel -> Gerät). Kaputte Einträge werden
/// übersprungen, eine kaputte Liste ergibt eine leere.
pub fn parse_outputs(value: &serde_json::Value) -> BTreeMap<String, Output> {
    let Some(map) = value.as_object() else { return BTreeMap::new() };
    map.iter()
        .filter_map(|(key, value)| {
            let uid = value.get("uid")?.as_str().filter(|u| !u.is_empty())?.to_string();
            let name = value.get("name").and_then(|n| n.as_str()).filter(|n| !n.is_empty()).unwrap_or(&uid).to_string();
            (!key.is_empty()).then(|| (key.clone(), Output { uid, name }))
        })
        .collect()
}

/// Dateinamen im VolMix-Ordner.
pub const VOLUMES_FILE: &str = "volumes.json";
pub const HIDDEN_FILE: &str = "hidden.json";
pub const OUTPUTS_FILE: &str = "outputs.json";
pub const PLUGINS_FILE: &str = "plugins.json";

#[derive(Debug, Default)]
pub struct Store {
    settings: HashMap<String, Setting>,
    /// Ausgeblendete Apps (Schlüssel -> Name, damit sie im Menü stehen, auch wenn sie
    /// gerade nicht laufen).
    hidden: BTreeMap<String, String>,
    /// Apps mit eigenem Ausgabegerät (ohne Eintrag: Systemausgabe).
    outputs: BTreeMap<String, Output>,
    /// Eigene Ausgabegeräte über das Beenden hinaus merken?
    remember_outputs: bool,
    /// Plugins: aktivierte, pro App gewählte, merken ja/nein.
    fx: FxConfig,
    dir: Option<PathBuf>,
    /// Ungespeicherte Änderungen (gespeichert wird gebündelt, nicht bei jeder Reglerbewegung).
    dirty: bool,
}

impl Store {
    /// Lädt die Dateien aus dem VolMix-Ordner. Fehlen sie oder sind sie kaputt, beginnt
    /// VolMix ohne Einstellungen. `None`: nur im Speicher (für Tests).
    pub fn open(dir: Option<PathBuf>) -> Self {
        let read = |name: &str| dir.as_ref().and_then(|d| std::fs::read(d.join(name)).ok());
        let settings = read(VOLUMES_FILE).map(|b| parse(&b)).unwrap_or_default();
        let hidden = read(HIDDEN_FILE).map(|b| parse_hidden(&b)).unwrap_or_default();
        let file = read(OUTPUTS_FILE).map(|b| parse_output_file(&b)).unwrap_or_default();
        let fx = read(PLUGINS_FILE).map(|b| FxConfig::parse(&b)).unwrap_or_default();
        Self { settings, hidden, outputs: file.apps, remember_outputs: file.remember, fx, dir, dirty: false }
    }

    pub fn is_hidden(&self, key: &str) -> bool {
        self.hidden.contains_key(key)
    }

    /// Ausgeblendete Apps als (Schlüssel, Name), sortiert nach Name.
    pub fn hidden(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = self.hidden.iter().map(|(k, n)| (k.clone(), n.clone())).collect();
        v.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()).then_with(|| a.0.cmp(&b.0)));
        v
    }

    pub fn set_hidden(&mut self, key: &str, name: &str, hidden: bool) {
        if key.is_empty() {
            return;
        }
        if hidden {
            let name = if name.is_empty() { key } else { name };
            self.hidden.insert(key.to_string(), name.to_string());
        } else {
            self.hidden.remove(key);
        }
        self.dirty = true;
    }

    /// Eigenes Ausgabegerät der App (`None`: Systemausgabe).
    pub fn output(&self, key: &str) -> Option<&Output> {
        self.outputs.get(key)
    }

    /// Alle Apps mit eigenem Ausgabegerät.
    pub fn outputs(&self) -> impl Iterator<Item = (&String, &Output)> {
        self.outputs.iter()
    }

    pub fn remember_outputs(&self) -> bool {
        self.remember_outputs
    }

    /// Eigene Ausgabegeräte merken oder nur gelten lassen, bis die App beendet wird.
    pub fn set_remember_outputs(&mut self, on: bool) {
        self.remember_outputs = on;
        self.dirty = true;
    }

    /// Ohne „merken“: die Wahl für Apps vergessen, die nicht mehr laufen.
    pub fn forget_outputs_except(&mut self, running: &std::collections::HashSet<String>) {
        if self.remember_outputs {
            return;
        }
        let before = self.outputs.len();
        self.outputs.retain(|k, _| running.contains(k));
        self.dirty |= self.outputs.len() != before;
    }

    /// Eigenes Ausgabegerät setzen oder mit `None` zurück auf die Systemausgabe.
    pub fn set_output(&mut self, key: &str, output: Option<Output>) {
        if key.is_empty() {
            return;
        }
        match output.filter(|o| !o.uid.is_empty()) {
            Some(mut o) => {
                if o.name.is_empty() {
                    o.name = o.uid.clone();
                }
                self.outputs.insert(key.to_string(), o);
            }
            None => {
                self.outputs.remove(key);
            }
        }
        self.dirty = true;
    }

    pub fn fx(&self) -> &FxConfig {
        &self.fx
    }

    /// Plugin-Einstellungen ändern; `f` gibt zurück, ob sich etwas geändert hat.
    pub fn update_fx(&mut self, f: impl FnOnce(&mut FxConfig) -> bool) -> bool {
        let changed = f(&mut self.fx);
        self.dirty |= changed;
        changed
    }

    pub fn get(&self, key: &str) -> Setting {
        self.settings.get(key).copied().unwrap_or_default()
    }

    pub fn set(&mut self, key: &str, s: Setting) {
        let s = s.sanitized();
        if s.is_neutral() {
            self.settings.remove(key);
        } else {
            self.settings.insert(key.to_string(), s);
        }
        self.dirty = true;
    }

    /// Anzahl der gespeicherten (nicht neutralen) Einstellungen.
    pub fn len(&self) -> usize {
        self.settings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.settings.is_empty()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Inhalt der Lautstärke-Datei, sortiert (ändert sich nur bei echten Änderungen).
    pub fn to_json(&self) -> Vec<u8> {
        let sorted: BTreeMap<&String, &Setting> = self.settings.iter().collect();
        serde_json::to_vec_pretty(&sorted).unwrap_or_default()
    }

    /// Inhalt der Datei mit den ausgeblendeten Apps.
    pub fn hidden_json(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(&self.hidden).unwrap_or_default()
    }

    /// Inhalt der Datei mit den eigenen Ausgabegeräten (ohne „merken“ nur die Einstellung).
    pub fn outputs_json(&self) -> Vec<u8> {
        let apps = if self.remember_outputs { self.outputs.clone() } else { BTreeMap::new() };
        serde_json::to_vec_pretty(&OutputFile { remember: self.remember_outputs, apps }).unwrap_or_default()
    }

    /// Speichert, falls sich etwas geändert hat. Gibt `false` zurück, wenn das
    /// Speichern nicht geklappt hat.
    pub fn flush(&mut self) -> bool {
        if !self.dirty {
            return true;
        }
        // Auch bei einem Fehler nicht im Sekundentakt erneut versuchen.
        self.dirty = false;
        let Some(dir) = self.dir.clone() else { return true };
        let _ = std::fs::create_dir_all(&dir);
        let a = write_atomic(&dir.join(VOLUMES_FILE), &self.to_json());
        let b = write_atomic(&dir.join(HIDDEN_FILE), &self.hidden_json());
        let c = write_atomic(&dir.join(OUTPUTS_FILE), &self.outputs_json());
        let d = write_atomic(&dir.join(PLUGINS_FILE), &self.fx.to_json());
        a && b && c && d
    }
}

/// Erst in eine Zwischendatei schreiben, dann umbenennen: So bleibt die alte Datei
/// heil, falls der Mac mittendrin ausgeht.
fn write_atomic(path: &std::path::Path, data: &[u8]) -> bool {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data).is_ok() && std::fs::rename(&tmp, path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(volume: f32, muted: bool) -> Setting {
        Setting { volume, muted }
    }

    #[test]
    fn neutral_and_gain() {
        assert!(Setting::default().is_neutral());
        assert!(s(0.9995, false).is_neutral());
        assert!(!s(0.5, false).is_neutral());
        assert!(!s(1.0, true).is_neutral());
        assert_eq!(s(1.0, true).gain(), 0.0);
        assert_eq!(s(0.5, false).gain(), 0.25);
        assert_eq!(s(1.0, false).gain(), 1.0);
        assert_eq!(s(7.0, false).gain(), 1.0);
        assert_eq!(s(-3.0, false).gain(), 0.0);
        assert_eq!(s(f32::NAN, false).gain(), 1.0);
    }

    #[test]
    fn sanitize() {
        assert_eq!(s(f32::NAN, true).sanitized(), s(1.0, true));
        assert_eq!(s(f32::INFINITY, false).sanitized(), s(1.0, false));
        assert_eq!(s(-0.5, false).sanitized(), s(0.0, false));
        assert_eq!(s(1.5, false).sanitized(), s(1.0, false));
        assert_eq!(s(0.3, false).sanitized(), s(0.3, false));
    }

    #[test]
    fn parse_is_lenient() {
        let json = br#"{
            "com.spotify.client": {"volume": 0.4, "muted": false},
            "com.hnc.Discord": {"volume": 1.0, "muted": true},
            "kaputt": {"volume": "laut"},
            "neutral": {"volume": 1.0, "muted": false},
            "zu-laut": {"volume": 5.0, "muted": true},
            "zahl": 12
        }"#;
        let m = parse(json);
        assert_eq!(m.len(), 3);
        assert_eq!(m["com.spotify.client"], s(0.4, false));
        assert_eq!(m["com.hnc.Discord"], s(1.0, true));
        assert_eq!(m["zu-laut"], s(1.0, true));
        assert!(parse(b"kein json").is_empty());
        assert!(parse(b"[1,2,3]").is_empty());
        assert!(parse(b"").is_empty());
    }

    #[test]
    fn store_set_get_and_json_roundtrip() {
        let mut st = Store::open(None);
        assert!(st.is_empty() && !st.is_dirty());
        st.set("a", s(0.5, false));
        st.set("b", s(0.2, true));
        st.set("c", s(1.0, false)); // neutral: wird nicht gespeichert
        assert_eq!(st.len(), 2);
        assert!(st.is_dirty());
        assert_eq!(st.get("a"), s(0.5, false));
        assert_eq!(st.get("fehlt"), Setting::default());
        st.set("a", s(1.0, false)); // zurück auf 100 %
        assert_eq!(st.len(), 1);
        let back = parse(&st.to_json());
        assert_eq!(back.len(), 1);
        assert_eq!(back["b"], s(0.2, true));
        // Ohne Pfad: speichern "klappt" ohne Datei.
        assert!(st.flush());
        assert!(!st.is_dirty());
        assert!(st.flush());
    }

    #[test]
    fn store_file_roundtrip_and_broken_file() {
        let dir = std::env::temp_dir().join(format!("volmix-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("VolMix");

        let mut st = Store::open(Some(sub.clone()));
        assert!(st.is_empty());
        st.set("com.example.app", s(0.25, false));
        st.set_hidden("com.apple.Terminal", "Terminal", true);
        let phones = Output { uid: "bt-1".into(), name: "Kopfhörer".into() };
        st.set_output("com.example.app", Some(phones.clone()));
        assert!(st.update_fx(|c| c.set_enabled("au:aufx:nbeq:appl", true)));
        assert!(!st.update_fx(|c| c.set_enabled("au:aufx:nbeq:appl", true)));
        assert!(st.flush());
        assert!(sub.join(VOLUMES_FILE).exists() && sub.join(HIDDEN_FILE).exists() && sub.join(OUTPUTS_FILE).exists());
        assert!(sub.join(PLUGINS_FILE).exists());
        assert!(!sub.join("volumes.json.tmp").exists());

        let st2 = Store::open(Some(sub.clone()));
        assert_eq!(st2.get("com.example.app"), s(0.25, false));
        assert!(st2.is_hidden("com.apple.Terminal"));
        assert_eq!(st2.hidden(), vec![("com.apple.Terminal".to_string(), "Terminal".to_string())]);
        assert_eq!(st2.output("com.example.app"), Some(&phones));
        assert!(st2.fx().enabled.contains("au:aufx:nbeq:appl"));

        std::fs::write(sub.join(VOLUMES_FILE), b"{ kaputt").unwrap();
        std::fs::write(sub.join(HIDDEN_FILE), b"[]").unwrap();
        std::fs::write(sub.join(OUTPUTS_FILE), b"null").unwrap();
        std::fs::write(sub.join(PLUGINS_FILE), b"\xff").unwrap();
        let st3 = Store::open(Some(sub.clone()));
        assert!(st3.is_empty() && st3.hidden().is_empty() && st3.output("com.example.app").is_none());
        assert_eq!(st3.fx(), &FxConfig::default());

        // Speichern in einen "Ordner", der eine Datei ist, schlägt fehl, ohne Absturz.
        let blocked = dir.join("datei");
        std::fs::write(&blocked, b"x").unwrap();
        let mut st4 = Store::open(Some(blocked));
        st4.set("x", s(0.1, false));
        assert!(!st4.flush());
        assert!(!st4.is_dirty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hidden_apps() {
        let mut st = Store::open(None);
        st.set_hidden("b.app", "Zeta", true);
        st.set_hidden("a.app", "", true); // ohne Namen: Schlüssel als Name
        st.set_hidden("", "Leer", true); // ohne Schlüssel: ignoriert
        st.set_hidden("c.app", "alpha", true);
        assert!(st.is_hidden("a.app"));
        let names: Vec<String> = st.hidden().into_iter().map(|(_, n)| n).collect();
        assert_eq!(names, ["a.app", "alpha", "Zeta"]);
        st.set_hidden("b.app", "Zeta", false);
        assert!(!st.is_hidden("b.app"));
        let back = parse_hidden(&st.hidden_json());
        assert_eq!(back.len(), 2);
        assert_eq!(back["c.app"], "alpha");

        let parsed = parse_hidden(br#"{"x.app": "X", "y.app": 5, "": "leer", "z.app": ""}"#);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed["y.app"], "y.app");
        assert_eq!(parsed["z.app"], "z.app");
        assert!(parse_hidden(b"kaputt").is_empty());
    }

    #[test]
    fn own_outputs() {
        let mut st = Store::open(None);
        let o = |uid: &str, name: &str| Output { uid: uid.into(), name: name.into() };
        st.set_output("a.app", Some(o("usb-1", "USB-Box")));
        st.set_output("b.app", Some(o("bt-1", ""))); // ohne Namen: UID als Name
        st.set_output("c.app", Some(o("", "Leer"))); // ohne UID: Systemausgabe
        st.set_output("", Some(o("x", "X"))); // ohne Schlüssel: ignoriert
        assert_eq!(st.output("a.app"), Some(&o("usb-1", "USB-Box")));
        assert_eq!(st.output("b.app"), Some(&o("bt-1", "bt-1")));
        assert_eq!(st.output("c.app"), None);
        assert!(st.is_dirty());
        assert_eq!(parse_output_file(&st.outputs_json()).apps.len(), 2);
        st.set_output("a.app", None);
        assert_eq!(st.output("a.app"), None);

        let parsed = parse_output_file(
            br#"{"remember": true, "apps": {"x.app": {"uid": "u1", "name": "Box"}, "y.app": {"uid": "u2"},
                "z.app": {"uid": ""}, "w.app": "u3", "": {"uid": "u4"}, "v.app": {"uid": 7}}}"#,
        );
        assert!(parsed.remember);
        assert_eq!(parsed.apps.len(), 2);
        assert_eq!(parsed.apps["x.app"], o("u1", "Box"));
        assert_eq!(parsed.apps["y.app"], o("u2", "u2"));
        assert_eq!(parse_output_file(b"kaputt"), OutputFile::default());
        assert_eq!(parse_output_file(br#"{"remember": "nein", "apps": 3}"#), OutputFile::default());
    }

    #[test]
    fn outputs_only_while_running() {
        let mut st = Store::open(None);
        assert!(st.remember_outputs());
        let o = Output { uid: "bt".into(), name: "Box".into() };
        st.set_output("a.app", Some(o.clone()));
        st.set_output("b.app", Some(o.clone()));
        let running: std::collections::HashSet<String> = ["a.app".to_string()].into();
        // Mit „merken“ bleibt alles.
        st.forget_outputs_except(&running);
        assert!(st.output("b.app").is_some());
        // Ohne: nichts in der Datei, und beendete Apps verlieren ihre Wahl.
        st.set_remember_outputs(false);
        let file = parse_output_file(&st.outputs_json());
        assert!(!file.remember && file.apps.is_empty());
        st.flush();
        st.forget_outputs_except(&running);
        assert!(st.is_dirty());
        assert_eq!(st.output("a.app"), Some(&o));
        assert_eq!(st.output("b.app"), None);
        st.flush();
        st.forget_outputs_except(&running);
        assert!(!st.is_dirty(), "nichts mehr zu vergessen: nicht neu speichern");
        // Wieder an: die laufende App wird gespeichert.
        st.set_remember_outputs(true);
        assert_eq!(parse_output_file(&st.outputs_json()).apps.len(), 1);
        // Eine Datei mit „nicht merken“ bringt keine Geräte mit.
        let off = parse_output_file(br#"{"remember": false, "apps": {"x.app": {"uid": "u1"}}}"#);
        assert!(!off.remember && off.apps.is_empty());
    }
}
