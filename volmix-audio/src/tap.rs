//! Ein Process Tap + Aggregate Device + IOProc für eine App.

use std::ffi::CStr;
use std::ptr::NonNull;
use std::path::Path;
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
use volmix_core::device;
use volmix_core::dsp::{self, Route};
use volmix_core::fx::SharedChain;
use volmix_core::visfeed::{self, Feed, Ring};

use crate::ca::{self, check, CaError};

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
    /// Soll der Audio-Thread den ausgegebenen Ton für den Visualizer mitschreiben?
    monitor: AtomicBool,
    /// Dorthin schreibt er ihn.
    ring: Arc<Ring>,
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
            monitor: AtomicBool::new(false),
            ring: Arc::new(Ring::for_feed()),
        })
    }
    pub fn set_gain(&self, gain: f32) {
        self.target.store(gain.to_bits(), Ordering::Relaxed);
    }
}

/// Der IOProc-Block: Zeitpunkte und Puffer, wie Core Audio sie übergibt.
pub(crate) type IoBlock = dyn Fn(
    NonNull<AudioTimeStamp>,
    NonNull<AudioBufferList>,
    NonNull<AudioTimeStamp>,
    NonNull<AudioBufferList>,
    NonNull<AudioTimeStamp>,
);

pub struct AppTap {
    tap_id: AudioObjectID,
    aggregate_id: AudioObjectID,
    io_proc: AudioDeviceIOProcID,
    _block: RcBlock<IoBlock>,
    pub shared: Arc<Shared>,
    /// Die Prozess-Objekte, auf die dieser Tap zeigt (um Änderungen zu erkennen).
    pub objects: Vec<AudioObjectID>,
    /// UID des Ausgabegeräts, für das der Tap gebaut wurde.
    pub output_uid: String,
    rate: f64,
    skip_in: usize,
    route: Route,
    /// Schickt den ausgegebenen Ton an den Visualizer, solange der läuft.
    feed: Option<Feed>,
}

/// Jede Umleitung ist für den Visualizer eine eigene Quelle.
static NEXT_PART: AtomicU32 = AtomicU32::new(1);

impl AppTap {
    /// Den ausgegebenen Ton dieser App an den Visualizer schicken (an dessen Socket `to`)
    /// oder damit aufhören. Das Mithören am ganzen Mac lässt umgeleitete Apps aus; so
    /// kommen sie mit ihrer Lautstärke und ihren Plugins ins Bild.
    pub fn feed_visualizer(&mut self, to: Option<&Path>) {
        match to {
            Some(to) if self.feed.is_none() => {
                let part = visfeed::APP_PART | (NEXT_PART.fetch_add(1, Ordering::Relaxed) & !visfeed::APP_PART);
                match Feed::with_ring(part, self.rate as u32, to.to_path_buf(), self.shared.ring.clone()) {
                    Ok(feed) => {
                        self.feed = Some(feed);
                        self.shared.monitor.store(true, Ordering::Relaxed);
                    }
                    Err(e) => log::warn!("visualizer: cannot send an app's sound: {e}"),
                }
            }
            None if self.feed.is_some() => {
                self.shared.monitor.store(false, Ordering::Relaxed);
                self.feed = None;
            }
            _ => {}
        }
    }

    /// Für den Fehlerbericht (ohne Gerätenamen und -kennungen).
    pub fn describe(&self) -> String {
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
    pub fn silence(&self) -> Duration {
        let frames = self.shared.silent_frames.load(Ordering::Relaxed);
        if self.rate > 0.0 { Duration::from_secs_f64(frames as f64 / self.rate) } else { Duration::ZERO }
    }
}

// Die Core-Audio-IDs sind einfache Zahlen; der Block wird nur von Core Audio aufgerufen.
unsafe impl Send for AppTap {}

pub(crate) fn ns(s: &CStr) -> Retained<NSString> {
    NSString::from_str(s.to_str().unwrap())
}

pub(crate) fn dict(pairs: Vec<(&CStr, Retained<AnyObject>)>) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<Retained<NSString>> = pairs.iter().map(|(k, _)| ns(k)).collect();
    let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let vals: Vec<Retained<AnyObject>> = pairs.into_iter().map(|(_, v)| v).collect();
    NSDictionary::from_retained_objects(&key_refs, &vals)
}

pub(crate) fn obj<T: objc2::Message>(r: Retained<T>) -> Retained<AnyObject> {
    // Jede Objective-C-Instanz ist ein AnyObject.
    unsafe { Retained::cast_unchecked(r) }
}

impl AppTap {
    /// Umleitung für die Prozesse einer App, ausgegeben auf dem Gerät `output_uid`
    /// (die Systemausgabe oder ein eigenes Gerät der App). Der Ton läuft durch die
    /// Plugins in `chain`.
    pub fn new(app_key: &str, objects: &[AudioObjectID], gain: f32, output_uid: &str, chain: Arc<SharedChain>) -> Result<Self, CaError> {
        let out_dev = ca::device_by_uid(output_uid)?;
        let output_uid = output_uid.to_string();
        // Im Eingang des Aggregate Devices stehen zuerst die Eingänge des Geräts, dann der Tap.
        let skip_in = ca::channel_count(out_dev, kAudioObjectPropertyScopeInput) as usize;
        let route = Route::from_preferred(ca::preferred_stereo(out_dev));

        // 1. Tap-Beschreibung: Stereo-Mixdown aller Prozesse der App.
        let nums: Vec<Retained<NSNumber>> = objects.iter().map(|&o| NSNumber::new_u32(o)).collect();
        let procs = NSArray::from_retained_slice(&nums);
        let desc = unsafe { CATapDescription::initStereoMixdownOfProcesses(CATapDescription::alloc(), &procs) };
        unsafe {
            desc.setName(&NSString::from_str(&format!("VolMix {app_key}")));
            desc.setUUID(&NSUUID::new());
            desc.setPrivate(true);
            desc.setMuteBehavior(CATapMuteBehavior::MutedWhenTapped);
        }
        let tap_uuid = unsafe { desc.UUID() }.UUIDString().to_string();

        let mut tap_id: AudioObjectID = 0;
        check("AudioHardwareCreateProcessTap", unsafe { AudioHardwareCreateProcessTap(Some(&desc), &mut tap_id) })?;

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
            (kAudioAggregateDeviceNameKey, obj(NSString::from_str(&format!("VolMix {app_key}")))),
            (kAudioAggregateDeviceUIDKey, obj(agg_uid)),
            (kAudioAggregateDeviceMainSubDeviceKey, obj(NSString::from_str(&output_uid))),
            (kAudioAggregateDeviceIsPrivateKey, obj(NSNumber::new_bool(true))),
            (kAudioAggregateDeviceIsStackedKey, obj(NSNumber::new_bool(false))),
            (kAudioAggregateDeviceTapAutoStartKey, obj(NSNumber::new_bool(true))),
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

        // 4. IOProc: Tap lesen, durch die Plugins schicken, Lautstärke anwenden, ausgeben.
        let shared = Shared::new(gain);
        let sh = shared.clone();
        let block = RcBlock::new(
            move |_now: NonNull<AudioTimeStamp>,
                  input: NonNull<AudioBufferList>,
                  _in_time: NonNull<AudioTimeStamp>,
                  output: NonNull<AudioBufferList>,
                  _out_time: NonNull<AudioTimeStamp>| {
                unsafe { process(&sh, &chain, input.as_ptr(), output.as_ptr(), skip_in, route) };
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

        // Frisch erzeugte Aggregate Devices sind manchmal noch nicht bereit.
        let mut last = 0;
        for _ in 0..20 {
            last = unsafe { AudioDeviceStart(aggregate_id, io_proc) };
            if last == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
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
            objects: objects.to_vec(),
            output_uid,
            rate,
            skip_in,
            route,
            feed: None,
        })
    }
}

impl Drop for AppTap {
    fn drop(&mut self) {
        self.shared.monitor.store(false, Ordering::Relaxed);
        unsafe {
            AudioDeviceStop(self.aggregate_id, self.io_proc);
            AudioDeviceDestroyIOProcID(self.aggregate_id, self.io_proc);
            AudioHardwareDestroyAggregateDevice(self.aggregate_id);
            AudioHardwareDestroyProcessTap(self.tap_id);
        }
    }
}

/// Die Puffer einer AudioBufferList (leer bei Null-Zeiger).
#[inline]
pub(crate) unsafe fn buffers<'a>(list: *const AudioBufferList) -> &'a [AudioBuffer] {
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
pub(crate) fn samples_ptr(b: &AudioBuffer) -> Option<(*mut f32, usize)> {
    let ptr = b.mData as *mut f32;
    (!ptr.is_null() && ptr.is_aligned()).then_some((ptr, b.mDataByteSize as usize / size_of::<f32>()))
}

/// Echtzeit-Verarbeitung: keine Speicher-Anforderung, kein Warten. Die Rechnung selbst
/// steckt in `volmix_core::dsp` und `volmix_core::fx` (dort getestet).
unsafe fn process(sh: &Shared, chain: &SharedChain, input: *const AudioBufferList, output: *mut AudioBufferList, skip_in: usize, route: Route) {
    let target = f32::from_bits(sh.target.load(Ordering::Relaxed));
    let start = f32::from_bits(sh.current.load(Ordering::Relaxed));
    // Für den Fehlerbericht: Was kommt an, und wie laut?
    let (mut channels, mut frames, mut peak) = (0u32, 0u32, 0f32);
    let ins = unsafe { buffers(input) };
    for b in ins {
        channels += b.mNumberChannels;
        if let Some((p, n)) = samples_ptr(b) {
            let data = unsafe { std::slice::from_raw_parts(p, n) };
            frames = frames.max((n / (b.mNumberChannels.max(1) as usize)) as u32);
            peak = data.iter().fold(peak, |m, x| if x.is_finite() { m.max(x.abs()) } else { m });
        }
    }
    sh.layout.store(((ins.len() as u32).min(0xffff) << 16) | channels.min(0xffff), Ordering::Relaxed);
    sh.frames.store(frames, Ordering::Relaxed);
    sh.peak.store(peak.to_bits(), Ordering::Relaxed);
    if frames > 0 {
        if peak == 0.0 {
            sh.silent_frames.fetch_add(u64::from(frames), Ordering::Relaxed);
        } else {
            sh.silent_frames.store(0, Ordering::Relaxed);
        }
    }
    let inputs = unsafe { buffers(input) }.iter().map(|b| {
        let data: &[f32] = match samples_ptr(b) {
            Some((p, n)) => unsafe { std::slice::from_raw_parts(p, n) },
            None => &[],
        };
        (data, b.mNumberChannels as usize)
    });
    let outputs = unsafe { buffers(output) }.iter().map(|b| {
        let data: &mut [f32] = match samples_ptr(b) {
            Some((p, n)) => unsafe { std::slice::from_raw_parts_mut(p, n) },
            None => &mut [],
        };
        (data, b.mNumberChannels as usize)
    });
    let end = chain.render_all(inputs, outputs, skip_in, route, start, target);
    sh.current.store(end.to_bits(), Ordering::Relaxed);
    if sh.monitor.load(Ordering::Relaxed) {
        // Was eben ausgegeben wurde, für den Visualizer.
        let written = || {
            unsafe { buffers(output) }.iter().map(|b| {
                let data: &[f32] = match samples_ptr(b) {
                    Some((p, n)) => unsafe { std::slice::from_raw_parts(p, n) },
                    None => &[],
                };
                (data, b.mNumberChannels as usize)
            })
        };
        sh.ring.write_pair(dsp::find_channel(written(), route.out_l), dsp::find_channel(written(), route.out_r));
    }
}
