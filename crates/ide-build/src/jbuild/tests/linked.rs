//! Linked projects in place of their installed artifacts.

use super::{Fixture, JAR, ROOT_POM, build_output_tail, run_app, standalone_pom, tools, write};
use crate::compile::{BuildEvent, BuildKind};
use crate::jbuild::build::{compile_dependencies, state_path};
use crate::jbuild::model::{CompilerConfig, ProjectModel, SourceSet};
use crate::jbuild::reactors::Nesting;
use crate::jbuild::tests::processors::PROCESSOR_IMPORTS;
use crate::jbuild::{Built, FallbackEncoding, JavaBuild, JavaBuildService, Reactor, Target, model};
use crate::{BuildModel, maven};
use ide_core::{CancellationToken, needs};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Mutex as StdMutex};

/// #9365: independent Maven projects linked side by side (no aggregator POM), each its own reactor,
/// with a private local repository in front of the user's (`maven.repo.local.tail`, Maven 3.9).
/// `installed` POMs are put into that repository first, built from `CORE_JAR` as their sources.
pub(super) fn workspace(projects: &[(&str, String)], installed: &[String], files: &[(&str, &str)]) -> Option<Fixture> {
    let (home, mvn) = tools()?;
    let user_repo = dirs::home_dir()?.join(".m2/repository");
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let repo = root.join(".repo");
    let options =
        [format!("-Dmaven.repo.local={}", repo.display()), format!("-Dmaven.repo.local.tail={}", user_repo.display())];
    for (i, pom) in installed.iter().enumerate() {
        let staging = root.join(".staging").join(i.to_string());
        write(&staging, "pom.xml", pom);
        write(&staging, "src/main/java/c/C.java", CORE_JAR);
        let status = std::process::Command::new(&mvn)
            .args(["-q", "-B", "install", "-DskipTests"])
            .args(&options)
            .current_dir(&staging)
            .env("JAVA_HOME", &home)
            .status()
            .unwrap();
        if !status.success() {
            needs::skipped("maven-central", "mvn install failed (offline?)");
            return None;
        }
    }
    for (dir, pom) in projects {
        write(&root, &format!("{dir}/pom.xml"), pom);
    }
    for (rel, text) in files {
        write(&root, rel, text);
    }
    let cache = root.join(".cache");
    let settings = ide_core::settings::MavenSettings {
        linked_projects: projects.iter().map(|(dir, _)| format!("{dir}/pom.xml")).collect(),
        ..Default::default()
    };
    let mut model = crate::load_linked(&root, &cache, Some(repo), &settings, &Default::default(), &Default::default());
    for p in &mut model.maven.as_mut().unwrap().projects {
        p.command = mvn.to_string_lossy().into_owned();
        p.options.extend(options.iter().cloned());
        p.env.insert("JAVA_HOME".into(), home.to_string_lossy().into_owned());
    }
    Some(Fixture {
        _tmp: tmp,
        root,
        cache,
        model,
        key: "app",
        service: JavaBuildService::default(),
        events: StdMutex::default(),
    })
}

const CORE_JAR: &str = "package c;\npublic class C { public static String name() { return \"jar\"; } }\n";

pub(super) const CORE_SRC: &str =
    "package c;\npublic class C { public static String name() { return \"workspace\"; } }\n";

pub(super) const APP_SRC: &str =
    "package a;\npublic class A { public static void main(String[] args) { System.out.println(c.C.name()); } }\n";

pub(super) const SOURCES: [(&str, &str); 2] =
    [("core/src/main/java/c/C.java", CORE_SRC), ("app/src/main/java/a/A.java", APP_SRC)];

pub(super) fn is_installed_core(entry: &Path) -> bool {
    entry.to_string_lossy().contains(".repo")
        && entry.file_name().is_some_and(|n| n.to_string_lossy().starts_with("core-"))
}

#[test]
fn a_launch_runs_linked_workspace_projects_instead_of_their_installed_snapshots() {
    let core = standalone_pom("core", "1.0-SNAPSHOT", &[]);
    let projects = [("core", core.clone()), ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"]))];
    // The SNAPSHOT is in the local repository too, built from older sources.
    let Some(f) = workspace(&projects, &[core], &SOURCES) else { return };
    let core_out = f.out("t.core/classes");
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    // The workspace project is built (it never was) and runs from its output, not the installed jar.
    assert!(core_out.join("c/C.class").is_file(), "{:?}", f.steps());
    assert!(built.class_paths.contains(&core_out), "{:?}", built.class_paths);
    assert!(!built.class_paths.iter().any(|p| is_installed_core(p)), "{:?}", built.class_paths);
    assert_eq!(run_app(&built.class_paths), "workspace");
    assert_eq!(f.java_build(&[]).recorded_launch(&f.root.join("app"), false, false), Some(built.class_paths));

    // Unchanged: nothing compiles. A body change compiles the workspace project alone.
    assert_eq!(f.steps_of_launch(), Vec::<String>::new());
    f.write("core/src/main/java/c/C.java", &CORE_SRC.replace("workspace", "workspace 2"));
    assert_eq!(f.steps_of_launch(), ["javac core (main, 1 file)"]);
    assert_eq!(run_app(&f.launch(false).class_paths), "workspace 2");
    // An API change reaches the project that uses it, across the two builds.
    f.write("core/src/main/java/c/C.java", "package c;\npublic class C { public static void name() {} }\n");
    let failed = f.launch(false);
    assert!(failed.failure.as_deref().is_some_and(|e| e.contains("'void' type not allowed")), "{failed:?}");
    // A failure in the linked project and one in the project using it are both reported.
    f.write(
        "core/src/main/java/c/C.java",
        "package c;\npublic class C { public static void name() { int x = \"s\"; } }\n",
    );
    let failure = f.launch(false).failure.unwrap_or_default();
    assert!(failure.contains("C.java") && failure.contains("A.java"), "{failure}");
}

#[test]
fn a_launch_builds_a_linked_project_that_was_never_installed() {
    let projects = [
        ("core", standalone_pom("core", "1.0-SNAPSHOT", &[])),
        ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"])),
    ];
    let Some(f) = workspace(&projects, &[], &SOURCES) else { return };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert_eq!(run_app(&built.class_paths), "workspace");
}

/// #13601: the build state of a project linked from outside the root was written into the project.
#[test]
fn a_project_linked_from_outside_the_root_gets_no_build_state() {
    let cache = Path::new("cache");
    let base = cache.join("java-build");
    assert_eq!(model::reactor_dir(cache, ""), base.join("_root"));
    assert_eq!(model::reactor_dir(cache, "a/b"), base.join("a/b"));
    let elsewhere = tempfile::tempdir().unwrap();
    let core = dunce::canonicalize(elsewhere.path()).unwrap().join("core").to_string_lossy().replace('\\', "/");
    let outside = [core.as_str(), "../core", "../other"].map(|dir| model::reactor_dir(cache, dir));
    for dir in &outside {
        assert_eq!(dir.parent(), Some(base.join("_linked").as_path()));
    }
    assert!(outside[0] != outside[1] && outside[1] != outside[2]);

    let projects = [
        (core.as_str(), standalone_pom("core", "1.0-SNAPSHOT", &[])),
        ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"])),
    ];
    let source = format!("{core}/src/main/java/c/C.java");
    let files = [(source.as_str(), CORE_SRC), SOURCES[1]];
    let Some(f) = workspace(&projects, &[], &files) else { return };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert_eq!(run_app(&built.class_paths), "workspace");
    let mut left: Vec<_> =
        fs::read_dir(&core).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["pom.xml", "src", "target"]);
    assert_eq!(f.steps_of_launch(), Vec::<String>::new());
}

#[test]
fn a_launch_builds_a_chain_of_linked_projects_that_were_never_installed_once_each() {
    // Linked in the order that prepares `core` before the `helper` it uses.
    let projects = [
        ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"])),
        ("core", standalone_pom("core", "1.0-SNAPSHOT", &["helper:1"])),
        ("helper", standalone_pom("helper", "1", &[])),
    ];
    let files = [
        ("helper/src/main/java/helpers/Helper.java", HELPER_SRC),
        ("core/src/main/java/c/C.java", CORE_HELPER_SRC),
        ("app/src/main/java/a/A.java", APP_SRC),
    ];
    let Some(f) = workspace(&projects, &[], &files) else { return };
    f.steps();
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert_eq!(run_app(&built.class_paths), "helper dependency", "{:?}", built.class_paths);
    let steps = f.steps();
    assert_eq!(steps.iter().filter(|s| s.starts_with("javac helper")).count(), 1, "{steps:?}");

    // Building `core` alone prepares `app` again, which keeps the classpath it last built with.
    f.build(Target::Module(&f.root.join("core")));
    assert_eq!(f.java_build(&[]).recorded_launch(&f.root.join("app"), false, false), Some(built.class_paths));
}

#[test]
fn a_linked_project_whose_prepare_run_needs_another_linked_project_is_prepared_again() {
    // Maven itself resolves `core`'s dependencies while preparing it (`dependency:properties`),
    // so its first prepare run, before `helper` is prepared, fails.
    let core = standalone_pom("core", "1.0-SNAPSHOT", &["helper:1"]).replace(
        "</project>",
        "<build><plugins><plugin><artifactId>maven-dependency-plugin</artifactId><version>3.8.1</version>\
         <executions><execution><goals><goal>properties</goal></goals></execution></executions></plugin></plugins>\
         </build></project>",
    );
    let projects = [
        ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"])),
        ("core", core),
        ("helper", standalone_pom("helper", "1", &[])),
    ];
    let files = [
        ("helper/src/main/java/helpers/Helper.java", HELPER_SRC),
        ("core/src/main/java/c/C.java", CORE_HELPER_SRC),
        ("app/src/main/java/a/A.java", APP_SRC),
    ];
    let Some(f) = workspace(&projects, &[], &files) else { return };
    assert_eq!(launch_output(&f), "helper dependency");
}

#[test]
fn a_launch_keeps_the_jar_of_a_linked_project_that_skips_its_main_compile() {
    let core = standalone_pom("core", "1.0-SNAPSHOT", &[]);
    let linked = core.replace(
        "</project>",
        "<build><plugins><plugin><artifactId>maven-compiler-plugin</artifactId><configuration>\
         <skipMain>true</skipMain></configuration></plugin></plugins></build></project>",
    );
    let projects = [("core", linked), ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"]))];
    let Some(f) = workspace(&projects, &[core], &SOURCES) else { return };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert!(built.class_paths.iter().any(|p| is_installed_core(p)), "{:?}", built.class_paths);
    assert_eq!(run_app(&built.class_paths), "jar");
    assert!(
        built.messages.iter().any(|m| m.text == "core runs from its installed jar: its main compile is skipped"),
        "{:?}",
        built.messages
    );
}

#[test]
fn a_prepare_run_that_needs_a_linked_jar_as_an_archive_falls_back_to_the_installed_jar() {
    // `app` unpacks `core`'s jar while preparing: `core`'s classes folder is no archive.
    let core = standalone_pom("core", "1.0-SNAPSHOT", &[]);
    let app = standalone_pom("app", "1", &["core:1.0-SNAPSHOT"]).replace(
        "</project>",
        "<build><plugins><plugin><artifactId>maven-dependency-plugin</artifactId><version>3.8.1</version>\
         <executions><execution><phase>generate-sources</phase><goals><goal>unpack</goal></goals><configuration>\
         <artifactItems><artifactItem><groupId>t</groupId><artifactId>core</artifactId><version>1.0-SNAPSHOT</version>\
         </artifactItem></artifactItems><outputDirectory>${project.build.directory}/unpacked</outputDirectory>\
         </configuration></execution></executions></plugin></plugins></build></project>",
    );
    let projects = [("core", core.clone()), ("app", app)];
    let Some(f) = workspace(&projects, &[core], &SOURCES) else { return };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert!(built.class_paths.iter().any(|p| is_installed_core(p)), "{:?}", built.class_paths);
    assert_eq!(run_app(&built.class_paths), "jar");
    // `app` doesn't use `core`'s outputs, so `core` is offered `app` once; after that, `app`'s
    // fallback model is reused, not prepared twice on every launch.
    f.launch(false);
    assert_eq!(f.steps_of_launch(), Vec::<String>::new());
    // A launch that reuses that model still says why.
    f.events.lock().unwrap().clear();
    f.launch(false);
    let output = build_output_tail(&f.events.lock().unwrap());
    assert!(output.contains("prepared again with the linked projects' installed jars"), "{output}");
}

#[test]
fn a_launch_keeps_a_classifier_jar_of_a_linked_project() {
    for (kind, classifier) in [("jar", "extra"), ("test-jar", "integration-tests")] {
        let core = standalone_pom("core", "1.0-SNAPSHOT", &[]);
        let app = standalone_pom("app", "1", &["core:1.0-SNAPSHOT"]).replace(
            "</dependency>",
            &format!("<type>{kind}</type><classifier>{classifier}</classifier></dependency>"),
        );
        let projects = [("core", core.clone()), ("app", app)];
        // The linked project has test output, but only the installed classifier jar supplies c.C.
        let mut files = SOURCES.to_vec();
        files.push(("core/src/test/java/c/T.java", "package c; public class T {}"));
        let Some(f) = workspace(&projects, &[core], &files) else { return };
        let installed = f.root.join(".repo/t/core/1.0-SNAPSHOT");
        let jar = format!("core-1.0-SNAPSHOT-{classifier}.jar");
        fs::copy(installed.join("core-1.0-SNAPSHOT.jar"), installed.join(&jar)).unwrap();
        let built = f.launch(false);
        assert_eq!(built.failure, None, "{kind}: {:?}", built.messages);
        assert!(built.class_paths.iter().any(|p| p.ends_with(&jar)), "{:?}", built.class_paths);
        assert_eq!(run_app(&built.class_paths), "jar");
    }
}

/// A processor generating `a.Gen` whose `TEXT` is the Java expression `text`.
pub(super) fn generating_processor(text: &str) -> String {
    format!(
        "{PROCESSOR_IMPORTS}@SupportedAnnotationTypes(\"*\")\npublic class P extends AbstractProcessor {{\n  private boolean done;\n  @Override public SourceVersion getSupportedSourceVersion() {{ return SourceVersion.latestSupported(); }}\n  @Override public boolean process(Set<? extends TypeElement> annotations, RoundEnvironment env) {{\n    if (done) return false;\n    done = true;\n    try (Writer w = processingEnv.getFiler().createSourceFile(\"a.Gen\").openWriter()) {{\n      w.write(\"package a;\\npublic class Gen {{ public static final String TEXT = \\\"\" + ({text}) + \"\\\"; }}\\n\");\n    }} catch (Exception ex) {{ throw new RuntimeException(ex); }}\n    return false;\n  }}\n}}\n"
    )
}

const RESOURCE_TEXT: &str = "new java.util.Scanner(P.class.getResourceAsStream(\"/proc/text.txt\")).nextLine()";

/// Linked `proc` (never installed, `processor` as its source, `proc/text.txt` holding "first") and
/// `app` printing what it generates. `app` loads it from `annotationProcessorPaths` when
/// `processor_path`, else from its classpath, as a dependency.
fn processor_workspace(processor_path: bool, processor: &str) -> Option<Fixture> {
    let app = if processor_path {
        standalone_pom("app", "1", &[]).replace(
            "</project>",
            "<build><plugins><plugin><artifactId>maven-compiler-plugin</artifactId><configuration>\
             <annotationProcessorPaths><path><groupId>t</groupId><artifactId>proc</artifactId><version>1</version>\
             </path></annotationProcessorPaths></configuration></plugin></plugins></build></project>",
        )
    } else {
        standalone_pom("app", "1", &["proc:1"])
    };
    // As processor projects do: their own service file names a class javac hasn't compiled yet.
    let proc = standalone_pom("proc", "1", &[])
        .replace("</properties>", "<maven.compiler.proc>none</maven.compiler.proc></properties>");
    let projects = [("proc", proc), ("app", app)];
    let files = [
        ("proc/src/main/java/proc/P.java", processor),
        ("proc/src/main/resources/proc/text.txt", "first\n"),
        ("proc/src/main/resources/META-INF/services/javax.annotation.processing.Processor", "proc.P\n"),
        (
            "app/src/main/java/a/A.java",
            "package a;\npublic class A { public static void main(String[] args) { System.out.println(Gen.TEXT); } }\n",
        ),
    ];
    workspace(&projects, &[], &files)
}

/// Builds the launch of `app`, which must succeed, and returns what it prints.
pub(super) fn launch_output(f: &Fixture) -> String {
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    run_app(&built.class_paths)
}

#[test]
fn a_launch_builds_a_linked_processor_first_and_recompiles_its_users_when_it_changes() {
    let Some(f) = processor_workspace(true, &generating_processor("\"first\"")) else { return };
    assert_eq!(launch_output(&f), "first");
    // A body change of the processor: the project using it compiles again, with the new processor.
    f.write("proc/src/main/java/proc/P.java", &generating_processor("\"second\""));
    assert_eq!(launch_output(&f), "second");
}

#[test]
fn a_processor_on_the_classpath_recompiles_its_users_when_it_changes() {
    let Some(f) = processor_workspace(false, &generating_processor("\"first\"")) else { return };
    assert_eq!(launch_output(&f), "first");
    f.write("proc/src/main/java/proc/P.java", &generating_processor("\"second\""));
    assert_eq!(launch_output(&f), "second");
}

#[test]
fn a_processor_change_leaves_a_project_with_processing_off_alone() {
    let Some(f) = processor_workspace(true, &generating_processor("\"first\"")) else { return };
    // `app` keeps the processor path, with processing off.
    let pom = fs::read_to_string(f.root.join("app/pom.xml")).unwrap();
    f.write(
        "app/pom.xml",
        &pom.replace("</properties>", "<maven.compiler.proc>none</maven.compiler.proc></properties>"),
    );
    f.write("app/src/main/java/a/A.java", APP_SRC.replace("c.C.name()", "\"off\"").as_str());
    assert_eq!(launch_output(&f), "off");
    f.write("proc/src/main/java/proc/P.java", &generating_processor("\"second\""));
    f.steps();
    assert_eq!(launch_output(&f), "off");
    let steps = f.steps();
    assert!(!steps.iter().any(|s| s.starts_with("javac app")), "{steps:?}");
}

#[test]
fn a_processor_resource_change_recompiles_its_users() {
    let Some(f) = processor_workspace(true, &generating_processor(RESOURCE_TEXT)) else { return };
    assert_eq!(launch_output(&f), "first");
    f.write("proc/src/main/resources/proc/text.txt", "second\n");
    assert_eq!(launch_output(&f), "second");
}

#[test]
fn a_launch_keeps_the_installed_tests_jar_when_the_ide_does_not_build_the_tests() {
    keeps_the_installed_tests_jar(
        "</project>",
        "<build><plugins><plugin><artifactId>maven-resources-plugin</artifactId><executions><execution>\
         <id>test-sources</id><phase>generate-test-sources</phase><goals><goal>copy-resources</goal></goals>\
         <configuration><outputDirectory>${project.build.directory}/generated-test-sources/copied</outputDirectory>\
         <resources><resource><directory>src/test/templates</directory></resource></resources></configuration>\
         </execution></executions></plugin></plugins></build></project>",
    );
}

#[test]
fn a_launch_keeps_the_installed_tests_jar_when_test_compilation_is_skipped() {
    keeps_the_installed_tests_jar("</properties>", "<maven.test.skip>true</maven.test.skip></properties>");
}

/// `core`'s linked POM has `from` replaced with `to`, which keeps the IDE from building its
/// tests: its main classes come from the workspace, its tests jar stays installed.
fn keeps_the_installed_tests_jar(from: &str, to: &str) {
    let core = standalone_pom("core", "1.0-SNAPSHOT", &[]);
    let linked_core = core.replace(from, to);
    let app = standalone_pom("app", "1", &["core:1.0-SNAPSHOT"]).replace(
        "<version>1.0-SNAPSHOT</version></dependency>",
        "<version>1.0-SNAPSHOT</version></dependency><dependency><groupId>t</groupId><artifactId>core</artifactId>\
         <version>1.0-SNAPSHOT</version><classifier>tests</classifier></dependency>",
    );
    let projects = [("core", linked_core), ("app", app)];
    let mut files = SOURCES.to_vec();
    files.push(("core/src/test/java/c/T.java", "package c;\npublic class T {}\n"));
    let Some(f) = workspace(&projects, &[core], &files) else { return };
    let installed = f.root.join(".repo/t/core/1.0-SNAPSHOT");
    fs::copy(installed.join("core-1.0-SNAPSHOT.jar"), installed.join("core-1.0-SNAPSHOT-tests.jar")).unwrap();
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert!(built.class_paths.iter().any(|p| p.ends_with("core-1.0-SNAPSHOT-tests.jar")), "{:?}", built.class_paths);
    assert!(built.class_paths.contains(&f.out("t.core/classes")));
    assert!(!built.class_paths.contains(&f.out("t.core/test-classes")));
}

#[test]
fn a_launch_keeps_the_jar_of_another_version_than_the_workspace_project() {
    let projects =
        [("core", standalone_pom("core", "2.0-SNAPSHOT", &[])), ("app", standalone_pom("app", "1", &["core:1.0"]))];
    let Some(f) = workspace(&projects, &[standalone_pom("core", "1.0", &[])], &SOURCES) else { return };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert!(built.class_paths.iter().any(|p| p.ends_with("t/core/1.0/core-1.0.jar")), "{:?}", built.class_paths);
    assert!(!model::output_root(&f.cache, "core").exists());
    assert_eq!(run_app(&built.class_paths), "jar");
}

/// Puts `t:helper:1` (`helpers.Helper.name()` returns "helper dependency") into the fixture's repository.
fn install_helper(f: &Fixture) {
    let helper = f.root.join(".repo/t/helper/1");
    f.write(".repo/t/helper/1/helper-1.pom", &standalone_pom("helper", "1", &[]));
    f.write(
        ".helper/Helper.java",
        "package helpers; public class Helper { public static String name() { return \"helper dependency\"; } }",
    );
    let (home, _) = tools().unwrap();
    let classes = f.root.join(".helper/classes");
    fs::create_dir_all(&classes).unwrap();
    let javac = std::process::Command::new(home.join("bin/javac"))
        .arg("-d")
        .arg(&classes)
        .arg(f.root.join(".helper/Helper.java"))
        .status();
    assert!(javac.unwrap().success());
    let jar = std::process::Command::new(home.join("bin/jar"))
        .arg("cf")
        .arg(helper.join("helper-1.jar"))
        .arg("-C")
        .arg(classes)
        .arg(".")
        .status();
    assert!(jar.unwrap().success());
}

const HELPER_SRC: &str =
    "package helpers; public class Helper { public static String name() { return \"helper dependency\"; } }";

const CORE_HELPER_SRC: &str =
    "package c; public class C { public static String name() { return helpers.Helper.name(); } }";

/// The launch runs with the classpath Maven resolves from the linked project's POM, and so does
/// a launch that doesn't build.
fn assert_runs_with_helper(f: &Fixture) {
    let built = f.launch(false);
    assert!(built.failure.is_none(), "{:?}", built.messages);
    assert_eq!(run_app(&built.class_paths), "helper dependency", "{:?}", built.class_paths);
    assert!(built.class_paths.iter().any(|p| p.ends_with("t/helper/1/helper-1.jar")), "{:?}", built.class_paths);
    assert!(!built.class_paths.iter().any(|p| is_installed_core(p)), "{:?}", built.class_paths);
    assert_eq!(f.java_build(&[]).recorded_launch(&f.root.join("app"), false, false), Some(built.class_paths));
}

#[test]
fn a_launch_resolves_a_dependency_the_linked_pom_adds_to_the_installed_one() {
    let core = standalone_pom("core", "1.0-SNAPSHOT", &[]);
    let projects = [("core", core.clone()), ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"]))];
    let Some(f) = workspace(&projects, &[core], &SOURCES) else { return };
    assert_eq!(run_app(&f.launch(false).class_paths), "workspace");

    install_helper(&f);
    f.write("core/pom.xml", &standalone_pom("core", "1.0-SNAPSHOT", &["helper:1"]));
    f.write("core/src/main/java/c/C.java", CORE_HELPER_SRC);
    assert_runs_with_helper(&f);
}

#[test]
fn a_launch_resolves_a_dependency_of_a_profile_active_only_in_the_linked_reactor() {
    // The installed POM is the workspace POM, byte for byte; its profile is active only where
    // the linked project builds (`core/.mvn/maven.config`).
    let core = standalone_pom("core", "1.0-SNAPSHOT", &[]).replace(
        "</project>",
        "<profiles><profile><id>with-helper</id><dependencies><dependency><groupId>t</groupId>\
         <artifactId>helper</artifactId><version>1</version></dependency></dependencies></profile></profiles></project>",
    );
    let projects = [("core", core.clone()), ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"]))];
    let files = [
        ("core/src/main/java/c/C.java", CORE_HELPER_SRC),
        ("core/.mvn/maven.config", "-Pwith-helper\n"),
        ("app/src/main/java/a/A.java", APP_SRC),
    ];
    let Some(f) = workspace(&projects, &[core], &files) else { return };
    install_helper(&f);
    assert_runs_with_helper(&f);
}

#[test]
fn a_launch_builds_a_workspace_project_of_another_reactor() {
    // `core` is a module of the `libs` aggregator; `app` stands alone beside it.
    let libs = "<project><modelVersion>4.0.0</modelVersion><groupId>t</groupId><artifactId>libs</artifactId>\
                <version>1</version><packaging>pom</packaging><modules><module>core</module></modules></project>";
    let core = standalone_pom("core", "1.0-SNAPSHOT", &[]);
    let projects = [("libs", libs.to_owned()), ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"]))];
    let mut files = vec![("libs/core/pom.xml", core.as_str())];
    files.extend([("libs/core/src/main/java/c/C.java", CORE_SRC), ("app/src/main/java/a/A.java", APP_SRC)]);
    let Some(f) = workspace(&projects, std::slice::from_ref(&core), &files) else { return };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    let out = f.out("t.core/classes");
    assert!(built.class_paths.contains(&out), "{:?}", built.class_paths);
    assert_eq!(run_app(&built.class_paths), "workspace");
}

#[test]
fn a_launch_says_why_a_workspace_project_depending_on_it_keeps_its_jar() {
    // `core` and `app` each depend on the other's installed jar: `core`'s build would wait for
    // `app`'s, so `app` keeps its jar inside it, and says so.
    let core = standalone_pom("core", "1.0-SNAPSHOT", &["app:1"]);
    let projects = [("core", core.clone()), ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"]))];
    let Some(f) = workspace(&projects, &[standalone_pom("app", "1", &[]), core], &SOURCES) else { return };
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert!(
        built.messages.iter().any(|m| m.text == "app runs from its installed jar: its build depends on this one"),
        "{:?}",
        built.messages
    );
    // The launch's output says it too.
    let output = build_output_tail(&f.events.lock().unwrap());
    assert!(output.contains("app runs from its installed jar: its build depends on this one"), "{output}");
    assert_eq!(run_app(&built.class_paths), "workspace");
}

#[test]
fn concurrent_launches_of_mutually_dependent_reactors_do_not_deadlock() {
    use std::sync::{Condvar, mpsc};
    use std::time::Duration;

    let core = standalone_pom("core", "1.0-SNAPSHOT", &["app:1"]);
    let projects = [("core", core.clone()), ("app", standalone_pom("app", "1", &["core:1.0-SNAPSHOT"]))];
    let Some(f) = workspace(&projects, &[standalone_pom("app", "1", &[]), core], &SOURCES) else { return };
    f.write(".repo/t/app/1/app-1.pom", &projects[1].1);
    let fixture = Arc::new(f);
    let preparing = Arc::new((Mutex::new(0), Condvar::new()));
    let (send, receive) = mpsc::channel();
    let mut launches = Vec::new();
    for module in ["app", "core"] {
        let (fixture, preparing, send) = (fixture.clone(), preparing.clone(), send.clone());
        launches.push(std::thread::spawn(move || {
            let first_prepare = std::sync::atomic::AtomicBool::new(true);
            let on_event = |event| {
                if matches!(event, BuildEvent::Progress { ref message, .. } if message.starts_with("Generating sources"))
                    && first_prepare.swap(false, std::sync::atomic::Ordering::Relaxed)
                {
                    let (count, ready) = &*preparing;
                    let mut count = count.lock().unwrap();
                    *count += 1;
                    ready.notify_all();
                    // With per-reactor locks only, both launches already hold their first lock.
                    drop(ready.wait_timeout_while(count, Duration::from_secs(3), |n| *n < 2).unwrap());
                }
            };
            let module = fixture.root.join(module);
            let result = fixture.java_build(&[]).build_launch(
                &module, false, BuildKind::Build, &CancellationToken::new(), &on_event,
            );
            send.send(result).unwrap();
        }));
    }
    for _ in 0..launches.len() {
        // The launches run one after the other, and one alone can take a minute on a busy Windows runner.
        let result = receive.recv_timeout(Duration::from_secs(120)).expect("linked reactor launches deadlocked");
        let Built::Done(outputs) = result.unwrap() else { panic!("expected the IDE build to handle the reactor") };
        assert!(outputs.failure.is_none(), "{:?}", outputs.messages);
    }
    for launch in launches {
        launch.join().unwrap();
    }
}

#[test]
fn compile_dependencies_unlocks_independent_modules_in_parallel() {
    let project = |name: &str, cp: &[&str], proc_path: &[&str]| ProjectModel {
        group_id: "demo".into(),
        artifact_id: name.into(),
        dir: PathBuf::from(format!("/ws/{name}")),
        main: SourceSet {
            output: PathBuf::from(format!("/out/{name}/classes")),
            classpath: cp.iter().map(PathBuf::from).collect(),
            compiler: if proc_path.is_empty() {
                None
            } else {
                Some(CompilerConfig {
                    processor_path: Some(proc_path.iter().map(PathBuf::from).collect()),
                    ..Default::default()
                })
            },
            ..Default::default()
        },
        test: SourceSet {
            output: PathBuf::from(format!("/out/{name}/test-classes")),
            classpath: cp.iter().map(PathBuf::from).collect(),
            ..Default::default()
        },
        ..Default::default()
    };

    let base = project("base", &[], &[]);
    let proc_mod = project("proc", &[], &[]);
    let left = project("left", &["/out/base/classes"], &[]);
    let right = project("right", &["/out/base/classes"], &["/out/proc/classes"]);
    let app = project("app", &["/out/left/classes", "/out/right/classes"], &[]);

    let sets: Vec<(&ProjectModel, bool)> =
        vec![(&base, false), (&proc_mod, false), (&left, false), (&right, false), (&app, false), (&app, true)];
    let (remaining, dependents) = compile_dependencies(&sets);

    // base and proc have no upstream dependencies -> both start ready together.
    assert_eq!(remaining, vec![0, 0, 1, 2, 2, 3]);
    // Completing base unlocks left and decrements right; left and right do not depend on each other.
    assert_eq!(dependents[0], vec![2, 3]);
    assert_eq!(dependents[1], vec![3]);
    assert_eq!(dependents[2], vec![4, 5]);
    assert_eq!(dependents[3], vec![4, 5]);
    assert_eq!(dependents[4], vec![5]);
    assert!(dependents[5].is_empty());
}

/// An error makes the caller build with Maven or Gradle; the service must still work afterwards.
#[test]
fn a_build_works_again_after_a_compilation_panicked() {
    let project = |name: &str, classpath: &[&str]| ProjectModel {
        group_id: "demo".into(),
        artifact_id: name.into(),
        main: SourceSet {
            output: PathBuf::from(format!("/out/{name}/classes")),
            classpath: classpath.iter().map(PathBuf::from).collect(),
            ..Default::default()
        },
        ..Default::default()
    };
    for workers in [1, 2] {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let tmp = tempfile::tempdir().unwrap();
            let (base, app) = (project("base", &[]), project("app", &["/out/base/classes"]));
            let (service, model) = (JavaBuildService::default(), BuildModel::default());
            let build = JavaBuild {
                root: tmp.path(),
                model: &model,
                cache: tmp.path(),
                jar: Path::new(JAR),
                jar_version: "test",
                local_repo: None,
                ignored_maven_compile_goals: &[],
                javac_vm_options: &[],
                service: &service,
                jdk: &|_| None,
                javac_heap_mb: None,
                fallback_encoding: None,
            };
            let compile = |on_event: &(dyn Fn(BuildEvent) + Sync)| {
                build.compile_projects_with_workers(
                    Reactor::Maven(&maven::MavenProject::default()),
                    tmp.path(),
                    &[(&base, false), (&app, false)],
                    &HashMap::new(),
                    &BTreeSet::new(),
                    workers,
                    &CancellationToken::new(),
                    on_event,
                    &mut Vec::new(),
                    &mut Vec::new(),
                )
            };
            let panicked = compile(&|_| panic!("out of luck")).map_err(|e| e.message);
            let again = compile(&|_| {}).map_err(|e| e.message);
            send.send((panicked, again)).unwrap();
        });
        // With two workers `app` waits for `base`.
        let (panicked, again) = receive.recv_timeout(std::time::Duration::from_secs(20)).unwrap();
        assert_eq!(panicked, Err("compiling base panicked: out of luck".to_owned()));
        assert_eq!(again, Ok(false));
    }
}

#[test]
fn parallel_compilation_matches_sequential_outputs_byte_for_byte() {
    let Some(java_home) = needs::java_home() else { return };

    let tmp = tempfile::tempdir().unwrap();
    // The written classes come back with their real paths.
    let real = dunce::canonicalize(tmp.path()).unwrap();
    let root = real.as_path();
    write(
        root,
        "base/src/main/java/demo/Base.java",
        "package demo; public class Base { @Deprecated public static int old() { return 1; } public static int v() { return 1; } }\n",
    );
    write(
        root,
        "util/src/main/java/demo/Util.java",
        "package demo; public class Util { @Deprecated public static int old() { return 2; } public static int u() { return 2; } }\n",
    );
    write(
        root,
        "left/src/main/java/demo/Left.java",
        "package demo; public class Left { public static int v() { return Base.old() + 10; } }\n",
    );
    write(
        root,
        "right/src/main/java/demo/Right.java",
        "package demo; public class Right { public static int v() { return Base.v() + Util.old() + 20; } }\n",
    );
    write(
        root,
        "extra/src/main/java/demo/Extra.java",
        "package demo; public class Extra { public static class Inner { public static int v() { return 30; } } }\n",
    );
    write(
        root,
        "app/src/main/java/demo/App.java",
        "package demo; public class App { public static int total() { return Left.v() + Right.v() + Extra.Inner.v(); } }\n",
    );
    write(
        root,
        "app/src/test/java/demo/AppTest.java",
        "package demo; public class AppTest { public static int check() { return App.total(); } }\n",
    );

    let run = |label: &str, workers: usize| {
        let out_root = root.join(format!("out-{label}"));
        let cache = root.join(format!("cache-{label}"));
        let state_dir = cache.join("state");
        fs::create_dir_all(&state_dir).unwrap();

        let make_project = |name: &str, deps: &[&str], with_test: bool| {
            let dir = root.join(name);
            let cp: Vec<PathBuf> = deps.iter().map(|d| out_root.join(d).join("classes")).collect();
            let compiler =
                Some(CompilerConfig { compiler_args: vec!["-Xlint:deprecation".into()], ..Default::default() });
            ProjectModel {
                group_id: "demo".into(),
                artifact_id: name.into(),
                dir: dir.clone(),
                main: SourceSet {
                    source_roots: vec![dir.join("src/main/java")],
                    output: out_root.join(name).join("classes"),
                    classpath: cp.clone(),
                    compiler: compiler.clone(),
                    ..Default::default()
                },
                test: SourceSet {
                    source_roots: if with_test { vec![dir.join("src/test/java")] } else { Vec::new() },
                    output: out_root.join(name).join("test-classes"),
                    classpath: cp,
                    compiler: if with_test { compiler } else { None },
                    ..Default::default()
                },
                ..Default::default()
            }
        };

        let base = make_project("base", &[], false);
        let util = make_project("util", &[], false);
        let left = make_project("left", &["base"], false);
        let right = make_project("right", &["base", "util"], false);
        let extra = make_project("extra", &[], false);
        let app = make_project("app", &["base", "util", "left", "right", "extra"], true);

        let projects: Vec<(&ProjectModel, bool)> = vec![
            (&base, false),
            (&util, false),
            (&left, false),
            (&right, false),
            (&extra, false),
            (&app, false),
            (&app, true),
        ];
        let mut outputs = HashMap::new();
        for &(project, test) in &projects {
            outputs.insert(project.set(test).output.clone(), state_path(&state_dir, project, test, "compile"));
        }

        let service = JavaBuildService::default();
        let build_model = BuildModel::default();
        let maven_project = maven::MavenProject::default();
        let jdk = |_release: Option<u32>| Some(java_home.clone());
        let build = JavaBuild {
            root,
            model: &build_model,
            cache: &cache,
            jar: Path::new(JAR),
            jar_version: "test",
            local_repo: None,
            ignored_maven_compile_goals: &[],
            javac_vm_options: &[],
            service: &service,
            jdk: &jdk,
            javac_heap_mb: None,
            fallback_encoding: None,
        };
        let force = BTreeSet::new();
        let cancel = CancellationToken::new();
        let mut messages = Vec::new();
        let mut written_classes = Vec::new();
        let failed = build
            .compile_projects_with_workers(
                Reactor::Maven(&maven_project),
                &state_dir,
                &projects,
                &outputs,
                &force,
                workers,
                &cancel,
                &|_| {},
                &mut messages,
                &mut written_classes,
            )
            .unwrap();
        assert!(!failed, "{label} build failed: {messages:?}");

        let rel_written: Vec<PathBuf> =
            written_classes.iter().map(|p| p.strip_prefix(&out_root).unwrap().to_path_buf()).collect();
        let mut class_bytes: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
        fn collect(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    collect(base, &path, out);
                } else if path.extension().is_some_and(|e| e == "class") {
                    let rel = path.strip_prefix(base).unwrap().to_path_buf();
                    out.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        collect(&out_root, &out_root, &mut class_bytes);
        let msg_summary: Vec<_> = messages.into_iter().map(|m| (m.severity, m.path, m.range, m.text)).collect();
        service.servers.shutdown();
        (rel_written, msg_summary, class_bytes)
    };

    let (seq_written, seq_msgs, seq_classes) = run("seq", 1);
    let (par_written, par_msgs, par_classes) = run("par", 4);

    assert_eq!(seq_classes.len(), 8, "expected 8 compiled .class files (including Extra$Inner)");
    assert_eq!(par_written, seq_written, "written_classes must match in order");
    assert_eq!(par_msgs, seq_msgs, "diagnostics must match in order");
    assert!(seq_msgs.len() >= 2, "expected deprecation warnings from both left and right: {seq_msgs:?}");
    assert_eq!(par_classes, seq_classes, "compiled .class files must be byte-for-byte identical");
}

#[test]
fn maven_build_without_declared_encoding_falls_back_to_project_encoding() {
    // Empty rather than left out: Maven 3.10 and later default the property to UTF-8.
    let stripped_pom = ROOT_POM.replace(
        "<project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>",
        "<project.build.sourceEncoding></project.build.sourceEncoding>",
    );
    assert_ne!(ROOT_POM, stripped_pom);
    let Some(f) = Fixture::new(&[("pom.xml", &stripped_pom)]) else {
        return;
    };
    let (gbk_bytes, _, _) = encoding_rs::GBK.encode(
        "package app;\n// 中文注释\npublic class GbkOnly {\n    public static String msg() { return \"你好\"; }\n}\n",
    );
    let gbk_file = f.root.join("app/src/main/java/app/GbkOnly.java");
    fs::create_dir_all(gbk_file.parent().unwrap()).unwrap();
    fs::write(&gbk_file, gbk_bytes).unwrap();

    let target = Target::Launch { module: &f.root.join("app"), test: false, include_provided: false };
    let build_with = |fallback: Option<&str>| {
        let fallback_fn = |_: &Path| fallback.map(str::to_owned);
        let mut build = f.java_build(&[]);
        build.fallback_encoding = fallback.map(|_| &fallback_fn as FallbackEncoding<'_>);
        let on_event = |e: BuildEvent| f.events.lock().unwrap().push(e);
        match build.build(target, BuildKind::Build, &CancellationToken::new(), &on_event).unwrap() {
            Built::Done(outputs) => outputs,
            Built::Unsupported(reason) => panic!("unsupported: {reason}"),
        }
    };

    // With UTF-8 fallback, the GBK source fails to compile.
    let utf8_out = build_with(Some("UTF-8"));
    assert!(utf8_out.failure.is_some(), "expected UTF-8 build to reject GBK source");

    // Switching fallback to GBK invalidates the stamp and compiles cleanly.
    let gbk_out = build_with(Some("GBK"));
    assert_eq!(gbk_out.failure, None, "{:?}", gbk_out.messages);
    assert!(f.out("t.app/classes/app/GbkOnly.class").is_file());

    // Switching fallback back to UTF-8 invalidates the cached GBK build and fails again.
    let back_to_utf8 = build_with(Some("UTF-8"));
    assert!(back_to_utf8.failure.is_some(), "expected changing fallback back to UTF-8 to recompile and fail");
}

#[test]
fn relevant_maven_reactors_skips_unrelated_sibling_services() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app_pom = standalone_pom("app", "1", &["core:1.0-SNAPSHOT", "ranged:[1.0,2.0)"])
        .replace(
            "<version>1.0-SNAPSHOT</version></dependency>",
            "<version>1.0-SNAPSHOT</version><exclusions><exclusion><groupId>t</groupId>\
             <artifactId>excluded-svc</artifactId></exclusion></exclusions></dependency>",
        )
        .replace(
            "</project>",
            "<build><plugins><plugin><artifactId>maven-compiler-plugin</artifactId><configuration>\
             <annotationProcessorPaths><path><groupId>t</groupId><artifactId>proc</artifactId><version>1</version>\
             </path></annotationProcessorPaths></configuration></plugin></plugins></build></project>",
        );
    let core_pom = standalone_pom("core", "1.0-SNAPSHOT", &[]).replace(
        "</project>",
        "<profiles><profile><id>extra</id><dependencies><dependency><groupId>t</groupId>\
         <artifactId>helper</artifactId><version>1</version></dependency></dependencies></profile></profiles></project>",
    );
    let projects = [
        ("ap-center", standalone_pom("ap-center", "1", &[])),
        ("app", app_pom),
        ("canal-center", standalone_pom("canal-center", "1", &[])),
        ("core", core_pom),
        ("core-v2", standalone_pom("core", "2.0-SNAPSHOT", &[])),
        ("excluded-svc", standalone_pom("excluded-svc", "1", &[])),
        ("helper", standalone_pom("helper", "1", &[])),
        ("proc", standalone_pom("proc", "1", &[])),
        ("ranged", standalone_pom("ranged", "1.5", &[])),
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
        javac_vm_options: &[],
        service: &service,
        jdk: &jdk,
        javac_heap_mb: None,
        fallback_encoding: None,
    };
    let m = model.maven.as_ref().unwrap();
    let reactor_of = |dir: &str| Reactor::Maven(m.projects.iter().find(|p| p.dir == dir).unwrap());
    let mut nest = Nesting::default();
    let mut keys = |dir: &str| -> Vec<String> {
        build.relevant_maven_reactors(reactor_of(dir), &mut nest).into_iter().map(|r| r.key()).collect()
    };
    // `app` pulls in direct `core`, transitive `helper` (inside a profile), `proc`
    // (annotationProcessorPaths), and `ranged` (version range), while skipping unrelated
    // services (`ap-center`, `canal-center`), `<exclusion>` (`excluded-svc`), and mismatched
    // version `core-v2`.
    assert_eq!(keys("app"), vec!["core", "helper", "proc", "ranged"]);
    assert_eq!(keys("core"), vec!["helper"]);
    assert!(keys("ap-center").is_empty());
    assert!(keys("canal-center").is_empty());
}
