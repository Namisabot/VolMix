//! Nach VST3- und CLAP-Plugins suchen.
//!
//! Jedes Plugin-Bundle wird in einem eigenen, kurzen Prozess geöffnet (VolMix selbst mit
//! [`SCAN_ARG`]): Stürzt ein Plugin dabei ab oder hängt es, bleibt VolMix davon
//! unberührt. Was ein Bundle enthält, wird mit seiner Änderungszeit gemerkt
//! (~/Library/Caches/VolMix/plugin-scan.json), damit beim nächsten Start nur Neues und
//! Geändertes geöffnet wird.
//!
//! Die Suche läuft im Hintergrund. Ihr Ergebnis steht in [`known`], und [`state`] zählt
//! hoch, sobald es sich ändert.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::time::{Duration, Instant, UNIX_EPOCH};

use log::{info, warn};
use serde::{Deserialize, Serialize};
use volmix_core::fx::PluginInfo;
use volmix_core::mixer::PluginScan;

/// So startet VolMix als Such-Prozess: `VolMix --volmix-scan <vst3|clap> <Bundle>`.
pub const SCAN_ARG: &str = "--volmix-scan";
/// So lange darf das Öffnen eines Bundles höchstens dauern.
const BUNDLE_TIMEOUT: Duration = Duration::from_secs(20);
/// So viele Bundles werden gleichzeitig geöffnet.
const PARALLEL: usize = 4;
/// So tief wird in Ordnern gesucht.
const MAX_DEPTH: usize = 6;
/// Höchstens so viele Bundles pro Suche (Schutz vor riesigen Ordnern).
const MAX_BUNDLES: usize = 2000;
/// Höchstens so viele Plugins pro Bundle.
const MAX_PER_BUNDLE: usize = 64;

/// Plugin-Format eines Bundles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Vst3,
    Clap,
}

impl Format {
    fn ext(self) -> &'static str {
        match self {
            Format::Vst3 => "vst3",
            Format::Clap => "clap",
        }
    }

    fn of(path: &Path) -> Option<Format> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "vst3" => Some(Format::Vst3),
            "clap" => Some(Format::Clap),
            _ => None,
        }
    }
}

/// Was ein Bundle enthält (gemerkt mit seiner Änderungszeit).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    modified: u64,
    plugins: Vec<Plugin>,
    /// Ließ sich nicht öffnen (wird erst bei „Neu suchen“ wieder versucht)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Plugin {
    id: String,
    name: String,
    maker: String,
}

#[derive(Default)]
struct State {
    /// Gefunden: Plugin und sein Bundle (erste Fundstelle gewinnt)
    found: Vec<(PluginInfo, PathBuf)>,
    cache: HashMap<PathBuf, Entry>,
    cache_loaded: bool,
    /// Wartet eine weitere Suche (mit diesen Ordnern), während eine läuft?
    again: Option<(Vec<PathBuf>, bool)>,
}

struct Scanner {
    state: Mutex<State>,
    version: AtomicU64,
    running: AtomicBool,
}

static SCANNER: LazyLock<Scanner> = LazyLock::new(|| Scanner {
    state: Mutex::new(State::default()),
    version: AtomicU64::new(0),
    running: AtomicBool::new(false),
});

fn lock() -> std::sync::MutexGuard<'static, State> {
    SCANNER.state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Die gefundenen VST3- und CLAP-Plugins.
pub fn known() -> Vec<PluginInfo> {
    lock().found.iter().map(|(p, _)| p.clone()).collect()
}

/// In welchem Bundle steckt dieses Plugin?
pub fn bundle_of(id: &str) -> Option<PathBuf> {
    lock()
        .found
        .iter()
        .find(|(p, _)| p.id == id)
        .map(|(_, b)| b.clone())
}

pub fn state() -> PluginScan {
    PluginScan {
        version: SCANNER.version.load(Ordering::SeqCst),
        running: SCANNER.running.load(Ordering::SeqCst),
    }
}

/// Wo gesucht wird: die Standardordner von macOS, `CLAP_PATH` und die eigenen Ordner.
/// Bei jedem Ordner steht, welche Formate dort gesucht werden.
pub fn search_dirs(own: &[String]) -> Vec<(PathBuf, Vec<Format>)> {
    let home = dirs::home_dir();
    let lib = |sub: &str| -> Vec<PathBuf> {
        let user = home
            .as_ref()
            .map(|h| h.join("Library/Audio/Plug-Ins").join(sub));
        user.into_iter()
            .chain([Path::new("/Library/Audio/Plug-Ins").join(sub)])
            .collect()
    };
    let mut dirs: Vec<(PathBuf, Vec<Format>)> = Vec::new();
    dirs.extend(lib("VST3").into_iter().map(|d| (d, vec![Format::Vst3])));
    dirs.extend(lib("CLAP").into_iter().map(|d| (d, vec![Format::Clap])));
    // CLAP-Standard: weitere Ordner in der Umgebungsvariable CLAP_PATH
    if let Some(paths) = std::env::var_os("CLAP_PATH") {
        dirs.extend(
            std::env::split_paths(&paths)
                .filter(|p| p.is_absolute())
                .map(|d| (d, vec![Format::Clap])),
        );
    }
    dirs.extend(
        own.iter()
            .map(|d| (PathBuf::from(d), vec![Format::Vst3, Format::Clap])),
    );
    dirs
}

/// Plugin-Bundles in einem Ordner (auch in Unterordnern, aber nicht in Bundles hinein).
/// `not_mac` zählt Dateien mit der Endung eines Plugins, die keine Bundles sind (etwa
/// ein VST3 für Windows, das nur eine einzelne Datei ist).
fn bundles_in(
    dir: &Path,
    formats: &[Format],
    depth: usize,
    out: &mut Vec<(PathBuf, Format)>,
    not_mac: &mut usize,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for path in entries {
        if out.len() >= MAX_BUNDLES {
            return;
        }
        let hidden = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_none_or(|n| n.starts_with('.'));
        if hidden {
            continue;
        }
        if !path.is_dir() {
            if Format::of(&path).is_some_and(|f| formats.contains(&f)) {
                *not_mac += 1;
            }
            continue;
        }
        match Format::of(&path) {
            Some(f) if formats.contains(&f) => out.push((path, f)),
            Some(_) => {}
            None if depth < MAX_DEPTH => bundles_in(&path, formats, depth + 1, out, not_mac),
            None => {}
        }
    }
}

/// Änderungszeit eines Bundles (das jüngste von Ordner und Info.plist), in Millisekunden.
fn modified(bundle: &Path) -> u64 {
    [bundle.to_path_buf(), bundle.join("Contents/Info.plist")]
        .iter()
        .filter_map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
        .filter_map(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .max()
        .unwrap_or(0)
}

fn cache_file() -> Option<PathBuf> {
    dirs::cache_dir().map(|d| d.join("VolMix").join("plugin-scan.json"))
}

fn load_cache() -> HashMap<PathBuf, Entry> {
    let Some(text) = cache_file().and_then(|f| std::fs::read(f).ok()) else {
        return HashMap::new();
    };
    serde_json::from_slice(&text).unwrap_or_default()
}

fn save_cache(cache: &HashMap<PathBuf, Entry>) {
    let Some(file) = cache_file() else { return };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(bytes) = serde_json::to_vec(cache) {
        let tmp = file.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &file);
        }
    }
}

/// Neue Suche im Hintergrund starten. `retry`: auch Bundles, die sich zuletzt nicht öffnen
/// ließen, wieder versuchen (Knopf „Neu suchen“). Läuft schon eine, folgt diese danach.
pub fn start(own: &[String], retry: bool) {
    let dirs: Vec<PathBuf> = own.iter().map(PathBuf::from).collect();
    // Unter der Sperre: So geht keine Suche verloren, wenn die laufende gerade endet.
    let mut st = lock();
    if SCANNER.running.load(Ordering::SeqCst) {
        let retry = retry || st.again.as_ref().is_some_and(|a| a.1);
        st.again = Some((dirs, retry));
        return;
    }
    SCANNER.running.store(true, Ordering::SeqCst);
    drop(st);
    spawn(dirs, retry);
}

fn spawn(own: Vec<PathBuf>, retry: bool) {
    let r = std::thread::Builder::new()
        .name("plugin-scan".into())
        .spawn(move || {
            let (mut own, mut retry) = (own, retry);
            loop {
                let started = Instant::now();
                let n = run(&own, retry);
                info!(
                    "plugin search (VST3, CLAP): {n} found in {} ms",
                    started.elapsed().as_millis()
                );
                let mut st = lock();
                match st.again.take() {
                    Some((o, r)) => (own, retry) = (o, r),
                    None => {
                        SCANNER.running.store(false, Ordering::SeqCst);
                        break;
                    }
                }
            }
            SCANNER.version.fetch_add(1, Ordering::SeqCst);
        });
    if let Err(e) = r {
        warn!("plugin search not started: {e}");
        SCANNER.running.store(false, Ordering::SeqCst);
    }
}

/// Eine Suche. Gibt die Zahl der gefundenen Plugins zurück.
fn run(own: &[PathBuf], retry: bool) -> usize {
    let own: Vec<String> = own
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let (mut bundles, mut not_mac) = (Vec::new(), 0);
    for (dir, formats) in search_dirs(&own) {
        bundles_in(&dir, &formats, 0, &mut bundles, &mut not_mac);
    }
    if not_mac > 0 {
        info!("plugin search: skipped {not_mac} files that are not Mac plugins (for example VST3 for Windows)");
    }
    let mut seen = HashSet::new();
    bundles.retain(|(b, _)| seen.insert(b.clone()));
    {
        let mut st = lock();
        if !st.cache_loaded {
            st.cache = load_cache();
            st.cache_loaded = true;
        }
    }
    // Was sich nicht geändert hat, gleich zeigen; der Rest wird geöffnet.
    let mut todo = Vec::new();
    {
        let mut st = lock();
        for (b, f) in &bundles {
            let m = modified(b);
            let fresh = st
                .cache
                .get(b)
                .is_some_and(|e| e.modified == m && (e.error.is_none() || !retry));
            if !fresh {
                todo.push((b.clone(), *f, m));
            }
        }
        st.cache.retain(|b, _| bundles.iter().any(|(x, _)| x == b));
        publish(&mut st, &bundles);
    }
    SCANNER.version.fetch_add(1, Ordering::SeqCst);
    if todo.is_empty() {
        return lock().found.len();
    }
    info!(
        "plugin search: opening {} of {} bundles",
        todo.len(),
        bundles.len()
    );
    let (tx, rx) = mpsc::channel();
    let queue = Arc::new(Mutex::new(todo));
    let workers: Vec<_> = (0..PARALLEL)
        .map(|_| {
            let (queue, tx) = (queue.clone(), tx.clone());
            std::thread::spawn(move || {
                loop {
                    let next = queue.lock().unwrap_or_else(|e| e.into_inner()).pop();
                    let Some((bundle, format, m)) = next else {
                        break;
                    };
                    let entry = match open(&bundle, format) {
                        Ok(plugins) => Entry {
                            modified: m,
                            plugins,
                            error: None,
                        },
                        Err(e) => Entry {
                            modified: m,
                            plugins: Vec::new(),
                            error: Some(e),
                        },
                    };
                    if tx.send((bundle, entry)).is_err() {
                        break;
                    }
                }
            })
        })
        .collect();
    drop(tx);
    for (bundle, entry) in rx {
        let name = bundle
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match &entry.error {
            Some(e) => warn!("plugin bundle {name} not usable: {e}"),
            None => info!("plugin bundle {name}: {} effects", entry.plugins.len()),
        }
        let mut st = lock();
        st.cache.insert(bundle, entry);
        publish(&mut st, &bundles);
        drop(st);
        SCANNER.version.fetch_add(1, Ordering::SeqCst);
    }
    for w in workers {
        let _ = w.join();
    }
    let st = lock();
    save_cache(&st.cache);
    st.found.len()
}

/// Ergebnis aus den gemerkten Bundles zusammenstellen (Reihenfolge der Suche, erste
/// Fundstelle einer Kennung gewinnt).
fn publish(st: &mut State, bundles: &[(PathBuf, Format)]) {
    let mut ids = HashSet::new();
    let mut found = Vec::new();
    for (b, _) in bundles {
        for p in st
            .cache
            .get(b)
            .map(|e| e.plugins.as_slice())
            .unwrap_or_default()
        {
            if volmix_core::fx::valid_id(&p.id) && ids.insert(p.id.clone()) {
                found.push((
                    PluginInfo {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        maker: p.maker.clone(),
                    },
                    b.clone(),
                ));
            }
        }
    }
    st.found = found;
}

/// Ein Bundle in einem eigenen Prozess öffnen und seine Effekte auslesen.
fn open(bundle: &Path, format: Format) -> Result<Vec<Plugin>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .arg(SCAN_ARG)
        .arg(format.ext())
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("search process: {e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut lines = Vec::new();
        if let Some(out) = stdout {
            lines.extend(
                BufReader::new(out)
                    .lines()
                    .map_while(Result::ok)
                    .take(MAX_PER_BUNDLE + 4),
            );
        }
        lines
    });
    let err_reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut e) = stderr {
            let _ = e.by_ref().take(4096).read_to_string(&mut text);
        }
        text
    });
    let end = Instant::now() + BUNDLE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let lines = reader.join().unwrap_or_default();
    let err = err_reader.join().unwrap_or_default();
    let Some(status) = status else {
        return Err(format!("no answer within {} s", BUNDLE_TIMEOUT.as_secs()));
    };
    if !status.success() {
        let why = err
            .lines()
            .last()
            .unwrap_or("")
            .trim()
            .chars()
            .take(200)
            .collect::<String>();
        return Err(format!(
            "search process ended with {status}{}{why}",
            if why.is_empty() { "" } else { ": " }
        ));
    }
    Ok(lines
        .iter()
        .filter_map(|l| serde_json::from_str::<Plugin>(l).ok())
        .take(MAX_PER_BUNDLE)
        .collect())
}

/// Im Such-Prozess: Ist VolMix mit [`SCAN_ARG`] gestartet, das Bundle öffnen, seine
/// Effekte als JSON-Zeilen ausgeben und den Rückgabewert für `exit` liefern. Sonst `None`.
pub fn child_main() -> Option<i32> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.get(1).and_then(|a| a.to_str()) != Some(SCAN_ARG) {
        return None;
    }
    let (Some(format), Some(path)) = (args.get(2).and_then(|a| a.to_str()), args.get(3)) else {
        eprintln!("usage: {SCAN_ARG} <vst3|clap> <bundle>");
        return Some(2);
    };
    let path = PathBuf::from(path);
    let found = match format {
        "clap" => crate::clap::describe(&path),
        "vst3" => crate::vst3::describe(&path),
        _ => Err(format!("unknown format {format}")),
    };
    match found {
        Ok(list) => {
            for p in list {
                let line = serde_json::json!({ "id": p.id, "name": p.name, "maker": p.maker });
                println!("{line}");
            }
            Some(0)
        }
        Err(e) => {
            eprintln!("{e}");
            Some(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_bundles_but_not_inside_them() {
        let root = std::env::temp_dir().join(format!("volmix-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in [
            "A.vst3/Contents/MacOS",
            "Sub/B.clap/Contents",
            "Sub/Deeper/C.VST3",
            "D.clap/Inner.clap",
            ".Hidden.clap",
            "E.component",
        ] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("file.clap"), b"").unwrap();
        std::fs::write(root.join("Sub/Windows.vst3"), b"MZ").unwrap();
        let (mut out, mut not_mac) = (Vec::new(), 0);
        bundles_in(&root, &[Format::Vst3, Format::Clap], 0, &mut out, &mut not_mac);
        assert_eq!(not_mac, 2);
        let names: Vec<String> = out
            .iter()
            .map(|(p, _)| {
                p.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            names,
            ["A.vst3", "D.clap", "Sub/B.clap", "Sub/Deeper/C.VST3"]
        );
        let (mut only, mut not_mac) = (Vec::new(), 0);
        bundles_in(&root, &[Format::Clap], 0, &mut only, &mut not_mac);
        assert_eq!((only.len(), not_mac), (2, 1));
        assert!(modified(&root.join("A.vst3")) > 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn standard_folders_first() {
        let dirs = search_dirs(&["/Volumes/Studio".into()]);
        let shown: Vec<String> = dirs
            .iter()
            .map(|(d, _)| d.to_string_lossy().into_owned())
            .collect();
        assert!(
            shown[0].ends_with("Library/Audio/Plug-Ins/VST3")
                && shown[1] == "/Library/Audio/Plug-Ins/VST3",
            "{shown:?}"
        );
        assert_eq!(
            dirs.last().unwrap(),
            &(
                PathBuf::from("/Volumes/Studio"),
                vec![Format::Vst3, Format::Clap]
            )
        );
    }
}
