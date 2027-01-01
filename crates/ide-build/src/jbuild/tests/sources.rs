//! Finding sources, through links too.

use super::write;
#[cfg(unix)]
use super::{APP_POM, Fixture, sources_of};
#[cfg(unix)]
use crate::jbuild::Target;
use crate::jbuild::model::{CompilerConfig, SourceSet};
use crate::jbuild::options::{compile_source, resolve_generated};
#[cfg(unix)]
use crate::jbuild::outputs::MAVEN_RESOURCES;
use crate::jbuild::sources::java_sources;
use ide_core::CancellationToken;
#[cfg(unix)]
use ide_core::Severity;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(unix)]
#[test]
fn java_sources_follow_directory_links_and_keep_the_linked_spelling() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("app/src/main/java");
    write(&root, "a/A.java", "package a;\nclass A {}\n");
    write(&base, "shared/b/B.java", "package b;\npublic class B {}\n");
    write(&base, "shared/b/c/C.java", "package b.c;\npublic class C {}\n");
    symlink(base.join("shared/b"), root.join("b")).unwrap();
    // A link to a file was already listed; it stays listed.
    write(&base, "shared/D.java", "package d;\npublic class D {}\n");
    fs::create_dir_all(root.join("d")).unwrap();
    symlink(base.join("shared/D.java"), root.join("d/D.java")).unwrap();
    // A broken link is skipped.
    symlink(base.join("missing"), root.join("gone")).unwrap();
    // javac and the debugger get the path the user opened, not the link's target.
    assert_eq!(
        sources_of(&root),
        [root.join("a/A.java"), root.join("b/B.java"), root.join("b/c/C.java"), root.join("d/D.java")]
    );
}

#[cfg(unix)]
#[test]
fn java_sources_stop_at_link_cycles() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("src");
    write(&root, "a/A.java", "package a;\nclass A {}\n");
    write(&base, "shared/b/B.java", "package b;\npublic class B {}\n");
    symlink(&root, root.join("a/up")).unwrap();
    symlink(".", root.join("a/here")).unwrap();
    symlink(base.join("shared/b"), root.join("b")).unwrap();
    symlink(base.join("shared"), base.join("shared/b/back")).unwrap();
    assert_eq!(sources_of(&root), [root.join("a/A.java"), root.join("b/B.java")]);
}

#[cfg(unix)]
#[test]
fn java_sources_follow_links_that_share_a_folder() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    write(&base, "shared/s/S.java", "package s;\npublic class S {}\n");
    let shared = base.join("shared/s");
    // Each module links the same folder into its own sources: every one of them compiles it.
    let (one, two) = (base.join("one/src"), base.join("two/src"));
    for root in [&one, &two] {
        fs::create_dir_all(root).unwrap();
        symlink(&shared, root.join("s")).unwrap();
    }
    assert_eq!(sources_of(&one), [one.join("s/S.java")]);
    assert_eq!(sources_of(&two), [two.join("s/S.java")]);
    // Within one source set a file reached through two links is listed once, real entries before links, then by name.
    let three = base.join("three/src");
    fs::create_dir_all(three.join("x")).unwrap();
    symlink(&shared, three.join("s")).unwrap();
    symlink(&shared, three.join("x/s")).unwrap();
    assert_eq!(sources_of(&three), [three.join("x/s/S.java")]);
}

#[cfg(unix)]
#[test]
fn java_sources_list_a_file_reached_through_two_paths_once() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("src");
    write(&root, "p/C.java", "package p;\npublic class C {}\n");
    symlink(root.join("p"), root.join("alias")).unwrap();
    symlink(root.join("p/C.java"), root.join("C.java")).unwrap();
    // The real folder comes before the links to it.
    assert_eq!(sources_of(&root), [root.join("p/C.java")]);
}

#[test]
fn java_sources_match_each_nested_root_against_its_own_paths() {
    // Without links the listing is what it was before links were followed: a file the outer
    // root's relative path excludes is still listed through the inner root.
    let tmp = tempfile::tempdir().unwrap();
    let outer = dunce::canonicalize(tmp.path()).unwrap();
    let inner = outer.join("inner");
    write(&outer, "inner/X.java", "class X {}\n");
    write(&outer, "Y.java", "class Y {}\n");
    let set = SourceSet {
        source_roots: vec![outer.clone(), inner.clone()],
        compiler: Some(CompilerConfig { excludes: vec!["inner/**".into()], ..Default::default() }),
        ..Default::default()
    };
    assert_eq!(java_sources(&set, &CancellationToken::new()).unwrap(), [outer.join("Y.java"), inner.join("X.java")]);
}

#[test]
fn java_sources_find_a_file_deep_in_plain_folders() {
    // Iterative walk with one folder open at a time: avoids exhausting file descriptors under
    // macOS's default limit of 256 and avoids overflowing Windows' 1-2 MB thread stack in deep
    // trees. Target 3000 levels on Windows (long paths up to 32,767 chars); on Unix, cap to the
    // deepest path that fits under PATH_MAX (1024 bytes on macOS, 4096 bytes on Linux).
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let max_path_bytes: Option<usize> = if cfg!(target_os = "macos") {
        Some(1020)
    } else if cfg!(unix) {
        Some(4090)
    } else {
        None
    };
    let target_depth = 3000;
    let depth = match max_path_bytes {
        Some(limit) => target_depth.min(limit.saturating_sub(root.as_os_str().len() + "/C.java".len()) / 2),
        None => target_depth,
    };
    assert!(depth >= 300, "temp root too long for deep folder test: {}", root.display());

    let mut dir = root.clone();
    for _ in 0..depth {
        dir.push("d");
        fs::create_dir(&dir).unwrap();
    }
    let file = dir.join("C.java");
    fs::write(&file, "class C {}\n").unwrap();

    let set = SourceSet { source_roots: vec![root], ..Default::default() };
    let found = java_sources(&set, &CancellationToken::new()).unwrap();

    // Remove iteratively so deep trees don't rely on recursive directory removal.
    fs::remove_file(&file).unwrap();
    for _ in 0..depth {
        fs::remove_dir(&dir).unwrap();
        dir.pop();
    }
    assert_eq!(found, [file]);
}

#[cfg(unix)]
#[test]
fn compiles_the_other_spelling_when_the_kept_link_goes() {
    use std::os::unix::fs::symlink;
    let Some(f) = Fixture::new(&[
        ("app/src/main/java/a/A.java", "package a;\nclass A { p.C c; }\n"),
        ("shared/p/C.java", "package p;\npublic class C {}\n"),
    ]) else {
        return;
    };
    let java = f.root.join("app/src/main/java");
    symlink(f.root.join("shared/p"), java.join("p")).unwrap();
    symlink(f.root.join("shared/p"), java.join("z")).unwrap();
    f.steps_of_launch();
    let class = f.out("t.app/classes/p/C.class");
    assert!(class.is_file());

    // The class keeps its source through the link that is left.
    fs::remove_file(java.join("p")).unwrap();
    let steps = f.steps_of_launch();
    assert!(class.is_file(), "C.class is gone after {steps:?}");
    assert!(f.steps_of_launch().is_empty());
}

#[cfg(unix)]
#[test]
fn builds_and_recompiles_sources_under_a_linked_folder() {
    let Some(f) = Fixture::new(&[
        ("app/src/main/java/a/A.java", "package a;\nclass A { int a() { return new b.B().b(); } }\n"),
        ("shared/b/B.java", "package b;\npublic class B { public int b() { return 1; } }\n"),
    ]) else {
        return;
    };
    std::os::unix::fs::symlink(f.root.join("shared/b"), f.root.join("app/src/main/java/b")).unwrap();
    let steps = f.steps_of_launch();
    assert!(steps.contains(&"javac app (main, 2 files)".to_owned()), "{steps:?}");
    assert!(f.steps_of_launch().is_empty());

    // An edit behind the link is seen through it.
    f.write("shared/b/B.java", "package b;\npublic class B { public int b() { return 2; } }\n");
    assert_eq!(f.steps_of_launch(), ["javac app (main, 1 of 2 files)"]);

    // Errors name the file as it sits under the source root.
    f.write("shared/b/B.java", "package b;\npublic class B { public int b() { return \"\"; } }\n");
    let failed = f.launch(false);
    let error = failed.messages.iter().find(|m| m.severity == Severity::Error).expect("an error");
    assert_eq!(
        error.path.as_deref(),
        Some(f.root.join("app/src/main/java/b/B.java").as_path()),
        "{:?}",
        failed.messages
    );
}

#[cfg(unix)]
#[test]
fn resources_under_a_linked_folder_are_copied_refreshed_and_pruned() {
    let Some(f) =
        Fixture::new(&[("app/src/main/java/a/A.java", "package a;\npublic class A {}\n"), ("shared/r/x.txt", "one\n")])
    else {
        return;
    };
    fs::create_dir_all(f.root.join("app/src/main/resources")).unwrap();
    std::os::unix::fs::symlink(f.root.join("shared/r"), f.root.join("app/src/main/resources/r")).unwrap();
    assert_eq!(f.launch(false).failure, None);
    assert_eq!(fs::read_to_string(f.out("t.app/classes/r/x.txt")).unwrap(), "one\n");

    // An edit behind the link reaches the copy the launch reads.
    f.write("shared/r/x.txt", "two\n");
    let steps = f.steps_of_launch();
    assert!(steps.iter().any(|s| s.contains(MAVEN_RESOURCES)), "{steps:?}");
    assert_eq!(fs::read_to_string(f.out("t.app/classes/r/x.txt")).unwrap(), "two\n");

    // So does a file deleted behind it.
    fs::remove_file(f.root.join("shared/r/x.txt")).unwrap();
    f.steps_of_launch();
    assert!(!f.out("t.app/classes/r/x.txt").exists(), "the removed resource stays on the classpath");
}

#[cfg(unix)]
#[test]
fn java_sources_keep_a_valid_link_when_an_earlier_alias_is_excluded() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("src/main/java");
    write(&base, "shared/one/p/C.java", "package p;\npublic class C {}\n");
    fs::create_dir_all(&root).unwrap();
    symlink(base.join("shared/one"), root.join("a")).unwrap();
    symlink(base.join("shared/one"), root.join("z")).unwrap();
    let set = SourceSet {
        source_roots: vec![root.clone()],
        compiler: Some(CompilerConfig { excludes: vec!["a/**".into()], ..Default::default() }),
        ..Default::default()
    };
    assert_eq!(java_sources(&set, &CancellationToken::new()).unwrap(), [root.join("z/p/C.java")]);
}

#[cfg(unix)]
#[test]
fn excluded_link_alias_does_not_drop_compiled_classes() {
    use std::os::unix::fs::symlink;
    let pom = APP_POM.replace(
        "</build>",
        concat!(
            "<plugins><plugin><artifactId>maven-compiler-plugin</artifactId>",
            "<configuration><excludes><exclude>a/**</exclude></excludes></configuration>",
            "</plugin></plugins></build>",
        ),
    );
    let Some(f) = Fixture::new(&[("app/pom.xml", &pom), ("shared/one/p/C.java", "package p;\npublic class C {}\n")])
    else {
        return;
    };
    let java = f.root.join("app/src/main/java");
    fs::create_dir_all(&java).unwrap();
    symlink(f.root.join("shared/one"), java.join("z")).unwrap();
    f.steps_of_launch();
    let class = f.out("t.app/classes/p/C.class");
    assert!(class.is_file());

    // Adding an excluded link to the same folder must not hide the surviving link or delete its class.
    symlink(f.root.join("shared/one"), java.join("a")).unwrap();
    let steps = f.steps_of_launch();
    assert!(class.is_file(), "C.class is gone after {steps:?}");
    assert!(steps.is_empty(), "{steps:?}");
}

#[cfg(unix)]
#[test]
fn java_sources_prefer_a_plain_path_over_an_earlier_linked_alias() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("src/main/java");
    write(&root, "p/C.java", "package p;\npublic class C {}\n");
    fs::create_dir_all(root.join("a")).unwrap();
    symlink(root.join("p"), root.join("a/link")).unwrap();
    assert_eq!(sources_of(&root), [root.join("p/C.java")]);
}

#[cfg(unix)]
#[test]
fn recompiles_a_single_file_through_either_the_plain_or_linked_spelling() {
    use std::os::unix::fs::symlink;
    let Some(f) = Fixture::new(&[("app/src/main/java/p/C.java", "package p;\npublic class C {}\n")]) else {
        return;
    };
    f.steps_of_launch();
    let java = f.root.join("app/src/main/java");
    assert!(f.out("t.app/classes/p/C.class").is_file());

    // Adding a link under an earlier directory keeps the plain spelling and still lets Recompile
    // hit through either spelling.
    fs::create_dir_all(java.join("a")).unwrap();
    symlink(java.join("p"), java.join("a/link")).unwrap();
    let second = f.steps_of_launch();

    f.steps();
    assert_eq!(f.build(Target::File(&java.join("p/C.java"))).failure, None);
    assert_eq!(f.steps(), ["javac app (main, 1 file)"]);

    f.steps();
    assert_eq!(f.build(Target::File(&java.join("a/link/C.java"))).failure, None);
    assert_eq!(f.steps(), ["javac app (main, 1 file)"]);

    assert!(second.is_empty(), "{second:?}");
}

#[test]
fn generated_sources_compile_their_originating_source() {
    let root = PathBuf::from("/p");
    let mut sources = BTreeMap::new();
    sources.insert(root.join("A.java"), (1, 2));
    let mut origins = BTreeMap::new();
    origins.insert(root.join("gen/AImpl.java"), root.join("A.java"));
    assert_eq!(compile_source(root.join("gen/AImpl.java"), &origins, &sources), Some(root.join("A.java")));
    // A processor's output may be another processor's input.
    origins.insert(root.join("gen/B.java"), root.join("gen/AImpl.java"));
    assert_eq!(compile_source(root.join("gen/B.java"), &origins, &sources), Some(root.join("A.java")));
    assert_eq!(compile_source(root.join("gen/C.java"), &origins, &sources), None);
}

#[test]
fn a_generated_source_without_a_known_origin_is_unattributed() {
    let root = PathBuf::from("/p");
    let mut origins = BTreeMap::new();
    origins.insert(root.join("gen/AImpl.java"), root.join("A.java"));
    let known = |path: &Path| (path == root.join("A.java").as_path()).then(|| path.to_path_buf());
    assert_eq!(resolve_generated(&root.join("gen/AImpl.java"), &origins, &known), Some(root.join("A.java")));
    assert_eq!(resolve_generated(&root.join("gen/Orphan.java"), &origins, &known), None);
}
