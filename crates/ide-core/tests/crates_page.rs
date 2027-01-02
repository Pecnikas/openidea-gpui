//! The contributor docs describe every crate of the workspace, and none that is gone.

use std::collections::BTreeSet;
use std::path::Path;

#[test]
fn the_page_of_the_crates_has_each_of_them_once() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let page = std::fs::read_to_string(root.join("docs/en/contribute/architecture/crates.mdx")).unwrap();
    let rows: Vec<&str> = page
        .lines()
        .filter_map(|line| line.strip_prefix("| `")?.split_once('`'))
        .map(|(name, _)| name)
        .filter(|name| name.starts_with("ide-"))
        .collect();
    let described: BTreeSet<&str> = rows.iter().copied().collect();
    assert_eq!(rows.len(), described.len(), "a crate has two rows: {rows:?}");

    let folders = std::fs::read_dir(root.join("crates")).unwrap().map(|entry| entry.unwrap().path());
    let crates: BTreeSet<String> = folders
        .filter(|folder| folder.join("Cargo.toml").is_file())
        .map(|folder| folder.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    let crates: BTreeSet<&str> = crates.iter().map(String::as_str).collect();
    let missing: Vec<_> = crates.difference(&described).collect();
    let gone: Vec<_> = described.difference(&crates).collect();
    assert!(missing.is_empty() && gone.is_empty(), "crates.mdx lacks {missing:?} and names {gone:?}, which are gone");
}
