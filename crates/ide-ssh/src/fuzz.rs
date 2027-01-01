//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::target;

/// The words of a configuration. `Match exec` starts a program and `Include` reads files, so whole files are not read.
pub fn ssh_config(data: &[u8]) {
    target::fuzz(&String::from_utf8_lossy(data));
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("ssh_config", ssh_config)]);
}
