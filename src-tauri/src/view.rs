//! Darstellung der Oberfläche (Größe, Abstand, Farbe, App-Liste ein- oder ausgeklappt).
//! Die Regeln stehen in volmix-core, hier nur Laden, Speichern und Anwenden.

use std::path::PathBuf;

use tauri::{LogicalSize, PhysicalPosition, WebviewWindow};
pub use volmix_core::view::{Rgb, ViewPrefs};
use volmix_core::view::keep_centered;

fn path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("VolMix").join("view.json"))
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

/// Fenster auf die Größe für einen Inhalt bringen, der bei 100 % `content_height` hoch
/// ist. Die Oberkante bleibt, wo sie ist, und das Fenster bleibt mittig.
pub fn fit(window: &WebviewWindow, prefs: &ViewPrefs, content_height: f64) -> Result<(), String> {
    let (w, h) = prefs.window_size(content_height);
    let pos = window.outer_position().map_err(|e| e.to_string())?;
    let old_width = window.outer_size().map_err(|e| e.to_string())?.width as f64;
    let new_width = w * window.scale_factor().unwrap_or(2.0);
    window.set_size(LogicalSize::new(w, h)).map_err(|e| e.to_string())?;
    let x = keep_centered(pos.x as f64, old_width, new_width).round() as i32;
    window.set_position(PhysicalPosition::new(x, pos.y)).map_err(|e| e.to_string())?;
    Ok(())
}

/// Größe auf die Oberfläche anwenden (wie Zoomen im Browser).
pub fn apply_zoom(window: &WebviewWindow, prefs: &ViewPrefs) -> Result<(), String> {
    window.set_zoom(prefs.scale).map_err(|e| e.to_string())
}
