//! Kleine Hilfsfunktionen rund um die Core Audio Property-API.

use std::ffi::c_void;
use std::mem::{size_of, MaybeUninit};
use std::ptr::NonNull;

use objc2_core_audio::*;
use objc2_core_foundation::{CFRetained, CFString};

pub type OSStatus = i32;

#[derive(Debug)]
pub struct CaError {
    pub what: &'static str,
    pub status: OSStatus,
}

impl std::fmt::Display for CaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Ohne Worte in einer Sprache: Name des Aufrufs und Fehlercode
        write!(f, "{}: {}", self.what, volmix_core::device::status_text(self.status))
    }
}

impl std::error::Error for CaError {}

pub fn check(what: &'static str, status: OSStatus) -> Result<(), CaError> {
    if status == 0 { Ok(()) } else { Err(CaError { what, status }) }
}

pub fn addr(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Liest eine Property fester Größe (Element "Main").
pub fn get<T: Copy>(obj: AudioObjectID, selector: u32, scope: u32) -> Result<T, CaError> {
    get_el(obj, selector, scope, kAudioObjectPropertyElementMain)
}

/// Liest eine Property fester Größe für ein bestimmtes Element (z. B. Kanal).
pub fn get_el<T: Copy>(obj: AudioObjectID, selector: u32, scope: u32, element: u32) -> Result<T, CaError> {
    let mut a = AudioObjectPropertyAddress { mSelector: selector, mScope: scope, mElement: element };
    let mut size = size_of::<T>() as u32;
    let mut out = MaybeUninit::<T>::uninit();
    let st = unsafe {
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(&mut a),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(out.as_mut_ptr() as *mut c_void),
        )
    };
    check("AudioObjectGetPropertyData", st)?;
    Ok(unsafe { out.assume_init() })
}

/// Schreibt eine Property fester Größe für ein bestimmtes Element.
pub fn set_el<T: Copy>(obj: AudioObjectID, selector: u32, scope: u32, element: u32, value: T) -> Result<(), CaError> {
    let mut a = AudioObjectPropertyAddress { mSelector: selector, mScope: scope, mElement: element };
    let mut v = value;
    let st = unsafe {
        AudioObjectSetPropertyData(
            obj,
            NonNull::from(&mut a),
            0,
            std::ptr::null(),
            size_of::<T>() as u32,
            NonNull::new_unchecked(&mut v as *mut T as *mut c_void),
        )
    };
    check("AudioObjectSetPropertyData", st)
}

/// Gibt es die Property und darf sie geändert werden?
pub fn settable(obj: AudioObjectID, selector: u32, scope: u32, element: u32) -> bool {
    let mut a = AudioObjectPropertyAddress { mSelector: selector, mScope: scope, mElement: element };
    if !unsafe { AudioObjectHasProperty(obj, NonNull::from(&mut a)) } {
        return false;
    }
    let mut out: u8 = 0;
    let st = unsafe { AudioObjectIsPropertySettable(obj, NonNull::from(&mut a), NonNull::from(&mut out)) };
    st == 0 && out != 0
}

/// Liest eine Property variabler Länge als Vec<T>.
pub fn get_vec<T: Copy>(obj: AudioObjectID, selector: u32, scope: u32) -> Result<Vec<T>, CaError> {
    let mut a = addr(selector, scope);
    let mut size: u32 = 0;
    let st = unsafe {
        AudioObjectGetPropertyDataSize(obj, NonNull::from(&mut a), 0, std::ptr::null(), NonNull::from(&mut size))
    };
    check("AudioObjectGetPropertyDataSize", st)?;
    let n = size as usize / size_of::<T>();
    if n == 0 {
        return Ok(Vec::new());
    }
    let mut v: Vec<T> = Vec::with_capacity(n);
    let st = unsafe {
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(&mut a),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(v.as_mut_ptr() as *mut c_void),
        )
    };
    check("AudioObjectGetPropertyData", st)?;
    unsafe { v.set_len(size as usize / size_of::<T>()) };
    Ok(v)
}

/// Liest eine CFString-Property (Rückgabe ist laut Core-Audio-Konvention +1 retained).
pub fn get_string(obj: AudioObjectID, selector: u32, scope: u32) -> Result<String, CaError> {
    let raw: *const CFString = get(obj, selector, scope)?;
    let Some(ptr) = NonNull::new(raw as *mut CFString) else {
        return Ok(String::new());
    };
    let s: CFRetained<CFString> = unsafe { CFRetained::from_raw(ptr) };
    Ok(s.to_string())
}

pub fn default_output_device() -> Result<AudioObjectID, CaError> {
    get(
        kAudioObjectSystemObject as AudioObjectID,
        kAudioHardwarePropertyDefaultOutputDevice,
        kAudioObjectPropertyScopeGlobal,
    )
}

pub fn device_uid(dev: AudioObjectID) -> Result<String, CaError> {
    get_string(dev, kAudioDevicePropertyDeviceUID, kAudioObjectPropertyScopeGlobal)
}

/// Das Gerät mit dieser UID (z. B. ein eigenes Ausgabegerät einer App).
pub fn device_by_uid(uid: &str) -> Result<AudioObjectID, CaError> {
    let ids: Vec<AudioObjectID> =
        get_vec(kAudioObjectSystemObject as AudioObjectID, kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal)?;
    ids.into_iter()
        .find(|&id| device_uid(id).is_ok_and(|u| u == uid))
        .ok_or(CaError { what: "kAudioDevicePropertyDeviceUID", status: kAudioHardwareBadDeviceError as OSStatus })
}

// Die Auswertung in volmix-core setzt dieses Speicher-Layout voraus.
const _: () = {
    use objc2_core_audio_types::{AudioBuffer, AudioBufferList};
    assert!(std::mem::offset_of!(AudioBufferList, mBuffers) == volmix_core::abl::FIRST_BUFFER);
    assert!(size_of::<AudioBuffer>() == volmix_core::abl::BUFFER_SIZE);
    assert!(std::mem::offset_of!(AudioBuffer, mNumberChannels) == 0);
};

/// Anzahl der Kanäle eines Geräts in einem Scope (Input/Output).
pub fn channel_count(dev: AudioObjectID, scope: u32) -> u32 {
    // AudioBufferList hat variable Länge, daher als Bytes lesen.
    get_vec::<u8>(dev, kAudioDevicePropertyStreamConfiguration, scope)
        .map(|bytes| volmix_core::abl::channel_count(&bytes))
        .unwrap_or(0)
}

/// Bevorzugte Stereo-Kanäle (1-basiert) des Ausgabegeräts, Standard [1, 2].
pub fn preferred_stereo(dev: AudioObjectID) -> [u32; 2] {
    get::<[u32; 2]>(dev, kAudioDevicePropertyPreferredChannelsForStereo, kAudioObjectPropertyScopeOutput)
        .unwrap_or([1, 2])
}
