//! VolMix: Menüleisten-App mit Lautstärkeregler und Mute pro App.

mod glass;
mod login;
mod update;
mod view;
mod vis;

use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use serde_json::{Map, Value};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{ActivationPolicy, AppHandle, Manager, State, WebviewWindow, WindowEvent};
use volmix_audio::{AppInfo, HiddenApp, Mixer, OutputState, PluginList};
use volmix_core::i18n::{self, Lang};
use volmix_core::{journal, report};

struct AppState {
    mixer: Arc<Mutex<Mixer>>,
    /// Wann das Fenster zuletzt durch Fokusverlust versteckt wurde. Verhindert,
    /// dass ein Klick aufs Menüleisten-Symbol es sofort wieder öffnet.
    last_hidden: Mutex<Instant>,
    /// Wann ein Klick aufs Symbol das Fenster zuletzt geöffnet hat (für den Doppelklick)
    last_shown: Mutex<Option<Instant>>,
    /// Größe, Abstand, App-Liste ein- oder ausgeklappt
    view: Mutex<view::ViewPrefs>,
    /// Wo das Fenster hingehört und was es zuletzt brauchte
    layout: Mutex<view::Layout>,
    /// Ist gerade die Ordnerauswahl offen? (Dann bleibt das Fenster stehen.)
    picking: std::sync::atomic::AtomicBool,
}

/// Sprache der Oberfläche festlegen: die gewählte oder die des Systems.
fn apply_language(choice: Option<Lang>) {
    i18n::set_current(Lang::pick(choice, &view::system_languages()));
}

#[derive(Serialize)]
struct Snapshot {
    output: OutputState,
    apps: Vec<AppInfo>,
    /// Ausgeblendete Apps (für das ⋯-Menü)
    hidden: Vec<HiddenApp>,
    error: Option<String>,
    /// Stand der automatischen Updates
    update: update::UpdateStatus,
    /// Eigene Ausgabegeräte merken (sonst nur, solange die App läuft)
    remember_outputs: bool,
    /// Stand der Plugin-Suche (die Oberfläche holt die Liste neu, wenn er sich ändert)
    plugin_scan: volmix_core::mixer::PluginScan,
    /// Visualizer: an oder aus, Preset auf dem Bildschirm, Fortschritt beim Laden der Sammlung
    visualizer: Value,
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

/// VolMix neu starten (nach einem Update): Umleitungen sauber entfernen, dann neu starten.
pub fn restart_app(app: &AppHandle) {
    app.state::<vis::Visualizer>().quit();
    let mixer = app.state::<AppState>().mixer.clone();
    if let Some(mut m) = lock_for(&mixer, Duration::from_secs(2)) {
        m.shutdown();
    }
    app.restart();
}

/// Spielt gerade eine leiser gestellte App Ton ab? (Dann lieber nicht neu starten.)
pub fn audio_busy(app: &AppHandle) -> bool {
    let mixer = app.state::<AppState>().mixer.clone();
    lock_for(&mixer, Duration::from_secs(1)).is_none_or(|m| m.busy())
}

/// VolMix beenden: Umleitungen entfernen, Einstellungen speichern, dann schließen.
/// Läuft im Hintergrund und hat eine Notbremse, damit das Beenden nie hängen bleibt.
fn quit_app(app: &AppHandle) {
    log::info!("quit");
    app.state::<vis::Visualizer>().quit();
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
async fn get_state(state: State<'_, AppState>, updates: State<'_, update::Updates>, visualizer: State<'_, vis::Visualizer>) -> Result<Snapshot, String> {
    let update = updates.status();
    let visualizer = visualizer.now();
    let m = lock(&state.mixer);
    Ok(Snapshot {
        output: m.output(),
        apps: m.apps(),
        hidden: m.hidden_apps(),
        error: m.error(),
        update,
        remember_outputs: m.remember_outputs(),
        plugin_scan: m.plugin_scan(),
        visualizer,
    })
}

// ---------- Visualizer ----------

/// Namen der angeschlossenen Bildschirme, so wie macOS sie nennt (im Haupt-Thread gefragt).
fn screen_names(app: &AppHandle) -> Vec<String> {
    let (tx, rx) = mpsc::channel::<Vec<String>>();
    let asked = app.run_on_main_thread(move || {
        let mut names: Vec<String> = objc2::MainThreadMarker::new()
            .map(|mtm| objc2_app_kit::NSScreen::screens(mtm).iter().map(|s| s.localizedName().to_string()).collect())
            .unwrap_or_default();
        names.dedup();
        let _ = tx.send(names);
    });
    if asked.is_err() {
        return Vec::new();
    }
    rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default()
}

/// Alles für den Abschnitt „Visualizer“ in den Einstellungen.
#[tauri::command]
async fn get_visualizer(app: AppHandle, visualizer: State<'_, vis::Visualizer>) -> Result<Value, String> {
    // Auf Wunsch einmal am Tag nach einer neueren Sammlung sehen, ohne darauf zu warten.
    let later = app.clone();
    tauri::async_runtime::spawn(async move { later.state::<vis::Visualizer>().look_if_due().await });
    Ok(visualizer.state(screen_names(&app)))
}

/// Einstellungen des Visualizers ändern (nur die genannten).
#[tauri::command]
async fn set_visualizer(state: State<'_, AppState>, visualizer: State<'_, vis::Visualizer>, change: Value) -> Result<(), String> {
    visualizer.change(&change);
    // Unter der Sperre des Mixers nachsehen, was jetzt gilt: So stimmt es auch, wenn zwei
    // Änderungen fast gleichzeitig kommen.
    let mut m = lock(&state.mixer);
    m.set_visualizer(visualizer.on());
    Ok(())
}

/// Pfeile in der Ton-Bubble: nächstes (1) oder voriges (-1) Preset.
#[tauri::command]
async fn visualizer_step(visualizer: State<'_, vis::Visualizer>, dir: i32) -> Result<(), String> {
    visualizer.step(dir);
    Ok(())
}

/// Knopf bei der großen Sammlung: nachsehen, was es gibt, oder laden.
#[tauri::command]
async fn load_preset_collection(app: AppHandle, visualizer: State<'_, vis::Visualizer>) -> Result<Value, String> {
    visualizer.collection_button().await;
    Ok(visualizer.state(screen_names(&app)))
}

/// Eigenen Ordner mit Presets wählen (Ordnerauswahl von macOS). `None`: abgebrochen.
#[tauri::command]
async fn add_preset_folder(app: AppHandle, state: State<'_, AppState>, visualizer: State<'_, vis::Visualizer>) -> Result<Option<Value>, String> {
    use std::sync::atomic::Ordering;
    let (tx, rx) = mpsc::channel::<Option<PathBuf>>();
    state.picking.store(true, Ordering::SeqCst);
    let asked = app.run_on_main_thread(move || {
        let _ = tx.send(pick_folder("vis.pickFolder"));
    });
    let picked = if asked.is_ok() { rx.recv().ok().flatten() } else { None };
    state.picking.store(false, Ordering::SeqCst);
    let Some(path) = picked.filter(|p| p.is_dir()) else {
        return Ok(None);
    };
    if !visualizer.add_folder(&path.to_string_lossy()) {
        log::info!("preset folder not added (already there or not usable)");
    }
    Ok(Some(visualizer.state(screen_names(&app))))
}

#[tauri::command]
async fn remove_preset_folder(app: AppHandle, visualizer: State<'_, vis::Visualizer>, path: String) -> Result<Value, String> {
    visualizer.remove_folder(&path);
    Ok(visualizer.state(screen_names(&app)))
}

/// Update-Einstellungen ändern (⋯-Menü > Aktualisierung).
#[tauri::command]
async fn set_update_prefs(
    app: AppHandle,
    auto: bool,
    install_now: bool,
    snapshots: bool,
) -> Result<update::UpdateStatus, String> {
    Ok(update::set_prefs(&app, volmix_core::update::UpdatePrefs { auto, install_now, snapshots }))
}

/// Knopf „Jetzt suchen“. Läuft im Hintergrund; den Stand zeigt `get_state`.
#[tauri::command]
async fn check_update(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn(async move { update::check(&app, true).await });
    Ok(())
}

/// Knopf „Installieren“ bzw. „Neu starten“.
#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    update::install_pending(&app)
}

/// App aus der Liste aus- oder wieder einblenden. Ihre Lautstärke gilt weiter.
#[tauri::command]
async fn set_hidden(state: State<'_, AppState>, key: String, hidden: bool) -> Result<(), String> {
    lock(&state.mixer).set_hidden(&key, hidden);
    Ok(())
}

/// Eigenes Ausgabegerät einer App (`uid` leer oder fehlt: Systemausgabe).
#[tauri::command]
async fn set_app_output(state: State<'_, AppState>, key: String, uid: Option<String>) -> Result<(), String> {
    let uid = uid.filter(|u| !u.is_empty());
    lock(&state.mixer).set_app_output(&key, uid.as_deref());
    Ok(())
}

/// Eigene Ausgabegeräte merken oder nur gelten lassen, solange die App läuft.
#[tauri::command]
async fn set_remember_outputs(state: State<'_, AppState>, on: bool) -> Result<(), String> {
    lock(&state.mixer).set_remember_outputs(on);
    Ok(())
}

/// Gefundene Plugins für die Einstellungen (`rescan`: Knopf „Neu suchen“).
#[tauri::command]
async fn get_plugins(state: State<'_, AppState>, rescan: bool) -> Result<PluginList, String> {
    Ok(lock(&state.mixer).plugins(rescan))
}

/// Plugin in den Einstellungen aktivieren (steht dann beim Puzzleteil zur Wahl).
#[tauri::command]
async fn set_plugin_enabled(state: State<'_, AppState>, id: String, on: bool) -> Result<(), String> {
    lock(&state.mixer).set_plugin_enabled(&id, on);
    Ok(())
}

/// Plugins pro App merken oder nur gelten lassen, solange die App läuft.
#[tauri::command]
async fn set_remember_plugins(state: State<'_, AppState>, on: bool) -> Result<(), String> {
    lock(&state.mixer).set_remember_plugins(on);
    Ok(())
}

/// Plugin zu einer App hinzufügen. Lädt es gleich (darum nicht im Haupt-Thread).
#[tauri::command]
async fn add_plugin(state: State<'_, AppState>, key: String, id: String) -> Result<bool, String> {
    Ok(lock(&state.mixer).add_plugin(&key, &id))
}

#[tauri::command]
async fn remove_plugin(state: State<'_, AppState>, key: String, id: String) -> Result<(), String> {
    lock(&state.mixer).remove_plugin(&key, &id);
    Ok(())
}

#[tauri::command]
async fn set_plugin_on(state: State<'_, AppState>, key: String, id: String, on: bool) -> Result<(), String> {
    lock(&state.mixer).set_plugin_on(&key, &id, on);
    Ok(())
}

/// Plugin an Stelle `to` schieben (⌘ + Ziehen); der Ton läuft von oben nach unten.
#[tauri::command]
async fn move_plugin(state: State<'_, AppState>, key: String, id: String, to: usize) -> Result<(), String> {
    lock(&state.mixer).move_plugin(&key, &id, to);
    Ok(())
}

/// Plugin-Liste in der App-Bubble auf- oder zuklappen (wird gemerkt).
#[tauri::command]
async fn set_plugins_open(state: State<'_, AppState>, key: String, open: bool) -> Result<(), String> {
    lock(&state.mixer).set_plugins_open(&key, open);
    Ok(())
}

/// Eigenen Ordner für VST3- und CLAP-Plugins wählen (Ordnerauswahl von macOS) und darin
/// suchen. `None`: abgebrochen.
#[tauri::command]
async fn add_plugin_folder(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<PluginList>, String> {
    use std::sync::atomic::Ordering;
    let (tx, rx) = mpsc::channel::<Option<PathBuf>>();
    state.picking.store(true, Ordering::SeqCst);
    let asked = app.run_on_main_thread(move || {
        let _ = tx.send(pick_folder("plugins.pickFolder"));
    });
    let picked = if asked.is_ok() {
        rx.recv().ok().flatten()
    } else {
        None
    };
    state.picking.store(false, Ordering::SeqCst);
    let Some(path) = picked.filter(|p| p.is_dir()) else {
        return Ok(None);
    };
    let mut m = lock(&state.mixer);
    if !m.add_plugin_folder(&path.to_string_lossy()) {
        log::info!("plugin folder not added (already there or not usable)");
    }
    Ok(Some(m.plugins(false)))
}

/// Im Haupt-Thread: Ordnerauswahl von macOS zeigen, mit dem Text `message` darüber.
fn pick_folder(message: &str) -> Option<PathBuf> {
    use objc2_app_kit::{NSApplication, NSModalResponseOK, NSOpenPanel};
    let mtm = objc2::MainThreadMarker::new()?;
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseDirectories(true);
    panel.setCanChooseFiles(false);
    panel.setAllowsMultipleSelection(false);
    panel.setCanCreateDirectories(false);
    panel.setMessage(Some(&objc2_foundation::NSString::from_str(&i18n::text(message, &[]))));
    panel.setPrompt(Some(&objc2_foundation::NSString::from_str(&i18n::text(
        "plugins.pickFolderButton",
        &[],
    ))));
    NSApplication::sharedApplication(mtm).activate();
    if panel.runModal() != NSModalResponseOK {
        return None;
    }
    panel
        .URL()
        .and_then(|u| u.path())
        .map(|p| PathBuf::from(p.to_string()))
}

/// Eigenen Plugin-Ordner wieder entfernen.
#[tauri::command]
async fn remove_plugin_folder(
    state: State<'_, AppState>,
    path: String,
) -> Result<PluginList, String> {
    let mut m = lock(&state.mixer);
    m.remove_plugin_folder(&path);
    Ok(m.plugins(false))
}

/// Fenster eines Plugins öffnen. Es bleibt offen, auch wenn VolMix zugeht.
#[tauri::command]
async fn open_plugin(state: State<'_, AppState>, key: String, id: String) -> Result<(), String> {
    lock(&state.mixer).open_plugin(&key, &id)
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

/// Passt das Fenster an den Inhalt an: `height` ist die Höhe, `side` die Breite der
/// Einstellungs-Bubble links (0, wenn zu), beides in CSS-Pixeln. Antwortet, wie hoch der
/// Inhalt höchstens sein darf, damit er auf den Bildschirm passt (der Rest scrollt).
#[tauri::command]
async fn fit_window(window: WebviewWindow, state: State<'_, AppState>, height: f64, side: f64) -> Result<f64, String> {
    let prefs = *lock_view(&state);
    let layout = remember_layout(&state, height, side);
    Ok(view::fit(&window, &prefs, &layout))
}

fn lock_view(state: &AppState) -> MutexGuard<'_, view::ViewPrefs> {
    state.view.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_layout(state: &AppState) -> MutexGuard<'_, view::Layout> {
    state.layout.lock().unwrap_or_else(|e| e.into_inner())
}

fn remember_layout(state: &AppState, height: f64, side: f64) -> view::Layout {
    let mut layout = lock_layout(state);
    layout.height = height;
    layout.side = side;
    *layout
}

/// Gespeicherte Darstellung holen und die Größe anwenden.
#[tauri::command]
async fn load_view(window: WebviewWindow, state: State<'_, AppState>) -> Result<view::ViewPrefs, String> {
    let prefs = *lock_view(&state);
    view::apply_zoom(&window, &prefs)?;
    Ok(prefs)
}

/// Darstellung ändern und speichern: `prefs` wie in view.json (z. B. `accent`: „#rrggbb“
/// oder nichts für Lavendel, `lang`: „de“, „en“ oder nichts für die Systemsprache).
/// `height` und `side` wie bei `fit_window`, damit das Fenster bei neuer Größe gleich passt.
#[tauri::command]
async fn set_view(
    window: WebviewWindow,
    state: State<'_, AppState>,
    prefs: Value,
    height: f64,
    side: f64,
) -> Result<view::ViewPrefs, String> {
    let prefs = view::ViewPrefs::from_value(&prefs);
    let old = std::mem::replace(&mut *lock_view(&state), prefs);
    if prefs.lang != old.lang {
        apply_language(prefs.lang);
    }
    if prefs.scale != old.scale {
        // Erst das Fenster anpassen, dann zoomen: so springt der Inhalt nicht.
        let layout = remember_layout(&state, height, side);
        view::fit(&window, &prefs, &layout);
        view::apply_zoom(&window, &prefs)?;
    }
    if prefs != old {
        view::save(&prefs);
    }
    Ok(prefs)
}

/// Legt echte Glas-Flächen hinter die Kacheln. Antwortet `false`, wenn es auf diesem
/// Mac kein Liquid Glass gibt (dann zeichnet die Oberfläche einen eigenen Hintergrund).
#[tauri::command]
async fn set_glass(
    window: WebviewWindow,
    state: State<'_, AppState>,
    rects: Vec<glass::GlassRect>,
) -> Result<bool, String> {
    if !glass::available() {
        return Ok(false);
    }
    // Die Oberfläche misst in CSS-Pixeln; bei anderer Größe sind das mehr oder weniger Punkte.
    let s = lock_view(&state).scale;
    let rects: Vec<_> = rects.into_iter().map(|r| r.scaled(s)).collect();
    let w = window.clone();
    window.run_on_main_thread(move || glass::apply(&w, &rects)).map_err(|e| e.to_string())?;
    Ok(true)
}

#[tauri::command]
async fn quit(app: AppHandle) -> Result<(), String> {
    quit_app(&app);
    Ok(())
}

/// Bei Testversionen der Stand, aus dem sie gebaut sind (z. B. „1a2b3c4“), sonst nichts.
#[tauri::command]
async fn build_label() -> Result<Option<String>, String> {
    Ok(option_env!("VOLMIX_COMMIT").filter(|c| !c.is_empty()).map(str::to_string))
}

#[derive(Serialize)]
struct LangChoice {
    code: &'static str,
    name: &'static str,
}

#[derive(Serialize)]
struct Texts {
    /// Die Sprache, in der die Oberfläche jetzt erscheint
    lang: Lang,
    texts: &'static Map<String, Value>,
    /// Alle Sprachen zur Auswahl, jeweils mit ihrem eigenen Namen
    langs: Vec<LangChoice>,
}

/// Alle Texte der Oberfläche in der eingestellten Sprache.
#[tauri::command]
async fn get_texts() -> Result<Texts, String> {
    let lang = i18n::current();
    let langs = Lang::ALL.iter().map(|l| LangChoice { code: l.code(), name: l.name() }).collect();
    Ok(Texts { lang, texts: lang.texts(), langs })
}

/// Ordner für das Protokoll und Fehlerberichte (~/Library/Logs/VolMix).
fn log_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join("Library").join("Logs").join("VolMix"))
}

/// macOS-Version, z. B. „26.6“.
fn macos_version() -> String {
    std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "?".into())
}

/// Knopf „Fehlerbericht exportieren“: Textdatei im Protokoll-Ordner speichern und im
/// Finder zeigen. Gibt den Dateinamen zurück.
#[tauri::command]
async fn export_report(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let failed = |e: &dyn std::fmt::Display| i18n::text("error.report", &[("detail", &e.to_string())]);
    let mixer = lock(&state.mixer).diagnostics();
    let json = |v: serde_json::Result<String>| v.unwrap_or_default();
    let settings = format!(
        "language: {} (system: {})\nview: {}\nupdates: {}\nstart at login: {}\n{}",
        i18n::current().code(),
        view::system_languages().join(", "),
        json(serde_json::to_string(&*lock_view(&state))),
        json(serde_json::to_string(&app.state::<update::Updates>().status())),
        json(serde_json::to_string(&login::state())),
        app.state::<vis::Visualizer>().diagnostics(),
    );
    let version = app.package_info().version.to_string();
    let os = macos_version();
    let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned());
    let about = report::About {
        version: &version,
        commit: option_env!("VOLMIX_COMMIT"),
        os: &os,
        arch: std::env::consts::ARCH,
        home: home.as_deref(),
    };
    let log = journal::global().map(|j| j.tail(report::LOG_LINES)).unwrap_or_default();
    let now = SystemTime::now();
    let text = report::build(&about, now, &[("Mixer", mixer), ("Settings", settings)], &log);
    let dir = log_dir().ok_or_else(|| failed(&"no home folder"))?;
    std::fs::create_dir_all(&dir).map_err(|e| failed(&e))?;
    let name = report::file_name(now);
    let path = dir.join(&name);
    std::fs::write(&path, text).map_err(|e| failed(&e))?;
    log::info!("bug report saved");
    // Im Finder zeigen, damit man die Datei gleich weitergeben kann.
    let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(&path).status();
    Ok(name)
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

/// Klick aufs Menüleisten-Symbol. Links: Fenster auf oder zu. Rechts, oder der zweite
/// Klick eines Doppelklicks: Fenster auf (bleibt auf) und Einstellungen zeigen.
fn tray_click(app: &AppHandle, icon_rect: tauri::Rect, right: bool) {
    let Some(w) = app.get_webview_window("main") else { return };
    let state = app.state::<AppState>();
    let opened = state.last_shown.lock().unwrap_or_else(|e| e.into_inner()).take();
    let double = !right && opened.is_some_and(|t| t.elapsed() < double_click_interval());
    let settings = right || double;
    if !settings {
        if w.is_visible().unwrap_or(false) {
            let _ = w.hide();
            return;
        }
        // Der Klick hat das Fenster gerade erst durch Fokusverlust geschlossen.
        if state.last_hidden.lock().unwrap_or_else(|e| e.into_inner()).elapsed() < Duration::from_millis(250) {
            return;
        }
    }
    if !w.is_visible().unwrap_or(false) {
        // Fenster mittig unter dem Menüleisten-Symbol platzieren, ganz auf dem Bildschirm.
        let layout = {
            let mut layout = lock_layout(&state);
            layout.anchor = Some(view::anchor(&w, icon_rect));
            *layout
        };
        let prefs = *lock_view(&state);
        view::fit(&w, &prefs, &layout);
        let _ = w.show();
    }
    let _ = w.set_focus();
    if settings {
        // Erst jetzt, wenn das Fenster vorn ist: Die Oberfläche klappt die Einstellungen
        // auf (links neben „Ton“) und passt die Fenstergröße an.
        let _ = w.eval("window.openSettings && window.openSettings()");
        log::info!("settings from the menu bar ({})", if right { "right-click" } else { "double-click" });
    } else {
        *state.last_shown.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
}

/// Höchster Abstand zweier Klicks eines Doppelklicks (Systemeinstellung, sonst 0,5 s).
fn double_click_interval() -> Duration {
    let secs = objc2_app_kit::NSEvent::doubleClickInterval();
    Duration::from_secs_f64(if secs.is_finite() && secs > 0.0 { secs.min(2.0) } else { 0.5 })
}

/// ctrl-Klick zählt auf dem Mac wie ein Rechtsklick.
fn ctrl_pressed() -> bool {
    objc2_app_kit::NSEvent::modifierFlags_class().contains(objc2_app_kit::NSEventModifierFlags::Control)
}

/// Nach einem Rechtsklick bleibt das Symbol sonst gedrückt (ohne Menü hebt das niemand auf).
fn unhighlight(tray: &tauri::tray::TrayIcon) {
    let _ = tray.with_inner_tray_icon(|inner| {
        let Some(mtm) = objc2::MainThreadMarker::new() else { return };
        if let Some(button) = inner.ns_status_item().and_then(|item| item.button(mtm)) {
            button.highlight(false);
        }
    });
}

fn main() {
    // Als Such-Prozess für ein Plugin-Bundle gestartet? Dann nur das, ganz ohne Fenster.
    if let Some(code) = volmix_audio::scan::child_main() {
        std::process::exit(code);
    }
    // Als Hilfsprogramm des Visualizers gestartet? Dann zeichnet dieser Prozess nur.
    if let Some(code) = volmix_visualizer::helper::child_main() {
        std::process::exit(code);
    }

    // Protokoll zuerst, damit auch der Start darin steht (für den Fehlerbericht).
    journal::init(log_dir().as_deref());
    log::info!(
        "VolMix {} started{} on macOS {} ({})",
        env!("CARGO_PKG_VERSION"),
        option_env!("VOLMIX_COMMIT").filter(|c| !c.is_empty()).map(|c| format!(" (test version {c})")).unwrap_or_default(),
        macos_version(),
        std::env::consts::ARCH
    );

    // Nur eine VolMix-Instanz: ältere, noch laufende Kopien werden beendet.
    volmix_audio::instance::quit_older_instances();

    // Sprache zuerst, damit schon die ersten Meldungen passen.
    let prefs = view::load();
    i18n::set_current(Lang::pick(prefs.lang, &view::system_languages()));

    let mixer = Arc::new(Mutex::new(Mixer::new()));

    // Visualizer: Ist er an, startet sein Hilfsprogramm, und der Mixer liefert den Ton.
    let visualizer = vis::Visualizer::load();
    if visualizer.on() {
        lock(&mixer).set_visualizer(true);
    }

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
                // Während ein Update installiert wird, kann die Datei kurz fehlen.
                if exe.as_ref().is_some_and(|p| !p.exists()) && !update::INSTALLING.load(std::sync::atomic::Ordering::SeqCst) {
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
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(update::Updates::load())
        .manage(visualizer)
        .manage(AppState {
            mixer,
            last_hidden: Mutex::new(Instant::now() - Duration::from_secs(10)),
            last_shown: Mutex::new(None),
            view: Mutex::new(prefs),
            layout: Mutex::new(view::Layout::default()),
            picking: std::sync::atomic::AtomicBool::new(false),
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            set_volume,
            set_muted,
            set_hidden,
            set_app_output,
            set_remember_outputs,
            get_plugins,
            set_plugin_enabled,
            set_remember_plugins,
            add_plugin,
            remove_plugin,
            set_plugin_on,
            move_plugin,
            set_plugins_open,
            open_plugin,
            add_plugin_folder,
            remove_plugin_folder,
            set_output_volume,
            set_output_muted,
            set_output_device,
            fit_window,
            load_view,
            set_view,
            set_glass,
            quit,
            export_report,
            build_label,
            get_texts,
            set_update_prefs,
            check_update,
            install_update,
            get_login_item,
            set_login_item,
            open_login_settings,
            get_visualizer,
            set_visualizer,
            visualizer_step,
            load_preset_collection,
            add_preset_folder,
            remove_preset_folder
        ])
        .setup(|app| {
            // Kein Dock-Symbol, nur Menüleiste.
            app.set_activation_policy(ActivationPolicy::Accessory);

            // Autostart beim Anmelden (Standard: an), im Hintergrund.
            std::thread::spawn(login::on_startup);

            // Automatische Updates (eine Minute nach dem Start, dann alle 6 Stunden).
            update::spawn_loop(app.handle().clone());

            // Klick: Fenster auf und zu. Rechtsklick (auch Zwei-Finger- oder ctrl-Klick) und
            // Doppelklick: Fenster mit den Einstellungen. „VolMix beenden“ steht dort ganz unten.
            TrayIconBuilder::with_id("volmix")
                .icon_templated(tauri::include_image!("icons/tray.png"))
                .tooltip("VolMix")
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button, button_state: MouseButtonState::Up, rect, .. } = event {
                        let right = button == MouseButton::Right || (button == MouseButton::Left && ctrl_pressed());
                        if button == MouseButton::Right {
                            unhighlight(tray);
                        }
                        if right || button == MouseButton::Left {
                            tray_click(tray.app_handle(), rect, right);
                        }
                    }
                })
                .build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::Focused(false) = event {
                // Während der Ordnerauswahl bleibt das Fenster offen.
                if window
                    .state::<AppState>()
                    .picking
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return;
                }
                let _ = window.hide();
                *window.state::<AppState>().last_hidden.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
            }
        })
        .run(tauri::generate_context!())
        .expect("VolMix konnte nicht gestartet werden");
}
