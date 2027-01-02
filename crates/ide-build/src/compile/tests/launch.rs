use super::write;
#[cfg(unix)]
use crate::compile::launch::build_for_launch;
use crate::compile::launch::{
    LAUNCH_TEST_JARS, launch_class_dirs, launch_has_non_java_sources, launch_plan, launch_reactor, merged_launch_plan,
};
use crate::compile::plans::maven::{has_non_java_sources, maven_launch_projects};
use crate::compile::plans::{plan, subdir};
use crate::compile::tests::run::reactor_model;
use crate::compile::{BuildKind, BuildPlan, BuildSystem};
use crate::{BuildModel, maven};
use ide_core::CancellationToken;
use std::path::Path;

/// Launch outputs use the platform separator throughout, so they compare equal to
/// the same directories as JDT LS reports them.
#[test]
fn launch_dirs_use_one_separator() {
    let root = tempfile::tempdir().unwrap();
    let module = subdir(root.path(), "parent/app");
    for dir in ["target/classes", "target/test-classes", "build/classes/java/main", "build/resources/test"] {
        std::fs::create_dir_all(subdir(&module, dir)).unwrap();
    }
    let foreign = if std::path::MAIN_SEPARATOR == '\\' { '/' } else { '\\' };
    let dirs =
        [launch_class_dirs(BuildSystem::Maven, &module, true), launch_class_dirs(BuildSystem::Gradle, &module, true)]
            .concat();
    assert_eq!(dirs.len(), 4, "{dirs:?}");
    for dir in &dirs {
        let suffix = dir.strip_prefix(root.path()).unwrap().to_string_lossy().into_owned();
        assert!(!suffix.contains(foreign), "{suffix}");
    }
    assert_eq!(subdir(root.path(), ""), root.path());
    assert_eq!(subdir(root.path(), "a//b/"), root.path().join("a").join("b"));
}

#[test]
fn mixed_launch_detection_follows_only_reactor_dependencies() {
    for extension in ["kt", "groovy", "scala"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut model = reactor_model();
        write(root, "app/src/main/java/Application.java", "class Application {}");
        write(root, &format!("unrelated/src/main/java/Other.{extension}"), "");
        assert!(!launch_has_non_java_sources(root, &model, &root.join("app"), false));
        write(root, &format!("lib/src/main/java/Channel.{extension}"), "");
        assert!(launch_has_non_java_sources(root, &model, &root.join("app"), false));
        assert_eq!(
            maven_launch_projects(root, model.maven.as_ref().unwrap(), &root.join("app"), false).len(),
            3,
            "cycles terminate"
        );
        let m = model.maven.as_mut().unwrap();
        m.projects[2].dependencies[0].scope = "test".into();
        assert!(
            !launch_has_non_java_sources(root, &model, &root.join("app"), true),
            "upstream test dependencies are not transitive"
        );
        let m = model.maven.as_mut().unwrap();
        m.projects[1].dependencies[0].scope = "test".into();
        m.projects[2].dependencies[0].scope = "compile".into();
        assert!(!launch_has_non_java_sources(root, &model, &root.join("app"), false));
        assert!(launch_has_non_java_sources(root, &model, &root.join("app"), true));
        model.maven.as_mut().unwrap().projects[2].dependencies[0].version = Some("external".into());
        assert!(!launch_has_non_java_sources(root, &model, &root.join("app"), true));
        model.maven.as_mut().unwrap().projects[2].dependencies[0].version = Some("1".into());
        model.maven.as_mut().unwrap().projects[3].aggregated = false;
        model.maven.as_mut().unwrap().projects[0].modules.retain(|p| p != "lib/pom.xml");
        assert!(
            !launch_has_non_java_sources(root, &model, &root.join("app"), true),
            "another linked reactor is external"
        );
    }
}

#[test]
fn pure_java_maven_ignores_uncompiled_non_java_files_and_resources() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    write(
        root,
        "pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <groupId>com.example</groupId>
              <artifactId>reactor</artifactId>
              <version>1.0.0</version>
              <packaging>pom</packaging>
              <modules><module>lib</module><module>app</module></modules>
            </project>"#,
    );
    write(
        root,
        "lib/pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <parent><groupId>com.example</groupId><artifactId>reactor</artifactId><version>1.0.0</version></parent>
              <artifactId>lib</artifactId>
            </project>"#,
    );
    write(
        root,
        "app/pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <parent><groupId>com.example</groupId><artifactId>reactor</artifactId><version>1.0.0</version></parent>
              <artifactId>app</artifactId>
              <dependencies>
                <dependency><groupId>com.example</groupId><artifactId>lib</artifactId><version>1.0.0</version></dependency>
              </dependencies>
            </project>"#,
    );
    write(root, "app/src/main/java/App.java", "class App {}");
    write(root, "lib/src/main/java/com/example/script.groovy", "println 'hi'");
    write(root, "lib/src/main/resources/scripts/rule.groovy", "println 'rule'");
    write(root, "lib/src/main/java/com/example/Note.kt", "fun f() {}");
    write(root, "lib/src/main/java/com/example/Note.scala", "object Note");

    let model = crate::load(root, &cache, Some(root.join("m2")));
    assert!(!launch_has_non_java_sources(root, &model, &root.join("app"), false));
    assert!(!launch_has_non_java_sources(root, &model, &root.join("app"), true));
    assert!(!has_non_java_sources(&root.join("nonexistent")));

    // Resource directories are never treated as compiled sources, even in the 1-arg helper.
    let res_only = tmp.path().join("res-only");
    write(&res_only, "src/main/resources/scripts/rule.groovy", "println 'rule'");
    write(&res_only, "src/test/resources/fixture.kt", "class Fixture");
    assert!(!has_non_java_sources(&res_only));
    assert!(!launch_has_non_java_sources(root, &BuildModel::default(), &res_only, true));
}

#[test]
fn maven_non_java_detection_respects_compiler_plugins_compiler_id_extensions_and_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    let load = || crate::load(root, &cache, Some(root.join("m2")));

    // 1. gmavenplus-plugin on lib with a Spock test only: main launch stays on jbuild, test launch delegates.
    write(
        root,
        "pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <groupId>com.example</groupId>
              <artifactId>reactor</artifactId>
              <version>1.0.0</version>
              <packaging>pom</packaging>
              <modules><module>lib</module><module>app</module></modules>
            </project>"#,
    );
    write(
        root,
        "lib/pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <parent><groupId>com.example</groupId><artifactId>reactor</artifactId><version>1.0.0</version></parent>
              <artifactId>lib</artifactId>
              <build><plugins><plugin>
                <groupId>org.codehaus.gmavenplus</groupId>
                <artifactId>gmavenplus-plugin</artifactId>
              </plugin></plugins></build>
            </project>"#,
    );
    write(
        root,
        "app/pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <parent><groupId>com.example</groupId><artifactId>reactor</artifactId><version>1.0.0</version></parent>
              <artifactId>app</artifactId>
              <dependencies>
                <dependency><groupId>com.example</groupId><artifactId>lib</artifactId><version>1.0.0</version></dependency>
              </dependencies>
            </project>"#,
    );
    write(root, "lib/src/test/groovy/LibSpec.groovy", "class LibSpec {}");
    write(root, "lib/src/main/resources/scripts/runtime.groovy", "1 + 1");
    let model = load();
    assert!(!launch_has_non_java_sources(root, &model, &root.join("lib"), false));
    assert!(launch_has_non_java_sources(root, &model, &root.join("lib"), true));
    assert!(!launch_has_non_java_sources(root, &model, &root.join("app"), false));
    assert!(!launch_has_non_java_sources(root, &model, &root.join("app"), true));

    // Upstream test-jar dependency compiles lib's tests even for app's main launch.
    write(
        root,
        "app/pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <parent><groupId>com.example</groupId><artifactId>reactor</artifactId><version>1.0.0</version></parent>
              <artifactId>app</artifactId>
              <dependencies>
                <dependency><groupId>com.example</groupId><artifactId>lib</artifactId><version>1.0.0</version><type>test-jar</type></dependency>
              </dependencies>
            </project>"#,
    );
    assert!(launch_has_non_java_sources(root, &load(), &root.join("app"), false));

    // 2. Inherited kotlin-maven-plugin from parent POM detects Kotlin under a package named `resources`,
    //    while ignoring uncompiled Groovy scripts when only Kotlin is configured.
    write(
        root,
        "pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <groupId>com.example</groupId>
              <artifactId>reactor</artifactId>
              <version>1.0.0</version>
              <packaging>pom</packaging>
              <modules><module>lib</module><module>app</module></modules>
              <build><plugins><plugin>
                <groupId>org.jetbrains.kotlin</groupId>
                <artifactId>kotlin-maven-plugin</artifactId>
              </plugin></plugins></build>
            </project>"#,
    );
    write(
        root,
        "lib/pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <parent><groupId>com.example</groupId><artifactId>reactor</artifactId><version>1.0.0</version></parent>
              <artifactId>lib</artifactId>
            </project>"#,
    );
    write(root, "lib/src/main/java/script.groovy", "println 1");
    assert!(!launch_has_non_java_sources(root, &load(), &root.join("lib"), false));
    write(root, "lib/src/main/kotlin/com/example/resources/Helper.kt", "class Helper");
    assert!(launch_has_non_java_sources(root, &load(), &root.join("lib"), false));

    // 3. Non-javac `<compilerId>` (e.g. groovy-eclipse-compiler), missing parent, and `.mvn/extensions.xml`
    //    conservatively detect non-Java sources.
    let ec = tmp.path().join("groovy-eclipse");
    write(
        &ec,
        "pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <groupId>com.example</groupId>
              <artifactId>ec</artifactId>
              <version>1.0.0</version>
              <build><plugins><plugin>
                <artifactId>maven-compiler-plugin</artifactId>
                <configuration><compilerId>groovy-eclipse-compiler</compilerId></configuration>
              </plugin></plugins></build>
            </project>"#,
    );
    write(&ec, "src/main/java/A.groovy", "class A {}");
    let ec_model = crate::load(&ec, &ec.join("cache"), Some(root.join("m2")));
    assert!(launch_has_non_java_sources(&ec, &ec_model, &ec, false));

    let missing = tmp.path().join("missing-parent");
    write(
        &missing,
        "pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <parent><groupId>com.missing</groupId><artifactId>ext-parent</artifactId><version>1.0</version></parent>
              <artifactId>child</artifactId>
            </project>"#,
    );
    write(&missing, "src/main/java/A.groovy", "class A {}");
    let missing_model = crate::load(&missing, &missing.join("cache"), Some(root.join("m2")));
    assert!(launch_has_non_java_sources(&missing, &missing_model, &missing, false));

    let ext = tmp.path().join("core-ext");
    write(
        &ext,
        "pom.xml",
        r#"<project>
              <modelVersion>4.0.0</modelVersion>
              <groupId>com.example</groupId>
              <artifactId>ext</artifactId>
              <version>1.0.0</version>
            </project>"#,
    );
    write(&ext, ".mvn/extensions.xml", "<extensions/>");
    write(&ext, "src/main/java/A.groovy", "class A {}");
    let ext_model = crate::load(&ext, &ext.join("cache"), Some(root.join("m2")));
    assert!(launch_has_non_java_sources(&ext, &ext_model, &ext, false));

    // 4. Non-Maven (Gradle / plain) launch skips src/test on main launches and includes it on test launches.
    let gradle = tmp.path().join("gradle-app");
    write(&gradle, "src/test/groovy/AppSpec.groovy", "class AppSpec {}");
    assert!(!launch_has_non_java_sources(&gradle, &BuildModel::default(), &gradle, false));
    assert!(launch_has_non_java_sources(&gradle, &BuildModel::default(), &gradle, true));
}

#[test]
fn maven_launch_steps_use_reactor_settings_and_launch_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "app/pom.xml", "<project/>");
    let model = reactor_model();
    for (test, goal) in [(false, "process-classes"), (true, "process-test-classes")] {
        // A normal launch is incremental: no `clean` (IDEA's Make, not Rebuild).
        let plan =
            launch_plan(root, &model, &root.join("app"), test, BuildKind::Build, &CancellationToken::new()).unwrap();
        let step = &plan.steps[0];
        assert_eq!(step.cwd, root);
        assert_eq!(step.program, "mvnw");
        assert_eq!(step.env["JAVA_HOME"], "/jdk");
        assert_eq!(
            step.args,
            [
                "-B",
                "-Dstyle.color=never",
                maven::LOCAL_REPO_TRACKING_ARG,
                "-s",
                "settings.xml",
                "-Djacoco.skip=true",
                "-pl",
                "app",
                "-am",
                goal
            ]
        );
        // Rebuild cleans first, as IDEA's Rebuild does.
        let plan =
            launch_plan(root, &model, &root.join("app"), test, BuildKind::Rebuild, &CancellationToken::new()).unwrap();
        assert_eq!(
            plan.steps[0].args,
            [
                "-B",
                "-Dstyle.color=never",
                maven::LOCAL_REPO_TRACKING_ARG,
                "-s",
                "settings.xml",
                "-Djacoco.skip=true",
                "-pl",
                "app",
                "-am",
                "clean",
                goal
            ]
        );
    }
}

#[test]
fn maven_launch_compiles_reactor_test_jars_in_the_selected_build() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["app", "unrelated"] {
        write(root, &format!("{dir}/pom.xml"), "<project/>");
    }
    let mut model = reactor_model();
    let cancel = CancellationToken::new();
    let launch = |model: &BuildModel, dirs: &[&str]| {
        let modules = dirs.iter().map(|d| root.join(d)).collect::<Vec<_>>();
        let plan = merged_launch_plan(root, model, &modules, false, BuildKind::Rebuild, &cancel).unwrap();
        let args = &plan.steps[0].args;
        assert!(args.windows(2).any(|a| a == ["clean", "process-classes"]), "{args:?}");
        args.iter().any(|arg| arg == LAUNCH_TEST_JARS)
    };
    let projects = &mut model.maven.as_mut().unwrap().projects;
    projects[3].dependencies.clear();
    projects[3].version = "3.1.0-local".into();
    let dep = &mut projects[2].dependencies[0];
    dep.version = Some("3.1.0-local".into());
    dep.kind = "test-jar".into();
    dep.scope = "test".into();
    assert!(!launch(&model, &["unrelated"]));
    assert!(launch(&model, &["unrelated", "app"]));
    let dep = &mut model.maven.as_mut().unwrap().projects[2].dependencies[0];
    dep.kind = "jar".into();
    dep.scope = "compile".into();
    dep.classifier = Some("tests".into());
    assert!(launch(&model, &["app"]));
    model.maven.as_mut().unwrap().projects[2].dependencies[0].version = Some("3.1.0".into());
    assert!(!launch(&model, &["app"]));
}

#[test]
fn sbt_launch_compiles_tests_only_for_a_test_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "build.sbt", "lazy val root = project in file(\".\")\nlazy val core = project\n");
    write(root, "core/src/main/scala/Main.scala", "object Main");
    let model = BuildModel { sbt: crate::sbt::load(root), ..BuildModel::default() };
    let cancel = CancellationToken::new();
    for (module, test, kind, tasks) in [
        ("core", false, BuildKind::Build, vec!["core/compile"]),
        ("core", false, BuildKind::Rebuild, vec!["core/clean", "core/compile"]),
        ("core", true, BuildKind::Build, vec!["core/compile", "core/Test/compile"]),
        ("", false, BuildKind::Build, vec!["compile"]),
        ("", true, BuildKind::Rebuild, vec!["clean", "compile", "Test/compile"]),
    ] {
        let plan = launch_plan(root, &model, &subdir(root, module), test, kind, &cancel).unwrap();
        assert_eq!(plan.system, BuildSystem::Sbt);
        assert_eq!(&plan.steps[0].args[2..], tasks);
    }
}

#[test]
fn launches_of_one_reactor_merge_into_one_module_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["app", "lib", "unrelated"] {
        write(root, &format!("{dir}/pom.xml"), "<project/>");
    }
    let mut model = reactor_model();
    let cancel = CancellationToken::new();
    let modules = |dirs: &[&str]| dirs.iter().map(|d| root.join(d)).collect::<Vec<_>>();
    let selection = |plan: BuildPlan| {
        let args = &plan.steps[0].args;
        args.iter().position(|a| a == "-pl").map(|i| (args[i + 1].clone(), args[i + 2].clone(), args.len()))
    };
    assert_eq!(launch_reactor(root, &model, &root.join("lib")).as_deref(), Some(""));
    let plan =
        merged_launch_plan(root, &model, &modules(&["lib", "app", "lib"]), false, BuildKind::Build, &cancel).unwrap();
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.steps[0].args.last().unwrap(), "process-classes");
    assert_eq!(selection(plan), Some(("app,lib".into(), "-am".into(), 10)));
    // One module: exactly the single launch's step.
    let single = merged_launch_plan(root, &model, &modules(&["app"]), true, BuildKind::Rebuild, &cancel).unwrap();
    let expected = launch_plan(root, &model, &root.join("app"), true, BuildKind::Rebuild, &cancel).unwrap();
    assert_eq!(single.steps[0].args, expected.steps[0].args);
    // The reactor root among them builds the whole reactor.
    model.maven.as_mut().unwrap().projects[0].packaging = "jar".into();
    let whole = merged_launch_plan(root, &model, &modules(&["app", ""]), false, BuildKind::Build, &cancel).unwrap();
    assert_eq!(selection(whole), None);
    // Another linked reactor can't join the step.
    let m = model.maven.as_mut().unwrap();
    m.projects[4].aggregated = false;
    m.projects[4].command = "other".into();
    m.projects[0].modules.retain(|p| p != "unrelated/pom.xml");
    assert_eq!(launch_reactor(root, &model, &root.join("unrelated")).as_deref(), Some("unrelated"));
    assert!(
        merged_launch_plan(root, &model, &modules(&["app", "unrelated"]), false, BuildKind::Build, &cancel).is_err()
    );
}

#[test]
fn gradle_launch_compiles_tests_only_for_a_test_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("g");
    write(&root, "settings.gradle", "include 'app'");
    write(&root, "build.gradle", "apply plugin: 'java'");
    write(&root, "app/build.gradle", "apply plugin: 'java'");
    let model = crate::load(&root, &tmp.path().join("cache"), None);
    let args = |module: &Path, test, kind| {
        launch_plan(&root, &model, module, test, kind, &CancellationToken::new()).unwrap().steps[0].args.clone()
    };
    let app = root.join("app");
    assert_eq!(args(&app, false, BuildKind::Build), ["--console=plain", ":app:classes"]);
    assert_eq!(args(&app, false, BuildKind::Rebuild), ["--console=plain", ":app:clean", ":app:classes"]);
    assert_eq!(args(&app, true, BuildKind::Build), ["--console=plain", ":app:classes", ":app:testClasses"]);
    assert_eq!(args(&root, false, BuildKind::Build), ["--console=plain", "classes"]);
    assert_eq!(args(&root, true, BuildKind::Build), ["--console=plain", "classes", "testClasses"]);
}

#[cfg(unix)]
#[test]
fn external_launch_returns_upstream_outputs_and_blocks_failure_or_cancellation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "app/pom.xml", "<project/>");
    write(
        root,
        "mvnw",
        "#!/bin/sh\nmkdir -p app/target/classes middle/target/classes lib/target/classes app/target/test-classes\n",
    );
    let wrapper = root.join("mvnw");
    ide_core::script::make_executable(&wrapper);
    let mut model = reactor_model();
    model.maven.as_mut().unwrap().projects[0].command = wrapper.to_string_lossy().into_owned();
    let dirs =
        build_for_launch(root, &model, &root.join("app"), true, BuildKind::Build, &CancellationToken::new(), &|_| {})
            .unwrap();
    assert_eq!(
        dirs.class_dirs,
        ["app/target/test-classes", "app/target/classes", "middle/target/classes", "lib/target/classes"]
            .map(|p| root.join(p))
    );
    write(
        root,
        "mvnw",
        "#!/bin/sh\necho '[ERROR] Kotlin compilation failed: unresolved reference broken' >&2\nexit 1\n",
    );
    let error =
        build_for_launch(root, &model, &root.join("app"), false, BuildKind::Build, &CancellationToken::new(), &|_| {})
            .unwrap()
            .failure
            .unwrap();
    assert!(error.contains("Kotlin compilation failed"), "{error}");
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(
        build_for_launch(root, &model, &root.join("app"), false, BuildKind::Build, &cancel, &|_| {}).unwrap_err().kind,
        ide_core::error::ErrorKind::Cancelled
    );
}

#[test]
fn non_java_launch_class_dirs() {
    let tmp = tempfile::tempdir().unwrap();
    let m = tmp.path();
    assert!(!has_non_java_sources(m));
    write(m, "src/main/java/A.java", "class A {}");
    assert!(!has_non_java_sources(m));
    write(m, "src/main/kotlin/a/App.kt", "fun main() {}");
    assert!(has_non_java_sources(m));
    let g = tmp.path().join("g");
    write(&g, "src/test/groovy/ASpec.groovy", "class ASpec {}");
    assert!(has_non_java_sources(&g));
    for d in ["build/classes/kotlin/main", "build/classes/kotlin/test", "build/resources/main", "target/classes"] {
        std::fs::create_dir_all(m.join(d)).unwrap();
    }
    assert_eq!(
        launch_class_dirs(BuildSystem::Gradle, m, false),
        [m.join("build/classes/kotlin/main"), m.join("build/resources/main")]
    );
    assert_eq!(launch_class_dirs(BuildSystem::Gradle, m, true)[0], m.join("build/classes/kotlin/test"));
    assert_eq!(launch_class_dirs(BuildSystem::Maven, m, true), [m.join("target/classes")]);
}

#[test]
fn polyglot_root_targets_selected_subproject_or_combines_sibling_builds() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("polyglot");
    write(&root, "Cargo.toml", "[package]\nname = \"root\"\nversion = \"0.1.0\"\n");
    write(
        &root,
        "fixtures/java-app/pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>t</groupId><artifactId>app</artifactId><version>1</version></project>",
    );
    write(&root, "fixtures/kotlin-gradle/build.gradle.kts", "plugins { kotlin(\"jvm\") }\n");
    let model = crate::load(&root, &tmp.path().join("cache"), None);

    let maven = plan(
        &root,
        &model,
        BuildKind::Build,
        Some(&root.join("fixtures/java-app")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(maven.system, BuildSystem::Maven);
    assert_eq!(maven.steps.len(), 1);
    assert_eq!(maven.steps[0].cwd, root.join("fixtures/java-app"));

    let gradle = plan(
        &root,
        &model,
        BuildKind::Build,
        Some(&root.join("fixtures/kotlin-gradle")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(gradle.system, BuildSystem::Gradle);
    assert_eq!(gradle.steps.len(), 1);
    assert_eq!(gradle.steps[0].cwd, root.join("fixtures/kotlin-gradle"));

    let cargo = plan(&root, &model, BuildKind::Build, Some(&root), None, None, &CancellationToken::new()).unwrap();
    assert_eq!(cargo.system, BuildSystem::Cargo);
    assert_eq!(cargo.steps[0].cwd, root);

    // Folder without a root build file builds both linked Gradle and Maven subprojects on Build Project.
    let mixed = tmp.path().join("mixed");
    write(&mixed, "gradle-app/build.gradle.kts", "plugins { java }\n");
    write(
        &mixed,
        "maven-app/pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>t</groupId><artifactId>m</artifactId><version>1</version></project>",
    );
    let mixed_model = crate::load(&mixed, &tmp.path().join("cache2"), None);
    let all = plan(&mixed, &mixed_model, BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(all.steps.len(), 2);
    assert_eq!(all.steps[0].cwd, mixed.join("gradle-app"));
    assert_eq!(all.steps[1].cwd, mixed.join("maven-app"));
    // A root package.json with scripts only doesn't hide them; one with TypeScript sources is the build.
    write(&mixed, "package.json", r#"{"scripts":{"dev":"node dev.mjs"}}"#);
    let all = plan(&mixed, &mixed_model, BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(all.steps.len(), 2);
    write(&mixed, "tsconfig.json", "{}");
    let ts = plan(&mixed, &mixed_model, BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(ts.system, BuildSystem::TypeScript);
}

#[test]
fn go_directory_target_builds_that_package_without_stepping_to_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("go-app");
    write(&root, "go.mod", "module example.com/app\n\ngo 1.22\n");
    write(&root, "cmd/server/main.go", "package main\nfunc main() {}\n");

    let pkg = plan(
        &root,
        &BuildModel::default(),
        BuildKind::Build,
        Some(&root.join("cmd/server")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(pkg.system, BuildSystem::Go);
    assert_eq!(pkg.steps[0].cwd, root);
    assert_eq!(pkg.steps[0].args, ["build", "./cmd/server/..."]);

    let whole =
        plan(&root, &BuildModel::default(), BuildKind::Build, Some(&root), None, None, &CancellationToken::new())
            .unwrap();
    assert_eq!(whole.steps[0].cwd, root);
    assert_eq!(whole.steps[0].args, ["build", "./..."]);
}
