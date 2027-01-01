//! What the output folders hold after a build.

use super::{APP_POM, Fixture, LIB_POM, run_app, tools};
use crate::compile::{BuildEvent, BuildKind};
use crate::jbuild::outputs::MAVEN_RESOURCES;
use crate::jbuild::{Built, Target, model};
use ide_core::CancellationToken;
use std::fs;

const PRINTS_LIB: &str =
    "package a;\npublic class A { public static void main(String[] args) { System.out.println(l.L.name()); } }\n";

pub(super) fn lib_named(name: &str) -> String {
    format!("package l;\npublic class L {{ public static String name() {{ return \"{name}\"; }} }}\n")
}

#[test]
fn a_launch_repairs_what_a_terminal_build_did_to_the_output() {
    let Some(f) = Fixture::new(&[
        ("lib/src/main/java/l/L.java", &lib_named("one")),
        ("app/src/main/java/a/A.java", PRINTS_LIB),
        ("app/src/main/java/a/Other.java", "package a;\nclass Other {}\n"),
        ("app/src/main/resources/app.properties", "version=${project.version}\n"),
    ]) else {
        return;
    };
    let (_, mvn) = tools().unwrap();
    let mvn = |args: &[&str]| {
        let args = ["-q", "-B"].iter().chain(args);
        let status = std::process::Command::new(&mvn).args(args).current_dir(&f.root).status().unwrap();
        assert!(status.success());
    };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    let run = || run_app(&built.class_paths);
    assert_eq!(run(), "one");

    // `mvn clean` leaves nothing: everything is compiled and copied again.
    mvn(&["clean"]);
    let steps = f.steps_of_launch();
    assert!(steps.iter().any(|s| s == "javac app (main, 2 files)"), "{steps:?}");
    assert_eq!(run(), "one");
    assert_eq!(fs::read_to_string(f.out("t.app/classes/app.properties")).unwrap(), "version=1\n");
    assert!(f.steps_of_launch().is_empty());

    // A terminal build of the same sources writes the same classes: nothing to do.
    mvn(&["clean", "compile"]);
    let steps = f.steps_of_launch();
    assert!(!steps.iter().any(|s| s.starts_with("javac")), "{steps:?}");
    assert!(f.steps_of_launch().is_empty());

    // Classes of other sources: the ones that differ are compiled again, the unknown ones go.
    f.write("lib/src/main/java/l/L.java", &lib_named("two"));
    f.write("lib/src/main/java/l/Added.java", "package l;\npublic class Added {}\n");
    mvn(&["compile"]);
    assert_eq!(run(), "two");
    fs::remove_file(f.root.join("lib/src/main/java/l/Added.java")).unwrap();
    f.write("lib/src/main/java/l/L.java", &lib_named("three"));
    assert_eq!(f.steps_of_launch(), ["javac lib (main, 1 file)"]);
    assert_eq!(run(), "three");
    assert!(!f.out("t.lib/classes/l/Added.class").exists());

    // One class replaced and a resource filtered by another build, with the sources unchanged.
    fs::copy(f.out("t.app/classes/a/Other.class"), f.out("t.app/classes/a/A.class")).unwrap();
    f.write("app/target/classes/app.properties", "version=another\n");
    let steps = f.steps_of_launch();
    assert!(steps[0].contains(MAVEN_RESOURCES), "{steps:?}");
    assert_eq!(steps[1..], ["javac app (main, 1 of 2 files)"]);
    assert_eq!(run(), "three");
    assert_eq!(fs::read_to_string(f.out("t.app/classes/app.properties")).unwrap(), "version=1\n");
    assert!(f.steps_of_launch().is_empty());
}

#[test]
fn a_class_among_the_resources_stays_in_the_output() {
    let Some(f) = Fixture::new(&[
        ("app/src/main/java/a/A.java", "package a;\npublic class A {}\n"),
        ("app/src/main/resources/templates/T.class", "bytes"),
    ]) else {
        return;
    };
    f.steps_of_launch();
    let copy = f.out("t.app/classes/templates/T.class");
    assert!(copy.is_file());
    assert!(f.steps_of_launch().is_empty());
    assert!(copy.is_file());
}

#[test]
fn a_class_another_plugin_put_into_the_output_stays_there() {
    let Some(f) =
        Fixture::new(&[("lib/src/main/java/l/L.java", &lib_named("one")), ("app/src/main/java/a/A.java", PRINTS_LIB)])
    else {
        return;
    };
    f.steps_of_launch();
    // As `dependency:unpack` does: no source of the module compiles to it.
    let unpacked = f.out("t.app/classes/l/L.class");
    fs::create_dir_all(unpacked.parent().unwrap()).unwrap();
    fs::copy(f.out("t.lib/classes/l/L.class"), &unpacked).unwrap();
    assert!(f.steps_of_launch().is_empty());
    assert!(unpacked.is_file());

    let on_event = |_: BuildEvent| {};
    let app = f.root.join("app");
    let target = Target::Launch { module: &app, test: false, include_provided: false };
    let rebuilt = f.java_build(&[]).build(target, BuildKind::Rebuild, &CancellationToken::new(), &on_event).unwrap();
    assert!(matches!(rebuilt, Built::Done(outputs) if outputs.failure.is_none()));
    assert!(unpacked.is_file());
    assert!(f.out("t.app/classes/a/A.class").is_file());
}

#[test]
fn projects_that_share_an_output_folder_keep_folders_of_their_own_in_the_cache() {
    let shared = |pom: &str| {
        let build = "<build><outputDirectory>${project.basedir}/../classes</outputDirectory>";
        if pom.contains("<build>") {
            pom.replace("<build>", build)
        } else {
            pom.replace("</project>", &format!("{build}</build></project>"))
        }
    };
    let Some(f) = Fixture::new(&[
        ("lib/pom.xml", &shared(LIB_POM)),
        ("app/pom.xml", &shared(APP_POM)),
        ("lib/src/main/java/l/L.java", &lib_named("one")),
        ("app/src/main/java/a/A.java", PRINTS_LIB),
        ("app/src/main/resources/app.properties", "a=1\n"),
    ]) else {
        return;
    };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    let out = model::output_root(&f.cache, f.key);
    assert_eq!(built.class_paths[..2], [out.join("t.app/classes"), out.join("t.lib/classes")]);
    assert_eq!(run_app(&built.class_paths), "one");
    assert!(!f.root.join("classes").exists());
    // The resources step runs for one project alone and must write to the same place.
    f.write("app/src/main/resources/app.properties", "a=22\n");
    f.steps_of_launch();
    assert_eq!(fs::read_to_string(out.join("t.app/classes/app.properties")).unwrap(), "a=22\n");
    assert!(!f.root.join("classes").exists());
    assert!(f.steps_of_launch().is_empty());
}

#[test]
fn a_project_the_language_server_compiles_in_place_moves_to_the_cache_and_back() {
    let Some(f) = Fixture::new(&[
        ("lib/src/main/java/l/L.java", &lib_named("one")),
        ("app/src/main/java/a/A.java", PRINTS_LIB),
        ("lib/.project", "<projectDescription/>"),
    ]) else {
        return;
    };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    let cached = model::output_root(&f.cache, f.key).join("t.lib/classes");
    assert_eq!(built.class_paths[..2], [f.out("t.app/classes"), cached.clone()]);
    assert_eq!(run_app(&built.class_paths), "one");

    fs::remove_file(f.root.join("lib/.project")).unwrap();
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert_eq!(built.class_paths[..2], [f.out("t.app/classes"), f.out("t.lib/classes")]);
    assert_eq!(run_app(&built.class_paths), "one");
    assert!(!cached.exists(), "the output nothing uses any more is removed");
}

#[test]
fn deletes_the_output_of_a_resource_removed_from_the_sources() {
    let Some(f) = Fixture::new(&[
        ("app/src/main/java/a/A.java", "package a;\npublic class A {}\n"),
        ("app/src/main/resources/app.properties", "version=${project.version}\n"),
        ("app/src/main/resources/META-INF/spring.factories", "a.A\n"),
    ]) else {
        return;
    };
    assert_eq!(f.launch(false).failure, None);
    assert_eq!(fs::read_to_string(f.out("t.app/classes/META-INF/spring.factories")).unwrap(), "a.A\n");
    assert!(f.steps_of_launch().is_empty());

    // A deleted resource leaves no copy behind: the launch would read a file the sources no longer have.
    fs::remove_file(f.root.join("app/src/main/resources/META-INF/spring.factories")).unwrap();
    let steps = f.steps_of_launch();
    assert!(steps.iter().any(|s| s.contains(MAVEN_RESOURCES)), "{steps:?}");
    assert!(!f.out("t.app/classes/META-INF/spring.factories").exists(), "the removed resource stays on the classpath");
    // The resource that is still there keeps its copy, and a launch with nothing changed runs nothing.
    assert_eq!(fs::read_to_string(f.out("t.app/classes/app.properties")).unwrap(), "version=1\n");
    assert!(f.steps_of_launch().is_empty());
}

#[test]
fn recompiles_the_classes_an_api_change_reaches() {
    let Some(f) = Fixture::new(&[
        ("lib/src/main/java/l/Base.java", "package l;\npublic class Base { public int m() { return 1; } }\n"),
        ("lib/src/main/java/l/Sub.java", "package l;\npublic class Sub extends Base {}\n"),
        ("lib/src/main/java/l/User.java", "package l;\nclass User { int u(Sub s) { return s.m(); } }\n"),
        ("lib/src/main/java/l/Const.java", "package l;\npublic class Const { public static final int X = 1; }\n"),
        ("lib/src/main/java/l/ConstUser.java", "package l;\nclass ConstUser { int c() { return Const.X; } }\n"),
        ("lib/src/main/java/l/Other.java", "package l;\npublic class Other { public int o() { return 1; } }\n"),
        ("app/src/main/java/a/A.java", "package a;\nclass A { int a() { return new l.Other().o(); } }\n"),
        ("app/src/main/java/a/B.java", "package a;\nclass B { static final int Y = l.Const.X; }\n"),
        ("app/src/main/java/a/C.java", "package a;\nclass C { int c() { return B.Y; } }\n"),
    ]) else {
        return;
    };
    assert_eq!(f.steps_of_launch()[1..], ["javac lib (main, 6 files)", "javac app (main, 3 files)"]);

    // A body change: that class only, and nothing downstream.
    f.write("lib/src/main/java/l/Other.java", "package l;\npublic class Other { public int o() { return 2; } }\n");
    assert_eq!(f.steps_of_launch(), ["javac lib (main, 1 of 6 files)"]);

    // An API change reaches the classes that use the class or a subclass of it.
    f.write(
        "lib/src/main/java/l/Base.java",
        "package l;\npublic class Base { public int m() { return 1; } public int n() { return 2; } }\n",
    );
    assert_eq!(f.steps_of_launch(), ["javac lib (main, 1 of 6 files)", "javac lib (main, 2 of 6 files)"]);

    // Across modules: only the classes that use it.
    f.write(
        "lib/src/main/java/l/Other.java",
        "package l;\npublic class Other { public int o() { return 2; } public void p() {} }\n",
    );
    assert_eq!(f.steps_of_launch(), ["javac lib (main, 1 of 6 files)", "javac app (main, 1 of 3 files)"]);

    // A compile-time constant is copied into its uses, and the constants made of it into theirs.
    f.write("lib/src/main/java/l/Const.java", "package l;\npublic class Const { public static final int X = 2; }\n");
    assert_eq!(
        f.steps_of_launch(),
        [
            "javac lib (main, 1 of 6 files)",
            "javac lib (main, 1 of 6 files)",
            "javac app (main, 1 of 3 files)",
            "javac app (main, 1 of 3 files)"
        ]
    );
    // A removed one fails a class that has only its value.
    f.write("lib/src/main/java/l/Const.java", "package l;\npublic class Const {}\n");
    assert!(f.launch(false).failure.expect("fails").contains("ConstUser.java"));
    f.write("lib/src/main/java/l/Const.java", "package l;\npublic class Const { public static final int X = 2; }\n");
    assert_eq!(f.launch(false).failure, None);

    // A removed method fails the classes that still call it.
    f.write("lib/src/main/java/l/Base.java", "package l;\npublic class Base { public int n() { return 2; } }\n");
    let failed = f.launch(false);
    assert!(failed.failure.expect("fails").contains("User.java"));
}
