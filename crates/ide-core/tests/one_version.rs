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
