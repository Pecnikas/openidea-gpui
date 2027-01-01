//! Replays the saved inputs of the fuzz targets on the stable toolchain. Every crate with targets includes this file
//! in its tests, so that `cargo test` keeps every input that once broke a reader.

use std::path::Path;

/// Runs each target over `fuzz/seeds/<name>` and `fuzz/regressions/<name>`. An input that overflows the stack ends the
/// test process: `--nocapture` shows its name.
pub fn replay(targets: &[(&str, fn(&[u8]))]) {
    let fuzz = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz");
    for (name, target) in targets {
        let mut inputs = Vec::new();
        for kind in ["seeds", "regressions"] {
            let Ok(entries) = std::fs::read_dir(fuzz.join(kind).join(name)) else { continue };
            inputs.extend(entries.map(|entry| entry.unwrap().path()));
        }
        inputs.sort();
        assert!(!inputs.is_empty(), "{name} has no saved input in fuzz/seeds");
        for input in inputs {
            println!("{name}: {}", input.display());
            target(&std::fs::read(&input).unwrap());
        }
    }
}
