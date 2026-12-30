#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    dot1os_management::usp::broker::fuzz(data);
});
