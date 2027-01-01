//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::NotebookDocument;

/// An unedited notebook is written as it was read.
pub fn notebook(data: &[u8]) {
    let Ok(text) = std::str::from_utf8(data) else { return };
    let Ok(document) = NotebookDocument::from_text("fuzz.ipynb".into(), text.to_owned()) else { return };
    assert!(!document.is_dirty());
    let _ = document.snapshot();
    if !text.trim_start_matches('\u{feff}').trim().is_empty() {
        assert_eq!(document.to_text(), text);
    }
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("notebook", notebook)]);
}

#[test]
fn deep_nesting_is_read_or_refused() {
    replay::nested(&[("notebook", notebook, 0)]);
}
