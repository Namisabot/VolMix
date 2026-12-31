//! Process Tap + Aggregate Device + IOProc: für eine App ([`AppTap`]) und für den Ton des
//! ganzen Macs, wenn am Master Plugins laufen ([`MasterTap`]).

use std::ffi::CStr;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};
use volmix_core::bus::{Bus, Feed};
use volmix_core::device;
use volmix_core::dsp::Route;
use volmix_core::fx::SharedChain;

use crate::ca::{self, check, CaError};
use crate::procs;

/// Zustand, den UI-Thread und Audio-Thread teilen (lock-frei).
pub struct Shared {
    /// Ziel-Verstärkung (f32-Bits), 0.0 = stumm.
    target: AtomicU32,
    /// Aktuelle Verstärkung (f32-Bits), nur vom Audio-Thread geschrieben.
    current: AtomicU32,
    /// Für den Fehlerbericht, vom Audio-Thread geschrieben: Eingangspuffer und -kanäle
    /// (Puffer << 16 | Kanäle), Frames und lautester Wert des letzten Puffers (f32-Bits).
    layout: AtomicU32,
    frames: AtomicU32,
    peak: AtomicU32,
    /// Frames völliger Stille am Eingang seit dem letzten Ton (bzw. seit dem Start).
    silent_frames: AtomicU64,
    /// Kam seit dem Start schon einmal Ton an? Ohne Erlaubnis für den Ton anderer Apps
    /// liefert macOS nur Stille, ohne Fehler.
    heard: AtomicBool,
}

impl Shared {
    pub fn new(gain: f32) -> Arc<Self> {
        Arc::new(Self {
            target: AtomicU32::new(gain.to_bits()),
            current: AtomicU32::new(gain.to_bits()),
            layout: AtomicU32::new(0),
            frames: AtomicU32::new(0),
            peak: AtomicU32::new(0),
            silent_frames: AtomicU64::new(0),
            heard: AtomicBool::new(false),
        })
    }
    pub fn set_gain(&self, gain: f32) {
        self.target.store(gain.to_bits(), Ordering::Relaxed);
    }
}

/// Der IOProc-Block: Zeitpunkte und Puffer, wie Core Audio sie übergibt.
type IoBlock = dyn Fn(
    NonNull<AudioTimeStamp>,
    NonNull<AudioBufferList>,
    NonNull<AudioTimeStamp>,
    NonNull<AudioBufferList>,
    NonNull<AudioTimeStamp>,
);

/// Ein Process Tap, dessen Ton auf einem Gerät wieder ausgegeben wird. Der Teil, den
/// [`AppTap`] und [`MasterTap`] gemeinsam haben. Wird beim Verwerfen abgebaut.
struct Io {
    tap_id: AudioObjectID,
    aggregate_id: AudioObjectID,
    io_proc: AudioDeviceIOProcID,
    _block: RcBlock<IoBlock>,
    shared: Arc<Shared>,
    /// UID des Ausgabegeräts, für das der Tap gebaut wurde.
    output_uid: String,
    rate: f64,
    skip_in: usize,
    route: Route,
}

// Die Core-Audio-IDs sind einfache Zahlen; der Block wird nur von Core Audio aufgerufen.
unsafe impl Send for Io {}

impl Io {
    /// Für den Fehlerbericht (ohne Gerätenamen und -kennungen).
    fn describe(&self) -> String {
        let sh = &self.shared;
        let layout = sh.layout.load(Ordering::Relaxed);
        format!(
            "({} Hz, input {} buffers / {} channels, device inputs skipped {}, {} frames per buffer, last input peak {:.3}, silent for {:.1} s, output channels {}/{})",
            self.rate,
            layout >> 16,
            layout & 0xffff,
            self.skip_in,
            sh.frames.load(Ordering::Relaxed),
            f32::from_bits(sh.peak.load(Ordering::Relaxed)),
            self.silence().as_secs_f64(),
            self.route.out_l + 1,
            self.route.out_r + 1,
        )
    }

    /// Wie lange am Eingang schon völlige Stille ankommt.
    fn silence(&self) -> Duration {
        let frames = self.shared.silent_frames.load(Ordering::Relaxed);
        if self.rate > 0.0 { Duration::from_secs_f64(frames as f64 / self.rate) } else { Duration::ZERO }
    }

    /// Kam seit dem Bau schon einmal Ton an?
    pub fn heard(&self) -> bool {
        self.shared.heard.load(Ordering::Relaxed)
    }
}

fn ns(s: &CStr) -> Retained<NSString> {
    NSString::from_str(s.to_str().unwrap())
}

fn dict(pairs: Vec<(&CStr, Retained<AnyObject>)>) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<Retained<NSString>> = pairs.iter().map(|(k, _)| ns(k)).collect();
    let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let vals: Vec<Retained<AnyObject>> = pairs.into_iter().map(|(_, v)| v).collect();
    NSDictionary::from_retained_objects(&key_refs, &vals)
}

fn obj<T: objc2::Message>(r: Retained<T>) -> Retained<AnyObject> {
    // Jede Objective-C-Instanz ist ein AnyObject.
    unsafe { Retained::cast_unchecked(r) }
}

fn numbers(objects: &[AudioObjectID]) -> Retained<NSArray<NSNumber>> {
    let nums: Vec<Retained<NSNumber>> = objects.iter().map(|&o| NSNumber::new_u32(o)).collect();
    NSArray::from_retained_slice(&nums)
}

/// Name, Kennung und Stummschaltung: Solange der Tap gelesen wird, gibt macOS den Ton der
/// Apps nicht mehr selbst aus.
fn set_up(desc: &CATapDescription, name: &str) {
    unsafe {
        desc.setName(&NSString::from_str(&format!("VolMix {name}")));
        desc.setUUID(&NSUUID::new());
        desc.setPrivate(true);
        desc.setMuteBehavior(CATapMuteBehavior::MutedWhenTapped);
    }
}

impl Io {
    /// Baut den Tap `desc` und startet ihn auf dem Gerät `output_uid`. Die Plugins in
    /// `chain` werden vorher auf dessen Abtastrate eingestellt. `wait`: erst loslaufen, wenn
    /// eine der Apps Ton ausgibt. `render` läuft im Audio-Thread.
    fn new(
        name: &str,
        desc: &CATapDescription,
        output_uid: &str,
        wait: bool,
        chain: &SharedChain,
        shared: Arc<Shared>,
        render: impl Fn(&Shared, *const AudioBufferList, *mut AudioBufferList, usize, Route) + 'static,
    ) -> Result<Self, CaError> {
        let out_dev = ca::device_by_uid(output_uid)?;
        let output_uid = output_uid.to_string();
        // Im Eingang des Aggregate Devices stehen zuerst die Eingänge des Geräts, dann der Tap.
        let skip_in = ca::channel_count(out_dev, kAudioObjectPropertyScopeInput) as usize;
        let route = Route::from_preferred(ca::preferred_stereo(out_dev));

        // 1. Der Tap.
        let tap_uuid = unsafe { desc.UUID() }.UUIDString().to_string();
        let mut tap_id: AudioObjectID = 0;
        check("AudioHardwareCreateProcessTap", unsafe { AudioHardwareCreateProcessTap(Some(desc), &mut tap_id) })?;

        // Ab hier bei Fehlern aufräumen.
        let cleanup_tap = |e: CaError| {
            unsafe { AudioHardwareDestroyProcessTap(tap_id) };
            e
        };

        // 2. Private Aggregate Device: echtes Ausgabegerät + Tap.
        let agg_uid = NSString::from_str(&format!("{}{}", device::OWN_UID_PREFIX, NSUUID::new().UUIDString()));
        let sub = dict(vec![(kAudioSubDeviceUIDKey, obj(NSString::from_str(&output_uid)))]);
        let tap = dict(vec![
            (kAudioSubTapUIDKey, obj(NSString::from_str(&tap_uuid))),
            (kAudioSubTapDriftCompensationKey, obj(NSNumber::new_bool(true))),
        ]);
        let desc = dict(vec![
            (kAudioAggregateDeviceNameKey, obj(NSString::from_str(&format!("VolMix {name}")))),
            (kAudioAggregateDeviceUIDKey, obj(agg_uid)),
            (kAudioAggregateDeviceMainSubDeviceKey, obj(NSString::from_str(&output_uid))),
            (kAudioAggregateDeviceIsPrivateKey, obj(NSNumber::new_bool(true))),
            (kAudioAggregateDeviceIsStackedKey, obj(NSNumber::new_bool(false))),
            (kAudioAggregateDeviceTapAutoStartKey, obj(NSNumber::new_bool(wait))),
            (kAudioAggregateDeviceSubDeviceListKey, obj(NSArray::from_retained_slice(&[sub]))),
            (kAudioAggregateDeviceTapListKey, obj(NSArray::from_retained_slice(&[tap]))),
        ]);
        // NSDictionary ist "toll-free bridged" zu CFDictionary.
        let cf: &CFDictionary = unsafe { &*(Retained::as_ptr(&desc) as *const CFDictionary) };
        let mut aggregate_id: AudioObjectID = 0;
        check("AudioHardwareCreateAggregateDevice", unsafe {
            AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut aggregate_id))
        })
        .map_err(cleanup_tap)?;

        let cleanup_all = |e: CaError| unsafe {
            AudioHardwareDestroyAggregateDevice(aggregate_id);
            AudioHardwareDestroyProcessTap(tap_id);
            e
        };

        // 3. Plugins auf die Abtastrate des Geräts einstellen (bevor der Ton läuft).
        let rate: f64 = ca::get(aggregate_id, kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal)
            .or_else(|_| ca::get(out_dev, kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal))
            .unwrap_or(48_000.0);
        chain.set_sample_rate(rate);

        // 4. IOProc: Tap lesen, durch die Plugins schicken, ausgeben.
        let sh = shared.clone();
        let block = RcBlock::new(
            move |_now: NonNull<AudioTimeStamp>,
                  input: NonNull<AudioBufferList>,
                  _in_time: NonNull<AudioTimeStamp>,
                  output: NonNull<AudioBufferList>,
                  _out_time: NonNull<AudioTimeStamp>| {
                render(&sh, input.as_ptr(), output.as_ptr(), skip_in, route);
            },
        );
        let mut io_proc: AudioDeviceIOProcID = None;
        check("AudioDeviceCreateIOProcIDWithBlock", unsafe {
            AudioDeviceCreateIOProcIDWithBlock(
                NonNull::from(&mut io_proc),
                aggregate_id,
                None,
                &*block as *const _ as *mut _,
            )
        })
        .map_err(cleanup_all)?;

        let last = start(aggregate_id, io_proc);
        if last != 0 {
            unsafe { AudioDeviceDestroyIOProcID(aggregate_id, io_proc) };
            return Err(cleanup_all(CaError { what: "AudioDeviceStart", status: last }));
        }

        Ok(Self {
            tap_id,
            aggregate_id,
            io_proc,
            _block: block,
            shared,
            output_uid,
            rate,
            skip_in,
            route,
        })
    }
}

/// IOProc starten. Frisch erzeugte Aggregate Devices sind manchmal noch nicht bereit.
fn start(aggregate_id: AudioObjectID, io_proc: AudioDeviceIOProcID) -> ca::OSStatus {
    let mut last = 0;
    for _ in 0..20 {
        last = unsafe { AudioDeviceStart(aggregate_id, io_proc) };
        if last == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    last
}

impl Drop for Io {
    fn drop(&mut self) {
        unsafe {
            AudioDeviceStop(self.aggregate_id, self.io_proc);
            AudioDeviceDestroyIOProcID(self.aggregate_id, self.io_proc);
            AudioHardwareDestroyAggregateDevice(self.aggregate_id);
            AudioHardwareDestroyProcessTap(self.tap_id);
        }
    }
}

/// Die Umleitung einer App.
pub struct AppTap {
    io: Io,
    /// Die Prozess-Objekte, auf die dieser Tap zeigt (um Änderungen zu erkennen).
    pub objects: Vec<AudioObjectID>,
}

impl AppTap {
    /// Umleitung für die Prozesse einer App, ausgegeben auf dem Gerät `output_uid`
    /// (die Systemausgabe oder ein eigenes Gerät der App). Der Ton läuft durch die
    /// Plugins in `chain`. Laufen am Master Plugins, geht er danach über `feed` dorthin.
    pub fn new(app_key: &str, objects: &[AudioObjectID], gain: f32, output_uid: &str, chain: Arc<SharedChain>, feed: Arc<Feed>) -> Result<Self, CaError> {
        // Stereo-Mixdown aller Prozesse der App.
        let desc = unsafe { CATapDescription::initStereoMixdownOfProcesses(CATapDescription::alloc(), &numbers(objects)) };
        set_up(&desc, app_key);
        let sound = chain.clone();
        let io = Io::new(app_key, &desc, output_uid, true, &chain, Shared::new(gain), move |sh, input, output, skip_in, route| unsafe {
            process(sh, &sound, &feed, input, output, skip_in, route);
        })?;
        Ok(Self { io, objects: objects.to_vec() })
    }

    pub fn output_uid(&self) -> &str {
        &self.io.output_uid
    }

    pub fn set_gain(&self, gain: f32) {
        self.io.shared.set_gain(gain);
    }

    pub fn describe(&self) -> String {
        self.io.describe()
    }

    pub fn silence(&self) -> Duration {
        self.io.silence()
    }
}

/// Die Umleitung am Master: der Ton des ganzen Macs außer VolMix selbst und den Prozessen
/// in `excluded`, dazu der Ton der Apps mit eigener Umleitung (über `bus`).
pub struct MasterTap {
    io: Io,
    desc: Retained<CATapDescription>,
    /// VolMix selbst. Muss immer ausgelassen werden, sonst hört es seine eigene Ausgabe.
    own: AudioObjectID,
    excluded: Vec<AudioObjectID>,
    bus: Arc<Bus>,
}

// Die Beschreibung wird nur unter der Sperre des Mixers benutzt.
unsafe impl Send for MasterTap {}

impl MasterTap {
    pub fn new(exclude: &[AudioObjectID], output_uid: &str, chain: &Arc<SharedChain>, bus: &Arc<Bus>, wait: bool) -> Result<Self, CaError> {
        let own = procs::own_object()?;
        let desc = unsafe { CATapDescription::initStereoGlobalTapButExcludeProcesses(CATapDescription::alloc(), &numbers(&with_own(own, exclude))) };
        set_up(&desc, "Master");
        let (sound, sum) = (chain.clone(), bus.clone());
        let io = Io::new("Master", &desc, output_uid, wait, chain, Shared::new(1.0), move |sh, input, output, skip_in, route| unsafe {
            measure(sh, input);
            sum.render(&sound, inputs(input), outputs(output), frames(output), skip_in, route);
        })?;
        Ok(Self { io, desc, own, excluded: exclude.to_vec(), bus: bus.clone() })
    }

    pub fn output_uid(&self) -> &str {
        &self.io.output_uid
    }

    pub fn excluded(&self) -> &[AudioObjectID] {
        &self.excluded
    }

    pub fn describe(&self) -> String {
        self.io.describe()
    }

    /// Andere Prozesse auslassen, während der Ton weiterläuft. Danach nachsehen, ob es
    /// auch angekommen ist.
    pub fn set_excluded(&mut self, exclude: &[AudioObjectID]) -> Result<(), CaError> {
        let all = with_own(self.own, exclude);
        unsafe { self.desc.setProcesses(&numbers(&all)) };
        // Wie bei jedem Objekt in Core Audio: ein Zeiger auf den Objekt-Zeiger.
        let ptr: *const CATapDescription = Retained::as_ptr(&self.desc);
        ca::set_el(self.io.tap_id, kAudioTapPropertyDescription, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain, ptr)?;
        let now: *mut CATapDescription = ca::get(self.io.tap_id, kAudioTapPropertyDescription, kAudioObjectPropertyScopeGlobal)?;
        // Gelesene Objekte gehören dem Aufrufer (+1).
        let Some(now) = (unsafe { Retained::from_raw(now) }) else {
            return Err(CaError { what: "kAudioTapPropertyDescription", status: kAudioHardwareUnspecifiedError as ca::OSStatus });
        };
        let mut set: Vec<AudioObjectID> = unsafe { now.processes() }.iter().map(|n| n.as_u32()).collect();
        set.sort_unstable();
        if set != all {
            return Err(CaError { what: "kAudioTapPropertyDescription (processes)", status: kAudioHardwareIllegalOperationError as ca::OSStatus });
        }
        self.excluded = exclude.to_vec();
        Ok(())
    }

    /// Anhalten und gleich wieder scharf stellen: Core Audio wartet dann auf den nächsten
    /// Ton (`kAudioAggregateDeviceTapAutoStartKey`). Liefe sie weiter, hielte sie den Mac wach.
    pub fn rest(&mut self) -> Result<(), CaError> {
        let io = &self.io;
        check("AudioDeviceStop", unsafe { AudioDeviceStop(io.aggregate_id, io.io_proc) })?;
        self.bus.stopped();
        check("AudioDeviceStart", start(io.aggregate_id, io.io_proc))
    }
}

/// Aufsteigend sortiert, ohne Doppelte.
fn with_own(own: AudioObjectID, exclude: &[AudioObjectID]) -> Vec<AudioObjectID> {
    let mut all: Vec<AudioObjectID> = exclude.iter().copied().chain([own]).collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// Die Puffer einer AudioBufferList (leer bei Null-Zeiger).
#[inline]
unsafe fn buffers<'a>(list: *const AudioBufferList) -> &'a [AudioBuffer] {
    if list.is_null() {
        return &[];
    }
    let n = unsafe { (*list).mNumberBuffers } as usize;
    let first = unsafe { std::ptr::addr_of!((*list).mBuffers) } as *const AudioBuffer;
    unsafe { std::slice::from_raw_parts(first, n) }
}

/// Zeiger auf die Samples eines Puffers und ihre Anzahl; `None` bei fehlenden oder
/// falsch ausgerichteten Daten.
#[inline]
fn samples_ptr(b: &AudioBuffer) -> Option<(*mut f32, usize)> {
    let ptr = b.mData as *mut f32;
    (!ptr.is_null() && ptr.is_aligned()).then_some((ptr, b.mDataByteSize as usize / size_of::<f32>()))
}

/// Eingangspuffer als (Daten, Kanalzahl).
unsafe fn inputs<'a>(list: *const AudioBufferList) -> impl Iterator<Item = (&'a [f32], usize)> + Clone {
    unsafe { buffers(list) }.iter().map(|b| {
        let data: &[f32] = match samples_ptr(b) {
            Some((p, n)) => unsafe { std::slice::from_raw_parts(p, n) },
            None => &[],
        };
        (data, b.mNumberChannels as usize)
    })
}

/// Ausgabepuffer als (Daten, Kanalzahl). Nur einmal zur selben Zeit benutzen.
unsafe fn outputs<'a>(list: *mut AudioBufferList) -> impl Iterator<Item = (&'a mut [f32], usize)> {
    unsafe { buffers(list) }.iter().map(|b| {
        let data: &mut [f32] = match samples_ptr(b) {
            Some((p, n)) => unsafe { std::slice::from_raw_parts_mut(p, n) },
            None => &mut [],
        };
        (data, b.mNumberChannels as usize)
    })
}

/// Länge eines Durchgangs in Frames.
unsafe fn frames(list: *const AudioBufferList) -> usize {
    unsafe { buffers(list) }
        .iter()
        .filter_map(|b| samples_ptr(b).map(|(_, n)| n / (b.mNumberChannels.max(1) as usize)))
        .max()
        .unwrap_or(0)
}

/// Für den Fehlerbericht: Was kommt an, und wie laut?
unsafe fn measure(sh: &Shared, input: *const AudioBufferList) {
    let (mut buffers, mut channels, mut frames, mut peak) = (0u32, 0u32, 0u32, 0f32);
    for (data, ch) in unsafe { inputs(input) } {
        buffers += 1;
        channels += ch as u32;
        frames = frames.max((data.len() / ch.max(1)) as u32);
        peak = data.iter().fold(peak, |m, x| if x.is_finite() { m.max(x.abs()) } else { m });
    }
    sh.layout.store((buffers.min(0xffff) << 16) | channels.min(0xffff), Ordering::Relaxed);
    sh.frames.store(frames, Ordering::Relaxed);
    sh.peak.store(peak.to_bits(), Ordering::Relaxed);
    if frames > 0 {
        if peak == 0.0 {
            sh.silent_frames.fetch_add(u64::from(frames), Ordering::Relaxed);
        } else {
            sh.silent_frames.store(0, Ordering::Relaxed);
            sh.heard.store(true, Ordering::Relaxed);
        }
    }
}

/// Echtzeit-Verarbeitung einer App: keine Speicher-Anforderung, kein Warten. Die Rechnung
/// selbst steckt in `volmix_core::dsp`, `fx` und `bus` (dort getestet).
unsafe fn process(sh: &Shared, chain: &SharedChain, feed: &Feed, input: *const AudioBufferList, output: *mut AudioBufferList, skip_in: usize, route: Route) {
    let target = f32::from_bits(sh.target.load(Ordering::Relaxed));
    let start = f32::from_bits(sh.current.load(Ordering::Relaxed));
    unsafe { measure(sh, input) };
    let end = chain.render_all(unsafe { inputs(input) }, unsafe { outputs(output) }, skip_in, route, start, target);
    sh.current.store(end.to_bits(), Ordering::Relaxed);
    // Laufen am Master Plugins, gibt er den Ton aus; hier bleibt es dann still.
    if feed.active() && feed.push(unsafe { inputs(output) }, route) {
        unsafe { outputs(output) }.for_each(|(data, _)| data.fill(0.0));
    }
}
