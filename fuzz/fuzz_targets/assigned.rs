#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_language::fuzz::assigned(data));
