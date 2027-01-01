//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::{Accumulator, cobertura, goprofile, jacoco, lcov, llvmcov, simplecov, xccov};
use std::path::Path;

/// The first byte picks the format.
pub fn coverage(data: &[u8]) {
    let Some((kind, text)) = data.split_first() else { return };
    let text = String::from_utf8_lossy(text);
    let root = Path::new("/nowhere");
    crate::import::detect(&text);
    let found = match kind % 7 {
        0 => Some(lcov::parse(&text, root)),
        1 => goprofile::parse(&text, "example.com/app", root).ok(),
        2 => cobertura::parse(&text, root).ok(),
        3 => simplecov::parse(&text, root).ok(),
        4 => llvmcov::parse(&text, |path| Some(path.to_path_buf())).ok(),
        5 => {
            let (report, archive) = text.split_once('\0').unwrap_or((&text, "{}"));
            xccov::parse(report, archive, root).ok()
        }
        _ => {
            let mut found = Accumulator::default();
            jacoco::parse_into(&text, root, &mut found).ok().map(|()| found)
        }
    };
    if let Some(found) = found {
        found.finish("fuzz");
    }
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("coverage", coverage)]);
}

#[test]
fn deep_nesting_is_read_or_refused() {
    replay::nested(&[("coverage", coverage, 7)]);
}
