#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_http::fuzz::curl(data));
