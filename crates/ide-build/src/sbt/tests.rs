use super::*;

fn ids(text: &str) -> Vec<(String, String, bool)> {
    projects(text, "shop").into_iter().map(|p| (p.id, p.dir, p.root)).collect()
}

#[test]
fn single_project_builds_have_an_implicit_root() {
    assert_eq!(ids("ThisBuild / scalaVersion := \"3.3.4\"\nname := \"shop\"\n"), [("shop".into(), "".into(), true)]);
}

#[test]
fn declared_projects_and_their_folders() {
    let text = r#"
// lazy val commented = project
lazy val root = (project in file("."))
  .aggregate(core, `web-app`, util)
  .settings(name := "shop")

lazy val core = project
lazy val `web-app` = (project in file("modules/web")).dependsOn(core)
lazy val util = project.in(file("libs/util/"))
lazy val legacy = Project("legacy", file("old"))
/* lazy val hidden = project */
val description = "lazy val fake = project"
lazy val projectSettings = Seq(scalacOptions += "-deprecation")
"#;
    assert_eq!(
        ids(text),
        [
            ("root".into(), "".into(), true),
            ("core".into(), "core".into(), false),
            ("web-app".into(), "modules/web".into(), false),
            ("util".into(), "libs/util".into(), false),
            ("legacy".into(), "old".into(), false),
        ]
    );
}

#[test]
fn a_root_declared_last_is_listed_first() {
    let text = "lazy val api = project\nlazy val all = (project in file(\".\")).aggregate(api)\n";
    assert_eq!(ids(text), [("all".into(), "".into(), true), ("api".into(), "api".into(), false)]);
}

#[test]
fn builds_are_found_with_their_launcher_and_version() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("svc/project")).unwrap();
    std::fs::create_dir_all(root.join("svc/core")).unwrap();
    std::fs::write(root.join("svc/build.sbt"), "lazy val core = project\n").unwrap();
    // A project's own build.sbt is part of the outer build.
    std::fs::write(root.join("svc/core/build.sbt"), "libraryDependencies += \"a\" % \"b\" % \"1\"\n").unwrap();
    std::fs::write(root.join("svc/project/build.properties"), "sbt.version = 1.10.7\n").unwrap();
    let builds = load(root);
    assert_eq!(builds.len(), 1);
    let b = &builds[0];
    assert_eq!((b.dir.as_str(), b.command.as_str(), b.version.as_deref()), ("svc", "sbt", Some("1.10.7")));
    assert_eq!(b.projects.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["svc", "core"]);
}

#[test]
fn linked_builds_come_from_the_settings_and_their_folders_are_validated() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for dir in ["a", "b"] {
        std::fs::create_dir(root.join(dir)).unwrap();
        std::fs::write(root.join(dir).join("build.sbt"), "").unwrap();
    }
    assert_eq!(load_linked(root, &Default::default()).iter().map(|b| b.dir.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    let settings = ide_core::settings::SbtSettings {
        linked_projects: Some(vec!["b".into(), "./b".into(), "a".into()]),
        ..Default::default()
    };
    assert_eq!(load_linked(root, &settings).iter().map(|b| b.dir.as_str()).collect::<Vec<_>>(), ["b", "a"]);
    let unlinked = ide_core::settings::SbtSettings { linked_projects: Some(vec![]), ..Default::default() };
    assert!(load_linked(root, &unlinked).is_empty());
    assert!(normalize_linked_projects(root, &["missing".into()]).is_err());
    let err = normalize_linked_projects(root, &["".into()]).unwrap_err();
    assert!(err.message.contains("No sbt build"), "{}", err.message);
}

#[test]
fn a_linked_build_outside_the_root_keeps_its_absolute_dir() {
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let root = base.join("workspace");
    let outside = base.join("elsewhere");
    for dir in [&root, &outside] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("build.sbt"), "").unwrap();
    }
    std::fs::create_dir_all(root.join("svc")).unwrap();
    std::fs::write(root.join("svc/build.sbt"), "").unwrap();
    let saved = normalize_linked_projects(&root, &["svc".into(), "../elsewhere".into()]).unwrap();
    let outside_key = outside.to_string_lossy().replace('\\', "/");
    assert_eq!(saved, ["svc".to_owned(), outside_key.clone()]);
    let settings = ide_core::settings::SbtSettings { linked_projects: Some(saved), ..Default::default() };
    let builds = load_linked(&root, &settings);
    let dirs: Vec<&str> = builds.iter().map(|b| b.dir.as_str()).collect();
    assert!(dirs.contains(&"svc"), "{dirs:?}");
    assert!(dirs.contains(&outside_key.as_str()), "{dirs:?}");
    // Every loaded build resolves back to its own build.sbt.
    for b in &builds {
        assert!(root.join(&b.dir).join("build.sbt").is_file(), "{}", b.dir);
    }
}

#[test]
fn a_path_from_the_ui_finds_the_saved_link() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    let external = temp.path().join("external");
    for dir in [root.join("a"), external.clone()] {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("build.sbt"), "").unwrap();
    }
    let native = |p: &Path| p.to_string_lossy().into_owned();
    // Saved by linking; unlinking may send a native, absolute or non-canonical spelling.
    for (dir, sent) in [
        ("a", native(&root.join("a"))),
        ("a", "a".to_owned()),
        ("a", native(&root.join("a").join("..").join("a"))),
        ("../external", native(&external)),
    ] {
        let saved = normalize_linked_projects(&root, &[dir.into()]).unwrap();
        assert_eq!(linked_project_key(&root, &sent), saved[0], "{sent}");
    }
    // A folder deleted since it was linked still matches its saved entry.
    assert_eq!(linked_project_key(&root, r"gone\build"), "gone/build");
}

#[test]
fn reported_projects_parse_from_marker_lines_only() {
    let output = "[info] welcome to sbt 1.10.7\n\
            @openidea-model\t{\"id\":\"core\",\"base\":\"/p/core\",\"mainSrc\":[\"/p/core/src/main/scala\"],\"target\":\"/p/core/target\"}\n\
            [warn] noisy line\n\
            @openidea-model\t{not json\n\
            @openidea-model\t{\"id\":\"web\",\"base\":\"/p/web\"}\n";
    let projects = parse_reported_projects(output);
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0].id, "core");
    assert_eq!(projects[0].main_src, ["/p/core/src/main/scala"]);
    assert_eq!(projects[0].target.as_deref(), Some("/p/core/target"));
    assert_eq!(projects[1].id, "web");
    assert!(projects[1].main_src.is_empty());
    assert_eq!(projects[1].target, None);
}

#[test]
fn reported_dependencies_parse_from_marker_lines_only() {
    let output = "[info] welcome to sbt 1.10.7\n\
            @openidea-deps\t{\"id\":\"core\",\"dependencies\":[{\"group\":\"org.scala-lang\",\"name\":\"scala-library\",\"version\":\"2.13.16\"}]}\n\
            [warn] noisy line\n\
            @openidea-deps\t{not json\n\
            @openidea-deps\t{\"id\":\"web\"}\n";
    let deps = parse_reported_sbt_dependencies(output);
    assert_eq!(deps.len(), 2);
    assert_eq!(deps[0].id, "core");
    assert_eq!(deps[0].dependencies[0].group, "org.scala-lang");
    assert_eq!(deps[0].dependencies[0].name, "scala-library");
    assert_eq!(deps[0].dependencies[0].version, "2.13.16");
    assert_eq!(deps[1].id, "web");
    assert!(deps[1].dependencies.is_empty());
}

#[test]
fn external_dependencies_drop_the_builds_own_modules() {
    let dep = |group: &str, name: &str, version: &str| SbtDependency {
        group: group.into(),
        name: name.into(),
        version: version.into(),
    };
    let projects = [
        ReportedSbtProject {
            id: "core".into(),
            org: "com.acme".into(),
            version: "1.0".into(),
            base: "/p/core".into(),
            ..Default::default()
        },
        ReportedSbtProject {
            id: "bench".into(),
            org: "bench".into(),
            version: "1.0".into(),
            base: "/p/b".into(),
            ..Default::default()
        },
    ];
    let deps = [ReportedSbtDependencies {
        id: "bench".into(),
        dependencies: vec![
            // Kept: an external library, and one whose name ends in a Scala suffix but is
            // not a module of this build.
            dep("org.scala-lang", "scala-library", "2.13.16"),
            dep("org.example", "scala-xml_2.13", "2.3.0"),
            // Dropped: the `dependsOn` sibling, reported with core's org, id and version.
            dep("com.acme", "core_2.13", "1.0"),
        ],
    }];
    let out = external_dependencies(&deps, &projects);
    let names: Vec<&str> = out[0].dependencies.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["scala-library", "scala-xml_2.13"]);
}

#[test]
fn the_scala_version_suffix_is_stripped_only_from_numeric_endings() {
    assert_eq!(strip_scala_suffix("core_2.13"), "core");
    assert_eq!(strip_scala_suffix("core_2.13.5"), "core");
    assert_eq!(strip_scala_suffix("java-diff-utils"), "java-diff-utils");
    assert_eq!(strip_scala_suffix("core_"), "core_");
    assert_eq!(strip_scala_suffix("core_x2"), "core_x2");
}

#[test]
fn reported_source_roots_map_roles_and_exclude_targets() {
    use crate::gradle::ReportedRoot as R;
    let projects = parse_reported_projects(
        "@openidea-model\t{\"id\":\"core\",\"base\":\"/p/core\",\"mainSrc\":[\"/p/core/src/main/scala\"],\"testSrc\":[\"/p/core/src/test/scala\"],\"mainRes\":[\"/p/core/src/main/resources\"],\"testRes\":[\"/p/core/src/test/resources\"],\"target\":\"/p/core/target\"}\n",
    );
    assert_eq!(
        reported_source_roots(&projects),
        [
            (Path::new("/p/core/src/main/scala").into(), R::Source, Path::new("/p/core").into()),
            (Path::new("/p/core/src/test/scala").into(), R::Test, Path::new("/p/core").into()),
            (Path::new("/p/core/src/main/resources").into(), R::Resources, Path::new("/p/core").into()),
            (Path::new("/p/core/src/test/resources").into(), R::TestResources, Path::new("/p/core").into()),
            (Path::new("/p/core/target").into(), R::Excluded, Path::new("/p/core").into()),
        ]
    );
    // A folder shared by two projects keeps the first project's ownership.
    let shared = parse_reported_projects(
        "@openidea-model\t{\"id\":\"a\",\"base\":\"/p/a\",\"mainSrc\":[\"/p/shared\"]}\n\
             @openidea-model\t{\"id\":\"b\",\"base\":\"/p/b\",\"testSrc\":[\"/p/shared\"]}\n",
    );
    let roots = reported_source_roots(&shared);
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].1, R::Source);
    assert_eq!(roots[0].2, Path::new("/p/a"));
}
