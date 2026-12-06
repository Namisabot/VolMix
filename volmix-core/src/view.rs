//! Darstellung der Oberfläche (in `view.json`): Größe der Bubbles, Abstand dazwischen,
//! Farbe der Regler und ob die App-Liste ausgeklappt ist.

use serde::{Serialize, Serializer};
use serde_json::Value;

/// Kleinste und größte Größe (1.0 = 100 %).
pub const MIN_SCALE: f64 = 0.7;
pub const MAX_SCALE: f64 = 1.2;
/// Größe wird in Schritten von 5 % gespeichert (20 Schritte pro 100 %).
const SCALE_STEPS: f64 = 20.0;
/// Abstand zwischen den Bubbles in Punkten.
pub const MIN_GAP: f64 = 0.0;
pub const MAX_GAP: f64 = 24.0;
pub const DEFAULT_GAP: f64 = 10.0;

/// Breite des Fensters bei 100 % (Punkte). Die Höhe passt sich dem Inhalt an.
pub const WIDTH: f64 = 360.0;
/// Höchste und niedrigste Fensterhöhe bei 100 % (Punkte).
pub const MAX_HEIGHT: f64 = 680.0;
pub const MIN_HEIGHT: f64 = 60.0;

/// Eine Farbe, gespeichert als „#rrggbb“.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Liest „#rrggbb“ (auch ohne „#“, Groß- oder Kleinbuchstaben). Alles andere: `None`.
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.trim().strip_prefix('#').unwrap_or(text.trim());
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(Self(byte(0)?, byte(2)?, byte(4)?))
    }

    pub fn hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.hex())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ViewPrefs {
    /// Größe der Bubbles (1.0 = 100 %)
    pub scale: f64,
    /// Abstand zwischen den Bubbles in Punkten
    pub gap: f64,
    /// App-Liste ausgeklappt? Standard: nein, dann ist nur „Ton“ zu sehen.
    pub expanded: bool,
    /// Eigene Farbe der Regler. Ohne: Lavendel (Standard).
    pub accent: Option<Rgb>,
}

impl Default for ViewPrefs {
    fn default() -> Self {
        Self { scale: 1.0, gap: DEFAULT_GAP, expanded: false, accent: None }
    }
}

impl ViewPrefs {
    /// Werte in die erlaubten Grenzen bringen. Ungültige Zahlen ergeben den Standard.
    pub fn sanitized(self) -> Self {
        let d = Self::default();
        let scale = if self.scale.is_finite() {
            ((self.scale * SCALE_STEPS).round() / SCALE_STEPS).clamp(MIN_SCALE, MAX_SCALE)
        } else {
            d.scale
        };
        let gap = if self.gap.is_finite() { self.gap.round().clamp(MIN_GAP, MAX_GAP) } else { d.gap };
        Self { scale, gap, ..self }
    }

    /// Liest `view.json`. Fehlende, kaputte oder unpassende Werte ergeben den Standard,
    /// jeder Wert für sich.
    pub fn parse(bytes: &[u8]) -> Self {
        let d = Self::default();
        let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(bytes) else { return d };
        let num = |k: &str, def: f64| map.get(k).and_then(Value::as_f64).unwrap_or(def);
        Self {
            scale: num("scale", d.scale),
            gap: num("gap", d.gap),
            expanded: map.get("expanded").and_then(Value::as_bool).unwrap_or(d.expanded),
            accent: map.get("accent").and_then(Value::as_str).and_then(Rgb::parse),
        }
        .sanitized()
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).unwrap_or_default()
    }

    /// Fenstergröße in Punkten für einen Inhalt, der bei 100 % `content_height` hoch ist.
    pub fn window_size(&self, content_height: f64) -> (f64, f64) {
        let s = self.scale;
        let h = if content_height.is_finite() { content_height } else { MAX_HEIGHT };
        ((WIDTH * s).round(), (h * s).clamp(MIN_HEIGHT * s, MAX_HEIGHT * s).round())
    }
}

/// Neue linke Kante, damit das Fenster beim Ändern der Breite mittig bleibt.
pub fn keep_centered(x: f64, old_width: f64, new_width: f64) -> f64 {
    x + (old_width - new_width) / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let d = ViewPrefs::default();
        assert_eq!(d, ViewPrefs { scale: 1.0, gap: 10.0, expanded: false, accent: None });
        assert_eq!(ViewPrefs::parse(b""), d);
        assert_eq!(ViewPrefs::parse(b"kaputt"), d);
        assert_eq!(ViewPrefs::parse(b"[1, 2]"), d);
        assert_eq!(ViewPrefs::parse(b"{}"), d);
    }

    #[test]
    fn each_value_on_its_own() {
        let p = ViewPrefs::parse(br##"{"scale": "gross", "gap": 4, "expanded": true, "accent": "#FF8800"}"##);
        assert_eq!(p, ViewPrefs { scale: 1.0, gap: 4.0, expanded: true, accent: Some(Rgb(255, 136, 0)) });
        let p = ViewPrefs::parse(br#"{"scale": 0.85, "gap": null, "expanded": "ja", "accent": "rot", "neu": 1}"#);
        assert_eq!(p, ViewPrefs { scale: 0.85, gap: 10.0, expanded: false, accent: None });
    }

    #[test]
    fn limits_and_steps() {
        let p = ViewPrefs::parse(br#"{"scale": 9, "gap": -3}"#);
        assert_eq!((p.scale, p.gap), (MAX_SCALE, MIN_GAP));
        let p = ViewPrefs::parse(br#"{"scale": 0.1, "gap": 1e9}"#);
        assert_eq!((p.scale, p.gap), (MIN_SCALE, MAX_GAP));
        let p = ViewPrefs { scale: 0.93, gap: 7.4, expanded: true, accent: None }.sanitized();
        assert_eq!(p, ViewPrefs { scale: 0.95, gap: 7.0, expanded: true, accent: None });
        let p = ViewPrefs { scale: f64::NAN, gap: f64::INFINITY, ..ViewPrefs::default() }.sanitized();
        assert_eq!(p, ViewPrefs::default());
    }

    #[test]
    fn save_and_load() {
        let p = ViewPrefs { scale: 0.8, gap: 3.0, expanded: true, accent: Some(Rgb(1, 2, 254)) };
        assert_eq!(ViewPrefs::parse(&p.to_json()), p);
        assert!(String::from_utf8(p.to_json()).unwrap().contains("\"#0102fe\""));
    }

    #[test]
    fn colors() {
        assert_eq!(Rgb::parse("#a993f0"), Some(Rgb(0xa9, 0x93, 0xf0)));
        assert_eq!(Rgb::parse(" A993F0 "), Some(Rgb(0xa9, 0x93, 0xf0)));
        for bad in ["", "#", "#12345", "#1234567", "#12345g", "#+12345", "lila", "#äöü"] {
            assert_eq!(Rgb::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Rgb(0, 15, 255).hex(), "#000fff");
    }

    #[test]
    fn window_follows_size() {
        let d = ViewPrefs::default();
        assert_eq!(d.window_size(300.0), (360.0, 300.0));
        assert_eq!(d.window_size(5000.0), (360.0, 680.0));
        assert_eq!(d.window_size(10.0), (360.0, 60.0));
        assert_eq!(d.window_size(f64::NAN), (360.0, 680.0));
        let small = ViewPrefs { scale: 0.8, ..d };
        assert_eq!(small.window_size(300.0), (288.0, 240.0));
        assert_eq!(small.window_size(5000.0), (288.0, 544.0));
        assert_eq!(keep_centered(100.0, 360.0, 288.0), 136.0);
        assert_eq!(keep_centered(100.0, 288.0, 360.0), 64.0);
    }
}
