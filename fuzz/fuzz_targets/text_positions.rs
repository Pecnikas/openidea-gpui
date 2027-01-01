#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_text::fuzz::text_positions(data));
