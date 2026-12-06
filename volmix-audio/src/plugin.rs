//! Audio Units als Plugins: finden, laden, im Audio-Thread einsetzen, Fenster zeigen.
//!
//! Dies ist der Adapter für das Format „Audio Unit“. Die Kette, das Speichern und alle
//! Entscheidungen liegen in `volmix_core::fx`; weitere Formate (CLAP, VST3) bekommen
//! später einen eigenen Adapter wie diesen.

use std::cell::{RefCell, UnsafeCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use base64::Engine;
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use log::{info, warn};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, msg_send};
use objc2_app_kit::{NSApplication, NSBackingStoreType, NSView, NSViewController, NSWindow, NSWindowStyleMask};
use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitBus, AUAudioUnitV2Bridge, AudioComponentDescription, AudioComponentInstantiationOptions, AudioUnitRenderActionFlags,
    kAudioUnitType_Effect, kAudioUnitType_MusicEffect,
};
use objc2_avf_audio::{AVAudioFormat, AVAudioUnitComponentManager};
use objc2_core_audio_kit::{AUAudioUnit_ViewController, AUGenericView, AUGenericViewDisplayFlags, AUGenericViewController};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp, AudioTimeStampFlags};
use objc2_foundation::{
    NSData, NSDate, NSDefaultRunLoopMode, NSDictionary, NSError, NSPoint, NSRunLoop, NSPropertyListFormat, NSPropertyListMutabilityOptions, NSPropertyListSerialization,
    NSRect, NSSize, NSString,
};
use volmix_core::fx::{Control, Effect, Health, Loaded, MAX_FRAMES, PluginInfo, Slot};

/// Mach-O-Kennung für Apple-Silicon-Code: Plugins nur für Intel-Macs bleiben weg.
const CPU_TYPE_ARM64: isize = 0x0100_000C;
/// So lange darf das Laden eines Plugins höchstens dauern.
const LOAD_TIMEOUT: Duration = Duration::from_secs(5);
/// Fehlercode „kein Eingang“ (kAudioUnitErr_NoConnection).
const NO_CONNECTION: i32 = -10876;
/// Eigener Fehlercode: Die Audio Unit hat keinen Ausgabepuffer zurückgegeben.
const NO_OUTPUT: i32 = -1;
/// Liefert ein Plugin so lange keine Oberfläche, zeigt VolMix allgemeine Regler.
const VIEW_TIMEOUT: Duration = Duration::from_secs(3);

// ---------- Kennungen ----------

/// Vier Zeichen eines Audio-Unit-Codes, sonst als Hexzahl.
fn fourcc(x: u32) -> String {
    let b = x.to_be_bytes();
    if b.iter().all(|c| (0x21..=0x7e).contains(c) && *c != b':') {
        String::from_utf8_lossy(&b).into_owned()
    } else {
        format!("{x:08x}")
    }
}

fn parse_fourcc(s: &str) -> Option<u32> {
    match s.len() {
        4 => Some(u32::from_be_bytes(s.as_bytes().try_into().ok()?)),
        8 => u32::from_str_radix(s, 16).ok(),
        _ => None,
    }
}

/// „au:aufx:nbeq:appl“: Art, Untertyp, Hersteller.
fn id_of(d: &AudioComponentDescription) -> String {
    format!("au:{}:{}:{}", fourcc(d.componentType), fourcc(d.componentSubType), fourcc(d.componentManufacturer))
}

fn parse_id(id: &str) -> Option<AudioComponentDescription> {
    let mut parts = id.split(':');
    if parts.next()? != "au" {
        return None;
    }
    let (t, s, m) = (parse_fourcc(parts.next()?)?, parse_fourcc(parts.next()?)?, parse_fourcc(parts.next()?)?);
    parts.next().is_none().then_some(AudioComponentDescription {
        componentType: t,
        componentSubType: s,
        componentManufacturer: m,
        componentFlags: 0,
        componentFlagsMask: 0,
    })
}

// ---------- Suchen ----------

/// Alle Effekt-Audio-Units auf dem Mac, die auf Apple Silicon laufen.
pub fn scan() -> Vec<PluginInfo> {
    autoreleasepool(|_| {
        let mgr = unsafe { AVAudioUnitComponentManager::sharedAudioUnitComponentManager() };
        let mut found = Vec::new();
        let mut intel = 0;
        for ty in [kAudioUnitType_Effect, kAudioUnitType_MusicEffect] {
            let desc = AudioComponentDescription {
                componentType: ty,
                componentSubType: 0,
                componentManufacturer: 0,
                componentFlags: 0,
                componentFlagsMask: 0,
            };
            for c in unsafe { mgr.componentsMatchingDescription(desc) }.iter() {
                let archs = unsafe { c.availableArchitectures() };
                if archs.count() > 0 && !archs.iter().any(|n| n.integerValue() == CPU_TYPE_ARM64) {
                    intel += 1;
                    continue;
                }
                let d = unsafe { c.audioComponentDescription() };
                let name = unsafe { c.name() }.to_string();
                let maker = unsafe { c.manufacturerName() }.to_string();
                found.push(PluginInfo { id: id_of(&d), name, maker });
            }
        }
        info!("audio units: {} effects, {intel} skipped (Intel only)", found.len());
        found
    })
}

// ---------- Laden ----------

/// Eine Audio Unit, die zwischen Threads weitergereicht wird. `AUAudioUnit` ist dafür
/// gebaut: Steuerung von beliebigen Threads, Ton über den renderBlock.
#[derive(Clone)]
struct SendAu(Retained<AUAudioUnit>);
unsafe impl Send for SendAu {}
unsafe impl Sync for SendAu {}

fn describe(err: *mut NSError) -> String {
    match unsafe { Retained::retain(err) } {
        Some(e) => e.localizedDescription().to_string(),
        None => "?".into(),
    }
}

/// Lädt eine Audio Unit (wartet höchstens [`LOAD_TIMEOUT`]). Nicht im Haupt-Thread
/// aufrufen: macOS meldet das Ergebnis eventuell dort.
pub fn load(slot: &Slot) -> Result<Loaded, String> {
    let desc = parse_id(&slot.id).ok_or_else(|| format!("{}: keine Audio Unit", slot.id))?;
    let started = Instant::now();
    let (_done, rx) = instantiate(desc);
    let au = rx.recv_timeout(LOAD_TIMEOUT).map_err(|_| "Zeitüberschreitung beim Laden".to_string())??;
    let restored = match &slot.state {
        Some(state) => autoreleasepool(|_| restore_state(&au.0, state)),
        None => false,
    };
    let class = {
        let obj: &AnyObject = &au.0;
        obj.class().name().to_string_lossy().into_owned()
    };
    info!(
        "audio unit {} loaded in {} ms ({class}, settings restored: {restored})",
        slot.id,
        started.elapsed().as_millis()
    );
    let stats = Arc::new(Stats { id: slot.id.clone(), ..Stats::default() });
    Ok(Loaded { effect: Box::new(AuEffect::new(au.clone(), stats.clone())), control: Box::new(AuControl::new(au, stats)) })
}

type Instantiated = RcBlock<dyn Fn(*mut AUAudioUnit, *mut NSError)>;

/// Audio Unit anlegen lassen; das Ergebnis kommt über den Empfänger. Den Block so lange
/// behalten, bis es da ist.
fn instantiate(desc: AudioComponentDescription) -> (Instantiated, mpsc::Receiver<Result<SendAu, String>>) {
    let (tx, rx) = mpsc::sync_channel::<Result<SendAu, String>>(1);
    let done: Instantiated = RcBlock::new(move |au: *mut AUAudioUnit, err: *mut NSError| {
        let r = unsafe { Retained::retain(au) }.map(SendAu).ok_or_else(|| describe(err));
        let _ = tx.try_send(r);
    });
    unsafe {
        AUAudioUnit::instantiateWithComponentDescription_options_completionHandler(
            desc,
            AudioComponentInstantiationOptions(0),
            &done,
        )
    };
    (done, rx)
}

/// Was ein Plugin erlebt, für Anzeige und Fehlerbericht. Die Zähler schreibt der
/// Audio-Thread (ohne Sperre).
#[derive(Default)]
struct Stats {
    id: String,
    /// Abtastrate, für die es eingestellt ist (Bits eines f64; 0: nicht eingestellt)
    rate: AtomicU64,
    /// Warum es sich nicht einstellen ließ (nie im Audio-Thread geschrieben)
    not_ready: Mutex<Option<String>>,
    /// Gerechnete Puffer, davon mit Fehler
    blocks: AtomicU64,
    errors: AtomicU64,
    /// Erster und letzter Fehlercode (0: keiner)
    first_error: AtomicI32,
    last: AtomicI32,
    /// Wie oft die Audio Unit ihren Eingang abgeholt hat, davon von einem anderen Bus
    pulls: AtomicU64,
    other_bus: AtomicU64,
    /// Welche Oberfläche das Fenster zeigt
    view: Mutex<String>,
}

// ---------- Einstellungen ----------

fn save_state(au: &AUAudioUnit) -> Option<String> {
    let dict = unsafe { au.fullState() }?;
    let data = unsafe {
        NSPropertyListSerialization::dataWithPropertyList_format_options_error(&dict, NSPropertyListFormat::BinaryFormat_v1_0, 0)
    }
    .ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(data.to_vec()))
}

fn restore_state(au: &AUAudioUnit, state: &str) -> bool {
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(state) else { return false };
    let data = NSData::with_bytes(&bytes);
    let Ok(plist) = (unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &data,
            NSPropertyListMutabilityOptions::Immutable,
            ptr::null_mut(),
        )
    }) else {
        return false;
    };
    let Ok(dict) = plist.downcast::<NSDictionary>() else { return false };
    // Die Schlüssel von fullState sind Texte.
    let dict: Retained<NSDictionary<NSString, AnyObject>> = unsafe { Retained::cast_unchecked(dict) };
    unsafe { au.setFullState(Some(&dict)) };
    true
}

// ---------- Ton ----------

/// Wo der Eingang gerade liegt (für den Block, mit dem die Audio Unit ihn abholt).
struct Input {
    left: *const f32,
    right: *const f32,
    frames: usize,
}

/// Eine AudioBufferList mit Platz für zwei Kanäle.
#[repr(C)]
struct List2 {
    count: u32,
    buffers: [AudioBuffer; 2],
}

type PullBlock = dyn Fn(NonNull<AudioUnitRenderActionFlags>, NonNull<AudioTimeStamp>, u32, isize, NonNull<AudioBufferList>) -> i32;
type RenderBlock = dyn Fn(
    NonNull<AudioUnitRenderActionFlags>,
    NonNull<AudioTimeStamp>,
    u32,
    isize,
    NonNull<AudioBufferList>,
    *mut block2::DynBlock<PullBlock>,
) -> i32;

/// Der Tonteil einer Audio Unit: Stereo, getrennte Kanäle, 32-Bit-Gleitkomma.
struct AuEffect {
    au: SendAu,
    stats: Arc<Stats>,
    render: Option<RcBlock<RenderBlock>>,
    pull: RcBlock<PullBlock>,
    input: Box<UnsafeCell<Input>>,
    out: List2,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    max_frames: usize,
    time: AudioTimeStamp,
    latency: f64,
}

// Wird nur von einem Thread zur Zeit benutzt (die Kette liegt hinter einer Sperre).
unsafe impl Send for AuEffect {}

impl AuEffect {
    fn new(au: SendAu, stats: Arc<Stats>) -> Self {
        let input = Box::new(UnsafeCell::new(Input { left: ptr::null(), right: ptr::null(), frames: 0 }));
        let at = input.get() as usize;
        let seen = stats.clone();
        // Die Audio Unit holt sich hiermit den Eingang (im Audio-Thread, ohne Speicher anzufordern).
        let pull = RcBlock::new(
            move |_flags: NonNull<AudioUnitRenderActionFlags>,
                  _ts: NonNull<AudioTimeStamp>,
                  frames: u32,
                  bus: isize,
                  list: NonNull<AudioBufferList>|
                  -> i32 {
                let inp = unsafe { &*(at as *const Input) };
                seen.pulls.fetch_add(1, Ordering::Relaxed);
                if bus != 0 {
                    seen.other_bus.fetch_add(1, Ordering::Relaxed);
                    return NO_CONNECTION;
                }
                if inp.left.is_null() {
                    return NO_CONNECTION;
                }
                let n = (frames as usize).min(inp.frames);
                let list = list.as_ptr();
                let count = unsafe { (*list).mNumberBuffers } as usize;
                let first = unsafe { ptr::addr_of_mut!((*list).mBuffers) } as *mut AudioBuffer;
                for i in 0..count {
                    let b = unsafe { &mut *first.add(i) };
                    let src = if i == 0 { inp.left } else { inp.right };
                    if b.mData.is_null() {
                        b.mData = src as *mut c_void;
                        b.mDataByteSize = (n * 4) as u32;
                    } else {
                        let m = n.min(b.mDataByteSize as usize / 4);
                        unsafe { ptr::copy(src, b.mData as *mut f32, m) };
                        b.mDataByteSize = (m * 4) as u32;
                    }
                }
                0
            },
        );
        let mut time: AudioTimeStamp = unsafe { std::mem::zeroed() };
        time.mFlags = AudioTimeStampFlags::SampleTimeValid;
        let empty = AudioBuffer { mNumberChannels: 1, mDataByteSize: 0, mData: ptr::null_mut() };
        Self {
            au,
            stats,
            render: None,
            pull,
            input,
            out: List2 { count: 2, buffers: [empty, empty] },
            out_l: Vec::new(),
            out_r: Vec::new(),
            max_frames: 0,
            time,
            latency: 0.0,
        }
    }
}

fn set_format(bus: &AUAudioUnitBus, format: &AVAudioFormat) -> Result<(), String> {
    let r: Result<(), Retained<NSError>> = unsafe { msg_send![bus, setFormat: format, error: _] };
    r.map_err(|e| e.localizedDescription().to_string())
}

impl Effect for AuEffect {
    fn prepare(&mut self, sample_rate: f64, max_frames: usize) -> Result<(), String> {
        let r = self.try_prepare(sample_rate, max_frames);
        let s = &self.stats;
        match &r {
            Ok(()) => info!("audio unit {} ready at {sample_rate} Hz, latency {:.1} ms", s.id, self.latency * 1000.0),
            Err(e) => warn!("audio unit {} not ready at {sample_rate} Hz: {e}", s.id),
        }
        s.rate.store(if r.is_ok() { sample_rate.to_bits() } else { 0 }, Ordering::Relaxed);
        s.last.store(0, Ordering::Relaxed);
        *s.not_ready.lock().unwrap_or_else(|e| e.into_inner()) = r.clone().err();
        r
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) -> bool {
        let status = self.render_into(left, right);
        let s = &self.stats;
        s.blocks.fetch_add(1, Ordering::Relaxed);
        s.last.store(status, Ordering::Relaxed);
        if status != 0 {
            s.errors.fetch_add(1, Ordering::Relaxed);
            let _ = s.first_error.compare_exchange(0, status, Ordering::Relaxed, Ordering::Relaxed);
        }
        status == 0
    }

    fn latency(&self) -> f64 {
        self.latency
    }
}

impl AuEffect {
    fn try_prepare(&mut self, sample_rate: f64, max_frames: usize) -> Result<(), String> {
        self.render = None;
        let au = &self.au.0;
        autoreleasepool(|_| unsafe {
            if au.renderResourcesAllocated() {
                au.deallocateRenderResources();
            }
            au.setMaximumFramesToRender(max_frames as u32);
            let format = AVAudioFormat::initStandardFormatWithSampleRate_channels(AVAudioFormat::alloc(), sample_rate, 2)
                .ok_or("Tonformat")?;
            let (ins, outs) = (au.inputBusses(), au.outputBusses());
            if ins.count() == 0 || outs.count() == 0 {
                return Err("kein Effekt (ohne Ein- oder Ausgang)".to_string());
            }
            let (input, output) = (ins.objectAtIndexedSubscript(0), outs.objectAtIndexedSubscript(0));
            // Den Eingang ausdrücklich einschalten, bevor die Audio Unit ihre Puffer anlegt:
            // Sonst holt sie ihn nie ab und meldet „kein Eingang“ (kAudioUnitErr_NoConnection).
            // Weitere Eingänge (z. B. Sidechain) bleiben aus.
            input.setEnabled(true);
            output.setEnabled(true);
            for i in 1..ins.count() {
                ins.objectAtIndexedSubscript(i).setEnabled(false);
            }
            set_format(&input, &format)?;
            set_format(&output, &format)?;
            au.allocateRenderResourcesAndReturnError().map_err(|e| e.localizedDescription().to_string())?;
            self.render = RcBlock::copy(au.renderBlock() as *mut block2::DynBlock<RenderBlock>);
            self.latency = au.latency();
            Ok(())
        })?;
        self.out_l = vec![0.0; max_frames];
        self.out_r = vec![0.0; max_frames];
        self.max_frames = max_frames;
        self.time.mSampleTime = 0.0;
        if self.render.is_some() { Ok(()) } else { Err("kein renderBlock".into()) }
    }

    /// Einen Puffer durch die Audio Unit schicken. Gibt ihren Fehlercode zurück (0: gut).
    fn render_into(&mut self, left: &mut [f32], right: &mut [f32]) -> i32 {
        let Some(render) = &self.render else { return NO_OUTPUT };
        let n = left.len().min(right.len()).min(self.max_frames);
        if n == 0 {
            return 0;
        }
        unsafe { *self.input.get() = Input { left: left.as_ptr(), right: right.as_ptr(), frames: n } };
        let bytes = (n * 4) as u32;
        self.out.count = 2;
        self.out.buffers[0] = AudioBuffer { mNumberChannels: 1, mDataByteSize: bytes, mData: self.out_l.as_mut_ptr().cast() };
        self.out.buffers[1] = AudioBuffer { mNumberChannels: 1, mDataByteSize: bytes, mData: self.out_r.as_mut_ptr().cast() };
        let mut flags = AudioUnitRenderActionFlags(0);
        let status = render.call((
            NonNull::from(&mut flags),
            NonNull::from(&mut self.time),
            n as u32,
            0,
            NonNull::from(&mut self.out).cast(),
            RcBlock::as_ptr(&self.pull),
        ));
        self.time.mSampleTime += n as f64;
        unsafe { *self.input.get() = Input { left: ptr::null(), right: ptr::null(), frames: 0 } };
        if status != 0 {
            return status;
        }
        // Das Ergebnis kann auch in den Eingangspuffern liegen (Rechnung an Ort und Stelle).
        let count = (self.out.count as usize).min(2);
        for (i, dst) in [left, right].into_iter().enumerate() {
            let b = &self.out.buffers[i.min(count.saturating_sub(1))];
            if b.mData.is_null() {
                return NO_OUTPUT;
            }
            let m = n.min(b.mDataByteSize as usize / 4);
            unsafe { ptr::copy(b.mData as *const f32, dst.as_mut_ptr(), m) };
        }
        0
    }
}

impl Drop for AuEffect {
    fn drop(&mut self) {
        self.render = None;
        unsafe {
            if self.au.0.renderResourcesAllocated() {
                self.au.0.deallocateRenderResources();
            }
        }
    }
}

// ---------- Bedienung und Fenster ----------

static NEXT_WINDOW: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// Offene Plugin-Fenster (nur im Haupt-Thread benutzt).
    static WINDOWS: RefCell<HashMap<u64, Retained<NSWindow>>> = RefCell::new(HashMap::new());
    /// Fenster entfernter Plugins: nicht mehr öffnen, falls die Oberfläche erst danach kommt.
    static GONE: RefCell<HashSet<u64>> = RefCell::new(HashSet::new());
}

/// Der Bedienteil einer Audio Unit: Einstellungen sichern, Fenster zeigen.
struct AuControl {
    au: SendAu,
    stats: Arc<Stats>,
    window: u64,
}

impl AuControl {
    fn new(au: SendAu, stats: Arc<Stats>) -> Self {
        Self { au, stats, window: NEXT_WINDOW.fetch_add(1, Ordering::Relaxed) }
    }
}

impl Control for AuControl {
    fn state(&self) -> Option<String> {
        autoreleasepool(|_| save_state(&self.au.0))
    }

    fn open_window(&self, title: &str) -> Result<(), String> {
        let (au, id, title, stats) = (self.au.clone(), self.window, title.to_string(), self.stats.clone());
        DispatchQueue::main().exec_async(move || show_window(au, id, title, stats));
        Ok(())
    }

    fn health(&self) -> Health {
        let s = &self.stats;
        if let Some(e) = s.not_ready.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Health { broken: true, detail: format!("not ready: {e}") };
        }
        let rate = f64::from_bits(s.rate.load(Ordering::Relaxed));
        let last = s.last.load(Ordering::Relaxed);
        let detail = format!(
            "{rate} Hz, buffers {}, input pulls {} (other bus {}), errors {} (first {}, last {last}), window: {}",
            s.blocks.load(Ordering::Relaxed),
            s.pulls.load(Ordering::Relaxed),
            s.other_bus.load(Ordering::Relaxed),
            s.errors.load(Ordering::Relaxed),
            s.first_error.load(Ordering::Relaxed),
            *s.view.lock().unwrap_or_else(|e| e.into_inner()),
        );
        Health { broken: last != 0, detail }
    }
}

impl Drop for AuControl {
    fn drop(&mut self) {
        let id = self.window;
        DispatchQueue::main().exec_async(move || {
            GONE.with(|g| g.borrow_mut().insert(id));
            if let Some(w) = WINDOWS.with(|ws| ws.borrow_mut().remove(&id)) {
                w.close();
            }
        });
    }
}

/// Ein NSViewController, der in den Haupt-Thread gereicht wird.
struct SendVc(Option<Retained<NSViewController>>);
unsafe impl Send for SendVc {}

/// Im Haupt-Thread: vorhandenes Fenster nach vorn holen oder die Oberfläche des Plugins
/// anfordern.
fn show_window(au: SendAu, id: u64, title: String, stats: Arc<Stats>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let existing = WINDOWS.with(|ws| ws.borrow().get(&id).cloned());
    if let Some(w) = existing {
        w.setTitle(&NSString::from_str(&title));
        w.makeKeyAndOrderFront(None);
        NSApplication::sharedApplication(mtm).activate();
        let size = w.frame().size;
        info!("audio unit {}: window to front, {:.0}×{:.0}, visible: {}", stats.id, size.width, size.height, w.isVisible());
        return;
    }
    let answered = Arc::new(AtomicBool::new(false));
    let (au2, title2, stats2, answered2) = (au.clone(), title.clone(), stats.clone(), answered.clone());
    let done = RcBlock::new(move |vc: *mut NSViewController| {
        answered2.store(true, Ordering::SeqCst);
        let vc = SendVc(unsafe { Retained::retain(vc) });
        let kind = if vc.0.is_some() { "own" } else { "generic (plugin has none)" };
        let (au, title, stats) = (au2.clone(), title2.clone(), stats2.clone());
        DispatchQueue::main().exec_async(move || build_window(au, id, title, vc, stats, kind));
    });
    unsafe { au.0.requestViewControllerWithCompletionHandler(&done) };
    // Antwortet das Plugin nicht, nach kurzer Zeit allgemeine Regler zeigen.
    if let Ok(when) = DispatchTime::try_from(VIEW_TIMEOUT) {
        let _ = DispatchQueue::main().after(when, move || {
            if !answered.load(Ordering::SeqCst) {
                warn!("audio unit {}: no view after {} s, showing generic controls", stats.id, VIEW_TIMEOUT.as_secs());
                build_window(au, id, title, SendVc(None), stats, "generic (no answer)");
            }
        });
    }
}

/// Im Haupt-Thread: Fenster mit der Oberfläche des Plugins bauen. Ohne eigene Oberfläche
/// zeigt macOS Regler für alle Parameter.
fn build_window(au: SendAu, id: u64, title: String, vc: SendVc, stats: Arc<Stats>, kind: &'static str) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if GONE.with(|g| g.borrow().contains(&id)) {
        return;
    }
    if WINDOWS.with(|ws| ws.borrow().contains_key(&id)) {
        return show_window(au, id, title, stats);
    }
    let (content, how, mut size) = make_content(&au.0, vc.0, mtm);
    *stats.view.lock().unwrap_or_else(|e| e.into_inner()) = format!("{kind}, {how}");
    if size.width < 80.0 || size.height < 60.0 {
        size = NSSize::new(480.0, 320.0);
    }
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), size),
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    match &content {
        Content::Controller(vc) => window.setContentViewController(Some(vc)),
        Content::View(v) => window.setContentView(Some(v)),
    }
    window.setTitle(&NSString::from_str(&title));
    window.center();
    window.makeKeyAndOrderFront(None);
    NSApplication::sharedApplication(mtm).activate();
    WINDOWS.with(|ws| ws.borrow_mut().insert(id, window));
    info!("audio unit {}: window open, {kind}, {how}, {:.0}×{:.0}", stats.id, size.width, size.height);
}

/// Inhalt für das Fenster eines Plugins: seine eigene Oberfläche, sonst bei älteren
/// Plugins (Audio Unit v2, z. B. Apples eigene) die klassische Regler-Ansicht von macOS,
/// sonst die neuere. Dazu, wie es gebaut wurde, und seine Größe.
fn make_content(au: &AUAudioUnit, vc: Option<Retained<NSViewController>>, mtm: MainThreadMarker) -> (Content, &'static str, NSSize) {
    let (content, how) = match vc {
        Some(vc) => (Content::Controller(vc), "plugin view"),
        None => match classic_view(au, mtm) {
            Some(view) => (Content::View(view), "classic AUGenericView"),
            None => {
                let g = unsafe { AUGenericViewController::new(mtm) };
                unsafe { g.setAuAudioUnit(Some(au)) };
                (Content::Controller(Retained::into_super(g)), "AUGenericViewController")
            }
        },
    };
    let size = match &content {
        Content::Controller(vc) => {
            let preferred = vc.preferredContentSize();
            if preferred.width < 80.0 || preferred.height < 60.0 { vc.view().frame().size } else { preferred }
        }
        Content::View(v) => v.frame().size,
    };
    (content, how, size)
}

/// Was im Fenster eines Plugins steht.
enum Content {
    Controller(Retained<NSViewController>),
    View(Retained<NSView>),
}

/// Die klassische Regler-Ansicht von macOS für eine Audio Unit v2 (alle Parameter als
/// Regler). `None` bei neueren Audio Units.
fn classic_view(au: &AUAudioUnit, mtm: MainThreadMarker) -> Option<Retained<NSView>> {
    let obj: &AnyObject = au;
    let bridge = obj.downcast_ref::<AUAudioUnitV2Bridge>()?;
    let unit = unsafe { bridge.audioUnit() };
    if unit.is_null() {
        return None;
    }
    let flags = AUGenericViewDisplayFlags::ViewTitleDisplayFlag
        | AUGenericViewDisplayFlags::ViewPropertiesDisplayFlag
        | AUGenericViewDisplayFlags::ViewParametersDisplayFlag;
    let view = unsafe { AUGenericView::initWithAudioUnit_displayFlags(AUGenericView::alloc(mtm), unit, flags) };
    Some(Retained::into_super(view))
}

// ---------- Prüfung (für den Prüfschritt im Mac-Bau) ----------

/// Ergebnis der Prüfung eines Plugins.
pub struct PluginCheck {
    pub id: String,
    pub name: String,
    pub maker: String,
    /// Welche Oberfläche das Fenster zeigen würde, und wie groß
    pub window: String,
    /// Ob ein Prüfton durchkommt und sich mit den Werkseinstellungen ändert
    pub sound: String,
}

/// Im Haupt-Thread: jedes gefundene Plugin (nur von `maker`, falls angegeben) laden,
/// sein Fenster bauen (ohne es zu zeigen) und einen Prüfton durchschicken.
pub fn check_plugins(maker: Option<&str>) -> Vec<PluginCheck> {
    let mtm = MainThreadMarker::new().expect("nur im Haupt-Thread");
    let _ = NSApplication::sharedApplication(mtm);
    scan()
        .into_iter()
        .filter(|p| maker.is_none_or(|m| p.maker == m))
        .map(|p| {
            // Fortschritt, damit man sieht, bei welchem Plugin es hängt oder abstürzt.
            eprintln!("prüfe {} ({})", p.name, p.id);
            autoreleasepool(|_| check_one(&p, mtm))
        })
        .collect()
}

/// Wartet auf ein Ergebnis und lässt dabei den Haupt-Thread weiterlaufen (macOS liefert
/// manches dort ab).
fn pump<T>(rx: &mpsc::Receiver<T>, timeout: Duration) -> Option<T> {
    let end = Instant::now() + timeout;
    loop {
        if let Ok(v) = rx.try_recv() {
            return Some(v);
        }
        if Instant::now() >= end {
            return None;
        }
        let until = NSDate::dateWithTimeIntervalSinceNow(0.01);
        NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &until);
    }
}

fn check_one(p: &PluginInfo, mtm: MainThreadMarker) -> PluginCheck {
    let mut c = PluginCheck { id: p.id.clone(), name: p.name.clone(), maker: p.maker.clone(), window: "-".into(), sound: "-".into() };
    let Some(desc) = parse_id(&p.id) else {
        c.window = "bad id".into();
        return c;
    };
    let (_done, rx) = instantiate(desc);
    let au = match pump(&rx, LOAD_TIMEOUT) {
        Some(Ok(au)) => au,
        Some(Err(e)) => {
            c.window = format!("not loaded: {e}");
            return c;
        }
        None => {
            c.window = "not loaded: timeout".into();
            return c;
        }
    };
    let (tx, rx) = mpsc::sync_channel::<SendVc>(1);
    let asked = RcBlock::new(move |vc: *mut NSViewController| {
        let _ = tx.try_send(SendVc(unsafe { Retained::retain(vc) }));
    });
    unsafe { au.0.requestViewControllerWithCompletionHandler(&asked) };
    let (vc, answered) = match pump(&rx, VIEW_TIMEOUT) {
        Some(v) => (v.0, true),
        None => (None, false),
    };
    let (_content, how, size) = make_content(&au.0, vc, mtm);
    let empty = size.width < 80.0 || size.height < 60.0;
    c.window = format!(
        "{how}{} {:.0}×{:.0}{}",
        if answered { "" } else { " (no answer)" },
        size.width,
        size.height,
        if empty { " ⚠ empty" } else { "" }
    );
    c.sound = sound_check(&au, &p.id);
    c
}

/// Eine Sekunde Prüfton (440 Hz und 3 kHz) durch das Plugin schicken.
fn sound_check(au: &SendAu, id: &str) -> String {
    const RATE: f64 = 48_000.0;
    const BLOCK: usize = 512;
    const BLOCKS: usize = 94;
    let stats = Arc::new(Stats { id: id.to_string(), ..Stats::default() });
    let mut fx = AuEffect::new(au.clone(), stats.clone());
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
            return format!("render error {}", stats.last.load(Ordering::Relaxed));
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
        "{} ({change:.0} % difference, input pulls {}/{BLOCKS}){}",
        if change > 1.0 { "changes sound" } else { "unchanged at defaults" },
        stats.pulls.load(Ordering::Relaxed),
        if bad { " ⚠ not finite" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_roundtrip() {
        let d = AudioComponentDescription {
            componentType: kAudioUnitType_Effect,
            componentSubType: u32::from_be_bytes(*b"nbeq"),
            componentManufacturer: 0x0102_0304,
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        let id = id_of(&d);
        assert_eq!(id, "au:aufx:nbeq:01020304");
        let back = parse_id(&id).unwrap();
        assert_eq!((back.componentType, back.componentSubType, back.componentManufacturer), (kAudioUnitType_Effect, d.componentSubType, 0x0102_0304));
        assert!(volmix_core::fx::valid_id(&id));
        assert!(parse_id("clap:x").is_none() && parse_id("au:aufx:nbeq").is_none() && parse_id("au:a:b:c:d").is_none());
        assert_eq!(fourcc(u32::from_be_bytes(*b"a:bc")), "613a6263");
    }
}
