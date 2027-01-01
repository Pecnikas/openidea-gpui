//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::ProfileMode;
use crate::tree::TreeBuilder;
use std::path::Path;

pub fn jfr(data: &[u8]) {
    for mode in [ProfileMode::Cpu, ProfileMode::Allocations] {
        let mut tree = TreeBuilder::new();
        if crate::jfr::add_recording(&mut tree, data, mode).is_ok() {
            tree.finish("JFR", "samples", mode);
        }
    }
}

pub fn pprof(data: &[u8]) {
    let _ = crate::pprof::read(data, "pprof");
}

pub fn pstats(data: &[u8]) {
    let _ = crate::pstats::read(data, &[], "cProfile");
}

/// The first byte picks the format.
pub fn profile_text(data: &[u8]) {
    let Some((kind, text)) = data.split_first() else { return };
    let text = String::from_utf8_lossy(text);
    let root = Path::new("/nowhere");
    let mut tree = TreeBuilder::new();
    let _ = match kind % 4 {
        0 => {
            crate::formats::add_folded(&mut tree, &text, root, kind & 4 != 0);
            Ok(())
        }
        1 => crate::formats::add_speedscope(&mut tree, &text),
        2 => {
            crate::formats::cpuprofile_runs_code_of(&text, root);
            crate::formats::add_cpuprofile(&mut tree, &text)
        }
        _ => crate::formats::add_memray_csv(&mut tree, &text, root, root),
    };
    tree.finish("fuzz", "samples", ProfileMode::Cpu);
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("jfr", jfr), ("pprof", pprof), ("pstats", pstats), ("profile_text", profile_text)]);
}

#[test]
fn deep_nesting_is_read_or_refused() {
    replay::nested(&[("profile_text", profile_text, 4)]);
}
