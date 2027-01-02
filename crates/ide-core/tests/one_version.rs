//! The app, the server it uploads and every name they give themselves have one version: that of the workspace, which
//! the release reads from `Cargo.toml`.

use std::path::Path;

#[test]
fn every_crate_has_the_version_of_the_workspace() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut checked = 0;
    for entry in std::fs::read_dir(crates).unwrap() {
        let manifest = entry.unwrap().path().join("Cargo.toml");
        let Ok(text) = std::fs::read_to_string(&manifest) else { continue };
        let package = text.split("\n[").find(|table| table.trim_start_matches('[').starts_with("package]")).unwrap();
        assert!(
            package.lines().any(|line| line.trim() == "version.workspace = true"),
            "{} has a version of its own",
            manifest.display()
        );
        checked += 1;
    }
    assert!(checked > 1, "no crates in {}", crates.display());
}

/// The scripts of `packaging/` and `release.yml` take the first line of `Cargo.toml` that starts with `version`.
#[test]
fn the_release_finds_the_version_in_the_manifest() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml")).unwrap();
    let line = text.lines().find(|line| line.starts_with("version")).unwrap();
    assert_eq!(line, format!("version = \"{}\"", env!("CARGO_PKG_VERSION")));
}

/// `cargo install` refuses an older Rust by the one field, and CI tests with the other.
#[test]
fn the_rust_that_is_asked_for_is_the_one_that_is_tested() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let value = |file: &str, key: &str| {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        let line = text.lines().find(|line| line.starts_with(key)).unwrap_or_else(|| panic!("{key} in {file}"));
        line.split('"').nth(1).unwrap().to_owned()
    };
    let (asked, tested) = (value("Cargo.toml", "rust-version"), value("mise.toml", "rust ="));
    assert!(tested.starts_with(&format!("{asked}.")), "rust-version is {asked}, and mise.toml has {tested}");
}
