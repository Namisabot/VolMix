//! Mithören am ganzen Mac für den Visualizer: ein Process Tap auf alles, was der Mac
//! ausgibt, ohne etwas stumm zu schalten oder zu verändern.
//!
//! Ausgelassen werden VolMix selbst und die Apps, deren Ton VolMix umleitet: Deren Ton
//! schickt die jeweilige Umleitung an den Visualizer, so wie man ihn hört (siehe
//! `AppTap::feed_visualizer`). Sonst käme er doppelt oder in der falschen Lautstärke an.

use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSNumber, NSString, NSUUID};
use volmix_core::visfeed::{Feed, Ring, MASTER};
use volmix_core::{device, dsp};

use crate::ca::{self, check, CaError};
use crate::tap::{buffers, dict, obj, samples_ptr, IoBlock};

pub struct ListenTap {
    tap_id: AudioObjectID,
    aggregate_id: AudioObjectID,
    io_proc: AudioDeviceIOProcID,
    _block: RcBlock<IoBlock>,
    _feed: Feed,
    /// Die Prozess-Objekte, die ausgelassen werden (sortiert).
    pub exclude: Vec<AudioObjectID>,
    /// UID des Ausgabegeräts, für das der Tap gebaut wurde.
    pub output_uid: String,
}

// Die Core-Audio-IDs sind einfache Zahlen; der Block wird nur von Core Audio aufgerufen.
unsafe impl Send for ListenTap {}

/// Das Prozess-Objekt von VolMix selbst, wenn Core Audio eins kennt.
pub fn own_object() -> Option<AudioObjectID> {
    let pid = std::process::id() as i32;
    let mut a = ca::addr(kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioObjectPropertyScopeGlobal);
    let mut object: AudioObjectID = 0;
    let mut size = size_of::<AudioObjectID>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&mut a),
            size_of::<i32>() as u32,
            (&raw const pid).cast(),
            NonNull::from(&mut size),
            NonNull::from(&mut object).cast(),
        )
    };
    (status == 0 && object != 0).then_some(object)
}

impl ListenTap {
    /// Hört allem zu, was auf dem Mac spielt, außer den Prozessen `exclude`, und schickt es
    /// als Quelle „ganzer Mac“ an den Socket `to` des Visualizers. `output_uid` ist das
    /// Ausgabegerät, das den Takt gibt.
    pub fn new(exclude: &[AudioObjectID], output_uid: &str, to: &Path) -> Result<Self, String> {
        let out_dev = ca::device_by_uid(output_uid).map_err(|e| e.to_string())?;
        // Im Eingang des Aggregate Devices stehen zuerst die Eingänge des Geräts, dann der Tap.
        let skip_in = ca::channel_count(out_dev, kAudioObjectPropertyScopeInput) as usize;

        // 1. Tap-Beschreibung: Stereo-Mixdown von allem außer `exclude`, nichts wird stumm.
        let nums: Vec<Retained<NSNumber>> = exclude.iter().map(|&o| NSNumber::new_u32(o)).collect();
        let procs = NSArray::from_retained_slice(&nums);
        let desc = unsafe { CATapDescription::initStereoGlobalTapButExcludeProcesses(CATapDescription::alloc(), &procs) };
        unsafe {
            desc.setName(&NSString::from_str("VolMix Visualizer"));
            desc.setUUID(&NSUUID::new());
            desc.setPrivate(true);
            desc.setMuteBehavior(CATapMuteBehavior::Unmuted);
        }
        let tap_uuid = unsafe { desc.UUID() }.UUIDString().to_string();
        let mut tap_id: AudioObjectID = 0;
        check("AudioHardwareCreateProcessTap", unsafe { AudioHardwareCreateProcessTap(Some(&desc), &mut tap_id) }).map_err(|e| e.to_string())?;
        let cleanup_tap = |e: CaError| {
            unsafe { AudioHardwareDestroyProcessTap(tap_id) };
            e.to_string()
        };

        // 2. Private Aggregate Device: Ausgabegerät (für den Takt) + Tap, wie bei den Umleitungen.
        let agg_uid = NSString::from_str(&format!("{}{}", device::OWN_UID_PREFIX, NSUUID::new().UUIDString()));
        let sub = dict(vec![(kAudioSubDeviceUIDKey, obj(NSString::from_str(output_uid)))]);
        let tap = dict(vec![
            (kAudioSubTapUIDKey, obj(NSString::from_str(&tap_uuid))),
            (kAudioSubTapDriftCompensationKey, obj(NSNumber::new_bool(true))),
        ]);
        let desc = dict(vec![
            (kAudioAggregateDeviceNameKey, obj(NSString::from_str("VolMix Visualizer"))),
            (kAudioAggregateDeviceUIDKey, obj(agg_uid)),
            (kAudioAggregateDeviceMainSubDeviceKey, obj(NSString::from_str(output_uid))),
            (kAudioAggregateDeviceIsPrivateKey, obj(NSNumber::new_bool(true))),
            (kAudioAggregateDeviceIsStackedKey, obj(NSNumber::new_bool(false))),
            (kAudioAggregateDeviceTapAutoStartKey, obj(NSNumber::new_bool(true))),
            (kAudioAggregateDeviceSubDeviceListKey, obj(NSArray::from_retained_slice(&[sub]))),
            (kAudioAggregateDeviceTapListKey, obj(NSArray::from_retained_slice(&[tap]))),
        ]);
        // NSDictionary ist "toll-free bridged" zu CFDictionary.
        let cf: &CFDictionary = unsafe { &*(Retained::as_ptr(&desc) as *const CFDictionary) };
        let mut aggregate_id: AudioObjectID = 0;
        check("AudioHardwareCreateAggregateDevice", unsafe { AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut aggregate_id)) }).map_err(cleanup_tap)?;
        let cleanup_all = |e: String| unsafe {
            AudioHardwareDestroyAggregateDevice(aggregate_id);
            AudioHardwareDestroyProcessTap(tap_id);
            e
        };

        let rate: f64 = ca::get(aggregate_id, kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal)
            .or_else(|_| ca::get(out_dev, kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal))
            .unwrap_or(48_000.0);
        let ring = Arc::new(Ring::for_feed());
        let feed = Feed::with_ring(MASTER, rate as u32, to.to_path_buf(), ring.clone()).map_err(|e| cleanup_all(format!("cannot send to the visualizer: {e}")))?;

        // 3. IOProc: den Tap in den Ring schreiben. Ausgegeben wird nichts (Stille).
        let block = RcBlock::new(
            move |_now: NonNull<AudioTimeStamp>,
                  input: NonNull<AudioBufferList>,
                  _in_time: NonNull<AudioTimeStamp>,
                  output: NonNull<AudioBufferList>,
                  _out_time: NonNull<AudioTimeStamp>| {
                unsafe { process(&ring, input.as_ptr(), output.as_ptr(), skip_in) };
            },
        );
        let mut io_proc: AudioDeviceIOProcID = None;
        check("AudioDeviceCreateIOProcIDWithBlock", unsafe {
            AudioDeviceCreateIOProcIDWithBlock(NonNull::from(&mut io_proc), aggregate_id, None, &*block as *const _ as *mut _)
        })
        .map_err(|e| cleanup_all(e.to_string()))?;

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
            return Err(cleanup_all(CaError { what: "AudioDeviceStart", status: last }.to_string()));
        }
        Ok(Self { tap_id, aggregate_id, io_proc, _block: block, _feed: feed, exclude: exclude.to_vec(), output_uid: output_uid.to_string() })
    }
}

impl Drop for ListenTap {
    fn drop(&mut self) {
        unsafe {
            AudioDeviceStop(self.aggregate_id, self.io_proc);
            AudioDeviceDestroyIOProcID(self.aggregate_id, self.io_proc);
            AudioHardwareDestroyAggregateDevice(self.aggregate_id);
            AudioHardwareDestroyProcessTap(self.tap_id);
        }
    }
}

/// Echtzeit: keine Speicher-Anforderung, kein Warten.
unsafe fn process(ring: &Ring, input: *const AudioBufferList, output: *mut AudioBufferList, skip_in: usize) {
    let inputs = unsafe { buffers(input) }.iter().map(|b| {
        let data: &[f32] = match samples_ptr(b) {
            Some((p, n)) => unsafe { std::slice::from_raw_parts(p, n) },
            None => &[],
        };
        (data, b.mNumberChannels as usize)
    });
    let (left, right) = dsp::tap_pair(inputs, skip_in);
    ring.write_pair(left, right);
    // Dieser IOProc gibt nichts aus.
    for b in unsafe { buffers(output) } {
        if let Some((p, n)) = samples_ptr(b) {
            unsafe { std::slice::from_raw_parts_mut(p, n) }.fill(0.0);
        }
    }
}
