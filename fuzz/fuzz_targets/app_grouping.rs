//! Zusammenfassen von Ton-Prozessen zu Apps und „System“.
#![no_main]

use libfuzzer_sys::fuzz_target;
use volmix_core::fake;

fuzz_target!(|data: &[u8]| {
    if let Err(e) = fake::check_grouping(&mut fake::ByteReader::new(data)) {
        panic!("{e}");
    }
});
