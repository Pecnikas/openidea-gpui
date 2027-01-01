#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_ssh::fuzz::ssh_config(data));
