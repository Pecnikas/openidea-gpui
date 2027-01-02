//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::hprof::{Record, parse_header, record_at, scan};

/// Every record the scan shows is found again at its place.
pub fn hprof(data: &[u8]) {
    let Ok(header) = parse_header(data) else { return };
    let mut places = Vec::new();
    let _ = scan(data, &header, &mut |record| {
        if let Record::Heap { at, .. } = record {
            places.push(at);
        }
        Ok(())
    });
    for at in places {
        assert!(record_at(data, at, header.id_size).is_ok());
    }
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("hprof", hprof)]);
}
