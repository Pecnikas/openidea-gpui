use super::*;
use crate::BuildModel;
use crate::compile::fingerprint::launch_fingerprint;
use crate::compile::launch::{
    LAUNCH_TEST_JARS, launch_required_class_dirs, maven_classpath_output_dirs, maven_launch_output_dirs,
};

use ide_core::CancellationToken;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[cfg(unix)]
fn probe_script(body: &str) -> String {
    [
        r#"#!/bin/sh
for arg in "$@"; do
    case "$arg" in -Dmdep.outputFile=*) probe="${arg#*=}";; esac
done
"#,
        body,
    ]
    .concat()
}

fn write(root: &Path, rel: &str, value: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value).unwrap();
}

fn fixture(root: &Path) -> BuildModel {
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version>
            <packaging>pom</packaging><modules><module>shared</module><module>lib</module><module>app</module></modules></project>"#,
    );
    write(
        root,
        "lib/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>lib</artifactId><dependencies><dependency><groupId>demo</groupId><artifactId>shared</artifactId><version>1</version></dependency></dependencies></project>"#,
    );
    write(
        root,
        "shared/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>shared</artifactId></project>"#,
    );
    write(
        root,
        "app/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>app</artifactId><dependencies><dependency><groupId>demo</groupId><artifactId>lib</artifactId><version>1</version></dependency></dependencies></project>"#,
    );
    write(root, "app/src/main/java/demo/Main.java", "class Main {}");
    write(root, "app/src/test/java/demo/MainTest.java", "class MainTest {}");
    write(root, "lib/target/classes/Lib.class", "built");
    write(root, "shared/target/classes/Shared.class", "built");
    crate::load(root, &root.join("cache"), None)
}

#[test]
fn target_finds_the_owning_module_and_the_test_scope() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    let model = fixture(root);
    let main = single_file_target(root, &model, &root.join("app/src/main/java/demo/Main.java")).unwrap();
    assert_eq!(main.module, root.join("app"));
    assert!(!main.test);
    assert_eq!(main.out_dir, root.join("app/target/classes"));
    let test = single_file_target(root, &model, &root.join("app/src/test/java/demo/MainTest.java")).unwrap();
    assert!(test.test);
    assert_eq!(test.out_dir, root.join("app/target/test-classes"));
}

#[test]
fn javac_reads_sources_in_the_encoding_of_the_module_pom() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    fixture(root);
    write(
        root,
        "app/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>app</artifactId>
            <properties><project.build.sourceEncoding>ISO-8859-15</project.build.sourceEncoding></properties></project>"#,
    );
    let model = crate::load(root, &root.join("cache"), None);
    let file = root.join("app/src/main/java/demo/Main.java");
    let target = single_file_target(root, &model, &file).unwrap();
    let step = javac_step(&target, &file, "", "javac").unwrap();
    let at = step.args.iter().position(|a| a == "-encoding").expect("an -encoding");
    assert_eq!(step.args[at + 1], "ISO-8859-15");
    assert_eq!(target.source_encoding.as_deref(), Some("ISO-8859-15"));
}

#[test]
fn target_rejects_non_java_missing_and_unlinked_files() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    let model = fixture(root);
    write(root, "app/pom.xml", "<project/>");
    assert!(single_file_target(root, &model, &root.join("app/pom.xml")).is_err());
    assert!(single_file_target(root, &model, &root.join("app/src/main/java/demo/Missing.java")).is_err());
    write(root, "other/Main.java", "class Main {}");
    assert!(single_file_target(root, &model, &root.join("other/Main.java")).is_err());
}

#[cfg(unix)]
#[test]
fn pom_launch_resolves_dependencies_without_compiling_for_no_build() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    fixture(&root);
    let pom = fs::read_to_string(root.join("app/pom.xml")).unwrap();
    write(
        &root,
        "app/pom.xml",
        &pom.replace("<artifactId>app</artifactId>", "<artifactId>app</artifactId><packaging>pom</packaging>"),
    );
    let script = root.join("mvnw");
    write(
        &root,
        "mvnw",
        &probe_script(
            "printf '%s\\n' \"$@\" > args.txt\nmkdir -p app/target\nprintf '/repo/runtime.jar' > \"app/$probe\"\n",
        ),
    );
    ide_core::script::make_executable(&script);
    let model = crate::load(&root, &root.join("cache"), None);
    let cancel = CancellationToken::new();
    let cp =
        module_classpath_without_build(&root, &model, &root.join("app"), false, false, &root.join("cache"), &cancel)
            .unwrap();
    let paths: Vec<_> = std::env::split_paths(&cp).collect();
    assert!(paths.contains(&root.join("lib/target/classes")), "{cp}");
    assert!(paths.contains(&root.join("shared/target/classes")), "{cp}");
    assert!(paths.contains(&PathBuf::from("/repo/runtime.jar")), "{cp}");
    assert!(!paths.contains(&root.join("app/target/classes")), "{cp}");
    let args = fs::read_to_string(root.join("args.txt")).unwrap();
    assert!(!args.lines().any(|a| matches!(a, "compile" | "package" | "test-compile")), "{args}");
    assert!(args.lines().any(|a| a == "-DincludeScope=runtime"), "{args}");

    module_classpath(&root, &model, &root.join("app"), false, false, None, &root.join("cache"), &cancel).unwrap();
    let args = fs::read_to_string(root.join("args.txt")).unwrap();
    assert!(args.lines().any(|a| a == "compile"), "{args}");

    // The dependency plugin resolves test artifacts even when it only prints the runtime scope.
    let pom = fs::read_to_string(root.join("lib/pom.xml")).unwrap();
    write(&root, "lib/pom.xml", &pom.replace("</dependency>", "<type>test-jar</type><scope>test</scope></dependency>"));
    let model = crate::load(&root, &root.join("cache"), None);
    module_classpath_without_build(&root, &model, &root.join("app"), false, false, &root.join("fresh"), &cancel)
        .unwrap();
    let args = fs::read_to_string(root.join("args.txt")).unwrap();
    assert!(!args.lines().any(|a| a == LAUNCH_TEST_JARS), "{args}");
    let cp =
        module_classpath(&root, &model, &root.join("app"), false, false, None, &root.join("cache"), &cancel).unwrap();
    let args = fs::read_to_string(root.join("args.txt")).unwrap();
    assert!(args.lines().any(|a| a == LAUNCH_TEST_JARS), "{args}");
    assert!(args.lines().any(|a| a == "compile"), "{args}");
    assert!(args.lines().any(|a| a == "-DincludeScope=runtime"), "{args}");
    assert!(!cp.contains("shared/target"));
}

#[cfg(unix)]
#[test]
fn no_build_keeps_the_last_launch_classpath_after_a_pom_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    fixture(&root);
    let pom = fs::read_to_string(root.join("app/pom.xml")).unwrap();
    write(
        &root,
        "app/pom.xml",
        &pom.replace("<artifactId>app</artifactId>", "<artifactId>app</artifactId><packaging>pom</packaging>"),
    );
    write(
        &root,
        "mvnw",
        &probe_script(
            "echo called >> calls.txt\nprintf '%s\\n' \"$@\" > args.txt\nmkdir -p app/target repo\ntouch repo/runtime.jar repo/runtime-v2.jar\nif grep -q changed app/pom.xml; then printf \"$PWD/repo/runtime-v2.jar\" > \"app/$probe\"; else printf \"$PWD/repo/runtime.jar\" > \"app/$probe\"; fi\n",
        ),
    );
    ide_core::script::make_executable(&root.join("mvnw"));
    let model = crate::load(&root, &root.join("cache"), None);
    let cancel = CancellationToken::new();
    let previous =
        module_classpath(&root, &model, &root.join("app"), false, false, None, &root.join("cache"), &cancel).unwrap();
    assert!(previous.contains("repo/runtime.jar"), "{previous}");

    let pom = fs::read_to_string(root.join("app/pom.xml")).unwrap();
    write(&root, "app/pom.xml", &pom.replace("</project>", "<description>changed</description></project>"));
    let launch =
        module_classpath_without_build(&root, &model, &root.join("app"), false, false, &root.join("cache"), &cancel)
            .unwrap();
    assert!(launch.contains("repo/runtime.jar"), "{launch}");
    assert!(!launch.contains("runtime-v2.jar"), "{launch}");
    assert_eq!(fs::read_to_string(root.join("calls.txt")).unwrap().lines().count(), 1);
}

#[test]
fn javac_prefers_the_module_jdk_and_scopes_test_sources() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    let model = fixture(root);
    let file = root.join("app/src/test/java/demo/MainTest.java");
    let target = single_file_target(root, &model, &file).unwrap();
    let jdk = root.join("jdk");
    fs::create_dir_all(jdk.join("bin")).unwrap();
    let exe = if cfg!(windows) { "javac.exe" } else { "javac" };
    fs::write(jdk.join("bin").join(exe), "fake").unwrap();
    let mut target = target;
    target.top.env.insert("JAVA_HOME".into(), jdk.to_string_lossy().into_owned());
    let step = javac_step(&target, &file, "/repo/a.jar", &find_javac(&target.top.env)).unwrap();
    assert!(step.program.ends_with(exe));
    assert!(target.out_dir.is_dir());
    let args = step.args.join(" ");
    assert!(args.contains("-encoding UTF-8"), "{args}");
    assert!(args.contains("-d ") && args.contains("test-classes"), "{args}");
    assert!(args.contains("-cp /repo/a.jar"), "{args}");
    assert!(args.contains("MainTest.java"), "{args}");
    // Test sources resolve their own and the main sources, without writing them.
    let sourcepath = step.args.iter().position(|a| a == "-sourcepath").map(|i| step.args[i + 1].clone());
    let roots = sourcepath.expect("a -sourcepath");
    assert!(roots.contains("src/test/java") && roots.contains("src/main/java"), "{roots}");
    assert!(step.args.iter().any(|a| a == "-implicit:none"), "{args}");
    // No `JAVA_HOME`: plain `javac` from `PATH`.
    assert_eq!(find_javac(&BTreeMap::new()), exe);
}

/// The classpath probe runs the project's Maven command with `-pl … -am`
/// `dependency:build-classpath`; the fake `mvnw` below only records its
/// arguments and writes a canned classpath file for the `-pl` module.
#[cfg(unix)]
#[test]
fn classpath_probe_writes_one_file_per_module_and_reads_the_compiled_one() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    fixture(root);
    let script = root.join("mvnw");
    fs::write(
            &script,
            probe_script("printf '%s\\n' \"$@\" > args.txt\npl='.'\nwhile [ $# -gt 0 ]; do\nif [ \"$1\" = \"-pl\" ]; then pl=\"$2\"; shift 2; else shift; fi\ndone\nmkdir -p \"$pl/target\"\nprintf '/repo/a.jar:/repo/b.jar' > \"$pl/$probe\"\n"),
        )
        .unwrap();
    ide_core::script::make_executable(&script);
    let model = crate::load(root, &root.join("cache"), None);
    let file = root.join("app/src/main/java/demo/Main.java");
    let target = single_file_target(root, &model, &file).unwrap();
    assert!(target.top.command.ends_with("mvnw"));
    assert_eq!(target.pl, "app");
    fs::create_dir_all(root.join("lib/target/test-classes")).unwrap();
    let cp = single_file_classpath(root, &model, &target).unwrap();
    assert!(!std::env::split_paths(&cp).any(|p| p == root.join("lib/target/test-classes")), "{cp}");
    let separator = ':';
    // Reactor class directories first, so fresh outputs shadow installed snapshots.
    let lib = root.join("lib/target/classes").to_string_lossy().into_owned();
    assert!(cp.starts_with(&lib), "{cp}");
    // The module's own classes come first once they exist.
    fs::create_dir_all(root.join("app/target/classes")).unwrap();
    let cp = single_file_classpath(root, &model, &target).unwrap();
    let own = root.join("app/target/classes").to_string_lossy().into_owned();
    assert!(cp.starts_with(&format!("{own}:{lib}")), "{cp}");
    assert!(cp.contains("/repo/a.jar"), "{cp}");
    assert!(cp.contains("/repo/b.jar"), "{cp}");
    assert!(cp.split(separator).count() >= 3, "{cp}");
    let args = fs::read_to_string(root.join("args.txt")).unwrap();
    assert!(!args.lines().any(|a| a == "compile" || a == "package"), "{args}");
    assert!(args.lines().any(|a| a == "-DincludeScope=compile"), "{args}");
    fs::create_dir_all(root.join("app/target/test-classes")).unwrap();
    let target = single_file_target(root, &model, &root.join("app/src/test/java/demo/MainTest.java")).unwrap();
    let cp = single_file_classpath(root, &model, &target).unwrap();
    let paths: Vec<_> = std::env::split_paths(&cp).collect();
    assert_eq!(paths[0], root.join("app/target/test-classes"));
    assert!(paths.contains(&root.join("app/target/classes")), "{cp}");
    assert!(!paths.contains(&root.join("lib/target/test-classes")), "{cp}");
    let args = fs::read_to_string(root.join("args.txt")).unwrap();
    assert!(args.lines().any(|a| a == "-DincludeScope=test"), "{args}");
}

/// A dependency declared with a classifier selects that classified artifact, not the
/// module's whole `target/classes`. Reactor class directories may only shadow the
/// plain (`jar`, no classifier) artifact of an upstream module (#12209).
#[cfg(unix)]
#[test]
fn classifier_dependencies_do_not_pull_reactor_class_directories() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    fixture(root);
    // `app` consumes `lib` only through a `persistence` classified artifact, as a
    // `maven-jar-plugin` `<includes>` filter would produce it.
    let pom = fs::read_to_string(root.join("app/pom.xml")).unwrap();
    write(
        root,
        "app/pom.xml",
        &pom.replace(
            "<artifactId>lib</artifactId><version>1</version>",
            "<artifactId>lib</artifactId><version>1</version><classifier>persistence</classifier>",
        ),
    );
    let script = root.join("mvnw");
    fs::write(
            &script,
            probe_script("printf '%s\\\\n' \"$@\" > args.txt\npl='.'\nwhile [ $# -gt 0 ]; do\nif [ \"$1\" = \"-pl\" ]; then pl=\"$2\"; shift 2; else shift; fi\ndone\nmkdir -p \"$pl/target\"\nprintf '/repo/order-persistence.jar' > \"$pl/$probe\"\n"),
        )
        .unwrap();
    ide_core::script::make_executable(&script);
    fs::create_dir_all(root.join("lib/target/classes")).unwrap();
    let model = crate::load(root, &root.join("cache"), None);
    let target = single_file_target(root, &model, &root.join("app/src/main/java/demo/Main.java")).unwrap();
    let cp = single_file_classpath(root, &model, &target).unwrap();
    let paths: Vec<_> = std::env::split_paths(&cp).collect();
    assert!(
        !paths.contains(&root.join("lib/target/classes")),
        "classified dependency must not carry the module's target/classes: {cp}"
    );
    assert!(paths.contains(&PathBuf::from("/repo/order-persistence.jar")), "{cp}");
}

/// Launches request Maven's matching scope without adding reactor test outputs.
#[cfg(unix)]
#[test]
fn launch_module_classpath_uses_the_matching_dependency_scope() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    fixture(root);
    let script = root.join("mvnw");
    fs::write(
            &script,
            probe_script("printf '%s\\n' \"$@\" > args.txt\npl='.'\nwhile [ $# -gt 0 ]; do\nif [ \"$1\" = \"-pl\" ]; then pl=\"$2\"; shift 2; else shift; fi\ndone\nmkdir -p \"$pl/target\"\nprintf '/repo/runtime.jar:/repo/fixture-tests.jar:/repo/fixture/target/test-classes' > \"$pl/$probe\"\n"),
        )
        .unwrap();
    ide_core::script::make_executable(&script);
    let model = crate::load(root, &root.join("cache"), None);

    for dir in
        ["app/target/classes", "app/target/test-classes", "lib/target/test-classes", "shared/target/test-classes"]
    {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    let cache = root.join("cache");
    let runtime =
        module_classpath(root, &model, &root.join("app"), false, false, None, &cache, &CancellationToken::new())
            .unwrap();
    let paths: Vec<_> = std::env::split_paths(&runtime).collect();
    assert!(paths.contains(&root.join("app/target/classes")), "{runtime}");
    assert!(paths.contains(&root.join("lib/target/classes")), "{runtime}");
    assert!(!paths.contains(&root.join("app/target/test-classes")), "{runtime}");
    assert!(!paths.contains(&root.join("lib/target/test-classes")), "{runtime}");
    assert!(paths.contains(&root.join("shared/target/classes")), "{runtime}");
    assert!(!paths.contains(&root.join("shared/target/test-classes")), "{runtime}");
    assert!(paths.contains(&PathBuf::from("/repo/fixture-tests.jar")), "{runtime}");
    assert!(paths.contains(&PathBuf::from("/repo/fixture/target/test-classes")), "{runtime}");
    assert!(runtime.contains("/repo/runtime.jar"), "{runtime}");
    let args = fs::read_to_string(root.join("args.txt")).unwrap();
    assert!(args.lines().any(|a| a == "compile"), "{args}");
    assert!(!args.lines().any(|a| a == "package"), "{args}");
    assert!(args.lines().any(|a| a == "-DincludeScope=runtime"), "{args}");
    let runtime_probe = args.lines().find_map(|a| a.strip_prefix("-Dmdep.outputFile=")).unwrap();

    let test = module_classpath(root, &model, &root.join("app"), true, false, None, &cache, &CancellationToken::new())
        .unwrap();
    assert!(test.contains("/repo/fixture-tests.jar"), "{test}");
    let paths: Vec<_> = std::env::split_paths(&test).collect();
    assert!(paths.contains(&root.join("app/target/test-classes")), "{test}");
    assert!(paths.contains(&root.join("app/target/classes")), "{test}");
    assert!(paths.contains(&root.join("lib/target/classes")), "{test}");
    assert!(!paths.contains(&root.join("lib/target/test-classes")), "{test}");
    assert!(paths.contains(&root.join("shared/target/classes")), "{test}");
    assert!(!paths.contains(&root.join("shared/target/test-classes")), "{test}");
    assert!(paths.contains(&PathBuf::from("/repo/fixture/target/test-classes")), "{test}");
    let test_args = fs::read_to_string(root.join("args.txt")).unwrap();
    assert!(test_args.lines().any(|a| a == "-DincludeScope=test"), "{test_args}");
    let test_probe = test_args.lines().find_map(|a| a.strip_prefix("-Dmdep.outputFile=")).unwrap();
    assert_ne!(runtime_probe, test_probe);
}

/// A provided (compile) probe failure keeps the runtime classpath the runtime probe
/// resolved (#11244): a Spring Boot launch still runs on the dependencies the first
/// probe wrote, without the `provided` additions of the second one.
#[cfg(unix)]
#[test]
fn a_failed_provided_probe_keeps_the_resolved_runtime_classpath() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    fixture(root);
    let script = root.join("mvnw");
    fs::write(
            &script,
            probe_script(
                "printf '%s\\n' \"$@\" >> args.txt\nif printf '%s\\n' \"$@\" | grep -q 'includeScope=compile'; then exit 1; fi\nmkdir -p app/target\nprintf '/repo/runtime.jar' > \"app/$probe\"\n",
            ),
        )
        .unwrap();
    ide_core::script::make_executable(&script);
    let model = crate::load(root, &root.join("cache"), None);
    let cache = root.join("cache");
    let cancel = CancellationToken::new();

    let classpath = module_classpath(root, &model, &root.join("app"), false, true, None, &cache, &cancel).unwrap();
    let paths: Vec<_> = std::env::split_paths(&classpath).collect();
    assert!(paths.contains(&PathBuf::from("/repo/runtime.jar")), "{classpath}");
    assert!(paths.contains(&root.join("lib/target/classes")), "{classpath}");
    let args = fs::read_to_string(root.join("args.txt")).unwrap();
    assert!(args.lines().any(|a| a == "-DincludeScope=runtime"), "{args}");
    // Both probes ran; only the compile one failed.
    assert_eq!(args.lines().filter(|a| a.ends_with(":build-classpath")).count(), 2, "{args}");
}

/// A Spring Boot launch keeps `provided` dependencies such as the embedded servlet container of a
/// war project; Maven's runtime scope leaves them out, its compile scope has them.
#[cfg(unix)]
#[test]
fn launch_module_classpath_adds_provided_dependencies_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    fixture(root);
    let script = root.join("mvnw");
    fs::write(
            &script,
            probe_script(
                "printf '%s\\n' \"$@\" >> args.txt\npl='.'\nwhile [ $# -gt 0 ]; do\nif [ \"$1\" = \"-pl\" ]; then pl=\"$2\"; shift 2; else shift; fi\ndone\nmkdir -p \"$pl/target\"\ncase \"$probe\" in\n*ide-compile-cp.txt) printf '/repo/web.jar:/repo/tomcat-embed-core.jar:/repo/jdbc.jar' > \"$pl/$probe\";;\n*) printf '/repo/web.jar:/repo/jdbc.jar' > \"$pl/$probe\";;\nesac\n",
            ),
        )
        .unwrap();
    ide_core::script::make_executable(&script);
    let model = crate::load(root, &root.join("cache"), None);
    let cache = root.join("cache");
    let cancel = CancellationToken::new();

    let plain = module_classpath(root, &model, &root.join("app"), false, false, None, &cache, &cancel).unwrap();
    assert!(!plain.contains("tomcat-embed-core.jar"), "{plain}");

    let provided = module_classpath(root, &model, &root.join("app"), false, true, None, &cache, &cancel).unwrap();
    let paths: Vec<_> = std::env::split_paths(&provided).collect();
    assert!(paths.contains(&PathBuf::from("/repo/tomcat-embed-core.jar")), "{provided}");
    assert_eq!(paths.iter().filter(|p| p.as_path() == Path::new("/repo/web.jar")).count(), 1, "{provided}");
    let args = fs::read_to_string(root.join("args.txt")).unwrap();
    assert!(args.lines().any(|a| a == "-DincludeScope=compile"), "{args}");

    let cached = module_classpath(root, &model, &root.join("app"), false, true, None, &cache, &cancel).unwrap();
    assert_eq!(cached, provided);
    let test = module_classpath(root, &model, &root.join("app"), true, true, None, &cache, &cancel).unwrap();
    assert!(!test.contains("tomcat-embed-core.jar"), "{test}");
}

#[cfg(unix)]
#[test]
fn system_jars_augment_maven_javac_and_launch_classpaths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    write(
        &root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version>
            <packaging>pom</packaging><modules><module>app</module></modules>
            <properties><lib.dir>src/main/resources/lib</lib.dir></properties></project>"#,
    );
    write(
        &root,
        "app/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>app</artifactId>
            <properties><lib.file>${lib.dir}/offline.jar</lib.file></properties>
            <dependencies>
                <dependency><groupId>local</groupId><artifactId>offline</artifactId><version>1</version>
                    <scope>system</scope><systemPath>${pom.basedir}/${lib.file}</systemPath></dependency>
                <dependency><groupId>local</groupId><artifactId>late</artifactId><version>1</version>
                    <scope>system</scope><systemPath>${project.basedir}/${lib.dir}/late.jar</systemPath></dependency>
                <dependency><groupId>local</groupId><artifactId>directory</artifactId><version>1</version>
                    <scope>system</scope><systemPath>${project.basedir}/${lib.dir}</systemPath></dependency>
            </dependencies></project>"#,
    );
    let jars = "app/src/main/resources/lib";
    write(&root, &format!("{jars}/offline.jar"), "");
    write(&root, "app/src/main/java/demo/Main.java", "class Main {}");
    // The scope-filtered Maven classpath can contain no dependencies.
    write(&root, "mvnw", &probe_script("mkdir -p app/target\n: > \"app/$probe\"\n"));
    ide_core::script::make_executable(&root.join("mvnw"));

    let cache = root.join("cache");
    let model = crate::load(&root, &cache, None);
    let module = root.join("app");
    let file = module.join("src/main/java/demo/Main.java");
    let jar = root.join(jars).join("offline.jar");
    let plan = compile_file_plan(&root, &model, &file).unwrap();
    assert!(plan.steps[0].args.windows(2).any(|arg| arg[0] == "-cp" && Path::new(&arg[1]) == jar));
    let cancel = CancellationToken::new();
    let cp = module_classpath(&root, &model, &module, false, false, None, &cache, &cancel).unwrap();
    let paths: Vec<_> = std::env::split_paths(&cp).collect();
    assert_eq!(paths, [module.join("target/classes"), jar.clone()]);
    assert!(maven_system_classpath(&root, &model, &root).is_empty());

    // Adding a previously absent jar or deleting an old one updates a no-build launch.
    fs::remove_file(jar).unwrap();
    write(&root, &format!("{jars}/late.jar"), "");
    fs::remove_file(root.join("mvnw")).unwrap();
    let cp = module_classpath_without_build(&root, &model, &module, false, false, &cache, &cancel).unwrap();
    let paths: Vec<_> = std::env::split_paths(&cp).collect();
    assert_eq!(paths, [module.join("target/classes"), root.join(jars).join("late.jar")]);
}

/// Modules launched together resolve their classpaths in one Maven probe and leave
/// the others' cached; a probe another module breaks still resolves the first one.
#[cfg(unix)]
#[test]
fn launch_modules_share_one_classpath_probe() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    fixture(root);
    write(root, "lib/src/main/java/demo/Lib.java", "class Lib {}");
    let script = root.join("mvnw");
    fs::write(
            &script,
            probe_script("echo \"$@\" >> calls.txt\npl='.'\nwhile [ $# -gt 0 ]; do\nif [ \"$1\" = \"-pl\" ]; then pl=\"$2\"; shift 2; else shift; fi\ndone\ncase \"$pl\" in *lib*) [ -f lib/broken ] && exit 1;; esac\nfor m in $(echo \"$pl\" | tr ',' ' '); do mkdir -p \"$m/target\" repo; touch \"repo/$m.jar\"; printf \"$PWD/repo/$m.jar\" > \"$m/$probe\"; done\n"),
        )
        .unwrap();
    ide_core::script::make_executable(&script);
    let model = crate::load(root, &root.join("cache"), None);
    let cache = root.join("cache");
    let cancel = CancellationToken::new();
    let calls = || fs::read_to_string(root.join("calls.txt")).unwrap_or_default().lines().count();
    let modules = [root.join("app"), root.join("lib"), root.join("app")];
    let app = module_classpaths(root, &model, &modules, false, false, None, &cache, &cancel).unwrap();
    assert!(app.contains("/repo/app.jar") && !app.contains("repo/lib.jar"), "{app}");
    assert_eq!(calls(), 1);
    assert!(fs::read_to_string(root.join("calls.txt")).unwrap().contains("-pl app,lib -am compile"));
    let lib = module_classpath(root, &model, &root.join("lib"), false, false, None, &cache, &cancel).unwrap();
    assert!(lib.contains("/repo/lib.jar"), "{lib}");
    assert_eq!(calls(), 1, "lib's classpath came from the shared probe");
    // A probe another module breaks is retried for the first module alone.
    write(root, "lib/src/main/java/demo/Lib.java", "class Lib { int changed; }");
    write(root, "lib/broken", "");
    let app =
        module_classpaths(root, &model, &[root.join("app"), root.join("lib")], false, false, None, &cache, &cancel)
            .unwrap();
    assert!(app.contains("/repo/app.jar"), "{app}");
    assert_eq!(calls(), 3, "the shared probe failed, then app was probed alone");
    // The first module's own failure stays its failure.
    assert!(module_classpath(root, &model, &root.join("lib"), false, false, None, &cache, &cancel).is_err());
}

/// The launch classpath follows the Maven runner JDK and is reused until that
/// build input changes; the probe does not run packaging plugins.
#[cfg(unix)]
#[test]
fn launch_classpath_cache_follows_the_runner_jdk_and_format() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    fixture(root);
    let script = root.join("mvnw");
    // `dependency:build-classpath` reports reactor outputs as absolute paths. Keep
    // the fake probe faithful so the cache's existence check sees the output.
    fs::write(
            &script,
            probe_script("printf x >> calls.txt\npl='.'\nwhile [ $# -gt 0 ]; do\nif [ \"$1\" = \"-pl\" ]; then pl=\"$2\"; shift 2; else shift; fi\ndone\nmkdir -p \"$pl/target/classes\" \"$JAVA_HOME/classpath\"\n: > \"$JAVA_HOME/classpath/jdk.jar\"\nprintf '%s/classpath/jdk.jar:%s/%s/target/classes:%s/empty/target/classes' \"$JAVA_HOME\" \"$(pwd)\" \"$pl\" \"$(pwd)\" > \"$pl/$probe\"\n"),
        )
        .unwrap();
    ide_core::script::make_executable(&script);
    let mut model = crate::load(root, &root.join("cache"), None);
    for (name, version) in [("jdk21", "21"), ("jdk8", "8")] {
        let home = root.join(name);
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::write(home.join("release"), format!("JAVA_VERSION=\"{version}\"\n")).unwrap();
        fs::write(home.join("bin/java"), "").unwrap();
    }
    fs::create_dir_all(root.join("app/target/classes")).unwrap();
    let cache = root.join("classpath-cache");
    let cancel = CancellationToken::new();
    let jdk21 = root.join("jdk21");
    for project in &mut model.maven.as_mut().unwrap().projects {
        project.env.insert("JAVA_HOME".into(), jdk21.to_string_lossy().into_owned());
    }
    let first = module_classpath(root, &model, &root.join("app"), false, false, None, &cache, &cancel).unwrap();
    assert!(first.contains("jdk21/classpath/jdk.jar"), "{first}");
    assert!(!first.contains("jdk8/classpath/jdk.jar"), "{first}");
    let second = module_classpath(root, &model, &root.join("app"), false, false, None, &cache, &cancel).unwrap();
    assert_eq!(second, first);
    assert_eq!(fs::read_to_string(root.join("calls.txt")).unwrap(), "x");

    let record = classpath_cache_path(root, &cache, &root.join("app"), false, false).unwrap();
    let current: serde_json::Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    let test_output = root.join("lib/target/test-classes");
    fs::create_dir_all(&test_output).unwrap();
    let polluted = std::env::join_paths(std::env::split_paths(&first).chain([test_output])).unwrap();
    let mut calls = "x".to_owned();
    for version in [None, Some(0), Some(u32::MAX)] {
        let mut stale = current.clone();
        stale["classpath"] = polluted.to_string_lossy().as_ref().into();
        if let Some(version) = version {
            stale["version"] = version.into();
        } else {
            stale.as_object_mut().unwrap().remove("version");
        }
        fs::write(&record, serde_json::to_vec(&stale).unwrap()).unwrap();
        let rebuilt = module_classpath(root, &model, &root.join("app"), false, false, None, &cache, &cancel).unwrap();
        assert_eq!(rebuilt, first, "incompatible cache format {version:?} must be rebuilt");
        calls.push('x');
        assert_eq!(fs::read_to_string(root.join("calls.txt")).unwrap(), calls);
        let reused = module_classpath(root, &model, &root.join("app"), false, false, None, &cache, &cancel).unwrap();
        assert_eq!(reused, rebuilt);
        assert_eq!(fs::read_to_string(root.join("calls.txt")).unwrap(), calls);
    }

    let jdk8 = root.join("jdk8");
    for project in &mut model.maven.as_mut().unwrap().projects {
        project.env.insert("JAVA_HOME".into(), jdk8.to_string_lossy().into_owned());
    }
    let switched = module_classpath(root, &model, &root.join("app"), false, false, None, &cache, &cancel).unwrap();
    assert!(switched.contains("jdk8/classpath/jdk.jar"), "{switched}");
    assert!(!switched.contains("jdk21/classpath/jdk.jar"), "{switched}");
    calls.push('x');
    assert_eq!(fs::read_to_string(root.join("calls.txt")).unwrap(), calls);
}

#[test]
fn javac_step_omits_empty_classpath_and_uses_source_target_on_jdk_8() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    let mut model = fixture(root);
    let file = root.join("app/src/main/java/demo/Main.java");
    let jdk8 = root.join("jdk8");
    fs::create_dir_all(jdk8.join("bin")).unwrap();
    fs::write(jdk8.join("release"), "JAVA_VERSION=\"1.8.0_372\"\n").unwrap();
    let project = model.maven.as_mut().unwrap().projects.iter_mut().find(|p| p.dir == "app").unwrap();
    project.java_version = Some(8);
    let mut target = single_file_target(root, &model, &file).unwrap();
    target.top.env.insert("JAVA_HOME".into(), jdk8.to_string_lossy().into_owned());
    let step = javac_step(&target, &file, "", "javac").unwrap();
    assert!(!step.args.iter().any(|a| a == "-cp"), "{:?}", step.args);
    assert!(step.args.iter().any(|a| a == "-g"), "{:?}", step.args);
    assert!(step.args.windows(4).any(|w| w == ["-source", "1.8", "-target", "1.8"]), "{:?}", step.args);
    assert!(!step.args.iter().any(|a| a == "--release"), "{:?}", step.args);
}

#[cfg(unix)]
#[test]
fn gradle_single_file_compiles_with_source_set_classpath_and_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    write(root, "settings.gradle", "include ':lib', ':app'");
    write(root, "lib/build.gradle", "plugins { id 'java' }");
    write(root, "app/build.gradle", "plugins { id 'java' }");
    write(root, "app/src/main/java/demo/App.java", "package demo; class App {}");
    write(root, "app/src/test/java/demo/AppTest.java", "package demo; class AppTest {}");
    fs::create_dir_all(root.join("lib/build/classes/java/main")).unwrap();
    fs::create_dir_all(root.join("app/build/classes/java/main")).unwrap();
    let wrapper = root.join("gradlew");
    fs::write(
            &wrapper,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > gradle_args.txt\nscope='main'\nfor a in \"$@\"; do\ncase \"$a\" in -Popenidea.scope=*) scope=\"${a#-Popenidea.scope=}\" ;; esac\ndone\nprintf '@openidea-compile-cp\\t{\"outDir\":\"%s/app/build/classes/java/%s\",\"classpath\":[\"%s/deps/guava.jar\"],\"srcDirs\":[\"%s/app/src/%s/java\"],\"release\":17}\\n' \"$PWD\" \"$scope\" \"$PWD\" \"$PWD\" \"$scope\"\n",
        )
        .unwrap();
    ide_core::script::make_executable(&wrapper);

    let mut model = crate::load(root, &root.join("cache"), None);
    // A user's ~/.gradle/gradle.properties may enable Isolated Projects.
    model.gradle[0].env.insert("GRADLE_USER_HOME".into(), root.join("gradle-home").to_string_lossy().into_owned());
    let cache = root.join("cache");
    let cancel = CancellationToken::new();

    let main_file = root.join("app/src/main/java/demo/App.java");
    let main_plan = gradle_compile_file_plan(root, &model, &main_file, "GBK", &cache, &cancel).unwrap();
    assert_eq!(main_plan.system, BuildSystem::Gradle);
    assert_eq!(main_plan.title, "Compile App.java");
    let step = &main_plan.steps[0];
    assert!(step.args.windows(2).any(|w| w == ["-encoding", "GBK"]));
    let args = fs::read_to_string(root.join("gradle_args.txt")).unwrap();
    // Without Isolated Projects: the command line and script from before #8261.
    let script = cache.join("gradle-compile-cp.init.gradle").to_string_lossy().into_owned();
    let expected = [
        "--console=plain",
        "-q",
        "-Dorg.gradle.configuration-cache=false",
        "-Dorg.gradle.unsafe.configuration-cache=off",
        "--init-script",
        script.as_str(),
        "-Popenidea.target=:app",
        "-Popenidea.scope=main",
        "help",
    ];
    assert_eq!(args.lines().collect::<Vec<_>>(), expected);
    assert_eq!(fs::read_to_string(&script).unwrap(), GRADLE_COMPILE_CP_INIT_SCRIPT);
    let cp = &step.args[step.args.iter().position(|a| a == "-cp").unwrap() + 1];
    let paths: Vec<_> = std::env::split_paths(cp).collect();
    assert!(paths.contains(&root.join("app/build/classes/java/main")), "{cp}");
    assert!(paths.contains(&root.join("lib/build/classes/java/main")), "{cp}");
    assert!(paths.contains(&root.join("deps/guava.jar")), "{cp}");
    assert!(step.args.windows(2).any(|w| w == ["--release", "17"]), "{:?}", step.args);
    assert!(step.args.iter().any(|a| a == "-implicit:none"), "{:?}", step.args);

    // The dependencies alone, for a tool that adds the module's classes itself.
    let set = gradle_source_set(root, &model, &root.join("app"), false, &cache, &cancel).unwrap();
    assert_eq!(set.classpath, [root.join("deps/guava.jar")]);
    assert_eq!(set.source_roots, [root.join("app/src/main/java")]);

    let test_file = root.join("app/src/test/java/demo/AppTest.java");
    let probe = fs::read_to_string(&wrapper).unwrap();
    fs::write(&wrapper, probe.replace(r#""release":17"#, r#""release":17,"encoding":"ISO-8859-15""#)).unwrap();
    let test_plan = gradle_compile_file_plan(root, &model, &test_file, "GBK", &cache, &cancel).unwrap();
    assert_eq!(test_plan.title, "Compile AppTest.java");
    let test_step = &test_plan.steps[0];
    assert!(test_step.args.windows(2).any(|w| w == ["-encoding", "ISO-8859-15"]));
    let args = fs::read_to_string(root.join("gradle_args.txt")).unwrap();
    assert!(args.lines().any(|a| a == "-Popenidea.scope=test"), "{args}");
    assert!(
        test_step.args.windows(2).any(|w| w == ["-d", &root.join("app/build/classes/java/test").to_string_lossy()])
    );
}

/// A build that fails with Isolated Projects kept runs Gradle twice once, then once per sync or
/// probe until its build files change.
#[cfg(unix)]
#[test]
fn gradle_build_failing_with_isolated_projects_runs_gradle_twice_only_until_its_files_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "settings.gradle", "include ':app'");
    write(root, "gradle.properties", "org.gradle.isolated-projects=true\n");
    write(root, "app/build.gradle", "plugins { id 'java' }");
    write(root, "app/src/main/java/demo/App.java", "package demo; class App {}");
    let wrapper = root.join("gradlew");
    let log = "case \"$*\" in *openidea.isolated*) echo ip >> calls ;; *) echo plain >> calls ;; esac";
    fs::write(&wrapper, format!("#!/bin/sh\n{log}\necho broken >&2\nexit 1\n")).unwrap();
    ide_core::script::make_executable(&wrapper);
    let cache = root.join("cache");
    let home =
        BTreeMap::from([("GRADLE_USER_HOME".to_owned(), root.join("gradle-home").to_string_lossy().into_owned())]);
    let options = crate::SyncOptions { env: home.clone(), ..Default::default() };
    let load = || {
        let mut model = crate::load(root, &cache, None);
        model.gradle[0].env.extend(home.clone());
        model
    };
    let sync =
        || crate::sync_gradle_model(root, &cache, &load().gradle[0], &options, &CancellationToken::new(), &|_| {});
    let probe = || {
        let file = root.join("app/src/main/java/demo/App.java");
        assert!(gradle_compile_file_plan(root, &load(), &file, "UTF-8", &cache, &CancellationToken::new()).is_err());
    };
    let calls = |expected: &str| {
        assert_eq!(
            fs::read_to_string(root.join("calls")).unwrap().split_whitespace().collect::<Vec<_>>().join(" "),
            expected
        );
    };
    sync().unwrap();
    calls("ip plain");
    sync().unwrap();
    probe();
    calls("ip plain plain plain");
    write(root, "app/build.gradle", "plugins { id 'java' }\nversion = '2'");
    probe();
    sync().unwrap();
    calls("ip plain plain plain ip plain ip plain");
}

/// The failure is remembered for the projects the sync reported, not those it started from: a
/// project the settings compute is not read again with Isolated Projects by the next probe or sync.
#[cfg(unix)]
#[test]
fn a_remembered_isolated_projects_failure_holds_for_the_projects_the_sync_reported() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    // Gradle reports `:extra`, which a settings script computes and the settings parser can't see.
    write(root, "settings.gradle", "include ':app'");
    write(root, "gradle.properties", "org.gradle.isolated-projects=true\n");
    write(root, "app/build.gradle", "plugins { id 'java' }");
    write(root, "extra/build.gradle", "plugins { id 'java' }");
    write(root, "app/src/main/java/demo/App.java", "package demo; class App {}");
    let report: String = [(":", ""), (":app", "/app"), (":extra", "/extra")]
        .iter()
        .map(|(path, sub)| {
            format!("echo '@openidea-model\t{{\"path\":\"{path}\",\"dir\":\"{}{sub}\"}}'\n", root.display())
        })
        .collect();
    let wrapper = root.join("gradlew");
    fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\ncase \"$*\" in *openidea.isolated*) echo ip >> calls; exit 1 ;; esac\necho plain >> calls\ncase \"$*\" in *tasks*) ;; *) exit 1 ;; esac\n{report}"
            ),
        )
        .unwrap();
    ide_core::script::make_executable(&wrapper);
    let cache = root.join("cache");
    let home =
        BTreeMap::from([("GRADLE_USER_HOME".to_owned(), root.join("gradle-home").to_string_lossy().into_owned())]);
    let options = crate::SyncOptions { env: home.clone(), ..Default::default() };
    let load = || {
        let mut model = crate::load(root, &cache, None);
        model.gradle[0].env.extend(home.clone());
        model
    };
    let sync =
        || crate::sync_gradle_model(root, &cache, &load().gradle[0], &options, &CancellationToken::new(), &|_| {});
    sync().unwrap();
    assert!(load().gradle[0].projects.iter().any(|p| p.path == ":extra"));
    let file = root.join("app/src/main/java/demo/App.java");
    assert!(gradle_compile_file_plan(root, &load(), &file, "UTF-8", &cache, &CancellationToken::new()).is_err());
    sync().unwrap();
    let calls = fs::read_to_string(root.join("calls")).unwrap();
    assert_eq!(calls.split_whitespace().collect::<Vec<_>>().join(" "), "ip plain plain plain");

    // A failed fallback loses the computed project from the latest report. Its build file
    // must not silently drop out of the failure stamp and keep isolated syncs disabled.
    let working = fs::read_to_string(&wrapper).unwrap();
    fs::write(&wrapper, "#!/bin/sh\necho plain >> calls\nexit 1\n").unwrap();
    sync().unwrap();
    fs::write(&wrapper, working).unwrap();
    write(root, "extra/build.gradle", "plugins { id 'java' }\nversion = '2'");
    sync().unwrap();
    let calls = fs::read_to_string(root.join("calls")).unwrap();
    assert_eq!(calls.split_whitespace().collect::<Vec<_>>().join(" "), "ip plain plain plain plain ip plain");
}

/// The classpath probe leaves Isolated Projects on (#8261) but configures the build every time, as
/// before: a reused classpath could miss what a repository didn't serve. Both probes plan the step
/// the build plans without Isolated Projects. Needs `JAVA_HOME` and Gradle
/// (`OPENIDEA_TEST_GRADLE`, else `gradle` on the search path).
#[test]
fn gradle_single_file_classpath_keeps_isolated_projects() {
    let Some((gradle, _)) = crate::gradle::test_gradle() else {
        eprintln!("skipped: needs JAVA_HOME and gradle (OPENIDEA_TEST_GRADLE)");
        return;
    };
    const ISOLATED: &str = "org.gradle.daemon=false\norg.gradle.configuration-cache=true\norg.gradle.isolated-projects=true\norg.gradle.unsafe.isolated-projects=true\n";
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    write(root, "gradle.properties", ISOLATED);
    // A reused configuration cache skips the settings script: it counts the configurations.
    write(
        root,
        "settings.gradle",
        "rootProject.name = 'root'\ninclude 'lib', 'app'\nnew File(settingsDir, 'configured.txt') << 'x'\n",
    );
    write(root, "lib/build.gradle", "plugins { id 'java' }\n");
    write(
        root,
        "app/build.gradle",
        "plugins { id 'java' }\ndependencies { implementation project(':lib'); implementation files('libs/dep.jar') }\n",
    );
    write(root, "app/libs/dep.jar", "");
    write(root, "app/src/main/java/demo/App.java", "package demo; class App {}");
    fs::create_dir_all(root.join("app/build/classes/java/main")).unwrap();
    let cache = root.join("cache");
    let mut model = crate::load(root, &cache, None);
    model.gradle[0].command = gradle.to_string_lossy().into_owned();
    let file = root.join("app/src/main/java/demo/App.java");
    let classpath = || {
        let plan = gradle_compile_file_plan(root, &model, &file, "UTF-8", &cache, &CancellationToken::new()).unwrap();
        let args = &plan.steps[0].args;
        args[args.iter().position(|a| a == "-cp").unwrap() + 1].clone()
    };
    let stored = classpath();
    assert_eq!(classpath(), stored);
    assert_eq!(fs::read_to_string(root.join("configured.txt")).unwrap(), "xx", "a probe reused the cache");
    write(root, "gradle.properties", "org.gradle.daemon=false\n");
    assert_eq!(classpath(), stored);
    write(root, "gradle.properties", ISOLATED);
    // A name collision must never run a user task, even in a subproject.
    write(
        root,
        "lib/build.gradle",
        "plugins { id 'java' }\ndef marker = file('ran')\ntasks.register('openideaCompileCp') { doLast { marker.text = 'yes' } }\n",
    );
    assert_eq!(classpath(), stored);
    assert!(!root.join("lib/ran").exists());
    // A late registration can follow the init script's afterProject callback.
    write(
        root,
        "lib/build.gradle",
        r#"plugins { id 'java' }
def marker = file('ran')
tasks.register('sideEffect') { doLast { marker.text = 'yes' } }
afterEvaluate { tasks.register('openideaCompileCp') { dependsOn 'sideEffect' } }
"#,
    );
    assert_eq!(classpath(), stored);
    assert!(!root.join("lib/ran").exists(), "ran a dependency of a late user task");
    write(root, "lib/build.gradle", "plugins { id 'java' }\n");
    // A root project with a task of the probe's name: probed as before.
    write(root, "build.gradle", "tasks.register('openideaCompileCp')\n");
    assert_eq!(classpath(), stored);
}

/// A Maven repository on 127.0.0.1 serving `dir`, answering 503 while `down` is set.
fn flaky_repository(dir: std::path::PathBuf, down: std::sync::Arc<std::sync::atomic::AtomicBool>) -> u16 {
    use std::io::{BufRead, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            let _ = reader.read_line(&mut request);
            let mut header = String::new();
            while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
                header.clear();
            }
            let mut words = request.split_whitespace();
            let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or("/"));
            let unavailable = down.load(std::sync::atomic::Ordering::SeqCst);
            let relative = Path::new(path.trim_start_matches('/'));
            let body = (!unavailable && relative.components().all(|c| matches!(c, std::path::Component::Normal(_))))
                .then(|| fs::read(dir.join(relative)).ok())
                .flatten();
            let status = match (&body, unavailable) {
                (_, true) => "503 Service Unavailable",
                (Some(_), _) => "200 OK",
                (None, _) => "404 Not Found",
            };
            let body = body.unwrap_or_default();
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            if method != "HEAD" {
                let _ = stream.write_all(&body);
            }
        }
    });
    port
}

/// With Isolated Projects, a classpath probed while the repository was down must not be reused once
/// it is back: `main` resolves it again on every probe. Needs `JAVA_HOME` and Gradle.
fn probe_after_a_repository_outage(lenient: bool) {
    let Some((gradle, _)) = crate::gradle::test_gradle() else {
        eprintln!("skipped: needs JAVA_HOME and gradle (OPENIDEA_TEST_GRADLE)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    let down = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let port = flaky_repository(root.join("repo"), down.clone());
    // Gradle's dependency cache outlives the test: a version of its own.
    let version = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let pom = format!(
        "<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId><artifactId>late</artifactId><version>{version}</version></project>"
    );
    write(root, &format!("repo/demo/late/{version}/late-{version}.pom"), &pom);
    write(root, &format!("repo/demo/late/{version}/late-{version}.jar"), "");
    write(
        root,
        "gradle.properties",
        "org.gradle.daemon=false\norg.gradle.configuration-cache=true\norg.gradle.isolated-projects=true\norg.gradle.unsafe.isolated-projects=true\n",
    );
    write(root, "settings.gradle", "rootProject.name = 'root'\ninclude 'app'\n");
    let lenient = if lenient {
        "sourceSets.main.compileClasspath = configurations.compileClasspath.incoming.artifactView { lenient = true }.files + files('libs/stable.jar')\n"
    } else {
        ""
    };
    write(
        root,
        "app/build.gradle",
        &format!(
            "plugins {{ id 'java' }}\nrepositories {{ maven {{ url = uri('http://127.0.0.1:{port}/'); allowInsecureProtocol = true }} }}\ndependencies {{ implementation 'demo:late:{version}' }}\n{lenient}"
        ),
    );
    write(root, "app/libs/stable.jar", "");
    write(root, "app/src/main/java/demo/App.java", "package demo; class App {}");
    fs::create_dir_all(root.join("app/build/classes/java/main")).unwrap();
    let cache = root.join("cache");
    let mut model = crate::load(root, &cache, None);
    model.gradle[0].command = gradle.to_string_lossy().into_owned();
    let file = root.join("app/src/main/java/demo/App.java");
    let classpath = || {
        let plan = gradle_compile_file_plan(root, &model, &file, "UTF-8", &cache, &CancellationToken::new()).unwrap();
        let args = &plan.steps[0].args;
        args[args.iter().position(|a| a == "-cp").unwrap() + 1].clone()
    };
    classpath();
    down.store(false, std::sync::atomic::Ordering::SeqCst);
    let isolated = classpath();
    // Gradle may remove a downloaded jar from its cache: the next probe downloads it again.
    let late = std::env::split_paths(&isolated).find(|p| p.to_string_lossy().contains("late-"));
    if let Some(late) = late {
        fs::remove_file(&late).unwrap();
        assert_eq!(classpath(), isolated);
        assert!(late.exists(), "a reused probe kept {} after Gradle lost it", late.display());
    }
    write(root, "gradle.properties", "org.gradle.daemon=false\n");
    assert_eq!(isolated, classpath(), "the classpath probed while the repository was down was reused");
}

#[test]
fn gradle_single_file_classpath_is_probed_again_after_a_repository_outage() {
    probe_after_a_repository_outage(false);
}

#[test]
fn gradle_single_file_lenient_classpath_is_probed_again_after_a_repository_outage() {
    probe_after_a_repository_outage(true);
}

/// Maven's runtime scope leaves system-scope jars out. The POM reader adds those it can
/// resolve; Maven is asked for the others, and only then.
#[cfg(unix)]
#[test]
fn launch_runtime_classpath_asks_maven_for_system_jars_the_model_cannot_resolve() {
    let system = |path: &str| {
        format!(
            "<dependencies><dependency><groupId>local</groupId><artifactId>tools</artifactId><version>1</version>\
                <scope>system</scope><systemPath>{path}</systemPath></dependency></dependencies>"
        )
    };
    let profile = format!(
        "<profiles><profile><id>jdk</id><activation><jdk>[9,)</jdk></activation>{}</profile></profiles>",
        system("${project.basedir}/tools.jar")
    );
    for (body, probes) in [
        (system("${java.home}/../lib/tools.jar"), "runtime system"),
        (profile, "runtime system"),
        (system("${project.basedir}/local.jar"), "runtime"),
        (String::new(), "runtime"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        write(
            &root,
            "pom.xml",
            &format!(
                "<project><groupId>demo</groupId><artifactId>app</artifactId><version>1</version>{body}</project>"
            ),
        );
        write(&root, "src/main/java/demo/Main.java", "class Main {}");
        write(&root, "tools.jar", "");
        write(
            &root,
            "mvnw",
            &probe_script(
                r#"mkdir -p target/classes
case "$*" in
    *-DincludeScope=system*) echo system >> scopes.txt; printf "$PWD/tools.jar" > "$probe";;
    *-DincludeScope=runtime*) echo runtime >> scopes.txt; : > "$probe";;
esac
"#,
            ),
        );
        ide_core::script::make_executable(&root.join("mvnw"));
        let cache = root.join("cache");
        let model = crate::load(&root, &cache, None);
        let cancel = CancellationToken::new();
        let launch = || module_classpath(&root, &model, &root, false, false, None, &cache, &cancel).unwrap();
        let cp = launch();
        let scopes =
            || fs::read_to_string(root.join("scopes.txt")).unwrap().split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(scopes(), probes, "{body}");
        assert_eq!(std::env::split_paths(&cp).any(|p| p == root.join("tools.jar")), probes.ends_with("system"), "{cp}");
        // The cached classpath has the jar too.
        assert_eq!(launch(), cp);
        assert_eq!(scopes(), probes, "{body}");
    }
}

/// Maven resolves a reactor module's `system`-scope dependency into the runtime classpath
/// of the modules that depend on it. The launch probe must ask Maven for system jars when
/// any module of the target's dependency graph declares one, not only the module itself.
#[cfg(unix)]
#[test]
fn launch_runtime_classpath_asks_maven_for_system_jars_of_upstream_modules() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    write(
        &root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version>
            <packaging>pom</packaging><modules><module>lib</module><module>app</module></modules></project>"#,
    );
    write(
        &root,
        "lib/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>lib</artifactId><dependencies><dependency><groupId>com.sun</groupId><artifactId>tools</artifactId>
            <version>1.8.0</version><scope>system</scope><systemPath>${java.home}/../lib/tools.jar</systemPath>
            </dependency></dependencies></project>"#,
    );
    write(
        &root,
        "app/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>app</artifactId><dependencies><dependency><groupId>demo</groupId><artifactId>lib</artifactId>
            <version>1</version></dependency></dependencies></project>"#,
    );
    write(&root, "app/src/main/java/demo/Main.java", "class Main {}");
    write(&root, "tools.jar", "");
    write(
        &root,
        "mvnw",
        &probe_script(
            r#"all="$*"
pl='.'
while [ $# -gt 0 ]; do
    if [ "$1" = "-pl" ]; then pl="$2"; shift 2; else shift; fi
done
mkdir -p "$pl/target"
case "$all" in
    *-DincludeScope=system*) echo system >> scopes.txt; printf "$PWD/tools.jar" > "$pl/$probe";;
    *-DincludeScope=runtime*) echo runtime >> scopes.txt; : > "$pl/$probe";;
esac
"#,
        ),
    );
    write(&root, "lib/target/keep", "");
    ide_core::script::make_executable(&root.join("mvnw"));
    let cache = root.join("cache");
    let model = crate::load(&root, &cache, None);
    let cancel = CancellationToken::new();
    let launch = || module_classpath(&root, &model, &root.join("app"), false, false, None, &cache, &cancel).unwrap();
    let cp = launch();
    let scopes =
        || fs::read_to_string(root.join("scopes.txt")).unwrap().split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(scopes(), "runtime system");
    assert!(std::env::split_paths(&cp).any(|p| p == root.join("tools.jar")), "{cp}");
}

/// The POM reader resolves the system-scope jars it can for every module of a launch's
/// dependency graph; those of an upstream reactor module reach the launch classpath too.
#[test]
fn maven_system_classpath_finds_static_jars_of_upstream_modules() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    write(
        &root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version>
            <packaging>pom</packaging><modules><module>lib</module><module>app</module></modules></project>"#,
    );
    write(
        &root,
        "lib/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>lib</artifactId><dependencies><dependency><groupId>com.sun</groupId><artifactId>tools</artifactId>
            <version>1.8.0</version><scope>system</scope>
            <systemPath>${project.basedir}/libs/tools.jar</systemPath></dependency></dependencies></project>"#,
    );
    write(
        &root,
        "app/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>app</artifactId><dependencies><dependency><groupId>demo</groupId><artifactId>lib</artifactId>
            <version>1</version></dependency></dependencies></project>"#,
    );
    write(&root, "lib/libs/tools.jar", "");
    let model = crate::load(&root, &root.join("cache"), None);
    let expected = root.join("lib/libs/tools.jar");
    assert_eq!(maven_system_classpath(&root, &model, &root.join("app")), [expected]);
}

/// A launch runs Maven's runtime classpath, which leaves `provided` out: the container
/// supplies those. `-am` still builds a `provided` reactor module so the app compiles
/// against it, and the modules of the reactor it built must not reach the launch (#9537).
#[cfg(unix)]
#[test]
fn launch_classpath_takes_a_classifier_jar_from_maven_instead_of_the_whole_module() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    let module = |name: &str, dependencies: &str| {
        let pom = format!(
            "<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>\
                 <artifactId>{name}</artifactId><dependencies>{dependencies}</dependencies></project>"
        );
        write(root, &format!("{name}/pom.xml"), &pom);
    };
    let dependency = |name: &str, extra: &str| {
        format!(
            "<dependency><groupId>demo</groupId><artifactId>{name}</artifactId><version>1</version>{extra}</dependency>"
        )
    };
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version><packaging>pom</packaging>
            <modules><module>base</module><module>order</module><module>shared</module><module>admin</module></modules></project>"#,
    );
    module("base", "");
    module("order", &dependency("base", ""));
    module("shared", &dependency("order", "<classifier>persistence</classifier>"));
    module("admin", &dependency("shared", ""));
    write(root, "order/src/main/java/demo/Order.java", "class Order {}");
    let script = root.join("mvnw");
    let jar = root.join("order/target/order-1-persistence.jar");
    let probe = format!(
        "pl='.'\nwhile [ $# -gt 0 ]; do\nif [ \"$1\" = \"-pl\" ]; then pl=\"$2\"; shift 2; else shift; fi\ndone\nmkdir -p \"$pl/target\"\nprintf '%s' '{}' > \"$pl/$probe\"\n",
        jar.display()
    );
    fs::write(&script, probe_script(&probe)).unwrap();
    ide_core::script::make_executable(&script);
    let cache = root.join("cache");
    let model = crate::load(root, &cache, None);
    for name in ["base", "order", "shared", "admin"] {
        fs::create_dir_all(root.join(name).join("target/classes")).unwrap();
    }
    let cancel = CancellationToken::new();
    let admin = root.join("admin");
    let order = root.join("order/target/classes");
    for (test, provided) in [(false, false), (false, true), (true, false)] {
        let cp = module_classpath(root, &model, &admin, test, provided, None, &cache, &cancel).unwrap();
        let cp: Vec<PathBuf> = std::env::split_paths(&cp).collect();
        assert!(!cp.contains(&order), "{cp:?}");
        assert!(cp.contains(&jar), "{cp:?}");
        // The jar's POM brings the module's own dependencies along.
        for name in ["base", "shared", "admin"] {
            assert!(cp.contains(&root.join(name).join("target/classes")), "{name}: {cp:?}");
        }
    }
    let maven = model.maven.as_ref().unwrap();
    assert!(!maven_classpath_output_dirs(root, maven, &admin, false).contains(&order));
    assert!(!launch_required_class_dirs(root, &model, &admin, false).contains(&order));
    // Maven still builds the module, which packs the jar.
    assert!(maven_launch_output_dirs(root, maven, &admin, false).contains(&order));
    // So a change of its sources is a change of the launch.
    let prints = || launch_fingerprint(root, &model, &admin, false, None, &cancel).unwrap().unwrap();
    let before = prints();
    write(root, "order/src/main/java/demo/Order.java", "class Order { int id; }");
    assert!(prints() != before);

    // A dependency on the module itself, from anywhere, brings its classes back.
    module("admin", &(dependency("shared", "") + &dependency("order", "")));
    let model = crate::load(root, &cache, None);
    let cp = module_classpath(root, &model, &admin, false, false, None, &cache, &cancel).unwrap();
    assert!(std::env::split_paths(&cp).any(|p| p == order), "{cp}");
}

#[cfg(unix)]
#[test]
fn launch_runtime_classpath_leaves_out_provided_and_test_reactor_modules() {
    let dir = tempfile::tempdir().unwrap();
    let root_buf = dunce::canonicalize(dir.path()).unwrap();
    let root = root_buf.as_path();
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version>
            <packaging>pom</packaging><modules><module>lib</module><module>license</module><module>app</module></modules></project>"#,
    );
    write(
        root,
        "lib/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>lib</artifactId><dependencies>
            <dependency><groupId>demo</groupId><artifactId>license</artifactId><version>1</version></dependency>
            </dependencies></project>"#,
    );
    write(
        root,
        "license/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>license</artifactId></project>"#,
    );
    write(
        root,
        "app/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
            <artifactId>app</artifactId><dependencies>
            <dependency><groupId>demo</groupId><artifactId>lib</artifactId><version>1</version></dependency>
            <dependency><groupId>demo</groupId><artifactId>license</artifactId><version>1</version>
            <scope>provided</scope></dependency></dependencies></project>"#,
    );
    write(root, "app/src/main/java/demo/Main.java", "class Main {}");
    let script = root.join("mvnw");
    fs::write(
            &script,
            probe_script("printf '%s\\n' \"$@\" > args.txt\npl='.'\nwhile [ $# -gt 0 ]; do\nif [ \"$1\" = \"-pl\" ]; then pl=\"$2\"; shift 2; else shift; fi\ndone\nmkdir -p \"$pl/target\"\nprintf '/repo/runtime.jar' > \"$pl/$probe\"\n"),
        )
        .unwrap();
    ide_core::script::make_executable(&script);
    let model = crate::load(root, &root.join("cache"), None);
    for dir in ["app/target/classes", "lib/target/classes", "license/target/classes"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    let cache = root.join("cache");
    let cancel = CancellationToken::new();
    let app = root.join("app");
    let provided = root.join("license/target/classes");
    let runtime: Vec<PathBuf> =
        std::env::split_paths(&module_classpath(root, &model, &app, false, false, None, &cache, &cancel).unwrap())
            .collect();
    let test: Vec<PathBuf> =
        std::env::split_paths(&module_classpath(root, &model, &app, true, false, None, &cache, &cancel).unwrap())
            .collect();
    let file = root.join("app/src/main/java/demo/Main.java");
    let target = single_file_target(root, &model, &file).unwrap();
    let compile: Vec<PathBuf> = std::env::split_paths(&single_file_classpath(root, &model, &target).unwrap()).collect();
    println!(
        "{{\"provided_on_runtime_classpath\":{},\"provided_on_test_classpath\":{},\"provided_on_compile_classpath\":{},\"compile_scope_module_on_runtime_classpath\":{},\"runtime_jar_on_runtime_classpath\":{}}}",
        runtime.contains(&provided),
        test.contains(&provided),
        compile.contains(&provided),
        runtime.contains(&root.join("lib/target/classes")),
        runtime.iter().any(|p| p.ends_with("runtime.jar")),
    );
    assert!(!runtime.contains(&provided), "the launch runs a provided module's classes: {runtime:?}");
    assert!(runtime.iter().any(|p| p.ends_with("runtime.jar")), "{runtime:?}");
    // A compile-scoped reactor module still shadows its installed snapshot.
    assert!(runtime.contains(&root.join("lib/target/classes")), "{runtime:?}");
    // Maven's test classpath and javac's compile classpath do include `provided`.
    assert!(test.contains(&provided), "{test:?}");
    assert!(compile.contains(&provided), "{compile:?}");

    let pom = app.join("pom.xml");
    let text = fs::read_to_string(&pom).unwrap().replace("<scope>provided</scope>", "<scope>test</scope>");
    fs::write(pom, text).unwrap();
    let model = crate::load(root, &cache, None);
    let runtime_cp = module_classpath(root, &model, &app, false, false, None, &cache, &cancel).unwrap();
    assert!(!std::env::split_paths(&runtime_cp).any(|p| p == provided), "{runtime_cp}");
    let test_cp = module_classpath(root, &model, &app, true, false, None, &cache, &cancel).unwrap();
    assert!(std::env::split_paths(&test_cp).any(|p| p == provided), "{test_cp}");
}
