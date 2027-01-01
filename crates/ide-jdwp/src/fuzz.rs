//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::codec::{HEADER_LEN, Header, Reader};
use crate::ids::{IdSizes, ReplyIds, event_kind, object_ids, stop_of};

const SIZES: usize = 20;

/// A header, then the reply to IDSizes, then the body of a reply and of an event.
pub fn jdwp(data: &[u8]) {
    let Some((header, data)) = data.split_first_chunk::<HEADER_LEN>() else { return };
    let header = Header::parse(header);
    let _ = (header.is_reply(), header.command(), header.error());
    let (sizes, body) = data.split_at(data.len().min(SIZES));
    let Ok(sizes) = IdSizes::parse(sizes) else { return };
    for layout in [
        ReplyIds::None,
        ReplyIds::TaggedObjects,
        ReplyIds::Values,
        ReplyIds::ArrayRegion,
        ReplyIds::Objects,
        ReplyIds::TaggedObject,
    ] {
        let _ = object_ids(layout, body, &sizes);
    }
    let _ = event_kind(body);
    let _ = stop_of(body, &sizes);
    let mut reader = Reader::new(body);
    let _ = reader.string();
    while reader.tagged_value(&sizes).is_ok() {}
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("jdwp", jdwp)]);
}
