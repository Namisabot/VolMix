//! Der gemeinsame Tonweg für Plugins am Master („Ton“): sie wirken auf alles, was über
//! die Systemausgabe läuft.
//!
//! Ein Teil des Tons kommt direkt aus der Master-Umleitung (alle Apps, an denen VolMix
//! nichts ändert). Apps mit eigener Umleitung (leiser, stumm oder mit Plugins) spielen
//! schon über VolMix. Statt selbst auszugeben, reichen sie ihren fertigen Ton über einen
//! kleinen Ringspeicher ([`Feed`]) an die Master-Umleitung weiter. Dort wird alles
//! zusammengezählt und geht einmal durch die Plugins am Master.
//!
//! Im Audio-Thread wird nie gewartet und kein Speicher angefordert.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use crate::dsp::{self, ChanRef, Route};
use crate::fx::{MAX_BUFFER, SharedChain};

/// Platz pro App in Frames (gut 0,3 s bei 48 kHz). Zweierpotenz.
pub const CAPACITY: usize = 16_384;

/// Der Ton einer App auf dem Weg zum Master: ein Schreiber (die Umleitung der App), ein
/// Leser (die Master-Umleitung). Beide laufen im Takt desselben Ausgabegeräts.
pub struct Feed {
    /// Ein Frame pro Zelle: links in den oberen, rechts in den unteren 32 Bits.
    cells: Box<[AtomicU64]>,
    /// Geschriebene und gelesene Frames insgesamt.
    head: AtomicUsize,
    tail: AtomicUsize,
    /// Größe des letzten geschriebenen Stücks.
    block: AtomicUsize,
    /// Liest der Leser schon? Erst, wenn genug Vorrat da ist.
    primed: AtomicBool,
    /// Vom Mixer: Der Ton dieser App gehört zum Master.
    on: AtomicBool,
    /// Läuft die Master-Umleitung gerade wirklich?
    live: Arc<AtomicBool>,
}

impl fmt::Debug for Feed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Feed").field("on", &self.is_on()).field("waiting", &self.waiting()).finish()
    }
}

impl Feed {
    fn new(live: Arc<AtomicBool>) -> Self {
        Self {
            cells: (0..CAPACITY).map(|_| AtomicU64::new(0)).collect(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            block: AtomicUsize::new(0),
            primed: AtomicBool::new(false),
            on: AtomicBool::new(false),
            live,
        }
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    /// Frames, die auf den Master warten.
    pub fn waiting(&self) -> usize {
        self.head.load(Ordering::Acquire).wrapping_sub(self.tail.load(Ordering::Acquire))
    }

    /// Im Audio-Thread der App: Soll der Ton gerade zum Master statt direkt aufs Gerät?
    #[inline]
    pub fn active(&self) -> bool {
        self.is_on() && self.live.load(Ordering::Relaxed)
    }

    /// Im Audio-Thread der App: den fertigen Ton (die Kanäle `route` der Ausgabepuffer)
    /// an den Master weitergeben. `false`: kein Platz, weil der Master nicht liest. Dann
    /// muss die App selbst ausgeben, damit sie nicht verstummt.
    pub fn push<'a, I>(&self, outputs: I, route: Route) -> bool
    where
        I: IntoIterator<Item = (&'a [f32], usize)> + Clone,
    {
        let left = dsp::find_channel(outputs.clone(), route.out_l);
        let right = dsp::find_channel(outputs, route.out_r).or(left);
        let Some(left) = left else { return false };
        let frames = left.frames();
        let head = self.head.load(Ordering::Relaxed);
        let used = head.wrapping_sub(self.tail.load(Ordering::Acquire));
        if frames > CAPACITY - used.min(CAPACITY) {
            return false;
        }
        for f in 0..frames {
            let l = left.get(f).unwrap_or(0.0);
            let r = right.and_then(|c| c.get(f)).unwrap_or(l);
            let cell = u64::from(l.to_bits()) << 32 | u64::from(r.to_bits());
            self.cells[head.wrapping_add(f) % CAPACITY].store(cell, Ordering::Relaxed);
        }
        self.block.store(frames, Ordering::Relaxed);
        self.head.store(head.wrapping_add(frames), Ordering::Release);
        true
    }

    /// Im Audio-Thread des Masters: den Ton der App dazuzählen. Schreiber und Leser
    /// kommen abwechselnd, aber nicht genau gleichzeitig dran. Darum beginnt das Lesen
    /// erst mit einem Vorrat von je einem Stück; zu viel Vorrat (Verzögerung) fällt weg.
    fn add_to(&self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        let mut tail = self.tail.load(Ordering::Relaxed);
        let mut avail = self.head.load(Ordering::Acquire).wrapping_sub(tail);
        let want = n.saturating_add(self.block.load(Ordering::Relaxed)).min(CAPACITY / 2);
        if !self.primed.load(Ordering::Relaxed) {
            if avail == 0 || avail < want {
                return;
            }
            self.primed.store(true, Ordering::Relaxed);
        }
        if avail > want.saturating_mul(3) {
            tail = tail.wrapping_add(avail - want);
            avail = want;
        }
        let take = n.min(avail);
        for f in 0..take {
            let cell = self.cells[tail.wrapping_add(f) % CAPACITY].load(Ordering::Relaxed);
            left[f] += f32::from_bits((cell >> 32) as u32);
            right[f] += f32::from_bits(cell as u32);
        }
        if take < n {
            self.primed.store(false, Ordering::Relaxed); // leer: neuen Vorrat sammeln
        }
        self.tail.store(tail.wrapping_add(take), Ordering::Release);
    }

    /// Alles Wartende vergessen. Nur, während der Master nicht liest.
    fn clear(&self) {
        self.tail.store(self.head.load(Ordering::Acquire), Ordering::Release);
        self.primed.store(false, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Inner {
    feeds: Vec<Arc<Feed>>,
    left: Vec<f32>,
    right: Vec<f32>,
}

/// Sammelstelle am Master, geteilt zwischen Mixer und Audio-Thread.
#[derive(Default)]
pub struct Bus {
    live: Arc<AtomicBool>,
    inner: Mutex<Inner>,
}

impl fmt::Debug for Bus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Bus")
    }
}

impl Bus {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Neuer Weg zum Master für eine App (noch nicht angeschlossen).
    pub fn feed(&self) -> Arc<Feed> {
        Arc::new(Feed::new(self.live.clone()))
    }

    /// Diese Apps gehören jetzt zum Master, alle anderen nicht (mehr). Sperrt nur, wenn
    /// sich etwas ändert. Nicht im Audio-Thread.
    pub fn connect(&self, feeds: Vec<Arc<Feed>>) {
        let same = {
            let now = self.lock();
            now.feeds.len() == feeds.len() && now.feeds.iter().zip(&feeds).all(|(a, b)| Arc::ptr_eq(a, b))
        };
        if same {
            return;
        }
        let old = {
            let mut now = self.lock();
            for f in &feeds {
                if !now.feeds.iter().any(|x| Arc::ptr_eq(x, f)) {
                    f.clear();
                }
            }
            for f in &now.feeds {
                if !feeds.iter().any(|x| Arc::ptr_eq(x, f)) {
                    f.on.store(false, Ordering::Relaxed);
                }
            }
            for f in &feeds {
                f.on.store(true, Ordering::Relaxed);
            }
            std::mem::replace(&mut now.feeds, feeds)
        };
        drop(old); // außerhalb der Sperre
    }

    /// Zahl der angeschlossenen Apps.
    pub fn connected(&self) -> usize {
        self.lock().feeds.len()
    }

    /// Bevor eine Master-Umleitung startet: Speicher bereitstellen, alten Ton vergessen.
    pub fn prepare(&self) {
        let mut inner = self.lock();
        if inner.left.is_empty() {
            inner.left = vec![0.0; MAX_BUFFER];
            inner.right = vec![0.0; MAX_BUFFER];
        }
        for f in &inner.feeds {
            f.clear();
        }
    }

    /// Die Master-Umleitung steht (abgebaut oder pausiert): Apps geben wieder selbst aus.
    pub fn stopped(&self) {
        self.live.store(false, Ordering::Relaxed);
    }

    /// Hat die Master-Umleitung seit dem Start schon Ton verarbeitet?
    pub fn is_live(&self) -> bool {
        self.live.load(Ordering::Relaxed)
    }

    /// Im Audio-Thread der Master-Umleitung: ihren Eingang und alle angeschlossenen Apps
    /// zusammenzählen, durch die Plugins am Master schicken und ausgeben.
    pub fn render<'a, 'b, I, O>(&self, chain: &SharedChain, inputs: I, outputs: O, frames: usize, skip_in: usize, route: Route)
    where
        I: IntoIterator<Item = (&'a [f32], usize)> + Clone,
        O: IntoIterator<Item = (&'b mut [f32], usize)>,
    {
        self.live.store(true, Ordering::Relaxed);
        let mut guard = match self.inner.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                // Der Mixer schließt gerade eine App an: dieses eine Mal ohne die anderen.
                chain.render_all(inputs, outputs, skip_in, route, 1.0, 1.0);
                return;
            }
        };
        let Inner { feeds, left, right } = &mut *guard;
        let frames = frames.min(left.len()).min(right.len());
        let (left, right) = (&mut left[..frames], &mut right[..frames]);
        let (tap_l, tap_r) = dsp::tap_pair(inputs, skip_in);
        let sample = |c: Option<ChanRef>, f: usize| c.and_then(|c| c.get(f)).filter(|x| x.is_finite()).unwrap_or(0.0);
        for (f, (l, r)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
            *l = sample(tap_l, f);
            *r = sample(tap_r, f);
        }
        for feed in feeds.iter() {
            feed.add_to(left, right);
        }
        chain.render_all([(&*left, 1), (&*right, 1)], outputs, 0, route, 1.0, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ST: Route = Route { out_l: 0, out_r: 1 };

    /// Ein Stereo-Puffer durch den Master, Eingang überall `x`.
    fn render(bus: &Bus, frames: usize, x: f32) -> Vec<f32> {
        let input = vec![x; frames * 2];
        let mut out = vec![9.0; frames * 2];
        bus.render(&SharedChain::default(), [(&input[..], 2)], [(&mut out[..], 2)], frames, 0, ST);
        out
    }

    fn push(f: &Feed, frames: usize, l: f32, r: f32) -> bool {
        let data: Vec<f32> = (0..frames).flat_map(|_| [l, r]).collect();
        f.push([(&data[..], 2)], ST)
    }

    #[test]
    fn apps_are_added_to_the_rest() {
        let bus = Bus::default();
        let f = bus.feed();
        assert!(!f.active(), "Master läuft noch nicht");
        bus.prepare();
        bus.connect(vec![f.clone()]);
        assert!(f.is_on() && !f.active());
        // Ohne wartenden Ton kommt nur der Rest.
        assert_eq!(render(&bus, 4, 0.25), [0.25; 8]);
        assert!(bus.is_live() && f.active());
        // Ein Stück allein ist noch zu wenig Vorrat, zwei reichen.
        assert!(push(&f, 4, 0.5, -0.5));
        assert_eq!(render(&bus, 4, 0.25), [0.25; 8]);
        assert!(push(&f, 4, 0.5, -0.5));
        assert_eq!(render(&bus, 4, 0.25), [0.75, -0.25].repeat(4)[..]);
        // Danach geht es im Gleichtakt weiter, mit einem Stück Vorrat.
        for _ in 0..50 {
            assert!(push(&f, 4, 0.5, -0.5));
            assert_eq!(render(&bus, 4, 0.0), [0.5, -0.5].repeat(4)[..]);
            assert_eq!(f.waiting(), 4);
        }
    }

    #[test]
    fn different_buffer_sizes_leave_no_gaps() {
        for (write, read) in [(512, 128), (128, 512), (480, 512), (512, 512)] {
            let bus = Bus::default();
            let f = bus.feed();
            bus.prepare();
            bus.connect(vec![f.clone()]);
            let (mut written, mut done, mut gaps) = (0, 0, 0);
            while done < 48_000 {
                // Schreiber und Leser nach der Uhr des Geräts
                while written <= done {
                    assert!(push(&f, write, 1.0, 1.0));
                    written += write;
                }
                let out = render(&bus, read, 0.0);
                if done > 4 * (write + read) {
                    gaps += out.iter().filter(|x| **x != 1.0).count();
                }
                done += read;
            }
            assert_eq!(gaps, 0, "{write} geschrieben, {read} gelesen");
            assert!(f.waiting() <= 3 * (write + read), "Verzögerung wächst: {}", f.waiting());
        }
    }

    #[test]
    fn a_master_that_does_not_read_never_silences_an_app() {
        let bus = Bus::default();
        let f = bus.feed();
        bus.prepare();
        bus.connect(vec![f.clone()]);
        let mut n = 0;
        while push(&f, 512, 1.0, 1.0) {
            n += 512;
            assert!(n <= CAPACITY);
        }
        assert_eq!(n, CAPACITY);
        // Liest er wieder, fällt der alte Ton weg statt als Verzögerung zu bleiben.
        render(&bus, 512, 0.0);
        assert!(f.waiting() <= 1024, "{}", f.waiting());
        assert!(push(&f, 512, 1.0, 1.0));
        // Zu großes Stück oder Ausgabe ohne passenden Kanal: lieber direkt ausgeben.
        assert!(!push(&f, CAPACITY + 1, 1.0, 1.0));
        assert!(!f.push([(&[0.0f32; 4][..], 0)], ST));
        bus.stopped();
        assert!(!f.active());
    }

    #[test]
    fn disconnected_apps_play_on_their_own_and_start_fresh() {
        let bus = Bus::default();
        let (a, b) = (bus.feed(), bus.feed());
        bus.prepare();
        bus.connect(vec![a.clone(), b.clone()]);
        assert_eq!(bus.connected(), 2);
        render(&bus, 4, 0.0);
        push(&a, 64, 1.0, 1.0);
        bus.connect(vec![b.clone()]);
        assert!(!a.active() && b.active());
        // Wieder da: Der alte Ton ist vergessen.
        bus.connect(vec![a.clone(), b]);
        assert_eq!((a.active(), a.waiting()), (true, 0));
        // Dasselbe beim Neustart der Master-Umleitung.
        push(&a, 64, 1.0, 1.0);
        bus.prepare();
        assert_eq!(a.waiting(), 0);
        assert!(format!("{a:?} {bus:?}").contains("on: true"));
    }

    #[test]
    fn odd_buffers() {
        let bus = Bus::default();
        // Ohne `prepare` ist kein Platz da: Stille statt Absturz.
        assert_eq!(render(&bus, 4, 0.5), [0.0; 8]);
        bus.prepare();
        // Kein Eingang, kaputte Werte, ein Gerät mit nur einem Kanal
        let mut out = [9.0f32; 4];
        bus.render(&SharedChain::default(), [(&[f32::NAN, 0.5, 0.5, f32::INFINITY][..], 2)], [(&mut out[..], 1)], 4, 0, ST);
        assert_eq!(out, [0.0, 0.5, 0.0, 0.0]);
        let f = bus.feed();
        assert!(f.push([(&[0.5f32, 0.25][..], 1)], ST), "Mono für beide Seiten");
        assert_eq!(f.waiting(), 2);
        // Gerade gesperrt (der Mixer ändert etwas): nur der eigene Eingang.
        let hold = bus.lock();
        assert_eq!(render(&bus, 2, 0.5), [0.5; 4]);
        drop(hold);
    }
}
