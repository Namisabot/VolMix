//! Prüfschritt im Mac-Bau für VST3- und CLAP-Plugins: suchen, jedes laden, Fenster
//! bauen (ohne es zu zeigen), einen Prüfton durchschicken, Einstellungen speichern und
//! damit neu laden. Jedes Plugin (auch jede Audio Unit) wird in einem eigenen Prozess
//! geprüft, damit eines, das abstürzt, die Prüfung der anderen nicht beendet.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2::rc::autoreleasepool;
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};
use volmix_core::fx::{Effect, MAX_FRAMES, PluginInfo, Slot};

use crate::plugin::PluginCheck;
use crate::{clap, plugin, scan, vst3};

/// Startet das Prüfprogramm noch einmal, um ein einzelnes Plugin zu prüfen.
pub const CHECK_ARG: &str = "--volmix-check";
/// Längste Zeit für die Prüfung eines Plugins
const CHECK_TIMEOUT: Duration = Duration::from_secs(120);

/// Im Haupt-Thread: alle VST3- und CLAP-Plugins (nur von `maker`, falls angegeben) prüfen.
pub fn check_file_plugins(maker: Option<&str>) -> Vec<PluginCheck> {
    let mtm = MainThreadMarker::new().expect("nur im Haupt-Thread");
    let _ = NSApplication::sharedApplication(mtm);
    wait_for_scan(true);
    let list = scan::known()
        .into_iter()
        .filter(|p| maker.is_none_or(|m| p.maker == m))
        .collect();
    check_isolated(list)
}

/// Jedes Plugin der Liste in einem eigenen Prozess prüfen.
pub(crate) fn check_isolated(list: Vec<PluginInfo>) -> Vec<PluginCheck> {
    list.iter()
        .map(|p| {
            // Fortschritt, damit man sieht, bei welchem Plugin es hängt oder abstürzt.
            eprintln!("prüfe {} ({})", p.name, p.id);
            check_in_child(p)
        })
        .collect()
}

fn wait_for_scan(retry: bool) {
    scan::start(&[], retry);
    let end = Instant::now() + Duration::from_secs(600);
    while scan::state().running && Instant::now() < end {
        if let Some(e) = pump(0.05) {
            eprintln!("⚠ {e}");
        }
    }
}

/// Im Prüf-Prozess (`<programm> --volmix-check <id>`): ein Plugin prüfen und das
/// Ergebnis als JSON-Zeile ausgeben. Muss am Anfang von `main()` stehen (nach
/// [`scan::child_main`]); gibt `None` zurück, wenn dies kein Prüf-Prozess ist.
pub fn check_child_main() -> Option<i32> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(CHECK_ARG) {
        return None;
    }
    let Some(id) = args.next() else {
        return Some(2);
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return Some(2);
    };
    let _ = NSApplication::sharedApplication(mtm);
    let c = if id.starts_with("au:") {
        let Some(p) = plugin::scan().into_iter().find(|p| p.id == id) else {
            eprintln!("plugin {id} not found");
            return Some(3);
        };
        autoreleasepool(|_| plugin::check_one(&p, mtm))
    } else {
        // Die Suche hat der Hauptprozess schon gemacht; hier kommt alles aus dem Cache.
        wait_for_scan(false);
        let Some(p) = scan::known().into_iter().find(|p| p.id == id) else {
            eprintln!("plugin {id} not found");
            return Some(3);
        };
        autoreleasepool(|_| check_one(&p, mtm))
    };
    println!(
        "{}",
        serde_json::json!({ "window": c.window, "sound": c.sound })
    );
    let _ = std::io::stdout().flush();
    // Sofort beenden: Was Plugins beim Aufräumen noch tun, soll das Ergebnis nicht
    // mehr verderben (manche stürzen dabei ab).
    unsafe { libc::_exit(0) }
}

/// Ein Plugin in einem eigenen Prozess prüfen. Stürzt es ab oder hängt es, steht das
/// in der Spalte „Fenster“.
fn check_in_child(p: &PluginInfo) -> PluginCheck {
    let mut c = PluginCheck {
        id: p.id.clone(),
        name: p.name.clone(),
        maker: p.maker.clone(),
        window: "-".into(),
        sound: "-".into(),
    };
    let child = std::env::current_exe().and_then(|exe| {
        Command::new(exe)
            .arg(CHECK_ARG)
            .arg(&p.id)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    });
    let mut child = match child {
        Ok(child) => child,
        Err(e) => {
            c.window = format!("⚠ check process: {e}");
            return c;
        }
    };
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let out = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = out.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let err = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = err.as_mut() {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    let end = Instant::now() + CHECK_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    // Was das Plugin selbst meldet, fürs Protokoll des Laufs
    for line in err.lines().filter(|l| !l.starts_with("objc[")).take(20) {
        eprintln!("    {line}");
    }
    let answer = out
        .lines()
        .rev()
        .find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok());
    match (status, answer) {
        (Some(s), Some(v)) if s.success() => {
            let field = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("-").to_string();
            c.window = field("window");
            c.sound = field("sound");
        }
        (None, _) => c.window = format!("⚠ no answer within {} s", CHECK_TIMEOUT.as_secs()),
        (Some(s), _) => {
            let why = err
                .lines()
                .find(|l| l.contains("panicked at"))
                .or_else(|| err.lines().rev().find(|l| !l.trim().is_empty() && !l.starts_with("objc[")))
                .unwrap_or("")
                .trim()
                .chars()
                .take(160)
                .collect::<String>();
            c.window = format!("⚠ check process ended with {s}{}{why}", if why.is_empty() { "" } else { ": " });
        }
    }
    c
}

/// Den Haupt-Thread `seconds` lang arbeiten lassen. Wirft dabei etwas eine
/// Objective-C-Ausnahme (die Rust nicht abfangen kann), kommt sie als Text zurück.
fn pump(seconds: f64) -> Option<String> {
    let until = NSDate::dateWithTimeIntervalSinceNow(seconds);
    let r = objc2::exception::catch(std::panic::AssertUnwindSafe(|| unsafe {
        NSRunLoop::currentRunLoop().runMode_beforeDate(NSDefaultRunLoopMode, &until);
    }));
    r.err()
        .map(|e| format!("Objective-C exception on the main thread: {e:?}"))
}

fn check_one(p: &PluginInfo, mtm: MainThreadMarker) -> PluginCheck {
    let mut c = PluginCheck {
        id: p.id.clone(),
        name: p.name.clone(),
        maker: p.maker.clone(),
        window: "-".into(),
        sound: "-".into(),
    };
    let r = if p.id.starts_with("clap:") {
        clap::check(p, mtm)
    } else {
        vst3::check(p, mtm)
    };
    let mut loaded = match r {
        Ok(l) => l,
        Err(e) => {
            c.window = format!("not loaded: {e}");
            return c;
        }
    };
    c.window = loaded.1;
    c.sound = sound_check(&mut *loaded.0.effect);
    // Einstellungen sichern und damit ein zweites Mal laden
    let saved = loaded.0.control.state();
    let reload = match &saved {
        Some(state) => {
            let slot = Slot {
                id: p.id.clone(),
                name: p.name.clone(),
                maker: p.maker.clone(),
                on: true,
                state: Some(state.clone()),
            };
            let again = if p.id.starts_with("clap:") {
                clap::load(&slot)
            } else {
                vst3::load(&slot)
            };
            match again {
                Ok(_) => format!("settings {} bytes, reload ok", state.len() * 3 / 4),
                Err(e) => format!(
                    "settings {} bytes, ⚠ reload failed: {e}",
                    state.len() * 3 / 4
                ),
            }
        }
        None => "no settings".to_string(),
    };
    c.sound = format!("{}; {reload}", c.sound);
    c
}

/// Eine Sekunde Prüfton (440 Hz und 3 kHz) durch ein Plugin schicken.
pub fn sound_check(fx: &mut dyn Effect) -> String {
    const RATE: f64 = 48_000.0;
    const BLOCK: usize = 512;
    const BLOCKS: usize = 94;
    if let Err(e) = fx.prepare(RATE, MAX_FRAMES) {
        return format!("not ready: {e}");
    }
    let (mut diff, mut energy, mut bad) = (0f64, 0f64, false);
    let tau = std::f64::consts::TAU;
    for b in 0..BLOCKS {
        let input: Vec<f32> = (0..BLOCK)
            .map(|i| {
                let t = (b * BLOCK + i) as f64 / RATE;
                (0.3 * (tau * 440.0 * t).sin() + 0.1 * (tau * 3000.0 * t).sin()) as f32
            })
            .collect();
        let (mut l, mut r) = (input.clone(), input.clone());
        if !fx.process(&mut l, &mut r) {
            return format!("render error in block {b}");
        }
        for (i, x) in input.iter().enumerate() {
            let x = f64::from(*x);
            for y in [l[i], r[i]] {
                bad |= !y.is_finite();
                diff += (f64::from(y) - x).powi(2);
                energy += x * x;
            }
        }
    }
    let change = (diff / energy).sqrt() * 100.0;
    format!(
        "{} ({change:.0} % difference, latency {:.1} ms){}",
        if change > 1.0 {
            "changes sound"
        } else {
            "unchanged at defaults"
        },
        fx.latency() * 1000.0,
        if bad { " ⚠ not finite" } else { "" }
    )
}
