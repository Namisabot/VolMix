//! Rohdaten von Core Audio und macOS (Kanallisten, Fehlercodes, Kopien von VolMix).
#![no_main]

use libfuzzer_sys::fuzz_target;
use volmix_core::fake;

fuzz_target!(|data: &[u8]| {
    if let Err(e) = fake::check_device_data(data) {
        panic!("{e}");
    }
});
