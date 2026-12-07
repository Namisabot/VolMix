//! VST3-Plugins: finden, laden, im Audio-Thread einsetzen, Fenster zeigen.
//!
//! Dies ist der Adapter für das Format VST3 (Steinberg, seit SDK 3.8 unter MIT-Lizenz;
//! Anbindung über die Crate `vst3`, ohne C++). Die Kette, das Speichern und alle
//! Entscheidungen liegen in `volmix_core::fx`. VST3-Plugins laufen im VolMix-Prozess;
//! gesucht wird in einem eigenen Prozess (siehe `scan.rs`).

#![allow(non_snake_case)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use log::{info, warn};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::NSWindow;
use objc2_foundation::NSSize;
use volmix_core::fx::{Control, Effect, Health, Loaded, PluginInfo, Slot};
use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0, BusDirections_, BusInfo, IAttributeList,
    IAttributeListTrait, IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentHandler,
    IComponentHandlerTrait, IComponentTrait, IConnectionPoint, IConnectionPointTrait,
    IEditController, IEditControllerTrait, IHostApplication, IHostApplicationTrait, IMessage,
    IMessageTrait, IParamValueQueue, IParamValueQueueTrait, IParameterChanges,
    IParameterChangesTrait, MediaTypes_, ParamID, ParamValue, ProcessContext, ProcessData,
    ProcessModes_, ProcessSetup, SpeakerArr, SpeakerArrangement, String128, SymbolicSampleSizes_,
    TChar,
};
use vst3::Steinberg::{
    FIDString, FUnknown, IBStream, IBStream_, IBStreamTrait, IPlugFrame, IPlugFrameTrait,
    IPlugView, IPlugViewTrait, IPluginBaseTrait, IPluginFactory, IPluginFactory2,
    IPluginFactory2Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2, PFactoryInfo, TUID,
    ViewRect, int32, int64, kInvalidArgument, kNoInterface, kNotImplemented, kPlatformTypeNSView,
    kResultFalse, kResultOk, kResultTrue, tresult, uint32,
};
use vst3::{Class, ComPtr, ComWrapper, Interface};

use crate::host::{self, EditorWindow, MAIN_TIMEOUT, Pass};

/// Höchstens so groß dürfen gespeicherte Einstellungen werden.
const MAX_STATE: usize = 3 << 20;
/// Kennzeichen am Anfang gespeicherter Einstellungen (dann Länge des Teils der
/// Tonberechnung, dieser Teil, der Teil der Bedienung).
const STATE_MAGIC: &[u8; 4] = b"VM3S";
/// So viele Parameteränderungen gehen pro Puffer ans Plugin.
const MAX_PARAMS: usize = 64;
const MAX_POINTS: usize = 8;

fn text(raw: &[c_char]) -> String {
    let bytes: Vec<u8> = raw
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes)
        .trim()
        .chars()
        .take(200)
        .collect()
}

fn hex(id: &TUID) -> String {
    id.iter().map(|b| format!("{:02X}", *b as u8)).collect()
}

fn parse_hex(s: &str) -> Option<TUID> {
    if s.len() != 32 || !s.is_ascii() {
        return None;
    }
    let mut out: TUID = [0; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()? as i8;
    }
    Some(out)
}

fn iid<I: Interface>() -> FIDString {
    I::IID.as_ptr() as FIDString
}

fn same(a: *const TUID, iid: &[u8; 16]) -> bool {
    !a.is_null() && unsafe { (*a).iter().zip(iid).all(|(x, y)| *x as u8 == *y) }
}

fn ok(r: tresult) -> bool {
    r == kResultOk
}

// ---------- Bundle und Fabrik ----------

struct Library {
    factory: ComPtr<IPluginFactory>,
}

unsafe impl Send for Library {}
unsafe impl Sync for Library {}

static LIBRARIES: LazyLock<Mutex<HashMap<PathBuf, Arc<Library>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

type BundleEntry = unsafe extern "system" fn(*mut c_void) -> bool;
type GetFactory = unsafe extern "system" fn() -> *mut IPluginFactory;

/// Bundle laden, einmal einrichten (`bundleEntry`) und seine Fabrik holen. Bleibt geladen.
fn library(path: &Path) -> Result<Arc<Library>, String> {
    let mut libs = LIBRARIES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = libs.get(path) {
        return Ok(l.clone());
    }
    let bundle = host::open_bundle(path)?;
    let entry = [
        bundle.function("bundleEntry"),
        bundle.function("BundleEntry"),
    ]
    .into_iter()
    .find(|p| !p.is_null());
    if let Some(entry) = entry {
        let entry: BundleEntry = unsafe { std::mem::transmute(entry) };
        if !unsafe { entry(bundle.cf_ref()) } {
            return Err("bundleEntry failed".into());
        }
    }
    let get = bundle.function("GetPluginFactory");
    if get.is_null() {
        return Err("no GetPluginFactory".into());
    }
    let get: GetFactory = unsafe { std::mem::transmute(get) };
    let factory = unsafe { ComPtr::from_raw(get()) }.ok_or("no plugin factory")?;
    let lib = Arc::new(Library { factory });
    libs.insert(path.to_path_buf(), lib.clone());
    Ok(lib)
}

/// Eine Klasse der Fabrik, die ein Ton-Plugin ist.
struct ClassEntry {
    cid: TUID,
    name: String,
    vendor: String,
    /// Unterkategorien, z. B. „Fx|EQ“
    sub: String,
}

impl Library {
    fn classes(&self) -> Vec<ClassEntry> {
        let f = &self.factory;
        let mut finfo: PFactoryInfo = unsafe { std::mem::zeroed() };
        let factory_vendor = if ok(unsafe { f.getFactoryInfo(&mut finfo) }) {
            text(&finfo.vendor)
        } else {
            String::new()
        };
        let f2 = f.cast::<IPluginFactory2>();
        let count = unsafe { f.countClasses() }.clamp(0, 256);
        let mut out = Vec::new();
        for i in 0..count {
            let mut info: PClassInfo = unsafe { std::mem::zeroed() };
            if !ok(unsafe { f.getClassInfo(i, &mut info) })
                || text(&info.category) != "Audio Module Class"
            {
                continue;
            }
            let mut c = ClassEntry {
                cid: info.cid,
                name: text(&info.name),
                vendor: factory_vendor.clone(),
                sub: String::new(),
            };
            if let Some(f2) = &f2 {
                let mut info2: PClassInfo2 = unsafe { std::mem::zeroed() };
                if ok(unsafe { f2.getClassInfo2(i, &mut info2) }) {
                    c.sub = text(&info2.subCategories);
                    let v = text(&info2.vendor);
                    if !v.is_empty() {
                        c.vendor = v;
                    }
                }
            }
            out.push(c);
        }
        out
    }
}

/// Ist die Klasse ein Effekt (kein Instrument)? Ohne Angabe: ja.
fn is_effect(sub: &str) -> bool {
    let parts: Vec<&str> = sub.split('|').map(str::trim).collect();
    sub.is_empty()
        || parts.contains(&"Fx")
        || !parts
            .iter()
            .any(|p| *p == "Instrument" || p.starts_with("Instrument"))
}

/// Im Such-Prozess: die Effekte eines VST3-Bundles.
pub fn describe(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let lib = library(path)?;
    Ok(lib
        .classes()
        .into_iter()
        .filter(|c| is_effect(&c.sub))
        .map(|c| PluginInfo {
            id: format!("vst3:{}", hex(&c.cid)),
            name: if c.name.is_empty() {
                hex(&c.cid)
            } else {
                c.name
            },
            maker: c.vendor,
        })
        .collect())
}

// ---------- Was VolMix dem Plugin anbietet ----------

/// Datenstrom im Speicher (für Einstellungen).
struct Stream {
    data: RefCell<Vec<u8>>,
    pos: Cell<usize>,
}

impl Class for Stream {
    type Interfaces = (IBStream,);
}

impl Stream {
    fn new(data: Vec<u8>) -> ComWrapper<Stream> {
        ComWrapper::new(Stream {
            data: RefCell::new(data),
            pos: Cell::new(0),
        })
    }
}

impl IBStreamTrait for Stream {
    unsafe fn read(
        &self,
        buffer: *mut c_void,
        numBytes: int32,
        numBytesRead: *mut int32,
    ) -> tresult {
        let data = self.data.borrow();
        let pos = self.pos.get().min(data.len());
        let n = (numBytes.max(0) as usize).min(data.len() - pos);
        if n > 0 {
            if buffer.is_null() {
                return kInvalidArgument;
            }
            unsafe { ptr::copy_nonoverlapping(data.as_ptr().add(pos), buffer as *mut u8, n) };
        }
        self.pos.set(pos + n);
        if !numBytesRead.is_null() {
            unsafe { *numBytesRead = n as int32 };
        }
        kResultOk
    }

    unsafe fn write(
        &self,
        buffer: *mut c_void,
        numBytes: int32,
        numBytesWritten: *mut int32,
    ) -> tresult {
        let n = numBytes.max(0) as usize;
        let mut data = self.data.borrow_mut();
        let pos = self.pos.get();
        if buffer.is_null() || pos + n > MAX_STATE {
            return kResultFalse;
        }
        if data.len() < pos + n {
            data.resize(pos + n, 0);
        }
        unsafe { ptr::copy_nonoverlapping(buffer as *const u8, data.as_mut_ptr().add(pos), n) };
        self.pos.set(pos + n);
        if !numBytesWritten.is_null() {
            unsafe { *numBytesWritten = n as int32 };
        }
        kResultOk
    }

    unsafe fn seek(&self, pos: int64, mode: int32, result: *mut int64) -> tresult {
        let len = self.data.borrow().len() as i64;
        let base = match mode as IBStream_::IStreamSeekMode {
            IBStream_::IStreamSeekMode_::kIBSeekSet => 0,
            IBStream_::IStreamSeekMode_::kIBSeekCur => self.pos.get() as i64,
            IBStream_::IStreamSeekMode_::kIBSeekEnd => len,
            _ => return kInvalidArgument,
        };
        let new = (base + pos).clamp(0, MAX_STATE as i64);
        self.pos.set(new as usize);
        if !result.is_null() {
            unsafe { *result = new };
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut int64) -> tresult {
        if pos.is_null() {
            return kInvalidArgument;
        }
        unsafe { *pos = self.pos.get() as i64 };
        kResultOk
    }
}

fn stream_ptr(s: &ComWrapper<Stream>) -> *mut IBStream {
    s.as_com_ref::<IBStream>()
        .map_or(ptr::null_mut(), |r| r.as_ptr())
}

/// Ein Wert in einer Nachricht zwischen den beiden Teilen eines Plugins.
#[derive(Clone)]
enum Attr {
    Int(i64),
    Float(f64),
    Text(Vec<u16>),
    Data(Vec<u8>),
}

struct AttrList {
    values: RefCell<HashMap<Vec<u8>, Attr>>,
}

impl Class for AttrList {
    type Interfaces = (IAttributeList,);
}

fn key(id: *const c_char) -> Option<Vec<u8>> {
    (!id.is_null()).then(|| unsafe { CStr::from_ptr(id) }.to_bytes().to_vec())
}

impl IAttributeListTrait for AttrList {
    unsafe fn setInt(&self, id: *const c_char, value: int64) -> tresult {
        let Some(k) = key(id) else {
            return kInvalidArgument;
        };
        self.values.borrow_mut().insert(k, Attr::Int(value));
        kResultOk
    }

    unsafe fn getInt(&self, id: *const c_char, value: *mut int64) -> tresult {
        match key(id).and_then(|k| self.values.borrow().get(&k).cloned()) {
            Some(Attr::Int(v)) if !value.is_null() => {
                unsafe { *value = v };
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setFloat(&self, id: *const c_char, value: f64) -> tresult {
        let Some(k) = key(id) else {
            return kInvalidArgument;
        };
        self.values.borrow_mut().insert(k, Attr::Float(value));
        kResultOk
    }

    unsafe fn getFloat(&self, id: *const c_char, value: *mut f64) -> tresult {
        match key(id).and_then(|k| self.values.borrow().get(&k).cloned()) {
            Some(Attr::Float(v)) if !value.is_null() => {
                unsafe { *value = v };
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setString(&self, id: *const c_char, string: *const TChar) -> tresult {
        let Some(k) = key(id) else {
            return kInvalidArgument;
        };
        if string.is_null() {
            return kInvalidArgument;
        }
        let mut s = Vec::new();
        while s.len() < 1 << 16 {
            let c = unsafe { *string.add(s.len()) };
            if c == 0 {
                break;
            }
            s.push(c);
        }
        self.values.borrow_mut().insert(k, Attr::Text(s));
        kResultOk
    }

    unsafe fn getString(
        &self,
        id: *const c_char,
        string: *mut TChar,
        sizeInBytes: uint32,
    ) -> tresult {
        let Some(Attr::Text(s)) = key(id).and_then(|k| self.values.borrow().get(&k).cloned())
        else {
            return kResultFalse;
        };
        let room = sizeInBytes as usize / 2;
        if string.is_null() || room == 0 {
            return kInvalidArgument;
        }
        let n = s.len().min(room - 1);
        unsafe {
            ptr::copy_nonoverlapping(s.as_ptr(), string, n);
            *string.add(n) = 0;
        }
        kResultOk
    }

    unsafe fn setBinary(
        &self,
        id: *const c_char,
        data: *const c_void,
        sizeInBytes: uint32,
    ) -> tresult {
        let Some(k) = key(id) else {
            return kInvalidArgument;
        };
        let n = sizeInBytes as usize;
        if (data.is_null() && n > 0) || n > MAX_STATE {
            return kInvalidArgument;
        }
        let bytes = if n == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(data as *const u8, n) }.to_vec()
        };
        self.values.borrow_mut().insert(k, Attr::Data(bytes));
        kResultOk
    }

    unsafe fn getBinary(
        &self,
        id: *const c_char,
        data: *mut *const c_void,
        sizeInBytes: *mut uint32,
    ) -> tresult {
        let Some(k) = key(id) else {
            return kInvalidArgument;
        };
        let values = self.values.borrow();
        let Some(Attr::Data(bytes)) = values.get(&k) else {
            return kResultFalse;
        };
        if data.is_null() || sizeInBytes.is_null() {
            return kInvalidArgument;
        }
        // Der Zeiger bleibt gültig, solange die Liste besteht und der Wert nicht ersetzt wird.
        unsafe {
            *data = bytes.as_ptr() as *const c_void;
            *sizeInBytes = bytes.len() as uint32;
        }
        kResultOk
    }
}

/// Nachricht zwischen den beiden Teilen eines Plugins (die Plugins legen sie über
/// `IHostApplication::createInstance` an).
struct Message {
    id: RefCell<Vec<u8>>,
    attrs: ComWrapper<AttrList>,
}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        self.id.borrow().as_ptr() as FIDString
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        let mut v = key(id).unwrap_or_default();
        v.push(0);
        *self.id.borrow_mut() = v;
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        self.attrs
            .as_com_ref::<IAttributeList>()
            .map_or(ptr::null_mut(), |r| r.as_ptr())
    }
}

/// VolMix gegenüber dem Plugin.
struct HostApp;

impl Class for HostApp {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for HostApp {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        let out = unsafe { &mut *name };
        out.fill(0);
        for (o, c) in out.iter_mut().zip("VolMix".encode_utf16()) {
            *o = c;
        }
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: *mut TUID,
        _iid: *mut TUID,
        obj: *mut *mut c_void,
    ) -> tresult {
        if obj.is_null() {
            return kInvalidArgument;
        }
        let made: Option<*mut c_void> = if same(cid, &IMessage::IID) {
            let attrs = ComWrapper::new(AttrList {
                values: RefCell::new(HashMap::new()),
            });
            ComWrapper::new(Message {
                id: RefCell::new(vec![0]),
                attrs,
            })
            .to_com_ptr::<IMessage>()
            .map(|p| p.into_raw() as *mut c_void)
        } else if same(cid, &IAttributeList::IID) {
            ComWrapper::new(AttrList {
                values: RefCell::new(HashMap::new()),
            })
            .to_com_ptr::<IAttributeList>()
            .map(|p| p.into_raw() as *mut c_void)
        } else {
            None
        };
        match made {
            Some(p) => {
                unsafe { *obj = p };
                kResultOk
            }
            None => {
                unsafe { *obj = ptr::null_mut() };
                kNoInterface
            }
        }
    }
}

/// Änderungen, die die Oberfläche des Plugins an seinen Parametern macht. Sie gehen mit
/// dem nächsten Puffer an die Tonberechnung.
#[derive(Default)]
struct Edits {
    pending: Mutex<Vec<(ParamID, ParamValue)>>,
    /// Bittet das Plugin um Neueinrichtung (z. B. neue Verzögerung)?
    restart: AtomicI32,
}

struct Handler {
    edits: Arc<Edits>,
}

impl Class for Handler {
    type Interfaces = (IComponentHandler,);
}

impl IComponentHandlerTrait for Handler {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, id: ParamID, value: ParamValue) -> tresult {
        let mut p = self.edits.pending.lock().unwrap_or_else(|e| e.into_inner());
        match p.iter().position(|e| e.0 == id) {
            Some(i) => p[i].1 = value,
            None if p.len() < 1024 => p.push((id, value)),
            None => return kResultFalse,
        }
        kResultOk
    }

    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn restartComponent(&self, flags: int32) -> tresult {
        self.edits.restart.fetch_or(flags, Ordering::Relaxed);
        kResultOk
    }
}

/// Werte eines Parameters innerhalb eines Puffers.
struct Queue {
    id: Cell<ParamID>,
    points: RefCell<[(int32, ParamValue); MAX_POINTS]>,
    count: Cell<usize>,
}

impl Class for Queue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for Queue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id.get()
    }

    unsafe fn getPointCount(&self) -> int32 {
        self.count.get() as int32
    }

    unsafe fn getPoint(
        &self,
        index: int32,
        sampleOffset: *mut int32,
        value: *mut ParamValue,
    ) -> tresult {
        let i = index as usize;
        if index < 0 || i >= self.count.get() || sampleOffset.is_null() || value.is_null() {
            return kInvalidArgument;
        }
        let (o, v) = self.points.borrow()[i];
        unsafe {
            *sampleOffset = o;
            *value = v;
        }
        kResultOk
    }

    unsafe fn addPoint(
        &self,
        sampleOffset: int32,
        value: ParamValue,
        index: *mut int32,
    ) -> tresult {
        let n = self.count.get();
        if n >= MAX_POINTS {
            return kResultFalse;
        }
        self.points.borrow_mut()[n] = (sampleOffset, value);
        self.count.set(n + 1);
        if !index.is_null() {
            unsafe { *index = n as int32 };
        }
        kResultOk
    }
}

/// Parameteränderungen eines Puffers (fest angelegt, damit der Audio-Thread keinen
/// Speicher anfordert).
struct Changes {
    queues: Vec<ComWrapper<Queue>>,
    used: Cell<usize>,
}

impl Class for Changes {
    type Interfaces = (IParameterChanges,);
}

impl Changes {
    fn new() -> ComWrapper<Changes> {
        let queues = (0..MAX_PARAMS)
            .map(|_| {
                ComWrapper::new(Queue {
                    id: Cell::new(0),
                    points: RefCell::new([(0, 0.0); MAX_POINTS]),
                    count: Cell::new(0),
                })
            })
            .collect();
        ComWrapper::new(Changes {
            queues,
            used: Cell::new(0),
        })
    }

    fn queue_ptr(&self, i: usize) -> *mut IParamValueQueue {
        self.queues
            .get(i)
            .and_then(|q| q.as_com_ref::<IParamValueQueue>())
            .map_or(ptr::null_mut(), |r| r.as_ptr())
    }

    fn clear(&self) {
        for q in &self.queues[..self.used.get()] {
            q.count.set(0);
        }
        self.used.set(0);
    }

    fn add(&self, id: ParamID, value: ParamValue) {
        let mut index = 0;
        let q = unsafe { self.addParameterData(&id, &mut index) };
        if !q.is_null() {
            let mut at = 0;
            unsafe { self.queues[index as usize].addPoint(0, value, &mut at) };
        }
    }
}

impl IParameterChangesTrait for Changes {
    unsafe fn getParameterCount(&self) -> int32 {
        self.used.get() as int32
    }

    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        if index < 0 || index as usize >= self.used.get() {
            return ptr::null_mut();
        }
        self.queue_ptr(index as usize)
    }

    unsafe fn addParameterData(
        &self,
        id: *const ParamID,
        index: *mut int32,
    ) -> *mut IParamValueQueue {
        if id.is_null() {
            return ptr::null_mut();
        }
        let id = unsafe { *id };
        let used = self.used.get();
        let i = match self.queues[..used].iter().position(|q| q.id.get() == id) {
            Some(i) => i,
            None if used < MAX_PARAMS => {
                self.queues[used].id.set(id);
                self.queues[used].count.set(0);
                self.used.set(used + 1);
                used
            }
            None => return ptr::null_mut(),
        };
        if !index.is_null() {
            unsafe { *index = i as int32 };
        }
        self.queue_ptr(i)
    }
}

/// Rahmen für die Oberfläche: Das Plugin bittet hierüber um eine andere Fenstergröße.
struct Frame {
    window: RefCell<Option<Retained<NSWindow>>>,
    /// Gerade ändert das Plugin selbst die Größe (dann nicht zurückmelden).
    resizing: Cell<bool>,
}

impl Class for Frame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for Frame {
    unsafe fn resizeView(&self, view: *mut IPlugView, newSize: *mut ViewRect) -> tresult {
        if view.is_null() || newSize.is_null() {
            return kInvalidArgument;
        }
        let r = unsafe { *newSize };
        let (w, h) = (f64::from(r.right - r.left), f64::from(r.bottom - r.top));
        if let Some(win) = self.window.borrow().as_ref()
            && w >= 1.0
            && h >= 1.0
        {
            self.resizing.set(true);
            win.setContentSize(NSSize::new(w, h));
            self.resizing.set(false);
        }
        let mut r = r;
        unsafe { ((*(*view).vtbl).onSize)(view, &mut r) };
        kResultTrue
    }
}

// ---------- Ein geladenes Plugin ----------

/// Kanäle der Audio-Busse (Haupt-Bus ist jeweils der erste).
#[derive(Debug, Clone, Default)]
struct Buses {
    inputs: Vec<i32>,
    outputs: Vec<i32>,
}

#[derive(Default)]
struct Stats {
    rate: AtomicU64,
    not_ready: Mutex<Option<String>>,
    blocks: AtomicU64,
    errors: AtomicU64,
    last: AtomicI32,
    window: Mutex<String>,
}

static NEXT_WINDOW: AtomicU64 = AtomicU64::new(1);

/// Ein geladenes VST3-Plugin, gemeinsam für Ton- und Bedienteil.
struct Instance {
    id: String,
    window: u64,
    component: ComPtr<IComponent>,
    processor: ComPtr<IAudioProcessor>,
    controller: Option<ComPtr<IEditController>>,
    /// Bedienteil ist ein eigenes Objekt (dann sind beide über Nachrichten verbunden)
    separate: bool,
    connection: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    edits: Arc<Edits>,
    _handler: ComWrapper<Handler>,
    _host: ComWrapper<HostApp>,
    buses: Buses,
    active: AtomicBool,
    processing: AtomicBool,
    stats: Stats,
    _lib: Arc<Library>,
}

unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

impl Instance {
    /// Nur im Haupt-Thread.
    fn stop(&self) {
        unsafe {
            if self.processing.swap(false, Ordering::SeqCst) {
                self.processor.setProcessing(0);
            }
            if self.active.swap(false, Ordering::SeqCst) {
                self.component.setActive(0);
            }
        }
    }

    /// Einstellungen speichern (nur im Haupt-Thread).
    fn save(&self) -> Option<Vec<u8>> {
        let comp = Stream::new(Vec::new());
        if !ok(unsafe { self.component.getState(stream_ptr(&comp)) }) {
            return None;
        }
        let comp = comp.data.take();
        let ctrl = match (&self.controller, self.separate) {
            (Some(c), true) => {
                let s = Stream::new(Vec::new());
                if ok(unsafe { c.getState(stream_ptr(&s)) }) {
                    s.data.take()
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        };
        let mut out = Vec::with_capacity(8 + comp.len() + ctrl.len());
        out.extend_from_slice(STATE_MAGIC);
        out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        out.extend_from_slice(&comp);
        out.extend_from_slice(&ctrl);
        Some(out)
    }

    /// Einstellungen laden (nur im Haupt-Thread).
    fn restore(&self, bytes: &[u8]) -> bool {
        let (comp, ctrl) = match bytes.strip_prefix(STATE_MAGIC) {
            Some(rest) if rest.len() >= 4 => {
                let n = (u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize)
                    .min(rest.len() - 4);
                (&rest[4..4 + n], &rest[4 + n..])
            }
            _ => return false,
        };
        let done = ok(unsafe {
            self.component
                .setState(stream_ptr(&Stream::new(comp.to_vec())))
        });
        if let Some(c) = &self.controller {
            unsafe {
                c.setComponentState(stream_ptr(&Stream::new(comp.to_vec())));
                if !ctrl.is_empty() {
                    c.setState(stream_ptr(&Stream::new(ctrl.to_vec())));
                }
            }
        }
        done
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // Im Haupt-Thread abbauen.
        let parts = Pass((
            self.component.clone(),
            self.processor.clone(),
            self.controller.take(),
            self.separate,
            self.connection.take(),
            self.processing.load(Ordering::SeqCst),
            self.active.load(Ordering::SeqCst),
        ));
        let teardown = move || {
            let (component, processor, controller, separate, connection, processing, active) =
                parts.0;
            unsafe {
                if processing {
                    processor.setProcessing(0);
                }
                if active {
                    component.setActive(0);
                }
                if let Some((a, b)) = &connection {
                    a.disconnect(b.as_ptr());
                    b.disconnect(a.as_ptr());
                }
                if let Some(c) = &controller {
                    c.setComponentHandler(ptr::null_mut());
                    if separate {
                        c.terminate();
                    }
                }
                component.terminate();
            }
            drop((connection, controller, processor, component));
        };
        if host::is_main_thread() {
            teardown();
        } else {
            host::later_on_main(teardown);
        }
    }
}

/// Kanalzahl einer Lautsprecher-Anordnung.
fn channels(arr: SpeakerArrangement) -> i32 {
    arr.count_ones() as i32
}

fn read_buses(component: &ComPtr<IComponent>, dir: i32) -> Vec<i32> {
    let n = unsafe { component.getBusCount(MediaTypes_::kAudio as i32, dir) }.clamp(0, 16);
    (0..n)
        .map(|i| {
            let mut info: BusInfo = unsafe { std::mem::zeroed() };
            if ok(unsafe { component.getBusInfo(MediaTypes_::kAudio as i32, dir, i, &mut info) }) {
                info.channelCount.clamp(0, 64)
            } else {
                0
            }
        })
        .collect()
}

/// Im Haupt-Thread: Plugin anlegen, beide Teile verbinden, Einstellungen laden und auf
/// Stereo einstellen.
fn create(
    lib: Arc<Library>,
    id: String,
    cid: TUID,
    state: Option<Vec<u8>>,
) -> Result<Instance, String> {
    let host_app = ComWrapper::new(HostApp);
    let context = host_app
        .as_com_ref::<IHostApplication>()
        .ok_or("host")?
        .as_ptr() as *mut FUnknown;
    let mut obj: *mut c_void = ptr::null_mut();
    let r = unsafe {
        lib.factory
            .createInstance(cid.as_ptr(), iid::<IComponent>(), &mut obj)
    };
    let component = if ok(r) {
        unsafe { ComPtr::from_raw(obj as *mut IComponent) }
    } else {
        None
    }
    .ok_or("plugin not created")?;
    if !ok(unsafe { component.initialize(context) }) {
        return Err("plugin initialize failed".into());
    }
    let processor = component
        .cast::<IAudioProcessor>()
        .ok_or("no audio processor")?;
    let (controller, separate) = match component.cast::<IEditController>() {
        Some(c) => (Some(c), false),
        None => {
            let mut ccid: TUID = [0; 16];
            let mut obj: *mut c_void = ptr::null_mut();
            let c = if ok(unsafe { component.getControllerClassId(&mut ccid) })
                && ok(unsafe {
                    lib.factory
                        .createInstance(ccid.as_ptr(), iid::<IEditController>(), &mut obj)
                }) {
                unsafe { ComPtr::from_raw(obj as *mut IEditController) }
            } else {
                None
            };
            match c {
                Some(c) if ok(unsafe { c.initialize(context) }) => (Some(c), true),
                _ => (None, false),
            }
        }
    };
    let connection = match (&controller, separate) {
        (Some(c), true) => match (
            component.cast::<IConnectionPoint>(),
            c.cast::<IConnectionPoint>(),
        ) {
            (Some(a), Some(b)) => unsafe {
                a.connect(b.as_ptr());
                b.connect(a.as_ptr());
                Some((a, b))
            },
            _ => None,
        },
        _ => None,
    };
    let edits = Arc::new(Edits::default());
    let handler = ComWrapper::new(Handler {
        edits: edits.clone(),
    });
    if let (Some(c), Some(h)) = (&controller, handler.as_com_ref::<IComponentHandler>()) {
        unsafe { c.setComponentHandler(h.as_ptr()) };
    }
    let mut inst = Instance {
        id,
        window: NEXT_WINDOW.fetch_add(1, Ordering::Relaxed),
        component,
        processor,
        controller,
        separate,
        connection,
        edits,
        _handler: handler,
        _host: host_app,
        buses: Buses::default(),
        active: AtomicBool::new(false),
        processing: AtomicBool::new(false),
        stats: Stats::default(),
        _lib: lib,
    };
    let restored = state.as_deref().is_some_and(|s| inst.restore(s));
    if state.is_some() && !restored {
        warn!("vst3 {}: saved settings not accepted", inst.id);
    }
    if !restored && let Some(c) = &inst.controller {
        // Bedienteil auf den Stand der Tonberechnung bringen.
        let s = Stream::new(Vec::new());
        if ok(unsafe { inst.component.getState(stream_ptr(&s)) }) {
            s.pos.set(0);
            unsafe { c.setComponentState(stream_ptr(&s)) };
        }
    }
    // Stereo für die Haupt-Busse, die übrigen wie vom Plugin vorgeschlagen.
    let (ins, outs) = (
        read_buses(&inst.component, BusDirections_::kInput as i32),
        read_buses(&inst.component, BusDirections_::kOutput as i32),
    );
    if ins.is_empty() || outs.is_empty() {
        return Err("no audio input or output".into());
    }
    let arrangement = |dir: i32, n: usize| -> Vec<SpeakerArrangement> {
        (0..n)
            .map(|i| {
                let mut a: SpeakerArrangement = 0;
                if i == 0 || !ok(unsafe { inst.processor.getBusArrangement(dir, i as i32, &mut a) })
                {
                    SpeakerArr::kStereo
                } else {
                    a
                }
            })
            .collect()
    };
    let (mut in_arr, mut out_arr) = (
        arrangement(BusDirections_::kInput as i32, ins.len()),
        arrangement(BusDirections_::kOutput as i32, outs.len()),
    );
    let accepted = unsafe {
        inst.processor.setBusArrangements(
            in_arr.as_mut_ptr(),
            in_arr.len() as i32,
            out_arr.as_mut_ptr(),
            out_arr.len() as i32,
        )
    };
    let read_back = |dir: i32, fallback: &[i32]| -> Vec<i32> {
        fallback
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let mut a: SpeakerArrangement = 0;
                if ok(unsafe { inst.processor.getBusArrangement(dir, i as i32, &mut a) }) && a != 0
                {
                    channels(a)
                } else {
                    *f
                }
            })
            .collect()
    };
    let buses = Buses {
        inputs: read_back(BusDirections_::kInput as i32, &ins),
        outputs: read_back(BusDirections_::kOutput as i32, &outs),
    };
    if accepted != kResultTrue {
        info!(
            "vst3 {}: stereo not accepted, using {:?} in, {:?} out",
            inst.id, buses.inputs, buses.outputs
        );
    }
    if buses.inputs[0] == 0 || buses.outputs[0] == 0 {
        return Err("no audio input or output".into());
    }
    unsafe {
        inst.component.activateBus(
            MediaTypes_::kAudio as i32,
            BusDirections_::kInput as i32,
            0,
            1,
        );
        inst.component.activateBus(
            MediaTypes_::kAudio as i32,
            BusDirections_::kOutput as i32,
            0,
            1,
        );
    }
    inst.buses = buses;
    Ok(inst)
}

fn instantiate(id: &str, state: Option<&str>) -> Result<Instance, String> {
    let cid = id
        .strip_prefix("vst3:")
        .and_then(parse_hex)
        .ok_or("not a VST3 plugin")?;
    let path = crate::scan::bundle_of(id).ok_or("not found")?;
    let lib = library(&path)?;
    let state = state.and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok());
    let id = id.to_string();
    host::on_main(MAIN_TIMEOUT, move || create(lib, id, cid, state)).ok_or("no time for loading")?
}

/// Ein VST3-Plugin laden (wartet höchstens [`MAIN_TIMEOUT`] auf den Haupt-Thread).
pub fn load(slot: &Slot) -> Result<Loaded, String> {
    let started = Instant::now();
    let inst = instantiate(&slot.id, slot.state.as_deref())?;
    info!(
        "vst3 {} loaded in {} ms (buses in {:?}, out {:?}, separate controller: {})",
        slot.id,
        started.elapsed().as_millis(),
        inst.buses.inputs,
        inst.buses.outputs,
        inst.separate
    );
    let inst = Arc::new(inst);
    Ok(Loaded {
        effect: Box::new(Vst3Effect::new(inst.clone())),
        control: Box::new(Vst3Control { inst }),
    })
}

// ---------- Ton ----------

struct Vst3Effect {
    inst: Arc<Instance>,
    in_ptrs: Vec<Vec<*mut f32>>,
    out_ptrs: Vec<Vec<*mut f32>>,
    ins: Vec<AudioBusBuffers>,
    outs: Vec<AudioBusBuffers>,
    zero: Vec<f32>,
    trash: Vec<f32>,
    mono: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    max_frames: usize,
    time: i64,
    rate: f64,
    latency: f64,
    context: Box<ProcessContext>,
    changes: ComWrapper<Changes>,
    out_changes: ComWrapper<Changes>,
}

unsafe impl Send for Vst3Effect {}

impl Vst3Effect {
    fn new(inst: Arc<Instance>) -> Self {
        Self {
            inst,
            in_ptrs: Vec::new(),
            out_ptrs: Vec::new(),
            ins: Vec::new(),
            outs: Vec::new(),
            zero: Vec::new(),
            trash: Vec::new(),
            mono: Vec::new(),
            out_l: Vec::new(),
            out_r: Vec::new(),
            max_frames: 0,
            time: 0,
            rate: 0.0,
            latency: 0.0,
            context: Box::new(unsafe { std::mem::zeroed() }),
            changes: Changes::new(),
            out_changes: Changes::new(),
        }
    }

    fn buffers(&mut self, max_frames: usize) {
        self.zero = vec![0.0; max_frames];
        self.trash = vec![0.0; max_frames];
        self.mono = vec![0.0; max_frames];
        self.out_l = vec![0.0; max_frames];
        self.out_r = vec![0.0; max_frames];
        let b = self.inst.buses.clone();
        let (zero, trash) = (self.zero.as_mut_ptr(), self.trash.as_mut_ptr());
        self.in_ptrs = b.inputs.iter().map(|c| vec![zero; *c as usize]).collect();
        self.out_ptrs = b.outputs.iter().map(|c| vec![trash; *c as usize]).collect();
        let main = &mut self.out_ptrs[0];
        main[0] = self.out_l.as_mut_ptr();
        if main.len() > 1 {
            main[1] = self.out_r.as_mut_ptr();
        }
        let bus = |ptrs: &mut Vec<*mut f32>| AudioBusBuffers {
            numChannels: ptrs.len() as i32,
            silenceFlags: 0,
            __field0: AudioBusBuffers__type0 {
                channelBuffers32: ptrs.as_mut_ptr(),
            },
        };
        self.ins = self.in_ptrs.iter_mut().map(bus).collect();
        self.outs = self.out_ptrs.iter_mut().map(bus).collect();
        self.max_frames = max_frames;
    }

    fn render(&mut self, left: &mut [f32], right: &mut [f32]) -> tresult {
        let n = left.len().min(right.len()).min(self.max_frames);
        if n == 0 {
            return kResultOk;
        }
        // Änderungen aus der Oberfläche mitgeben (nicht warten, wenn gerade gesperrt).
        self.changes.clear();
        if let Ok(mut p) = self.inst.edits.pending.try_lock() {
            for (id, v) in p.drain(..) {
                self.changes.add(id, v);
            }
        }
        self.out_changes.clear();
        let main = &mut self.in_ptrs[0];
        if main.len() == 1 {
            for i in 0..n {
                self.mono[i] = 0.5 * (left[i] + right[i]);
            }
            main[0] = self.mono.as_mut_ptr();
        } else {
            main[0] = left.as_mut_ptr();
            main[1] = right.as_mut_ptr();
        }
        let c = &mut self.context;
        c.sampleRate = self.rate;
        c.projectTimeSamples = self.time;
        c.continousTimeSamples = self.time;
        c.tempo = 120.0;
        c.timeSigNumerator = 4;
        c.timeSigDenominator = 4;
        let changes = self
            .changes
            .as_com_ref::<IParameterChanges>()
            .map_or(ptr::null_mut(), |r| r.as_ptr());
        let out_changes = self
            .out_changes
            .as_com_ref::<IParameterChanges>()
            .map_or(ptr::null_mut(), |r| r.as_ptr());
        let mut data = ProcessData {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: n as i32,
            numInputs: self.ins.len() as i32,
            numOutputs: self.outs.len() as i32,
            inputs: self.ins.as_mut_ptr(),
            outputs: self.outs.as_mut_ptr(),
            inputParameterChanges: changes,
            outputParameterChanges: out_changes,
            inputEvents: ptr::null_mut(),
            outputEvents: ptr::null_mut(),
            processContext: &mut **c,
        };
        let r = unsafe { self.inst.processor.process(&mut data) };
        self.time += n as i64;
        let zero = self.zero.as_mut_ptr();
        for p in self.in_ptrs[0].iter_mut() {
            *p = zero;
        }
        if r != kResultOk {
            return r;
        }
        let stereo = self.out_ptrs[0].len() > 1;
        left[..n].copy_from_slice(&self.out_l[..n]);
        right[..n].copy_from_slice(if stereo {
            &self.out_r[..n]
        } else {
            &self.out_l[..n]
        });
        kResultOk
    }
}

impl Effect for Vst3Effect {
    fn prepare(&mut self, sample_rate: f64, max_frames: usize) -> Result<(), String> {
        let inst = Pass(self.inst.clone());
        let r = host::on_main(MAIN_TIMEOUT, move || {
            let inst = inst.0;
            inst.stop();
            let mut setup = ProcessSetup {
                processMode: ProcessModes_::kRealtime as i32,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
                maxSamplesPerBlock: max_frames as i32,
                sampleRate: sample_rate,
            };
            unsafe {
                if inst
                    .processor
                    .canProcessSampleSize(SymbolicSampleSizes_::kSample32 as i32)
                    != kResultTrue
                {
                    return Err("no 32-bit processing".to_string());
                }
                if !ok(inst.processor.setupProcessing(&mut setup)) {
                    return Err("setupProcessing failed".to_string());
                }
                if !ok(inst.component.setActive(1)) {
                    return Err("setActive failed".to_string());
                }
                inst.active.store(true, Ordering::SeqCst);
                // Manche Plugins melden hier „nicht umgesetzt“: Das ist erlaubt.
                let p = inst.processor.setProcessing(1);
                if p != kResultOk && p != kNotImplemented && p != kResultFalse {
                    return Err(format!("setProcessing failed ({p})"));
                }
                inst.processing.store(true, Ordering::SeqCst);
                Ok(inst.processor.getLatencySamples())
            }
        });
        let r = match r {
            Some(Ok(samples)) => {
                self.latency = f64::from(samples) / sample_rate;
                self.rate = sample_rate;
                self.buffers(max_frames);
                self.time = 0;
                Ok(())
            }
            Some(Err(e)) => Err(e),
            None => Err("no time for activating".to_string()),
        };
        let s = &self.inst.stats;
        match &r {
            Ok(()) => info!(
                "vst3 {} ready at {sample_rate} Hz, latency {:.1} ms",
                self.inst.id,
                self.latency * 1000.0
            ),
            Err(e) => warn!("vst3 {} not ready at {sample_rate} Hz: {e}", self.inst.id),
        }
        s.rate.store(
            if r.is_ok() { sample_rate.to_bits() } else { 0 },
            Ordering::Relaxed,
        );
        s.last.store(0, Ordering::Relaxed);
        *s.not_ready.lock().unwrap_or_else(|e| e.into_inner()) = r.clone().err();
        r
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) -> bool {
        let r = self.render(left, right);
        let s = &self.inst.stats;
        s.blocks.fetch_add(1, Ordering::Relaxed);
        s.last.store(r, Ordering::Relaxed);
        if r != kResultOk {
            s.errors.fetch_add(1, Ordering::Relaxed);
        }
        r == kResultOk
    }

    fn latency(&self) -> f64 {
        self.latency
    }
}

// ---------- Bedienung und Fenster ----------

/// Eine offene Oberfläche (nur im Haupt-Thread).
struct Gui {
    win: EditorWindow,
    view: ComPtr<IPlugView>,
    frame: ComWrapper<Frame>,
    _inst: Arc<Instance>,
}

thread_local! {
    static GUIS: RefCell<HashMap<u64, Gui>> = RefCell::new(HashMap::new());
}

struct Vst3Control {
    inst: Arc<Instance>,
}

impl Control for Vst3Control {
    fn state(&self) -> Option<String> {
        let inst = Pass(self.inst.clone());
        let bytes = host::on_main(Duration::from_secs(2), move || inst.0.save()).flatten()?;
        Some(base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    fn open_window(&self, title: &str) -> Result<(), String> {
        if self.inst.controller.is_none() {
            return Err(volmix_core::i18n::text("error.pluginNoWindow", &[]));
        }
        let (inst, title) = (Pass(self.inst.clone()), title.to_string());
        host::later_on_main(move || show_gui(inst.0, &title));
        Ok(())
    }

    fn health(&self) -> Health {
        let s = &self.inst.stats;
        if let Some(e) = s
            .not_ready
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return Health {
                broken: true,
                detail: format!("not ready: {e}"),
            };
        }
        let rate = f64::from_bits(s.rate.load(Ordering::Relaxed));
        let last = s.last.load(Ordering::Relaxed);
        let detail = format!(
            "vst3, {rate} Hz, buses in {:?} out {:?}, buffers {}, errors {}, last result {last}, restart flags {}, window: {}",
            self.inst.buses.inputs,
            self.inst.buses.outputs,
            s.blocks.load(Ordering::Relaxed),
            s.errors.load(Ordering::Relaxed),
            self.inst.edits.restart.load(Ordering::Relaxed),
            *s.window.lock().unwrap_or_else(|e| e.into_inner()),
        );
        Health {
            broken: last != kResultOk,
            detail,
        }
    }
}

impl Drop for Vst3Control {
    fn drop(&mut self) {
        let window = self.inst.window;
        host::later_on_main(move || close_gui(window));
    }
}

fn show_gui(inst: Arc<Instance>, title: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let id = inst.window;
    let shown = GUIS.with(|g| {
        g.borrow().get(&id).map(|gui| {
            gui.win.set_title(title);
            gui.win.show(mtm);
        })
    });
    if shown.is_some() {
        return;
    }
    match build_gui(inst.clone(), title, mtm) {
        Ok(gui) => {
            let size = gui.win.content_size();
            *inst.stats.window.lock().unwrap_or_else(|e| e.into_inner()) =
                format!("own, {:.0}×{:.0}", size.0, size.1);
            info!("vst3 {}: window open, {:.0}×{:.0}", inst.id, size.0, size.1);
            gui.win.show(mtm);
            GUIS.with(|g| g.borrow_mut().insert(id, gui));
        }
        Err(e) => {
            *inst.stats.window.lock().unwrap_or_else(|e| e.into_inner()) = format!("failed: {e}");
            warn!("vst3 {}: no window: {e}", inst.id);
        }
    }
}

/// Im Haupt-Thread: Fenster bauen und die Oberfläche des Plugins hineinsetzen (noch
/// nicht sichtbar).
fn build_gui(inst: Arc<Instance>, title: &str, mtm: MainThreadMarker) -> Result<Gui, String> {
    let controller = inst.controller.as_ref().ok_or("plugin has no window")?;
    let raw = unsafe { controller.createView(c"editor".as_ptr()) };
    let view = unsafe { ComPtr::from_raw(raw) }.ok_or("plugin has no window")?;
    if unsafe { view.isPlatformTypeSupported(kPlatformTypeNSView) } != kResultTrue {
        return Err("no NSView window".into());
    }
    let mut rect = ViewRect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let (w, h) = if ok(unsafe { view.getSize(&mut rect) }) {
        (rect.right - rect.left, rect.bottom - rect.top)
    } else {
        (480, 320)
    };
    let resizable = unsafe { view.canResize() } == kResultTrue;
    let frame = ComWrapper::new(Frame {
        window: RefCell::new(None),
        resizing: Cell::new(false),
    });
    let id = inst.window;
    let (resize_view, resize_frame) = (Pass(view.clone()), Pass(frame.clone()));
    let win = EditorWindow::new(
        mtm,
        title,
        (f64::from(w), f64::from(h)),
        resizable,
        move || host::later_on_main(move || close_gui(id)),
        move |w, h| {
            if resize_frame.0.resizing.get() {
                return;
            }
            let mut r = ViewRect {
                left: 0,
                top: 0,
                right: w.round() as i32,
                bottom: h.round() as i32,
            };
            let view = &resize_view.0;
            unsafe {
                view.checkSizeConstraint(&mut r);
                view.onSize(&mut r);
            }
        },
    );
    *frame.window.borrow_mut() = Some(win.window.clone());
    if let Some(f) = frame.as_com_ref::<IPlugFrame>() {
        unsafe { view.setFrame(f.as_ptr()) };
    }
    if !ok(unsafe { view.attached(win.view_ptr(), kPlatformTypeNSView) }) {
        unsafe { view.setFrame(ptr::null_mut()) };
        win.close();
        return Err("plugin did not attach its window".into());
    }
    Ok(Gui {
        win,
        view,
        frame,
        _inst: inst,
    })
}

fn close_gui(id: u64) {
    let Some(gui) = GUIS.with(|g| g.borrow_mut().remove(&id)) else {
        return;
    };
    unsafe {
        gui.view.removed();
        gui.view.setFrame(ptr::null_mut());
    }
    *gui.frame.window.borrow_mut() = None;
    gui.win.close();
}

// ---------- Prüfung ----------

/// Für die Plugin-Prüfung: Plugin laden, Fenster bauen (ohne es zu zeigen) und wieder
/// abbauen.
pub fn check(p: &PluginInfo, mtm: MainThreadMarker) -> Result<(Loaded, String), String> {
    let inst = Arc::new(instantiate(&p.id, None)?);
    let window = if inst.controller.is_none() {
        "no window".to_string()
    } else {
        match build_gui(inst.clone(), &p.name, mtm) {
            Ok(gui) => {
                let (w, h) = gui.win.content_size();
                unsafe {
                    gui.view.removed();
                    gui.view.setFrame(ptr::null_mut());
                }
                *gui.frame.window.borrow_mut() = None;
                gui.win.close();
                format!(
                    "plugin view {w:.0}×{h:.0}{}",
                    if w < 80.0 || h < 60.0 {
                        " ⚠ empty"
                    } else {
                        ""
                    }
                )
            }
            Err(e) => format!("⚠ {e}"),
        }
    };
    Ok((
        Loaded {
            effect: Box::new(Vst3Effect::new(inst.clone())),
            control: Box::new(Vst3Control { inst }),
        },
        window,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_categories() {
        let cid: TUID = [
            0x72, -0x3c, -0x25, 0x71, 0x7a, 0x4d, 0x45, -0x66, -0x49, 0x7e, 0x51, 0x74, 0x5d,
            -0x7c, -0x4d, -0x63,
        ];
        let h = hex(&cid);
        assert_eq!(h, "72C4DB717A4D459AB77E51745D84B39D");
        assert_eq!(parse_hex(&h), Some(cid));
        assert_eq!(parse_hex(&h.to_lowercase()), Some(cid));
        assert!(parse_hex("72C4").is_none() && parse_hex(&"ä".repeat(16)).is_none());
        assert!(volmix_core::fx::valid_id(&format!("vst3:{h}")));
        assert!(
            is_effect("Fx|EQ")
                && is_effect("")
                && is_effect("Fx|Instrument")
                && is_effect("Analyzer")
        );
        assert!(!is_effect("Instrument|Synth") && !is_effect("Instrument"));
    }

    #[test]
    fn stream_and_state_format() {
        let s = Stream::new(Vec::new());
        let mut n = 0;
        unsafe {
            s.write(b"abcdef".as_ptr() as *mut c_void, 6, &mut n);
            assert_eq!(n, 6);
            let mut at = 0;
            s.seek(2, IBStream_::IStreamSeekMode_::kIBSeekSet as i32, &mut at);
            let mut buf = [0u8; 10];
            s.read(buf.as_mut_ptr() as *mut c_void, 10, &mut n);
            assert_eq!((at, n, &buf[..4]), (2, 4, &b"cdef"[..]));
            s.read(buf.as_mut_ptr() as *mut c_void, 10, &mut n);
            assert_eq!(n, 0, "am Ende");
            s.seek(-1, IBStream_::IStreamSeekMode_::kIBSeekEnd as i32, &mut at);
            assert_eq!(at, 5);
        }
    }
}
