//! Several linked reactors.

use super::{Fixture, JAR, LIB_POM, ROOT_POM, install_maven_artifact, main_class, run_app, standalone_pom, write};
use crate::compile::{BuildEvent, BuildKind};
use crate::jbuild::reactors::Nesting;
use crate::jbuild::tests::linked::{APP_SRC, CORE_SRC, SOURCES, is_installed_core, workspace};
use crate::jbuild::{Built, JavaBuild, JavaBuildService, Reactor, Target, model};
use ide_core::CancellationToken;
use std::fs;
use std::path::Path;

#[test]
fn another_dependency_version_in_the_pom_recompiles_only_when_it_was_looked_into() {
    let used = main_class("import static u.U.*;", "f()");
    let app =
        |unused: &str, used: &str| standalone_pom("app", "1", &[&format!("unused:{unused}"), &format!("used:{used}")]);
    let Some(f) = workspace(&[("app", app("1", "1"))], &[], &[("app/src/main/java/a/A.java", &used)]) else { return };
    for version in ["1", "2"] {
        let class = |package: &str, name: &str| {
            format!("package {package};\npublic class {name} {{ public static int f() {{ return {version}; }} }}\n")
        };
        let (n, u) = (class("n", "N"), class("u", "U"));
        let install = |artifact: &str, file: &str, text: &str| {
            let dir = format!("{artifact}-{version}");
            install_maven_artifact(&f, &dir, &standalone_pom(artifact, version, &[]), &[(file, text)])
        };
        if !install("unused", "src/main/java/n/N.java", &n) || !install("used", "src/main/java/u/U.java", &u) {
            return;
        }
    }
    let javac = |f: &Fixture| f.steps_of_launch().into_iter().filter(|s| s.starts_with("javac")).collect::<Vec<_>>();
    assert_eq!(javac(&f), ["javac app (main, 1 file)"]);
    f.write("app/pom.xml", &app("2", "1"));
    assert_eq!(javac(&f), Vec::<String>::new());
    let class_paths = f.launch(false).class_paths;
    assert!(class_paths.iter().any(|p| p.ends_with("unused-2.jar")), "{class_paths:?}");
    // Back again, as switching branches does.
    f.write("app/pom.xml", &app("1", "1"));
    assert_eq!(javac(&f), Vec::<String>::new());
    f.write("app/pom.xml", &app("1", "2"));
    assert_eq!(javac(&f), ["javac app (main, 1 file)"]);
    assert_eq!(run_app(&f.launch(false).class_paths), "2");
}

#[test]
fn a_launch_does_not_prepare_unrelated_sibling_reactors() {
    let core = standalone_pom("core", "1.0-SNAPSHOT", &[]);
    let projects = [
        ("ap-center", standalone_pom("ap-center", "1", &[])),
        ("canal-center", standalone_pom("canal-center", "1", &[])),
        ("core", core.clone()),
        ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"])),
    ];
    let Some(f) = workspace(&projects, &[core], &SOURCES) else { return };
    f.steps();
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert_eq!(run_app(&built.class_paths), "workspace");
    let steps = f.steps();
    assert!(!steps.iter().any(|s| s.contains("ap-center") || s.contains("canal-center")), "{steps:?}");
    assert!(!model::reactor_dir(&f.cache, "ap-center").exists());
    assert!(!model::reactor_dir(&f.cache, "canal-center").exists());

    // A second launch with nothing changed hits the prepare cache immediately.
    assert_eq!(f.steps_of_launch(), Vec::<String>::new());

    // Editing an unrelated sibling service must not invalidate `app`'s cached build.
    f.write("ap-center/pom.xml", &standalone_pom("ap-center", "2", &[]));
    assert_eq!(f.steps_of_launch(), Vec::<String>::new());
}

#[test]
fn a_launch_discovers_transitive_workspace_reactor_through_installed_jar() {
    // `app` depends only on installed `middle:1` (outside the workspace), which transitively
    // depends on `core:1.0-SNAPSHOT` (a sibling reactor in the workspace).
    let core = standalone_pom("core", "1.0-SNAPSHOT", &[]);
    let middle = standalone_pom("middle", "1", &["core:1.0-SNAPSHOT"]);
    let projects = [("core", core.clone()), ("app", standalone_pom("app", "1", &["middle:1"]))];
    let Some(f) = workspace(&projects, &[core], &SOURCES) else { return };
    let middle_src = "package m;\npublic class M { public static String name() { return c.C.name(); } }\n";
    if !install_maven_artifact(&f, "middle", &middle, &[("src/main/java/m/M.java", middle_src)]) {
        return;
    }
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert_eq!(run_app(&built.class_paths), "workspace");
    let core_out = f.out("t.core/classes");
    assert!(built.class_paths.contains(&core_out), "{:?}", built.class_paths);
    assert!(!built.class_paths.iter().any(|p| is_installed_core(p)), "{:?}", built.class_paths);

    // Warm launch must keep the discovered reactor cached and run zero `mvn` / `javac` steps.
    assert_eq!(f.steps_of_launch(), Vec::<String>::new());
}

#[test]
fn a_launch_discovers_transitive_workspace_reactor_through_linked_reactor_and_installed_jar() {
    // `app` -> `core` (workspace) -> `middle:1` (installed external jar) -> `leaf:1.0-SNAPSHOT` (workspace).
    let leaf = standalone_pom("leaf", "1.0-SNAPSHOT", &[]);
    let middle = standalone_pom("middle", "1", &["leaf:1.0-SNAPSHOT"]);
    let core = standalone_pom("core", "1.0-SNAPSHOT", &["middle:1"]);
    let projects =
        [("leaf", leaf.clone()), ("core", core), ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"]))];
    let files = [
        (
            "leaf/src/main/java/l/L.java",
            "package l;\npublic class L { public static String name() { return \"workspace\"; } }\n",
        ),
        (
            "core/src/main/java/c/C.java",
            "package c;\npublic class C { public static String name() { return l.L.name(); } }\n",
        ),
        ("app/src/main/java/a/A.java", APP_SRC),
    ];
    let Some(f) = workspace(&projects, &[], &files) else { return };
    let leaf_jar_src = "package l;\npublic class L { public static String name() { return \"jar\"; } }\n";
    let middle_src = "package m;\npublic class M { public static String name() { return l.L.name(); } }\n";
    if !install_maven_artifact(&f, "leaf", &leaf, &[("src/main/java/l/L.java", leaf_jar_src)]) {
        return;
    }
    if !install_maven_artifact(&f, "middle", &middle, &[("src/main/java/m/M.java", middle_src)]) {
        return;
    }
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert_eq!(run_app(&built.class_paths), "workspace");
    let leaf_out = f.out("t.leaf/classes");
    assert!(built.class_paths.contains(&leaf_out), "{:?}", built.class_paths);
    assert!(
        !built.class_paths.iter().any(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("leaf-"))),
        "{:?}",
        built.class_paths
    );

    // Warm launch must run zero `mvn` / `javac` steps.
    assert_eq!(f.steps_of_launch(), Vec::<String>::new());
}

#[test]
fn a_failed_prepare_run_says_why() {
    let pom = LIB_POM.replace(
        "</project>",
        "<build><plugins><plugin><groupId>no.such</groupId><artifactId>gone-plugin</artifactId><version>1</version>\
         <executions><execution><phase>generate-resources</phase><goals><goal>run</goal></goals></execution></executions>\
         </plugin></plugins></build></project>",
    );
    let Some(f) = Fixture::new(&[("lib/pom.xml", &pom)]) else { return };
    let app = f.root.join("app");
    let target = Target::Launch { module: &app, test: false, include_provided: false };
    let Ok(Built::Unsupported(reason)) = f.try_build(target, &[]) else { panic!("the build was prepared") };
    assert!(reason.starts_with("Maven could not prepare the build: ") && reason.contains("gone-plugin"), "{reason}");
}

#[test]
fn relevant_maven_reactors_ignores_non_import_dependency_management_but_keeps_bom_imports() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let platform_pom = standalone_pom("platform", "1", &[]).replace(
        "</project>",
        "<dependencyManagement><dependencies>\
         <dependency><groupId>t</groupId><artifactId>downstream-plugin</artifactId><version>1</version></dependency>\
         <dependency><groupId>t</groupId><artifactId>shared-bom</artifactId><version>1</version>\
         <type>pom</type><scope>import</scope></dependency>\
         </dependencies></dependencyManagement>\
         <distributionManagement><relocation><groupId>t</groupId><artifactId>relocated-svc</artifactId>\
         <version>1</version></relocation></distributionManagement></project>",
    );
    let projects = [
        ("app", standalone_pom("app", "1", &["platform:1"])),
        ("downstream-plugin", standalone_pom("downstream-plugin", "1", &["downstream-svc:1"])),
        ("downstream-svc", standalone_pom("downstream-svc", "1", &[])),
        ("platform", platform_pom),
        ("relocated-svc", standalone_pom("relocated-svc", "1", &[])),
        (
            "shared-bom",
            standalone_pom("shared-bom", "1", &[]).replace("</project>", "<packaging>pom</packaging></project>"),
        ),
    ];
    for (dir, pom) in &projects {
        write(root, &format!("{dir}/pom.xml"), pom);
    }
    let cache = root.join(".cache");
    let settings = ide_core::settings::MavenSettings {
        linked_projects: projects.iter().map(|(dir, _)| format!("{dir}/pom.xml")).collect(),
        ..Default::default()
    };
    let model = crate::load_linked(root, &cache, None, &settings, &Default::default(), &Default::default());
    let service = JavaBuildService::default();
    let jdk = |_: Option<u32>| None;
    let build = JavaBuild {
        root,
        model: &model,
        cache: &cache,
        jar: Path::new(JAR),
        jar_version: "test",
        local_repo: None,
        ignored_maven_compile_goals: &[],
        javac_heap_mb: None,
        javac_vm_options: &[],
        service: &service,
        jdk: &jdk,
        fallback_encoding: None,
    };
    let m = model.maven.as_ref().unwrap();
    let reactor_of = |dir: &str| Reactor::Maven(m.projects.iter().find(|p| p.dir == dir).unwrap());
    let mut nest = Nesting::default();
    let mut keys = |dir: &str| -> Vec<String> {
        build.relevant_maven_reactors(reactor_of(dir), &mut nest).into_iter().map(|r| r.key()).collect()
    };
    assert_eq!(keys("platform"), vec!["shared-bom"]);
    assert_eq!(keys("app"), vec!["platform", "shared-bom"]);
}

#[test]
fn order_maven_reactors_deps_first_orders_upstream_before_dependents() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let projects = [
        ("a-mid", standalone_pom("a-mid", "1", &["z-base:1"])),
        ("app", standalone_pom("app", "1", &["a-mid:1", "c1:1"])),
        ("c1", standalone_pom("c1", "1", &["c2:1", "z-base:1"])),
        ("c2", standalone_pom("c2", "1", &["c1:1", "z-base:1"])),
        ("z-base", standalone_pom("z-base", "1", &[])),
    ];
    for (dir, pom) in &projects {
        write(root, &format!("{dir}/pom.xml"), pom);
    }
    let cache = root.join(".cache");
    let settings = ide_core::settings::MavenSettings {
        linked_projects: projects.iter().map(|(dir, _)| format!("{dir}/pom.xml")).collect(),
        ..Default::default()
    };
    let model = crate::load_linked(root, &cache, None, &settings, &Default::default(), &Default::default());
    let service = JavaBuildService::default();
    let jdk = |_: Option<u32>| None;
    let build = JavaBuild {
        root,
        model: &model,
        cache: &cache,
        jar: Path::new(JAR),
        jar_version: "test",
        local_repo: None,
        ignored_maven_compile_goals: &[],
        javac_heap_mb: None,
        javac_vm_options: &[],
        service: &service,
        jdk: &jdk,
        fallback_encoding: None,
    };
    let m = model.maven.as_ref().unwrap();
    let reactor_of = |dir: &str| Reactor::Maven(m.projects.iter().find(|p| p.dir == dir).unwrap());
    let mut nest = Nesting::default();
    let relevant = build.relevant_maven_reactors(reactor_of("app"), &mut nest);
    let ordered: Vec<String> =
        build.order_maven_reactors_deps_first(relevant, &mut nest).into_iter().map(|r| r.key()).collect();
    let pos = |name: &str| ordered.iter().position(|k| k == name).unwrap();
    assert_eq!(ordered.len(), 4);
    assert_eq!(pos("z-base"), 0, "base reactor must prepare before dependents and cycles: {ordered:?}");
    assert!(pos("z-base") < pos("a-mid"), "{ordered:?}");
    assert!(pos("z-base") < pos("c1") && pos("z-base") < pos("c2"), "{ordered:?}");
}

/// A `core` reactor of `common` ← `x`, `y`, and an `app` of its own that uses `x` and `y`.
fn linked_modules() -> Option<Fixture> {
    let core = standalone_pom("core", "1", &[]).replace(
        "</project>",
        "<packaging>pom</packaging><modules><module>common</module><module>x</module><module>y</module></modules></project>",
    );
    let projects = [("core", core), ("app", standalone_pom("app", "1", &["x:1", "y:1"]))];
    let user = |name: &str| {
        let class = name.to_uppercase();
        format!("package {name};\npublic class {class} {{ public static String name() {{ return c.C.name(); }} }}\n")
    };
    workspace(
        &projects,
        &[],
        &[
            ("core/common/pom.xml", &standalone_pom("common", "1", &[])),
            ("core/x/pom.xml", &standalone_pom("x", "1", &["common:1"])),
            ("core/y/pom.xml", &standalone_pom("y", "1", &["common:1"])),
            ("core/common/src/main/java/c/C.java", CORE_SRC),
            ("core/x/src/main/java/x/X.java", &user("x")),
            ("core/y/src/main/java/y/Y.java", &user("y")),
            ("app/src/main/java/a/A.java", &main_class("", "x.X.name() + y.Y.name()")),
        ],
    )
}

#[test]
fn a_rebuild_builds_each_linked_module_once() {
    let Some(f) = linked_modules() else { return };
    f.steps_of_launch();
    for target in
        [Target::Launch { module: &f.root.join("app"), test: false, include_provided: false }, Target::Project]
    {
        f.steps();
        let on_event = |e: BuildEvent| f.events.lock().unwrap().push(e);
        let built = f.java_build(&[]).build(target, BuildKind::Rebuild, &CancellationToken::new(), &on_event);
        let Ok(Built::Done(built)) = built else { panic!("not built") };
        assert_eq!(built.failure, None, "{:?}", built.messages);
        let mut steps = f.steps();
        steps.retain(|s| s.starts_with("javac"));
        steps.sort();
        assert_eq!(steps, ["app", "common", "x", "y"].map(|m| format!("javac {m} (main, 1 file)")));
    }
    assert_eq!(f.steps_of_launch(), Vec::<String>::new());
}

#[test]
fn a_rebuilt_launch_prepares_each_linked_reactor_once() {
    let Some(f) = linked_modules() else { return };
    f.steps_of_launch();
    let on_event = |e: BuildEvent| f.events.lock().unwrap().push(e);
    let app = f.root.join("app");
    let target = Target::Launch { module: &app, test: false, include_provided: false };
    let built = f.java_build(&[]).build(target, BuildKind::Rebuild, &CancellationToken::new(), &on_event);
    let Ok(Built::Done(built)) = built else { panic!("not built") };
    assert_eq!(built.failure, None, "{:?}", built.messages);
    let steps = f.steps();
    assert_eq!(steps.iter().filter(|s| !s.starts_with("javac")).count(), 2, "{steps:?}");
    assert_eq!(run_app(&built.class_paths), "workspaceworkspace");
}

#[test]
fn a_change_in_a_shared_linked_module_reaches_every_user() {
    let Some(f) = linked_modules() else { return };
    f.steps_of_launch();
    let constant = |v: &str| {
        format!(
            "package c;\npublic class C {{ public static final String V = \"{v}\"; public static String name() {{ return V; }} }}\n"
        )
    };
    f.write("core/common/src/main/java/c/C.java", &constant("1"));
    f.write(
        "core/y/src/main/java/y/Y.java",
        "package y;\npublic class Y { public static String name() { return c.C.V; } }\n",
    );
    f.steps_of_launch();
    assert_eq!(run_app(&f.launch(false).class_paths), "11");
    f.write("core/common/src/main/java/c/C.java", &constant("22"));
    f.steps_of_launch();
    assert_eq!(run_app(&f.launch(false).class_paths), "2222");
}

#[test]
fn a_skipped_test_compiles_when_it_is_run_or_recompiled() {
    let pom = ROOT_POM.replacen("<properties>", "<properties><maven.test.skip>true</maven.test.skip>", 1);
    assert_ne!(pom, ROOT_POM);
    let Some(f) = Fixture::new(&[
        ("pom.xml", &pom),
        (
            "lib/src/main/java/l/L.java",
            "package l;\npublic class L { public static String name() { return \"l\"; } }\n",
        ),
        ("app/src/main/java/a/A.java", "package a;\npublic class A {}\n"),
        ("app/src/test/java/a/ATest.java", "package a;\npublic class ATest { String s = l.L.name(); }\n"),
        ("app/src/test/resources/case.txt", "one\n"),
        ("lib/src/test/java/l/Broken.java", "package l;\nclass Broken { Missing m; }\n"),
    ]) else {
        return;
    };
    // Ordinary builds follow the POM.
    assert_eq!(f.build(Target::Project).failure, None);
    let built = f.launch(true);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    let output = built.class_paths.iter().find(|dir| dir.join("a/ATest.class").is_file()).expect("the test's classes");
    assert_eq!(fs::read_to_string(output.join("case.txt")).unwrap(), "one\n");
    // Nothing changed: nothing to do.
    f.steps();
    assert_eq!(f.launch(true).failure, None);
    assert_eq!(f.steps(), Vec::<String>::new());

    let class = output.join("a/ATest.class");
    fs::remove_file(&class).unwrap();
    assert_eq!(f.build(Target::File(&f.root.join("app/src/test/java/a/ATest.java"))).failure, None);
    assert!(class.is_file());
    assert_eq!(f.build(Target::Project).failure, None);
    assert!(class.is_file());
}
