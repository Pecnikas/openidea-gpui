#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_notebook::fuzz::notebook(data));
