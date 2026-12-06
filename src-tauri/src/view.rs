//! Darstellung der Oberfläche (Größe, Abstand, Farbe, Bubbles, App-Liste ein- oder
//! ausgeklappt) und wo das Fenster liegt. Die Regeln stehen in volmix-core, hier nur
//! Laden, Speichern und Anwenden.

use std::path::PathBuf;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSScreen, NSWindow};
use objc2_foundation::{NSLocale, NSPoint, NSRect, NSSize};
use tauri::{LogicalSize, WebviewWindow};
use volmix_core::view::{Anchor, Area, Frame};
pub use volmix_core::view::ViewPrefs;

fn path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("VolMix").join("view.json"))
}

/// Die Sprachen aus den Systemeinstellungen, die bevorzugte zuerst (z. B. „de-DE“, „en-US“).
pub fn system_languages() -> Vec<String> {
    NSLocale::preferredLanguages().iter().map(|s| s.to_string()).collect()
}

pub fn load() -> ViewPrefs {
    path().and_then(|p| std::fs::read(p).ok()).map(|b| ViewPrefs::parse(&b)).unwrap_or_default()
}

pub fn save(prefs: &ViewPrefs) {
    let Some(p) = path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, prefs.to_json());
}

/// Was das Fenster zuletzt brauchte: wo das Menüleisten-Symbol ist, wie hoch der Inhalt
/// ist und wie breit die Einstellungs-Bubble links daneben (CSS-Pixel bei 100 %).
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub anchor: Option<Anchor>,
    pub height: f64,
    pub side: f64,
}

impl Default for Layout {
    fn default() -> Self {
        Self { anchor: None, height: 420.0, side: 0.0 }
    }
}

/// Wo das Fenster unter dem Menüleisten-Symbol hinkommt, und auf welchem Bildschirm.
pub fn anchor(window: &WebviewWindow, icon: tauri::Rect) -> Anchor {
    let fallback = window.scale_factor().unwrap_or(2.0);
    let pos = icon.position.to_physical::<f64>(fallback);
    let screen = window.available_monitors().ok().and_then(|ms| {
        ms.into_iter().find(|m| {
            let (mp, ms) = (m.position(), m.size());
            (mp.x as f64..mp.x as f64 + ms.width as f64).contains(&pos.x)
                && (mp.y as f64..mp.y as f64 + ms.height as f64).contains(&pos.y)
        })
    });
    let sf = screen.as_ref().map_or(fallback, |m| m.scale_factor());
    let pos = icon.position.to_logical::<f64>(sf);
    let size = icon.size.to_logical::<f64>(sf);
    let area = screen.map(|m| {
        let a = m.work_area();
        let (p, s) = (a.position.to_logical::<f64>(sf), a.size.to_logical::<f64>(sf));
        Area { x: p.x, y: p.y, w: s.width, h: s.height }
    });
    // Das Fenster beginnt direkt unter der Menüleiste. Den Abstand bis zur ersten Bubble
    // gibt die Oberfläche selbst (so groß wie der Abstand zwischen den Bubbles).
    Anchor { x: pos.x + size.width / 2.0, y: pos.y + size.height, area }
}

/// Fenster an Inhalt und Bildschirm anpassen. Gibt zurück, wie hoch der Inhalt
/// (CSS-Pixel) höchstens sein darf, damit alles auf den Bildschirm passt.
pub fn fit(window: &WebviewWindow, prefs: &ViewPrefs, layout: &Layout) -> f64 {
    match &layout.anchor {
        Some(anchor) => set_frame(window, prefs.place(anchor, layout.height, layout.side)),
        // Noch nie geöffnet: nur die Größe, die Lage kommt beim Öffnen.
        None => {
            let f = prefs.place(&Anchor { x: 0.0, y: 0.0, area: None }, layout.height, layout.side);
            let _ = window.set_size(LogicalSize::new(f.w, f.h));
        }
    }
    prefs.room(layout.anchor.as_ref())
}

/// Lage und Größe in einem Schritt setzen, damit nichts springt.
fn set_frame(window: &WebviewWindow, f: Frame) {
    let w = window.clone();
    let _ = window.run_on_main_thread(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let Ok(ptr) = w.ns_window() else { return };
        let ns_window: &NSWindow = unsafe { &*(ptr as *const NSWindow) };
        // macOS zählt von unten links des Hauptbildschirms (der mit der Menüleiste).
        let Some(main) = NSScreen::screens(mtm).firstObject() else { return };
        let top = main.frame().origin.y + main.frame().size.height;
        let rect = NSRect::new(NSPoint::new(f.x, top - f.y - f.h), NSSize::new(f.w, f.h));
        ns_window.setFrame_display(rect, true);
    });
}

/// Größe auf die Oberfläche anwenden (wie Zoomen im Browser).
pub fn apply_zoom(window: &WebviewWindow, prefs: &ViewPrefs) -> Result<(), String> {
    window.set_zoom(prefs.scale).map_err(|e| e.to_string())
}
