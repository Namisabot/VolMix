//! VolMix: Menüleisten-App mit Lautstärkeregler und Mute pro App.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{ActivationPolicy, AppHandle, Manager, PhysicalPosition, State, WindowEvent};
use volmix_audio::{AppInfo, Mixer};

struct AppState {
    mixer: Arc<Mutex<Mixer>>,
    /// Wann das Fenster zuletzt durch Fokusverlust versteckt wurde. Verhindert,
    /// dass ein Klick aufs Menüleisten-Symbol es sofort wieder öffnet.
    last_hidden: Mutex<Instant>,
}

#[derive(Serialize)]
struct Snapshot {
    apps: Vec<AppInfo>,
    error: Option<String>,
}

#[tauri::command]
fn get_apps(state: State<AppState>) -> Snapshot {
    let m = state.mixer.lock().unwrap();
    Snapshot { apps: m.apps(), error: m.last_error.clone() }
}

#[tauri::command]
fn set_volume(state: State<AppState>, key: String, volume: f32) {
    state.mixer.lock().unwrap().set_volume(&key, volume);
}

#[tauri::command]
fn set_muted(state: State<AppState>, key: String, muted: bool) {
    state.mixer.lock().unwrap().set_muted(&key, muted);
}

fn toggle_window(app: &AppHandle, icon_rect: tauri::Rect) {
    let Some(w) = app.get_webview_window("main") else { return };
    if w.is_visible().unwrap_or(false) {
        let _ = w.hide();
        return;
    }
    let state = app.state::<AppState>();
    if state.last_hidden.lock().unwrap().elapsed() < Duration::from_millis(250) {
        return;
    }
    // Fenster mittig unter dem Menüleisten-Symbol platzieren.
    let scale = w.scale_factor().unwrap_or(2.0);
    let pos = icon_rect.position.to_physical::<f64>(scale);
    let size = icon_rect.size.to_physical::<f64>(scale);
    let win = w.outer_size().unwrap_or_default();
    let x = pos.x + size.width / 2.0 - win.width as f64 / 2.0;
    let y = pos.y + size.height + 4.0 * scale;
    let _ = w.set_position(PhysicalPosition::new(x.max(0.0), y));
    let _ = w.show();
    let _ = w.set_focus();
}

fn main() {
    let mixer = Arc::new(Mutex::new(Mixer::new()));

    // Hintergrund: einmal pro Sekunde Apps und Ausgabegerät prüfen.
    let bg = mixer.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        bg.lock().unwrap().refresh();
    });

    tauri::Builder::default()
        .manage(AppState { mixer, last_hidden: Mutex::new(Instant::now() - Duration::from_secs(10)) })
        .invoke_handler(tauri::generate_handler![get_apps, set_volume, set_muted])
        .setup(|app| {
            // Kein Dock-Symbol, nur Menüleiste.
            app.set_activation_policy(ActivationPolicy::Accessory);

            let quit = MenuItem::with_id(app, "quit", "VolMix beenden", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&quit])?;

            TrayIconBuilder::with_id("volmix")
                .icon_templated(tauri::include_image!("icons/tray.png"))
                .tooltip("VolMix")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| {
                    if event.id() == "quit" {
                        app.exit(0);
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
                *window.state::<AppState>().last_hidden.lock().unwrap() = Instant::now();
            }
        })
        .run(tauri::generate_context!())
        .expect("VolMix konnte nicht gestartet werden");
}
