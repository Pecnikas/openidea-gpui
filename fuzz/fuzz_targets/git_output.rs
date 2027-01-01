#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| ide_vcs::fuzz::git_output(data));
