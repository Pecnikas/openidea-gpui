#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_docker::fuzz::dockerignore(data));
