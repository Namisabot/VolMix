//! Das Hilfsprogramm: VolMix startet seine eigene Programmdatei mit [`FLAG`] noch einmal,
//! und dieser zweite Prozess zeichnet. Stürzt ein Preset oder der Grafiktreiber ab, läuft
//! der Mixer weiter und startet das Hilfsprogramm neu.
//!
//! VolMix schickt Befehle als Zeilen auf die Eingabe ([`Command`]) und liest Meldungen von
//! der Ausgabe ([`Status`]). Der Ton kommt über einen Socket (siehe `volmix_core::visfeed`).
//! Endet die Eingabe, weil VolMix weg ist, beendet sich das Hilfsprogramm.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use volmix_core::vis::{self, Command, Curtain, Draw, Status};
use volmix_core::visfeed::Mix;

use crate::collections::Sources;
use crate::render::Player;

/// Mit diesem Argument gestartet, ist die Programmdatei das Hilfsprogramm.
pub const FLAG: &str = "--volmix-visualizer";

/// So oft schaut das Hilfsprogramm nach Ton, solange nichts zu sehen ist.
const IDLE: Duration = Duration::from_millis(100);
/// So oft wird geprüft, ob der Bildschirm noch derselbe ist und ob der Mac am Strom hängt.
const LOOK: Duration = Duration::from_secs(2);
/// Die Bildrate wird höchstens so oft gemeldet.
const REPORT: Duration = Duration::from_secs(1);

/// Die Quellen aus einem Befehl von VolMix; die mitgelieferten Presets sind immer dabei.
pub fn sources(collection: Option<String>, folders: Vec<String>) -> Sources {
    Sources { builtin: crate::STARTER, collection: collection.map(PathBuf::from), folders: folders.into_iter().map(PathBuf::from).collect() }
}

/// Wo das Bild erscheint: auf dem Mac das Fenster auf dem Desktop.
pub trait Stage {
    /// Deckkraft des Bildes von 0 (weg) bis 1.
    fn set_alpha(&mut self, alpha: f32);
    /// Ist vom Fenster gerade etwas zu sehen (nicht ganz verdeckt)?
    fn visible(&self) -> bool;
    /// Legt das Fenster über den Bildschirm `screen` (leer oder unbekannt: den
    /// Hauptbildschirm) und liefert dessen Größe in Pixeln.
    fn place(&mut self, screen: &str) -> (u32, u32);
    /// Läuft der Mac gerade im Akkubetrieb?
    fn on_battery(&self) -> bool;
}

/// Was nach einem Durchgang zu tun ist.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    /// So lange bis zum nächsten Durchgang warten
    pub wait: Duration,
    /// Meldung für VolMix, wenn sich etwas geändert hat
    pub status: Option<Status>,
}

/// Ein laufender Visualizer: nimmt Befehle an, holt den Ton und zeichnet Bild für Bild.
pub struct Session<S: Stage> {
    stage: S,
    player: Player,
    mix: Arc<Mutex<Mix>>,
    draw: Draw,
    curtain: Curtain,
    battery: bool,
    /// Wann zuletzt nach Bildschirm und Strom geschaut wurde
    looked: Instant,
    last: Instant,
    /// Wann das nächste Bild fällig ist
    due: Instant,
    pcm: Vec<f32>,
    sent: Option<Status>,
    reported: Instant,
}

impl<S: Stage> Session<S> {
    pub fn new(mut stage: S, player: Player, mix: Arc<Mutex<Mix>>, draw: Draw, now: Instant) -> Self {
        stage.set_alpha(0.0);
        let battery = stage.on_battery();
        Self { stage, player, mix, draw, curtain: Curtain::default(), battery, looked: now, last: now, due: now, pcm: Vec::new(), sent: None, reported: now }
    }

    /// Führt einen Befehl von VolMix aus. `Ok(false)`: das Hilfsprogramm soll enden.
    pub fn command(&mut self, command: Command, now: Instant) -> Result<bool, String> {
        match command {
            Command::Draw(draw) => {
                if draw.screen != self.draw.screen {
                    let (width, height) = self.stage.place(&draw.screen);
                    self.player.resize(width, height)?;
                }
                self.player.set_draw(draw.clone())?;
                self.draw = draw;
            }
            Command::Sources { collection, folders } => self.player.set_sources(&sources(collection, folders), now),
            Command::Step { dir } => self.player.step(dir, now),
            Command::Quit => return Ok(false),
        }
        Ok(true)
    }

    /// Ein Durchgang: holt den Ton, blendet ein oder aus und zeichnet, wenn etwas zu sehen
    /// ist. Ein Fehler heißt: Die Grafik geht nicht mehr, das Hilfsprogramm muss neu starten.
    pub fn turn(&mut self, now: Instant) -> Result<Turn, String> {
        let passed = now.saturating_duration_since(self.last);
        self.last = now;
        if now.saturating_duration_since(self.looked) >= LOOK {
            self.looked = now;
            self.battery = self.stage.on_battery();
            // Anderer Bildschirm, andere Auflösung?
            let (width, height) = self.stage.place(&self.draw.screen);
            self.player.resize(width, height)?;
        }
        self.pcm.clear();
        let (rate, silent) = {
            let mut mix = self.mix.lock().unwrap_or_else(PoisonError::into_inner);
            mix.take(now, Duration::from_millis(u64::from(self.draw.delay_ms)), &mut self.pcm);
            (mix.rate(), mix.silent_for(now))
        };
        let alpha = self.curtain.step(vis::wanted(silent, self.battery, &self.draw), passed);
        self.stage.set_alpha(alpha);
        let showing = alpha > 0.0 && self.stage.visible();
        let mut drawn = false;
        if showing {
            self.player.set_rate(rate, now)?;
            self.player.feed(&self.pcm);
            drawn = self.player.frame(now)?;
        }
        let interval = if showing { Duration::from_secs_f64(1.0 / f64::from(self.draw.fps.clamp(1, 240))) } else { IDLE };
        // Gleichmäßig weiter; nach einer Pause nicht aufholen.
        self.due = (self.due + interval).max(now);
        let status = Status {
            preset: self.player.preset().to_owned(),
            fps: if drawn { (self.player.fps() * 10.0).round() / 10.0 } else { 0.0 },
            showing: alpha > 0.0,
            presets: u32::try_from(self.player.presets()).unwrap_or(u32::MAX),
            error: None,
        };
        Ok(Turn { wait: self.due.saturating_duration_since(now), status: self.report(status, now) })
    }

    /// Meldet nur, was neu ist; die Bildrate allein höchstens einmal pro Sekunde.
    fn report(&mut self, status: Status, now: Instant) -> Option<Status> {
        let changed = match &self.sent {
            None => true,
            Some(old) => {
                (&old.preset, old.showing, old.presets) != (&status.preset, status.showing, status.presets)
                    || (old.fps != status.fps && now.saturating_duration_since(self.reported) >= REPORT)
            }
        };
        changed.then(|| {
            self.reported = now;
            self.sent = Some(status.clone());
            status
        })
    }

    pub fn stage(&self) -> &S {
        &self.stage
    }

    pub fn stage_mut(&mut self) -> &mut S {
        &mut self.stage
    }

    pub fn player(&self) -> &Player {
        &self.player
    }
}

/// Als Hilfsprogramm gestartet? Dann zeichnet dieser Prozess, bis VolMix ihn beendet, und
/// die Funktion liefert seinen Rückgabewert. Sonst `None`. Muss am Anfang von `main` stehen.
pub fn child_main() -> Option<i32> {
    std::env::args().any(|a| a == FLAG).then(run)
}

/// Ende ohne Fehler
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const EXIT_OK: i32 = 0;
/// Die Grafik ging nicht (mehr): VolMix versucht es später noch einmal.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const EXIT_GRAPHICS: i32 = 3;
/// Hier gibt es keinen Desktop zum Zeichnen.
#[cfg_attr(target_os = "macos", allow(dead_code))]
const EXIT_UNSUPPORTED: i32 = 4;

/// Schreibt das Protokoll des Hilfsprogramms auf die Fehlerausgabe; VolMix übernimmt die
/// Zeilen in sein eigenes Protokoll.
struct Stderr;

impl log::Log for Stderr {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        // Von der Grafik nur Warnungen: wgpu schreibt sonst bei jedem Start viele Zeilen.
        meta.level() <= if meta.target().starts_with("volmix") { log::Level::Info } else { log::Level::Warn }
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            let text: String = record.args().to_string().chars().map(|c| if c.is_control() { ' ' } else { c }).take(1000).collect();
            eprintln!("{} {text}", record.level());
        }
    }

    fn flush(&self) {}
}

/// Was die Eingabe des Hilfsprogramms liefert.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) enum Input {
    Command(Command),
    /// VolMix ist weg.
    Closed,
}

/// Liest die Befehle von VolMix in einem eigenen Thread.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn commands() -> std::sync::mpsc::Receiver<Input> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("volmix-visualizer-commands".into()).spawn(move || {
        let mut input = std::io::stdin().lock();
        while let Ok(Some(line)) = vis::read_line(&mut input) {
            if let Some(command) = Command::parse(&line)
                && tx.send(Input::Command(command)).is_err()
            {
                return;
            }
        }
        let _ = tx.send(Input::Closed);
    });
    if spawned.is_err() {
        log::error!("volmix-visualizer: cannot read commands");
    }
    rx
}

/// Schreibt eine Meldung für VolMix. `false`: VolMix liest nicht mehr.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn tell(status: &Status) -> bool {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    out.write_all(status.line().as_bytes()).and_then(|()| out.flush()).is_ok()
}

fn run() -> i32 {
    let _ = log::set_logger(&Stderr);
    log::set_max_level(log::LevelFilter::Info);
    #[cfg(target_os = "macos")]
    {
        crate::desktop::run()
    }
    #[cfg(not(target_os = "macos"))]
    {
        log::error!("volmix-visualizer: the desktop picture needs macOS");
        EXIT_UNSUPPORTED
    }
}

/// Die Schleife des Hilfsprogramms auf dem Mac: `pump` arbeitet die Ereignisse des Fensters
/// ab und wartet dabei die angegebene Zeit.
#[cfg(target_os = "macos")]
pub(crate) fn serve<S: Stage>(mut session: Session<S>, commands: &std::sync::mpsc::Receiver<Input>, mut pump: impl FnMut(&mut S, Duration)) -> i32 {
    use std::sync::mpsc::TryRecvError;
    loop {
        let now = Instant::now();
        loop {
            match commands.try_recv() {
                Ok(Input::Command(command)) => match session.command(command, now) {
                    Ok(true) => {}
                    Ok(false) => return EXIT_OK,
                    Err(e) => return failed(&e),
                },
                Ok(Input::Closed) | Err(TryRecvError::Disconnected) => return EXIT_OK,
                Err(TryRecvError::Empty) => break,
            }
        }
        match session.turn(now) {
            Ok(turn) => {
                if turn.status.as_ref().is_some_and(|s| !tell(s)) {
                    return EXIT_OK;
                }
                pump(session.stage_mut(), turn.wait);
            }
            Err(e) => return failed(&e),
        }
    }
}

/// Meldet VolMix, warum nichts mehr gezeichnet wird.
#[cfg(target_os = "macos")]
pub(crate) fn failed(why: &str) -> i32 {
    log::error!("volmix-visualizer: {why}");
    tell(&Status { error: Some(why.to_owned()), ..Status::default() });
    EXIT_GRAPHICS
}

/// Wartet auf die ersten Befehle von VolMix (Einstellungen und Quellen), damit das Fenster
/// gleich auf dem richtigen Bildschirm und mit den richtigen Presets beginnt. `None`:
/// VolMix ist schon wieder weg.
#[cfg(target_os = "macos")]
pub(crate) fn first_commands(commands: &std::sync::mpsc::Receiver<Input>) -> Option<(Draw, Sources)> {
    let until = Instant::now() + Duration::from_secs(2);
    let (mut draw, mut from) = (None, None);
    while draw.is_none() || from.is_none() {
        match commands.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Input::Command(Command::Draw(d))) => draw = Some(d),
            Ok(Input::Command(Command::Sources { collection, folders })) => from = Some(sources(collection, folders)),
            Ok(Input::Command(Command::Step { .. })) => {}
            Ok(Input::Command(Command::Quit) | Input::Closed) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
        }
    }
    Some((draw.unwrap_or_default(), from.unwrap_or_else(|| sources(None, Vec::new()))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::Gpu;
    use crate::testing::on_render_stack;
    use volmix_core::visfeed::MASTER;

    #[derive(Default)]
    struct FakeStage {
        alpha: f32,
        covered: bool,
        battery: bool,
        size: (u32, u32),
        placed: Vec<String>,
    }

    impl Stage for FakeStage {
        fn set_alpha(&mut self, alpha: f32) {
            self.alpha = alpha;
        }
        fn visible(&self) -> bool {
            !self.covered
        }
        fn place(&mut self, screen: &str) -> (u32, u32) {
            if self.placed.last().map(String::as_str) != Some(screen) {
                self.placed.push(screen.to_owned());
            }
            self.size
        }
        fn on_battery(&self) -> bool {
            self.battery
        }
    }

    fn session(t0: Instant) -> Option<(Session<FakeStage>, Arc<Mutex<Mix>>)> {
        let gpu = match Gpu::offscreen(320, 180) {
            Ok(gpu) => gpu,
            Err(e) => {
                // In den Abläufen auf GitHub muss gezeichnet werden (dort gibt es Vulkan in Software).
                assert!(std::env::var_os("VOLMIX_NEED_GPU").is_none(), "keine Grafik: {e}");
                eprintln!("übersprungen: {e}");
                return None;
            }
        };
        let draw = Draw::default();
        let player = Player::new(gpu, &sources(None, Vec::new()), draw.clone(), 48_000, t0).expect("player");
        let mix = Arc::new(Mutex::new(Mix::new(t0)));
        let stage = FakeStage { size: (320, 180), ..FakeStage::default() };
        Some((Session::new(stage, player, mix.clone(), draw, t0), mix))
    }

    fn sound(mix: &Mutex<Mix>, now: Instant) {
        let tone: Vec<f32> = (0..1600).flat_map(|i| [(i as f32 * 0.06).sin() * 0.5; 2]).collect();
        mix.lock().unwrap().push(MASTER, 48_000, &tone, now);
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn shows_while_sound_plays_and_hides_in_silence() {
        on_render_stack(|| {
            let t0 = Instant::now();
            let Some((mut s, mix)) = session(t0) else { return };
            // Erste Meldung: ein Preset ist gewählt, aber ohne Ton ist nichts zu sehen.
            let turn = s.turn(t0).expect("turn");
            let status = turn.status.expect("erste Meldung");
            assert!(!status.preset.is_empty());
            assert_eq!(status.presets as usize, crate::STARTER.len());
            assert!(!status.showing);
            // Frisch gestartet zeigt sich das Bild kurz, auch ohne Ton: So sieht man nach dem
            // Einschalten, dass es geht.
            let mut now = t0;
            let mut last = None;
            for _ in 0..10 {
                now += ms(100);
                last = s.turn(now).expect("turn").status.or(last);
            }
            assert_eq!(s.stage().alpha, 1.0);
            assert_eq!(last.as_ref().map(|l| l.showing), Some(true));
            // Stille: nach drei Sekunden blendet das Bild aus, dann wird nur noch gelauscht.
            for _ in 0..40 {
                now += ms(100);
                last = s.turn(now).expect("turn").status.or(last);
            }
            assert_eq!(s.stage().alpha, 0.0);
            assert_eq!(last.map(|l| l.showing), Some(false));
            // (Der Durchgang davor kam im Test zu spät und holt einmal sofort nach.)
            assert_eq!(s.turn(now).expect("turn"), Turn { wait: IDLE, status: None });
            assert_eq!(s.turn(now + IDLE).expect("turn"), Turn { wait: IDLE, status: None });
            // Ton: das Bild blendet ein und läuft mit 30 Bildern pro Sekunde.
            now += ms(200);
            let mut shown = None;
            for i in 0..45 {
                now += Duration::from_secs_f64(1.0 / 30.0);
                sound(&mix, now);
                let turn = s.turn(now).expect("turn");
                if i > 0 {
                    assert!(turn.wait <= ms(34), "{:?}", turn.wait);
                }
                shown = turn.status.or(shown);
            }
            assert_eq!(s.stage().alpha, 1.0);
            let shown = shown.expect("Meldung");
            assert!(shown.showing);
            assert!((shown.fps - 30.0).abs() < 1.0, "{}", shown.fps);
            let pixels = s.player().gpu().pixels().expect("pixels");
            assert!(pixels.chunks_exact(4).any(|p| p[0] > 8 || p[1] > 8 || p[2] > 8), "das Bild ist schwarz");
        });
    }

    #[test]
    fn battery_cover_and_commands() {
        on_render_stack(|| {
            let t0 = Instant::now();
            let Some((mut s, mix)) = session(t0) else { return };
            let mut now = t0;
            let play = |s: &mut Session<FakeStage>, now: &mut Instant, turns: u32| {
                let mut last = None;
                for _ in 0..turns {
                    *now += ms(50);
                    sound(&mix, *now);
                    last = s.turn(*now).expect("turn").status.or(last);
                }
                last
            };
            let status = play(&mut s, &mut now, 40);
            assert_eq!(s.stage().alpha, 1.0);
            assert_eq!(status.map(|st| st.fps.round()), Some(20.0));
            // Verdeckt: Es wird nicht gezeichnet (und keine Bildrate gemeldet), das Fenster bleibt.
            s.stage_mut().covered = true;
            let status = play(&mut s, &mut now, 30);
            assert_eq!(status.map(|st| (st.showing, st.fps)), Some((true, 0.0)));
            s.stage_mut().covered = false;
            // Akkubetrieb: Das wird alle zwei Sekunden bemerkt, dann blendet das Bild aus.
            s.stage_mut().battery = true;
            play(&mut s, &mut now, 60);
            assert_eq!(s.stage().alpha, 0.0);
            // „Auch im Akkubetrieb“ und ein anderer Bildschirm
            let draw = Draw { battery: true, screen: "Beamer".into(), fps: 60, ..Draw::default() };
            s.stage_mut().size = (640, 360);
            assert_eq!(s.command(Command::Draw(draw), now), Ok(true));
            assert_eq!(s.stage().placed.last().map(String::as_str), Some("Beamer"));
            assert_eq!(s.player().gpu().size(), (640, 360));
            play(&mut s, &mut now, 20);
            assert_eq!(s.stage().alpha, 1.0);
            // Weiter und zurück, neue Quellen, Ende
            let first = s.player().preset().to_owned();
            assert_eq!(s.command(Command::Step { dir: 1 }, now), Ok(true));
            assert_ne!(s.player().preset(), first);
            assert_eq!(s.command(Command::Step { dir: -1 }, now), Ok(true));
            assert_eq!(s.player().preset(), first);
            assert_eq!(s.command(Command::Sources { collection: Some("/nowhere/collection.zip".into()), folders: vec!["/nowhere".into()] }, now), Ok(true));
            assert_eq!(s.player().presets(), crate::STARTER.len());
            assert_eq!(s.command(Command::Quit, now), Ok(false));
        });
    }
}
