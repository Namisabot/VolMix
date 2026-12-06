//! Es soll immer nur ein VolMix laufen. Beim Start werden ältere Kopien beendet,
//! die noch laufen (z. B. eine Vorversion oder eine Kopie aus einem Download).

use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::NSString;

/// Bundle-ID von VolMix (wie in tauri.conf.json).
pub const BUNDLE_ID: &str = "com.namisabot.volmix";

/// Gibt es den Prozess noch? (Signal 0 prüft nur, es verschickt nichts.)
fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

fn launch_time(app: &NSRunningApplication) -> Option<f64> {
    app.launchDate().map(|d| d.timeIntervalSinceReferenceDate())
}

/// Beendet ältere VolMix-Instanzen: erst freundlich, nach 2 Sekunden notfalls hart
/// (z. B. wenn eine alte Kopie hängt). Blockiert höchstens gut 2 Sekunden.
pub fn quit_older_instances() {
    let me = std::process::id() as i32;
    let older: Vec<(i32, Retained<NSRunningApplication>)> = objc2::rc::autoreleasepool(|_| {
        let mine = launch_time(&NSRunningApplication::currentApplication());
        let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(BUNDLE_ID));
        let others: Vec<(i32, Option<f64>)> = apps.iter().map(|a| (a.processIdentifier(), launch_time(&a))).collect();
        // Nur ältere Instanzen. Ist eine andere neuer, beendet sie uns.
        let pids = volmix_core::instance::older_instances(me, mine, &others);
        apps.iter().filter(|a| pids.contains(&a.processIdentifier())).map(|a| (a.processIdentifier(), a)).collect()
    });
    if older.is_empty() {
        return;
    }
    for (_, app) in &older {
        app.terminate();
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) && older.iter().any(|(pid, _)| alive(*pid)) {
        std::thread::sleep(Duration::from_millis(100));
    }
    for (pid, app) in &older {
        if alive(*pid) {
            app.forceTerminate();
        }
    }
}

/// Sofort beenden, ohne auf irgendetwas zu warten (Notbremse).
/// Unsere Audio-Umleitungen räumt macOS beim Prozessende selbst weg.
pub fn hard_exit(code: i32) -> ! {
    unsafe { libc::_exit(code) }
}
