//! VolMix: Menüleisten-App mit Lautstärkeregler und Mute pro App.

mod glass;
mod login;

use std::panic::AssertUnwindSafe;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{ActivationPolicy, AppHandle, LogicalSize, Manager, PhysicalPosition, State, WebviewWindow, WindowEvent};
use volmix_audio::{AppInfo, HiddenApp, Mixer, OutputState};

/// Breite des Fensters (logische Punkte). Die Höhe passt sich dem Inhalt an.
const WIDTH: f64 = 360.0;
const MAX_HEIGHT: f64 = 680.0;

struct AppState {
    mixer: Arc<Mutex<Mixer>>,
    /// Wann das Fenster zuletzt durch Fokusverlust versteckt wurde. Verhindert,
    /// dass ein Klick aufs Menüleisten-Symbol es sofort wieder öffnet.
    last_hidden: Mutex<Instant>,
}

#[derive(Serialize)]
struct Snapshot {
    output: OutputState,
    apps: Vec<AppInfo>,
    /// Ausgeblendete Apps (für das ⋯-Menü)
    hidden: Vec<HiddenApp>,
    error: Option<String>,
}

/// Mixer sperren. Ist zuvor etwas schiefgegangen (Panik), wird trotzdem weitergearbeitet.
fn lock(m: &Mutex<Mixer>) -> MutexGuard<'_, Mixer> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Wie `lock`, wartet aber höchstens `max`. Für das Beenden, damit nichts hängen bleibt.
fn lock_for(m: &Mutex<Mixer>, max: Duration) -> Option<MutexGuard<'_, Mixer>> {
    let start = Instant::now();
    loop {
        match m.try_lock() {
            Ok(g) => return Some(g),
            Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(TryLockError::WouldBlock) if start.elapsed() < max => std::thread::sleep(Duration::from_millis(20)),
            Err(TryLockError::WouldBlock) => return None,
        }
    }
}

/// VolMix beenden: Umleitungen entfernen, Einstellungen speichern, dann schließen.
/// Läuft im Hintergrund und hat eine Notbremse, damit das Beenden nie hängen bleibt.
fn quit_app(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(4));
            volmix_audio::instance::hard_exit(0);
        });
        let mixer = app.state::<AppState>().mixer.clone();
        if let Some(mut m) = lock_for(&mixer, Duration::from_secs(2)) {
            m.shutdown();
        }
        app.exit(0);
    });
}

// Alle Befehle laufen "async", also nicht im Haupt-Thread: Core-Audio-Aufrufe
// können kurz blockieren und sollen die Oberfläche nicht einfrieren.

#[tauri::command]
async fn get_state(state: State<'_, AppState>) -> Result<Snapshot, String> {
    let m = lock(&state.mixer);
    Ok(Snapshot { output: m.output(), apps: m.apps(), hidden: m.hidden_apps(), error: m.error() })
}

/// App aus der Liste aus- oder wieder einblenden. Ihre Lautstärke gilt weiter.
#[tauri::command]
async fn set_hidden(state: State<'_, AppState>, key: String, hidden: bool) -> Result<(), String> {
    lock(&state.mixer).set_hidden(&key, hidden);
    Ok(())
}

#[tauri::command]
async fn set_volume(state: State<'_, AppState>, key: String, volume: f32) -> Result<(), String> {
    lock(&state.mixer).set_volume(&key, volume);
    Ok(())
}

#[tauri::command]
async fn set_muted(state: State<'_, AppState>, key: String, muted: bool) -> Result<(), String> {
    lock(&state.mixer).set_muted(&key, muted);
    Ok(())
}

#[tauri::command]
async fn set_output_volume(state: State<'_, AppState>, volume: f32) -> Result<(), String> {
    lock(&state.mixer).set_output_volume(volume);
    Ok(())
}

#[tauri::command]
async fn set_output_muted(state: State<'_, AppState>, muted: bool) -> Result<(), String> {
    lock(&state.mixer).set_output_muted(muted);
    Ok(())
}

#[tauri::command]
async fn set_output_device(state: State<'_, AppState>, id: u32) -> Result<(), String> {
    lock(&state.mixer).set_output_device(id);
    Ok(())
}

/// Passt die Fensterhöhe an den Inhalt an; die Oberkante bleibt, wo sie ist.
#[tauri::command]
async fn fit_window(window: WebviewWindow, height: f64) -> Result<(), String> {
    let h = height.clamp(120.0, MAX_HEIGHT).round();
    let pos = window.outer_position().map_err(|e| e.to_string())?;
    window.set_size(LogicalSize::new(WIDTH, h)).map_err(|e| e.to_string())?;
    window.set_position(pos).map_err(|e| e.to_string())?;
    Ok(())
}

/// Legt echte Glas-Flächen hinter die Kacheln. Antwortet `false`, wenn es auf diesem
/// Mac kein Liquid Glass gibt (dann zeichnet die Oberfläche einen eigenen Hintergrund).
#[tauri::command]
async fn set_glass(window: WebviewWindow, rects: Vec<glass::GlassRect>) -> Result<bool, String> {
    if !glass::available() {
        return Ok(false);
    }
    let w = window.clone();
    window.run_on_main_thread(move || glass::apply(&w, &rects)).map_err(|e| e.to_string())?;
    Ok(true)
}

#[tauri::command]
async fn quit(app: AppHandle) -> Result<(), String> {
    quit_app(&app);
    Ok(())
}

/// Zusatz zur Versionsnummer, z. B. „Testversion 1a2b3c4“ (leer bei offiziellen Versionen).
#[tauri::command]
async fn build_label() -> Result<Option<String>, String> {
    Ok(option_env!("VOLMIX_BUILD").map(str::to_string))
}

#[tauri::command]
async fn get_login_item() -> Result<login::LoginState, String> {
    Ok(login::state())
}

#[tauri::command]
async fn set_login_item(enabled: bool) -> Result<login::LoginState, String> {
    login::set(enabled)
}

#[tauri::command]
async fn open_login_settings() -> Result<(), String> {
    login::open_settings();
    Ok(())
}

fn toggle_window(app: &AppHandle, icon_rect: tauri::Rect) {
    let Some(w) = app.get_webview_window("main") else { return };
    if w.is_visible().unwrap_or(false) {
        let _ = w.hide();
        return;
    }
    let state = app.state::<AppState>();
    if state.last_hidden.lock().unwrap_or_else(|e| e.into_inner()).elapsed() < Duration::from_millis(250) {
        return;
    }
    // Fenster mittig unter dem Menüleisten-Symbol platzieren, aber nicht über den Bildschirmrand hinaus.
    let scale = w.scale_factor().unwrap_or(2.0);
    let pos = icon_rect.position.to_physical::<f64>(scale);
    let size = icon_rect.size.to_physical::<f64>(scale);
    let win = w.outer_size().unwrap_or_default();
    let mut x = pos.x + size.width / 2.0 - win.width as f64 / 2.0;
    let y = pos.y + size.height + 6.0 * scale;
    if let Ok(monitors) = w.available_monitors() {
        let screen = monitors.into_iter().find(|m| {
            let (mp, ms) = (m.position(), m.size());
            pos.x >= mp.x as f64 && pos.x < mp.x as f64 + ms.width as f64
        });
        if let Some(m) = screen {
            let margin = 8.0 * scale;
            let right = m.position().x as f64 + m.size().width as f64 - margin;
            let left = m.position().x as f64 + margin;
            x = x.min(right - win.width as f64).max(left);
        }
    }
    let _ = w.set_position(PhysicalPosition::new(x, y));
    let _ = w.show();
    let _ = w.set_focus();
}

fn main() {
    // Nur eine VolMix-Instanz: ältere, noch laufende Kopien werden beendet.
    volmix_audio::instance::quit_older_instances();

    let mixer = Arc::new(Mutex::new(Mixer::new()));

    // Hintergrund: Apps und Ausgabegerät prüfen, jede Sekunde und sofort, wenn
    // Core Audio eine Änderung meldet (z. B. eine App startet Ton).
    let (tx, rx) = mpsc::channel::<()>();
    volmix_audio::watch::watch(tx);
    let bg = mixer.clone();
    std::thread::spawn(move || {
        let exe = std::env::current_exe().ok();
        let mut last_check = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(()) => {
                    // Kurz sammeln: oft kommen mehrere Meldungen auf einmal.
                    std::thread::sleep(Duration::from_millis(150));
                    while rx.try_recv().is_ok() {}
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_secs(1)),
            }

            // Ist die App-Datei weg (z. B. Disk-Image ausgeworfen oder gelöscht),
            // beendet sich VolMix sauber, statt ohne Grundlage weiterzulaufen.
            if last_check.elapsed() >= Duration::from_secs(3) {
                last_check = Instant::now();
                if exe.as_ref().is_some_and(|p| !p.exists()) {
                    if let Some(mut m) = lock_for(&bg, Duration::from_secs(2)) {
                        m.shutdown();
                    }
                    volmix_audio::instance::hard_exit(0);
                }
            }

            // Ein Fehler in einem Durchgang soll den Hintergrund-Thread nicht beenden.
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| lock(&bg).refresh()));
        }
    });

    tauri::Builder::default()
        .manage(AppState { mixer, last_hidden: Mutex::new(Instant::now() - Duration::from_secs(10)) })
        .invoke_handler(tauri::generate_handler![
            get_state,
            set_volume,
            set_muted,
            set_hidden,
            set_output_volume,
            set_output_muted,
            set_output_device,
            fit_window,
            set_glass,
            quit,
            build_label,
            get_login_item,
            set_login_item,
            open_login_settings
        ])
        .setup(|app| {
            // Kein Dock-Symbol, nur Menüleiste.
            app.set_activation_policy(ActivationPolicy::Accessory);

            // Autostart beim Anmelden (Standard: an), im Hintergrund.
            std::thread::spawn(login::on_startup);

            let quit = MenuItem::with_id(app, "quit", "VolMix beenden", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&quit])?;

            TrayIconBuilder::with_id("volmix")
                .icon_templated(tauri::include_image!("icons/tray.png"))
                .tooltip("VolMix")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| {
                    if event.id() == "quit" {
                        quit_app(app);
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        rect,
                        ..
                    } = event
                    {
                        toggle_window(tray.app_handle(), rect);
                    }
                })
                .build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::Focused(false) = event {
                let _ = window.hide();
                *window.state::<AppState>().last_hidden.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
            }
        })
        .run(tauri::generate_context!())
        .expect("VolMix konnte nicht gestartet werden");
}
