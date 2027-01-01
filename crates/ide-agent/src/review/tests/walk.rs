#[test]
fn links_are_not_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (moved, store) = (root.join("moved"), root.join("store"));
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(moved.join("own"), "").unwrap();
    std::fs::write(store.join("package"), "").unwrap();
    std::os::unix::fs::symlink(&store, moved.join("node_modules")).unwrap();
    std::os::unix::fs::symlink(&moved, moved.join("self")).unwrap();
    assert_eq!(crate::review::state::files_under(&moved), [moved.join("own")]);
    // A moved link is not the folder it points at.
    assert!(crate::review::state::files_under(&moved.join("node_modules")).is_empty());
}
