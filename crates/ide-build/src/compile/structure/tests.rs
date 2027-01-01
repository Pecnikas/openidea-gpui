use super::*;

use crate::compile::runner::run;
use ide_core::settings::{FacetConfig, ModuleDependency, ProjectLibrary};
use ide_core::{CancellationToken, Severity};

use std::path::{Path, PathBuf};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn archive_reuse_checks_copied_bytes_and_the_archive() {
    use std::io::Read;
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("input.txt");
    let staged = tmp.path().join("staging/input.txt");
    let output = tmp.path().join("output.war");
    let cancel = CancellationToken::new();
    let action = Action::Archive {
        from: staged.parent().unwrap().to_path_buf(),
        to: output.clone(),
        manifest: None,
        extract: Vec::new(),
        stamp: Some(tmp.path().join("archive.stamp")),
    };
    let archived = || {
        let mut zip = zip::ZipArchive::new(fs::File::open(&output).unwrap()).unwrap();
        let mut text = String::new();
        zip.by_name("input.txt").unwrap().read_to_string(&mut text).unwrap();
        text
    };
    write(&source, "old");
    assert!(copy_file_if_changed(&source, &staged).unwrap());
    action.run(&cancel).unwrap();
    assert_eq!(archived(), "old");

    let modified = fs::metadata(&source).unwrap().modified().unwrap();
    write(&source, "new");
    fs::File::options().write(true).open(&source).unwrap().set_modified(modified).unwrap();
    assert!(copy_file_if_changed(&source, &staged).unwrap());
    action.run(&cancel).unwrap();
    assert_eq!(archived(), "new");

    write(&output, "replaced externally");
    action.run(&cancel).unwrap();
    assert_eq!(archived(), "new");
    assert!(action.run(&cancel).unwrap().ends_with("is up to date"));
}

#[test]
fn reads_language_levels() {
    assert_eq!(language_release("17"), Some(17));
    assert_eq!(language_release("1.8"), Some(8));
    assert_eq!(language_release("JDK_11"), Some(11));
    assert_eq!(language_release(""), None);
}

#[test]
fn plans_javac_over_source_roots_with_libraries_and_web_lib() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("shop");
    write(&root.join("src/com/a/A.java"), "package com.a; class A {}");
    write(&root.join("src/com/a/app.properties"), "x=1");
    write(&root.join("test/com/a/ATest.java"), "package com.a; class ATest {}");
    write(&root.join("WebRoot/WEB-INF/web.xml"), "<web-app/>");
    write(&root.join("WebRoot/WEB-INF/lib/x.jar"), "");
    let ps = ProjectStructureSettings {
        libraries: vec![
            ProjectLibrary { name: "tools".into(), classes: vec!["lib/*.jar".into()], ..Default::default() },
            ProjectLibrary {
                name: "junit".into(),
                classes: vec!["junit.jar".into()],
                scope: DependencyScope::Test,
                ..Default::default()
            },
        ],
        facets: vec![FacetConfig {
            kind: "web".into(),
            module: ".".into(),
            descriptor: "WebRoot/WEB-INF/web.xml".into(),
            web_root: String::new(),
        }],
        ..Default::default()
    };
    let roots =
        StructureRoots { sources: vec![root.join("src")], tests: vec![root.join("test")], ..Default::default() };
    let jdk = StructureJdk { home: PathBuf::from("/jdk"), major: 21 };
    let plan = structure_plan(&root, &ps, &roots, Some(&jdk), "17", BuildKind::Rebuild, &tmp.path().join("cache"))
        .unwrap()
        .unwrap();
    assert_eq!(plan.system, BuildSystem::Javac);
    let shown: Vec<String> = plan.steps.iter().map(BuildStep::display).collect();
    assert_eq!(shown[0], "Clean out/production/shop, out/test/shop");
    let javac = &plan.steps[1];
    let cp = |s: &BuildStep| s.args[s.args.iter().position(|a| a == "-cp").unwrap() + 1].clone();
    let sep = if cfg!(windows) { ";" } else { ":" };
    let main_cp = cp(javac);
    let entries: Vec<&str> = main_cp.split(sep).collect();
    assert_eq!(entries.len(), 2, "{main_cp}");
    assert!(Path::new(entries[0]).ends_with("lib/*"));
    assert!(Path::new(entries[1]).ends_with("WEB-INF/lib/*"));
    assert!(javac.args.windows(2).any(|w| w == ["--release", "17"]));
    let args = fs::read_to_string(tmp.path().join("cache/javac/production.args")).unwrap();
    assert!(args.contains("A.java") && !args.contains("ATest.java"));
    assert_eq!(shown[2], "Copy resources to out/production/shop");
    let test = &plan.steps[3];
    let test_cp = cp(test);
    assert_eq!(Path::new(test_cp.split(sep).next().unwrap()), root.join("out/production/shop"));
    assert!(test_cp.contains("junit.jar"));
}

#[test]
fn jdk_23_re_enables_annotation_processing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    write(&root.join("src/A.java"), "class A {}");
    let roots = StructureRoots { sources: vec![root.join("src")], ..Default::default() };
    let plan = |major: u32| {
        let jdk = StructureJdk { home: PathBuf::from("/jdk"), major };
        structure_plan(
            &root,
            &ProjectStructureSettings::default(),
            &roots,
            Some(&jdk),
            "21",
            BuildKind::Build,
            &tmp.path().join("cache"),
        )
        .unwrap()
        .unwrap()
    };
    // JDK 23+ disables implicit annotation processing; without `-proc:full` Lombok on the
    // classpath never runs, and a build before launch fails on generated members (#13939).
    assert!(plan(23).steps[0].args.contains(&"-proc:full".to_owned()));
    assert!(!plan(21).steps[0].args.contains(&"-proc:full".to_owned()));
    // The resident-server path builds its options through the same rule.
    let options =
        |major: u32| structure_javac_options(&root.join("out"), &[], &root.join("gen"), None, major, "UTF-8", &[]);
    assert!(options(23).contains(&"-proc:full".to_owned()));
    assert!(!options(21).contains(&"-proc:full".to_owned()));
}

#[test]
fn a_module_dependency_gives_its_library_a_scope_and_jdk_8_gets_source_and_target() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    write(&root.join("src/A.java"), "class A {}");
    let mut ps = ProjectStructureSettings {
        libraries: vec![ProjectLibrary {
            name: "junit".into(),
            classes: vec!["junit.jar".into()],
            ..Default::default()
        }],
        compiler_output: "build/classes".into(),
        ..Default::default()
    };
    ps.modules.insert(
        ".".into(),
        ModuleStructureSettings {
            language_level: "1.8".into(),
            dependencies: vec![ModuleDependency {
                kind: "library".into(),
                target: "junit".into(),
                scope: DependencyScope::Test,
                exported: false,
            }],
            ..Default::default()
        },
    );
    let roots = StructureRoots { sources: vec![root.join("src")], ..Default::default() };
    let jdk = StructureJdk { home: PathBuf::from("/jdk8"), major: 8 };
    let plan =
        structure_plan(&root, &ps, &roots, Some(&jdk), "21", BuildKind::Build, &tmp.path().join("c")).unwrap().unwrap();
    let javac = &plan.steps[0];
    assert!(javac.args.windows(2).any(|w| w == ["-encoding", "UTF-8"]), "{:?}", javac.args);
    let gbk = StructureRoots { encoding: Some("GBK".into()), ..roots.clone() };
    let plan =
        structure_plan(&root, &ps, &gbk, Some(&jdk), "21", BuildKind::Build, &tmp.path().join("c")).unwrap().unwrap();
    assert!(plan.steps[0].args.windows(2).any(|w| w == ["-encoding", "GBK"]), "{:?}", plan.steps[0].args);
    let extra =
        StructureRoots { javac_options: vec!["-Xlint:unchecked".into(), "-parameters".into()], ..roots.clone() };
    let with_extra =
        structure_plan(&root, &ps, &extra, Some(&jdk), "21", BuildKind::Build, &tmp.path().join("c")).unwrap().unwrap();
    let args = &with_extra.steps[0].args;
    assert!(args.windows(2).any(|w| w == ["-Xlint:unchecked", "-parameters"]), "{args:?}");
    assert!(args.last().is_some_and(|a| a.starts_with('@')), "the source list comes last: {args:?}");
    assert!(javac.args.windows(2).any(|w| w == ["-encoding", "UTF-8"]), "{:?}", javac.args);
    let gbk = StructureRoots { encoding: Some("GBK".into()), ..roots.clone() };
    let plan =
        structure_plan(&root, &ps, &gbk, Some(&jdk), "21", BuildKind::Build, &tmp.path().join("c")).unwrap().unwrap();
    assert!(plan.steps[0].args.windows(2).any(|w| w == ["-encoding", "GBK"]), "{:?}", plan.steps[0].args);
    assert!(!javac.args.iter().any(|a| a == "-cp"), "{:?}", javac.args);
    assert!(javac.args.windows(4).any(|w| w == ["-source", "1.8", "-target", "1.8"]));
    assert!(javac.args.windows(2).any(|w| w[0] == "-d" && Path::new(&w[1]).ends_with("build/classes/production/p")));
}

#[test]
fn rebuild_never_cleans_an_output_folder_over_the_project_or_its_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    write(&root.join("src/A.java"), "class A {}");
    let roots = StructureRoots { sources: vec![root.join("src")], ..Default::default() };
    for (main, test) in [(".", "bin"), ("src", "src/../test-out"), ("src/classes", ".."), ("", "")] {
        let mut ps = ProjectStructureSettings::default();
        ps.modules.insert(
            ".".into(),
            ModuleStructureSettings {
                compiler_output: main.into(),
                test_compiler_output: test.into(),
                ..Default::default()
            },
        );
        let plan =
            structure_plan(&root, &ps, &roots, None, "17", BuildKind::Rebuild, &tmp.path().join("c")).unwrap().unwrap();
        let clean: Vec<String> = plan.steps.iter().map(BuildStep::display).filter(|s| s.starts_with("Clean")).collect();
        let expected: &[&str] = match main {
            "." => &["Clean bin"],
            "src" => &["Clean src/../test-out"],
            "src/classes" => &[],
            _ => &["Clean out/production/p, out/test/p"],
        };
        assert_eq!(clean, expected, "{main} / {test}");
    }
}

#[test]
fn no_plan_without_java_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let roots = StructureRoots { sources: vec![tmp.path().join("src")], ..Default::default() };
    let plan =
        structure_plan(tmp.path(), &Default::default(), &roots, None, "", BuildKind::Build, &tmp.path().join("c"));
    assert!(plan.unwrap().is_none());
}

#[test]
fn copies_resources_but_not_sources_and_skips_up_to_date_files() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    write(&src.join("a/A.java"), "class A {}");
    write(&src.join("a/x.xml"), "<x/>");
    let out = tmp.path().join("out");
    let action = Action::CopyResources { from: vec![src], to: out.clone() };
    let cancel = CancellationToken::new();
    assert_eq!(action.run(&cancel).unwrap(), "1 resource file(s) copied");
    assert!(out.join("a/x.xml").is_file() && !out.join("a/A.java").exists());
    assert_eq!(action.run(&cancel).unwrap(), "0 resource file(s) copied");
    Action::Clean(vec![out.clone()]).run(&cancel).unwrap();
    assert!(!out.exists());
}

fn entries(archive: &Path) -> Vec<String> {
    let mut zip = zip::ZipArchive::new(fs::File::open(archive).unwrap()).unwrap();
    (0..zip.len()).map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned()).collect()
}

fn run_plan(plan: &BuildPlan) {
    let cancel = CancellationToken::new();
    for step in &plan.steps {
        let (action, _) =
            step.action.as_ref().expect("run_plan only supports actions; use compile::run for command steps");
        action.run(&cancel).unwrap();
    }
}

#[test]
fn lays_out_war_jar_and_exploded_artifacts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("shop");
    write(&root.join("WebRoot/index.jsp"), "hi");
    write(&root.join("WebRoot/WEB-INF/web.xml"), "<web-app/>");
    write(&root.join("WebRoot/WEB-INF/lib/inside.jar"), "");
    write(&root.join("lib/extra.jar"), "");
    let classes = root.join("out/production/shop");
    write(&classes.join("com/a/A.class"), "");
    let artifact = |name: &str, kind| ArtifactConfig {
        name: name.into(),
        kind,
        module: ".".into(),
        include_libraries: vec!["extra".into()],
        main_class: "com.a.A".into(),
        ..Default::default()
    };
    let ps = ProjectStructureSettings {
        libraries: vec![ProjectLibrary {
            name: "extra".into(),
            classes: vec!["lib/*.jar".into()],
            ..Default::default()
        }],
        facets: vec![FacetConfig {
            kind: "web".into(),
            module: ".".into(),
            descriptor: "WebRoot/WEB-INF/web.xml".into(),
            web_root: String::new(),
        }],
        artifacts: vec![
            artifact("shop:war", ArtifactKind::War),
            artifact("shop:war exploded", ArtifactKind::WarExploded),
            artifact("shop:jar", ArtifactKind::Jar),
        ],
        ..Default::default()
    };
    let cache = tmp.path().join("cache");
    for a in &ps.artifacts {
        let plan = BuildPlan {
            system: BuildSystem::Javac,
            title: String::new(),
            steps: artifact_steps(&root, &ps, a, &classes, None, &cache),
        };
        run_plan(&plan);
    }
    let war = entries(&root.join("out/artifacts/shop_war/shop.war"));
    for name in [
        "index.jsp",
        "WEB-INF/web.xml",
        "WEB-INF/lib/inside.jar",
        "WEB-INF/lib/extra.jar",
        "WEB-INF/classes/com/a/A.class",
    ] {
        assert!(war.iter().any(|e| e == name), "{name} in {war:?}");
    }
    let exploded = root.join("out/artifacts/shop_war_exploded");
    assert!(exploded.join("WEB-INF/classes/com/a/A.class").is_file());
    assert!(exploded.join("WEB-INF/lib/extra.jar").is_file());
    let jar_dir = root.join("out/artifacts/shop_jar");
    let jar = entries(&jar_dir.join("shop.jar"));
    assert_eq!(jar[..2], ["META-INF/".to_owned(), "META-INF/MANIFEST.MF".to_owned()]);
    assert!(jar.iter().any(|e| e == "com/a/A.class"));
    assert!(jar_dir.join("extra.jar").is_file());
    let mut zip = zip::ZipArchive::new(fs::File::open(jar_dir.join("shop.jar")).unwrap()).unwrap();
    let mut manifest = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("META-INF/MANIFEST.MF").unwrap(), &mut manifest).unwrap();
    assert!(manifest.contains("Main-Class: com.a.A") && manifest.contains("Class-Path: extra.jar"));
}

#[test]
fn jar_artifact_encodes_relative_library_urls() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(&root.join("lib/my #1%.jar"), "");
    write(&root.join("lib/目录/Helper.class"), "");
    let ps = ProjectStructureSettings {
        libraries: vec![ProjectLibrary {
            name: "deps".into(),
            classes: vec!["lib/my #1%.jar".into(), "lib/目录".into()],
            ..Default::default()
        }],
        ..Default::default()
    };
    let artifact = ArtifactConfig { name: "app".into(), include_libraries: vec!["deps".into()], ..Default::default() };
    let steps = artifact_steps(root, &ps, &artifact, &root.join("classes"), None, &root.join("cache"));
    let Some((Action::Archive { manifest: Some(manifest), .. }, _)) = &steps.last().unwrap().action else {
        panic!("expected a JAR manifest");
    };
    assert!(manifest.contains("Class-Path: my%20%231%25.jar %E7%9B%AE%E5%BD%95/\r\n"), "{manifest}");
}

#[test]
fn jar_artifact_wraps_long_manifest_headers_at_utf8_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let names: Vec<_> = (0..36).map(|i| format!("project-library-{i:03}.jar")).collect();
    let ps = ProjectStructureSettings {
        libraries: vec![ProjectLibrary { name: "deps".into(), classes: names.clone(), ..Default::default() }],
        ..Default::default()
    };
    let artifact = ArtifactConfig {
        name: "app".into(),
        main_class: format!("{}入口", "a".repeat(59)),
        include_libraries: vec!["deps".into()],
        ..Default::default()
    };
    let steps = artifact_steps(root, &ps, &artifact, &root.join("classes"), None, &root.join("cache"));
    let Some((Action::Archive { manifest: Some(manifest), .. }, _)) = &steps.last().unwrap().action else {
        panic!("expected a JAR manifest");
    };
    assert!(manifest.lines().all(|line| line.len() <= 72));
    let unfolded = manifest.replace("\r\n ", "");
    assert!(unfolded.contains(&format!("Main-Class: {}\r\n", artifact.main_class)));
    assert!(unfolded.contains(&format!("Class-Path: {}\r\n", names.join(" "))));
}

#[test]
fn never_lays_out_over_its_own_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let web = tmp.path().join("WebRoot");
    write(&web.join("a.jsp"), "");
    let action =
        Action::Layout { into: tmp.path().to_path_buf(), entries: vec![(web.clone(), PathBuf::new())], record: None };
    assert!(action.run(&CancellationToken::new()).is_err());
    assert!(web.join("a.jsp").is_file());
}

#[test]
fn a_chosen_output_folder_keeps_what_the_artifact_did_not_put_there() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    write(&project.join("src/A.java"), "class A {}");
    write(&project.join(".git/HEAD"), "ref: refs/heads/main");
    let libs = tmp.path().join("libs");
    write(&libs.join("a.jar"), "a");
    write(&libs.join("b.jar"), "b");
    let record = tmp.path().join("cache/artifacts/app.files");
    let layout = |names: &[&str]| Action::Layout {
        into: project.clone(),
        entries: names.iter().map(|n| (libs.join(n), PathBuf::from(n))).collect(),
        record: Some(record.clone()),
    };
    layout(&["a.jar", "b.jar"]).run(&CancellationToken::new()).unwrap();
    assert!(project.join("a.jar").is_file() && project.join("b.jar").is_file());
    // A library dropped from the artifact goes; the project's own files stay.
    layout(&["a.jar"]).run(&CancellationToken::new()).unwrap();
    assert!(project.join("a.jar").is_file() && !project.join("b.jar").exists());
    assert!(project.join("src/A.java").is_file() && project.join(".git/HEAD").is_file());
    // A damaged record never reaches outside the folder.
    write(&record, &format!("{}\n../outside.txt", project.display()));
    write(&tmp.path().join("outside.txt"), "x");
    layout(&["a.jar"]).run(&CancellationToken::new()).unwrap();
    assert!(tmp.path().join("outside.txt").is_file());
    // Nor through a folder of the output that now links elsewhere.
    #[cfg(unix)]
    {
        write(&project.join("assets/x.txt"), "laid out");
        write(&record, &format!("{}\nassets/x.txt", project.display()));
        fs::remove_dir_all(project.join("assets")).unwrap();
        std::os::unix::fs::symlink(project.join("src"), project.join("assets")).unwrap();
        write(&project.join("src/x.txt"), "source");
        layout(&["a.jar"]).run(&CancellationToken::new()).unwrap();
        assert!(project.join("src/x.txt").is_file());
    }
    // An entry's own folder that links elsewhere stops the layout instead of copying through it.
    #[cfg(unix)]
    {
        fs::remove_file(project.join("assets")).unwrap();
        std::os::unix::fs::symlink(project.join("src"), project.join("classes")).unwrap();
        write(&tmp.path().join("out/A.class"), "compiled");
        let into_link = Action::Layout {
            into: project.clone(),
            entries: vec![(tmp.path().join("out"), PathBuf::from("classes"))],
            record: Some(record.clone()),
        };
        assert!(into_link.run(&CancellationToken::new()).is_err());
        assert!(!project.join("src/A.class").exists());
        fs::remove_file(project.join("classes")).unwrap();
    }
    // Nor does one made for another output folder.
    write(&project.join("c.jar"), "mine");
    write(&record, "/elsewhere\nc.jar");
    layout(&["a.jar"]).run(&CancellationToken::new()).unwrap();
    assert!(project.join("c.jar").is_file());
}

#[test]
fn recompile_applies_project_options_after_javac_defaults() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let file = root.join("src/A.java");
    write(&file, "class A {}");
    let roots = StructureRoots {
        sources: vec![root.join("src")],
        javac_options: vec!["-proc:none".into(), "-parameters".into()],
        ..Default::default()
    };
    let jdk = StructureJdk { home: PathBuf::from("/jdk"), major: 23 };
    let plan =
        structure_compile_file_plan(root, &Default::default(), &roots, Some(&jdk), "21", &file, "UTF-8").unwrap();
    let args = &plan.steps[0].args;
    assert!(args.windows(3).any(|w| w == ["-proc:full", "-proc:none", "-parameters"]), "{args:?}");
    assert_eq!(Path::new(args.last().unwrap()), file);
}

#[test]
fn plans_single_file_javac_for_main_test_and_jdk8() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("shop");
    write(&root.join("src/com/a/Main.java"), "package com.a; class Main {}");
    write(&root.join("test/com/a/MainTest.java"), "package com.a; class MainTest {}");
    write(&root.join("out/production/shop/com/a/Helper.class"), "");
    let ps = ProjectStructureSettings {
        libraries: vec![
            ProjectLibrary { name: "core".into(), classes: vec!["lib/core.jar".into()], ..Default::default() },
            ProjectLibrary {
                name: "junit".into(),
                classes: vec!["lib/junit.jar".into()],
                scope: DependencyScope::Test,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let roots =
        StructureRoots { sources: vec![root.join("src")], tests: vec![root.join("test")], ..Default::default() };

    let jdk21 = StructureJdk { home: PathBuf::from("/jdk21"), major: 21 };
    let main_plan =
        structure_compile_file_plan(&root, &ps, &roots, Some(&jdk21), "17", &root.join("src/com/a/Main.java"), "UTF-8")
            .unwrap();
    assert_eq!(main_plan.system, BuildSystem::Javac);
    assert_eq!(main_plan.title, "Compile Main.java");
    let main_step = &main_plan.steps[0];
    let cp = &main_step.args[main_step.args.iter().position(|a| a == "-cp").unwrap() + 1];
    assert!(cp.contains("core.jar") && !cp.contains("junit.jar"), "{cp}");
    assert!(main_step.args.windows(2).any(|w| w == ["--release", "17"]));
    assert!(main_step.args.iter().any(|a| a == "-implicit:none"));

    let jdk8 = StructureJdk { home: PathBuf::from("/jdk8"), major: 8 };
    let test_plan = structure_compile_file_plan(
        &root,
        &ps,
        &roots,
        Some(&jdk8),
        "8",
        &root.join("test/com/a/MainTest.java"),
        "UTF-8",
    )
    .unwrap();
    let test_step = &test_plan.steps[0];
    let test_cp = &test_step.args[test_step.args.iter().position(|a| a == "-cp").unwrap() + 1];
    assert!(test_cp.contains("out/production/shop") || test_cp.contains("out\\production\\shop"), "{test_cp}");
    assert!(test_cp.contains("junit.jar"), "{test_cp}");
    assert!(test_step.args.windows(4).any(|w| w == ["-source", "1.8", "-target", "1.8"]));
    assert!(test_step.args.windows(2).any(|w| w[0] == "-d" && Path::new(&w[1]).ends_with("out/test/shop")));
}

#[test]
fn compiles_only_the_target_java_file_and_reports_errors() {
    if crate::working_javac().is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("demo");
    let good = root.join("src/p/Good.java");
    let broken_sibling = root.join("src/p/BrokenSibling.java");
    let bad_target = root.join("src/p/BadTarget.java");
    write(&good, "package p;\npublic class Good { public static int ok() { return 1; } }\n");
    write(&broken_sibling, "package p;\npublic class BrokenSibling { MissingType field; }\n");
    write(&bad_target, "package p;\npublic class BadTarget {\n    UnknownSymbol field;\n}\n");

    let ps = ProjectStructureSettings::default();
    let roots = StructureRoots { sources: vec![root.join("src")], ..Default::default() };
    let cancel = CancellationToken::new();

    // 1. Valid file compiles cleanly without touching or failing on BrokenSibling.java.
    let plan = structure_compile_file_plan(&root, &ps, &roots, None, "", &good, "UTF-8").unwrap();
    let events = std::sync::Mutex::new(Vec::new());
    let result = run(&root, &plan, &cancel, &|e| events.lock().unwrap().push(e)).unwrap();
    assert!(result.success, "expected single-file compile to succeed: {:?}", result.messages);
    assert_eq!(result.errors, 0);
    assert!(root.join("out/production/demo/p/Good.class").is_file());
    assert!(!root.join("out/production/demo/p/BrokenSibling.class").exists());

    // A GBK comment containing `中文` is invalid UTF-8.
    let legacy = root.join("src/p/Legacy.java");
    fs::write(&legacy, b"package p; // \xd6\xd0\xce\xc4\npublic class Legacy {}\n").unwrap();
    let plan = structure_compile_file_plan(&root, &ps, &roots, None, "", &legacy, "GBK").unwrap();
    let result = run(&root, &plan, &cancel, &|_| {}).unwrap();
    assert!(result.success, "{:?}", result.messages);
    assert!(root.join("out/production/demo/p/Legacy.class").is_file());

    // 2. Broken target fails, streams raw compiler output, and produces structured diagnostics.
    let plan = structure_compile_file_plan(&root, &ps, &roots, None, "", &bad_target, "UTF-8").unwrap();
    let bad_events = std::sync::Mutex::new(Vec::new());
    let bad_result = run(&root, &plan, &cancel, &|e| bad_events.lock().unwrap().push(e)).unwrap();
    assert!(!bad_result.success);
    assert!(bad_result.errors >= 1, "{bad_result:?}");
    assert!(
        bad_events.lock().unwrap().iter().any(|e| matches!(e, BuildEvent::Output { .. })),
        "expected streamed output"
    );
    assert!(
        bad_result.messages.iter().any(|m| {
            m.severity == Severity::Error
                && m.path.as_ref().is_some_and(|p| <ide_core::IpcPath as AsRef<Path>>::as_ref(p) == bad_target)
                && m.range.is_some_and(|r| r.start.line == 2)
        }),
        "messages={:?}",
        bad_result.messages
    );
}

#[test]
fn expands_jar_directory_libraries_for_javac_and_artifacts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    let cache = tmp.path().join("cache");
    write(&root.join("src/A.java"), "class A {}");
    write(&root.join("WebRoot/WEB-INF/lib/gson.jar"), "jar1");
    write(&root.join("WebRoot/WEB-INF/lib/sub/extra.jar"), "jar2");
    fs::create_dir_all(root.join("plain-classes")).unwrap();
    write(&root.join("plain-classes/Helper.class"), "");

    let ps = ProjectStructureSettings {
        libraries: vec![
            ProjectLibrary {
                name: "web-libs".into(),
                classes: vec!["WebRoot/WEB-INF/lib".into()],
                ..Default::default()
            },
            ProjectLibrary { name: "classes".into(), classes: vec!["plain-classes".into()], ..Default::default() },
        ],
        artifacts: vec![ArtifactConfig {
            name: "app:war exploded".into(),
            kind: ArtifactKind::WarExploded,
            module: ".".into(),
            output_directory: "out/artifacts/app_war_exploded".into(),
            main_class: String::new(),
            include_libraries: vec!["web-libs".into()],
            extract_libraries: false,
        }],
        ..Default::default()
    };
    let roots = StructureRoots { sources: vec![root.join("src")], ..Default::default() };
    let plan = structure_plan(&root, &ps, &roots, None, "17", BuildKind::Artifacts, &cache).unwrap().unwrap();
    let javac = &plan.steps[0];
    let cp = &javac.args[javac.args.iter().position(|a| a == "-cp").unwrap() + 1];
    let sep = std::path::MAIN_SEPARATOR;
    assert!(cp.contains(&format!("lib{sep}*")), "expected JAR dir wildcard in cp: {cp}");
    assert!(cp.contains(&format!("sub{sep}*")), "expected nested JAR dir wildcard in cp: {cp}");
    assert!(cp.contains("plain-classes") && !cp.contains(&format!("plain-classes{sep}*")), "cp={cp}");

    let layout = plan.steps.iter().find_map(|s| match &s.action {
        Some((Action::Layout { entries, .. }, _)) => Some(entries),
        _ => None,
    });
    let entries = layout.expect("layout step");
    assert!(entries.iter().any(|(_, to)| to == Path::new("WEB-INF/lib/gson.jar")), "{entries:?}");
    assert!(entries.iter().any(|(_, to)| to == Path::new("WEB-INF/lib/extra.jar")), "{entries:?}");
    assert!(!entries.iter().any(|(_, to)| to == Path::new("WEB-INF/lib/lib")), "{entries:?}");
}

const JAVA_BUILD_JAR: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../toolkits/java/java-build/openidea-java-build.jar");

fn test_jdk() -> Option<StructureJdk> {
    let home = std::env::var_os("JAVA_HOME").map(PathBuf::from).filter(|h| h.join("bin").is_dir())?;
    let major = fs::read_to_string(home.join("release"))
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|l| l.trim().strip_prefix("JAVA_VERSION="))
                .map(|v| v.trim().trim_matches(['"', '\'']))
                .and_then(language_release)
        })
        .unwrap_or(17);
    Some(StructureJdk { home, major })
}

fn write_bumped(path: &Path, text: &str) {
    let prev = fs::metadata(path).and_then(|m| m.modified()).ok();
    write(path, text);
    if let Some(prev_time) = prev
        && let Ok(file) = fs::OpenOptions::new().write(true).open(path)
    {
        let target = std::cmp::max(std::time::SystemTime::now(), prev_time + std::time::Duration::from_secs(2));
        let _ = file.set_modified(target);
    }
}

fn step_commands(events: &[BuildEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            BuildEvent::Step { command, .. } => Some(command.clone()),
            _ => None,
        })
        .collect()
}

fn output_texts(events: &[BuildEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            BuildEvent::Output { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn structure_javac_options_supports_jdk8_and_modern_jdks() {
    let out = Path::new("/tmp/out");
    let generated = Path::new("/tmp/gen");
    let opts8 = structure_javac_options(out, &[], generated, Some(8), 8, "UTF-8", &["-parameters".into()]);
    assert_eq!(opts8.last().map(String::as_str), Some("-parameters"));
    let gbk = structure_javac_options(out, &[], generated, Some(8), 8, "GBK", &[]);
    assert!(gbk.windows(2).any(|w| w == ["-encoding", "GBK"]), "{gbk:?}");
    assert!(opts8.windows(4).any(|w| w == ["-source", "1.8", "-target", "1.8"]), "{opts8:?}");
    let opts21 = structure_javac_options(out, &[], generated, Some(17), 21, "UTF-8", &[]);
    assert!(opts21.windows(2).any(|w| w == ["--release", "17"]), "{opts21:?}");
}

#[test]
fn sync_resources_recorded_removes_deleted_resources_without_touching_classes() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let out = tmp.path().join("out");
    let record = tmp.path().join("cache/res.files");
    write(&out.join("com/a/A.class"), "classbytes");
    write(&src.join("com/a/a.xml"), "<a/>");
    write(&src.join("com/a/b.xml"), "<b/>");
    write(&src.join("com/a/A.java"), "package com.a; class A {}");
    let cancel = CancellationToken::new();

    assert_eq!(sync_resources_recorded(std::slice::from_ref(&src), &out, &[], &record, &cancel).unwrap(), (2, 0));
    assert!(out.join("com/a/a.xml").is_file());
    assert!(out.join("com/a/b.xml").is_file());
    assert!(out.join("com/a/A.class").is_file());
    assert!(!out.join("com/a/A.java").exists());

    assert_eq!(sync_resources_recorded(std::slice::from_ref(&src), &out, &[], &record, &cancel).unwrap(), (0, 0));

    fs::remove_file(src.join("com/a/b.xml")).unwrap();
    assert_eq!(sync_resources_recorded(std::slice::from_ref(&src), &out, &[], &record, &cancel).unwrap(), (0, 1));
    assert!(out.join("com/a/a.xml").is_file());
    assert!(!out.join("com/a/b.xml").exists());
    assert!(out.join("com/a/A.class").is_file());
}

#[test]
fn layout_deduplicates_duplicate_targets_without_ping_pong() {
    let tmp = tempfile::tempdir().unwrap();
    let web = tmp.path().join("WebRoot");
    let extra = tmp.path().join("extra");
    let out = tmp.path().join("out/exploded");
    let record = tmp.path().join("cache/exploded.files");
    write(&web.join("WEB-INF/lib/x.jar"), "old");
    write(&extra.join("x.jar"), "new");
    let cancel = CancellationToken::new();

    let action = Action::Layout {
        into: out.clone(),
        entries: vec![(web, PathBuf::new()), (extra.join("x.jar"), PathBuf::from("WEB-INF/lib/x.jar"))],
        record: Some(record),
    };
    assert_eq!(action.run(&cancel).unwrap(), "1 file(s) updated");
    assert_eq!(fs::read_to_string(out.join("WEB-INF/lib/x.jar")).unwrap(), "new");
    assert_eq!(action.run(&cancel).unwrap(), "Up to date");
}

#[test]
fn incremental_structure_build_compiles_only_changed_and_affected_files() {
    let Some(jdk) = test_jdk() else {
        eprintln!("skipped: needs JAVA_HOME");
        return;
    };
    let jar = Path::new(JAVA_BUILD_JAR);
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("shop");
    let cache = tmp.path().join("cache");
    write(&root.join("src/com/a/Base.java"), "package com.a;\npublic class Base { public int m() { return 1; } }\n");
    write(&root.join("src/com/a/Sub.java"), "package com.a;\npublic class Sub extends Base {}\n");
    write(&root.join("src/com/a/User.java"), "package com.a;\npublic class User { int u(Sub s) { return s.m(); } }\n");
    write(
        &root.join("src/com/a/Const.java"),
        "package com.a;\npublic class Const { public static final int X = 1; }\n",
    );
    write(&root.join("src/com/a/ConstUser.java"), "package com.a;\nclass ConstUser { int c() { return Const.X; } }\n");
    write(&root.join("src/com/a/Other.java"), "package com.a;\npublic class Other { public int o() { return 1; } }\n");
    write(
        &root.join("test/com/a/BaseTest.java"),
        "package com.a;\nclass BaseTest { int t(Sub s) { return s.m(); } }\n",
    );
    write(&root.join("test/com/a/ConstTest.java"), "package com.a;\nclass ConstTest { int t() { return Const.X; } }\n");

    let ps = ProjectStructureSettings::default();
    let roots =
        StructureRoots { sources: vec![root.join("src")], tests: vec![root.join("test")], ..Default::default() };
    let service = crate::jbuild::JavaBuildService::default();
    let level = jdk.major.min(17).to_string();
    let ctx = StructureBuildContext {
        root: &root,
        ps: &ps,
        roots: &roots,
        jdk: &jdk,
        language_level: &level,
        javac_heap_mb: None,
        javac_vm_options: &[],
        cache: &cache,
        jar,
        service: &service,
    };
    let cancel = CancellationToken::new();
    let run_kind = |kind| {
        let events = std::sync::Mutex::new(Vec::new());
        let res = structure_build(&ctx, kind, &cancel, &|e| events.lock().unwrap().push(e)).unwrap().unwrap();
        assert!(res.success, "{:?}", res.messages);
        events.into_inner().unwrap()
    };

    // 1. Cold build compiles all main and test files.
    let steps = step_commands(&run_kind(BuildKind::Build));
    assert_eq!(steps, ["javac shop (main, 6 files)", "javac shop (tests, 2 files)"]);

    // 2. Unchanged build runs 0 javac invocations.
    let evs = run_kind(BuildKind::Build);
    assert_eq!(step_commands(&evs), Vec::<String>::new());
    assert!(output_texts(&evs).iter().any(|t| t.contains("Up to date")));

    // 3. Body-only change compiles only that single file, and skips tests.
    write_bumped(
        &root.join("src/com/a/Other.java"),
        "package com.a;\npublic class Other { public int o() { return 2; } }\n",
    );
    assert_eq!(step_commands(&run_kind(BuildKind::Build)), ["javac shop (main, 1 of 6 files)"]);

    // 4. API change in Base cascades to Sub/User and dependent BaseTest.
    write_bumped(
        &root.join("src/com/a/Base.java"),
        "package com.a;\npublic class Base { public int m() { return 1; } public int n() { return 2; } }\n",
    );
    assert_eq!(
        step_commands(&run_kind(BuildKind::Build)),
        ["javac shop (main, 1 of 6 files)", "javac shop (main, 2 of 6 files)", "javac shop (tests, 1 of 2 files)",]
    );

    // 5. Constant change recompiles only its users.
    write_bumped(
        &root.join("src/com/a/Const.java"),
        "package com.a;\npublic class Const { public static final int X = 2; }\n",
    );
    assert_eq!(
        step_commands(&run_kind(BuildKind::Build)),
        ["javac shop (main, 1 of 6 files)", "javac shop (main, 1 of 6 files)", "javac shop (tests, 1 of 2 files)",]
    );

    // 6. Deleting an unreferenced source removes its .class without running javac.
    fs::remove_file(root.join("src/com/a/Other.java")).unwrap();
    assert_eq!(step_commands(&run_kind(BuildKind::Build)), Vec::<String>::new());
    assert!(!root.join("out/production/shop/com/a/Other.class").exists());

    // 7. Rebuild cleans outputs and recompiles everything.
    let steps = step_commands(&run_kind(BuildKind::Rebuild));
    assert_eq!(
        steps,
        ["Clean out/production/shop, out/test/shop", "javac shop (main, 5 files)", "javac shop (tests, 2 files)",]
    );
}

#[test]
fn incremental_structure_build_reads_sources_in_the_project_encoding() {
    let Some(jdk) = test_jdk() else {
        eprintln!("skipped: needs JAVA_HOME");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("gbk");
    let cache = tmp.path().join("cache");
    // "// 中文" in GBK: not valid UTF-8.
    let mut source = b"package com.a;\n// \xD6\xD0\xCE\xC4\n".to_vec();
    source.extend_from_slice(b"public class A {}\n");
    fs::create_dir_all(root.join("src/com/a")).unwrap();
    fs::write(root.join("src/com/a/A.java"), source).unwrap();

    let ps = ProjectStructureSettings::default();
    let roots = StructureRoots { sources: vec![root.join("src")], encoding: Some("GBK".into()), ..Default::default() };
    let service = crate::jbuild::JavaBuildService::default();
    let level = jdk.major.min(17).to_string();
    let ctx = StructureBuildContext {
        root: &root,
        ps: &ps,
        roots: &roots,
        jdk: &jdk,
        language_level: &level,
        javac_vm_options: &[],
        cache: &cache,
        jar: Path::new(JAVA_BUILD_JAR),
        javac_heap_mb: None,
        service: &service,
    };
    let res = structure_build(&ctx, BuildKind::Build, &CancellationToken::new(), &|_| {}).unwrap().unwrap();
    assert!(res.success, "{:?}", res.messages);
    assert!(root.join("out/production/gbk/com/a/A.class").is_file());
}

fn write_jar(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    zip.finish().unwrap();
}

#[test]
fn incremental_structure_war_syncs_only_changed_files_and_skips_unchanged() {
    let Some(jdk) = test_jdk() else {
        eprintln!("skipped: needs JAVA_HOME");
        return;
    };
    let jar = Path::new(JAVA_BUILD_JAR);
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("webapp");
    let cache = tmp.path().join("cache");
    write(&root.join("src/com/a/A.java"), "package com.a;\npublic class A { public int v() { return 1; } }\n");
    write(&root.join("src/com/a/B.java"), "package com.a;\npublic class B {}\n");
    write(&root.join("WebRoot/WEB-INF/web.xml"), "<web-app/>");
    write(&root.join("WebRoot/index.jsp"), "<h1>v1</h1>");
    write_jar(&root.join("WebRoot/WEB-INF/lib/inside.jar"));
    write_jar(&root.join("lib/extra.jar"));

    let ps = ProjectStructureSettings {
        libraries: vec![ProjectLibrary {
            name: "extra".into(),
            classes: vec!["lib/*.jar".into()],
            ..Default::default()
        }],
        facets: vec![FacetConfig {
            kind: "web".into(),
            module: ".".into(),
            descriptor: "WebRoot/WEB-INF/web.xml".into(),
            web_root: "WebRoot".into(),
        }],
        artifacts: vec![
            ArtifactConfig {
                name: "webapp:war exploded".into(),
                kind: ArtifactKind::WarExploded,
                module: ".".into(),
                output_directory: "out/artifacts/webapp_war_exploded".into(),
                include_libraries: vec!["extra".into()],
                ..Default::default()
            },
            ArtifactConfig {
                name: "webapp:war".into(),
                kind: ArtifactKind::War,
                module: ".".into(),
                output_directory: "out/artifacts/webapp_war".into(),
                include_libraries: vec!["extra".into()],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let roots = StructureRoots { sources: vec![root.join("src")], ..Default::default() };
    let service = crate::jbuild::JavaBuildService::default();
    let level = jdk.major.min(17).to_string();
    let ctx = StructureBuildContext {
        root: &root,
        ps: &ps,
        roots: &roots,
        jdk: &jdk,
        language_level: &level,
        javac_heap_mb: None,
        javac_vm_options: &[],
        cache: &cache,
        jar,
        service: &service,
    };
    let cancel = CancellationToken::new();
    let run_war = |idx: usize| {
        let events = std::sync::Mutex::new(Vec::new());
        let res =
            structure_build_war(&ctx, &ps.artifacts[idx], None, &cancel, &|e| events.lock().unwrap().push(e)).unwrap();
        assert!(res.success, "{:?}", res.messages);
        events.into_inner().unwrap()
    };

    // 1. Initial WarExploded build compiles both classes and lays out the exploded artifact.
    let evs1 = run_war(0);
    assert_eq!(step_commands(&evs1), ["javac webapp (main, 2 files)", "Lay out out/artifacts/webapp_war_exploded"]);
    let exploded = root.join("out/artifacts/webapp_war_exploded");
    assert!(exploded.join("WEB-INF/classes/com/a/A.class").is_file());
    assert!(exploded.join("WEB-INF/lib/extra.jar").is_file());
    let jsp_stamp = file_stamp(&exploded.join("index.jsp")).unwrap();

    // 2. Unchanged WarExploded build runs 0 javac and skips copying.
    let evs2 = run_war(0);
    assert_eq!(step_commands(&evs2), ["Lay out out/artifacts/webapp_war_exploded"]);
    assert!(output_texts(&evs2).iter().any(|t| t == "Up to date\n"), "{:?}", output_texts(&evs2));
    assert_eq!(file_stamp(&exploded.join("index.jsp")).unwrap(), jsp_stamp);

    // 3. Single Java edit compiles 1 of 2 files and updates only 1 class in exploded artifact.
    write_bumped(&root.join("src/com/a/A.java"), "package com.a;\npublic class A { public int v() { return 2; } }\n");
    let evs3 = run_war(0);
    assert_eq!(
        step_commands(&evs3),
        ["javac webapp (main, 1 of 2 files)", "Lay out out/artifacts/webapp_war_exploded"]
    );
    assert!(output_texts(&evs3).iter().any(|t| t == "1 file(s) updated\n"), "{:?}", output_texts(&evs3));
    assert_eq!(file_stamp(&exploded.join("index.jsp")).unwrap(), jsp_stamp);

    // 4. Web JSP edit runs 0 javac and updates only index.jsp.
    write_bumped(&root.join("WebRoot/index.jsp"), "<h1>v2</h1>");
    let evs4 = run_war(0);
    assert_eq!(step_commands(&evs4), ["Lay out out/artifacts/webapp_war_exploded"]);
    assert!(output_texts(&evs4).iter().any(|t| t == "1 file(s) updated\n"), "{:?}", output_texts(&evs4));
    assert_eq!(fs::read_to_string(exploded.join("index.jsp")).unwrap(), "<h1>v2</h1>");

    // 5. Deleting B.java and index.jsp removes stale files from output and exploded dir.
    fs::remove_file(root.join("src/com/a/B.java")).unwrap();
    fs::remove_file(root.join("WebRoot/index.jsp")).unwrap();
    let evs5 = run_war(0);
    assert_eq!(step_commands(&evs5), ["Lay out out/artifacts/webapp_war_exploded"]);
    assert!(!root.join("out/production/webapp/com/a/B.class").exists());
    assert!(!exploded.join("WEB-INF/classes/com/a/B.class").exists());
    assert!(!exploded.join("index.jsp").exists());

    // 6. A jar added in WEB-INF/lib is laid out; no source looks into it, so none recompiles.
    write_jar(&root.join("WebRoot/WEB-INF/lib/added.jar"));
    let evs6 = run_war(0);
    assert_eq!(step_commands(&evs6), ["Lay out out/artifacts/webapp_war_exploded"]);
    assert!(exploded.join("WEB-INF/lib/added.jar").is_file());

    // 7. Packed WAR skips archive step when inputs are unchanged, and repacks when A.java changes.
    let war_evs1 = run_war(1);
    assert!(output_texts(&war_evs1).iter().any(|t| t.starts_with("Wrote ")), "{:?}", output_texts(&war_evs1));
    let war_evs2 = run_war(1);
    assert!(output_texts(&war_evs2).iter().any(|t| t.ends_with(" is up to date\n")), "{:?}", output_texts(&war_evs2));
    write_bumped(&root.join("src/com/a/A.java"), "package com.a;\npublic class A { public int v() { return 3; } }\n");
    let war_evs3 = run_war(1);
    assert!(output_texts(&war_evs3).iter().any(|t| t.starts_with("Wrote ")), "{:?}", output_texts(&war_evs3));
}

fn write_jar_entries(path: &Path, items: &[(&str, &[u8])]) {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let file = fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for (name, data) in items {
        zip.start_file(*name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

fn read_zip_entry(path: &Path, name: &str) -> String {
    let mut zip = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut out = String::new();
    std::io::Read::read_to_string(&mut zip.by_name(name).unwrap(), &mut out).unwrap();
    out
}

#[test]
fn jar_artifact_extract_mode_packs_libraries_merges_services_and_strips_signatures() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    let classes = root.join("out/production/app");
    write(&classes.join("com/app/Main.class"), "main-class-bytes");
    write(&classes.join("shared/Config.properties"), "from=project");
    write(&classes.join("META-INF/services/com.example.Spi"), "com.app.LocalSpi");

    write_jar_entries(
        &root.join("lib/first.jar"),
        &[
            ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: wrong.Main\r\n"),
            ("META-INF/INDEX.LIST", b"JarIndex-Version: 1.0\n"),
            ("META-INF/SIGNED.SF", b"sig"),
            ("META-INF/SIGNED.RSA", b"rsa"),
            ("META-INF/SIGNED.DSA", b"dsa"),
            ("META-INF/SIGNED.EC", b"ec"),
            ("META-INF/SIG-CUSTOM", b"sig-custom"),
            ("META-INF/LICENSE", b"first-license"),
            ("META-INF/services/com.example.Spi", b"com.first.SpiImpl\n"),
            ("META-INF/services/java.sql.Driver", b"com.first.Driver"),
            ("org/first/LibA.class", b"lib-a"),
            ("shared/Config.properties", b"from=first"),
            ("dup/Same.txt", b"from=first"),
        ],
    );
    write_jar_entries(
        &root.join("lib/second.jar"),
        &[
            ("META-INF/license/NOTICE.txt", b"second-notice"),
            ("META-INF/services/java.sql.Driver", b"com.second.Driver\n"),
            ("org/second/LibB.class", b"lib-b"),
            ("dup/Same.txt", b"from=second"),
        ],
    );
    write(&root.join("extra-classes/org/dir/DirLib.class"), "dir-lib");
    write(&root.join("extra-classes/META-INF/CERT.SF"), "dir-sig");

    let artifact = ArtifactConfig {
        name: "app:jar".into(),
        kind: ArtifactKind::Jar,
        module: ".".into(),
        output_directory: "out/artifacts/app_jar".into(),
        main_class: "com.app.Main".into(),
        include_libraries: vec!["first".into(), "second".into(), "dir-lib".into()],
        extract_libraries: true,
    };
    let ps = ProjectStructureSettings {
        libraries: vec![
            ProjectLibrary { name: "first".into(), classes: vec!["lib/first.jar".into()], ..Default::default() },
            ProjectLibrary { name: "second".into(), classes: vec!["lib/second.jar".into()], ..Default::default() },
            ProjectLibrary { name: "dir-lib".into(), classes: vec!["extra-classes".into()], ..Default::default() },
        ],
        artifacts: vec![artifact.clone()],
        ..Default::default()
    };
    let cache = tmp.path().join("cache");
    let build = || {
        let steps = artifact_steps(&root, &ps, &artifact, &classes, None, &cache);
        let cancel = CancellationToken::new();
        let mut outputs = Vec::new();
        for step in &steps {
            let Some((action, _)) = &step.action else { continue };
            outputs.push(action.run(&cancel).unwrap());
        }
        outputs
    };

    let out1 = build();
    assert!(out1.iter().any(|o| o.starts_with("Wrote ")), "{out1:?}");

    let jar_dir = root.join("out/artifacts/app_jar");
    let jar_path = jar_dir.join("app.jar");
    assert!(jar_path.is_file());
    // No library JARs copied next to the fat JAR.
    assert!(!jar_dir.join("first.jar").exists());
    assert!(!jar_dir.join("second.jar").exists());
    assert!(!jar_dir.join("extra-classes").exists());

    let manifest = read_zip_entry(&jar_path, "META-INF/MANIFEST.MF");
    assert!(manifest.contains("Main-Class: com.app.Main\r\n"), "{manifest}");
    assert!(!manifest.contains("Class-Path:"), "{manifest}");

    let names = entries(&jar_path);
    assert_eq!(names[..2], ["META-INF/".to_owned(), "META-INF/MANIFEST.MF".to_owned()]);
    for expected in [
        "com/app/Main.class",
        "org/first/LibA.class",
        "org/second/LibB.class",
        "org/dir/DirLib.class",
        "META-INF/LICENSE",
        "META-INF/license/NOTICE.txt",
        "META-INF/services/com.example.Spi",
        "META-INF/services/java.sql.Driver",
    ] {
        assert!(names.iter().any(|n| n == expected), "{expected} missing from {names:?}");
    }
    for stripped in [
        "META-INF/INDEX.LIST",
        "META-INF/SIGNED.SF",
        "META-INF/SIGNED.RSA",
        "META-INF/SIGNED.DSA",
        "META-INF/SIGNED.EC",
        "META-INF/SIG-CUSTOM",
        "META-INF/CERT.SF",
    ] {
        assert!(!names.iter().any(|n| n == stripped), "{stripped} should be stripped from {names:?}");
    }

    // Project classes win over libraries; earlier library wins over later library.
    assert_eq!(read_zip_entry(&jar_path, "shared/Config.properties"), "from=project");
    assert_eq!(read_zip_entry(&jar_path, "dup/Same.txt"), "from=first");
    // ServiceLoader files are merged in classpath order.
    assert_eq!(read_zip_entry(&jar_path, "META-INF/services/com.example.Spi"), "com.app.LocalSpi\ncom.first.SpiImpl\n");
    assert_eq!(read_zip_entry(&jar_path, "META-INF/services/java.sql.Driver"), "com.first.Driver\ncom.second.Driver\n");

    // Unchanged second build is up to date.
    let out2 = build();
    assert!(out2.iter().any(|o| o.ends_with(" is up to date")), "{out2:?}");

    // Updating a library JAR invalidates the archive fingerprint and repacks.
    write_jar_entries(&root.join("lib/second.jar"), &[("org/second/LibB.class", b"lib-b-v2")]);
    let out3 = build();
    assert!(out3.iter().any(|o| o.starts_with("Wrote ")), "{out3:?}");
    assert_eq!(read_zip_entry(&jar_path, "org/second/LibB.class"), "lib-b-v2");
}

#[test]
fn jar_artifact_switching_from_copy_to_extract_cleans_previously_copied_libraries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    let classes = root.join("out/production/app");
    write(&classes.join("Main.class"), "main");
    write_jar_entries(&root.join("lib/extra.jar"), &[("dep/Util.class", b"util")]);
    let jar_dir = root.join("out/artifacts/app_jar");
    write(&jar_dir.join("README.txt"), "keep-me");

    let mut artifact = ArtifactConfig {
        name: "app".into(),
        kind: ArtifactKind::Jar,
        module: ".".into(),
        output_directory: "out/artifacts/app_jar".into(),
        main_class: "Main".into(),
        include_libraries: vec!["deps".into()],
        extract_libraries: false,
    };
    let ps = ProjectStructureSettings {
        libraries: vec![ProjectLibrary {
            name: "deps".into(),
            classes: vec!["lib/extra.jar".into()],
            ..Default::default()
        }],
        ..Default::default()
    };
    let cache = tmp.path().join("cache");
    let run = |a: &ArtifactConfig| {
        let plan = BuildPlan {
            system: BuildSystem::Javac,
            title: String::new(),
            steps: artifact_steps(&root, &ps, a, &classes, None, &cache),
        };
        run_plan(&plan);
    };

    // Copy mode places extra.jar beside app.jar with Class-Path in manifest.
    run(&artifact);
    assert!(jar_dir.join("extra.jar").is_file());
    assert!(read_zip_entry(&jar_dir.join("app.jar"), "META-INF/MANIFEST.MF").contains("Class-Path: extra.jar"));

    // Switching to extract mode removes the previously copied extra.jar, preserves README.txt,
    // extracts dep/Util.class into app.jar, and omits Class-Path.
    artifact.extract_libraries = true;
    run(&artifact);
    assert!(!jar_dir.join("extra.jar").exists());
    assert_eq!(fs::read_to_string(jar_dir.join("README.txt")).unwrap(), "keep-me");
    assert_eq!(read_zip_entry(&jar_dir.join("app.jar"), "dep/Util.class"), "util");
    assert!(!read_zip_entry(&jar_dir.join("app.jar"), "META-INF/MANIFEST.MF").contains("Class-Path:"));
}

#[test]
fn jar_artifact_extract_mode_runs_standalone_with_java_dash_jar() {
    let Some(jdk) = test_jdk() else {
        eprintln!("skipped: needs JAVA_HOME");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();

    // 1. Build a small dependency library JAR (with dummy signature files that would break java -jar if kept).
    let lib_src = tmp.path().join("libsrc/dep/Greeter.java");
    let lib_classes = tmp.path().join("libout");
    write(
        &lib_src,
        "package dep;\npublic class Greeter { public static String hello() { return \"hello from fat jar\"; } }\n",
    );
    fs::create_dir_all(&lib_classes).unwrap();
    let javac = jdk.home.join("bin").join(if cfg!(windows) { "javac.exe" } else { "javac" });
    let status = std::process::Command::new(&javac)
        .args(["-d", lib_classes.to_str().unwrap(), lib_src.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(status.success());

    let root = dunce::canonicalize(tmp.path()).unwrap().join("app");
    let lib_jar = root.join("lib/greeter.jar");
    let greeter_bytes = fs::read(lib_classes.join("dep/Greeter.class")).unwrap();
    write_jar_entries(
        &lib_jar,
        &[
            ("dep/Greeter.class", &greeter_bytes),
            ("META-INF/TEST.SF", b"Signature-Version: 1.0\r\n"),
            ("META-INF/TEST.RSA", b"fake-signature"),
        ],
    );

    // 2. Build a plain Java project with an extract-mode JAR artifact.
    write(
        &root.join("src/Main.java"),
        "public class Main { public static void main(String[] args) { System.out.println(dep.Greeter.hello()); } }\n",
    );
    let ps = ProjectStructureSettings {
        source_roots: vec!["src".into()],
        libraries: vec![ProjectLibrary { name: "lib".into(), classes: vec!["lib".into()], ..Default::default() }],
        artifacts: vec![ArtifactConfig {
            name: "App".into(),
            kind: ArtifactKind::Jar,
            module: ".".into(),
            output_directory: "out/artifacts/App_jar".into(),
            main_class: "Main".into(),
            include_libraries: vec!["lib".into()],
            extract_libraries: true,
        }],
        ..Default::default()
    };
    let roots = StructureRoots { sources: vec![root.join("src")], ..Default::default() };
    let cache = tmp.path().join("cache");
    let service = crate::jbuild::JavaBuildService::default();
    let ctx = StructureBuildContext {
        root: &root,
        ps: &ps,
        roots: &roots,
        jdk: &jdk,
        language_level: "",
        javac_heap_mb: None,
        javac_vm_options: &[],
        cache: &cache,
        jar: Path::new(JAVA_BUILD_JAR),
        service: &service,
    };
    let res = structure_build(&ctx, BuildKind::Artifacts, &CancellationToken::new(), &|_| {}).unwrap().unwrap();
    assert!(res.success, "{:?}", res.messages);

    // 3. Copy ONLY the produced JAR to a clean directory and run `java -jar`.
    let built_jar = root.join("out/artifacts/App_jar/App.jar");
    assert!(built_jar.is_file());
    let isolated = tmp.path().join("isolated");
    fs::create_dir_all(&isolated).unwrap();
    let standalone = isolated.join("App.jar");
    fs::copy(&built_jar, &standalone).unwrap();

    let java = jdk.home.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" });
    let out = std::process::Command::new(&java).args(["-jar", standalone.to_str().unwrap()]).output().unwrap();
    assert!(
        out.status.success(),
        "java -jar failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hello from fat jar");
}
