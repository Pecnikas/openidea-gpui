use super::*;
use crate::tests::{symbol_names, write_at};
use std::sync::Arc;

fn index_files<'a>(index: &Shared, files: impl Iterator<Item = &'a Found>, force: bool) -> ExtractionCounts {
    let files: Vec<_> = files
        .map(|f| {
            let hash = if force || f.ignored { None } else { index.data.read().get(&f.path).map(|e| e.hash) };
            (f.clone(), hash)
        })
        .collect();
    index.index_files(&files).outcomes
}

fn shared(root: &Path) -> Shared {
    Shared::new(
        PathFilter::new(root, &crate::IndexRoots::from(Vec::new()), &[]),
        Arc::new(LanguageRegistry::load(None).unwrap()),
        Arc::new(Syntax::new()),
        Arc::new(ide_core::NullSink),
        None,
    )
}

fn stale_set_naive(paths: &[PathBuf], trees: Option<&[PathBuf]>, shallow: &[PathBuf]) -> (HashSet<PathBuf>, usize) {
    let mut comparisons = 0;
    let stale = paths
        .iter()
        .filter(|p| {
            let under_tree = trees.is_none_or(|dirs| {
                dirs.iter().any(|dir| {
                    comparisons += 1;
                    p.starts_with(dir)
                })
            });
            under_tree
                || p.parent().is_some_and(|parent| {
                    shallow.iter().any(|dir| {
                        comparisons += 1;
                        dir.as_path() == parent
                    })
                })
        })
        .cloned()
        .collect();
    (stale, comparisons)
}

fn stale_set_optimized(paths: &[PathBuf], trees: Option<&[PathBuf]>, shallow: &[PathBuf]) -> (HashSet<PathBuf>, usize) {
    let roots = ScanStaleRoots::new(trees, shallow);
    let mut comparisons = 0;
    let stale = paths
        .iter()
        .filter(|p| {
            let (hit, cost) = roots.contains_with_comparisons(p);
            comparisons += cost;
            hit
        })
        .cloned()
        .collect();
    (stale, comparisons)
}

#[test]
fn ancestors_above_the_reported_folders_are_not_looked_up() {
    let root = Path::new("/a/b/proj");
    // As `join("")` spells a folder, with a trailing separator.
    let dirs = [root.join(""), root.join("src/deep")];
    let file = root.join("src/deep/f.rs");
    let looked: Vec<&Path> = ancestors_within(&file, shortest_len(&dirs)).collect();
    assert_eq!(looked, [file.as_path(), &root.join("src/deep"), &root.join("src"), root]);
}

#[test]
fn reconcile_stale_filter_matches_naive_with_fewer_comparisons() {
    let root = PathBuf::from("/proj");
    let mut paths = Vec::new();
    for i in 0..50 {
        paths.push(root.join(format!("treeA/nested/batch{i}/file.rs")));
        paths.push(root.join(format!("treeB/deep/batch{i}/file.rs")));
    }
    for i in 0..20 {
        paths.push(root.join(format!("shallow/only{i}.rs")));
    }
    for i in 0..20 {
        paths.push(root.join(format!("keep/outside{i}.rs")));
    }
    let nested_trees = vec![root.join("treeA/nested"), root.join("treeB/deep"), root.join("treeB")];
    let shallow_dirs = vec![root.join("shallow")];
    for (label, trees, shallow) in [
        ("full scan", None, vec![]),
        ("empty tree list + shallow", Some(vec![]), shallow_dirs.clone()),
        ("single removed tree", Some(vec![root.join("treeA")]), vec![]),
        ("nested trees + shallow", Some(nested_trees.clone()), shallow_dirs.clone()),
    ] {
        let trees_ref = trees.as_deref();
        let (naive, _) = stale_set_naive(&paths, trees_ref, &shallow);
        let (optimized, _) = stale_set_optimized(&paths, trees_ref, &shallow);
        assert_eq!(naive, optimized, "stale set mismatch for {label}");
    }

    let mut many_trees = nested_trees;
    many_trees.extend((0..50).map(|i| root.join(format!("unrelated/report{i}"))));
    let trees = Some(many_trees);
    let tree_count = trees.as_ref().unwrap().len();
    let keep_root = root.join("keep");
    let outside_only: Vec<PathBuf> = paths.iter().filter(|p| p.starts_with(&keep_root)).cloned().collect();
    let (_, naive_outside) = stale_set_naive(&outside_only, trees.as_deref(), &[]);
    let (_, opt_outside) = stale_set_optimized(&outside_only, trees.as_deref(), &[]);
    assert_eq!(
        naive_outside,
        outside_only.len() * tree_count,
        "without a tree prefix match the nested loop checks every removed tree"
    );
    assert_eq!(
        opt_outside,
        outside_only
            .iter()
            .map(|p| ScanStaleRoots::new(trees.as_deref(), &[]).contains_with_comparisons(p).1)
            .sum::<usize>(),
        "one ancestor walk per path, independent of how many trees were reported"
    );
    assert!(
        opt_outside < naive_outside,
        "ancestor lookup ({opt_outside}) should beat nested-loop ({naive_outside}) when many trees are reported"
    );

    let (_, naive_cmp) = stale_set_naive(&paths, trees.as_deref(), &shallow_dirs);
    let (_, opt_cmp) = stale_set_optimized(&paths, trees.as_deref(), &shallow_dirs);
    assert!(
        opt_cmp < naive_cmp,
        "optimized comparisons ({opt_cmp}) should beat nested-loop ({naive_cmp}) on the mixed fixture"
    );
    let roots = ScanStaleRoots::new(trees.as_deref(), &shallow_dirs);
    let per_path: usize = paths.iter().map(|p| roots.contains_with_comparisons(p).1).sum();
    assert_eq!(opt_cmp, per_path, "one ancestor walk (plus shallow parent check) per indexed path");
}

/// `set_scope` queues a reopened folder as removed: excluded, deleted and reopened before
/// the worker ran, its old files go.
#[test]
fn a_folder_reopened_after_it_was_deleted_leaves_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    std::fs::create_dir_all(root.join("build")).unwrap();
    std::fs::write(root.join("build/gen.rs"), "fn generated() {}\n").unwrap();
    std::fs::write(root.join("keep.rs"), "fn kept() {}\n").unwrap();
    let shared = shared(&root);
    shared.scan(None, &[], None, SystemTime::now()).unwrap();
    assert_eq!(shared.data.read().file_count, 2);

    std::fs::remove_dir_all(root.join("build")).unwrap();
    // `/build` added then dropped again, both queued before the worker ran.
    let filter = |excludes: &[&str]| {
        let excludes: Vec<String> = excludes.iter().map(|e| (*e).to_owned()).collect();
        Arc::new(PathFilter::new(&root, &crate::IndexRoots::from(Vec::new()), &excludes))
    };
    let (before, excluded, reopened) = (shared.filter(), filter(&["/build"]), filter(&[]));
    let mut jobs = crate::scope_jobs(&before, &excluded);
    jobs.extend(crate::scope_jobs(&excluded, &reopened));
    shared.replace_filter(reopened);
    shared.process(jobs);

    let data = shared.data.read();
    assert_eq!(data.file_count, 1);
    assert!(data.get(&root.join("build/gen.rs")).is_none());
}

/// Ignore rules that change in the same batch rescan the project's folder, whose walk leaves
/// a content root nested in an ignored folder to its own walk: a folder reopened there is not
/// covered by that scan.
#[test]
fn a_folder_reopened_in_a_nested_content_root_is_walked_beside_an_ignore_rule_rescan() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let sdk = root.join("vendor/sdk");
    std::fs::create_dir_all(sdk.join("build")).unwrap();
    std::fs::write(root.join(".gitignore"), "vendor/\n").unwrap();
    std::fs::write(sdk.join("build/Foo.java"), "class Foo {}\n").unwrap();
    let roots = |excludes: &[&str]| crate::IndexRoots {
        include_root: true,
        folders: vec![sdk.clone()],
        excludes: [(sdk.clone(), excludes.iter().map(|e| (*e).to_owned()).collect())].into(),
    };
    let shared = shared(&root);
    shared.replace_filter(Arc::new(PathFilter::new(&root, &roots(&["/build"]), &[])));
    shared.scan(None, &[], None, SystemTime::now()).unwrap();
    let indexed = |name: &str| shared.data.read().get(&sdk.join(name)).is_some();
    assert!(!indexed("build/Foo.java"));

    let next = Arc::new(PathFilter::new(&root, &roots(&[]), &[]));
    let mut jobs = vec![Job::IgnoreRules(vec![root.clone()])];
    jobs.extend(crate::scope_jobs(&shared.replace_filter(next.clone()), &next));
    shared.process(jobs);

    assert!(indexed("build/Foo.java"));
}

/// A content root resolving elsewhere when ignore rules reload is walked again: the scope
/// changes compare filters, so a reload must not leave one in place that walks other folders.
#[cfg(unix)]
#[test]
fn ignore_rules_reloading_a_content_root_that_now_resolves_elsewhere_walk_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let root = base.join("project");
    std::fs::create_dir_all(&root).unwrap();
    for (v, name) in [("v1", "Old"), ("v2", "New")] {
        std::fs::create_dir_all(base.join(v)).unwrap();
        std::fs::write(base.join(v).join(format!("{name}.java")), format!("class {name} {{}}\n")).unwrap();
    }
    let link = base.join("current");
    std::os::unix::fs::symlink(base.join("v1"), &link).unwrap();
    let shared = shared(&root);
    shared.replace_filter(Arc::new(PathFilter::new(&root, &crate::IndexRoots::from(vec![link.clone()]), &[])));
    shared.scan(None, &[], None, SystemTime::now()).unwrap();
    assert!(shared.data.read().get(&base.join("v1/Old.java")).is_some());

    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(base.join("v2"), &link).unwrap();
    shared.process(vec![Job::IgnoreRules(vec![root.clone()])]);

    let data = shared.data.read();
    assert!(data.get(&base.join("v1/Old.java")).is_none());
    assert!(data.get(&base.join("v2/New.java")).is_some());
}

#[test]
fn removed_subtree_costs_one_key_scan_per_batch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let shared = shared(&root);
    let mut batch = std::collections::BTreeSet::new();
    for i in 0..40 {
        let sub = root.join("gone").join(format!("p{}", i / 10));
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join(format!("f{i}.txt")), "x").unwrap();
        batch.extend([sub.join(format!("f{i}.txt")), sub, root.join("gone")]);
    }
    std::fs::write(root.join("keep.txt"), "x").unwrap();
    shared.scan(None, &[], None, SystemTime::now()).unwrap();
    assert_eq!(shared.data.read().file_count, 41);

    std::fs::remove_dir_all(root.join("gone")).unwrap();
    shared.data.read().reset_key_scans();
    // The watcher's batches are sorted: each directory precedes its children.
    shared.process(vec![Job::Removed(batch.into_iter().collect())]);

    let data = shared.data.read();
    assert_eq!(data.file_count, 1);
    assert!(data.get(&root.join("keep.txt")).is_some());
    assert!(data.key_scans() <= 1, "{} full key scans for one removed subtree", data.key_scans());
}

#[test]
fn batch_removal_handles_files_dirs_recreated_and_unknown_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let shared = shared(&root);
    for rel in ["gone/a.txt", "gone/deep/b.txt", "kept/c.txt", "redo/d.txt", "redo/e.txt", "lone.txt", "stay.txt"] {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x").unwrap();
    }
    shared.scan(None, &[], None, SystemTime::now()).unwrap();
    assert_eq!(shared.data.read().file_count, 7);

    std::fs::remove_dir_all(root.join("gone")).unwrap();
    std::fs::remove_file(root.join("lone.txt")).unwrap();
    std::fs::remove_file(root.join("redo/e.txt")).unwrap();
    let outside = root.join("never/indexed/f.txt");
    let removed = [
        root.join("gone/deep/b.txt"),
        root.join("gone"),
        root.join("gone/deep"),
        root.join("lone.txt"),
        root.join("redo"),
        root.join("redo/e.txt"),
        root.join("stay.txt"),
        outside,
    ];
    shared.process(vec![Job::Removed(removed.to_vec())]);

    let data = shared.data.read();
    let mut left: Vec<_> = data.paths().map(|p| p.strip_prefix(&root).unwrap().to_owned()).collect();
    left.sort();
    // `redo` and `stay.txt` still exist: they are re-read, not dropped.
    assert_eq!(left, ["kept/c.txt", "redo/d.txt", "stay.txt"].map(PathBuf::from));
}

#[test]
fn streaming_scan_counts_full_batch_and_tail() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let shared = shared(&root);
    let count = SCAN_BATCH + 3;
    for i in 0..count {
        std::fs::write(root.join(format!("file_{i}.unknown")), "plain").unwrap();
    }
    let cold = shared.scan(None, &[], None, SystemTime::now()).unwrap();
    assert_eq!((cold.discovered, cold.metadata_reused, cold.scheduled), (count, 0, count));
    assert_eq!(cold.outcomes, ExtractionCounts { unsupported: count, ..Default::default() });
    assert_eq!(shared.data.read().file_count as usize, count);
    let hot = shared.scan(None, &[], None, SystemTime::now()).unwrap();
    assert_eq!((hot.discovered, hot.metadata_reused, hot.scheduled), (count, count, 0));
    assert_eq!(hot.outcomes.total(), 0);
}

#[test]
fn removed_entry_is_not_counted_as_hash_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let shared = shared(&root);
    let path = root.join("main.rs");
    std::fs::write(&path, "fn main() {}").unwrap();
    shared.scan(None, &[], None, SystemTime::now()).unwrap();
    let (found, hash) = {
        let data = shared.data.read();
        let e = data.get(&path).unwrap();
        let slot = data.slot(&path).unwrap();
        (Found { path: path.clone(), mtime: e.mtime, size: e.size, ignored: data.ignored_of(slot) }, e.hash)
    };
    let parsed = shared.parse_found(&found, Some(hash), &shared.filter()).unwrap();
    shared.data.write().remove(&path).unwrap();
    let counts = shared.publish(std::iter::once(parsed)).outcomes;
    assert_eq!(counts, ExtractionCounts { not_processed: 1, ..Default::default() });
    assert_eq!(shared.data.read().file_count, 0);
}

#[test]
fn scan_distinguishes_cold_metadata_and_hash_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let path = root.join("main.rs");
    std::fs::write(&path, "fn main() {}\n").unwrap();
    let shared = shared(&root);
    let cold = shared.scan(None, &[], None, SystemTime::now()).unwrap();
    assert_eq!((cold.discovered, cold.metadata_reused, cold.scheduled), (1, 0, 1));
    assert_eq!(cold.outcomes, ExtractionCounts { symbol_extractions: 1, ..Default::default() });
    let hot = shared.scan(None, &[], None, SystemTime::now()).unwrap();
    assert_eq!((hot.discovered, hot.metadata_reused, hot.scheduled), (1, 1, 0));
    assert_eq!(hot.outcomes, ExtractionCounts::default());
    // Force a metadata mismatch without a timestamp-resolution-dependent sleep.
    let mut rec = {
        let data = shared.data.read();
        data.record(data.slot(&path).unwrap())
    };
    rec.mtime = rec.mtime.wrapping_add(1);
    let (entry, symbols) = NewFile::new(path.clone(), "main.rs".into(), rec);
    shared.data.write().insert(entry, symbols);
    let touched = shared.scan(None, &[], None, SystemTime::now()).unwrap();
    assert_eq!((touched.discovered, touched.metadata_reused, touched.scheduled), (1, 0, 1));
    assert_eq!(touched.outcomes, ExtractionCounts { hash_reused: 1, ..Default::default() });
    assert_eq!(shared.data.read().symbol_count, 1);
}

/// The write that replaces a rejected snapshot keeps the fallback walk's guard: a file created
/// since, which no watcher event may report, is not blessed into it, and the snapshot on disk
/// stays for the next start to hydrate from.
#[test]
fn a_kept_guard_still_discards_later_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(root.join("b")).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let mut index = shared(&root);
    index.store = Some(Store::open(&dir.path().join("cache"), &root, "metrics-test").unwrap());
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    let store = index.store.as_ref().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    *index.stale_snapshot.lock() = Some(SystemTime::now());
    *index.snapshot_saved.lock() = None;
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(root.join("b/new.rs"), "fn new() {}\n").unwrap();
    index.save_snapshot_now();
    assert!(index.snapshot_saved.lock().is_some(), "the replacement was not attempted");
    assert!(store.snapshot_exists(), "the snapshot on disk was dropped");
    let snapshot = store.load_snapshot().unwrap();
    let b = (0..snapshot.dirs_len()).find(|&i| snapshot.dir(i) == "b").unwrap();
    assert_ne!(snapshot.dir_mtime(b), mtime_of(&std::fs::metadata(root.join("b")).unwrap()), "blessed b/");
    assert!(index.stale_snapshot.lock().is_none(), "kept for one write only");
}

/// Any scan after the rejected start replaces the snapshot, also one that indexes nothing new
/// and clears the pending timer.
#[test]
fn a_scan_replaces_a_rejected_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let mut index = shared(&root);
    index.store = Some(Store::open(&dir.path().join("cache"), &root, "metrics-test").unwrap());
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    *index.stale_snapshot.lock() = Some(SystemTime::now());
    *index.snapshot_saved.lock() = None;
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    assert!(index.snapshot_saved.lock().is_some());
    assert!(index.stale_snapshot.lock().is_none());
}

/// A snapshot holding a name that was not UTF-8 fails every warm start. It is rejected for that
/// reason, which the fallback does not replace: rewriting it at every start would not help.
#[cfg(target_os = "linux")]
#[test]
fn a_snapshot_with_lossy_names_is_rejected_for_that_reason() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(root.join(std::ffi::OsStr::from_bytes(b"bad\xff"))).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let mut index = shared(&root);
    index.store = Some(Store::open(&dir.path().join("cache"), &root, "metrics-test").unwrap());
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    assert_eq!(index.try_fast_start(), Err("names not valid UTF-8"));
}

/// U+FFFD in a name is valid UTF-8, so such a snapshot is checked like any other and a
/// changed folder is listed again.
#[test]
fn a_change_in_a_folder_named_with_u_fffd_is_seen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(root.join("a\u{fffd}")).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let mut index = shared(&root);
    index.store = Some(Store::open(&dir.path().join("cache"), &root, "metrics-test").unwrap());
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(root.join("a\u{fffd}/new.rs"), "fn new() {}\n").unwrap();
    assert_eq!(index.try_fast_start(), Ok(()));
    assert!(index.data.read().slot(&root.join("a\u{fffd}/new.rs")).is_some());
}

#[test]
fn a_file_of_an_outside_content_root_does_not_count_as_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["main.rs"]);
    let outside = project_at(dir.path().join("outside"), &["lib.rs"]);
    let mut index = shared(&root);
    index.replace_filter(Arc::new(PathFilter::new(&root, &crate::IndexRoots::from(vec![outside]), &[])));
    index.store = Some(Store::open(&dir.path().join("cache"), &root, "metrics-test").unwrap());
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    assert_eq!(index.data.read().file_count, 2);
    let snapshot = index.store.as_ref().unwrap().load_snapshot().unwrap();
    assert_eq!((snapshot.len(), snapshot.files_left_out()), (1, false));
}

/// Paths below the root are what is saved, so the root's own name does not matter.
#[cfg(target_os = "linux")]
#[test]
fn a_project_with_an_unreadable_name_starts_warm() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let name = std::ffi::OsStr::from_bytes(b"project\xff");
    let root = project_at(dir.path().join(name), &["main.rs", ".gitignore"]);
    let open = scanned(root, dir.path().join("cache"));
    assert_eq!(open().try_fast_start(), Ok(()));
}

fn outside_ignore(path: PathBuf) {
    crate::store::EXTRA_IGNORE.set(Some(path));
}

/// Two files outside the project whose names read alike as text, with different rules of equal
/// size and time.
#[cfg(target_os = "linux")]
fn lookalike_ignore_files(dir: &Path) -> (PathBuf, PathBuf) {
    use std::os::unix::ffi::OsStrExt;
    let time = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let [first, second] = [(&b"ignore\xfe"[..], "one\n"), (b"ignore\xff", "two\n")].map(|(name, rules)| {
        let file = dir.join(std::ffi::OsStr::from_bytes(name));
        write_at(&file, rules, time);
        file
    });
    (first, second)
}

#[cfg(target_os = "linux")]
#[test]
fn an_outside_ignore_file_whose_name_reads_the_same_refuses_the_warm_start() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["main.rs"]);
    let (first, second) = lookalike_ignore_files(dir.path());
    outside_ignore(first);
    let open = scanned(root, dir.path().join("cache"));
    outside_ignore(second);
    assert_eq!(open().try_fast_start(), Err("ignore files changed"));
}

#[cfg(target_os = "linux")]
#[test]
fn an_outside_ignore_file_with_an_unreadable_name_starts_warm_until_it_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["main.rs"]);
    let (file, _) = lookalike_ignore_files(dir.path());
    outside_ignore(file.clone());
    let open = scanned(root, dir.path().join("cache"));
    assert_eq!(open().try_fast_start(), Ok(()));
    write_while_closed(file, "other\n");
    assert_eq!(open().try_fast_start(), Err("ignore files changed"));
}

/// An empty `GIT_CONFIG_GLOBAL` is listed as an empty path.
#[test]
fn an_empty_outside_ignore_path_still_starts_warm() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["main.rs"]);
    outside_ignore(PathBuf::new());
    let open = scanned(root, dir.path().join("cache"));
    assert_eq!(open().try_fast_start(), Ok(()));
}

/// A project at `root` holding the empty `files`, with their folders.
fn project_at(root: PathBuf, files: &[&str]) -> PathBuf {
    std::fs::create_dir_all(&root).unwrap();
    for file in files {
        let file = root.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "").unwrap();
    }
    dunce::canonicalize(root).unwrap()
}

/// Scans the project at `root` into the cache at `cache`. Returns a way to reopen it.
fn scanned(root: PathBuf, cache: PathBuf) -> impl Fn() -> Shared {
    let open = move || {
        let mut index = shared(&root);
        index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
        index
    };
    open().scan(None, &[], None, SystemTime::now()).unwrap();
    open
}

/// Writes `text` late enough for the modification times to differ from the scan's.
#[cfg(unix)]
fn write_while_closed(path: PathBuf, text: &str) {
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(path, text).unwrap();
}

/// On Unix `x\y` is one folder name, not `x/y`.
#[cfg(unix)]
#[test]
fn a_change_in_a_folder_with_a_backslash_in_its_name_is_seen() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &[]);
    std::fs::create_dir_all(root.join("x/y")).unwrap();
    std::fs::create_dir(root.join(r"x\y")).unwrap();
    let open = scanned(root.clone(), dir.path().join("cache"));
    write_while_closed(root.join(r"x\y").join("new.rs"), "fn new() {}\n");
    let index = open();
    assert_eq!(index.try_fast_start(), Ok(()));
    assert!(index.data.read().slot(&root.join(r"x\y").join("new.rs")).is_some());
}

#[cfg(unix)]
#[test]
fn an_ignore_file_in_a_folder_with_a_backslash_in_its_name_is_checked() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &[r"x\y/.gitignore", r"x\y/a.rs"]);
    let open = scanned(root.clone(), dir.path().join("cache"));
    assert_eq!(open().try_fast_start(), Ok(()));
    write_while_closed(root.join(r"x\y/.gitignore"), "*.rs\n");
    let index = open();
    assert_eq!(index.try_fast_start(), Ok(()));
    let data = index.data.read();
    assert!(data.ignored_of(data.slot(&root.join(r"x\y").join("a.rs")).unwrap()));
}

/// A folder above the project whose name is not UTF-8.
#[cfg(target_os = "linux")]
fn unreadable_parent(dir: &Path) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    dir.join(std::ffi::OsStr::from_bytes(b"par\xff"))
}

#[cfg(target_os = "linux")]
#[test]
fn an_ignore_file_beside_an_unreadable_folders_twin_is_not_read_for_it() {
    let dir = tempfile::tempdir().unwrap();
    project_at(dir.path().join("par\u{fffd}"), &[".ignore"]);
    let root = project_at(unreadable_parent(dir.path()).join("proj"), &["main.rs"]);
    let open = scanned(root, dir.path().join("cache"));
    assert_eq!(open().try_fast_start(), Ok(()));
}

#[cfg(target_os = "linux")]
#[test]
fn an_ignore_file_created_in_an_unreadable_folder_above_is_seen() {
    let dir = tempfile::tempdir().unwrap();
    let parent = unreadable_parent(dir.path());
    let root = project_at(parent.join("proj"), &["main.rs"]);
    let open = scanned(root, dir.path().join("cache"));
    write_while_closed(parent.join(".ignore"), "*.tmp\n");
    assert_eq!(open().try_fast_start(), Err("ignore files changed"));
}

#[cfg(target_os = "linux")]
#[test]
fn an_ignore_file_with_an_unreadable_path_above_the_project_keeps_it_warm() {
    let dir = tempfile::tempdir().unwrap();
    let parent = unreadable_parent(dir.path());
    let root = project_at(parent.join("proj"), &["main.rs", "sub/.gitignore", "sub/deep/a.rs"]);
    std::fs::write(parent.join(".ignore"), "").unwrap();
    let open = scanned(root.clone(), dir.path().join("cache"));
    assert_eq!(open().try_fast_start(), Ok(()));
    write_while_closed(root.join("sub/.gitignore"), "*.rs\n");
    let index = open();
    assert_eq!(index.try_fast_start(), Ok(()));
    let data = index.data.read();
    assert!(data.ignored_of(data.slot(&root.join("sub/deep/a.rs")).unwrap()));
}

/// What `run` does when the warm start is refused.
fn fallback_start(index: &Shared) -> ScanCounts {
    let found = index.walk_roots(None);
    index.load_persisted(&found);
    index.scan(None, &[], Some(found), SystemTime::now()).unwrap()
}

/// The two share one cache folder, which is named from the lossy text.
#[cfg(target_os = "linux")]
#[test]
fn projects_whose_names_read_alike_do_not_share_saved_symbols() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let first = project_at(dir.path().join(std::ffi::OsStr::from_bytes(b"p\xff")), &[]);
    let second = project_at(dir.path().join("p\u{fffd}"), &[]);
    let time = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    write_at(&first.join("main.rs"), "fn one() {}\n", time);
    write_at(&second.join("main.rs"), "fn two() {}\n", time);
    let cache = dir.path().join("cache");
    let _ = scanned(first, cache.clone());
    let mut index = shared(&second);
    index.store = Some(Store::open(&cache, &second, "metrics-test").unwrap());
    fallback_start(&index);
    assert_eq!(symbol_names(&index.data.read(), &second.join("main.rs")), ["two"]);
}

/// An indexed container `w` whose members `api` and `group/api` are both shown as `api/`,
/// each with an `x.rs` of equal size and time. `group/api/x.rs` is written after the first
/// scan, so it comes second in the snapshot. Returns both files and a way to reopen.
fn scanned_members(dir: &Path) -> (PathBuf, PathBuf, impl Fn() -> Shared) {
    let root = dir.join("w");
    std::fs::create_dir_all(root.join("api")).unwrap();
    std::fs::create_dir_all(root.join("group/api")).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let (first, second) = (root.join("api/x.rs"), root.join("group/api/x.rs"));
    let cache = dir.join("cache");
    let open = move || {
        let mut index = shared(&root);
        let folders = vec![root.join("api"), root.join("group/api")];
        let roots = crate::IndexRoots { include_root: false, folders, ..Default::default() };
        index.replace_filter(Arc::new(PathFilter::new(&root, &roots, &[])));
        index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
        index
    };
    let time = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let index = open();
    write_at(&first, "fn one() {}\n", time);
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    write_at(&second, "fn two() {}\n", time);
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    assert!(index.store.as_ref().unwrap().snapshot_exists());
    (first, second, open)
}

#[test]
fn members_sharing_a_folder_name_keep_their_own_symbols() {
    let dir = tempfile::tempdir().unwrap();
    let (first, second, open) = scanned_members(dir.path());
    let index = open();
    fallback_start(&index);
    let data = index.data.read();
    assert_eq!(symbol_names(&data, &first), ["one"]);
    assert_eq!(symbol_names(&data, &second), ["two"]);
}

/// The member shown by its path below the container still loads from the snapshot.
#[test]
fn a_member_below_the_container_is_the_only_file_parsed_again() {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, open) = scanned_members(dir.path());
    assert_eq!(fallback_start(&open()).scheduled, 1);
}

#[cfg(target_os = "linux")]
#[test]
fn an_unreadable_file_refuses_the_warm_start_and_is_still_found() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let file = root.join(std::ffi::OsStr::from_bytes(b"bad\xff.rs"));
    std::fs::write(&file, "fn lossy() {}\n").unwrap();
    let cache = dir.path().join("cache");
    let open = || {
        let mut index = shared(&root);
        index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
        index
    };
    open().scan(None, &[], None, SystemTime::now()).unwrap();
    let index = open();
    assert_eq!(index.try_fast_start(), Err("files left out"));
    fallback_start(&index);
    assert!(index.data.read().get(&file).is_some());
}

#[cfg(target_os = "linux")]
fn unreadable_name() -> &'static std::ffi::OsStr {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(b"bad\xff")
}

/// Runs the worker on `index` until start-up is done, and gives a snapshot write it scheduled
/// `wait` to happen.
fn run_and_wait(index: &Shared, wait: Duration) {
    std::thread::scope(|s| {
        s.spawn(|| index.run(true));
        let idle = index.wait_idle(Duration::from_secs(30));
        let deadline = Instant::now() + wait;
        while index.snapshot_due.lock().is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        index.cancel();
        assert!(idle);
    });
}

#[cfg(target_os = "linux")]
#[test]
fn a_snapshot_is_complete_again_once_the_file_left_out_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["main.rs"]);
    let file = root.join(unreadable_name());
    std::fs::write(&file, "").unwrap();
    let open = scanned(root, dir.path().join("cache"));
    std::fs::remove_file(file).unwrap();
    run_and_wait(&open(), Duration::from_secs(10));
    assert_eq!(open().try_fast_start(), Ok(()));
}

/// Scans a project holding `file`, which the snapshot leaves out, applies `change` to
/// `reported`, hands the worker `job` for it and checks that the old snapshot went with the file.
#[cfg(target_os = "linux")]
fn assert_removal_drops_the_snapshot(
    file: &Path,
    reported: &Path,
    change: impl FnOnce(&Path),
    job: fn(Vec<PathBuf>) -> Job,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["main.rs"]);
    let (file, reported) = (root.join(file), root.join(reported));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "").unwrap();
    let mut index = shared(&root);
    index.store = Some(Store::open(&dir.path().join("cache"), &root, "metrics-test").unwrap());
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    assert!(index.store.as_ref().unwrap().snapshot_exists());
    assert!(index.data.read().get(&file).is_some());
    change(&reported);
    index.process(vec![job(vec![reported])]);
    assert!(index.data.read().get(&file).is_none());
    assert!(!index.store.as_ref().unwrap().snapshot_exists());
}

#[cfg(target_os = "linux")]
#[test]
fn deleting_a_left_out_file_drops_the_snapshot() {
    let file = Path::new(unreadable_name());
    assert_removal_drops_the_snapshot(file, file, |p| std::fs::remove_file(p).unwrap(), Job::Removed);
}

#[cfg(target_os = "linux")]
#[test]
fn replacing_a_left_out_file_with_a_folder_drops_the_snapshot() {
    let file = Path::new(unreadable_name());
    let replace = |p: &Path| {
        std::fs::remove_file(p).unwrap();
        std::fs::create_dir(p).unwrap();
    };
    assert_removal_drops_the_snapshot(file, file, replace, Job::Changed);
}

#[cfg(target_os = "linux")]
#[test]
fn deleting_a_folder_with_a_left_out_file_drops_the_snapshot() {
    let folder = Path::new(unreadable_name());
    let remove = |p: &Path| std::fs::remove_dir_all(p).unwrap();
    assert_removal_drops_the_snapshot(&folder.join("a.rs"), folder, remove, Job::Removed);
}

/// While the folder is there, a rewritten snapshot would leave it out again.
#[cfg(target_os = "linux")]
#[test]
fn an_unreadable_folder_does_not_rewrite_the_snapshot_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["main.rs"]);
    std::fs::create_dir(root.join(unreadable_name())).unwrap();
    let open = scanned(root, dir.path().join("cache"));
    let index = open();
    run_and_wait(&index, SNAPSHOT_DELAY * 20);
    assert!(index.snapshot_saved.lock().is_none());
}

/// A snapshot the warm start refuses is stale even when nothing indexed changed: the fallback
/// scan replaces it, so the next start is warm again.
#[test]
fn a_rejected_snapshot_is_rewritten_by_the_fallback_scan() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let cache = dir.path().join("cache");
    let open = || {
        let mut index = shared(&root);
        index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
        index
    };
    // An ignore file outside the project: a change to it refuses the warm start.
    let above = dir.path().join(".ignore");
    std::fs::write(&above, "").unwrap();
    open().scan(None, &[], None, SystemTime::now()).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    // A rule that matches no file of the project: nothing indexed changes.
    std::fs::write(above, "*.tmp\n").unwrap();
    assert_eq!(open().try_fast_start(), Err("ignore files changed"));
    let index = open();
    // Replaced off start-up: the worker writes it once the delay has passed.
    run_and_wait(&index, Duration::from_secs(10));
    assert!(index.store.as_ref().unwrap().snapshot_exists());
    drop(index);
    assert_eq!(open().try_fast_start(), Ok(()));
}

/// A warm start lists a changed folder again and saves its new time even when nothing indexed
/// changed, so the next start does not list it again.
#[test]
fn a_warm_start_saves_the_folder_it_listed_again() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["src/main.rs"]);
    let open = scanned(root.clone(), dir.path().join("cache"));
    std::thread::sleep(Duration::from_millis(20));
    // A file created and deleted while the project was closed: only the folder's mtime moves.
    std::fs::write(root.join("src/main.rs.swp"), "").unwrap();
    std::fs::remove_file(root.join("src/main.rs.swp")).unwrap();
    let moved = mtime_of(&std::fs::metadata(root.join("src")).unwrap());
    let index = open();
    let store = index.store.as_ref().unwrap();
    assert_ne!(recorded_mtime(store, "src"), moved);
    run_and_wait(&index, Duration::from_secs(10));
    assert_eq!(recorded_mtime(store, "src"), moved);
}

/// A start with the snapshot a killed session leaves: written before `changes`, which the
/// index took in without rewriting it. Returns the folders its marks alone would list again.
fn start_after_writes(
    root: &Path,
    open: &impl Fn() -> Shared,
    change: impl FnOnce(),
    reported: &str,
) -> (Shared, Vec<String>) {
    let index = open();
    assert_eq!(index.try_fast_start(), Ok(()));
    std::thread::sleep(Duration::from_millis(20));
    change();
    // No worker runs, so the rewrite it schedules never happens.
    index.process(vec![Job::Changed(vec![root.join(reported)])]);
    drop(index);
    let next = open();
    let snapshot = next.store.as_ref().unwrap().load_snapshot().expect("the write kept the snapshot");
    let changed = next.changed_folders(&snapshot, root).unwrap();
    let mut stale: Vec<String> = changed.stale.iter().map(|&dir| dir.to_owned()).collect();
    stale.sort();
    (next, stale)
}

#[test]
fn a_write_keeps_the_snapshot_and_the_next_start_lists_the_touched_folder_again() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["src/main.rs", "src/deep/d.rs", "b/lib.rs"]);
    let open = scanned(root.clone(), dir.path().join("cache"));
    let changes: [(&str, &dyn Fn()); 3] = [
        ("src/main.rs", &|| std::fs::write(root.join("src/main.rs"), "fn changed() {}\n").unwrap()),
        ("src/new.rs", &|| std::fs::write(root.join("src/new.rs"), "fn added() {}\n").unwrap()),
        ("src/new.rs", &|| std::fs::remove_file(root.join("src/new.rs")).unwrap()),
    ];
    for (reported, change) in changes {
        // Each round starts from a current snapshot.
        std::thread::sleep(Duration::from_millis(20));
        open().scan(None, &[], None, SystemTime::now()).unwrap();
        let (next, stale) = start_after_writes(&root, &open, change, reported);
        assert_eq!(stale, ["src"], "{reported}");
        assert_eq!(next.try_fast_start(), Ok(()));
        let found: HashSet<PathBuf> = next.data.read().paths().map(Path::to_path_buf).collect();
        assert_eq!(found.contains(&root.join(reported)), root.join(reported).exists(), "{reported}");
        assert!(found.contains(&root.join("b/lib.rs")) && found.contains(&root.join("src/deep/d.rs")));
    }
}

#[test]
fn a_start_finds_the_files_of_a_folder_the_snapshot_did_not_know() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["src/main.rs", "b/lib.rs"]);
    let open = scanned(root.clone(), dir.path().join("cache"));
    let add = || {
        std::fs::create_dir_all(root.join("src/fresh/deeper")).unwrap();
        std::fs::write(root.join("src/fresh/deeper/n.rs"), "fn nnnn() {}\n").unwrap();
    };
    let (next, stale) = start_after_writes(&root, &open, add, "src/fresh");
    assert_eq!(stale, ["src"]);
    assert_eq!(next.try_fast_start(), Ok(()));
    assert!(next.data.read().get(&root.join("src/fresh/deeper/n.rs")).is_some());
}

/// The refresh reconciles the reported folders, finds nothing new, and still has to write.
#[test]
fn a_refresh_rewrites_a_snapshot_marked_by_a_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["src/main.rs"]);
    let open = scanned(root.clone(), dir.path().join("cache"));
    let index = open();
    assert_eq!(index.try_fast_start(), Ok(()));
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(root.join("src/main.rs"), "fn changed_and_longer() {}\n").unwrap();
    index.process(vec![Job::Changed(vec![root.join("src/main.rs")])]);
    index.save_snapshot_now();
    let store = index.store.as_ref().unwrap();
    assert!(!store.snapshot_outdated());
    let snapshot = store.load_snapshot().unwrap();
    assert_eq!(snapshot.size(0), std::fs::metadata(root.join("src/main.rs")).unwrap().len());
}

#[test]
fn a_reparse_drops_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["main.rs"]);
    let open = scanned(root, dir.path().join("cache"));
    let types = dir.path().join("types");
    std::fs::create_dir(&types).unwrap();
    std::fs::write(types.join("x.toml"), "id = \"x\"\nname = \"X\"\nextensions = [\"rs\"]\n").unwrap();
    let before = Arc::new(LanguageRegistry::load(Some(&types)).unwrap());
    let index = open();
    assert_eq!(index.try_fast_start(), Ok(()));
    index.process(vec![Job::Reparse(before)]);
    assert!(!index.store.as_ref().unwrap().snapshot_exists());
}

/// The write a warm start schedules uses a time from start-up: a file created after start-up and
/// before the write, which no watcher event may report, is not saved as seen.
#[test]
fn a_change_after_a_warm_start_listed_a_folder_is_not_saved_as_seen() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["src/main.rs", "b/lib.rs"]);
    let open = scanned(root.clone(), dir.path().join("cache"));
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(root.join("src/main.rs.swp"), "").unwrap();
    std::fs::remove_file(root.join("src/main.rs.swp")).unwrap();
    let index = open();
    // No worker runs: the write stays pending until it is made here.
    assert_eq!(index.try_fast_start(), Ok(()));
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(root.join("b/new.rs"), "fn new() {}\n").unwrap();
    index.save_snapshot_now();
    let store = index.store.as_ref().unwrap();
    let current = |folder: &str| mtime_of(&std::fs::metadata(root.join(folder)).unwrap());
    assert_eq!(recorded_mtime(store, "src"), current("src"), "not written");
    assert_ne!(recorded_mtime(store, "b"), current("b"), "saved b/ as seen");
}

/// An index write marks the snapshot before the write a start left pending: that write still
/// uses the start's time.
#[test]
fn a_kept_guard_outlives_an_index_write() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["src/main.rs", "b/lib.rs"]);
    let open = scanned(root.clone(), dir.path().join("cache"));
    let index = open();
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    // As a warm start leaves it when its write waits for the gap between writes.
    *index.stale_snapshot.lock() = Some(SystemTime::now());
    std::thread::sleep(Duration::from_millis(20));
    // No watcher event reports this one.
    std::fs::write(root.join("b/new.rs"), "fn new() {}\n").unwrap();
    std::fs::write(root.join("src/extra.rs"), "fn extra() {}\n").unwrap();
    index.process(vec![Job::Changed(vec![root.join("src/extra.rs")])]);
    assert!(index.store.as_ref().unwrap().snapshot_outdated());
    index.save_snapshot_now();
    drop(index);
    let index = open();
    assert_eq!(index.try_fast_start(), Ok(()));
    assert!(index.data.read().get(&root.join("b/new.rs")).is_some(), "b/new.rs is never indexed");
}

/// A warm start's own listing may write the snapshot, when it outlasts the gap between writes.
#[test]
fn a_change_before_a_folder_is_listed_again_is_not_saved_as_seen() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["src/main.rs", "b/lib.rs"]);
    let open = scanned(root.clone(), dir.path().join("cache"));
    let index = open();
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    let guard = SystemTime::now();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(root.join("b/new.rs"), "fn new() {}\n").unwrap();
    std::fs::write(root.join("src/extra.rs"), "fn extra() {}\n").unwrap();
    index.relist(&[root.join("src")], &[], guard);
    let current = mtime_of(&std::fs::metadata(root.join("b")).unwrap());
    assert_ne!(recorded_mtime(index.store.as_ref().unwrap(), "b"), current, "saved b/ as seen");
}

/// On a case-insensitive file system the old name of a renamed folder still reads as a folder.
#[test]
fn a_warm_start_after_a_case_only_folder_rename_lists_each_file_once() {
    let dir = tempfile::tempdir().unwrap();
    let files = ["main.rs", "Utils/a.rs", "Utils/deep/b.rs", "Lib/c.rs"];
    let root = project_at(dir.path().join("project"), &files);
    let open = scanned(root.clone(), dir.path().join("cache"));
    std::thread::sleep(Duration::from_millis(20));
    std::fs::rename(root.join("Utils"), root.join("utils")).unwrap();
    std::fs::rename(root.join("Lib"), root.join("lib")).unwrap();
    // The renamed folder changed too, so it is listed again itself.
    std::fs::write(root.join("lib/d.rs"), "").unwrap();
    let index = open();
    assert_eq!(index.try_fast_start(), Ok(()));
    let data = index.data.read();
    let mut paths: Vec<&Path> = data.paths().map(|p| p.strip_prefix(&root).unwrap()).collect();
    paths.sort();
    let expected = ["lib/c.rs", "lib/d.rs", "main.rs", "utils/a.rs", "utils/deep/b.rs"];
    assert_eq!(paths, expected.map(Path::new));
}

/// The write that follows a refused start uses a time from start-up, as the worker hands it
/// over: a file created after start-up and before the write is not saved as seen.
#[test]
fn a_change_after_a_refused_start_is_not_saved_as_seen() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_at(dir.path().join("project"), &["src/main.rs", "b/lib.rs"]);
    let above = dir.path().join(".ignore");
    std::fs::write(&above, "").unwrap();
    let open = scanned(root.clone(), dir.path().join("cache"));
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&above, "*.tmp\n").unwrap();
    assert_eq!(open().try_fast_start(), Err("ignore files changed"));
    let index = open();
    let (scheduled, created) = std::thread::scope(|s| {
        // The write takes this lock first, so holding it keeps the write after the new file.
        let held = index.pending_dirs.lock();
        s.spawn(|| index.run(true));
        let deadline = Instant::now() + Duration::from_secs(30);
        while index.snapshot_due.lock().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let scheduled = index.snapshot_due.lock().is_some();
        // A coarse file time can lag the walk's clock.
        std::thread::sleep(Duration::from_millis(20));
        let created = std::fs::write(root.join("b/new.rs"), "fn new() {}\n");
        drop(held);
        let deadline = Instant::now() + Duration::from_secs(10);
        while index.snapshot_due.lock().is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        index.cancel();
        (scheduled, created)
    });
    assert!(scheduled, "no write scheduled");
    created.unwrap();
    let store = index.store.as_ref().unwrap();
    let snapshot = store.load_snapshot().unwrap();
    let rules = mtime_of(&std::fs::metadata(&above).unwrap());
    let rewritten =
        (0..snapshot.ignore_len()).any(|i| snapshot.ignore_external(i) && snapshot.ignore_mtime(i) == rules);
    assert!(rewritten, "not written");
    let current = mtime_of(&std::fs::metadata(root.join("b")).unwrap());
    assert_ne!(recorded_mtime(store, "b"), current, "saved b/ as seen");
}

/// More changed folders than a warm start lists again refuse it, and the fallback scan replaces
/// the snapshot even when nothing indexed changed.
#[test]
fn a_snapshot_with_too_many_changed_folders_is_rewritten_by_the_fallback_scan() {
    let dir = tempfile::tempdir().unwrap();
    let files: Vec<String> = (0..=RELIST_MIN).map(|i| format!("d{i}/main.rs")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let root = project_at(dir.path().join("project"), &files);
    let open = scanned(root.clone(), dir.path().join("cache"));
    std::thread::sleep(Duration::from_millis(20));
    // A file created and deleted in each folder while closed: only the folders' mtimes move.
    for file in files {
        let swap = root.join(file).with_extension("swp");
        std::fs::write(&swap, "").unwrap();
        std::fs::remove_file(swap).unwrap();
    }
    assert_eq!(open().try_fast_start(), Err("directory changed"));
    run_and_wait(&open(), Duration::from_secs(10));
    assert_eq!(open().try_fast_start(), Ok(()));
}

#[test]
fn no_change_scan_skips_snapshot_rewrite() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let cache = dir.path().join("cache");
    let mut index = shared(&root);
    index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
    // A guard after every write, so save_snapshot records no folder as stale
    // when a directory mtime lands on the same instant as the scan start.
    let guard = || SystemTime::now() + std::time::Duration::from_secs(2);
    let cold = index.scan(None, &[], None, guard()).unwrap();
    assert_eq!(cold.scheduled, 1);
    let snapshot = cache.join("index.snapshot");
    assert!(snapshot.exists());
    let before = std::fs::metadata(&snapshot).unwrap();
    // A rewrite would bump mtime; give the filesystem a distinct timestamp.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let hot = index.scan(None, &[], None, guard()).unwrap();
    assert_eq!((hot.discovered, hot.metadata_reused, hot.scheduled), (1, 1, 0));
    let after = std::fs::metadata(&snapshot).unwrap();
    assert_eq!(after.len(), before.len(), "a no-change scan must not rewrite the snapshot");
    assert_eq!(after.modified().unwrap(), before.modified().unwrap());

    std::fs::write(root.join("main.rs"), "fn renamed() {}\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let changed = index.scan(None, &[], None, guard()).unwrap();
    assert_eq!(changed.scheduled, 1);
    let rewritten = std::fs::metadata(&snapshot).unwrap();
    assert!(rewritten.modified().unwrap() > after.modified().unwrap(), "a changed scan must refresh the snapshot");
}

#[test]
fn extraction_outcomes_are_exclusive_and_forced_parsing_is_counted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let shared = shared(&root);
    let mut found = Vec::new();
    for (name, contents, ignored, size) in [
        ("source.rs", "fn source() {}", false, 14),
        ("ignored.rs", "fn hidden() {}", true, 14),
        ("huge.rs", "", false, MAX_SYMBOL_FILE + 1),
        ("binary.rs", "\0", false, 1),
        ("plain.unknown", "plain", false, 5),
        ("missing.rs", "", false, 0),
    ] {
        let path = root.join(name);
        if name != "missing.rs" {
            std::fs::write(&path, contents).unwrap();
        }
        found.push(Found { path, mtime: 0, size, ignored });
    }
    let counts = index_files(&shared, found.iter(), false);
    assert_eq!(
        counts,
        ExtractionCounts {
            symbol_extractions: 1,
            ignored: 1,
            oversized: 1,
            binary: 1,
            unsupported: 1,
            read_failed: 1,
            hash_reused: 0,
            not_processed: 0,
        }
    );
    assert_eq!(shared.data.read().file_count as usize, found.len());
    assert_eq!(index_files(&shared, found[..1].iter(), false).hash_reused, 1);
    assert_eq!(index_files(&shared, found[..1].iter(), true).symbol_extractions, 1);
}

#[test]
fn warm_start_checks_files_against_their_folder_listing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(root.join("src/deep")).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    std::fs::write(root.join("src/deep/b.rs"), "pub fn b() {}\n").unwrap();
    let cache = dir.path().join("cache");
    let open = || {
        let mut index = shared(&root);
        index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
        index
    };
    open().scan(None, &[], None, SystemTime::now()).unwrap();
    let index = open();
    assert_eq!(index.try_fast_start(), Ok(()));
    assert_eq!(index.data.read().file_count, 3);
    // Same folder mtime, a different size: only the listing's metadata can tell.
    let dir_mtime = std::fs::metadata(root.join("src/deep")).unwrap().modified().unwrap();
    std::fs::write(root.join("src/deep/b.rs"), "pub fn b() { /* longer */ }\n").unwrap();
    std::fs::File::open(root.join("src/deep")).and_then(|f| f.set_modified(dir_mtime)).ok();
    let index = open();
    assert_eq!(index.try_fast_start(), Ok(()));
    let data = index.data.read();
    let slot = data.slot(&root.join("src/deep/b.rs")).unwrap();
    assert_eq!(data.record(slot).size, 28);
}

#[test]
fn reopened_cache_counts_metadata_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let cache = dir.path().join("cache");
    {
        let mut index = shared(&root);
        index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
        assert_eq!(index.scan(None, &[], None, SystemTime::now()).unwrap().outcomes.symbol_extractions, 1);
    }
    let mut index = shared(&root);
    index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
    let found = index.walk_roots(None);
    index.load_persisted(&found);
    let counts = index.scan(None, &[], Some(found), SystemTime::now()).unwrap();
    assert_eq!((counts.discovered, counts.metadata_reused, counts.scheduled), (1, 1, 0));
    assert_eq!(counts.outcomes, ExtractionCounts::default());
    assert_eq!(index.data.read().symbol_count, 1);
}

/// Everything queries read from the index, independent of the slot each file landed in.
fn contents(index: &Shared) -> (u32, u32, Vec<String>, Vec<String>) {
    // Paths by component: on Windows a path joined from the snapshot keeps its `/`.
    let d = index.data.read();
    let mut files: Vec<String> = d
        .files
        .iter()
        .enumerate()
        .filter_map(|(slot, e)| Some((slot, e.as_ref()?)))
        .map(|(slot, e)| {
            let row = d.hot.row(slot).expect("a live file has a row");
            let named: std::collections::BTreeSet<&str> =
                d.slots_named(d.name_of(slot as u32)).iter().map(|&s| d.hot.rel(s)).collect();
            let masks: Vec<u64> = d.syms.heads(row.sym_start, row.sym_len).iter().map(|h| h.mask).collect();
            format!(
                "{:?} {} {:?} {} {named:?} {} {masks:?} {:?}",
                e.path.components(),
                d.rel_of(slot as u32),
                (row.rel(d.hot.text()), row.name_start, row.dir_mask, row.ascii, row.ignored),
                row.sym_mask,
                e.hash.iter().map(|b| u64::from(*b)).sum::<u64>(),
                d.record(slot as u32),
            )
        })
        .collect();
    files.sort();
    let mut dirs: Vec<String> = d
        .dirs
        .iter()
        .map(|(rel, (path, count, row))| {
            let row = &d.dirs_hot.rows[*row as usize];
            assert_eq!(row.rel(d.dirs_hot.text()), &**rel);
            format!("{rel} {:?} {count} {} {}", path.components(), row.name_start, row.rel_mask)
        })
        .collect();
    dirs.sort();
    (d.file_count, d.symbol_count, files, dirs)
}

#[test]
fn a_warm_start_holds_the_same_index_as_the_scan_that_wrote_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    for (rel, text) in [
        ("src/config.rs", "pub struct Config;\nimpl Config {\n    fn load() {}\n    fn save() {}\n}\nfn main() {}\n"),
        ("src/deep/config.rs", "pub trait Loader { fn load(&self); }\n"),
        ("py/model.py", "class Child(Base, pkg.mod.Other):\n    def run(self):\n        pass\n"),
        ("kt/Single.kt", "object Single {\n    fun café() {}\n}\nabstract class Shape\n"),
        ("c/proto.c", "void f(void);\nvoid f(void) {}\n"),
        ("docs/ünïcode notes.txt", "text"),
        (".ignore", "gen/\n"),
        ("gen/hidden.rs", "fn hidden() {}\n"),
        ("empty.rs", ""),
    ] {
        std::fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
        std::fs::write(root.join(rel), text).unwrap();
    }
    let root = dunce::canonicalize(root).unwrap();
    let cache = dir.path().join("cache");
    let open = || {
        let mut index = shared(&root);
        index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
        index
    };
    let scanned = open();
    scanned.scan(None, &[], None, SystemTime::now() + Duration::from_secs(2)).unwrap();
    let expected = contents(&scanned);
    let warm = open();
    assert_eq!(warm.try_fast_start(), Ok(()));
    let found = contents(&warm);
    assert_eq!(found, expected);
    // Slots follow the order of the snapshot's text, so a symbol scan reads it front to back.
    let order = |index: &Shared| -> Vec<String> {
        index.data.read().live().map(|(_, _, row)| row.rel(index.data.read().hot.text()).to_string()).collect()
    };
    assert_eq!(order(&warm), order(&scanned));
    // The fixture reaches every optional symbol column.
    let all = found.2.join("\n");
    for part in ["container: Some(", "bases: [\"", "definition: false", "ignored: true"] {
        assert!(all.contains(part), "{part} in {all}");
    }
    // Later edits and compaction read the adopted arena like an interned one.
    for index in [&scanned, &warm] {
        let mut d = index.data.write();
        let record_of = |d: &crate::data::IndexData, rel: &str| {
            let slot = d.hot.rows.iter().position(|row| row.live && row.rel(d.hot.text()) == rel).expect("indexed");
            d.record(slot as u32)
        };
        let put = |d: &mut crate::data::IndexData, rel: &str, record| {
            let (entry, symbols) = crate::data::NewFile::new(root.join(rel), rel.to_owned(), record);
            d.insert(entry, symbols);
        };
        let model = record_of(&d, "py/model.py");
        let kotlin = record_of(&d, "kt/Single.kt");
        put(&mut d, "added/model.py", model);
        put(&mut d, "src/config.rs", kotlin);
        let mut unchanged = record_of(&d, "src/deep/config.rs");
        unchanged.mtime += 1;
        put(&mut d, "src/deep/config.rs", unchanged);
        d.remove(&root.join("py/model.py")).expect("removed");
        d.shrink();
    }
    let edited = contents(&warm);
    assert_ne!(edited, expected);
    assert_eq!(edited, contents(&scanned));
}

#[test]
fn warm_snapshot_hydrates_without_symbol_extraction() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let cache = dir.path().join("cache");
    {
        let mut index = shared(&root);
        index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
        assert_eq!(index.scan(None, &[], None, SystemTime::now()).unwrap().outcomes.symbol_extractions, 1);
    }
    let mut index = shared(&root);
    index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
    assert_eq!(index.try_fast_start(), Ok(()));
    assert_eq!(index.parsed.load(Ordering::Relaxed), 0);
    assert_eq!(index.data.read().file_count, 1);
    assert_eq!(index.data.read().symbol_count, 1);
}

#[test]
fn cancelled_warm_start_does_not_log_completion() {
    struct CompletionCounter(Arc<std::sync::atomic::AtomicUsize>);
    impl tracing::Subscriber for CompletionCounter {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            struct Message(bool);
            impl tracing::field::Visit for Message {
                fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                    if field.name() == "message" && format!("{value:?}").contains("index startup completed") {
                        self.0 = true;
                    }
                }
            }
            let mut message = Message(false);
            event.record(&mut message);
            if message.0 {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let cache = dir.path().join("cache");
    {
        let mut index = shared(&root);
        index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
        index.scan(None, &[], None, SystemTime::now()).unwrap();
    }
    let mut index = shared(&root);
    index.store = Some(Store::open(&cache, &root, "metrics-test").unwrap());
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    index.cancel();
    tracing::subscriber::with_default(CompletionCounter(count.clone()), || {
        tracing::info!("index startup completed");
        assert_eq!(count.swap(0, Ordering::Relaxed), 1);
        index.run(true);
    });
    assert_eq!(index.parsed.load(Ordering::Relaxed), 0);
    // The project is closing: its validation stops instead of statting the rest of a tree.
    assert_eq!(index.data.read().file_count, 0);
    assert_eq!(count.load(Ordering::Relaxed), 0);
}

/// Collects the messages logged while it is the default subscriber.
struct Messages(Arc<Mutex<Vec<String>>>);
impl tracing::Subscriber for Messages {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Message(Option<String>);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = Some(format!("{value:?}"));
                }
            }
        }
        let mut message = Message(None);
        event.record(&mut message);
        self.0.lock().extend(message.0);
    }
}

/// A scanned project with a folder `out`, and a store to snapshot it in.
fn scanned_with_out_folder(dir: &Path) -> (PathBuf, Shared) {
    let root = dir.join("project");
    std::fs::create_dir_all(root.join("out")).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let mut index = shared(&root);
    index.store = Some(Store::open(&dir.join("cache"), &root, "metrics-test").unwrap());
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    (root, index)
}

fn recorded_mtime(store: &Store, folder: &str) -> u64 {
    let snapshot = store.load_snapshot().expect("snapshot written");
    let at = (0..snapshot.dirs_len()).find(|&i| snapshot.dir(i) == folder).expect("folder listed");
    snapshot.dir_mtime(at)
}

/// A folder that changes during the write is recorded as stale instead of dropping the whole
/// snapshot, and the next start lists it again.
#[test]
fn a_folder_changed_during_a_snapshot_write_is_saved_as_stale() {
    // With a single dispatcher, tracing caches a callsite's interest from whichever thread
    // registers it first: a second one keeps this test's subscriber from being skipped.
    let _other = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let dir = tempfile::tempdir().unwrap();
    let (root, index) = scanned_with_out_folder(dir.path());
    let store = index.store.as_ref().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let guard = SystemTime::now();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(root.join("out/next.txt"), "").unwrap();
    let messages: Arc<Mutex<Vec<String>>> = Arc::default();
    tracing::subscriber::with_default(Messages(messages.clone()), || {
        index.write_snapshot(store, &index.filter(), guard)
    });
    let logged = std::mem::take(&mut *messages.lock());
    assert!(logged.iter().any(|m| m.contains("written") && m.contains("1 stale folders")), "{logged:?}");
    assert_eq!(recorded_mtime(store, "out"), crate::store::STALE);
    assert_ne!(recorded_mtime(store, ""), crate::store::STALE);

    assert_eq!(index.try_fast_start(), Ok(()));
    assert!(index.data.read().slot(&root.join("out/next.txt")).is_some());
}

/// A removed repository leaves no file to compare: only its folder's mtime says the rules
/// of the folders below may have changed.
#[test]
fn a_repository_removed_during_a_snapshot_write_is_seen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::create_dir_all(root.join("vendor/.git")).unwrap();
    std::fs::create_dir_all(root.join("vendor/src")).unwrap();
    for folder in 0..10 {
        std::fs::create_dir_all(root.join(format!("other{folder}"))).unwrap();
    }
    std::fs::write(root.join(".gitignore"), "*.rs\n").unwrap();
    std::fs::write(root.join("vendor/src/a.rs"), "fn a() {}\n").unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let mut index = shared(&root);
    index.store = Some(Store::open(&dir.path().join("cache"), &root, "metrics-test").unwrap());
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    let store = index.store.as_ref().unwrap();
    let file = root.join("vendor/src/a.rs");
    let ignored = |index: &Shared| {
        let data = index.data.read();
        data.slot(&file).is_none_or(|slot| data.ignored_of(slot))
    };
    assert!(!ignored(&index), "the nested repository stops the project's ignore file");
    std::thread::sleep(Duration::from_millis(20));
    let guard = SystemTime::now();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::remove_dir(root.join("vendor/.git")).unwrap();
    index.write_snapshot(store, &index.filter(), guard);

    assert_eq!(index.try_fast_start(), Ok(()));
    assert!(ignored(&index));
}

#[test]
fn a_folder_changed_at_the_guard_time_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let (root, index) = scanned_with_out_folder(dir.path());
    let store = index.store.as_ref().unwrap();
    let mtime = mtime_of(&std::fs::metadata(root.join("out")).unwrap());
    let guard = |nanos| SystemTime::UNIX_EPOCH + Duration::from_nanos(nanos);
    store.save_snapshot(&index.data.read(), &index.filter(), guard(mtime)).unwrap();
    assert_eq!(recorded_mtime(store, "out"), crate::store::STALE);
    // A step later, as fine as every platform's clock keeps.
    store.save_snapshot(&index.data.read(), &index.filter(), guard(mtime + 1_000)).unwrap();
    assert_eq!(recorded_mtime(store, "out"), mtime);
}

/// An mtime of zero is what [`mtime_of`] answers when it cannot be read.
#[cfg(unix)]
#[test]
fn a_folder_whose_mtime_cannot_be_read_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let (root, index) = scanned_with_out_folder(dir.path());
    let store = index.store.as_ref().unwrap();
    std::fs::File::open(root.join("out")).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
    let later = SystemTime::now() + Duration::from_secs(2);
    assert_eq!(store.save_snapshot(&index.data.read(), &index.filter(), later), Ok(1));
    assert_eq!(recorded_mtime(store, "out"), crate::store::STALE);
}

/// An ignore file deleted after the scan and before the write shaped the index: its folder
/// is listed again with everything below it.
#[test]
fn an_ignore_file_deleted_before_the_write_is_saved_as_changed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(root.join("sub/deep")).unwrap();
    std::fs::write(root.join("sub/.ignore"), "*.rs\n").unwrap();
    std::fs::write(root.join("sub/deep/a.rs"), "fn a() {}\n").unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let mut index = shared(&root);
    index.store = Some(Store::open(&dir.path().join("cache"), &root, "metrics-test").unwrap());
    index.scan(None, &[], None, SystemTime::now()).unwrap();
    assert_eq!(index.data.read().symbol_count, 0);
    std::thread::sleep(Duration::from_millis(20));
    let guard = SystemTime::now();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::remove_file(root.join("sub/.ignore")).unwrap();
    index.write_snapshot(index.store.as_ref().unwrap(), &index.filter(), guard);

    assert_eq!(index.try_fast_start(), Ok(()));
    assert_eq!(index.data.read().symbol_count, 1);
    assert!(index.data.read().slot(&root.join("sub/.ignore")).is_none());
}

#[test]
fn a_large_share_of_changed_folders_is_not_listed_one_by_one() {
    assert!(!too_many_to_relist(RELIST_MIN, 1), "a few are listed however small the project");
    assert!(too_many_to_relist(RELIST_MIN + 1, 1));
    let folders = 100 * RELIST_MIN;
    assert!(!too_many_to_relist(folders / RELIST_SHARE, folders));
    assert!(too_many_to_relist(folders / RELIST_SHARE + 1, folders));
}

#[test]
fn files_outside_current_scope_and_cancelled_batches_are_accounted_for() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let index = shared(&root);
    // A scan can retain Found values from a root removed by set_scope.
    let outside = Found { path: dir.path().join("outside.rs"), mtime: 0, size: 0, ignored: false };
    assert_eq!(
        index_files(&index, [&outside].into_iter(), false),
        ExtractionCounts { not_processed: 1, ..Default::default() }
    );
    index.cancel();
    let inside = Found { path: root.join("inside.rs"), mtime: 0, size: 0, ignored: false };
    assert_eq!(
        index_files(&index, [&inside].into_iter(), false),
        ExtractionCounts { not_processed: 1, ..Default::default() }
    );
}

#[test]
fn cancellation_during_final_notifications_suppresses_completion() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    std::fs::write(root.join("source.rs"), "fn source() {}").unwrap();
    let index: Arc<Shared> = Arc::new_cyclic(|weak: &std::sync::Weak<Shared>| {
        let mut index = shared(&root);
        let weak = weak.clone();
        index.sink = Arc::new(move |event| {
            if matches!(event, IdeEvent::Task { done: true, .. }) {
                weak.upgrade().unwrap().cancel();
            }
        });
        index
    });
    assert!(index.scan(None, &[], None, SystemTime::now()).is_none());
    assert!(index.is_cancelled());
    assert!(!index.indexing.load(Ordering::Relaxed));
    assert_eq!(index.data.read().file_count, 1);
}

#[test]
fn full_scan_defers_snapshot_within_refresh_gap() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    std::fs::write(root.join("main.rs"), "fn main() {}\n").unwrap();
    let cache = dir.path().join("cache");
    let mut index = shared(&root);
    let store = Store::open(&cache, &root, "throttle-test").unwrap();
    index.store = Some(store);

    // First full scan writes the snapshot immediately.
    assert!(index.scan(None, &[], None, SystemTime::now()).is_some());
    assert!(index.store.as_ref().unwrap().snapshot_exists());

    // Simulate a recent expensive write whose backoff gap has not elapsed yet, and no
    // snapshot on disk.
    *index.snapshot_saved.lock() = Some((Instant::now(), Duration::from_secs(60)));
    index.store.as_ref().unwrap().remove_snapshot();

    // A back-to-back full scan must defer the snapshot write instead of rewriting immediately.
    assert!(index.scan(None, &[], None, SystemTime::now()).is_some());
    assert!(!index.store.as_ref().unwrap().snapshot_exists(), "full scan must honor snapshot_may_refresh");
    assert!(index.snapshot_due.lock().is_some(), "deferred snapshot must be scheduled");
}

#[test]
fn cancelled_scan_does_not_report_completion() {
    let dir = tempfile::tempdir().unwrap();
    let shared = shared(dir.path());
    shared.cancel();
    assert!(shared.scan(None, &[], None, SystemTime::now()).is_none());
    assert!(!shared.indexing.load(Ordering::Relaxed));
}

/// #8927: the folder manifest a write takes with its folder stats on several threads is the
/// one it takes on the calling thread alone, which is also what a write falls back to when no
/// thread can be started: git-ignored folders listed, `files.exclude` folders left out, ignore
/// files probed where they exist and where they do not.
#[test]
fn threaded_folder_stats_match_the_sequential_ones() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    for d in 0..1100 {
        std::fs::create_dir_all(root.join(format!("out/g{}/d{d}", d % 10))).unwrap();
    }
    for d in 0..20 {
        std::fs::create_dir_all(root.join(format!("node_modules/p{d}"))).unwrap();
    }
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("out/g5/d5/.gitignore")).unwrap();
    for (path, text) in [
        (".gitignore", "out/\n"),
        ("src/main.rs", "fn main() {}\n"),
        ("out/g1/d1/gen.rs", "fn gen() {}\n"),
        ("out/g2/d2/.gitignore", "*.tmp\n"),
        ("out/g3/d3/.ignore", "*.tmp\n"),
        ("out/g4/d4/.gitignore", "*.tmp\n"),
        ("out/g4/d4/.ignore", "*.tmp\n"),
        ("node_modules/p1/.gitignore", "*.tmp\n"),
    ] {
        std::fs::write(root.join(path), text).unwrap();
    }
    // A distinct mtime per folder, so a stat paired with the wrong folder shows.
    #[cfg(unix)]
    for d in 0..1100 {
        let folder = std::fs::File::open(root.join(format!("out/g{}/d{d}", d % 10))).unwrap();
        folder.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + d)).unwrap();
    }
    let root = dunce::canonicalize(root).unwrap();
    let mut shared = shared(&root);
    let excludes = ["**/node_modules".to_owned()];
    shared.replace_filter(std::sync::Arc::new(PathFilter::new(&root, &crate::IndexRoots::from(Vec::new()), &excludes)));
    shared.store = Some(Store::open(&dir.path().join("cache"), &root, "stat-threads").unwrap());
    let guard = || SystemTime::now() + std::time::Duration::from_secs(2);
    shared.scan(None, &[], None, guard()).unwrap();
    let store = shared.store.as_ref().unwrap();
    let filter = shared.filter();

    crate::store::STAT_THREADS.set(Some(0));
    shared.write_snapshot(store, &filter, guard());
    let started = crate::store::STAT_THREADS.get().unwrap();
    let threaded = snapshot_manifest(store);
    crate::store::STAT_THREADS.set(None);
    shared.write_snapshot(store, &filter, guard());
    crate::store::STAT_THREADS.set(Some(0));
    let sequential = snapshot_manifest(store);

    if std::thread::available_parallelism().map_or(1, |n| n.get()) > 1 {
        assert!(started > 1, "stats ran on {started} threads");
    }
    assert_eq!(threaded, sequential);
    // A folder changed after the scan is saved as stale, with and without threads: every one
    // for a guard before them all, and (on Unix, where a folder's mtime can be set) one deep
    // in the tree.
    shared.write_snapshot(store, &filter, SystemTime::UNIX_EPOCH);
    assert!(snapshot_manifest(store).0.iter().all(|(_, mtime)| *mtime == crate::store::STALE));
    #[cfg(unix)]
    {
        let folder = std::fs::File::open(root.join("out/g7/d1007")).unwrap();
        let late = SystemTime::now() + std::time::Duration::from_secs(3600);
        let stale = |store: &Store| {
            let dirs = snapshot_manifest(store).0.into_iter();
            dirs.filter(|(_, mtime)| *mtime == crate::store::STALE).map(|(rel, _)| rel).collect::<Vec<_>>()
        };
        for threads in [Some(0), None] {
            folder.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_001_007)).unwrap();
            shared.write_snapshot(store, &filter, guard());
            assert_eq!(stale(store), Vec::<String>::new());
            folder.set_modified(late).unwrap();
            crate::store::STAT_THREADS.set(threads);
            shared.write_snapshot(store, &filter, guard());
            crate::store::STAT_THREADS.set(Some(0));
            assert_eq!(stale(store), ["out/g7/d1007"], "threads {threads:?}");
        }
        folder.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_001_007)).unwrap();
    }
    let (dirs, ignores) = threaded;
    assert!(dirs.len() > 1100, "{} folders", dirs.len());
    assert!(dirs.iter().any(|(rel, _)| rel == "out/g1/d1") && dirs.iter().any(|(rel, _)| rel == "out/g9/d9"));
    assert!(dirs.iter().all(|(rel, _)| !rel.starts_with("node_modules")));
    for (rel, mtime) in &dirs {
        assert_eq!(*mtime, mtime_of(&std::fs::symlink_metadata(root.join(rel)).unwrap()), "{rel}");
    }
    let expected =
        [".gitignore", "out/g2/d2/.gitignore", "out/g3/d3/.ignore", "out/g4/d4/.gitignore", "out/g4/d4/.ignore"];
    assert_eq!(ignores, expected);
}

/// #8927: a dangling `.ignore` symlink whose target appears after the scan, before the write,
/// drops the snapshot with and without threads, as it does on the single-thread path.
#[cfg(unix)]
#[test]
fn ignore_symlink_target_created_after_the_scan_is_saved_as_changed() {
    for threads in [Some(0), None] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        for d in 0..1100 {
            std::fs::create_dir_all(root.join(format!("out/g{}/d{d}", d % 10))).unwrap();
        }
        std::fs::write(root.join(".gitignore"), "out/\n").unwrap();
        let target = dir.path().join("rules");
        std::os::unix::fs::symlink(&target, root.join("out/g9/d1099/.ignore")).unwrap();
        let root = dunce::canonicalize(root).unwrap();
        let mut shared = shared(&root);
        shared.store = Some(Store::open(&dir.path().join("cache"), &root, "dangling").unwrap());
        shared.scan(None, &[], None, SystemTime::now() + std::time::Duration::from_secs(2)).unwrap();
        let store = shared.store.as_ref().unwrap();
        let filter = shared.filter();
        let guard = SystemTime::now();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&target, "*.tmp\n").unwrap();
        crate::store::STAT_THREADS.set(threads);
        shared.write_snapshot(store, &filter, guard);
        crate::store::STAT_THREADS.set(Some(0));
        let snapshot = store.load_snapshot().unwrap();
        let at =
            (0..snapshot.ignore_len()).find(|&i| snapshot.ignore_path(i) == "out/g9/d1099/.ignore").expect("recorded");
        assert_eq!(snapshot.ignore_mtime(at), crate::store::STALE, "threads {threads:?}");
    }
}

/// The directory manifest as `save_snapshot` built it before #8927: a sequential walk, then
/// an `lstat` and two ignore-file probes per folder. Valid for a filter without excludes.
fn sequential_manifest(root: &Path) -> (Vec<(String, u64)>, Vec<String>) {
    let mut dirs = std::collections::BTreeSet::new();
    dirs.insert(String::new());
    let walk = ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .follow_links(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build();
    for e in walk.flatten().filter(|e| e.file_type().is_some_and(|t| t.is_dir())) {
        dirs.insert(e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
    }
    let mut out = Vec::new();
    let mut ignores = std::collections::BTreeSet::new();
    for rel in dirs {
        let path = if rel.is_empty() { root.to_owned() } else { root.join(&rel) };
        out.push((rel, std::fs::symlink_metadata(&path).map_or(0, |m| mtime_of(&m))));
        for name in [".gitignore", ".ignore"] {
            if path.join(name).is_file() {
                let ignore = path.join(name);
                ignores.insert(ignore.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    (out, ignores.into_iter().collect())
}

/// The manifest a written snapshot holds, in the same form.
fn snapshot_manifest(store: &Store) -> (Vec<(String, u64)>, Vec<String>) {
    let s = store.load_snapshot().expect("snapshot written");
    let dirs = (0..s.dirs_len()).map(|i| (s.dir(i).to_owned(), s.dir_mtime(i))).collect();
    let ignores = (0..s.ignore_len()).filter(|&i| !s.ignore_external(i)).map(|i| s.ignore_path(i).to_owned()).collect();
    (dirs, ignores)
}

/// #8927: snapshot write cost with a large git-ignored tree, on the build disk (not tmpfs).
/// `cargo test --release -p ide-index snapshot_write_cost -- --ignored --nocapture`
#[test]
#[ignore = "measurement: writes snapshots of up to 300,000 files"]
fn snapshot_write_cost_with_a_large_ignored_tree() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    // Folders: small 25, threshold 1.1k (just past PARALLEL_STAT_DIRS), medium 2.3k, large 121.5k,
    // flat 1.1k plus 300k excluded files in one folder.
    let cases = [
        ("small", 1, 0, 10, 0),
        ("threshold", 1, 0, 1_000, 0),
        ("medium", 5, 1_000, 100, 0),
        ("large", 190, 100_000, 20_000, 0),
        ("flat", 1, 0, 1_000, 300_000),
    ];
    let only = std::env::var("SNAPSHOT_BENCH").ok();
    for (label, src_dirs, ign_dirs, empty_dirs, logs) in cases {
        if only.as_deref().is_some_and(|only| !only.split(',').any(|o| o == label)) {
            continue;
        }
        let tmp = tempfile::tempdir_in(&base).unwrap();
        let root = tmp.path().join("project");
        for d in 0..src_dirs {
            let sub = root.join(format!("pkg{}/mod{d}/src", d % 10));
            std::fs::create_dir_all(&sub).unwrap();
            for f in 0..1000 {
                std::fs::write(sub.join(format!("f{f}.txt")), "x").unwrap();
            }
        }
        for d in 0..ign_dirs {
            let sub = root.join(format!("gen/g{}/h{}/d{d}", d % 50, d % 1000));
            std::fs::create_dir_all(&sub).unwrap();
            for f in 0..2 {
                std::fs::write(sub.join(format!("o{f}.txt")), "x").unwrap();
            }
            if d % 500 == 0 {
                std::fs::write(sub.join(".gitignore"), "*.tmp\n").unwrap();
            }
        }
        for d in 0..empty_dirs {
            std::fs::create_dir_all(root.join(format!("gen/e{}/x{d}", d % 100))).unwrap();
        }
        if logs > 0 {
            std::fs::create_dir_all(root.join("logs")).unwrap();
            for f in 0..logs {
                std::fs::write(root.join(format!("logs/l{f}.log")), "x").unwrap();
            }
        }
        std::fs::write(root.join(".gitignore"), "gen/\n").unwrap();
        let root = dunce::canonicalize(root).unwrap();
        let mut shared = shared(&root);
        // The default files.exclude, plus the flat case's logs.
        let excludes = ["**/.git", "**/node_modules", "**/target", "**/*.log"].map(String::from);
        shared.replace_filter(std::sync::Arc::new(PathFilter::new(
            &root,
            &crate::IndexRoots::from(Vec::new()),
            &excludes,
        )));
        shared.store = Some(Store::open(&tmp.path().join("cache"), &root, "snapshot-bench").unwrap());
        let guard = || SystemTime::now() + std::time::Duration::from_secs(5);
        let t = Instant::now();
        shared.scan(None, &[], None, guard()).unwrap();
        eprintln!("{label}: cold full scan {:?}, files {}", t.elapsed(), shared.data.read().file_count);
        let store = shared.store.as_ref().unwrap();
        let filter = shared.filter();
        shared.write_snapshot(store, &filter, guard());
        let old = sequential_manifest(&root);
        assert_eq!(snapshot_manifest(store), old, "{label}: same manifest as the sequential walk");
        eprintln!("{label}: {} dirs, {} nested ignore files", old.0.len(), old.1.len());
        let mut times: Vec<std::time::Duration> = (0..9)
            .map(|_| {
                let t = Instant::now();
                shared.write_snapshot(store, &filter, guard());
                t.elapsed()
            })
            .collect();
        times.sort();
        eprintln!("{label}: save_snapshot min {:?}, median {:?}, max {:?}", times[0], times[4], times[8]);
    }
}

#[test]
fn readers_interleave_during_batch_publish_and_subtree_removal() {
    const TOTAL: usize = SCAN_BATCH;
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let shared = Arc::new(shared(&root));
    let syms: Vec<StoredSymbol> = (0..12)
        .map(|j| StoredSymbol {
            name: format!("sym_{j}"),
            kind: ide_core::SymbolKind::Function,
            container: None,
            range: ide_core::Range::default(),
            definition: true,
            bases: Vec::new(),
        })
        .collect();
    let batch: Vec<ParsedFile> = (0..TOTAL)
        .map(|i| {
            let rel = format!("sub/file_{i}.rs");
            ParsedFile {
                path: root.join(&rel),
                rel,
                key: None,
                outcome: ParsedOutcome::New {
                    rec: FileRecord { mtime: 1, size: 64, hash: [i as u8; 32], symbols: syms.clone(), ignored: false },
                    bytes: None,
                    extraction: Extraction::Symbols,
                },
            }
        })
        .collect();

    // Hold a shared read gate so the writer deterministically parks on slice 0's write lock
    // (`try_read()` fails once `WRITER_BIT` is set) and a queued reader is already parked
    // behind slice 0 before the gate drops, avoiding any OS-scheduler race even on 1 CPU core.
    fn observe_after_first_slice(shared: &Arc<Shared>, write_op: impl FnOnce() + Send) -> usize {
        std::thread::scope(|scope| {
            let gate = shared.data.read();
            let writer = scope.spawn(write_op);
            while shared.data.try_read().is_some() {
                std::thread::yield_now();
            }
            let reader = scope.spawn(|| shared.data.read().file_count as usize);
            while !has_queued_reader(&shared.data) {
                std::thread::yield_now();
            }
            drop(gate);
            let observed = reader.join().unwrap();
            writer.join().unwrap();
            observed
        })
    }

    /// Whether a reader is parked behind the writer that waits for `lock`. Looks at the lock's queue, which has
    /// the lock's address as its key (that writer waits under the next address), and wakes nobody.
    fn has_queued_reader<T>(lock: &RwLock<T>) -> bool {
        let mut queued = false;
        // SAFETY: the lock outlives the call, and the callbacks neither panic nor use a lock.
        unsafe {
            let key = std::ptr::from_ref(lock.raw()) as usize;
            let look = |_| {
                queued = true;
                parking_lot_core::FilterOp::Stop
            };
            parking_lot_core::unpark_filter(key, look, |_| parking_lot_core::DEFAULT_UNPARK_TOKEN);
        }
        queued
    }

    // 1. Queued reader must observe slice 0's partial progress instead of waiting for all SCAN_BATCH files.
    let observed = observe_after_first_slice(&shared, || {
        shared.publish(batch.into_iter());
    });
    assert!(
        observed > 0 && observed < TOTAL,
        "expected queued reader to interleave mid-publish, observed file_count={observed}/{TOTAL}"
    );
    assert_eq!(shared.data.read().file_count as usize, TOTAL);

    // 2. Queued reader must also interleave mid-removal during bulk subtree removal.
    let gone: HashSet<PathBuf> = [root.join("sub")].into_iter().collect();
    let mut removed_count = 0usize;
    let observed = observe_after_first_slice(&shared, || {
        removed_count = shared.remove_trees(&gone).len();
    });
    assert_eq!(removed_count, TOTAL);
    assert!(
        observed > 0 && observed < TOTAL,
        "expected queued reader to interleave mid-remove_trees, observed file_count={observed}/{TOTAL}"
    );
    assert_eq!(shared.data.read().file_count, 0);
}

#[test]
fn insert_chunked_handles_symbol_capped_and_oversized_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let shared = shared(&root);
    let make_syms = |count: usize, prefix: &str| -> Vec<StoredSymbol> {
        (0..count)
            .map(|i| StoredSymbol {
                name: format!("{prefix}_{i}"),
                kind: ide_core::SymbolKind::Function,
                container: None,
                range: ide_core::Range::default(),
                definition: true,
                bases: Vec::new(),
            })
            .collect()
    };
    let mut inserts = Vec::new();
    // One oversized file (> WRITE_SLICE_SYMBOLS) plus several large files (< WRITE_SLICE_FILES).
    for (idx, count) in [(0, WRITE_SLICE_SYMBOLS + 500), (1, 1_500), (2, 1_500), (3, 1_500)] {
        let rel = format!("big_{idx}.rs");
        let rec = FileRecord {
            mtime: 1,
            size: 100,
            hash: [idx as u8; 32],
            symbols: make_syms(count, &format!("f{idx}")),
            ignored: false,
        };
        inserts.push(NewFile::new(root.join(&rel), rel, rec));
    }
    shared.insert_chunked(inserts);
    let d = shared.data.read();
    assert_eq!(d.file_count, 4);
    assert_eq!(d.symbol_count as usize, WRITE_SLICE_SYMBOLS + 500 + 4_500);
}

#[test]
fn metadata_refresh_persists_records_with_symbols_off_write_lock() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = dunce::canonicalize(root).unwrap();
    let file = root.join("lib.rs");
    std::fs::write(&file, "pub fn alpha() {}\npub fn beta() {}\n").unwrap();
    let cache = dir.path().join("cache");
    {
        let mut idx = shared(&root);
        idx.store = Some(Store::open(&cache, &root, "refresh-test").unwrap());
        idx.scan(None, &[], None, SystemTime::now() + Duration::from_secs(2)).unwrap();
        let bumped = SystemTime::now() + Duration::from_secs(60);
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(bumped).unwrap();
        let counts = idx.scan(None, &[], None, SystemTime::now() + Duration::from_secs(2)).unwrap();
        assert_eq!(counts.outcomes.hash_reused, 1);
        assert_eq!(counts.outcomes.symbol_extractions, 0);
    }
    // Drop the snapshot so reopening must hydrate from redb (verifying the read-side
    // `d.record` + `puts` path actually persisted the refreshed mtime and symbols).
    let mut reopened = shared(&root);
    let store = Store::open(&cache, &root, "refresh-test").unwrap();
    store.remove_snapshot();
    let records = store.load().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].1.symbols.len(), 2);
    reopened.store = Some(store);
    let found = reopened.walk_roots(None);
    reopened.load_persisted(&found);
    let counts = reopened.scan(None, &[], Some(found), SystemTime::now() + Duration::from_secs(2)).unwrap();
    assert_eq!((counts.discovered, counts.metadata_reused, counts.scheduled), (1, 1, 0));
    assert_eq!(reopened.data.read().symbol_count, 2);
}

#[test]
fn bulk_removal_and_shrink_compact_symbols_off_write_lock() {
    const TOTAL: usize = 600;
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let shared = shared(&root);
    let syms: Vec<StoredSymbol> = (0..12)
        .map(|j| StoredSymbol {
            name: format!("sym_{j}"),
            kind: ide_core::SymbolKind::Function,
            container: None,
            range: ide_core::Range::default(),
            definition: true,
            bases: Vec::new(),
        })
        .collect();
    let inserts: Vec<(NewFile, Vec<StoredSymbol>)> = (0..TOTAL)
        .map(|i| {
            let rel = if i < 450 { format!("drop/f_{i}.rs") } else { format!("keep/f_{i}.rs") };
            let rec = FileRecord { mtime: 1, size: 64, hash: [i as u8; 32], symbols: syms.clone(), ignored: false };
            NewFile::new(root.join(&rel), rel, rec)
        })
        .collect();
    shared.insert_chunked(inserts);
    // Remove 75% (>50% threshold with >4096 dead symbol rows): deferred off-lock compaction runs once.
    let gone: HashSet<PathBuf> = [root.join("drop")].into_iter().collect();
    assert_eq!(shared.remove_trees(&gone).len(), 450);
    assert_eq!(shared.data.read().file_count, 150);
    assert_eq!(shared.data.read().symbol_count, 150 * 12);
    // Delete another 10 files (below 50% threshold) and verify `shrink_data` compacts remaining dead rows.
    let extra: Vec<PathBuf> = (450..460).map(|i| root.join(format!("keep/f_{i}.rs"))).collect();
    shared.remove_paths_chunked(&extra);
    shared.shrink_data();
    let d = shared.data.read();
    assert_eq!(d.file_count, 140);
    assert_eq!(d.symbol_count, 140 * 12);
    assert!(!d.syms_need_compact(false), "shrink_data must leave zero dead symbol rows");
}
