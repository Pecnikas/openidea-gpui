//! The rigs of the tests of the plugin code: the product has no plugins for now, these processes have them.

use super::Rig;
use gpui_kit::TestAppContext;
use ide_host::plugins::enable_for_tests;
use std::path::{Path, PathBuf};

pub fn rig_with(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Rig {
    enable_for_tests();
    super::rig_with(cx, files)
}

pub fn rig_fake(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> (Rig, PathBuf) {
    enable_for_tests();
    super::rig_fake(cx, files)
}

pub fn rig_fake_with(cx: &mut TestAppContext, files: &[(&str, &[u8])], prepare: impl FnOnce(&Path)) -> (Rig, PathBuf) {
    enable_for_tests();
    super::rig_fake_with(cx, files, prepare)
}
