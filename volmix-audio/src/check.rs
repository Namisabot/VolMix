//! Prüfschritt im Mac-Bau für VST3- und CLAP-Plugins: suchen, jedes laden, Fenster
//! bauen (ohne es zu zeigen), einen Prüfton durchschicken, Einstellungen speichern und
//! damit neu laden.

use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2::rc::autoreleasepool;
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSRunLoop};
use volmix_core::fx::{Effect, MAX_FRAMES, PluginInfo, Slot};

use crate::plugin::PluginCheck;
use crate::{clap, scan, vst3};

/// Im Haupt-Thread: alle VST3- und CLAP-Plugins (nur von `maker`, falls angegeben) prüfen.
pub fn check_file_plugins(maker: Option<&str>) -> Vec<PluginCheck> {
    let mtm = MainThreadMarker::new().expect("nur im Haupt-Thread");
    let _ = NSApplication::sharedApplication(mtm);
    scan::start(&[], true);
    let end = Instant::now() + Duration::from_secs(600);
    while scan::state().running && Instant::now() < end {
        if let Some(e) = pump(0.05) {
            eprintln!("⚠ {e}");
        }
    }
    scan::known()
        .into_iter()
        .filter(|p| maker.is_none_or(|m| p.maker == m))
        .map(|p| {
            eprintln!("prüfe {} ({})", p.name, p.id);
            autoreleasepool(|_| check_one(&p, mtm))
        })
        .collect()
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

/// Im Haupt-Thread: noch `seconds` lang abarbeiten, was die Prüfungen angestoßen haben
/// (verspätete Rückmeldungen von Plugins), und Ausnahmen dabei sammeln.
pub fn settle(seconds: f64) -> Vec<String> {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let mut found = Vec::new();
    while Instant::now() < end && found.len() < 10 {
        if let Some(e) = pump(0.05) {
            found.push(e);
        }
    }
    found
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
