//! Sprachen der Oberfläche. Jeder Text steht in `locales/<code>.json` (Schlüssel → Text,
//! Platzhalter in geschweiften Klammern, z. B. `{name}`). Die Oberfläche bekommt die ganze
//! Tabelle; Rust nimmt sie für Fehlermeldungen und das Menü am Menüleisten-Symbol.
//!
//! Neue Sprache: Datei anlegen und unten in `Lang` eintragen. Fehlt in einer Sprache ein
//! Text, erscheint er auf Englisch.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    De,
    En,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::De, Lang::En];
    /// Wenn keine der Systemsprachen passt
    pub const FALLBACK: Lang = Lang::En;

    /// Kürzel wie in den Systemeinstellungen („de“, „en“)
    pub fn code(self) -> &'static str {
        match self {
            Lang::De => "de",
            Lang::En => "en",
        }
    }

    fn source(self) -> &'static str {
        match self {
            Lang::De => include_str!("../../locales/de.json"),
            Lang::En => include_str!("../../locales/en.json"),
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|&l| l == self).unwrap_or(0)
    }

    /// „de“, „de-DE“, „de_AT“ oder „DE“ → Deutsch. Unbekannt: `None`.
    pub fn from_code(code: &str) -> Option<Self> {
        let base = code.trim().split(['-', '_']).next().unwrap_or("");
        Self::ALL.into_iter().find(|l| l.code().eq_ignore_ascii_case(base))
    }

    /// Die Sprache der Oberfläche: die gewählte, sonst die erste Systemsprache (in der
    /// Reihenfolge der Systemeinstellungen), die VolMix kann, sonst Englisch.
    pub fn pick<S: AsRef<str>>(choice: Option<Lang>, system: &[S]) -> Lang {
        choice.or_else(|| system.iter().find_map(|s| Lang::from_code(s.as_ref()))).unwrap_or(Self::FALLBACK)
    }

    /// Alle Texte dieser Sprache (für die Oberfläche)
    pub fn texts(self) -> &'static Map<String, Value> {
        static TABLES: OnceLock<Vec<Map<String, Value>>> = OnceLock::new();
        let tables = TABLES.get_or_init(|| {
            Self::ALL.iter().map(|l| serde_json::from_str(l.source()).unwrap_or_default()).collect()
        });
        &tables[self.index()]
    }

    /// Name der Sprache in ihr selbst („Deutsch“, „English“)
    pub fn name(self) -> &'static str {
        self.texts().get("language.name").and_then(Value::as_str).unwrap_or(self.code())
    }
}

impl Serialize for Lang {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.code())
    }
}

/// Die eingestellte Sprache, für Texte aus Rust (Fehler, Menü).
static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set_current(lang: Lang) {
    CURRENT.store(lang.index() as u8 + 1, Ordering::Relaxed);
}

/// Solange nichts eingestellt ist: Englisch.
pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        0 => Lang::FALLBACK,
        n => Lang::ALL.get(n as usize - 1).copied().unwrap_or(Lang::FALLBACK),
    }
}

/// Text in der eingestellten Sprache, Platzhalter ausgefüllt.
pub fn text(key: &str, vars: &[(&str, &str)]) -> String {
    text_in(current(), key, vars)
}

/// Text in einer bestimmten Sprache. Fehlt er dort: Englisch, sonst der Schlüssel selbst.
pub fn text_in(lang: Lang, key: &str, vars: &[(&str, &str)]) -> String {
    let raw = [lang, Lang::FALLBACK]
        .iter()
        .find_map(|l| l.texts().get(key).and_then(Value::as_str))
        .unwrap_or(key);
    fill(raw, vars)
}

/// `{name}` usw. ersetzen, in einem Durchgang (ein Wert mit `{…}` bleibt, wie er ist).
/// Unbekannte Platzhalter bleiben stehen.
fn fill(raw: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let value = after
            .find('}')
            .and_then(|close| vars.iter().find(|(k, _)| *k == &after[..close]).map(|(_, v)| (v, close)));
        if let Some((v, close)) = value {
            out.push_str(v);
            rest = &after[close + 1..];
        } else {
            out.push('{');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Die Platzhalter eines Textes, z. B. `["name", "detail"]`.
pub fn placeholders(text: &str) -> Vec<&str> {
    let mut v: Vec<&str> = text
        .split('{')
        .skip(1)
        .filter_map(|part| part.split_once('}').map(|(name, _)| name))
        .filter(|name| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn codes() {
        assert_eq!(Lang::from_code("de"), Some(Lang::De));
        assert_eq!(Lang::from_code("de-DE"), Some(Lang::De));
        assert_eq!(Lang::from_code(" DE_at "), Some(Lang::De));
        assert_eq!(Lang::from_code("en-GB"), Some(Lang::En));
        assert_eq!(Lang::from_code("en"), Some(Lang::En));
        for bad in ["", "-", "fr", "deu", "d", "e n", "system"] {
            assert_eq!(Lang::from_code(bad), None, "{bad:?}");
        }
        for l in Lang::ALL {
            assert_eq!(Lang::from_code(l.code()), Some(l));
            assert_eq!(serde_json::to_string(&l).unwrap(), format!("\"{}\"", l.code()));
        }
        assert_eq!((Lang::De.name(), Lang::En.name()), ("Deutsch", "English"));
    }

    #[test]
    fn picking() {
        let none: [&str; 0] = [];
        assert_eq!(Lang::pick(None, &none), Lang::En);
        assert_eq!(Lang::pick(None, &["de-DE", "en-US"]), Lang::De);
        assert_eq!(Lang::pick(None, &["en-US", "de-DE"]), Lang::En);
        // Erste Sprache, die VolMix kann: Französisch nicht, also Deutsch
        assert_eq!(Lang::pick(None, &["fr-FR", "de-CH", "en"]), Lang::De);
        assert_eq!(Lang::pick(None, &["fr-FR", "ja"]), Lang::En);
        // Selbst gewählt geht vor
        assert_eq!(Lang::pick(Some(Lang::En), &["de-DE"]), Lang::En);
        assert_eq!(Lang::pick(Some(Lang::De), &["en-US"]), Lang::De);
    }

    #[test]
    fn filling() {
        let t = text_in(Lang::De, "error.cantControl", &[("name", "Spotify"), ("detail", "x")]);
        assert_eq!(t, "„Spotify“ lässt sich gerade nicht regeln (x).");
        let t = text_in(Lang::En, "error.cantControl", &[("name", "Spotify"), ("detail", "x")]);
        assert_eq!(t, "“Spotify” can’t be controlled right now (x).");
        // Werte mit Klammern werden nicht noch einmal ersetzt
        assert_eq!(fill("{a}{b}", &[("a", "{b}"), ("b", "2")]), "{b}2");
        assert_eq!(fill("{a} {unbekannt} {", &[("a", "1")]), "1 {unbekannt} {");
        assert_eq!(fill("ohne", &[("a", "1")]), "ohne");
        assert_eq!(fill("{}{a", &[("a", "1")]), "{}{a");
        // Unbekannter Schlüssel: der Schlüssel selbst
        assert_eq!(text_in(Lang::De, "gibt.es.nicht", &[]), "gibt.es.nicht");
        assert_eq!(placeholders("{a} und {b} und {a} {} {x y} {"), vec!["a", "b"]);
    }

    #[test]
    fn current_language() {
        // Der einzige Test, der die eingestellte Sprache ändert
        set_current(Lang::De);
        assert_eq!(current(), Lang::De);
        assert_eq!(text("device.unnamed", &[("id", "7")]), "Gerät 7");
        set_current(Lang::En);
        assert_eq!(current(), Lang::En);
        assert_eq!(text("device.unnamed", &[("id", "7")]), "Device 7");
    }

    /// Jede Sprache hat dieselben Texte mit denselben Platzhaltern wie Englisch.
    #[test]
    fn files_match() {
        let en = Lang::En.texts();
        assert!(en.len() > 50, "Englisch geladen");
        for l in Lang::ALL {
            let t = l.texts();
            let keys = |m: &Map<String, Value>| m.keys().cloned().collect::<BTreeSet<_>>();
            assert_eq!(keys(t), keys(en), "{}: andere Schlüssel als Englisch", l.code());
            for (k, v) in t {
                let v = v.as_str().unwrap_or_else(|| panic!("{}: {k} ist kein Text", l.code()));
                assert!(!v.trim().is_empty(), "{}: {k} ist leer", l.code());
                let e = en[k].as_str().unwrap();
                assert_eq!(placeholders(v), placeholders(e), "{}: {k} hat andere Platzhalter", l.code());
            }
        }
    }

    /// Die Frage von macOS nach dem Ton-Zugriff gibt es in jeder Sprache, und die App
    /// bringt sie mit (tauri.conf.json kopiert die Ordner ins Programmpaket).
    #[test]
    fn macos_texts() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let conf = std::fs::read_to_string(root.join("src-tauri/tauri.conf.json")).unwrap();
        for l in Lang::ALL {
            let dir = format!("locales/macos/{}.lproj", l.code());
            let strings = std::fs::read_to_string(root.join(&dir).join("InfoPlist.strings")).unwrap();
            assert!(strings.contains("\"NSAudioCaptureUsageDescription\" = \""), "{dir}");
            assert!(conf.contains(&format!("\"Resources/{}.lproj\": \"../{dir}\"", l.code())), "{dir} fehlt in tauri.conf.json");
        }
    }

    /// Alles, was die Oberfläche und Rust benutzen, gibt es, und jeder Text wird benutzt.
    #[test]
    fn every_key_used_and_known() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut sources = String::new();
        for file in ["ui/index.html", "ui/main.js"] {
            sources += &std::fs::read_to_string(root.join(file)).unwrap();
        }
        for dir in ["volmix-core/src", "volmix-audio/src", "src-tauri/src"] {
            for entry in std::fs::read_dir(root.join(dir)).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("i18n.rs") {
                    sources += &std::fs::read_to_string(path).unwrap();
                }
            }
        }
        let en = Lang::En.texts();
        for k in en.keys().filter(|k| *k != "language.name") {
            assert!(sources.contains(&format!("\"{k}\"")), "Text {k} wird nirgends benutzt");
        }
        // Benutzte Schlüssel: t("…") in JavaScript, data-i18n…="…" in HTML, text("…") in Rust.
        // Bei t( und text( darf davor kein Name stehen (sonst wäre es z. B. split(…)).
        let mut used = BTreeSet::new();
        for marker in ["t(\"", "text(\"", "-i18n=\"", "-i18n-title=\"", "-i18n-label=\""] {
            for (at, _) in sources.match_indices(marker) {
                let before = sources[..at].chars().next_back().unwrap_or(' ');
                if !marker.starts_with('-') && (before.is_alphanumeric() || before == '_' || before == '.') {
                    continue;
                }
                let rest = &sources[at + marker.len()..];
                if let Some((key, _)) = rest.split_once('"') {
                    used.insert(key.to_string());
                }
            }
        }
        assert!(used.len() > 40, "Schlüssel gefunden: {}", used.len());
        for k in used {
            assert!(en.contains_key(&k), "Text {k} fehlt in locales/en.json");
        }
    }
}
