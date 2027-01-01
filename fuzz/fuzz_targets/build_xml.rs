#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_build::fuzz::build_xml(data));
