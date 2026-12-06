//! Echte macOS-Glas-Flächen (Liquid Glass, ab macOS 26) hinter den "Bubbles" der Oberfläche.
//!
//! Das Fenster selbst ist komplett durchsichtig. Die Oberfläche (HTML) meldet, wo ihre
//! Kacheln liegen, und wir legen genau dort je eine `NSGlassEffectView` unter die Webansicht.
//! Dadurch sieht jede Kachel aus wie im Kontrollzentrum, und dazwischen ist nichts.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSGlassEffectView, NSGlassEffectViewStyle, NSView, NSWindow, NSWindowOrderingMode,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use serde::Deserialize;
use tauri::WebviewWindow;

/// Eine Kachel, gemessen von oben links im Fenster (in Punkten, nach `scaled`).
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct GlassRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// Eckenradius
    pub r: f64,
}

impl GlassRect {
    /// In Punkte umrechnen, wenn die Oberfläche vergrößert oder verkleinert ist.
    pub fn scaled(self, s: f64) -> Self {
        Self { x: self.x * s, y: self.y * s, w: self.w * s, h: self.h * s, r: self.r * s }
    }
}

thread_local! {
    // Nur im Haupt-Thread benutzt (AppKit).
    static VIEWS: RefCell<Vec<Retained<NSGlassEffectView>>> = const { RefCell::new(Vec::new()) };
}

/// Gibt es Liquid Glass auf diesem Mac (macOS 26 oder neuer)?
pub fn available() -> bool {
    AnyClass::get(c"NSGlassEffectView").is_some()
}

/// Muss im Haupt-Thread laufen.
pub fn apply(window: &WebviewWindow, rects: &[GlassRect]) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if !available() {
        return;
    }
    let Ok(ptr) = window.ns_window() else { return };
    let ns_window: &NSWindow = unsafe { &*(ptr as *const NSWindow) };
    let Some(content) = ns_window.contentView() else { return };
    let height = content.bounds().size.height;
    let flipped = content.isFlipped();

    VIEWS.with(|views| {
        let mut views = views.borrow_mut();
        // Fehlende Glas-Flächen anlegen (ganz nach hinten, unter die Webansicht).
        while views.len() < rects.len() {
            let glass = NSGlassEffectView::initWithFrame(mtm.alloc(), NSRect::ZERO);
            glass.setStyle(NSGlassEffectViewStyle::Regular);
            // Abstand nach oben und nach rechts festhalten, wenn sich das Fenster ändert:
            // Die Oberfläche hängt am rechten Rand (links kommen die Einstellungen dazu).
            let top = if flipped {
                NSAutoresizingMaskOptions::ViewMaxYMargin
            } else {
                NSAutoresizingMaskOptions::ViewMinYMargin
            };
            glass.setAutoresizingMask(top | NSAutoresizingMaskOptions::ViewMinXMargin);
            content.addSubview_positioned_relativeTo(&glass, NSWindowOrderingMode::Below, None::<&NSView>);
            views.push(glass);
        }
        // Überzählige entfernen.
        while views.len() > rects.len() {
            if let Some(v) = views.pop() {
                v.removeFromSuperview();
            }
        }
        for (view, r) in views.iter().zip(rects) {
            let y = if flipped { r.y } else { height - r.y - r.h };
            view.setFrame(NSRect::new(NSPoint::new(r.x, y), NSSize::new(r.w, r.h)));
            view.setCornerRadius(r.r);
        }
    });
}
