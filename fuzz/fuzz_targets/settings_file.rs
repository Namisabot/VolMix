//! Gespeicherte Dateien (Lautstärken, ausgeblendete Apps, Darstellung) mit beliebigem Inhalt.
#![no_main]

use libfuzzer_sys::fuzz_target;
use volmix_core::fake;

fuzz_target!(|data: &[u8]| {
    if let Err(e) = fake::check_settings(data) {
        panic!("{e}");
    }
});
