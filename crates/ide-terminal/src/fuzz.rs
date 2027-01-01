//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::scrollback::Scrollback;

/// The first byte is how much arrives at a time: the output kept is the same however it is cut.
pub fn scrollback(data: &[u8]) {
    let Some((size, data)) = data.split_first() else { return };
    let text = String::from_utf8_lossy(data);
    let mut whole = Scrollback::new("/".into());
    whole.push(&text);
    let mut parts = Scrollback::new("/".into());
    let mut rest = &*text;
    while !rest.is_empty() {
        let (part, after) = rest.split_at(rest.ceil_char_boundary(usize::from(*size) + 1));
        parts.push(part);
        rest = after;
    }
    assert_eq!(parts.is_alt_screen(), whole.is_alt_screen());
    assert_eq!(parts.snapshot(), whole.snapshot());
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("scrollback", scrollback)]);
}
