//! Der Weg des Tons zum Visualizer.
//!
//! Das Hilfsprogramm, das zeichnet, hört an einem lokalen Socket zu. Dorthin schicken
//! VolMix (der Ton des ganzen Macs, Quelle [`MASTER`]) und jedes mitgelieferte
//! Visualizer-Plugin in der Kette einer App (eigene Quelle) kleine Pakete mit Stereo-Ton.
//! Schickt mindestens ein Plugin, zählt nur der Ton der Plugins, sonst der des ganzen Macs.
//!
//! Der Audio-Thread schreibt nur in einen [`Ring`] (ohne Warten, ohne
//! Speicher-Anforderung); ein eigener Thread ([`Feed`]) verschickt daraus die Pakete.
//! Läuft kein Visualizer, gehen die Pakete einfach verloren.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::dsp::ChanRef;

/// Quelle „Ton des ganzen Macs“. Plugins nehmen jede andere Zahl.
pub const MASTER: u32 = 0;
/// Quellen ab dieser Kennung gehören auch zum Ton des ganzen Macs: Apps, deren Ton VolMix
/// selbst ausgibt (leiser gestellt, mit Plugins, auf eigenem Gerät). Das Mithören am Mac
/// lässt sie aus, damit sie so ins Bild kommen, wie man sie hört. Kennungen darunter (außer
/// [`MASTER`]) sind Plugins.
pub const APP_PART: u32 = 0x8000_0000;

/// Gehört die Quelle zum Ton des ganzen Macs (und ist kein Plugin)?
pub fn is_master(source: u32) -> bool {
    source == MASTER || source >= APP_PART
}
/// So beginnt jedes Paket.
const MAGIC: [u8; 4] = *b"VMV1";
/// Kopf eines Pakets: Kennung, Quelle, Abtastrate, Zahl der Frames (je 4 Bytes).
pub const HEADER: usize = 16;
/// Höchstens so viele Stereo-Frames pro Paket. Damit bleibt ein Paket (1040 Bytes) unter
/// der Grenze von macOS für lokale Datagramme (2048 Bytes).
pub const MAX_FRAMES: usize = 128;
/// Größtes Paket in Bytes.
pub const MAX_PACKET: usize = HEADER + MAX_FRAMES * 8;
const MIN_RATE: u32 = 8_000;
const MAX_RATE: u32 = 384_000;
/// Lauter wird kein Sample weitergegeben.
const MAX_SAMPLE: f32 = 4.0;

/// Wo das Hilfsprogramm zuhört: im Cache-Ordner des Benutzers `home`. `None`, wenn der
/// Pfad für einen Socket zu lang wäre (macOS erlaubt 103 Bytes) oder `home` kein ganzer
/// Pfad ist.
pub fn socket_path(home: &str) -> Option<PathBuf> {
    let home = home.trim_end_matches('/');
    let path = format!("{home}/Library/Caches/VolMix/visualizer.sock");
    (home.starts_with('/') && path.len() <= 100 && !path.chars().any(char::is_control)).then(|| PathBuf::from(path))
}

/// Der Socket für den angemeldeten Benutzer (aus `HOME`). VolMix, das Hilfsprogramm und die
/// Plugins laufen mit derselben Umgebung und finden so denselben Ort.
pub fn default_socket() -> Option<PathBuf> {
    socket_path(std::env::var_os("HOME")?.to_str()?)
}

/// Packt Stereo-Ton (links, rechts, links, …) in `out`. Was über [`MAX_FRAMES`] hinausgeht
/// oder kein ganzes Frame ist, bleibt weg.
pub fn encode(source: u32, rate: u32, stereo: &[f32], out: &mut Vec<u8>) {
    let frames = (stereo.len() / 2).min(MAX_FRAMES);
    out.clear();
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&source.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(frames as u32).to_le_bytes());
    for s in &stereo[..frames * 2] {
        out.extend_from_slice(&s.to_le_bytes());
    }
}

/// Liest ein Paket: Quelle und Abtastrate, der Ton landet in `samples` (vorher geleert).
/// Pakete kommen von außen, darum zählt nur, was genau passt; kaputte Werte werden still.
pub fn decode(packet: &[u8], samples: &mut Vec<f32>) -> Option<(u32, u32)> {
    samples.clear();
    if packet.len() < HEADER || packet[..4] != MAGIC {
        return None;
    }
    let word = |at: usize| u32::from_le_bytes([packet[at], packet[at + 1], packet[at + 2], packet[at + 3]]);
    let (source, rate, frames) = (word(4), word(8), word(12) as usize);
    if frames > MAX_FRAMES || packet.len() != HEADER + frames * 8 || !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return None;
    }
    samples.extend(packet[HEADER..].chunks_exact(4).map(|b| {
        let s = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        if s.is_finite() { s.clamp(-MAX_SAMPLE, MAX_SAMPLE) } else { 0.0 }
    }));
    Some((source, rate))
}

/// Zwischenspeicher für Stereo-Ton zwischen genau einem schreibenden Thread (Audio) und
/// genau einem lesenden. Schreiben wartet nie und fordert keinen Speicher an; ist er voll,
/// geht der neue Ton verloren.
pub struct Ring {
    /// Samples als f32-Bits, abwechselnd links und rechts
    buf: Box<[AtomicU32]>,
    /// So viele Samples wurden insgesamt geschrieben bzw. gelesen (läuft über, das ist gewollt).
    written: AtomicUsize,
    read: AtomicUsize,
}

impl Ring {
    /// Ein Ring in der Größe, die ein [`Feed`] nutzt.
    pub fn for_feed() -> Self {
        Self::new(RING_FRAMES)
    }

    /// Platz für mindestens `frames` Stereo-Frames.
    pub fn new(frames: usize) -> Self {
        let len = (frames.max(1) * 2).next_power_of_two();
        Self { buf: (0..len).map(|_| AtomicU32::new(0)).collect(), written: AtomicUsize::new(0), read: AtomicUsize::new(0) }
    }

    fn free(&self, written: usize) -> usize {
        self.buf.len() - written.wrapping_sub(self.read.load(Ordering::Acquire))
    }

    /// Schreibt die Frames aus `left` und `right` (so viele, wie beide haben). Gibt zurück,
    /// wie viele Frames Platz hatten.
    pub fn write(&self, left: &[f32], right: &[f32]) -> usize {
        let written = self.written.load(Ordering::Relaxed);
        let frames = left.len().min(right.len()).min(self.free(written) / 2);
        let mask = self.buf.len() - 1;
        for i in 0..frames {
            let at = written.wrapping_add(i * 2);
            self.buf[at & mask].store(left[i].to_bits(), Ordering::Relaxed);
            self.buf[at.wrapping_add(1) & mask].store(right[i].to_bits(), Ordering::Relaxed);
        }
        self.written.store(written.wrapping_add(frames * 2), Ordering::Release);
        frames
    }

    /// Wie [`Self::write`], für zwei Kanäle aus den Puffern von Core Audio. Fehlt der rechte,
    /// steht der linke auf beiden Seiten; fehlt auch der, passiert nichts.
    pub fn write_pair(&self, left: Option<ChanRef>, right: Option<ChanRef>) -> usize {
        let Some(left) = left else { return 0 };
        let right = right.unwrap_or(left);
        let written = self.written.load(Ordering::Relaxed);
        let frames = left.frames().min(right.frames()).min(self.free(written) / 2);
        let mask = self.buf.len() - 1;
        for i in 0..frames {
            let at = written.wrapping_add(i * 2);
            self.buf[at & mask].store(left.get(i).unwrap_or(0.0).to_bits(), Ordering::Relaxed);
            self.buf[at.wrapping_add(1) & mask].store(right.get(i).unwrap_or(0.0).to_bits(), Ordering::Relaxed);
        }
        self.written.store(written.wrapping_add(frames * 2), Ordering::Release);
        frames
    }

    /// Wie [`Self::write`], für Ton, der schon abwechselnd links und rechts steht.
    pub fn write_stereo(&self, stereo: &[f32]) -> usize {
        let written = self.written.load(Ordering::Relaxed);
        let frames = (stereo.len() / 2).min(self.free(written) / 2);
        let mask = self.buf.len() - 1;
        for (i, s) in stereo[..frames * 2].iter().enumerate() {
            self.buf[written.wrapping_add(i) & mask].store(s.to_bits(), Ordering::Relaxed);
        }
        self.written.store(written.wrapping_add(frames * 2), Ordering::Release);
        frames
    }

    /// Hängt höchstens `max_frames` Frames an `out` an und gibt ihre Zahl zurück.
    pub fn read(&self, out: &mut Vec<f32>, max_frames: usize) -> usize {
        let read = self.read.load(Ordering::Relaxed);
        let ready = self.written.load(Ordering::Acquire).wrapping_sub(read);
        let frames = (ready / 2).min(max_frames);
        let mask = self.buf.len() - 1;
        out.extend((0..frames * 2).map(|i| f32::from_bits(self.buf[read.wrapping_add(i) & mask].load(Ordering::Relaxed))));
        self.read.store(read.wrapping_add(frames * 2), Ordering::Release);
        frames
    }
}

/// So oft sieht der sendende Thread nach neuem Ton.
const POLL: Duration = Duration::from_millis(4);
/// So lange ruht er, wenn niemand zuhört.
const NOBODY: Duration = Duration::from_millis(250);
/// Platz im Ring: eine halbe Sekunde bei 48 kHz.
const RING_FRAMES: usize = 24_000;

/// Verschickt den Ton einer Quelle an den Visualizer. Der Audio-Thread schreibt in
/// [`Feed::ring`]; beim Verwerfen endet der sendende Thread.
#[cfg(unix)]
pub struct Feed {
    ring: Arc<Ring>,
    rate: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl Feed {
    /// Startet den sendenden Thread für die Quelle `source`; die Pakete gehen an den Socket
    /// `to` (siehe [`socket_path`]).
    pub fn start(source: u32, rate: u32, to: PathBuf) -> std::io::Result<Self> {
        Self::with_ring(source, rate, to, Arc::new(Ring::new(RING_FRAMES)))
    }

    /// Wie [`Self::start`], mit einem Ring, den es schon gibt (siehe [`Ring::for_feed`]).
    /// Was noch darin liegt, ist alt und wird verworfen.
    pub fn with_ring(source: u32, rate: u32, to: PathBuf, ring: Arc<Ring>) -> std::io::Result<Self> {
        let socket = std::os::unix::net::UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        let rate = Arc::new(AtomicU32::new(rate));
        let stop = Arc::new(AtomicBool::new(false));
        let (r, hz, end) = (ring.clone(), rate.clone(), stop.clone());
        let thread = std::thread::Builder::new().name("volmix-visualizer-feed".into()).spawn(move || {
            let mut samples = Vec::with_capacity(MAX_FRAMES * 2);
            let mut packet = Vec::with_capacity(MAX_PACKET);
            while r.read(&mut samples, MAX_FRAMES) > 0 {
                samples.clear();
            }
            while !end.load(Ordering::Relaxed) {
                samples.clear();
                if r.read(&mut samples, MAX_FRAMES) == 0 {
                    std::thread::sleep(POLL);
                    continue;
                }
                encode(source, hz.load(Ordering::Relaxed), &samples, &mut packet);
                match socket.send_to(&packet, &to) {
                    Ok(_) => {}
                    // Der Visualizer kommt gerade nicht nach: dieses Paket fällt weg.
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.raw_os_error() == Some(libc::ENOBUFS) => {}
                    // Niemand hört zu: alten Ton verwerfen und später wieder versuchen.
                    Err(_) => {
                        while r.read(&mut samples, MAX_FRAMES) > 0 {
                            samples.clear();
                        }
                        let until = Instant::now() + NOBODY;
                        while Instant::now() < until && !end.load(Ordering::Relaxed) {
                            std::thread::sleep(POLL);
                            samples.clear();
                            while r.read(&mut samples, MAX_FRAMES) > 0 {
                                samples.clear();
                            }
                        }
                    }
                }
            }
        })?;
        Ok(Self { ring, rate, stop, thread: Some(thread) })
    }

    /// Hier hinein schreibt der Audio-Thread.
    pub fn ring(&self) -> Arc<Ring> {
        self.ring.clone()
    }

    /// Neue Abtastrate (das Gerät hat gewechselt).
    pub fn set_rate(&self, rate: u32) {
        self.rate.store(rate, Ordering::Relaxed);
    }
}

#[cfg(unix)]
impl Drop for Feed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Hört am Socket auf den Ton aller Quellen und legt ihn in eine [`Mix`]. Beim Verwerfen
/// endet der hörende Thread, und der Socket verschwindet.
#[cfg(unix)]
pub struct Listener {
    at: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl Listener {
    /// Legt den Socket `at` an (siehe [`socket_path`]) und hört zu. Ein Socket aus einem
    /// früheren Lauf wird ersetzt; liegt dort etwas anderes, ist das ein Fehler.
    pub fn start(at: &std::path::Path, mix: Arc<std::sync::Mutex<Mix>>) -> std::io::Result<Self> {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        if let Some(dir) = at.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if std::fs::symlink_metadata(at).is_ok_and(|m| m.file_type().is_socket()) {
            std::fs::remove_file(at)?;
        }
        let socket = std::os::unix::net::UnixDatagram::bind(at)?;
        // Nur der eigene Benutzer schickt Ton.
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o600))?;
        socket.set_read_timeout(Some(NOBODY))?;
        let stop = Arc::new(AtomicBool::new(false));
        let end = stop.clone();
        let thread = std::thread::Builder::new().name("volmix-visualizer-listen".into()).spawn(move || {
            let mut packet = [0u8; MAX_PACKET + 1];
            let mut samples = Vec::with_capacity(MAX_FRAMES * 2);
            while !end.load(Ordering::Relaxed) {
                match socket.recv(&mut packet) {
                    Ok(len) => {
                        if let Some((source, rate)) = decode(&packet[..len], &mut samples) {
                            mix.lock().unwrap_or_else(|e| e.into_inner()).push(source, rate, &samples, Instant::now());
                        }
                    }
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
                    // Der Socket ist kaputt: nicht im Kreis drehen.
                    Err(_) => std::thread::sleep(NOBODY),
                }
            }
        })?;
        Ok(Self { at: at.to_path_buf(), stop, thread: Some(thread) })
    }
}

#[cfg(unix)]
impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = std::fs::remove_file(&self.at);
    }
}

/// So lange nach ihrem letzten Paket zählt eine Quelle noch als „schickt gerade“.
pub const ACTIVE: Duration = Duration::from_millis(300);
/// Quellen, von denen so lange nichts kam, werden vergessen.
const FORGET: Duration = Duration::from_secs(5);
/// Höchstens so viele Quellen (so viele Plugins laufen nie gleichzeitig).
const MAX_SOURCES: usize = 64;
/// Höchstens so viel Ton wartet pro Quelle (Samples): gut eine Sekunde bei 48 kHz Stereo,
/// genug für die längste Bildverzögerung.
const MAX_WAITING: usize = 2 * 48_000 * 5 / 4;
/// Leiser als das gilt als Stille (etwa −80 dB).
const QUIET: f32 = 1e-4;

struct Source {
    id: u32,
    rate: u32,
    /// Wann das letzte Paket kam
    seen: Instant,
    /// Ton, der noch nicht gezeigt wurde, mit seiner Ankunftszeit
    waiting: VecDeque<(Instant, Vec<f32>)>,
    samples: usize,
}

/// Sammelt die Pakete aller Quellen und gibt den Ton heraus, den das Bild zeigen soll: den
/// der Plugins, wenn gerade welche schicken, sonst den des ganzen Macs; auf Wunsch um die
/// Bildverzögerung später.
pub struct Mix {
    sources: Vec<Source>,
    /// Wann zuletzt Ton zu hören war (oder wann das Zuhören begann)
    sound: Instant,
    rate: u32,
}

impl Mix {
    pub fn new(now: Instant) -> Self {
        Self { sources: Vec::new(), sound: now, rate: 48_000 }
    }

    /// Ein Paket der Quelle `source` ist angekommen.
    pub fn push(&mut self, source: u32, rate: u32, stereo: &[f32], now: Instant) {
        let at = match self.sources.iter().position(|s| s.id == source) {
            Some(at) => at,
            None if self.sources.len() < MAX_SOURCES => {
                self.sources.push(Source { id: source, rate, seen: now, waiting: VecDeque::new(), samples: 0 });
                self.sources.len() - 1
            }
            None => return,
        };
        let s = &mut self.sources[at];
        s.seen = now;
        s.rate = rate;
        s.samples += stereo.len();
        s.waiting.push_back((now, stereo.to_vec()));
        while s.samples > MAX_WAITING {
            match s.waiting.pop_front() {
                Some((_, old)) => s.samples -= old.len(),
                None => break,
            }
        }
    }

    /// Schickt gerade mindestens ein Plugin?
    fn apps_active(&self, now: Instant) -> bool {
        self.sources.iter().any(|s| !is_master(s.id) && now.saturating_duration_since(s.seen) < ACTIVE)
    }

    /// Hängt den Ton an `out` an, der jetzt dran ist (angekommen vor mindestens `delay`),
    /// abwechselnd links und rechts. Mehrere Plugins werden zusammengezählt.
    pub fn take(&mut self, now: Instant, delay: Duration, out: &mut Vec<f32>) {
        self.sources.retain(|s| now.saturating_duration_since(s.seen) < FORGET);
        let apps = self.apps_active(now);
        let start = out.len();
        for s in &mut self.sources {
            let chosen = !is_master(s.id) == apps;
            let mut due = Vec::new();
            while let Some((at, _)) = s.waiting.front() {
                if now.saturating_duration_since(*at) < delay {
                    break;
                }
                let (_, chunk) = s.waiting.pop_front().unwrap_or((now, Vec::new()));
                s.samples -= chunk.len();
                if chosen {
                    due.extend_from_slice(&chunk);
                }
            }
            if due.is_empty() {
                continue;
            }
            self.rate = s.rate;
            // Am Ende ausrichten: das Neueste aller Quellen liegt übereinander.
            let have = out.len() - start;
            if due.len() > have {
                let missing = due.len() - have;
                out.splice(start..start, std::iter::repeat_n(0.0, missing));
            }
            let offset = out.len() - due.len();
            for (o, d) in out[offset..].iter_mut().zip(&due) {
                *o = (*o + d).clamp(-MAX_SAMPLE, MAX_SAMPLE);
            }
        }
        if out[start..].iter().any(|s| s.abs() > QUIET) {
            self.sound = now;
        }
    }

    /// Abtastrate des zuletzt herausgegebenen Tons.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Wie lange schon Stille ist (oder gar kein Ton ankommt).
    pub fn silent_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.sound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn where_the_helper_listens() {
        assert_eq!(socket_path("/Users/me/"), Some(PathBuf::from("/Users/me/Library/Caches/VolMix/visualizer.sock")));
        if let Some(home) = std::env::var_os("HOME").and_then(|h| h.into_string().ok()) {
            assert_eq!(default_socket(), socket_path(&home));
        }
        assert_eq!(socket_path("Users/me"), None);
        assert_eq!(socket_path(""), None);
        assert_eq!(socket_path(&format!("/{}", "x".repeat(80))), None, "zu lang für einen Socket");
        assert_eq!(socket_path("/a\nb"), None);
    }

    #[test]
    fn packets_round_trip() {
        let stereo: Vec<f32> = (0..64).map(|i| i as f32 / 64.0 - 0.5).collect();
        let mut packet = Vec::new();
        encode(7, 44_100, &stereo, &mut packet);
        assert_eq!(packet.len(), HEADER + 32 * 8);
        let mut back = vec![9.0];
        assert_eq!(decode(&packet, &mut back), Some((7, 44_100)));
        assert_eq!(back, stereo);
        // Zu viel und halbe Frames bleiben weg.
        let long = vec![0.25; MAX_FRAMES * 2 + 7];
        encode(MASTER, 48_000, &long, &mut packet);
        assert_eq!(packet.len(), MAX_PACKET);
        assert_eq!(decode(&packet, &mut back), Some((MASTER, 48_000)));
        assert_eq!(back.len(), MAX_FRAMES * 2);
        encode(1, 48_000, &[0.5, 0.5, 0.5], &mut packet);
        assert_eq!(decode(&packet, &mut back), Some((1, 48_000)));
        assert_eq!(back, [0.5, 0.5]);
        encode(1, 48_000, &[], &mut packet);
        assert_eq!(decode(&packet, &mut back), Some((1, 48_000)));
        assert!(back.is_empty());
    }

    #[test]
    fn broken_packets_are_ignored() {
        let mut good = Vec::new();
        encode(1, 48_000, &[0.1, 0.2], &mut good);
        let mut out = Vec::new();
        assert!(decode(&good, &mut out).is_some());
        let mut bad = good.clone();
        bad[0] = b'X';
        assert_eq!(decode(&bad, &mut out), None);
        assert_eq!(decode(&good[..HEADER - 1], &mut out), None);
        assert_eq!(decode(&good[..good.len() - 1], &mut out), None, "abgeschnitten");
        let mut long = good.clone();
        long.push(0);
        assert_eq!(decode(&long, &mut out), None);
        // Zahl der Frames gelogen
        let mut lie = good.clone();
        lie[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode(&lie, &mut out), None);
        // Unsinnige Abtastrate
        for rate in [0u32, 7_999, 384_001, u32::MAX] {
            let mut p = good.clone();
            p[8..12].copy_from_slice(&rate.to_le_bytes());
            assert_eq!(decode(&p, &mut out), None, "{rate}");
        }
        assert!(out.is_empty());
        // Kaputte Samples werden still, zu laute begrenzt.
        encode(1, 48_000, &[f32::NAN, f32::INFINITY, 100.0, -100.0], &mut good);
        assert!(decode(&good, &mut out).is_some());
        assert_eq!(out, [0.0, 0.0, MAX_SAMPLE, -MAX_SAMPLE]);
    }

    #[test]
    fn ring_keeps_order_and_drops_when_full() {
        let ring = Ring::new(4); // Platz für 4 Frames
        let mut out = Vec::new();
        assert_eq!(ring.read(&mut out, 10), 0);
        assert_eq!(ring.write(&[1.0, 2.0, 3.0], &[-1.0, -2.0, -3.0]), 3);
        assert_eq!(ring.read(&mut out, 2), 2);
        assert_eq!(out, [1.0, -1.0, 2.0, -2.0]);
        // Über das Ende hinweg, und mehr als Platz ist
        assert_eq!(ring.write_stereo(&[4.0, -4.0, 5.0, -5.0, 6.0, -6.0, 7.0, -7.0, 8.0]), 3);
        assert_eq!(ring.write(&[9.0], &[-9.0]), 0, "voll");
        out.clear();
        assert_eq!(ring.read(&mut out, 10), 4);
        assert_eq!(out, [3.0, -3.0, 4.0, -4.0, 5.0, -5.0, 6.0, -6.0]);
        // Ungleich lange Seiten: so viele Frames, wie beide haben
        assert_eq!(ring.write(&[1.0, 2.0], &[1.0]), 1);
        assert_eq!(Ring::new(0).write(&[1.0], &[1.0]), 1);
    }

    #[test]
    fn ring_between_two_threads() {
        let ring = Arc::new(Ring::new(256));
        let writer = ring.clone();
        let total = 20_000usize;
        let t = std::thread::spawn(move || {
            let mut next = 0usize;
            while next < total {
                let n = (total - next).min(50);
                let block: Vec<f32> = (next..next + n).map(|i| i as f32).collect();
                next += writer.write(&block, &block);
                std::thread::yield_now();
            }
        });
        let mut got = Vec::new();
        while got.len() < total * 2 {
            if ring.read(&mut got, 64) == 0 {
                std::thread::yield_now();
            }
        }
        t.join().unwrap();
        assert!(got.chunks(2).enumerate().all(|(i, f)| f[0] == i as f32 && f[1] == i as f32));
    }

    #[cfg(unix)]
    #[test]
    fn feed_sends_packets_to_the_socket() {
        let dir = std::env::temp_dir().join(format!("volmix-visfeed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("v.sock");
        let _ = std::fs::remove_file(&path);
        // Erst hört niemand zu: der Ton geht verloren, nichts hängt.
        let feed = Feed::start(5, 44_100, path.clone()).unwrap();
        let ring = feed.ring();
        ring.write(&[0.5; 300], &[0.5; 300]);
        std::thread::sleep(ms(30));
        let listener = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        listener.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        feed.set_rate(48_000);
        let (mut buf, mut samples, mut got) = (vec![0u8; MAX_PACKET + 1], Vec::new(), Vec::new());
        let end = Instant::now() + Duration::from_secs(10);
        let mut sent = false;
        while got.len() < 400 && Instant::now() < end {
            // Nach der Pause des Threads kommt neuer Ton an.
            if !sent || got.is_empty() {
                let left: Vec<f32> = (0..200).map(|i| i as f32 / 1000.0).collect();
                sent = ring.write(&left, &left) > 0 || sent;
            }
            listener.set_read_timeout(Some(ms(400))).unwrap();
            if let Ok(n) = listener.recv(&mut buf)
                && let Some((source, rate)) = decode(&buf[..n], &mut samples)
            {
                assert_eq!((source, rate), (5, 48_000));
                // Nur der neue Ton zählt (der alte war 0,5).
                got.extend(samples.iter().copied().filter(|s| *s != 0.5));
            }
        }
        assert!(got.len() >= 400, "angekommen: {}", got.len());
        assert_eq!(&got[..6], [0.0, 0.0, 0.001, 0.001, 0.002, 0.002]);
        drop(feed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn listener_puts_the_sound_of_a_feed_into_the_mix() {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        let dir = std::env::temp_dir().join(format!("volmix-vislisten-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("deeper").join("v.sock");
        let mix = Arc::new(std::sync::Mutex::new(Mix::new(Instant::now())));
        // Der Ordner entsteht; ein Socket aus einem früheren Lauf wird ersetzt.
        drop(Listener::start(&path, mix.clone()).unwrap());
        assert!(!path.exists(), "der Socket verschwindet mit dem Zuhörer");
        let stale = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        let listener = Listener::start(&path, mix.clone()).unwrap();
        drop(stale);
        let meta = std::fs::metadata(&path).unwrap();
        assert!(meta.file_type().is_socket());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);

        let feed = Feed::start(MASTER, 44_100, path.clone()).unwrap();
        // Unsinn von anderen stört nicht.
        let other = std::os::unix::net::UnixDatagram::unbound().unwrap();
        other.send_to(b"hello", &path).unwrap();
        let ring = feed.ring();
        let mut got = Vec::new();
        let end = Instant::now() + Duration::from_secs(10);
        while got.len() < 600 && Instant::now() < end {
            ring.write(&[0.25; 100], &[-0.25; 100]);
            std::thread::sleep(ms(20));
            mix.lock().unwrap().take(Instant::now(), Duration::ZERO, &mut got);
        }
        assert!(got.len() >= 600, "angekommen: {}", got.len());
        assert_eq!(&got[..4], [0.25, -0.25, 0.25, -0.25]);
        assert_eq!(mix.lock().unwrap().rate(), 44_100);
        drop(feed);
        drop(listener);
        assert!(!path.exists());
        // Liegt am Ort des Sockets etwas anderes, bleibt es liegen.
        std::fs::write(&path, b"keep").unwrap();
        assert!(Listener::start(&path, mix).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_whole_mac_drives_the_picture_without_plugins() {
        let t0 = Instant::now();
        let mut mix = Mix::new(t0);
        let mut out = Vec::new();
        mix.take(t0, Duration::ZERO, &mut out);
        assert!(out.is_empty());
        mix.push(MASTER, 44_100, &[0.5, -0.5, 0.25, -0.25], t0);
        mix.push(MASTER, 44_100, &[0.1, -0.1], t0 + ms(3));
        mix.take(t0 + ms(5), Duration::ZERO, &mut out);
        assert_eq!(out, [0.5, -0.5, 0.25, -0.25, 0.1, -0.1]);
        assert_eq!(mix.rate(), 44_100);
        out.clear();
        mix.take(t0 + ms(6), Duration::ZERO, &mut out);
        assert!(out.is_empty(), "nichts doppelt");
    }

    #[test]
    fn plugins_take_over_while_they_send() {
        let t0 = Instant::now();
        let mut mix = Mix::new(t0);
        let mut out = Vec::new();
        mix.push(MASTER, 48_000, &[0.9, 0.9], t0);
        mix.push(11, 48_000, &[0.2, 0.2, 0.2, 0.2], t0);
        mix.push(12, 96_000, &[0.1, 0.1], t0);
        mix.take(t0 + ms(1), Duration::ZERO, &mut out);
        // Nur die Plugins, am Ende ausgerichtet zusammengezählt
        assert_eq!(out.len(), 4);
        assert!((out[0] - 0.2).abs() < 1e-6 && (out[2] - 0.3).abs() < 1e-6 && (out[3] - 0.3).abs() < 1e-6, "{out:?}");
        // Der Ton des ganzen Macs von vorhin ist weg, nicht aufgestaut.
        out.clear();
        mix.push(MASTER, 48_000, &[0.7, 0.7], t0 + ms(100));
        mix.take(t0 + ms(101), Duration::ZERO, &mut out);
        assert!(out.is_empty(), "Plugins schickten eben noch: {out:?}");
        // Schweigen die Plugins, zählt wieder der ganze Mac.
        mix.push(MASTER, 48_000, &[0.6, 0.6], t0 + ms(400));
        mix.take(t0 + ms(401), Duration::ZERO, &mut out);
        assert_eq!(out, [0.6, 0.6]);
        assert_eq!(mix.rate(), 48_000);
        // Eine kürzere Quelle nach einer längeren: vorne wird aufgefüllt.
        out.clear();
        mix.push(21, 48_000, &[0.1, 0.1], t0 + ms(500));
        mix.push(22, 48_000, &[0.2, 0.2, 0.3, 0.3], t0 + ms(500));
        mix.take(t0 + ms(501), Duration::ZERO, &mut out);
        assert_eq!(out.len(), 4);
        assert!((out[0] - 0.2).abs() < 1e-6 && (out[3] - 0.4).abs() < 1e-6, "{out:?}");
    }

    #[test]
    fn apps_that_volmix_plays_itself_belong_to_the_whole_mac() {
        assert!(is_master(MASTER) && is_master(APP_PART) && is_master(u32::MAX));
        assert!(!is_master(1) && !is_master(APP_PART - 1));
        let t0 = Instant::now();
        let mut mix = Mix::new(t0);
        let mut out = Vec::new();
        // Das Mithören am Mac und eine leiser gestellte App: zusammengezählt.
        mix.push(MASTER, 48_000, &[0.25, 0.25, 0.5, 0.5], t0);
        mix.push(APP_PART | 3, 48_000, &[0.125, -0.125], t0);
        mix.take(t0 + ms(1), Duration::ZERO, &mut out);
        assert_eq!(out, [0.25, 0.25, 0.625, 0.375]);
        // Hängt das Plugin an einer App, zählt nur sie.
        out.clear();
        mix.push(MASTER, 48_000, &[0.25, 0.25], t0 + ms(10));
        mix.push(APP_PART | 3, 48_000, &[0.125, 0.125], t0 + ms(10));
        mix.push(7, 48_000, &[0.75, 0.75], t0 + ms(10));
        mix.take(t0 + ms(11), Duration::ZERO, &mut out);
        assert_eq!(out, [0.75, 0.75]);
    }

    #[test]
    fn ring_takes_channels_of_device_buffers() {
        let ring = Ring::for_feed();
        // Ein Puffer mit vier verschachtelten Kanälen: Kanal 2 links, Kanal 3 rechts.
        let data = [0.0, 0.0, 0.1, -0.1, 0.0, 0.0, 0.2, -0.2, 0.0, 0.0, 0.3, -0.3];
        let (left, right) = (ChanRef::new(&data, 4, 2), ChanRef::new(&data, 4, 3));
        assert_eq!(ring.write_pair(left, right), 3);
        // Nur ein Kanal: auf beide Seiten. Keiner: nichts.
        assert_eq!(ring.write_pair(left, None), 3);
        assert_eq!(ring.write_pair(None, right), 0);
        let mut out = Vec::new();
        assert_eq!(ring.read(&mut out, 100), 6);
        assert_eq!(out, [0.1, -0.1, 0.2, -0.2, 0.3, -0.3, 0.1, 0.1, 0.2, 0.2, 0.3, 0.3]);
        // Voll: was nicht passt, bleibt weg.
        let small = Ring::new(2);
        assert_eq!(small.write_pair(left, right), 2);
        assert_eq!(small.write_pair(left, right), 0);
    }

    #[test]
    fn the_picture_waits_for_the_sound() {
        let t0 = Instant::now();
        let mut mix = Mix::new(t0);
        let mut out = Vec::new();
        mix.push(MASTER, 48_000, &[0.5, 0.5], t0);
        mix.push(MASTER, 48_000, &[0.4, 0.4], t0 + ms(100));
        mix.take(t0 + ms(150), ms(200), &mut out);
        assert!(out.is_empty());
        mix.take(t0 + ms(200), ms(200), &mut out);
        assert_eq!(out, [0.5, 0.5]);
        mix.take(t0 + ms(300), ms(200), &mut out);
        assert_eq!(out, [0.5, 0.5, 0.4, 0.4], "angehängt");
    }

    #[test]
    fn silence_and_forgotten_sources() {
        let t0 = Instant::now();
        let mut mix = Mix::new(t0);
        let mut out = Vec::new();
        assert_eq!(mix.silent_for(t0 + ms(700)), ms(700));
        mix.push(MASTER, 48_000, &[0.0, 0.00001], t0 + ms(800));
        mix.take(t0 + ms(800), Duration::ZERO, &mut out);
        assert_eq!(mix.silent_for(t0 + ms(900)), ms(900), "zu leise zählt nicht");
        mix.push(MASTER, 48_000, &[0.0, 0.3], t0 + ms(1000));
        mix.take(t0 + ms(1000), Duration::ZERO, &mut out);
        assert_eq!(mix.silent_for(t0 + ms(1250)), ms(250));
        // Wer lange nichts schickt, wird vergessen; zu viele Quellen kommen nicht hinein.
        for id in 1..=(MAX_SOURCES as u32 + 10) {
            mix.push(id, 48_000, &[0.1, 0.1], t0 + ms(1300));
        }
        assert_eq!(mix.sources.len(), MAX_SOURCES);
        mix.take(t0 + ms(1300) + FORGET, Duration::ZERO, &mut out);
        assert!(mix.sources.is_empty());
        // Staut sich Ton (niemand holt ihn ab), fällt der älteste weg.
        for i in 0..2000u64 {
            mix.push(MASTER, 48_000, &[0.1; MAX_FRAMES * 2], t0 + ms(7000 + i));
        }
        assert!(mix.sources[0].samples <= MAX_WAITING);
        let waiting: usize = mix.sources[0].waiting.iter().map(|(_, c)| c.len()).sum();
        assert_eq!(waiting, mix.sources[0].samples);
    }
}
