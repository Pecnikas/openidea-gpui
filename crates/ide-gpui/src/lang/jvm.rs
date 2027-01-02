//! What Java, Kotlin, Groovy and Scala share: run targets, debug agents, bytecode and imports.

pub mod build;
pub mod bytecode;
pub mod cron;
pub mod j2k;
pub mod java;
pub mod jooq;
pub mod jvmagent;
pub mod jvmfield;
pub mod jvmimports;
pub mod jvmmodules;
pub mod jvmtargets;
pub mod kotlin;
pub mod sbttest;
pub mod scala;
pub mod spock;

/// The chooser item of a place whose line has `text`, by its file's name.
fn line_item(path: &std::path::Path, text: &str, pos: ide_core::Pos) -> crate::navigate::quick::Item {
    crate::navigate::quick::Item {
        label: path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
        detail: text.to_owned(),
        path: path.to_path_buf(),
        pos: Some(pos),
        find: None,
        run: None,
        pinned: false,
    }
}
