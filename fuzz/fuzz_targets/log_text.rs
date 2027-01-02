#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_core::fuzz::log_text(data));
