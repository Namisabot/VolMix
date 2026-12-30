//! Darstellung der Oberfläche (in `view.json`): Größe der Bubbles, Abstand dazwischen,
//! Farbe der Regler, ob die Bubbles einen Hintergrund haben, Sprache und was ausgeklappt
//! ist. Dazu die Regeln, wo das Fenster auf dem Bildschirm hinkommt.

use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::i18n::Lang;

/// Kleinste und größte Größe (1.0 = 100 %).
pub const MIN_SCALE: f64 = 0.7;
pub const MAX_SCALE: f64 = 1.2;
/// Größe wird in Schritten von 5 % gespeichert (20 Schritte pro 100 %).
const SCALE_STEPS: f64 = 20.0;
/// Abstand zwischen den Bubbles in Punkten. Unter 4 laufen die Glasränder ineinander.
pub const MIN_GAP: f64 = 4.0;
pub const MAX_GAP: f64 = 24.0;
pub const DEFAULT_GAP: f64 = 10.0;

/// Breite der Ton-Spalte bei 100 % (Punkte). Die Höhe passt sich dem Inhalt an.
pub const WIDTH: f64 = 360.0;
/// Höchste und niedrigste Höhe des Inhalts bei 100 % (Punkte).
pub const MAX_HEIGHT: f64 = 680.0;
pub const MIN_HEIGHT: f64 = 60.0;
/// Breiteste Einstellungs-Bubble links daneben bei 100 % (Punkte).
pub const MAX_SIDE: f64 = 400.0;
/// So viel Platz bleibt mindestens zum Bildschirmrand (Punkte).
pub const MARGIN: f64 = 8.0;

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
    /// Glas-Hintergrund hinter den Lautstärke-Bubbles? Aus: nur Regler, Symbole und Text.
    pub bubbles: bool,
    /// Sprache der Oberfläche. Ohne: Systemsprache (Standard).
    pub lang: Option<Lang>,
    /// Abschnitte in den Einstellungen aufgeklappt? Für neue Nutzer ist nur
    /// „Aktualisierung“ offen.
    pub app_open: bool,
    pub look_open: bool,
    pub update_open: bool,
    pub plugins_open: bool,
    pub vis_open: bool,
    pub hidden_open: bool,
    /// Gruppen in „Plugins“ aufgeklappt? Audio Units von Apple, Audio Units anderer
    /// Hersteller, VST3, CLAP. Standard: alle zu.
    pub fx_apple_open: bool,
    pub fx_au_open: bool,
    pub fx_vst3_open: bool,
    pub fx_clap_open: bool,
}

impl Default for ViewPrefs {
    fn default() -> Self {
        Self {
            scale: 1.0,
            gap: DEFAULT_GAP,
            expanded: false,
            accent: None,
            bubbles: true,
            lang: None,
            app_open: false,
            look_open: false,
            update_open: true,
            plugins_open: false,
            vis_open: false,
            hidden_open: false,
            fx_apple_open: false,
            fx_au_open: false,
            fx_vst3_open: false,
            fx_clap_open: false,
        }
    }
}

/// Freier Platz auf einem Bildschirm, ohne Menüleiste und Dock (Punkte, von oben links).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Wo das Fenster hingehört: mittig unter dem Menüleisten-Symbol.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    /// Mitte des Symbols (waagerecht)
    pub x: f64,
    /// Oberkante des Fensters
    pub y: f64,
    /// Bildschirm mit dem Symbol, falls bekannt
    pub area: Option<Area>,
}

/// Lage und Größe des Fensters in Punkten (von oben links).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Unsinnige Zahlen durch `default` ersetzen und in die Grenzen bringen.
fn clean(v: f64, default: f64, min: f64, max: f64) -> f64 {
    if v.is_finite() { v.clamp(min, max) } else { default }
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
        serde_json::from_slice::<Value>(bytes).map(|v| Self::from_value(&v)).unwrap_or_default()
    }

    /// Wie `parse`, aus schon gelesenem JSON (z. B. von der Oberfläche).
    pub fn from_value(value: &Value) -> Self {
        let d = Self::default();
        let Value::Object(map) = value else { return d };
        let num = |k: &str, def: f64| map.get(k).and_then(Value::as_f64).unwrap_or(def);
        let flag = |k: &str, def: bool| map.get(k).and_then(Value::as_bool).unwrap_or(def);
        Self {
            scale: num("scale", d.scale),
            gap: num("gap", d.gap),
            expanded: flag("expanded", d.expanded),
            accent: map.get("accent").and_then(Value::as_str).and_then(Rgb::parse),
            bubbles: flag("bubbles", d.bubbles),
            lang: map.get("lang").and_then(Value::as_str).and_then(Lang::from_code),
            app_open: flag("app_open", d.app_open),
            look_open: flag("look_open", d.look_open),
            update_open: flag("update_open", d.update_open),
            plugins_open: flag("plugins_open", d.plugins_open),
            vis_open: flag("vis_open", d.vis_open),
            hidden_open: flag("hidden_open", d.hidden_open),
            fx_apple_open: flag("fx_apple_open", d.fx_apple_open),
            fx_au_open: flag("fx_au_open", d.fx_au_open),
            fx_vst3_open: flag("fx_vst3_open", d.fx_vst3_open),
            fx_clap_open: flag("fx_clap_open", d.fx_clap_open),
        }
        .sanitized()
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).unwrap_or_default()
    }

    /// So hoch darf der Inhalt bei 100 % höchstens sein, damit das Fenster unter
    /// `anchor` auf den Bildschirm passt (und nie höher als `MAX_HEIGHT`).
    pub fn room(&self, anchor: Option<&Anchor>) -> f64 {
        let Some((a, area)) = anchor.and_then(|a| Some((a, a.area?))) else { return MAX_HEIGHT };
        let free = ((area.y + area.h - MARGIN - a.y) / self.scale).floor();
        clean(free, MAX_HEIGHT, MIN_HEIGHT, MAX_HEIGHT)
    }

    /// Fenster für einen Inhalt, der bei 100 % `height` hoch ist. `side` ist die Breite der
    /// Einstellungs-Bubble links daneben (0, wenn sie zu ist). Die Ton-Spalte steht mittig
    /// unter dem Symbol, die Einstellungen wachsen nach links, und alles bleibt auf dem
    /// Bildschirm. Ist er zu schmal, bleibt der linke Rand sichtbar.
    pub fn place(&self, anchor: &Anchor, height: f64, side: f64) -> Frame {
        let s = self.scale;
        let mixer = (WIDTH * s).round();
        let side = (clean(side, 0.0, 0.0, MAX_SIDE) * s).round();
        let room = self.room(Some(anchor));
        let h = (clean(height, room, MIN_HEIGHT, room) * s).round();
        let mut left = anchor.x - mixer / 2.0;
        if let Some(a) = anchor.area {
            left = left.min(a.x + a.w - MARGIN - mixer).max(a.x + MARGIN + side);
        }
        Frame { x: (left - side).round(), y: anchor.y.round(), w: mixer + side, h }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let d = ViewPrefs::default();
        assert_eq!((d.scale, d.gap, d.expanded, d.accent, d.bubbles, d.lang), (1.0, 10.0, false, None, true, None));
        // Neue Nutzer: nur „Aktualisierung“ aufgeklappt
        assert_eq!((d.app_open, d.look_open, d.update_open, d.plugins_open, d.hidden_open), (false, false, true, false, false));
        assert_eq!(ViewPrefs::parse(b""), d);
        assert_eq!(ViewPrefs::parse(b"kaputt"), d);
        assert_eq!(ViewPrefs::parse(b"[1, 2]"), d);
        assert_eq!(ViewPrefs::parse(b"{}"), d);
    }

    #[test]
    fn each_value_on_its_own() {
        let d = ViewPrefs::default();
        let p = ViewPrefs::parse(br##"{"scale": "gross", "gap": 4, "expanded": true, "accent": "#FF8800", "bubbles": false, "lang": "en"}"##);
        let want = ViewPrefs { gap: 4.0, expanded: true, accent: Some(Rgb(255, 136, 0)), bubbles: false, lang: Some(Lang::En), ..d };
        assert_eq!(p, want);
        let p = ViewPrefs::parse(br#"{"scale": 0.85, "gap": null, "expanded": "ja", "accent": "rot", "bubbles": 0, "neu": 1, "lang": "fr"}"#);
        assert_eq!(p, ViewPrefs { scale: 0.85, ..d });
        let p = ViewPrefs::parse(
            br#"{"lang": "de-AT", "app_open": true, "look_open": true, "update_open": false, "plugins_open": true, "vis_open": true, "hidden_open": true}"#,
        );
        let want = ViewPrefs {
            lang: Some(Lang::De),
            app_open: true,
            look_open: true,
            update_open: false,
            plugins_open: true,
            vis_open: true,
            hidden_open: true,
            ..d
        };
        assert_eq!(p, want);
        assert_eq!(ViewPrefs::parse(br#"{"lang": null, "update_open": "nein"}"#), d);
        // Plugin-Gruppen
        let p = ViewPrefs::parse(br#"{"fx_apple_open": true, "fx_au_open": 1, "fx_vst3_open": false, "fx_clap_open": true}"#);
        assert_eq!(p, ViewPrefs { fx_apple_open: true, fx_clap_open: true, ..d });
        assert_eq!(ViewPrefs::parse(&p.to_json()), p);
        assert_eq!(ViewPrefs::from_value(&serde_json::json!({"lang": "de"})).lang, Some(Lang::De));
        assert_eq!(ViewPrefs::from_value(&serde_json::json!("de")), d);
    }

    #[test]
    fn limits_and_steps() {
        let p = ViewPrefs::parse(br#"{"scale": 9, "gap": -3}"#);
        assert_eq!((p.scale, p.gap), (MAX_SCALE, MIN_GAP));
        let p = ViewPrefs::parse(br#"{"scale": 0.1, "gap": 1e9}"#);
        assert_eq!((p.scale, p.gap), (MIN_SCALE, MAX_GAP));
        let p = ViewPrefs { scale: 0.93, gap: 7.4, expanded: true, ..ViewPrefs::default() }.sanitized();
        assert_eq!(p, ViewPrefs { scale: 0.95, gap: 7.0, expanded: true, ..ViewPrefs::default() });
        // Unter 4 Punkten laufen die Glasränder ineinander.
        assert_eq!(ViewPrefs { gap: 0.0, ..ViewPrefs::default() }.sanitized().gap, 4.0);
        let p = ViewPrefs { scale: f64::NAN, gap: f64::INFINITY, ..ViewPrefs::default() }.sanitized();
        assert_eq!(p, ViewPrefs::default());
    }

    #[test]
    fn save_and_load() {
        let p = ViewPrefs {
            scale: 0.8,
            gap: 5.0,
            expanded: true,
            accent: Some(Rgb(1, 2, 254)),
            bubbles: false,
            lang: Some(Lang::De),
            app_open: true,
            look_open: true,
            update_open: false,
            plugins_open: true,
            vis_open: true,
            hidden_open: true,
            fx_apple_open: true,
            fx_au_open: false,
            fx_vst3_open: true,
            fx_clap_open: true,
        };
        assert_eq!(ViewPrefs::parse(&p.to_json()), p);
        let d = ViewPrefs::default();
        assert_eq!(ViewPrefs::parse(&d.to_json()), d);
        assert!(String::from_utf8(d.to_json()).unwrap().contains("\"lang\": null"));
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
    fn window_under_the_icon() {
        let d = ViewPrefs::default();
        let screen = Area { x: 0.0, y: 37.0, w: 1470.0, h: 850.0 };
        let icon = Anchor { x: 1000.0, y: 43.0, area: Some(screen) };
        // Mittig unter dem Symbol, so hoch wie der Inhalt.
        assert_eq!(d.place(&icon, 300.0, 0.0), Frame { x: 820.0, y: 43.0, w: 360.0, h: 300.0 });
        // Einstellungen offen: das Fenster wächst nach links, die Ton-Spalte bleibt.
        assert_eq!(d.place(&icon, 300.0, 310.0), Frame { x: 510.0, y: 43.0, w: 670.0, h: 300.0 });
        // Symbol ganz rechts: Fenster rückt nach links, 8 Punkte Rand.
        let right = Anchor { x: 1450.0, ..icon };
        assert_eq!(d.place(&right, 300.0, 0.0).x, 1470.0 - 8.0 - 360.0);
        // Bei 120 % auch.
        let big = ViewPrefs { scale: 1.2, ..d };
        let f = big.place(&right, 300.0, 0.0);
        assert_eq!((f.x + f.w, f.w, f.h), (1462.0, 432.0, 360.0));
        // Symbol ganz links und Einstellungen offen: alles rückt nach rechts.
        let left = Anchor { x: 20.0, ..icon };
        assert_eq!(d.place(&left, 300.0, 310.0), Frame { x: 8.0, y: 43.0, w: 670.0, h: 300.0 });
        // Bildschirm zu schmal: der linke Rand bleibt sichtbar.
        let tiny = Anchor { x: 100.0, y: 43.0, area: Some(Area { w: 500.0, ..screen }) };
        assert_eq!(d.place(&tiny, 300.0, 310.0).x, 8.0);
    }

    #[test]
    fn window_fits_on_the_screen() {
        let d = ViewPrefs::default();
        let screen = Area { x: 0.0, y: 37.0, w: 1470.0, h: 850.0 };
        let icon = Anchor { x: 1000.0, y: 43.0, area: Some(screen) };
        // Platz bis 8 Punkte über dem unteren Rand: 37 + 850 - 8 - 43 = 836.
        assert_eq!(d.room(Some(&icon)), 680.0);
        let big = ViewPrefs { scale: 1.2, ..d };
        assert_eq!(big.room(Some(&icon)), 680.0);
        let low = Anchor { area: Some(Area { h: 700.0, ..screen }), ..icon };
        assert_eq!(d.room(Some(&low)), 680.0);
        assert_eq!(big.room(Some(&low)), (686.0_f64 / 1.2).floor());
        // Höher als der Platz wird das Fenster nie, die Liste scrollt dann.
        let f = big.place(&low, 5000.0, 0.0);
        assert!(f.y + f.h <= 37.0 + 700.0 - 8.0 + 0.5, "{f:?}");
        assert_eq!(f.h, (571.0_f64 * 1.2).round());
        // Ohne Bildschirm: nur die Obergrenze.
        assert_eq!(d.room(None), MAX_HEIGHT);
        let blind = Anchor { area: None, ..icon };
        assert_eq!(big.place(&blind, 5000.0, 0.0).h, (680.0_f64 * 1.2).round());
        // Winziger Bildschirm: wenigstens die kleinste Höhe.
        let flat = Anchor { area: Some(Area { h: 10.0, ..screen }), ..icon };
        assert_eq!(d.room(Some(&flat)), MIN_HEIGHT);
        assert_eq!(d.place(&flat, 10.0, 0.0).h, MIN_HEIGHT);
        // Unsinnige Zahlen.
        assert_eq!(d.place(&icon, f64::NAN, f64::INFINITY), Frame { x: 820.0, y: 43.0, w: 360.0, h: 680.0 });
        assert_eq!(d.place(&icon, -5.0, -5.0).w, 360.0);
        assert_eq!(d.place(&icon, 300.0, 9999.0).w, 360.0 + MAX_SIDE);
        let odd = Anchor { y: f64::NAN, ..icon };
        assert_eq!(d.room(Some(&odd)), MAX_HEIGHT);
    }
}
