//! Protokoll: VolMix schreibt wichtige Ereignisse (Umleitungen, Plugins, Fehler) in eine
//! kleine Datei, damit ein Fehlerbericht zeigt, was passiert ist.
//!
//! Die Datei liegt im Ordner, den die App angibt (auf dem Mac ~/Library/Logs/…), als
//! `volmix.log`; ist sie voll, wird sie zu `volmix.old.log`. Zusammen bleiben es höchstens
//! zweimal [`MAX_FILE`]. Ohne Ordner (Tests) bleiben die letzten Zeilen nur im Speicher.
//! Meldungen kommen über das `log`-Crate (`log::info!`, `log::warn!` …).

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record};

pub const FILE: &str = "volmix.log";
pub const OLD_FILE: &str = "volmix.old.log";
/// Größte Länge einer Protokolldatei in Bytes.
pub const MAX_FILE: u64 = 512 * 1024;
/// So viele Zeilen bleiben im Speicher.
pub const KEEP_LINES: usize = 500;
/// Längste Zeile (Zeichen); der Rest wird abgeschnitten.
const MAX_LINE: usize = 2000;

pub struct Journal {
    dir: Option<PathBuf>,
    inner: Mutex<Inner>,
}

struct Inner {
    recent: VecDeque<String>,
    file: Option<File>,
    size: u64,
}

impl Journal {
    /// Protokoll im Ordner `dir` (wird angelegt), oder nur im Speicher.
    pub fn new(dir: Option<&Path>) -> Self {
        let dir = dir.map(Path::to_path_buf);
        let file = dir.as_deref().and_then(open_file);
        let size = file.as_ref().and_then(|f| f.metadata().ok()).map_or(0, |m| m.len());
        Self { dir, inner: Mutex::new(Inner { recent: VecDeque::new(), file, size }) }
    }

    /// Eine Zeile anhängen: Zeit (UTC), Stufe, Herkunft, Text.
    pub fn write(&self, level: &str, target: &str, text: &str) {
        let mut text: String = text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
        if let Some((cut, _)) = text.char_indices().nth(MAX_LINE) {
            text.truncate(cut);
            text.push('…');
        }
        let line = format!("{} {level:<5} {target}: {text}", time_text(SystemTime::now()));
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.recent.len() >= KEEP_LINES {
            inner.recent.pop_front();
        }
        inner.recent.push_back(line.clone());
        let Some(dir) = &self.dir else { return };
        if inner.size + line.len() as u64 + 1 > MAX_FILE {
            inner.file = None;
            let _ = fs::rename(dir.join(FILE), dir.join(OLD_FILE));
            inner.file = open_file(dir);
            inner.size = 0;
        }
        if let Some(f) = &mut inner.file
            && writeln!(f, "{line}").is_ok()
        {
            inner.size += line.len() as u64 + 1;
        }
    }

    /// Die letzten `n` Zeilen, aus den Dateien (auch vom letzten Start), sonst aus dem
    /// Speicher.
    pub fn tail(&self, n: usize) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        if let Some(dir) = &self.dir {
            for name in [OLD_FILE, FILE] {
                if let Ok(bytes) = fs::read(dir.join(name)) {
                    lines.extend(String::from_utf8_lossy(&bytes).lines().map(str::to_string));
                }
            }
        }
        if lines.is_empty() {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            lines = inner.recent.iter().cloned().collect();
        }
        let skip = lines.len().saturating_sub(n);
        lines.split_off(skip)
    }
}

fn open_file(dir: &Path) -> Option<File> {
    fs::create_dir_all(dir).ok()?;
    OpenOptions::new().create(true).append(true).open(dir.join(FILE)).ok()
}

/// Eigene Meldungen ab „info“, fremde (Tauri, WebKit …) nur Warnungen und Fehler.
fn wanted(m: &Metadata) -> bool {
    m.level() <= Level::Warn || (m.level() <= Level::Info && m.target().starts_with("volmix"))
}

impl Log for Journal {
    fn enabled(&self, m: &Metadata) -> bool {
        wanted(m)
    }

    fn log(&self, r: &Record) {
        if wanted(r.metadata()) {
            // „volmix_audio::plugin“ → „audio::plugin“
            let target = r.target().strip_prefix("volmix_").unwrap_or(r.target());
            self.write(r.level().as_str(), target, &r.args().to_string());
        }
    }

    fn flush(&self) {}
}

static GLOBAL: OnceLock<Journal> = OnceLock::new();

/// Einmal beim Start: Protokoll einrichten. Auch Abstürze (panics) landen darin.
pub fn init(dir: Option<&Path>) -> &'static Journal {
    let journal = GLOBAL.get_or_init(|| Journal::new(dir));
    if log::set_logger(journal).is_ok() {
        log::set_max_level(LevelFilter::Info);
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |p| {
            log::error!(target: "volmix", "panic: {p}");
            before(p);
        }));
    }
    journal
}

/// Das Protokoll, falls [`init`] schon lief.
pub fn global() -> Option<&'static Journal> {
    GLOBAL.get()
}

/// „2026-12-06 21:55:07“ (UTC).
pub fn time_text(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (y, m, d) = civil_date((secs / 86_400) as i64);
    let s = secs % 86_400;
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Tage seit 1970-01-01 → (Jahr, Monat, Tag) im gregorianischen Kalender
/// (Verfahren von Howard Hinnant, „days_from_civil“ umgekehrt).
fn civil_date(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("volmix-journal-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn dates() {
        let at = |secs: u64| time_text(UNIX_EPOCH + Duration::from_secs(secs));
        assert_eq!(at(0), "1970-01-01 00:00:00");
        assert_eq!(at(951_782_400), "2000-02-29 00:00:00", "Schaltjahr");
        assert_eq!(at(1_796_593_207), "2026-12-06 21:40:07");
        assert_eq!(at(4_107_542_399), "2100-02-28 23:59:59", "2100 ist kein Schaltjahr");
        assert_eq!(civil_date(-1), (1969, 12, 31));
        assert_eq!(time_text(UNIX_EPOCH - Duration::from_secs(5)), "1970-01-01 00:00:00", "vor 1970: wie 1970");
    }

    #[test]
    fn memory_only() {
        let j = Journal::new(None);
        assert!(j.tail(10).is_empty());
        for i in 0..KEEP_LINES + 5 {
            j.write("INFO", "test", &format!("line {i}\nsecond part"));
        }
        let tail = j.tail(3);
        assert_eq!(tail.len(), 3);
        assert!(tail[2].ends_with("INFO  test: line 504 second part"), "{}", tail[2]);
        assert_eq!(j.tail(10_000).len(), KEEP_LINES, "nur die letzten im Speicher");
        // Sehr lange Zeilen werden gekürzt.
        j.write("WARN", "test", &"ä".repeat(MAX_LINE * 2));
        let last = j.tail(1).remove(0);
        assert!(last.ends_with('…') && last.chars().count() < MAX_LINE + 60);
    }

    #[test]
    fn file_with_rotation() {
        let dir = temp_dir("rotate");
        let j = Journal::new(Some(&dir));
        j.write("INFO", "test", "first");
        drop(j);
        // Neuer Start: hängt an, liest die alte Zeile mit.
        let j = Journal::new(Some(&dir));
        j.write("INFO", "test", "second");
        let tail = j.tail(10);
        assert_eq!(tail.len(), 2);
        assert!(tail[0].ends_with("first") && tail[1].ends_with("second"));
        // Voll: wird zur alten Datei, zusammen bleibt es klein.
        let chunk = "x".repeat(1000);
        let writes = (MAX_FILE / 1000) as usize + 20;
        for _ in 0..writes {
            j.write("INFO", "test", &chunk);
        }
        let old = fs::metadata(dir.join(OLD_FILE)).unwrap().len();
        let new = fs::metadata(dir.join(FILE)).unwrap().len();
        assert!(old <= MAX_FILE && new <= MAX_FILE && new > 0, "{old} {new}");
        assert!(j.tail(5).iter().all(|l| l.ends_with(&chunk)));
        assert_eq!(j.tail(usize::MAX).len(), 2 + writes, "alle Zeilen beider Dateien");
        fs::remove_dir_all(&dir).unwrap();
        // Ordner verschwunden: kein Absturz, Zeilen bleiben im Speicher.
        j.write("INFO", "test", "after");
        assert!(j.tail(1)[0].ends_with("after"));
    }

    #[test]
    fn unusable_dir() {
        // Eine Datei, wo der Ordner sein sollte: nur im Speicher.
        let path = temp_dir("blocked");
        fs::write(&path, b"").unwrap();
        let j = Journal::new(Some(&path));
        j.write("INFO", "test", "kept");
        assert!(j.tail(1)[0].ends_with("kept"));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn as_logger() {
        // Mit Datei: andere Tests schreiben parallel mit, die Datei hält alles.
        let dir = temp_dir("global");
        let j = init(Some(&dir));
        assert!(std::ptr::eq(j, global().unwrap()));
        assert!(std::ptr::eq(init(None), j), "zweimal: dasselbe");
        log::info!(target: "volmix_core::test", "hello from the mixer");
        log::info!(target: "tao::platform", "too chatty");
        log::warn!(target: "tao::platform", "foreign warning");
        log::debug!(target: "volmix_core::test", "too detailed");
        j.flush();
        let all = j.tail(usize::MAX).join("\n");
        assert!(all.contains("INFO  core::test: hello from the mixer"), "{all}");
        assert!(all.contains("WARN  tao::platform: foreign warning"));
        assert!(!all.contains("too chatty") && !all.contains("too detailed"));
        let m = |level, target| Metadata::builder().level(level).target(target).build();
        assert!(j.enabled(&m(Level::Error, "x")) && !j.enabled(&m(Level::Info, "x")) && j.enabled(&m(Level::Info, "volmix")));
        // Absturz wird protokolliert.
        let _ = std::thread::spawn(|| panic!("test panic for the log")).join();
        assert!(j.tail(usize::MAX).iter().any(|l| l.contains("ERROR volmix: panic:") && l.contains("test panic for the log")));
    }
}
