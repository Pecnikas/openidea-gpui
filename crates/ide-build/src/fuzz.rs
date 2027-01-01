//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::{jbuild, xml};

pub fn classfile(data: &[u8]) {
    jbuild::classfile::parse(data);
    jbuild::classfile::constant_fields(data);
    jbuild::classfile::class_file_source(data);
}

/// Each element lies in the text and inside its parent.
pub fn build_xml(data: &[u8]) {
    fn inside(element: &xml::Element, text: &str) {
        assert!(text.get(element.start..element.inner_end).is_some() && element.inner_end <= element.end);
        for child in &element.children {
            assert!(element.start < child.start && child.end <= element.inner_end);
            inside(child, text);
        }
    }
    let text = xml::decode_bytes(data);
    if let Some(root) = xml::parse(&text) {
        inside(&root, &text);
    }
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("classfile", classfile), ("build_xml", build_xml)]);
}

#[test]
fn deep_nesting_is_read_or_refused() {
    replay::nested(&[("build_xml", build_xml, 0)]);
}
