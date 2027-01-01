//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::encoding::{decode, encode, looks_binary};

/// UTF-8 comes back byte for byte; text of other encodings that can be written reads the same again.
pub fn encoding(data: &[u8]) {
    let (text, encoding, bom, binary) = decode(data);
    looks_binary(data);
    if binary {
        return;
    }
    let written = encode(&text, encoding.name(), bom);
    if std::str::from_utf8(data).is_ok() && encoding == encoding_rs::UTF_8 {
        assert_eq!(written.unwrap(), data);
    } else if let Ok(written) = written {
        let (again, _) = encoding.decode_with_bom_removal(&written);
        assert_eq!(again, text);
    }
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("encoding", encoding)]);
}
