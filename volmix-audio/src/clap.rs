//! CLAP-Plugins: finden, laden, im Audio-Thread einsetzen, Fenster zeigen.
//!
//! Dies ist der Adapter für das Format CLAP (https://cleveraudio.org). Die Kette, das
//! Speichern und alle Entscheidungen liegen in `volmix_core::fx`. CLAP-Plugins laufen im
//! VolMix-Prozess; gesucht wird in einem eigenen Prozess (siehe `scan.rs`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::{clap_event_header, clap_input_events, clap_output_events};
use clap_sys::ext::audio_ports::{
    CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS, clap_audio_port_info, clap_host_audio_ports,
    clap_plugin_audio_ports,
};
use clap_sys::ext::gui::{
    CLAP_EXT_GUI, CLAP_WINDOW_API_COCOA, clap_host_gui, clap_plugin_gui, clap_window,
    clap_window_handle,
};
use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_host_latency, clap_plugin_latency};
use clap_sys::ext::log::{
    CLAP_EXT_LOG, CLAP_LOG_ERROR, CLAP_LOG_FATAL, CLAP_LOG_WARNING, clap_host_log,
    clap_log_severity,
};
use clap_sys::ext::params::{
    CLAP_EXT_PARAMS, clap_host_params, clap_param_clear_flags, clap_param_rescan_flags,
};
use clap_sys::ext::state::{CLAP_EXT_STATE, clap_host_state, clap_plugin_state};
use clap_sys::ext::thread_check::{CLAP_EXT_THREAD_CHECK, clap_host_thread_check};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::plugin_features::CLAP_PLUGIN_FEATURE_AUDIO_EFFECT;
use clap_sys::process::{CLAP_PROCESS_ERROR, clap_process};
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::{CLAP_VERSION, clap_version_is_compatible};
use log::{info, warn};
use objc2::MainThreadMarker;
use volmix_core::fx::{Control, Effect, Health, Loaded, PluginInfo, Slot};

use crate::host::{self, EditorWindow, MAIN_TIMEOUT, Pass};

/// Höchstens so groß dürfen gespeicherte Einstellungen werden.
const MAX_STATE: usize = 3 << 20;

thread_local! {
    /// Läuft dieser Thread gerade im Ton (für die Frage des Plugins „bin ich im Audio-Thread?“)?
    static AUDIO: Cell<bool> = const { Cell::new(false) };
}

fn text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }
        .to_string_lossy()
        .trim()
        .chars()
        .take(200)
        .collect()
}

// ---------- Bundle und Fabrik ----------

/// Ein geöffnetes CLAP-Bundle mit seiner Plugin-Fabrik.
struct Library {
    factory: *const clap_plugin_factory,
}

unsafe impl Send for Library {}
unsafe impl Sync for Library {}

static LIBRARIES: LazyLock<Mutex<HashMap<PathBuf, Arc<Library>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Bundle laden und einmal einrichten (`clap_entry.init`). Bleibt geladen.
fn library(path: &Path) -> Result<Arc<Library>, String> {
    let mut libs = LIBRARIES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = libs.get(path) {
        return Ok(l.clone());
    }
    let bundle = host::open_bundle(path)?;
    let entry = bundle.data("clap_entry") as *const clap_plugin_entry;
    if entry.is_null() {
        return Err("no clap_entry".into());
    }
    let e = unsafe { &*entry };
    if !clap_version_is_compatible(e.clap_version) {
        return Err(format!(
            "CLAP version {}.{} not supported",
            e.clap_version.major, e.clap_version.minor
        ));
    }
    let (Some(init), Some(get_factory)) = (e.init, e.get_factory) else {
        return Err("clap_entry incomplete".into());
    };
    if !unsafe { init(bundle.path_cstring().as_ptr()) } {
        return Err("clap_entry.init failed".into());
    }
    let factory =
        unsafe { get_factory(CLAP_PLUGIN_FACTORY_ID.as_ptr()) } as *const clap_plugin_factory;
    if factory.is_null() {
        return Err("no plugin factory".into());
    }
    let lib = Arc::new(Library { factory });
    libs.insert(path.to_path_buf(), lib.clone());
    Ok(lib)
}

impl Library {
    fn descriptors(&self) -> Vec<&clap_plugin_descriptor> {
        let f = unsafe { &*self.factory };
        let (Some(count), Some(get)) = (f.get_plugin_count, f.get_plugin_descriptor) else {
            return Vec::new();
        };
        (0..unsafe { count(self.factory) })
            .filter_map(|i| unsafe { get(self.factory, i).as_ref() })
            .collect()
    }
}

/// Hat das Plugin diese Eigenschaft (z. B. „audio-effect“)?
fn has_feature(d: &clap_plugin_descriptor, feature: &CStr) -> bool {
    let mut p = d.features;
    if p.is_null() {
        return false;
    }
    for _ in 0..256 {
        let f = unsafe { *p };
        if f.is_null() {
            return false;
        }
        if unsafe { CStr::from_ptr(f) } == feature {
            return true;
        }
        p = unsafe { p.add(1) };
    }
    false
}

/// Im Such-Prozess: die Effekte eines CLAP-Bundles.
pub fn describe(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let lib = library(path)?;
    Ok(lib
        .descriptors()
        .into_iter()
        .filter(|d| {
            clap_version_is_compatible(d.clap_version)
                && has_feature(d, CLAP_PLUGIN_FEATURE_AUDIO_EFFECT)
        })
        .filter_map(|d| {
            let id = text(d.id);
            let name = text(d.name);
            (!id.is_empty()).then(|| PluginInfo {
                id: format!("clap:{id}"),
                name: if name.is_empty() { id } else { name },
                maker: text(d.vendor),
            })
        })
        .collect())
}

// ---------- Was VolMix dem Plugin anbietet (clap_host) ----------

/// Unsere Seite für ein geladenes Plugin. Liegt fest im Speicher (Arc), solange das
/// Plugin lebt; `host.host_data` zeigt hierher.
struct HostData {
    host: clap_host,
    plugin: AtomicPtr<clap_plugin>,
    /// Plugin wird gerade abgebaut: keine Rückrufe mehr.
    gone: AtomicBool,
    callback_pending: AtomicBool,
    /// Kennung des Fensters (für „bitte größer/kleiner“)
    window: u64,
    id: String,
    restart_noted: AtomicBool,
}

unsafe impl Send for HostData {}
unsafe impl Sync for HostData {}

static NEXT_WINDOW: AtomicU64 = AtomicU64::new(1);

impl HostData {
    fn new(id: &str) -> Arc<HostData> {
        let host = clap_host {
            clap_version: CLAP_VERSION,
            host_data: ptr::null_mut(),
            name: c"VolMix".as_ptr(),
            vendor: c"VolMix".as_ptr(),
            url: c"https://github.com/Namisabot/VolMix".as_ptr(),
            version: c"1".as_ptr(),
            get_extension: Some(host_get_extension),
            request_restart: Some(host_request_restart),
            request_process: Some(host_request_process),
            request_callback: Some(host_request_callback),
        };
        let data = Arc::new(HostData {
            host,
            plugin: AtomicPtr::new(ptr::null_mut()),
            gone: AtomicBool::new(false),
            callback_pending: AtomicBool::new(false),
            window: NEXT_WINDOW.fetch_add(1, Ordering::Relaxed),
            id: id.to_string(),
            restart_noted: AtomicBool::new(false),
        });
        // Erst jetzt steht fest, wo die Daten liegen.
        let p = Arc::as_ptr(&data) as *mut HostData;
        unsafe { (*p).host.host_data = p as *mut c_void };
        data
    }

    fn host_ptr(&self) -> *const clap_host {
        &self.host
    }
}

/// Unsere Daten hinter einem `clap_host`-Zeiger (vom Plugin übergeben).
unsafe fn data<'a>(host: *const clap_host) -> Option<&'a HostData> {
    if host.is_null() {
        return None;
    }
    unsafe { ((*host).host_data as *const HostData).as_ref() }
}

static THREAD_CHECK: clap_host_thread_check = clap_host_thread_check {
    is_main_thread: Some(host_is_main),
    is_audio_thread: Some(host_is_audio),
};
static HOST_GUI: clap_host_gui = clap_host_gui {
    resize_hints_changed: Some(host_gui_hints),
    request_resize: Some(host_gui_resize),
    request_show: Some(host_gui_show),
    request_hide: Some(host_gui_hide),
    closed: Some(host_gui_closed),
};
static HOST_LATENCY: clap_host_latency = clap_host_latency {
    changed: Some(host_noop),
};
static HOST_STATE: clap_host_state = clap_host_state {
    mark_dirty: Some(host_noop),
};
static HOST_PARAMS: clap_host_params = clap_host_params {
    rescan: Some(host_params_rescan),
    clear: Some(host_params_clear),
    request_flush: Some(host_noop),
};
static HOST_PORTS: clap_host_audio_ports = clap_host_audio_ports {
    is_rescan_flag_supported: Some(host_ports_flag),
    rescan: Some(host_ports_rescan),
};
static HOST_LOG: clap_host_log = clap_host_log {
    log: Some(host_log),
};

unsafe extern "C" fn host_get_extension(
    _host: *const clap_host,
    id: *const c_char,
) -> *const c_void {
    if id.is_null() {
        return ptr::null();
    }
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_THREAD_CHECK {
        &THREAD_CHECK as *const _ as *const c_void
    } else if id == CLAP_EXT_GUI {
        &HOST_GUI as *const _ as *const c_void
    } else if id == CLAP_EXT_LATENCY {
        &HOST_LATENCY as *const _ as *const c_void
    } else if id == CLAP_EXT_STATE {
        &HOST_STATE as *const _ as *const c_void
    } else if id == CLAP_EXT_PARAMS {
        &HOST_PARAMS as *const _ as *const c_void
    } else if id == CLAP_EXT_AUDIO_PORTS {
        &HOST_PORTS as *const _ as *const c_void
    } else if id == CLAP_EXT_LOG {
        &HOST_LOG as *const _ as *const c_void
    } else {
        ptr::null()
    }
}

unsafe extern "C" fn host_request_restart(host: *const clap_host) {
    // Neu einrichten geschieht beim nächsten Wechsel der Abtastrate; hier nur vermerken.
    if let Some(d) = unsafe { data(host) }
        && !d.restart_noted.swap(true, Ordering::Relaxed)
        && !AUDIO.with(Cell::get)
    {
        info!("clap {}: asks for a restart", d.id);
    }
}

unsafe extern "C" fn host_request_process(_host: *const clap_host) {}

unsafe extern "C" fn host_request_callback(host: *const clap_host) {
    let Some(d) = (unsafe { data(host) }) else {
        return;
    };
    if d.gone.load(Ordering::SeqCst) || d.callback_pending.swap(true, Ordering::SeqCst) {
        return;
    }
    // Das Plugin am Leben halten, bis der Rückruf im Haupt-Thread läuft.
    let arc = unsafe {
        Arc::increment_strong_count(d as *const HostData);
        Arc::from_raw(d as *const HostData)
    };
    host::later_on_main(move || {
        arc.callback_pending.store(false, Ordering::SeqCst);
        let plugin = arc.plugin.load(Ordering::SeqCst);
        if arc.gone.load(Ordering::SeqCst) || plugin.is_null() {
            return;
        }
        if let Some(f) = unsafe { (*plugin).on_main_thread } {
            unsafe { f(plugin) };
        }
    });
}

unsafe extern "C" fn host_is_main(_host: *const clap_host) -> bool {
    host::is_main_thread()
}

unsafe extern "C" fn host_is_audio(_host: *const clap_host) -> bool {
    AUDIO.with(Cell::get)
}

unsafe extern "C" fn host_noop(_host: *const clap_host) {}

unsafe extern "C" fn host_params_rescan(_host: *const clap_host, _flags: clap_param_rescan_flags) {}

unsafe extern "C" fn host_params_clear(
    _host: *const clap_host,
    _id: clap_id,
    _flags: clap_param_clear_flags,
) {
}

unsafe extern "C" fn host_ports_flag(_host: *const clap_host, _flag: u32) -> bool {
    false
}

unsafe extern "C" fn host_ports_rescan(_host: *const clap_host, _flags: u32) {}

unsafe extern "C" fn host_log(
    host: *const clap_host,
    severity: clap_log_severity,
    msg: *const c_char,
) {
    // Nicht aus dem Audio-Thread schreiben (das Protokoll fordert Speicher an).
    if AUDIO.with(Cell::get)
        || !matches!(severity, CLAP_LOG_WARNING | CLAP_LOG_ERROR | CLAP_LOG_FATAL)
    {
        return;
    }
    let id = unsafe { data(host) }
        .map(|d| d.id.clone())
        .unwrap_or_default();
    // Beliebiger Text des Plugins: bleibt im Protokoll, kommt nicht in den Fehlerbericht.
    warn!(target: volmix_core::report::PLUGIN_MESSAGES, "clap {id} says: {}", text(msg));
}

unsafe extern "C" fn host_gui_hints(_host: *const clap_host) {}

unsafe extern "C" fn host_gui_resize(host: *const clap_host, width: u32, height: u32) -> bool {
    let Some(d) = (unsafe { data(host) }) else {
        return false;
    };
    let window = d.window;
    host::later_on_main(move || {
        GUIS.with(|g| {
            if let Some(gui) = g.borrow().get(&window) {
                gui.win
                    .set_content_size(f64::from(width), f64::from(height));
            }
        });
    });
    true
}

unsafe extern "C" fn host_gui_show(_host: *const clap_host) -> bool {
    false
}

unsafe extern "C" fn host_gui_hide(_host: *const clap_host) -> bool {
    false
}

unsafe extern "C" fn host_gui_closed(_host: *const clap_host, _was_destroyed: bool) {}

// ---------- Einstellungen als Datenstrom ----------

unsafe extern "C" fn stream_write(
    stream: *const clap_ostream,
    buffer: *const c_void,
    size: u64,
) -> i64 {
    let out = unsafe { &mut *((*stream).ctx as *mut Vec<u8>) };
    let size = size as usize;
    if buffer.is_null() || out.len() + size > MAX_STATE {
        return -1;
    }
    out.extend_from_slice(unsafe { std::slice::from_raw_parts(buffer as *const u8, size) });
    size as i64
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

unsafe extern "C" fn stream_read(
    stream: *const clap_istream,
    buffer: *mut c_void,
    size: u64,
) -> i64 {
    let r = unsafe { &mut *((*stream).ctx as *mut Reader) };
    if buffer.is_null() {
        return -1;
    }
    let n = (size as usize).min(r.data.len() - r.pos);
    unsafe { ptr::copy_nonoverlapping(r.data.as_ptr().add(r.pos), buffer as *mut u8, n) };
    r.pos += n;
    n as i64
}

// ---------- Ein geladenes Plugin ----------

/// Kanäle der Audio-Anschlüsse und welcher der Hauptanschluss ist.
#[derive(Debug, Clone, Default)]
struct Ports {
    inputs: Vec<u32>,
    outputs: Vec<u32>,
    main_in: usize,
    main_out: usize,
}

/// Was ein Plugin erlebt, für Anzeige und Fehlerbericht.
#[derive(Default)]
struct Stats {
    rate: AtomicU64,
    not_ready: Mutex<Option<String>>,
    blocks: AtomicU64,
    errors: AtomicU64,
    last: AtomicI32,
    window: Mutex<String>,
}

/// Ein geladenes CLAP-Plugin, gemeinsam für Ton- und Bedienteil.
struct Instance {
    data: Arc<HostData>,
    plugin: *const clap_plugin,
    gui: *const clap_plugin_gui,
    state: *const clap_plugin_state,
    latency: *const clap_plugin_latency,
    ports: Ports,
    active: AtomicBool,
    processing: AtomicBool,
    stats: Stats,
    _lib: Arc<Library>,
}

unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

impl Instance {
    fn plugin(&self) -> &clap_plugin {
        unsafe { &*self.plugin }
    }

    /// Nur im Haupt-Thread.
    fn deactivate(&self) {
        if self.active.swap(false, Ordering::SeqCst)
            && let Some(f) = self.plugin().deactivate
        {
            unsafe { f(self.plugin) };
        }
    }

    /// Einstellungen speichern (nur im Haupt-Thread).
    fn save(&self) -> Option<Vec<u8>> {
        let save = unsafe { self.state.as_ref() }?.save?;
        let mut out: Vec<u8> = Vec::new();
        let stream = clap_ostream {
            ctx: &mut out as *mut Vec<u8> as *mut c_void,
            write: Some(stream_write),
        };
        (unsafe { save(self.plugin, &stream) } && !out.is_empty()).then_some(out)
    }

    /// Einstellungen laden (nur im Haupt-Thread).
    fn restore(&self, bytes: &[u8]) -> bool {
        let Some(load) = unsafe { self.state.as_ref() }.and_then(|s| s.load) else {
            return false;
        };
        let mut reader = Reader {
            data: bytes,
            pos: 0,
        };
        let stream = clap_istream {
            ctx: &mut reader as *mut Reader as *mut c_void,
            read: Some(stream_read),
        };
        unsafe { load(self.plugin, &stream) }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let plugin = Pass(self.plugin);
        let active = self.active.load(Ordering::SeqCst);
        let data = self.data.clone();
        data.gone.store(true, Ordering::SeqCst);
        let destroy = move || {
            let p = plugin.0;
            unsafe {
                if active && let Some(f) = (*p).deactivate {
                    f(p);
                }
                if let Some(f) = (*p).destroy {
                    f(p);
                }
            }
            data.plugin.store(ptr::null_mut(), Ordering::SeqCst);
            drop(data);
        };
        if host::is_main_thread() {
            destroy();
        } else {
            host::later_on_main(destroy);
        }
    }
}

/// Erweiterung des Plugins abfragen.
unsafe fn extension<T>(plugin: *const clap_plugin, id: &CStr) -> *const T {
    match unsafe { (*plugin).get_extension } {
        Some(f) => unsafe { f(plugin, id.as_ptr()) as *const T },
        None => ptr::null(),
    }
}

fn read_ports(plugin: *const clap_plugin) -> Ports {
    let ext: *const clap_plugin_audio_ports = unsafe { extension(plugin, CLAP_EXT_AUDIO_PORTS) };
    let Some(ext) = (unsafe { ext.as_ref() }) else {
        return Ports::default();
    };
    let (Some(count), Some(get)) = (ext.count, ext.get) else {
        return Ports::default();
    };
    let side = |input: bool| -> (Vec<u32>, usize) {
        let mut chans = Vec::new();
        let mut main = None;
        for i in 0..unsafe { count(plugin, input) }.min(16) {
            let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
            if !unsafe { get(plugin, i, input, &mut info) } {
                break;
            }
            if info.flags & CLAP_AUDIO_PORT_IS_MAIN != 0 && main.is_none() {
                main = Some(chans.len());
            }
            chans.push(info.channel_count.min(64));
        }
        (chans, main.unwrap_or(0))
    };
    let (inputs, main_in) = side(true);
    let (outputs, main_out) = side(false);
    Ports {
        inputs,
        outputs,
        main_in,
        main_out,
    }
}

/// Im Haupt-Thread: Plugin anlegen, einrichten und seine Einstellungen laden.
fn create(
    lib: Arc<Library>,
    data: Arc<HostData>,
    id: &CStr,
    state: Option<&[u8]>,
) -> Result<Instance, String> {
    let f = unsafe { &*lib.factory };
    let create = f.create_plugin.ok_or("factory cannot create plugins")?;
    let plugin = unsafe { create(lib.factory, data.host_ptr(), id.as_ptr()) };
    if plugin.is_null() {
        return Err("plugin not created".into());
    }
    data.plugin
        .store(plugin as *mut clap_plugin, Ordering::SeqCst);
    let init = unsafe { (*plugin).init };
    if !init.is_some_and(|f| unsafe { f(plugin) }) {
        if let Some(d) = unsafe { (*plugin).destroy } {
            unsafe { d(plugin) };
        }
        data.plugin.store(ptr::null_mut(), Ordering::SeqCst);
        return Err("plugin init failed".into());
    }
    let ports = read_ports(plugin);
    let inst = Instance {
        data,
        plugin,
        gui: unsafe { extension(plugin, CLAP_EXT_GUI) },
        state: unsafe { extension(plugin, CLAP_EXT_STATE) },
        latency: unsafe { extension(plugin, CLAP_EXT_LATENCY) },
        ports,
        active: AtomicBool::new(false),
        processing: AtomicBool::new(false),
        stats: Stats::default(),
        _lib: lib,
    };
    let p = &inst.ports;
    if p.inputs.get(p.main_in).is_none_or(|c| *c == 0)
        || p.outputs.get(p.main_out).is_none_or(|c| *c == 0)
    {
        return Err("no audio input or output".into());
    }
    if let Some(bytes) = state
        && !inst.restore(bytes)
    {
        warn!("clap {}: saved settings not accepted", inst.data.id);
    }
    Ok(inst)
}

/// Ein CLAP-Plugin laden (wartet höchstens [`MAIN_TIMEOUT`] auf den Haupt-Thread). Nicht
/// im Haupt-Thread aufrufen, wenn der gerade auf etwas anderes wartet.
pub fn load(slot: &Slot) -> Result<Loaded, String> {
    let started = Instant::now();
    let inst = instantiate(&slot.id, slot.state.as_deref())?;
    info!(
        "clap {} loaded in {} ms (ports in {:?}, out {:?}, window: {})",
        slot.id,
        started.elapsed().as_millis(),
        inst.ports.inputs,
        inst.ports.outputs,
        !inst.gui.is_null()
    );
    let inst = Arc::new(inst);
    Ok(Loaded {
        effect: Box::new(ClapEffect::new(inst.clone())),
        control: Box::new(ClapControl { inst }),
    })
}

fn instantiate(id: &str, state: Option<&str>) -> Result<Instance, String> {
    let plugin_id = id.strip_prefix("clap:").ok_or("not a CLAP plugin")?;
    let path = crate::scan::bundle_of(id).ok_or("not found")?;
    let lib = library(&path)?;
    let state = state.and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok());
    let cid = CString::new(plugin_id).map_err(|_| "invalid id")?;
    let data = HostData::new(id);
    host::on_main(MAIN_TIMEOUT, move || {
        create(lib, data, &cid, state.as_deref())
    })
    .ok_or("no time for loading")?
}

// ---------- Ton ----------

/// Leere Ereignisliste für das Plugin.
unsafe extern "C" fn events_size(_list: *const clap_input_events) -> u32 {
    0
}

unsafe extern "C" fn events_get(
    _list: *const clap_input_events,
    _index: u32,
) -> *const clap_event_header {
    ptr::null()
}

/// Ereignisse vom Plugin (z. B. Automation) werden verworfen.
unsafe extern "C" fn events_push(
    _list: *const clap_output_events,
    _event: *const clap_event_header,
) -> bool {
    true
}

/// Der Tonteil: Stereo an Ort und Stelle durch das Plugin.
struct ClapEffect {
    inst: Arc<Instance>,
    /// Kanalzeiger pro Anschluss
    in_ptrs: Vec<Vec<*mut f32>>,
    out_ptrs: Vec<Vec<*mut f32>>,
    ins: Vec<clap_audio_buffer>,
    outs: Vec<clap_audio_buffer>,
    zero: Vec<f32>,
    trash: Vec<f32>,
    mono: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    max_frames: usize,
    steady: i64,
    latency: f64,
    in_events: clap_input_events,
    out_events: clap_output_events,
}

unsafe impl Send for ClapEffect {}

impl ClapEffect {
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
            steady: 0,
            latency: 0.0,
            in_events: clap_input_events {
                ctx: ptr::null_mut(),
                size: Some(events_size),
                get: Some(events_get),
            },
            out_events: clap_output_events {
                ctx: ptr::null_mut(),
                try_push: Some(events_push),
            },
        }
    }

    fn stop(&mut self) {
        if self.inst.processing.swap(false, Ordering::SeqCst)
            && let Some(f) = self.inst.plugin().stop_processing
        {
            unsafe { f(self.inst.plugin) };
        }
    }

    /// Puffer und Kanalzeiger anlegen (alles, was der Audio-Thread braucht).
    fn buffers(&mut self, max_frames: usize) {
        self.zero = vec![0.0; max_frames];
        self.trash = vec![0.0; max_frames];
        self.mono = vec![0.0; max_frames];
        self.out_l = vec![0.0; max_frames];
        self.out_r = vec![0.0; max_frames];
        let p = self.inst.ports.clone();
        let zero = self.zero.as_mut_ptr();
        let trash = self.trash.as_mut_ptr();
        self.in_ptrs = p.inputs.iter().map(|c| vec![zero; *c as usize]).collect();
        self.out_ptrs = p.outputs.iter().map(|c| vec![trash; *c as usize]).collect();
        let main = &mut self.out_ptrs[p.main_out];
        main[0] = self.out_l.as_mut_ptr();
        if main.len() > 1 {
            main[1] = self.out_r.as_mut_ptr();
        }
        let buf = |ptrs: &mut Vec<*mut f32>| clap_audio_buffer {
            data32: ptrs.as_mut_ptr(),
            data64: ptr::null_mut(),
            channel_count: ptrs.len() as u32,
            latency: 0,
            constant_mask: 0,
        };
        self.ins = self.in_ptrs.iter_mut().map(buf).collect();
        self.outs = self.out_ptrs.iter_mut().map(buf).collect();
        self.max_frames = max_frames;
    }

    fn render(&mut self, left: &mut [f32], right: &mut [f32]) -> i32 {
        let n = left.len().min(right.len()).min(self.max_frames);
        if n == 0 {
            return 1;
        }
        if !self.inst.processing.load(Ordering::Relaxed) {
            let ok = self
                .inst
                .plugin()
                .start_processing
                .is_none_or(|f| unsafe { f(self.inst.plugin) });
            if !ok {
                return CLAP_PROCESS_ERROR;
            }
            self.inst.processing.store(true, Ordering::Relaxed);
        }
        let p = &self.inst.ports;
        let main = &mut self.in_ptrs[p.main_in];
        if main.len() == 1 {
            for i in 0..n {
                self.mono[i] = 0.5 * (left[i] + right[i]);
            }
            main[0] = self.mono.as_mut_ptr();
        } else {
            main[0] = left.as_mut_ptr();
            main[1] = right.as_mut_ptr();
        }
        let process = clap_process {
            steady_time: self.steady,
            frames_count: n as u32,
            transport: ptr::null(),
            audio_inputs: self.ins.as_ptr(),
            audio_outputs: self.outs.as_mut_ptr(),
            audio_inputs_count: self.ins.len() as u32,
            audio_outputs_count: self.outs.len() as u32,
            in_events: &self.in_events,
            out_events: &self.out_events,
        };
        let Some(f) = self.inst.plugin().process else {
            return CLAP_PROCESS_ERROR;
        };
        let status = unsafe { f(self.inst.plugin, &process) };
        self.steady += n as i64;
        let zero = self.zero.as_mut_ptr();
        for c in self.in_ptrs[p.main_in].iter_mut() {
            *c = zero;
        }
        if status == CLAP_PROCESS_ERROR {
            return status;
        }
        let stereo = self.out_ptrs[p.main_out].len() > 1;
        left[..n].copy_from_slice(&self.out_l[..n]);
        right[..n].copy_from_slice(if stereo {
            &self.out_r[..n]
        } else {
            &self.out_l[..n]
        });
        status
    }
}

impl Effect for ClapEffect {
    fn prepare(&mut self, sample_rate: f64, max_frames: usize) -> Result<(), String> {
        self.stop();
        let inst = Pass(self.inst.clone());
        let r = host::on_main(MAIN_TIMEOUT, move || {
            let inst = inst.0;
            inst.deactivate();
            let ok = inst
                .plugin()
                .activate
                .is_some_and(|f| unsafe { f(inst.plugin, sample_rate, 1, max_frames as u32) });
            inst.active.store(ok, Ordering::SeqCst);
            let latency = unsafe { inst.latency.as_ref() }
                .and_then(|l| l.get)
                .map_or(0, |f| unsafe { f(inst.plugin) });
            ok.then_some(latency)
        });
        let r = match r {
            Some(Some(samples)) => {
                self.latency = f64::from(samples) / sample_rate;
                self.buffers(max_frames);
                self.steady = 0;
                Ok(())
            }
            Some(None) => Err("activate failed".to_string()),
            None => Err("no time for activating".to_string()),
        };
        let s = &self.inst.stats;
        match &r {
            Ok(()) => info!(
                "clap {} ready at {sample_rate} Hz, latency {:.1} ms",
                self.inst.data.id,
                self.latency * 1000.0
            ),
            Err(e) => warn!(
                "clap {} not ready at {sample_rate} Hz: {e}",
                self.inst.data.id
            ),
        }
        s.rate.store(
            if r.is_ok() { sample_rate.to_bits() } else { 0 },
            Ordering::Relaxed,
        );
        s.last.store(1, Ordering::Relaxed);
        *s.not_ready.lock().unwrap_or_else(|e| e.into_inner()) = r.clone().err();
        r
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) -> bool {
        AUDIO.with(|a| a.set(true));
        let status = self.render(left, right);
        AUDIO.with(|a| a.set(false));
        let s = &self.inst.stats;
        s.blocks.fetch_add(1, Ordering::Relaxed);
        s.last.store(status, Ordering::Relaxed);
        if status == CLAP_PROCESS_ERROR {
            s.errors.fetch_add(1, Ordering::Relaxed);
        }
        status != CLAP_PROCESS_ERROR
    }

    fn latency(&self) -> f64 {
        self.latency
    }
}

impl Drop for ClapEffect {
    fn drop(&mut self) {
        // Nicht mehr in der Kette: Der Audio-Thread rechnet nicht mehr mit ihm.
        self.stop();
    }
}

// ---------- Bedienung und Fenster ----------

/// Eine offene Oberfläche (nur im Haupt-Thread).
struct Gui {
    win: EditorWindow,
    inst: Arc<Instance>,
}

thread_local! {
    static GUIS: RefCell<HashMap<u64, Gui>> = RefCell::new(HashMap::new());
}

struct ClapControl {
    inst: Arc<Instance>,
}

impl Control for ClapControl {
    fn state(&self) -> Option<String> {
        let inst = Pass(self.inst.clone());
        let bytes = host::on_main(Duration::from_secs(2), move || inst.0.save()).flatten()?;
        Some(base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    fn open_window(&self, title: &str) -> Result<(), String> {
        if self.inst.gui.is_null() {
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
            "clap, {rate} Hz, ports in {:?} out {:?}, buffers {}, errors {}, last status {last}, window: {}",
            self.inst.ports.inputs,
            self.inst.ports.outputs,
            s.blocks.load(Ordering::Relaxed),
            s.errors.load(Ordering::Relaxed),
            *s.window.lock().unwrap_or_else(|e| e.into_inner()),
        );
        Health {
            broken: last == CLAP_PROCESS_ERROR,
            detail,
        }
    }
}

impl Drop for ClapControl {
    fn drop(&mut self) {
        let window = self.inst.data.window;
        host::later_on_main(move || close_gui(window));
    }
}

/// Im Haupt-Thread: Oberfläche zeigen (oder ihr Fenster nach vorn holen).
fn show_gui(inst: Arc<Instance>, title: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let id = inst.data.window;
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
        Ok(win) => {
            let size = win.content_size();
            *inst.stats.window.lock().unwrap_or_else(|e| e.into_inner()) =
                format!("own, {:.0}×{:.0}", size.0, size.1);
            info!(
                "clap {}: window open, {:.0}×{:.0}",
                inst.data.id, size.0, size.1
            );
            win.show(mtm);
            GUIS.with(|g| g.borrow_mut().insert(id, Gui { win, inst }));
        }
        Err(e) => {
            *inst.stats.window.lock().unwrap_or_else(|e| e.into_inner()) = format!("failed: {e}");
            warn!("clap {}: no window: {e}", inst.data.id);
        }
    }
}

/// Im Haupt-Thread: Fenster bauen und die Oberfläche des Plugins hineinsetzen (noch
/// nicht sichtbar).
fn build_gui(
    inst: Arc<Instance>,
    title: &str,
    mtm: MainThreadMarker,
) -> Result<EditorWindow, String> {
    let gui = unsafe { inst.gui.as_ref() }.ok_or("plugin has no window")?;
    let plugin = inst.plugin;
    let api = CLAP_WINDOW_API_COCOA.as_ptr();
    if !gui
        .is_api_supported
        .is_some_and(|f| unsafe { f(plugin, api, false) })
    {
        return Err("no Cocoa window".into());
    }
    if !gui.create.is_some_and(|f| unsafe { f(plugin, api, false) }) {
        return Err("window not created".into());
    }
    let (mut w, mut h) = (0u32, 0u32);
    if !gui
        .get_size
        .is_some_and(|f| unsafe { f(plugin, &mut w, &mut h) })
    {
        (w, h) = (480, 320);
    }
    let resizable = gui.can_resize.is_some_and(|f| unsafe { f(plugin) });
    let id = inst.data.window;
    let resize_inst = Pass(inst.clone());
    let win = EditorWindow::new(
        mtm,
        title,
        (f64::from(w), f64::from(h)),
        resizable,
        move || host::later_on_main(move || close_gui(id)),
        move |w, h| {
            let inst = &resize_inst.0;
            let Some(gui) = (unsafe { inst.gui.as_ref() }) else {
                return;
            };
            let (mut w, mut h) = (w.round() as u32, h.round() as u32);
            if let Some(adjust) = gui.adjust_size {
                unsafe { adjust(inst.plugin, &mut w, &mut h) };
            }
            if let Some(set) = gui.set_size {
                unsafe { set(inst.plugin, w, h) };
            }
        },
    );
    let parent = clap_window {
        api,
        specific: clap_window_handle {
            cocoa: win.view_ptr(),
        },
    };
    if !gui
        .set_parent
        .is_some_and(|f| unsafe { f(plugin, &parent) })
    {
        if let Some(d) = gui.destroy {
            unsafe { d(plugin) };
        }
        win.close();
        return Err("plugin did not attach its window".into());
    }
    if let Some(show) = gui.show {
        unsafe { show(plugin) };
    }
    Ok(win)
}

/// Im Haupt-Thread: Oberfläche abbauen und Fenster schließen.
fn close_gui(id: u64) {
    let Some(gui) = GUIS.with(|g| g.borrow_mut().remove(&id)) else {
        return;
    };
    if let Some(g) = unsafe { gui.inst.gui.as_ref() } {
        if let Some(hide) = g.hide {
            unsafe { hide(gui.inst.plugin) };
        }
        if let Some(destroy) = g.destroy {
            unsafe { destroy(gui.inst.plugin) };
        }
    }
    gui.win.close();
}

// ---------- Prüfung ----------

/// Für die Plugin-Prüfung: Plugin laden, Fenster bauen (ohne es zu zeigen) und wieder
/// abbauen. Gibt das geladene Plugin und eine Beschreibung des Fensters zurück.
pub fn check(p: &PluginInfo, mtm: MainThreadMarker) -> Result<(Loaded, String), String> {
    let inst = Arc::new(instantiate(&p.id, None)?);
    let window = if inst.gui.is_null() {
        "no window".to_string()
    } else {
        match build_gui(inst.clone(), &p.name, mtm) {
            Ok(win) => {
                let (w, h) = win.content_size();
                if let Some(g) = unsafe { inst.gui.as_ref() }
                    && let Some(destroy) = g.destroy
                {
                    unsafe { destroy(inst.plugin) };
                }
                win.close();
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
            effect: Box::new(ClapEffect::new(inst.clone())),
            control: Box::new(ClapControl { inst }),
        },
        window,
    ))
}
