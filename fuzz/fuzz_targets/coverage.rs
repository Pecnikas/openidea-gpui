#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_coverage::fuzz::coverage(data));
