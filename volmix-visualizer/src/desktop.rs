// The window's place below the desktop icons follows infrasonic
// (https://github.com/FionaPreroll/infrasonic, crates/desktop/src/macos.rs, GPL-3.0-only there), used with its
// author's permission.
//! Das Fenster auf dem Desktop: so groß wie der Bildschirm, direkt unter den Symbolen des
//! Finders und damit über dem Hintergrundbild, auf allen Spaces. Klicks gehen hindurch.

use std::ptr::NonNull;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use objc2::rc::{Retained, autoreleasepool};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSEventMask, NSScreen, NSView, NSWindow, NSWindowAnimationBehavior,
    NSWindowCollectionBehavior, NSWindowOcclusionState, NSWindowStyleMask,
};
use objc2_core_graphics::{CGWindowLevelForKey, CGWindowLevelKey};
use objc2_foundation::{NSActivityOptions, NSDate, NSDefaultRunLoopMode, NSProcessInfo, NSRect, NSString};
use volmix_core::visfeed::{Listener, Mix, default_socket};
use wgpu::rwh::{AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle};

use crate::helper::{self, Session, Stage};
use crate::render::{Gpu, Player};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    /// Geschätzte Restlaufzeit in Sekunden; −2, wenn der Mac am Strom hängt (oder keinen
    /// Akku hat), −1, solange im Akkubetrieb noch geschätzt wird.
    fn IOPSGetTimeRemainingEstimate() -> f64;
}
/// `kIOPSTimeRemainingUnlimited`
const UNLIMITED: f64 = -2.0;

struct Desktop {
    mtm: MainThreadMarker,
    app: Retained<NSApplication>,
    window: Retained<NSWindow>,
    view: Retained<NSView>,
    /// Wo das Fenster liegt (Punkte) und wie viele Pixel ein Punkt hat
    frame: NSRect,
    scale: f64,
    alpha: f32,
}

/// Der Bildschirm mit dem Namen `chosen`; sonst der Hauptbildschirm (der mit der Menüleiste).
fn screen(mtm: MainThreadMarker, chosen: &str) -> Option<Retained<NSScreen>> {
    let all = NSScreen::screens(mtm);
    all.iter().find(|s| !chosen.is_empty() && s.localizedName().to_string() == chosen).or_else(|| all.iter().next())
}

impl Desktop {
    fn open(mtm: MainThreadMarker, app: Retained<NSApplication>, chosen: &str) -> Result<Self, String> {
        let screen = screen(mtm, chosen).ok_or("no screen")?;
        let frame = screen.frame();
        // SAFETY: gewöhnliches Anlegen eines Fensters auf dem Haupt-Thread; es wird nie
        // geschlossen (`setReleasedWhenClosed(false)`), `Retained` hält es am Leben.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), frame, NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, false);
            window.setReleasedWhenClosed(false);
            window
        };
        let icons = CGWindowLevelForKey(CGWindowLevelKey::DesktopIconWindowLevelKey);
        window.setLevel(icons as isize - 1);
        // Auf jedem Space, von Mission Control in Ruhe gelassen, nicht im Fensterwechsel.
        window.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::Stationary | NSWindowCollectionBehavior::IgnoresCycle);
        window.setIgnoresMouseEvents(true);
        window.setExcludedFromWindowsMenu(true);
        window.setCanHide(false);
        window.setHasShadow(false);
        window.setOpaque(true);
        window.setBackgroundColor(Some(&NSColor::blackColor()));
        window.setAnimationBehavior(NSWindowAnimationBehavior::None);
        window.setAlphaValue(0.0);
        window.setFrame_display(frame, false);
        let view = window.contentView().ok_or("the window has no view")?;
        view.setWantsLayer(true);
        Ok(Self { mtm, app, window, view, frame, scale: screen.backingScaleFactor(), alpha: 0.0 })
    }

    fn pixels(&self) -> (u32, u32) {
        let side = |points: f64| (points * self.scale).round().clamp(1.0, 16_384.0) as u32;
        (side(self.frame.size.width), side(self.frame.size.height))
    }

    /// Die Fläche, auf die die Grafik zeichnet.
    fn surface(&self, instance: &wgpu::Instance) -> Result<wgpu::Surface<'static>, String> {
        let view = NonNull::from(&*self.view).cast();
        // SAFETY: `view` ist die Ansicht des Fensters; beide leben, solange dieser Prozess
        // läuft (das Fenster wird nie geschlossen), also länger als die Fläche.
        unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(RawDisplayHandle::AppKit(AppKitDisplayHandle::new())),
                raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(view)),
            })
        }
        .map_err(|e| format!("cannot draw into the window: {e}"))
    }

    /// Arbeitet die Ereignisse des Fensters ab und wartet dabei `wait`.
    fn pump(&mut self, wait: Duration) {
        let end = Instant::now() + wait;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let idle = autoreleasepool(|_| {
                let until = NSDate::dateWithTimeIntervalSinceNow(left.as_secs_f64());
                // SAFETY: Die Konstante von Foundation gibt es immer.
                let mode = unsafe { NSDefaultRunLoopMode };
                match self.app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&until), mode, true) {
                    Some(event) => {
                        self.app.sendEvent(&event);
                        false
                    }
                    None => true,
                }
            });
            if idle || Instant::now() >= end {
                return;
            }
        }
    }
}

impl Stage for Desktop {
    fn set_alpha(&mut self, alpha: f32) {
        if alpha == self.alpha {
            return;
        }
        if alpha <= 0.0 {
            self.window.orderOut(None);
        } else if self.alpha <= 0.0 {
            self.window.orderFrontRegardless();
        }
        self.window.setAlphaValue(f64::from(alpha.clamp(0.0, 1.0)));
        self.alpha = alpha;
    }

    fn visible(&self) -> bool {
        self.window.occlusionState().contains(NSWindowOcclusionState::Visible)
    }

    fn place(&mut self, chosen: &str) -> (u32, u32) {
        if let Some(screen) = screen(self.mtm, chosen) {
            let (frame, scale) = (screen.frame(), screen.backingScaleFactor());
            if frame != self.frame || scale != self.scale {
                self.window.setFrame_display(frame, true);
                self.frame = frame;
                self.scale = scale;
            }
        }
        self.pixels()
    }

    fn on_battery(&self) -> bool {
        // SAFETY: Funktion von IOKit ohne Argumente.
        unsafe { IOPSGetTimeRemainingEstimate() != UNLIMITED }
    }
}

/// Das Hilfsprogramm: läuft, bis VolMix es beendet oder die Grafik nicht mehr geht.
pub(crate) fn run() -> i32 {
    let Some(mtm) = MainThreadMarker::new() else {
        return helper::failed("not started on the main thread");
    };
    let app = NSApplication::sharedApplication(mtm);
    // Kein Dock-Symbol, kein Menü.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    // Ohne das bremst macOS einen Prozess ohne sichtbares Fenster (App Nap): der Ton käme
    // nach einer Pause erst Sekunden später wieder ins Bild. Der Ruhezustand bleibt erlaubt.
    let _awake = NSProcessInfo::processInfo().beginActivityWithOptions_reason(NSActivityOptions::UserInitiatedAllowingIdleSystemSleep, &NSString::from_str("VolMix visualizer"));

    let commands = helper::commands();
    let Some((draw, sources)) = helper::first_commands(&commands) else {
        return 0;
    };
    let mix = Arc::new(Mutex::new(Mix::new(Instant::now())));
    let _listener = match default_socket().map(|at| Listener::start(&at, mix.clone())) {
        Some(Ok(listener)) => Some(listener),
        Some(Err(e)) => {
            log::error!("volmix-visualizer: cannot listen for sound: {e}");
            None
        }
        None => {
            log::error!("volmix-visualizer: no place for the sound socket");
            None
        }
    };
    let desktop = match Desktop::open(mtm, app, &draw.screen) {
        Ok(desktop) => desktop,
        Err(e) => return helper::failed(&e),
    };
    let (width, height) = desktop.pixels();
    let instance = wgpu::Instance::default();
    let gpu = match desktop.surface(&instance).and_then(|surface| Gpu::open(&instance, surface, width, height)) {
        Ok(gpu) => gpu,
        Err(e) => return helper::failed(&e),
    };
    log::info!("volmix-visualizer: drawing {width}x{height} with {}", gpu.adapter);
    let now = Instant::now();
    let player = match Player::new(gpu, &sources, draw.clone(), 48_000, now) {
        Ok(player) => player,
        Err(e) => return helper::failed(&e),
    };
    helper::serve(Session::new(desktop, player, mix, draw, now), &commands, Desktop::pump)
}
