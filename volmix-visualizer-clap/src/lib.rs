//! VolMix Visualizer als CLAP-Plugin.
//!
//! Das Plugin verändert den Ton nicht. Es schickt ihn an den Visualizer von VolMix, der
//! dann nur noch diesen Ton zeigt statt den des ganzen Macs: Hängt es per Puzzleteil an
//! einer App, bewegt nur deren Ton das Bild. VolMix liefert das Plugin im App-Bundle mit
//! (Contents/Resources/CLAP); es läuft auch in anderen Programmen, die CLAP laden.
//!
//! Einstellungen und Fenster hat es nicht: Die stehen in VolMix unter „Visualizer“.

use std::ffi::{CStr, c_char, c_void};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use clap_sys::entry::clap_plugin_entry;
use clap_sys::ext::audio_ports::{CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS, CLAP_PORT_STEREO, clap_audio_port_info, clap_plugin_audio_ports};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::host::clap_host;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::plugin_features::{CLAP_PLUGIN_FEATURE_ANALYZER, CLAP_PLUGIN_FEATURE_AUDIO_EFFECT, CLAP_PLUGIN_FEATURE_STEREO};
use clap_sys::process::{CLAP_PROCESS_CONTINUE, CLAP_PROCESS_ERROR, clap_process, clap_process_status};
use clap_sys::version::CLAP_VERSION;
use volmix_core::visfeed::{APP_PART, Feed, Ring, default_socket};

/// Kennung des Plugins (in VolMix mit `clap:` davor, siehe `volmix_core::vis::PLUGIN_ID`).
pub const ID: &CStr = c"com.namisabot.volmix.visualizer";

/// Die Liste der Eigenschaften endet mit einem Null-Zeiger.
struct Features([*const c_char; 4]);
// Die Zeiger zeigen auf feste Texte.
unsafe impl Sync for Features {}
static FEATURES: Features = Features([CLAP_PLUGIN_FEATURE_AUDIO_EFFECT.as_ptr(), CLAP_PLUGIN_FEATURE_ANALYZER.as_ptr(), CLAP_PLUGIN_FEATURE_STEREO.as_ptr(), ptr::null()]);

static DESCRIPTOR: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: ID.as_ptr(),
    name: c"VolMix Visualizer".as_ptr(),
    vendor: c"VolMix".as_ptr(),
    url: c"https://github.com/Namisabot/VolMix".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast(),
    description: c"Shows this sound in the VolMix visualizer on the desktop. The sound itself passes through unchanged.".as_ptr(),
    features: FEATURES.0.as_ptr(),
};

/// Jedes laufende Plugin ist für den Visualizer eine eigene Quelle. Die Kennung enthält
/// die Prozessnummer, damit sich Plugins in verschiedenen Programmen nicht in die Quere
/// kommen; sie ist nie 0 und bleibt unter [`APP_PART`] (beides hat eine eigene Bedeutung).
fn next_source() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let count = NEXT.fetch_add(1, Ordering::Relaxed) & 0xffff;
    let source = ((std::process::id() & 0x7fff) << 16) | count;
    debug_assert!(source < APP_PART);
    source.max(1)
}

/// Ein geladenes Plugin. `plugin` steht vorn, damit der Zeiger auf das eine auch der auf
/// das andere ist.
#[repr(C)]
struct Plugin {
    plugin: clap_plugin,
    ring: Arc<Ring>,
    /// Schickt den Ton, solange das Plugin aktiv ist.
    feed: Option<Feed>,
}

/// # Safety
/// `plugin` muss von [`create_plugin`] stammen und darf noch nicht zerstört sein.
unsafe fn this<'a>(plugin: *const clap_plugin) -> Option<&'a mut Plugin> {
    unsafe { (plugin as *mut Plugin).as_mut() }
}

unsafe extern "C" fn init(_plugin: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    if !plugin.is_null() {
        // SAFETY: von `create_plugin` mit `Box::into_raw` angelegt; der Host ruft `destroy`
        // genau einmal.
        drop(unsafe { Box::from_raw(plugin as *mut Plugin) });
    }
}

unsafe extern "C" fn activate(plugin: *const clap_plugin, sample_rate: f64, _min_frames: u32, _max_frames: u32) -> bool {
    let Some(p) = (unsafe { this(plugin) }) else { return false };
    let rate = if sample_rate.is_finite() { sample_rate.round().clamp(1.0, 1e6) as u32 } else { 48_000 };
    // Geht das Senden nicht (kein Benutzerordner), läuft der Ton trotzdem durch.
    p.feed = default_socket().and_then(|to| Feed::with_ring(next_source(), rate, to, p.ring.clone()).ok());
    true
}

unsafe extern "C" fn deactivate(plugin: *const clap_plugin) {
    if let Some(p) = unsafe { this(plugin) } {
        p.feed = None;
    }
}

unsafe extern "C" fn start_processing(_plugin: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn stop_processing(_plugin: *const clap_plugin) {}

unsafe extern "C" fn reset(_plugin: *const clap_plugin) {}

unsafe extern "C" fn on_main_thread(_plugin: *const clap_plugin) {}

/// Echtzeit: Eingang unverändert auf den Ausgang, dazu eine Kopie in den Ring. Keine
/// Speicher-Anforderung, kein Warten.
unsafe extern "C" fn process(plugin: *const clap_plugin, process: *const clap_process) -> clap_process_status {
    let (Some(p), Some(pr)) = (unsafe { this(plugin) }, unsafe { process.as_ref() }) else {
        return CLAP_PROCESS_ERROR;
    };
    let frames = pr.frames_count as usize;
    if pr.audio_inputs_count == 0 || pr.audio_outputs_count == 0 || pr.audio_inputs.is_null() || pr.audio_outputs.is_null() {
        return CLAP_PROCESS_CONTINUE;
    }
    // SAFETY: Der Host gibt je einen Ein- und Ausgang (siehe `ports_count`) mit
    // `channel_count` Kanälen zu je `frames_count` Samples.
    let (input, output) = unsafe { (&*pr.audio_inputs, &*pr.audio_outputs) };
    let (ins, outs) = (input.channel_count as usize, output.channel_count as usize);
    if !input.data32.is_null() && !output.data32.is_null() {
        let channel = |list: *mut *mut f32, at: usize| unsafe { *list.add(at) };
        for c in 0..outs {
            let to = channel(output.data32, c);
            if to.is_null() {
                continue;
            }
            // Fehlt ein Eingangskanal (Mono auf Stereo), wird der erste genommen.
            let from = if ins == 0 { ptr::null_mut() } else { channel(input.data32, c.min(ins - 1)) };
            if from.is_null() {
                unsafe { std::slice::from_raw_parts_mut(to, frames) }.fill(0.0);
            } else if from != to {
                // `copy`: Die Puffer dürfen sich überlappen.
                unsafe { ptr::copy(from, to, frames) };
            }
        }
        if ins > 0 && p.feed.is_some() {
            let left = channel(input.data32, 0);
            let right = channel(input.data32, 1.min(ins - 1));
            if !left.is_null() && !right.is_null() {
                let (left, right) = unsafe { (std::slice::from_raw_parts(left, frames), std::slice::from_raw_parts(right, frames)) };
                p.ring.write(left, right);
            }
        }
    } else if !input.data64.is_null() && !output.data64.is_null() {
        // 64 Bit bietet das Plugin nicht an; ein Host, der es trotzdem schickt, bekommt den
        // Ton unverändert zurück.
        let channel = |list: *mut *mut f64, at: usize| unsafe { *list.add(at) };
        for c in 0..outs {
            let to = channel(output.data64, c);
            if to.is_null() {
                continue;
            }
            let from = if ins == 0 { ptr::null_mut() } else { channel(input.data64, c.min(ins - 1)) };
            if from.is_null() {
                unsafe { std::slice::from_raw_parts_mut(to, frames) }.fill(0.0);
            } else if from != to {
                unsafe { ptr::copy(from, to, frames) };
            }
        }
    }
    CLAP_PROCESS_CONTINUE
}

// ---------- Anschlüsse: ein Stereo-Eingang, ein Stereo-Ausgang ----------

unsafe extern "C" fn ports_count(_plugin: *const clap_plugin, _is_input: bool) -> u32 {
    1
}

unsafe extern "C" fn ports_get(_plugin: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_audio_port_info) -> bool {
    let Some(info) = (unsafe { info.as_mut() }) else { return false };
    if index != 0 {
        return false;
    }
    info.id = 0;
    info.name = [0; clap_sys::string_sizes::CLAP_NAME_SIZE];
    let name: &[u8] = if is_input { b"Input" } else { b"Output" };
    for (to, from) in info.name.iter_mut().zip(name) {
        *to = *from as c_char;
    }
    info.flags = CLAP_AUDIO_PORT_IS_MAIN;
    info.channel_count = 2;
    info.port_type = CLAP_PORT_STEREO.as_ptr();
    // Ein- und Ausgang dürfen derselbe Puffer sein.
    info.in_place_pair = 0;
    true
}

static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(ports_count), get: Some(ports_get) };

unsafe extern "C" fn get_extension(_plugin: *const clap_plugin, id: *const c_char) -> *const c_void {
    if !id.is_null() && unsafe { CStr::from_ptr(id) } == CLAP_EXT_AUDIO_PORTS {
        return (&raw const AUDIO_PORTS).cast();
    }
    ptr::null()
}

// ---------- Fabrik und Einstieg ----------

unsafe extern "C" fn plugin_count(_factory: *const clap_plugin_factory) -> u32 {
    1
}

unsafe extern "C" fn plugin_descriptor(_factory: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor {
    if index == 0 { &raw const DESCRIPTOR } else { ptr::null() }
}

unsafe extern "C" fn create_plugin(_factory: *const clap_plugin_factory, host: *const clap_host, plugin_id: *const c_char) -> *const clap_plugin {
    if host.is_null() || plugin_id.is_null() || unsafe { CStr::from_ptr(plugin_id) } != ID {
        return ptr::null();
    }
    let plugin = Box::new(Plugin {
        plugin: clap_plugin {
            desc: &raw const DESCRIPTOR,
            plugin_data: ptr::null_mut(),
            init: Some(init),
            destroy: Some(destroy),
            activate: Some(activate),
            deactivate: Some(deactivate),
            start_processing: Some(start_processing),
            stop_processing: Some(stop_processing),
            reset: Some(reset),
            process: Some(process),
            get_extension: Some(get_extension),
            on_main_thread: Some(on_main_thread),
        },
        ring: Arc::new(Ring::for_feed()),
        feed: None,
    });
    Box::into_raw(plugin).cast()
}

static FACTORY: clap_plugin_factory = clap_plugin_factory { get_plugin_count: Some(plugin_count), get_plugin_descriptor: Some(plugin_descriptor), create_plugin: Some(create_plugin) };

unsafe extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    true
}

unsafe extern "C" fn entry_deinit() {}

unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    if !factory_id.is_null() && unsafe { CStr::from_ptr(factory_id) } == CLAP_PLUGIN_FACTORY_ID {
        return (&raw const FACTORY).cast();
    }
    ptr::null()
}

/// Der Einstieg, den jeder CLAP-Host im Bundle sucht.
#[allow(non_upper_case_globals)]
#[unsafe(no_mangle)]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry { clap_version: CLAP_VERSION, init: Some(entry_init), deinit: Some(entry_deinit), get_factory: Some(entry_get_factory) };

#[cfg(test)]
mod tests {
    use super::*;
    use clap_sys::audio_buffer::clap_audio_buffer;
    use clap_sys::version::clap_version_is_compatible;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use volmix_core::vis;
    use volmix_core::visfeed::{Listener, Mix, is_master, socket_path};

    fn factory() -> &'static clap_plugin_factory {
        unsafe {
            assert!(clap_entry.init.unwrap()(c"/somewhere/VolMix Visualizer.clap".as_ptr()));
            assert!(clap_entry.get_factory.unwrap()(c"clap.other-factory".as_ptr()).is_null());
            assert!(clap_entry.get_factory.unwrap()(ptr::null()).is_null());
            &*(clap_entry.get_factory.unwrap()(CLAP_PLUGIN_FACTORY_ID.as_ptr()) as *const clap_plugin_factory)
        }
    }

    /// Ein Host, von dem das Plugin nichts braucht.
    fn host() -> clap_host {
        unsafe { std::mem::zeroed() }
    }

    fn create(f: &clap_plugin_factory, host: &clap_host) -> *const clap_plugin {
        let plugin = unsafe { f.create_plugin.unwrap()(f, host, ID.as_ptr()) };
        assert!(!plugin.is_null());
        assert!(unsafe { (*plugin).init.unwrap()(plugin) });
        plugin
    }

    /// Ein Durchgang mit getrennten Puffern für Ein- und Ausgang.
    fn run(plugin: *const clap_plugin, left: &mut [f32], right: &mut [f32], out_l: &mut [f32], out_r: &mut [f32]) -> clap_process_status {
        let mut in_ptrs = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut out_ptrs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        let buffer = |ptrs: &mut [*mut f32; 2]| clap_audio_buffer { data32: ptrs.as_mut_ptr(), data64: ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
        let input = buffer(&mut in_ptrs);
        let mut output = buffer(&mut out_ptrs);
        let process = clap_process {
            steady_time: 0,
            frames_count: left.len() as u32,
            transport: ptr::null(),
            audio_inputs: &input,
            audio_outputs: &mut output,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: ptr::null(),
            out_events: ptr::null(),
        };
        unsafe { (*plugin).process.unwrap()(plugin, &process) }
    }

    #[test]
    fn describes_itself_as_a_stereo_effect() {
        let f = factory();
        unsafe {
            assert_eq!(f.get_plugin_count.unwrap()(f), 1);
            assert!(f.get_plugin_descriptor.unwrap()(f, 1).is_null());
            let d = &*f.get_plugin_descriptor.unwrap()(f, 0);
            assert!(clap_version_is_compatible(d.clap_version));
            // Dieselbe Kennung, unter der VolMix das Plugin kennt
            assert_eq!(format!("clap:{}", CStr::from_ptr(d.id).to_str().unwrap()), vis::PLUGIN_ID);
            assert_eq!(CStr::from_ptr(d.name).to_str().unwrap(), "VolMix Visualizer");
            assert_eq!(CStr::from_ptr(d.version).to_str().unwrap(), env!("CARGO_PKG_VERSION"));
            let mut features = Vec::new();
            let mut at = d.features;
            while !(*at).is_null() {
                features.push(CStr::from_ptr(*at).to_str().unwrap());
                at = at.add(1);
            }
            assert_eq!(features, ["audio-effect", "analyzer", "stereo"]);
            // Unbekannte Kennung, kein Host: kein Plugin
            let host = host();
            assert!(f.create_plugin.unwrap()(f, &host, c"com.example.other".as_ptr()).is_null());
            assert!(f.create_plugin.unwrap()(f, ptr::null(), ID.as_ptr()).is_null());

            let plugin = create(f, &host);
            assert!((*plugin).get_extension.unwrap()(plugin, c"clap.gui".as_ptr()).is_null());
            let ports = &*((*plugin).get_extension.unwrap()(plugin, CLAP_EXT_AUDIO_PORTS.as_ptr()) as *const clap_plugin_audio_ports);
            for is_input in [true, false] {
                assert_eq!(ports.count.unwrap()(plugin, is_input), 1);
                let mut info: clap_audio_port_info = std::mem::zeroed();
                assert!(!ports.get.unwrap()(plugin, 1, is_input, &mut info));
                assert!(ports.get.unwrap()(plugin, 0, is_input, &mut info));
                assert_eq!((info.channel_count, info.flags & CLAP_AUDIO_PORT_IS_MAIN), (2, CLAP_AUDIO_PORT_IS_MAIN));
                assert_eq!(CStr::from_ptr(info.port_type), CLAP_PORT_STEREO);
                assert_eq!(CStr::from_ptr(info.name.as_ptr()).to_str().unwrap(), if is_input { "Input" } else { "Output" });
            }
            (*plugin).destroy.unwrap()(plugin);
            clap_entry.deinit.unwrap()();
        }
    }

    #[test]
    fn sources_are_plugins_and_differ() {
        let (a, b) = (next_source(), next_source());
        assert!(a != b && a != 0 && b != 0);
        assert!(!is_master(a) && !is_master(b));
    }

    /// Der Ton geht unverändert durch und kommt beim Visualizer an. (Der einzige Test, der
    /// `HOME` umstellt: dort sucht das Plugin den Socket.)
    #[test]
    fn passes_sound_through_and_sends_it_to_the_visualizer() {
        // Kurz halten: Der Pfad eines Sockets darf nur gut 100 Zeichen lang sein, und der
        // Ordner für Zwischendateien ist unter macOS schon für sich so lang.
        let home = std::path::Path::new("/tmp").join(format!("volmix-clap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        // SAFETY: Kein anderer Test dieses Programms liest oder setzt die Umgebung.
        unsafe { std::env::set_var("HOME", &home) };
        let socket = socket_path(home.to_str().unwrap()).expect("socket path");
        let mix = Arc::new(Mutex::new(Mix::new(Instant::now())));
        let listener = Listener::start(&socket, mix.clone()).unwrap();

        let f = factory();
        let host = host();
        let plugin = create(f, &host);
        unsafe {
            assert!((*plugin).activate.unwrap()(plugin, 44_100.0, 1, 512));
            assert!((*plugin).start_processing.unwrap()(plugin));
        }
        let mut got = Vec::new();
        let end = Instant::now() + Duration::from_secs(10);
        while got.len() < 512 && Instant::now() < end {
            let mut left: Vec<f32> = (0..256).map(|i| i as f32 / 1000.0).collect();
            let mut right: Vec<f32> = left.iter().map(|s| -s).collect();
            let (mut out_l, mut out_r) = (vec![9.0; 256], vec![9.0; 256]);
            assert_eq!(run(plugin, &mut left, &mut right, &mut out_l, &mut out_r), CLAP_PROCESS_CONTINUE);
            assert_eq!(out_l, left);
            assert_eq!(out_r, right);
            std::thread::sleep(Duration::from_millis(20));
            mix.lock().unwrap().take(Instant::now(), Duration::ZERO, &mut got);
        }
        assert!(got.len() >= 512, "angekommen: {}", got.len());
        // Links und rechts gehören zusammen, wo auch immer der Ausschnitt beginnt.
        assert!(got.chunks_exact(2).all(|lr| lr[0] == -lr[1]), "{:?}", &got[..8]);
        assert!(got.iter().any(|s| *s > 0.2));
        assert_eq!(mix.lock().unwrap().rate(), 44_100);

        unsafe {
            // Derselbe Puffer für Ein- und Ausgang: bleibt, wie er ist.
            let mut left = vec![0.25f32; 64];
            let mut right = vec![-0.5f32; 64];
            let mut ptrs = [left.as_mut_ptr(), right.as_mut_ptr()];
            let input = clap_audio_buffer { data32: ptrs.as_mut_ptr(), data64: ptr::null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
            let mut output = input;
            let mut process = clap_process {
                steady_time: 0,
                frames_count: 64,
                transport: ptr::null(),
                audio_inputs: &input,
                audio_outputs: &mut output,
                audio_inputs_count: 1,
                audio_outputs_count: 1,
                in_events: ptr::null(),
                out_events: ptr::null(),
            };
            assert_eq!((*plugin).process.unwrap()(plugin, &process), CLAP_PROCESS_CONTINUE);
            assert!(left.iter().all(|s| *s == 0.25) && right.iter().all(|s| *s == -0.5));
            // Mono hinein, Stereo heraus: auf beide Seiten.
            let mut mono = vec![0.75f32; 64];
            let mut mono_ptrs = [mono.as_mut_ptr()];
            let mono_in = clap_audio_buffer { data32: mono_ptrs.as_mut_ptr(), data64: ptr::null_mut(), channel_count: 1, latency: 0, constant_mask: 0 };
            process.audio_inputs = &mono_in;
            assert_eq!((*plugin).process.unwrap()(plugin, &process), CLAP_PROCESS_CONTINUE);
            assert!(left.iter().chain(&right).all(|s| *s == 0.75));
            // 64 Bit: geht unverändert durch.
            let mut wide_in = [vec![0.5f64; 64], vec![-0.5f64; 64]];
            let mut wide_out = [vec![9.0f64; 64], vec![9.0f64; 64]];
            let mut wide_in_ptrs = [wide_in[0].as_mut_ptr(), wide_in[1].as_mut_ptr()];
            let mut wide_out_ptrs = [wide_out[0].as_mut_ptr(), wide_out[1].as_mut_ptr()];
            let input64 = clap_audio_buffer { data32: ptr::null_mut(), data64: wide_in_ptrs.as_mut_ptr(), channel_count: 2, latency: 0, constant_mask: 0 };
            let mut output64 = clap_audio_buffer { data32: ptr::null_mut(), data64: wide_out_ptrs.as_mut_ptr(), channel_count: 2, latency: 0, constant_mask: 0 };
            process.audio_inputs = &input64;
            process.audio_outputs = &mut output64;
            assert_eq!((*plugin).process.unwrap()(plugin, &process), CLAP_PROCESS_CONTINUE);
            assert_eq!(wide_out, wide_in);
            // Ohne Anschlüsse oder ohne Angaben: kein Absturz.
            process.audio_inputs_count = 0;
            assert_eq!((*plugin).process.unwrap()(plugin, &process), CLAP_PROCESS_CONTINUE);
            assert_eq!((*plugin).process.unwrap()(plugin, ptr::null()), CLAP_PROCESS_ERROR);

            (*plugin).stop_processing.unwrap()(plugin);
            (*plugin).reset.unwrap()(plugin);
            (*plugin).on_main_thread.unwrap()(plugin);
            (*plugin).deactivate.unwrap()(plugin);
            (*plugin).destroy.unwrap()(plugin);
        }
        drop(listener);
        let _ = std::fs::remove_dir_all(&home);
    }
}
