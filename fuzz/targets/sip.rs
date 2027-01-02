#![no_main]

libfuzzer_sys::fuzz_target!(|bytes: &[u8]| dot1os_voice::fuzz(bytes));
