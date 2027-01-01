#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_extension::fuzz::manifest(data));
