//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::manifest::Manifest;
use crate::{package, when};

pub fn manifest(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let _ = when::validate_when(&text);
    if let Ok(manifest) = Manifest::parse(&text) {
        manifest.derived_capabilities();
        manifest.declaration_counts();
        manifest.unknown_categories();
    }
}

/// Nothing is written beside the destination.
pub fn package(data: &[u8]) {
    let folder = tempfile::tempdir().unwrap();
    let archive = folder.path().join("fuzz.oiplugin");
    std::fs::write(&archive, data).unwrap();
    let unpacked = folder.path().join("unpacked");
    if let Ok(package) = package::unpack(&archive, &unpacked) {
        assert!(package.files.iter().all(|file| unpacked.join(file).is_file()));
    }
    let beside = std::fs::read_dir(folder.path()).unwrap().map(|entry| entry.unwrap().file_name());
    assert!(beside.into_iter().all(|name| name == "fuzz.oiplugin" || name == "unpacked"));
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("manifest", manifest), ("package", package)]);
}

#[test]
fn deep_nesting_is_read_or_refused() {
    replay::nested(&[("manifest", manifest, 0)]);
}
