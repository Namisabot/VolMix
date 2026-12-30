//! Visualizer in der App: die Einstellungen (visualizer.json), das Hilfsprogramm, das
//! zeichnet, und die große Preset-Sammlung.
//!
//! Gezeichnet wird in einem zweiten Prozess (dieselbe Programmdatei mit
//! `--volmix-visualizer`, siehe `volmix_visualizer::helper`). VolMix startet ihn, solange
//! der Visualizer an ist, sagt ihm die Einstellungen und liest, was er meldet. Geht er zu
//! Ende, wird er neu gestartet, mit wachsenden Pausen.

use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command as Process, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use volmix_core::fx::shown_path;
use volmix_core::vis::{self, Collection, CollectionState, Command, Offer, Restarts, Status, VisConfig};
use volmix_visualizer::collections;

/// So viele Zeilen aus dem Protokoll eines Hilfsprogramms übernimmt VolMix höchstens.
const MAX_LOG_LINES: usize = 200;
/// So oft sieht der Aufpasser nach dem Hilfsprogramm, wenn ihn niemand weckt.
const WATCH: Duration = Duration::from_secs(1);
/// Mit „Neuere Sammlung suchen“: so oft wird nachgesehen.
const LOOK_EVERY: Duration = Duration::from_secs(24 * 3600);

pub struct Visualizer {
    shared: Arc<Shared>,
}

struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    /// Wann VolMix gestartet ist (Zeitrechnung für die Neustarts)
    since: Instant,
}

struct Inner {
    config: VisConfig,
    helper: Option<Helper>,
    /// Zählt die gestarteten Hilfsprogramme: Meldungen eines früheren zählen nicht mehr.
    runs: u64,
    status: Option<Status>,
    restarts: Restarts,
    /// Die geladene Sammlung
    installed: Option<Installed>,
    /// Das zuletzt gelesene Verzeichnis der neuesten Sammlung
    index: Option<Collection>,
    /// Fortschritt eines laufenden Downloads
    percent: Option<u8>,
    /// Das letzte Nachsehen oder Laden ging nicht.
    failed: bool,
    /// Wann zuletzt nach einer neueren Sammlung gesehen wurde
    looked: Option<Instant>,
    /// Presets pro eigenem Ordner (Zählen kann dauern, darum gemerkt)
    counts: HashMap<String, u32>,
    quitting: bool,
}

struct Installed {
    version: u32,
    presets: u32,
    path: PathBuf,
}

struct Helper {
    child: Child,
    stdin: ChildStdin,
    since: Instant,
}

fn lock(shared: &Shared) -> MutexGuard<'_, Inner> {
    shared.inner.lock().unwrap_or_else(|e| e.into_inner())
}

fn config_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("VolMix").join("visualizer.json"))
}

/// Hier liegt die große Sammlung (als ZIP-Datei, so wie sie geladen wurde).
fn collection_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("VolMix").join("visualizer"))
}

fn save(config: &VisConfig) {
    let Some(path) = config_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, config.to_json()) {
        log::warn!("visualizer: settings not saved: {e}");
    }
}

/// Die neueste Sammlung im Ordner, wenn sie sich lesen lässt. Halb geladene Dateien
/// (`….part`) aus einem früheren Lauf werden gelöscht.
fn find_installed(dir: &Path) -> Option<Installed> {
    let names: Vec<String> = std::fs::read_dir(dir).ok()?.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    for name in names.iter().filter(|n| n.ends_with(".part")) {
        let _ = std::fs::remove_file(dir.join(name));
    }
    let version = vis::installed_collection(names.iter().map(String::as_str));
    if version == 0 {
        return None;
    }
    let path = dir.join(vis::collection_file(version));
    match collections::count_in_archive(&path) {
        Ok(presets) if presets > 0 => Some(Installed { version, presets: u32::try_from(presets).unwrap_or(u32::MAX), path }),
        Ok(_) => None,
        Err(e) => {
            log::warn!("visualizer: the preset collection cannot be read: {e}");
            None
        }
    }
}

impl Inner {
    fn sources(&self) -> Command {
        Command::Sources { collection: self.installed.as_ref().map(|i| i.path.to_string_lossy().into_owned()), folders: self.config.folders.clone() }
    }

    /// Schickt dem Hilfsprogramm einen Befehl. Nimmt es ihn nicht an (es hängt oder ist
    /// weg), wird es beendet; der Aufpasser startet es neu.
    fn tell(&mut self, command: &Command) {
        let Some(helper) = &mut self.helper else { return };
        if helper.stdin.write_all(command.line().as_bytes()).and_then(|()| helper.stdin.flush()).is_err() {
            log::warn!("visualizer: the helper does not take commands, stopping it");
            let _ = helper.child.kill();
        }
    }

    fn collection(&self) -> CollectionState {
        let installed = self.installed.as_ref();
        let offer = self.index.as_ref().filter(|c| installed.is_none_or(|i| c.version > i.version)).map(|c| Offer { presets: c.presets, bytes: c.bytes });
        CollectionState { installed: installed.map_or(0, |i| i.presets), offer, percent: self.percent, error: self.failed }
    }
}

/// Startet das Hilfsprogramm und sagt ihm, was gilt.
fn start(shared: &Arc<Shared>, inner: &mut Inner) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut child = Process::new(exe).arg(volmix_visualizer::helper::FLAG).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(std::io::Error::other("no pipes"));
    };
    // Nie auf das Hilfsprogramm warten: Hängt es, darf VolMix nicht mit hängen.
    // SAFETY: gültiger Dateideskriptor, der `stdin` gehört.
    unsafe {
        let fd = stdin.as_raw_fd();
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    inner.runs += 1;
    let run = inner.runs;
    inner.status = None;
    inner.helper = Some(Helper { child, stdin, since: Instant::now() });
    inner.tell(&Command::Draw(inner.config.draw()));
    let sources = inner.sources();
    inner.tell(&sources);
    log::info!("visualizer: helper started");

    // Meldungen: der Stand für die Oberfläche.
    let reader = shared.clone();
    std::thread::Builder::new().name("visualizer-status".into()).spawn(move || {
        let mut out = BufReader::new(stdout);
        while let Ok(Some(line)) = vis::read_line(&mut out) {
            let Some(status) = Status::parse(&line) else { continue };
            if let Some(error) = &status.error {
                log::warn!("visualizer: {error}");
            }
            let mut inner = lock(&reader);
            if inner.runs != run {
                return;
            }
            inner.status = Some(status);
        }
    })?;
    // Protokoll des Hilfsprogramms: ins Protokoll von VolMix, aber nicht endlos.
    std::thread::Builder::new().name("visualizer-log".into()).spawn(move || {
        let mut err = BufReader::new(stderr);
        let mut lines = 0;
        while let Ok(Some(line)) = vis::read_line(&mut err) {
            lines += 1;
            if lines <= MAX_LOG_LINES {
                log::info!(target: "visualizer", "{line}");
            } else if lines == MAX_LOG_LINES + 1 {
                log::info!(target: "visualizer", "(more lines left out)");
            }
        }
    })?;
    Ok(())
}

/// Beendet das Hilfsprogramm: erst freundlich (es endet, wenn seine Eingabe endet), nach
/// einer halben Sekunde hart.
fn stop(helper: Helper) {
    let Helper { mut child, mut stdin, .. } = helper;
    let _ = stdin.write_all(Command::Quit.line().as_bytes());
    drop(stdin);
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Der Aufpasser: hält das Hilfsprogramm am Laufen, solange der Visualizer an ist.
fn watch(shared: Arc<Shared>) {
    let mut inner = lock(&shared);
    loop {
        let now = shared.since.elapsed();
        // Zu Ende gegangen?
        let ended = inner.helper.as_mut().and_then(|h| h.child.try_wait().ok().flatten().map(|status| (status, h.since.elapsed())));
        if let Some((status, ran)) = ended {
            inner.helper = None;
            inner.status = None;
            if inner.config.on && !inner.quitting {
                log::warn!("visualizer: helper ended after {} s ({status})", ran.as_secs());
                inner.restarts.ended(ran, now);
            }
        }
        if inner.quitting || !inner.config.on {
            if let Some(helper) = inner.helper.take() {
                inner.status = None;
                // Ohne Sperre warten, damit die Oberfläche nicht steht.
                drop(inner);
                stop(helper);
                log::info!("visualizer: helper stopped");
                inner = lock(&shared);
                continue;
            }
            if inner.quitting {
                return;
            }
        } else if inner.helper.is_none() && inner.restarts.may_start(now) {
            if let Err(e) = start(&shared, &mut inner) {
                log::warn!("visualizer: cannot start the helper: {e}");
                if let Some(helper) = inner.helper.take() {
                    drop(inner);
                    stop(helper);
                    inner = lock(&shared);
                }
                inner.restarts.ended(Duration::ZERO, now);
            }
        }
        inner = shared.wake.wait_timeout(inner, WATCH).unwrap_or_else(|e| e.into_inner()).0;
    }
}

impl Visualizer {
    /// Liest die Einstellungen und startet den Aufpasser.
    pub fn load() -> Self {
        let config = config_path().and_then(|p| std::fs::read(p).ok()).map(|b| VisConfig::parse(&b)).unwrap_or_default();
        let installed = collection_dir().and_then(|d| find_installed(&d));
        let inner = Inner {
            config,
            helper: None,
            runs: 0,
            status: None,
            restarts: Restarts::default(),
            installed,
            index: None,
            percent: None,
            failed: false,
            looked: None,
            counts: HashMap::new(),
            quitting: false,
        };
        let shared = Arc::new(Shared { inner: Mutex::new(inner), wake: Condvar::new(), since: Instant::now() });
        let watcher = shared.clone();
        if let Err(e) = std::thread::Builder::new().name("visualizer".into()).spawn(move || watch(watcher)) {
            log::error!("visualizer: no watcher thread: {e}");
        }
        Self { shared }
    }

    pub fn on(&self) -> bool {
        lock(&self.shared).config.on
    }

    /// Kurzer Stand für die Ton-Bubble.
    pub fn now(&self) -> Value {
        let inner = lock(&self.shared);
        vis::now_json(&inner.config, inner.status.as_ref(), inner.percent)
    }

    /// Alles für den Abschnitt „Visualizer“ in den Einstellungen. `screens`: die Namen der
    /// angeschlossenen Bildschirme.
    pub fn state(&self, screens: Vec<String>) -> Value {
        // Presets zählen kann bei großen Ordnern dauern: ohne Sperre, und nur einmal.
        let missing: Vec<String> = {
            let inner = lock(&self.shared);
            inner.config.folders.iter().filter(|f| !inner.counts.contains_key(*f)).cloned().collect()
        };
        let counted: Vec<(String, u32)> = missing
            .into_iter()
            .map(|f| {
                let presets = u32::try_from(collections::count_in(Path::new(&f))).unwrap_or(u32::MAX);
                (f, presets)
            })
            .collect();
        let mut inner = lock(&self.shared);
        inner.counts.extend(counted);
        let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned());
        let folders: Vec<Value> = inner
            .config
            .folders
            .iter()
            .map(|f| json!({ "path": f, "shown": shown_path(f, home.as_deref()), "presets": inner.counts.get(f).copied().unwrap_or(0) }))
            .collect();
        let c = &inner.config;
        json!({
            "on": c.on,
            "auto": c.auto,
            "seconds": c.seconds,
            "blend": c.blend,
            "fps": c.fps,
            "delay_ms": c.delay_ms,
            "hd": c.hd,
            "saver": c.saver,
            "battery": c.battery,
            "show_fps": c.show_fps,
            "updates": c.updates,
            "screen": c.screen,
            "screens": screens,
            "builtin": volmix_visualizer::STARTER.len(),
            "collection": inner.collection(),
            "folders": folders,
        })
    }

    /// Einstellungen ändern (nur die genannten). Gibt zurück, ob der Visualizer jetzt an ist.
    pub fn change(&self, change: &Value) -> bool {
        let mut inner = lock(&self.shared);
        let was_on = inner.config.on;
        if inner.config.apply(change) {
            save(&inner.config);
            let draw = Command::Draw(inner.config.draw());
            inner.tell(&draw);
            if inner.config.on != was_on {
                log::info!("visualizer: switched {}", if inner.config.on { "on" } else { "off" });
                // Neu eingeschaltet: gleich versuchen, auch nach früheren Fehlstarts.
                inner.restarts.reset();
                self.shared.wake.notify_all();
            }
        }
        inner.config.on
    }

    /// Nächstes (1) oder voriges (−1) Preset.
    pub fn step(&self, dir: i32) {
        lock(&self.shared).tell(&Command::Step { dir: dir.signum() });
    }

    /// Eigenen Ordner mit Presets hinzufügen. `false`: ging nicht (schon da, zu viele).
    pub fn add_folder(&self, path: &str) -> bool {
        let mut inner = lock(&self.shared);
        if !inner.config.add_folder(path) {
            return false;
        }
        inner.counts.remove(path);
        save(&inner.config);
        let sources = inner.sources();
        inner.tell(&sources);
        true
    }

    pub fn remove_folder(&self, path: &str) {
        let mut inner = lock(&self.shared);
        if inner.config.remove_folder(path) {
            inner.counts.remove(path);
            save(&inner.config);
            let sources = inner.sources();
            inner.tell(&sources);
        }
    }

    /// VolMix wird beendet: das Hilfsprogramm auch. (Es endet auch von selbst, sobald
    /// VolMix weg ist.)
    pub fn quit(&self) {
        let mut inner = lock(&self.shared);
        inner.quitting = true;
        if let Some(helper) = &mut inner.helper {
            let _ = helper.child.kill();
        }
        self.shared.wake.notify_all();
    }

    /// Für den Fehlerbericht (ohne Ordner und Bildschirmnamen).
    pub fn diagnostics(&self) -> String {
        let inner = lock(&self.shared);
        let c = &inner.config;
        let helper = match (&inner.helper, &inner.status) {
            (None, _) => "not running".to_string(),
            (Some(_), None) => "running, no status yet".to_string(),
            (Some(_), Some(s)) => format!("running, showing: {}, {} fps, {} presets{}", s.showing, s.fps, s.presets, s.error.as_ref().map(|e| format!(", error: {e}")).unwrap_or_default()),
        };
        format!(
            "visualizer: {}, auto: {}, change every {} s, blend {} tenths, {} fps, delay {} ms, hd: {}, saver: {}, on battery: {}, own screen: {}, own folders: {}, collection: {}\nvisualizer helper: {helper}",
            if c.on { "on" } else { "off" },
            c.auto,
            c.seconds,
            c.blend,
            c.fps,
            c.delay_ms,
            c.hd,
            c.saver,
            c.battery,
            !c.screen.is_empty(),
            c.folders.len(),
            inner.installed.as_ref().map_or("none".to_string(), |i| format!("version {} with {} presets", i.version, i.presets)),
        )
    }

    // ---------- Große Sammlung ----------

    /// Knopf bei der Sammlung: Ist noch nicht bekannt, was es gibt, wird nachgesehen;
    /// gibt es etwas zu laden, beginnt der Download (im Hintergrund, den Fortschritt zeigt
    /// `now`).
    pub async fn collection_button(&self) {
        let offered = {
            let mut inner = lock(&self.shared);
            if inner.percent.is_some() {
                return;
            }
            let offered = inner.index.clone().filter(|c| inner.installed.as_ref().is_none_or(|i| c.version > i.version));
            if offered.is_some() {
                inner.percent = Some(0);
                inner.failed = false;
            }
            offered
        };
        match offered {
            Some(collection) => {
                let shared = self.shared.clone();
                tauri::async_runtime::spawn(async move {
                    let result = download(&shared, &collection).await;
                    let mut inner = lock(&shared);
                    inner.percent = None;
                    match result {
                        Ok(installed) => {
                            log::info!("visualizer: preset collection {} installed ({} presets)", installed.version, installed.presets);
                            inner.installed = Some(installed);
                            let sources = inner.sources();
                            inner.tell(&sources);
                        }
                        Err(e) => {
                            log::warn!("visualizer: preset collection not loaded: {e}");
                            inner.failed = true;
                        }
                    }
                });
            }
            None => self.look().await,
        }
    }

    /// Liest das Verzeichnis der neuesten Sammlung.
    async fn look(&self) {
        let found = fetch_index().await;
        let mut inner = lock(&self.shared);
        inner.looked = Some(Instant::now());
        match found {
            Ok(collection) => {
                inner.failed = false;
                inner.index = Some(collection);
            }
            Err(e) => {
                log::warn!("visualizer: cannot look for the preset collection: {e}");
                inner.failed = true;
            }
        }
    }

    /// Mit „Neuere Sammlung suchen“: einmal am Tag nachsehen, ob es eine neuere gibt.
    /// Geladen wird nie von selbst. (Wird aufgerufen, wenn die Einstellungen geöffnet werden.)
    pub async fn look_if_due(&self) {
        let due = {
            let inner = lock(&self.shared);
            inner.config.updates && inner.installed.is_some() && inner.percent.is_none() && inner.looked.is_none_or(|at| at.elapsed() >= LOOK_EVERY)
        };
        if due {
            self.look().await;
        }
    }
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!("VolMix/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())
}

/// Liest die Antwort Stück für Stück in `sink`, höchstens `max` Bytes, und gibt ihre
/// Länge zurück.
async fn body(mut response: reqwest::Response, max: u64, mut sink: impl FnMut(&[u8]) -> Result<(), String>) -> Result<u64, String> {
    let mut done = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        done += chunk.len() as u64;
        if done > max {
            return Err("the server sent more than announced".into());
        }
        sink(&chunk)?;
    }
    Ok(done)
}

async fn get(url: &str) -> Result<reqwest::Response, String> {
    let response = client()?.get(url).send().await.map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("the server answered {}", response.status()));
    }
    Ok(response)
}

async fn fetch_index() -> Result<Collection, String> {
    let response = get(&Collection::index_url()).await?;
    let mut text = Vec::new();
    body(response, vis::MAX_INDEX as u64, |chunk| {
        text.extend_from_slice(chunk);
        Ok(())
    })
    .await?;
    let text = String::from_utf8(text).map_err(|_| "the index is not text")?;
    Collection::parse(&text).ok_or_else(|| "the index is not one this version understands".to_string())
}

/// Lädt die Sammlung in eine `….part`-Datei, prüft Größe und Prüfsumme gegen das
/// Verzeichnis und stellt sie erst dann an ihren Platz. Ältere Sammlungen werden gelöscht.
async fn download(shared: &Shared, collection: &Collection) -> Result<Installed, String> {
    let dir = collection_dir().ok_or("no folder for the collection")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(&collection.archive);
    let part = dir.join(format!("{}.part", collection.archive));
    let result = async {
        let response = get(&collection.url()).await?;
        let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        let mut sum = Sha256::new();
        let mut written = 0u64;
        let bytes = body(response, collection.bytes, |chunk| {
            file.write_all(chunk).map_err(|e| e.to_string())?;
            sum.update(chunk);
            written += chunk.len() as u64;
            lock(shared).percent = Some(vis::percent(written, collection.bytes));
            Ok(())
        })
        .await?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        if !collection.matches(bytes, &sum.finalize()) {
            return Err("the download does not match its checksum".to_string());
        }
        let presets = collections::count_in_archive(&part)?;
        if presets == 0 {
            return Err("the collection holds no presets".to_string());
        }
        std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
        Ok(presets)
    }
    .await;
    let presets = match result {
        Ok(presets) => presets,
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
    };
    // Die Vorgänger braucht niemand mehr.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let old = name.to_str().map(vis::collection_version).unwrap_or(0);
            if old != 0 && old != collection.version {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    Ok(Installed { version: collection.version, presets: u32::try_from(presets).unwrap_or(u32::MAX), path })
}
