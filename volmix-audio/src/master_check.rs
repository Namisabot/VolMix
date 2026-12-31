//! Prüfschritt im Mac-Bau für die Umleitung am Master: Kommt sie in Gang, lässt sie sich
//! ohne Aussetzer ändern, ruht sie, und kommt der Ton einer App mit eigener Umleitung an?

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use volmix_core::bus::Bus;
use volmix_core::fx::{Effect, SharedChain};

use crate::tap::{AppTap, MasterTap};
use crate::{ca, procs};

/// Misst nur, was durch die Kette läuft.
struct Meter(Arc<Readings>, Instant);

#[derive(Default)]
struct Readings {
    calls: AtomicU64,
    /// Lautester Wert seit dem letzten Ablesen (f32-Bits)
    peak: AtomicU32,
    /// Längste Pause zwischen zwei Puffern in Mikrosekunden und wann der letzte kam
    gap: AtomicU64,
    last: AtomicU64,
}

impl Effect for Meter {
    fn prepare(&mut self, _: f64, _: usize) -> Result<(), String> {
        Ok(())
    }
    fn process(&mut self, left: &mut [f32], _: &mut [f32]) -> bool {
        let r = &self.0;
        r.calls.fetch_add(1, Ordering::Relaxed);
        let peak = left.iter().fold(f32::from_bits(r.peak.load(Ordering::Relaxed)), |m, x| m.max(x.abs()));
        r.peak.store(peak.to_bits(), Ordering::Relaxed);
        let now = self.1.elapsed().as_micros() as u64 + 1;
        let last = r.last.swap(now, Ordering::Relaxed);
        if last > 0 {
            r.gap.fetch_max(now.saturating_sub(last), Ordering::Relaxed);
        }
        true
    }
}

impl Readings {
    /// `seconds` lang messen: Puffer, lautester Wert, längste Pause.
    fn over(&self, seconds: f64) -> String {
        self.calls.store(0, Ordering::Relaxed);
        self.peak.store(0, Ordering::Relaxed);
        self.gap.store(0, Ordering::Relaxed);
        self.last.store(0, Ordering::Relaxed);
        std::thread::sleep(Duration::from_secs_f64(seconds));
        self.read()
    }
    fn read(&self) -> String {
        format!(
            "{} buffers, peak {:.3}, longest gap {:.1} ms",
            self.calls.load(Ordering::Relaxed),
            f32::from_bits(self.peak.load(Ordering::Relaxed)),
            self.gap.load(Ordering::Relaxed) as f64 / 1000.0
        )
    }
}

/// 30 Sekunden leiser Prüfton (440 Hz, Stereo, 16 Bit) als WAV-Datei.
fn tone() -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join("volmix-master-check.wav");
    let rate = 48_000u32;
    let data: Vec<u8> = (0..rate * 30)
        .flat_map(|i| {
            let x = (f64::from(i) * 440.0 * std::f64::consts::TAU / f64::from(rate)).sin() * 0.2;
            let b = ((x * 32767.0) as i16).to_le_bytes();
            [b[0], b[1], b[0], b[1]]
        })
        .collect();
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend(b"RIFF");
    wav.extend((36 + data.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend([1, 0, 2, 0]); // PCM, zwei Kanäle
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 4).to_le_bytes());
    wav.extend([4, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend((data.len() as u32).to_le_bytes());
    wav.extend(data);
    std::fs::write(&path, wav)?;
    Ok(path)
}

/// Spielt den Prüfton, bis das hier verworfen wird.
struct Player(Child);

impl Player {
    fn start(file: &PathBuf) -> std::io::Result<Self> {
        Command::new("/usr/bin/afplay").arg(file).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(Player)
    }
    /// Sein Prozess-Objekt (erscheint erst, wenn er Ton ausgibt).
    fn object(&self) -> Option<u32> {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let found = procs::object_of(self.0.id() as i32).ok();
            if found.is_some() || Instant::now() > end {
                return found;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Hält Core Audio den Mac gerade wach?
fn keeps_awake() -> String {
    let out = Command::new("/usr/bin/pmset").args(["-g", "assertions"]).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let n = text.lines().filter(|l| l.contains("coreaudiod") && l.contains("Sleep")).count();
    if n > 0 { "keeps the Mac awake".into() } else { "lets the Mac sleep".into() }
}

/// Alles nacheinander ausprobieren; `say` bekommt je eine Zeile.
pub fn check_master(say: impl Fn(String)) {
    autoreleasepool(|_| {
        if let Err(e) = run(&say) {
            say(format!("⚠ {e}"));
        }
    });
}

fn run(say: &impl Fn(String)) -> Result<(), String> {
    let uid = ca::default_output_device().and_then(ca::device_uid).map_err(|e| format!("no output device: {e}"))?;
    let file = tone().map_err(|e| e.to_string())?;
    let readings = Arc::new(Readings::default());
    let chain = Arc::new(SharedChain::default());
    chain.with(|c| c.insert(0, Box::new(Meter(readings.clone(), Instant::now())), true));
    let bus = Arc::new(Bus::default());
    bus.prepare();

    let mut master = MasterTap::new(&[], &uid, &chain, &bus, true).map_err(|e| format!("not created: {e}"))?;
    say(format!("waiting for sound: {}, {}", readings.over(1.0), keeps_awake()));
    let player = Player::start(&file).map_err(|e| e.to_string())?;
    let object = player.object().ok_or("afplay has no process object")?;
    say(format!("afplay starts: {}", readings.over(2.0)));
    say(format!("running: {}, {}", readings.over(1.0), keeps_awake()));

    // Auslassen und wieder dazunehmen, ohne neu zu bauen
    readings.over(0.0);
    let r = master.set_excluded(&[object]);
    std::thread::sleep(Duration::from_millis(300));
    say(format!("leave out afplay in place: {r:?}, during the change {}", readings.read()));
    say(format!("without afplay: {}", readings.over(1.0)));

    // Dieselbe App mit eigener Umleitung (Lautstärke 0,5) über den Bus
    let feed = bus.feed();
    let app = AppTap::new("check", &[object], 0.5, &uid, Arc::default(), feed.clone()).map_err(|e| format!("app routing: {e}"))?;
    bus.connect(vec![feed.clone()]);
    std::thread::sleep(Duration::from_millis(500));
    say(format!("afplay at half gain through its own routing: {}, {} frames waiting, {}", readings.over(1.0), feed.waiting(), app.describe()));
    bus.connect(Vec::new());
    drop(app);
    let r = master.set_excluded(&[]);
    say(format!("afplay back in place: {r:?}, {}", readings.over(1.0)));
    say(format!("elsewhere: {:?} (afplay is {object})", procs::playing_elsewhere(&uid)));
    // Viele Änderungen: erst in einem Tempo, das im Alltag vorkommen kann, dann so schnell
    // es geht (dabei darf der Ton stocken, muss aber von selbst wiederkommen)
    readings.over(0.0);
    for _ in 0..10 {
        for exclude in [&[object][..], &[]] {
            master.set_excluded(exclude).map_err(|e| format!("20 changes: {e}"))?;
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    say(format!("20 changes, 100 ms apart: {}", readings.read()));
    for _ in 0..200 {
        master.set_excluded(&[object]).and_then(|()| master.set_excluded(&[])).map_err(|e| format!("400 changes: {e}"))?;
    }
    let burst = Instant::now();
    readings.over(0.0);
    while f32::from_bits(readings.peak.load(Ordering::Relaxed)) < 0.1 && burst.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(10));
    }
    say(format!("400 changes at once: sound after {:.2} s, then {}", burst.elapsed().as_secs_f64(), readings.over(0.5)));

    drop(player);
    std::thread::sleep(Duration::from_millis(500));
    say(format!("afplay ended: {}, {}", readings.over(1.0), keeps_awake()));
    let r = master.rest();
    say(format!("rest: {r:?}, {}, live: {}, {}", readings.over(2.0), bus.is_live(), keeps_awake()));
    let player = Player::start(&file).map_err(|e| e.to_string())?;
    say(format!("next sound wakes it: {}, live: {}", readings.over(2.0), bus.is_live()));
    say(master.describe());
    drop(master);
    drop(player);
    let _ = std::fs::remove_file(file);
    Ok(())
}
