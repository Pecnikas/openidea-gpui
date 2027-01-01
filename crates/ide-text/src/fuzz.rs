//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::{Document, normalize_line_endings};
use ide_core::{ChangeSet, TextChange};

/// Offsets, positions and bytes of each character lead to each other.
pub fn text_positions(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let document = Document::new(&text);
    assert_eq!(document.text_for_save(), text);
    let text = normalize_line_endings(&text);
    assert_eq!(document.text(), text);
    assert_eq!(document.len_utf16() as usize, text.encode_utf16().count());
    let mut offset = 0;
    for (byte, char) in text.char_indices().take(4096) {
        assert_eq!(document.byte_to_offset(byte), offset);
        assert_eq!(document.offset_to_byte(offset), byte);
        let position = document.offset_to_pos(offset);
        assert_eq!(document.pos_to_offset(position), offset);
        assert_eq!(document.byte_to_pos(byte), position);
        offset += char.len_utf16() as u32;
    }
}

/// Six bytes of places, then the text, a zero byte and what is inserted. Places between the halves of a character or
/// past the end are refused or adjusted, and the document stays valid.
pub fn text_edits(data: &[u8]) {
    let Some((places, data)) = data.split_first_chunk::<6>() else { return };
    let text = String::from_utf8_lossy(data);
    let (text, insert) = text.split_once('\0').unwrap_or((&text, "x"));
    let mut document = Document::new(text);
    let before = document.text();
    let place = |i: usize| u32::from(u16::from_be_bytes([places[i], places[i + 1]]));
    let change = |from, to| TextChange { from, to, insert: insert.to_owned() };
    let changes = ChangeSet { changes: vec![change(place(0), place(2)), change(place(4), place(4))] };
    if document.apply(document.version(), &changes).is_err() {
        assert_eq!(document.text(), before);
    }
    document.replace_all(insert);
    assert_eq!(document.text(), normalize_line_endings(insert));
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("text_positions", text_positions), ("text_edits", text_edits)]);
}
