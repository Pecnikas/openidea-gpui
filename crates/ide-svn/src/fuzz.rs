//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::ops::{merge, update};
use crate::{cli, xml};
use std::path::Path;

pub fn svn_xml(data: &[u8]) {
    let _ = xml::status_with_against(data);
    let _ = xml::info(data);
    let _ = xml::log(data);
    let _ = xml::blame(data);
    let _ = xml::summarize(data);
    let _ = xml::properties(data);
    let _ = xml::lists(data);
}

/// What svn prints for people: progress, prompts and errors.
pub fn svn_output(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    update::parse_update(&text, Path::new("/project"));
    update::parse_update_output(text.lines().map(str::to_owned).collect());
    merge::parse_merge_output(text.lines().map(str::to_owned).collect());
    cli::parse_prompt(&text);
    cli::parse_version(&text);
    cli::classify(&text);
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("svn_xml", svn_xml), ("svn_output", svn_output)]);
}

#[test]
fn deep_nesting_is_read_or_refused() {
    replay::nested(&[("svn_xml", svn_xml, 0)]);
}
