//! Ein Process Tap + Aggregate Device + IOProc für eine App.

use std::ffi::CStr;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, Ordering};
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

use crate::ca::{self, check, CaError};

/// Zustand, den UI-Thread und Audio-Thread teilen (lock-frei).
pub struct Shared {
    /// Ziel-Verstärkung (f32-Bits), 0.0 = stumm.
    target: AtomicU32,
    /// Aktuelle Verstärkung (f32-Bits), nur vom Audio-Thread geschrieben.
    current: AtomicU32,
}

impl Shared {
    pub fn new(gain: f32) -> Arc<Self> {
        Arc::new(Self { target: AtomicU32::new(gain.to_bits()), current: AtomicU32::new(gain.to_bits()) })
    }
    pub fn set_gain(&self, gain: f32) {
        self.target.store(gain.to_bits(), Ordering::Relaxed);
    }
}

pub struct AppTap {
    tap_id: AudioObjectID,
    aggregate_id: AudioObjectID,
    io_proc: AudioDeviceIOProcID,
    _block: RcBlock<dyn Fn(NonNull<AudioTimeStamp>, NonNull<AudioBufferList>, NonNull<AudioTimeStamp>, NonNull<AudioBufferList>, NonNull<AudioTimeStamp>)>,
    pub shared: Arc<Shared>,
    /// Die Prozess-Objekte, auf die dieser Tap zeigt (um Änderungen zu erkennen).
    pub objects: Vec<AudioObjectID>,
    /// UID des Ausgabegeräts, für das der Tap gebaut wurde.
    pub output_uid: String,
}

// Die Core-Audio-IDs sind einfache Zahlen; der Block wird nur von Core Audio aufgerufen.
unsafe impl Send for AppTap {}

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

impl AppTap {
    pub fn new(app_key: &str, objects: &[AudioObjectID], gain: f32) -> Result<Self, CaError> {
        let out_dev = ca::default_output_device()?;
        let output_uid = ca::device_uid(out_dev)?;
        let skip_in = ca::channel_count(out_dev, kAudioObjectPropertyScopeInput) as usize;
        let stereo = ca::preferred_stereo(out_dev);
        let out_l = stereo[0].saturating_sub(1) as usize;
        let out_r = stereo[1].saturating_sub(1) as usize;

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
        let agg_uid = NSString::from_str(&format!("{}{}", crate::system::OWN_UID_PREFIX, NSUUID::new().UUIDString()));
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

        // 3. IOProc: Tap lesen, Lautstärke anwenden, ausgeben.
        let shared = Shared::new(gain);
        let sh = shared.clone();
        let block = RcBlock::new(
            move |_now: NonNull<AudioTimeStamp>,
                  input: NonNull<AudioBufferList>,
                  _in_time: NonNull<AudioTimeStamp>,
                  output: NonNull<AudioBufferList>,
                  _out_time: NonNull<AudioTimeStamp>| {
                unsafe { process(&sh, input.as_ptr(), output.as_ptr(), skip_in, out_l, out_r) };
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
        })
    }
}

impl Drop for AppTap {
    fn drop(&mut self) {
        unsafe {
            AudioDeviceStop(self.aggregate_id, self.io_proc);
            AudioDeviceDestroyIOProcID(self.aggregate_id, self.io_proc);
            AudioHardwareDestroyAggregateDevice(self.aggregate_id);
            AudioHardwareDestroyProcessTap(self.tap_id);
        }
    }
}

/// Liefert (Zeiger, Abstand zwischen Samples, Anzahl Frames) für Kanal `ch`
/// über alle Buffer hinweg (interleaved oder nicht).
#[inline]
unsafe fn channel(list: *const AudioBufferList, ch: usize) -> Option<(*mut f32, usize, usize)> {
    if list.is_null() {
        return None;
    }
    let n = unsafe { (*list).mNumberBuffers } as usize;
    let bufs = unsafe { std::ptr::addr_of!((*list).mBuffers) } as *const AudioBuffer;
    let mut base = 0usize;
    for i in 0..n {
        let b = unsafe { &*bufs.add(i) };
        let nch = b.mNumberChannels as usize;
        if ch < base + nch {
            if b.mData.is_null() || nch == 0 {
                return None;
            }
            let frames = b.mDataByteSize as usize / (4 * nch);
            let ptr = unsafe { (b.mData as *mut f32).add(ch - base) };
            return Some((ptr, nch, frames));
        }
        base += nch;
    }
    None
}

#[inline]
unsafe fn total_channels(list: *const AudioBufferList) -> usize {
    if list.is_null() {
        return 0;
    }
    let n = unsafe { (*list).mNumberBuffers } as usize;
    let bufs = unsafe { std::ptr::addr_of!((*list).mBuffers) } as *const AudioBuffer;
    (0..n).map(|i| unsafe { (*bufs.add(i)).mNumberChannels as usize }).sum()
}

/// Echtzeit-Verarbeitung: keine Allokation, keine Locks.
unsafe fn process(
    sh: &Shared,
    input: *const AudioBufferList,
    output: *mut AudioBufferList,
    skip_in: usize,
    out_l: usize,
    out_r: usize,
) {
    let target = f32::from_bits(sh.target.load(Ordering::Relaxed));
    let start = f32::from_bits(sh.current.load(Ordering::Relaxed));

    let in_total = unsafe { total_channels(input) };
    let tap_l = unsafe { channel(input, skip_in) };
    let tap_r = if in_total > skip_in + 1 { unsafe { channel(input, skip_in + 1) } } else { tap_l };

    // ~30 ms Rampe bei 48 kHz, verhindert Knacken.
    const STEP: f32 = 1.0 / 1440.0;
    let out_total = unsafe { total_channels(output) };
    let mut end = start;
    for oc in 0..out_total {
        let Some((op, ostride, oframes)) = (unsafe { channel(output, oc) }) else { continue };
        let src = if oc == out_l { tap_l } else if oc == out_r { tap_r } else { None };
        match src {
            Some((ip, istride, iframes)) => {
                let frames = oframes.min(iframes);
                let mut g = start;
                for f in 0..frames {
                    let d = target - g;
                    g += d.clamp(-STEP, STEP);
                    unsafe { *op.add(f * ostride) = *ip.add(f * istride) * g };
                }
                for f in frames..oframes {
                    unsafe { *op.add(f * ostride) = 0.0 };
                }
                end = g;
            }
            None => {
                for f in 0..oframes {
                    unsafe { *op.add(f * ostride) = 0.0 };
                }
            }
        }
    }
    sh.current.store(end.to_bits(), Ordering::Relaxed);
}
