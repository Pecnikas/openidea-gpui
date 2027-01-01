#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_http::fuzz::http_file(data));
