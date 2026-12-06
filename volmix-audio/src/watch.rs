//! Core Audio meldet sich, wenn eine App Ton startet oder sich das Ausgabegerät ändert.
//! Dann prüft VolMix sofort, statt bis zum nächsten Sekundentakt zu warten.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::mpsc::Sender;

use objc2_core_audio::*;

unsafe extern "C-unwind" fn on_change(
    _obj: AudioObjectID,
    _count: u32,
    _addresses: NonNull<AudioObjectPropertyAddress>,
    data: *mut c_void,
) -> i32 {
    let tx = unsafe { &*(data as *const Sender<()>) };
    let _ = tx.send(());
    0
}

/// Schickt bei jeder Änderung ein Signal an `tx`.
pub fn watch(tx: Sender<()>) {
    // Lebt bis zum Programmende (Core Audio hält den Zeiger).
    let data = Box::into_raw(Box::new(tx)) as *mut c_void;
    for selector in [kAudioHardwarePropertyProcessObjectList, kAudioHardwarePropertyDefaultOutputDevice] {
        let mut a = crate::ca::addr(selector, kAudioObjectPropertyScopeGlobal);
        unsafe {
            AudioObjectAddPropertyListener(
                kAudioObjectSystemObject as AudioObjectID,
                NonNull::from(&mut a),
                Some(on_change),
                data,
            );
        }
    }
}
