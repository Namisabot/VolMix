//! Simulierter Betrieb: beliebige Folgen von Ereignissen.
#![no_main]

use libfuzzer_sys::fuzz_target;
use volmix_core::fake;

fuzz_target!(|data: &[u8]| {
    if let Err(e) = fake::check_world(data) {
        panic!("{e}");
    }
});
