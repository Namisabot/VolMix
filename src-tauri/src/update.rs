//! Automatische Updates mit tauri-plugin-updater. Jedes Update ist signiert; ohne
//! gültige Signatur wird es nicht installiert. Welche Version genommen wird, wann gesucht
//! und wann neu gestartet wird, entscheidet volmix-core (`update.rs`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Manager, Url};
use tauri_plugin_updater::{Update, UpdaterExt};
use volmix_core::update::{self as core, Channel, UpdatePrefs};

/// Läuft gerade eine Installation? Dann greift die Wache „Programmdatei verschwunden“
/// nicht ein, falls die App-Datei kurz ausgetauscht wird.
pub static INSTALLING: AtomicBool = AtomicBool::new(false);

/// Was gerade passiert (für das ⋯-Menü und den Hinweis oben).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Downloading { version: String, percent: Option<u8> },
    /// Geladen, wartet auf „Installieren“
    Ready { version: String },
    /// Geladen; wird ohne Nachfrage installiert und gestartet, sobald VolMix neu starten
    /// darf. Erst dann wird die App-Datei ausgetauscht: Läuft die alte Version mit
    /// ausgetauschter App-Datei weiter, liefert macOS ihr beim Abgreifen nur Stille.
    Waiting { version: String },
    Installing { version: String },
    /// Installiert, wird mit dem nächsten Neustart von VolMix aktiv
    Installed { version: String },
    /// Fehlgeschlagen; `detail` ist der Grund (die Oberfläche setzt ihn in ihren Satz)
    Failed { detail: String },
}

#[derive(Serialize)]
pub struct UpdateStatus {
    #[serde(flatten)]
    prefs: UpdatePrefs,
    #[serde(flatten)]
    phase: Phase,
}

#[derive(Default)]
pub struct Updates {
    prefs: Mutex<UpdatePrefs>,
    phase: Mutex<Phase>,
    /// Geladenes Update, das auf „Installieren“ wartet
    pending: Mutex<Option<(Update, Vec<u8>)>>,
    last_check: Mutex<Option<u64>>,
    /// Läuft gerade eine Suche oder ein Download?
    running: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn prefs_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("VolMix").join("update.json"))
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Updates {
    pub fn load() -> Self {
        let prefs = prefs_path().and_then(|p| std::fs::read(p).ok()).map(|b| UpdatePrefs::parse(&b)).unwrap_or_default();
        Self { prefs: Mutex::new(prefs), ..Default::default() }
    }

    pub fn status(&self) -> UpdateStatus {
        UpdateStatus { prefs: *lock(&self.prefs), phase: lock(&self.phase).clone() }
    }

    fn set_phase(&self, phase: Phase) {
        *lock(&self.phase) = phase;
    }
}

fn updates(app: &AppHandle) -> &Updates {
    app.state::<Updates>().inner()
}

/// Einstellungen ändern und speichern. Sucht gleich, wenn Auto-Update an ist.
pub fn set_prefs(app: &AppHandle, prefs: UpdatePrefs) -> UpdateStatus {
    let u = updates(app);
    let old = std::mem::replace(&mut *lock(&u.prefs), prefs);
    if old != prefs {
        if let Some(p) = prefs_path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(p, prefs.to_json());
        }
        // Testversionen abgeschaltet: eine geladene Testversion nicht mehr anbieten.
        if !prefs.snapshots && lock(&u.pending).as_ref().is_some_and(|(up, _)| core::is_snapshot(&up.version)) {
            *lock(&u.pending) = None;
            u.set_phase(Phase::Idle);
        }
        if prefs.auto && (!old.auto || prefs.snapshots != old.snapshots) {
            *lock(&u.last_check) = None;
            let app = app.clone();
            tauri::async_runtime::spawn(async move { check(&app, false).await });
        }
    }
    u.status()
}

async fn check_channel(app: &AppHandle, channel: Channel) -> Result<Option<Update>, String> {
    let url = Url::parse(channel.url()).map_err(|e| e.to_string())?;
    match app
        .updater_builder()
        .endpoints(vec![url])
        .map_err(|e| e.to_string())?
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?
        .check()
        .await
    {
        Ok(found) => Ok(found),
        // Keine latest.json (z. B. noch kein Release mit Updates): nichts Neues.
        Err(tauri_plugin_updater::Error::ReleaseNotFound) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Sucht in den erlaubten Kanälen und nimmt das neueste Update.
async fn find(app: &AppHandle, prefs: UpdatePrefs) -> Result<Option<Update>, String> {
    let stable = check_channel(app, Channel::Stable).await;
    let snapshot = if prefs.snapshots { check_channel(app, Channel::Snapshot).await } else { Ok(None) };
    let current = app.package_info().version.to_string();
    let version = |r: &Result<Option<Update>, String>| r.as_ref().ok().and_then(|u| u.as_ref()).map(|u| u.version.clone());
    let pick = core::choose(&current, version(&stable).as_deref(), version(&snapshot).as_deref(), prefs.snapshots);
    match pick {
        Some(Channel::Stable) => Ok(stable.ok().flatten()),
        Some(Channel::Snapshot) => Ok(snapshot.ok().flatten()),
        // Nichts Neueres. Ist jede Suche, die lief, gescheitert, den Fehler melden.
        None => match (stable, snapshot) {
            (Err(e), Err(_)) => Err(e),
            (Err(e), Ok(None)) if !prefs.snapshots => Err(e),
            _ => Ok(None),
        },
    }
}

/// Nach Updates suchen, laden und je nach Einstellung installieren oder bereitlegen.
/// `manual`: vom Knopf „Jetzt suchen“ (dann werden auch Fehler angezeigt).
pub async fn check(app: &AppHandle, manual: bool) {
    let u = updates(app);
    if u.running.swap(true, Ordering::SeqCst) {
        return;
    }
    // Ein geladenes oder installiertes Update nicht wieder verwerfen.
    let phase = lock(&u.phase).clone();
    if matches!(phase, Phase::Ready { .. } | Phase::Waiting { .. } | Phase::Installing { .. } | Phase::Installed { .. }) {
        u.running.store(false, Ordering::SeqCst);
        return;
    }
    *lock(&u.last_check) = Some(now_secs());
    let prefs = *lock(&u.prefs);
    u.set_phase(Phase::Checking);
    let result = match find(app, prefs).await {
        Ok(Some(update)) => download(app, update, prefs).await,
        Ok(None) => Ok(Phase::UpToDate),
        Err(e) => Err(e),
    };
    u.set_phase(match result {
        Ok(p) => p,
        Err(e) if manual => Phase::Failed { detail: e },
        Err(_) => Phase::Idle,
    });
    u.running.store(false, Ordering::SeqCst);
}

async fn download(app: &AppHandle, update: Update, prefs: UpdatePrefs) -> Result<Phase, String> {
    let u = updates(app);
    let version = update.version.clone();
    u.set_phase(Phase::Downloading { version: version.clone(), percent: None });
    let mut loaded = 0usize;
    let bytes = update
        .download(
            |chunk, total| {
                loaded += chunk;
                let percent = total.filter(|t| *t > 0).map(|t| ((loaded as u64 * 100) / t).min(100) as u8);
                u.set_phase(Phase::Downloading { version: version.clone(), percent });
            },
            || {},
        )
        .await
        .map_err(|e| e.to_string())?;
    // Noch nicht installieren: Die App-Datei wird erst direkt vor dem Neustart ersetzt.
    *lock(&u.pending) = Some((update, bytes));
    log::info!("update {version} downloaded");
    Ok(if prefs.installs_silently() { Phase::Waiting { version } } else { Phase::Ready { version } })
}

fn install(update: &Update, bytes: &[u8]) -> Result<(), String> {
    INSTALLING.store(true, Ordering::SeqCst);
    let result = update.install(bytes).map_err(|e| e.to_string());
    INSTALLING.store(false, Ordering::SeqCst);
    result
}

/// Knopf „Installieren“: das geladene Update installieren und VolMix neu starten.
/// Ist es schon installiert, nur neu starten.
pub fn install_pending(app: &AppHandle) -> Result<(), String> {
    let u = updates(app);
    if let Phase::Installed { .. } = *lock(&u.phase) {
        crate::restart_app(app);
        return Ok(());
    }
    let Some((update, bytes)) = lock(&u.pending).take() else {
        return Err(volmix_core::i18n::text("update.nothingLoaded", &[]));
    };
    let version = update.version.clone();
    u.set_phase(Phase::Installing { version: version.clone() });
    match install(&update, &bytes) {
        Ok(()) => {
            log::info!("update {version} installed, restarting");
            u.set_phase(Phase::Installed { version });
            crate::restart_app(app);
            Ok(())
        }
        Err(e) => {
            log::warn!("update {version} could not be installed: {e}");
            let message = friendly(&e);
            u.set_phase(Phase::Failed { detail: e });
            Err(message)
        }
    }
}

fn friendly(e: &str) -> String {
    volmix_core::i18n::text("update.failedWith", &[("detail", e)])
}

/// Im Hintergrund: eine Minute nach dem Start und dann alle 6 Stunden suchen. Ein ohne
/// Nachfrage geladenes Update wird installiert und aktiv, sobald VolMix ungestört neu
/// starten kann.
pub fn spawn_loop(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(core::FIRST_CHECK_DELAY_SECS)).await;
        loop {
            let u = updates(&app);
            let prefs = *lock(&u.prefs);
            let last = *lock(&u.last_check);
            if core::check_due(&prefs, last, now_secs()) {
                check(&app, false).await;
            }
            // „Sofort installieren“ inzwischen an- oder ausgeschaltet: wartet bzw. fragt.
            let phase = lock(&u.phase).clone();
            match phase {
                Phase::Waiting { version } if !prefs.installs_silently() => u.set_phase(Phase::Ready { version }),
                Phase::Ready { version } if prefs.installs_silently() => u.set_phase(Phase::Waiting { version }),
                Phase::Waiting { .. } | Phase::Installed { .. } => {
                    let visible = app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(false));
                    if core::may_restart(visible, crate::audio_busy(&app)) {
                        let _ = install_pending(&app);
                    }
                }
                _ => {}
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    });
}
