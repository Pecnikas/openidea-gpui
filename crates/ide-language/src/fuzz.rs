//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::{Syntax, bundler_additional_data, bundler_aliases};
use std::path::Path;
use std::sync::LazyLock;

static SYNTAX: LazyLock<Syntax> = LazyLock::new(Syntax::new);

/// The readers that follow a name to the value it was given, and that one to the next. The first byte picks one.
pub fn assigned(data: &[u8]) {
    let Some((reader, text)) = data.split_first() else { return };
    let text = &String::from_utf8_lossy(text);
    match reader % 3 {
        0 => {
            for result in SYNTAX.go_jet_results(&format!("import \"github.com/go-jet/jet/v2\"\n{text}")) {
                assert!(!result.aliases.is_empty());
            }
        }
        1 => drop(bundler_aliases(text, Path::new("/p"))),
        _ => {
            // Every import leads back to the file itself.
            bundler_additional_data(text, Path::new("/p/vite.config.ts"), &|_| Some(text.to_string()));
        }
    }
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("assigned", assigned)]);
}

#[test]
fn deep_nesting_is_read_or_refused() {
    replay::nested(&[("assigned", assigned, 3)]);
}
