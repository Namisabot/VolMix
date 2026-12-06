//! Audio Units als Plugins: finden, laden, im Audio-Thread einsetzen, Fenster zeigen.
//!
//! Dies ist der Adapter für das Format „Audio Unit“. Die Kette, das Speichern und alle
//! Entscheidungen liegen in `volmix_core::fx`; weitere Formate (CLAP, VST3) bekommen
//! später einen eigenen Adapter wie diesen.

use std::cell::{RefCell, UnsafeCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use base64::Engine;
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, msg_send};
use objc2_app_kit::{NSApplication, NSBackingStoreType, NSViewController, NSWindow, NSWindowStyleMask};
use objc2_audio_toolbox::{
    AUAudioUnit, AUAudioUnitBus, AudioComponentDescription, AudioComponentInstantiationOptions, AudioUnitRenderActionFlags,
    kAudioUnitType_Effect, kAudioUnitType_MusicEffect,
};
use objc2_avf_audio::{AVAudioFormat, AVAudioUnitComponentManager};
use objc2_core_audio_kit::{AUAudioUnit_ViewController, AUGenericViewController};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp, AudioTimeStampFlags};
use objc2_foundation::{
    NSData, NSDictionary, NSError, NSPoint, NSPropertyListFormat, NSPropertyListMutabilityOptions, NSPropertyListSerialization,
    NSRect, NSSize, NSString,
};
use volmix_core::fx::{Control, Effect, Loaded, PluginInfo, Slot};

/// Mach-O-Kennung für Apple-Silicon-Code: Plugins nur für Intel-Macs bleiben weg.
const CPU_TYPE_ARM64: isize = 0x0100_000C;
/// So lange darf das Laden eines Plugins höchstens dauern.
const LOAD_TIMEOUT: Duration = Duration::from_secs(5);
/// Fehlercode „kein Eingang“ (kAudioUnitErr_NoConnection).
const NO_CONNECTION: i32 = -10876;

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
                    continue;
                }
                let d = unsafe { c.audioComponentDescription() };
                let name = unsafe { c.name() }.to_string();
                let maker = unsafe { c.manufacturerName() }.to_string();
                found.push(PluginInfo { id: id_of(&d), name, maker });
            }
        }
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
    let (tx, rx) = mpsc::sync_channel::<Result<SendAu, String>>(1);
    let done = RcBlock::new(move |au: *mut AUAudioUnit, err: *mut NSError| {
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
    let au = rx.recv_timeout(LOAD_TIMEOUT).map_err(|_| "Zeitüberschreitung beim Laden".to_string())??;
    if let Some(state) = &slot.state {
        autoreleasepool(|_| restore_state(&au.0, state));
    }
    Ok(Loaded { effect: Box::new(AuEffect::new(au.clone())), control: Box::new(AuControl::new(au)) })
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

fn restore_state(au: &AUAudioUnit, state: &str) {
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(state) else { return };
    let data = NSData::with_bytes(&bytes);
    let Ok(plist) = (unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &data,
            NSPropertyListMutabilityOptions::Immutable,
            ptr::null_mut(),
        )
    }) else {
        return;
    };
    if let Ok(dict) = plist.downcast::<NSDictionary>() {
        // Die Schlüssel von fullState sind Texte.
        let dict: Retained<NSDictionary<NSString, AnyObject>> = unsafe { Retained::cast_unchecked(dict) };
        unsafe { au.setFullState(Some(&dict)) };
    }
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
    fn new(au: SendAu) -> Self {
        let input = Box::new(UnsafeCell::new(Input { left: ptr::null(), right: ptr::null(), frames: 0 }));
        let at = input.get() as usize;
        // Die Audio Unit holt sich hiermit den Eingang (im Audio-Thread, ohne Speicher anzufordern).
        let pull = RcBlock::new(
            move |_flags: NonNull<AudioUnitRenderActionFlags>,
                  _ts: NonNull<AudioTimeStamp>,
                  frames: u32,
                  bus: isize,
                  list: NonNull<AudioBufferList>|
                  -> i32 {
                let inp = unsafe { &*(at as *const Input) };
                if bus != 0 || inp.left.is_null() {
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
            set_format(&ins.objectAtIndexedSubscript(0), &format)?;
            set_format(&outs.objectAtIndexedSubscript(0), &format)?;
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

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) -> bool {
        let Some(render) = &self.render else { return false };
        let n = left.len().min(right.len()).min(self.max_frames);
        if n == 0 {
            return true;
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
            return false;
        }
        // Das Ergebnis kann auch in den Eingangspuffern liegen (Rechnung an Ort und Stelle).
        let count = (self.out.count as usize).min(2);
        for (i, dst) in [left, right].into_iter().enumerate() {
            let b = &self.out.buffers[i.min(count.saturating_sub(1))];
            if b.mData.is_null() {
                return false;
            }
            let m = n.min(b.mDataByteSize as usize / 4);
            unsafe { ptr::copy(b.mData as *const f32, dst.as_mut_ptr(), m) };
        }
        true
    }

    fn latency(&self) -> f64 {
        self.latency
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
    window: u64,
}

impl AuControl {
    fn new(au: SendAu) -> Self {
        Self { au, window: NEXT_WINDOW.fetch_add(1, Ordering::Relaxed) }
    }
}

impl Control for AuControl {
    fn state(&self) -> Option<String> {
        autoreleasepool(|_| save_state(&self.au.0))
    }

    fn open_window(&self, title: &str) -> Result<(), String> {
        let (au, id, title) = (self.au.clone(), self.window, title.to_string());
        DispatchQueue::main().exec_async(move || show_window(au, id, title));
        Ok(())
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
fn show_window(au: SendAu, id: u64, title: String) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let existing = WINDOWS.with(|ws| ws.borrow().get(&id).cloned());
    if let Some(w) = existing {
        w.setTitle(&NSString::from_str(&title));
        w.makeKeyAndOrderFront(None);
        NSApplication::sharedApplication(mtm).activate();
        return;
    }
    let au2 = au.clone();
    let done = RcBlock::new(move |vc: *mut NSViewController| {
        let vc = SendVc(unsafe { Retained::retain(vc) });
        let (au, title) = (au2.clone(), title.clone());
        DispatchQueue::main().exec_async(move || build_window(au, id, title, vc));
    });
    unsafe { au.0.requestViewControllerWithCompletionHandler(&done) };
}

/// Im Haupt-Thread: Fenster mit der Oberfläche des Plugins bauen. Ohne eigene Oberfläche
/// zeigt macOS Regler für alle Parameter.
fn build_window(au: SendAu, id: u64, title: String, vc: SendVc) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if GONE.with(|g| g.borrow().contains(&id)) {
        return;
    }
    if WINDOWS.with(|ws| ws.borrow().contains_key(&id)) {
        return show_window(au, id, title);
    }
    let vc: Retained<NSViewController> = match vc.0 {
        Some(vc) => vc,
        None => {
            let g = unsafe { AUGenericViewController::new(mtm) };
            unsafe { g.setAuAudioUnit(Some(&au.0)) };
            Retained::into_super(g)
        }
    };
    let mut size = vc.preferredContentSize();
    if size.width < 80.0 || size.height < 60.0 {
        size = vc.view().frame().size;
    }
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
    window.setContentViewController(Some(&vc));
    window.setTitle(&NSString::from_str(&title));
    window.center();
    window.makeKeyAndOrderFront(None);
    NSApplication::sharedApplication(mtm).activate();
    WINDOWS.with(|ws| ws.borrow_mut().insert(id, window));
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
