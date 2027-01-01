use crate::gradle;
#[cfg(unix)]
use crate::gradle::GradleModel;
use crate::gradle::{GradleTask, ReportedProject, parse_reported_projects};
use crate::process::Output;
use crate::sync::errors::{error_summary, gradle_jvm_hint};
use crate::sync::gradle::{
    GRADLE_CACHE, GradleCache, apply_gradle_cache, hash_gradle_files, reported_gradle_projects, sync_gradle_model,
};
#[cfg(unix)]
use crate::sync::gradle::{MODEL_INIT_SCRIPT, sync_gradle};
use crate::sync::{SyncOptions, SyncProgress, read_cache, without_gradle_progress, write_cache};
use ide_core::CancellationToken;
#[cfg(unix)]
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

#[test]
fn gradle_lifecycle_lines_stay_out_of_what_is_parsed() {
    let text = "Running Stonecutter 0.10.1\n> Task :buildSrc:compileJava UP-TO-DATE\n\n> Configure project :app\nFabric Loom: 1.19.7\n\
FAILURE: Build failed with an exception.\n* What went wrong:\n> Could not resolve com.example:lib:1.0.\n";
    let kept = without_gradle_progress(text);
    assert!(!kept.contains("> Task") && !kept.contains("> Configure project"), "{kept}");
    assert_eq!(
        error_summary(&Output { success: false, text: kept, truncated: false }),
        "Could not resolve com.example:lib:1.0."
    );
}

#[test]
fn gradle_lifecycle_output_keeps_the_model_and_tasks() {
    let quiet = "@openidea-model\t{\"path\":\":app\",\"dir\":\"/p/app\"}\nBuild tasks\n-----------\napp:assemble - Assembles app\n\n";
    let output = format!("> Configure project :app\n> Task :tasks\n{quiet}BUILD SUCCESSFUL in 1s\n");
    let kept = without_gradle_progress(&output);
    assert_eq!(parse_reported_projects(&kept)[0].path, ":app");
    assert_eq!(gradle::parse_tasks(&kept)[0].1.name, "assemble");
    assert_eq!(gradle::parse_tasks(&kept), gradle::parse_tasks(quiet));
}

#[test]
fn output_lines_are_progress_events_of_their_own() {
    let line = SyncProgress::line("[INFO] Scanning");
    assert_eq!((line.line.as_deref(), line.message.as_str(), line.fraction), (Some("[INFO] Scanning"), "", None));
    assert_eq!(SyncProgress::step("Loading", Some(0.5)).line, None);
}

/// Fabric Loom 1.19 on a Java 17 Gradle JVM, as Gradle 9.8.1 prints it: the root cause is the
/// last `> ` line, five lines down, and the JVM it needs leads the summary.
#[test]
fn a_gradle_failure_leads_with_its_root_cause() {
    let text = "FAILURE: Build failed with an exception.\n\n\
* What went wrong:\n\
A problem occurred configuring root project 'mod'.\n\
> Could not resolve all artifacts for configuration 'classpath'.\n   \
> Could not resolve net.fabricmc:fabric-loom:1.19.4.\n     \
Required by:\n         \
buildscript of root project 'mod' > net.fabricmc.fabric-loom:net.fabricmc.fabric-loom.gradle.plugin:1.19.4\n      \
> Dependency requires at least JVM runtime version 25. This build uses a Java 17 JVM.\n\n\
* Try:\n\
> Run this build using a Java 25 or newer JVM.\n\
> Run with --stacktrace option to get the stack trace.\n\n\
BUILD FAILED in 4s\n";
    let summary = error_summary(&Output { success: false, text: text.into(), truncated: false });
    let lines: Vec<&str> = summary.lines().collect();
    assert_eq!(lines[0], "Gradle runs on Java 17, but this build needs JDK 25 or newer.");
    assert_eq!(lines[1], "Dependency requires at least JVM runtime version 25. This build uses a Java 17 JVM.");
    assert_eq!(lines[3], "A problem occurred configuring root project 'mod'.");
    assert!(summary.contains("   > Could not resolve net.fabricmc:fabric-loom:1.19.4."), "{summary}");
    assert!(!summary.contains("* Try") && !summary.contains("--stacktrace") && !summary.contains("FAILURE"));
}

#[test]
fn several_gradle_failures_and_other_jvm_messages() {
    let text = "FAILURE: Build completed with 2 failures.\n\n1: Task failed with an exception.\n-----------\n\
* What went wrong:\nExecution failed for task ':a:compileJava'.\n> Compilation failed; see the compiler output below.\n\n\
* Try:\n> Run with --info.\n==============================================================================\n\n\
2: Task failed with an exception.\n-----------\n* What went wrong:\nExecution failed for task ':b:test'.\n\
> There were failing tests.\n\n* Try:\n> Run with --scan.\n\nBUILD FAILED in 9s\n";
    let summary = error_summary(&Output { success: false, text: text.into(), truncated: false });
    assert_eq!(
        summary,
        "Compilation failed; see the compiler output below.\n\n\
             Execution failed for task ':a:compileJava'.\n> Compilation failed; see the compiler output below.\n\n\
             Execution failed for task ':b:test'.\n> There were failing tests."
    );
    assert_eq!(
        gradle_jvm_hint("Gradle requires JVM 17 or later to run. Your build is currently configured to use JVM 11."),
        Some("Gradle runs on Java 11, but this build needs JDK 17 or newer.".into())
    );
    assert_eq!(
        gradle_jvm_hint("> Unsupported class file major version 69"),
        Some("Gradle runs on an older Java, but this build needs JDK 25 or newer.".into())
    );
    for (line, java) in [
        // Gradle 7.5, 7.2 and 6.9.4.
        (
            "> BUG! exception in phase 'semantic analysis' in source unit '_BuildScript_' Unsupported class file major version 65",
            21,
        ),
        ("  General error during conversion: Unsupported class file major version 65", 21),
        ("  General error during semantic analysis: Unsupported class file major version 61", 17),
    ] {
        assert_eq!(
            gradle_jvm_hint(line),
            Some(format!(
                "This Gradle version does not support Java {java}. \
                     Choose an older Gradle JVM or use a newer Gradle version."
            ))
        );
    }
    assert_eq!(gradle_jvm_hint("Could not resolve com.example:lib:1.0."), None);
}

#[cfg(unix)]
#[test]
fn unavailable_gradle_launchers_are_cached_without_stopping_other_builds() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for dir in ["a", "b"] {
        std::fs::create_dir(root.join(dir)).unwrap();
        std::fs::write(root.join(dir).join("build.gradle"), "").unwrap();
    }
    let wrapper = root.join("b/gradlew");
    std::fs::write(&wrapper, "#!/bin/sh\nprintf '%s\\n' 'Build tasks' '-----------' 'healthy - ok'\n").unwrap();
    ide_core::script::make_executable(&wrapper);
    let settings = ide_core::settings::GradleSettings {
        linked_projects: Some(vec!["a".into(), "b".into()]),
        ..Default::default()
    };
    let mut models = gradle::load_linked(root, &settings);
    models[0].command = root.join("a/missing-gradlew").to_string_lossy().into_owned();
    let cache = root.join("cache");
    let run = |model: &GradleModel| {
        sync_gradle_model(root, &cache, model, &SyncOptions::default(), &CancellationToken::new(), &|_| {})
    };
    for model in &models {
        run(model).unwrap();
    }
    let loaded = crate::load_linked(root, &cache, None, &Default::default(), &settings, &Default::default());
    assert!(loaded.gradle[0].sync_error.as_deref().unwrap().contains("cannot start"));
    assert!(loaded.gradle[1].sync_error.is_none());
    assert_eq!(loaded.gradle[1].projects[0].tasks[0].name, "healthy");
    // A wrapper without the execute bit (committed from Windows, unpacked from a zip)
    // runs through `sh`, and its mode is left alone.
    let plain_wrapper = root.join("a/gradlew");
    std::fs::write(&plain_wrapper, "#!/bin/sh\nprintf '%s\\n' 'Build tasks' '-----------' 'plain - ok'\n").unwrap();
    std::fs::set_permissions(&plain_wrapper, std::fs::Permissions::from_mode(0o644)).unwrap();
    models[0].command = plain_wrapper.to_string_lossy().into_owned();
    run(&models[0]).unwrap();
    let loaded = crate::load_linked(root, &cache, None, &Default::default(), &settings, &Default::default());
    assert!(loaded.gradle[0].sync_error.is_none());
    assert_eq!(loaded.gradle[0].projects[0].tasks[0].name, "plain");
    assert!(loaded.gradle[1].sync_error.is_none());
    assert_eq!(std::fs::metadata(&plain_wrapper).unwrap().permissions().mode() & 0o777, 0o644);
    let blocked_cache = root.join("blocked-cache");
    std::fs::write(&blocked_cache, "a file cannot contain sync caches").unwrap();
    assert!(
        sync_gradle_model(
            root,
            &blocked_cache,
            &models[0],
            &SyncOptions::default(),
            &CancellationToken::new(),
            &|_| {}
        )
        .is_err()
    );
}

#[cfg(unix)]
#[test]
fn independent_syncs_do_not_share_tasks_launchers_environments_or_failures() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for dir in ["a", "b"] {
        let build = root.join(dir);
        std::fs::create_dir_all(build.join("app")).unwrap();
        std::fs::write(build.join("settings.gradle"), "include 'app'").unwrap();
        std::fs::write(build.join("app/build.gradle"), "").unwrap();
        let report = serde_json::json!({"path": ":app", "dir": build.join("app")});
        let launcher = build.join("gradlew");
        std::fs::write(
                &launcher,
                format!("#!/bin/sh\npwd > actual-cwd\nprintf '%s' \"$JAVA_HOME\" > actual-env\nprintf '%s\\n' '@openidea-model\t{report}' 'Build tasks' '-----------' 'app:custom{dir} - custom task'\n"),
            ).unwrap();
        ide_core::script::make_executable(&launcher);
    }
    let settings = ide_core::settings::GradleSettings {
        linked_projects: Some(vec!["a".into(), "b".into()]),
        ..Default::default()
    };
    let cache = root.join("cache");
    let models = gradle::load_linked(root, &settings);
    for model in &models {
        let options = SyncOptions {
            env: BTreeMap::from([("JAVA_HOME".into(), format!("/jdk-{}", model.dir))]),
            ..Default::default()
        };
        sync_gradle_model(root, &cache, model, &options, &CancellationToken::new(), &|_| {}).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join(&model.dir).join("actual-env")).unwrap(),
            format!("/jdk-{}", model.dir)
        );
        assert_eq!(
            std::fs::read_to_string(root.join(&model.dir).join("actual-cwd")).unwrap().trim(),
            root.join(&model.dir).canonicalize().unwrap().to_string_lossy()
        );
    }
    let load = || crate::load_linked(root, &cache, None, &Default::default(), &settings, &Default::default());
    let model = load();
    assert_eq!(model.gradle[0].projects[0].tasks[0].name, "customa");
    assert_eq!(model.gradle[1].projects[0].tasks[0].name, "customb");
    assert_ne!(gradle::cache_dir(&cache, "a"), gradle::cache_dir(&cache, "b"));
    let before = std::fs::read(gradle::cache_dir(&cache, "a").join(GRADLE_CACHE)).unwrap();
    std::fs::write(root.join("b/gradlew"), "#!/bin/sh\nprintf 'FAILURE: broken b\\n'\nexit 1\n").unwrap();
    sync_gradle_model(root, &cache, &models[1], &SyncOptions::default(), &CancellationToken::new(), &|_| {}).unwrap();
    let model = load();
    assert!(model.gradle[0].sync_error.is_none());
    assert!(model.gradle[1].sync_error.is_some());
    assert_eq!(std::fs::read(gradle::cache_dir(&cache, "a").join(GRADLE_CACHE)).unwrap(), before);
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(sync_gradle_model(root, &cache, &models[0], &SyncOptions::default(), &cancel, &|_| {}).is_err());
    assert_eq!(std::fs::read(gradle::cache_dir(&cache, "a").join(GRADLE_CACHE)).unwrap(), before);
    let unlinked = ide_core::settings::GradleSettings { linked_projects: Some(vec![]), ..Default::default() };
    assert!(
        crate::load_linked(root, &cache, None, &Default::default(), &unlinked, &Default::default()).gradle.is_empty()
    );
    assert!(crate::gradle_source_roots(root, &cache, &unlinked, &Default::default()).is_empty());
}

/// The last Android modules a failed sync keeps count the same when it records that Isolated
/// Projects failed and when the next one reads it: that one goes straight to the fallback.
#[cfg(unix)]
#[test]
fn a_failing_isolated_android_build_is_tried_isolated_once() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    // Included by a computed name: only the report lists `:app`, whose script is hashed too.
    std::fs::write(root.join("settings.gradle"), "include(*names)").unwrap();
    std::fs::write(root.join("gradle.properties"), "org.gradle.isolated-projects=true\n").unwrap();
    std::fs::create_dir_all(root.join("app")).unwrap();
    std::fs::write(root.join("app/build.gradle"), "plugins { id 'com.android.application' }").unwrap();
    let cache = root.join("cache");
    let launcher = root.join("gradlew");
    let runs = root.join("runs");
    let options = SyncOptions {
        env: BTreeMap::from([("GRADLE_USER_HOME".into(), root.join("gradle-home").to_string_lossy().into_owned())]),
        ..Default::default()
    };
    // One character per Gradle run: `i` with Isolated Projects kept, `f` the fallback.
    let sync = |script: &str| {
        let _ = std::fs::remove_file(&runs);
        let log = "case \"$*\" in *-Popenidea.isolated=true*) printf i >> runs;; *) printf f >> runs;; esac";
        std::fs::write(&launcher, format!("#!/bin/sh\n{log}\n{script}\n")).unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        sync_gradle(root, &cache, &options, &CancellationToken::new(), &|_| {}).unwrap();
        std::fs::read_to_string(&runs).unwrap()
    };
    let app = serde_json::json!({
        "path": ":app", "dir": root.join("app"),
        "android": {"type": "application", "buildTypes": [{"name": "debug"}]},
    });
    assert_eq!(sync(&format!("printf '%s\\n' '@openidea-model\t{app}'")), "i");
    assert_eq!(sync("exit 1"), "if");
    assert_eq!(sync("exit 1"), "f");
    std::fs::write(root.join("app/build.gradle"), "plugins { id 'com.android.library' }").unwrap();
    assert_eq!(sync("exit 1"), "if", "tried again once a build file changed");
}

#[cfg(unix)]
#[test]
fn a_failed_sync_keeps_the_last_android_modules() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("settings.gradle"), "include 'app', 'lib'").unwrap();
    std::fs::create_dir_all(root.join("app")).unwrap();
    let cache = root.join("cache");
    let launcher = root.join("gradlew");
    let sync = |script: String| {
        std::fs::write(&launcher, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        sync_gradle(root, &cache, &SyncOptions::default(), &CancellationToken::new(), &|_| {}).unwrap();
        let paths: Vec<_> =
            crate::android_modules(root, &cache, &Default::default()).into_iter().map(|m| m.path).collect();
        paths
    };
    let report = |v: serde_json::Value| format!("printf '%s\\n' '@openidea-model\t{v}'");
    let lib = report(serde_json::json!({"path": ":lib", "dir": root.join("lib")}));
    let app = report(serde_json::json!({
        "path": ":app", "dir": root.join("app"),
        "android": {"type": "application", "buildTypes": [{"name": "debug"}]},
    }));
    let app_tasks = report(serde_json::json!({
        "path": ":app", "dir": root.join("app"),
        "android": {"type": "application", "buildTypes": [{"name": "debug"}], "unitTestTasks": ["testDebugUnitTest"]},
    }));
    let fail = "echo FAILURE; exit 1".to_owned();
    assert_eq!(sync(format!("{lib}\n{app}")), [":app"]);
    assert_eq!(sync(fail.clone()), [":app"]);
    assert_eq!(sync(fail.clone()), [":app"], "kept through repeated failures");
    let mut model = gradle::load(root).unwrap();
    apply_gradle_cache(root, &cache, &mut model);
    assert!(model.sync_error.is_some());
    assert!(model.projects.iter().any(|p| p.path == ":lib"), "the scripts still list the other modules");
    // A module only Gradle saw (a computed include) keeps its unit test tasks too.
    std::fs::write(root.join("settings.gradle"), "include 'lib'").unwrap();
    let model = crate::load_linked(root, &cache, None, &Default::default(), &Default::default(), &Default::default());
    let projects = &model.gradle[0].projects;
    let kept = projects.iter().find(|p| p.path == ":app").unwrap();
    assert!(kept.android);
    assert_eq!(kept.test_tasks.as_ref().unwrap()[0].name, "testDebugUnitTest");
    assert!(projects.iter().any(|p| p.path == ":lib" && !p.android));
    // Its build script counts as read: another failure shows the error, not "files changed".
    std::fs::create_dir_all(root.join("app")).unwrap();
    std::fs::write(root.join("app/build.gradle"), "// android").unwrap();
    let load = || {
        crate::load_linked(root, &cache, None, &Default::default(), &Default::default(), &Default::default())
            .gradle
            .remove(0)
    };
    assert!(load().stale, "the script is new");
    let resync = |script: &str| {
        std::fs::write(&launcher, format!("#!/bin/sh\n{script}\n")).unwrap();
        let options = SyncOptions::default();
        sync_gradle_model(root, &cache, &load(), &options, &CancellationToken::new(), &|_| {}).unwrap();
        let model = load();
        assert!(!model.stale, "stale after: {script}");
        model.sync_error.is_some()
    };
    assert!(resync(&fail));
    assert!(!resync(&format!("{lib}\n{app_tasks}")));
    assert!(resync(&fail), "the first failure after a success");
    assert!(resync(&fail));
    // Moved by the scripts since: the old report says nothing about the new folder.
    std::fs::write(root.join("settings.gradle"), "include 'app'\nproject(':app').projectDir = file('moved')").unwrap();
    let moved = load().projects.into_iter().find(|p| p.path == ":app").unwrap();
    assert_eq!((moved.dir.as_str(), moved.android, moved.test_tasks), ("moved", false, None));
    assert!(sync(lib.clone()).is_empty(), "a successful sync confirms the removal");
    assert!(sync(fail.clone()).is_empty());
    assert_eq!(sync(format!("{lib}\n{app}")), [":app"]);
    std::fs::rename(root.join("app"), root.join("moved")).unwrap();
    assert!(sync(fail).is_empty(), "its folder is gone");
}

#[cfg(unix)]
#[test]
fn gradle_sync_uses_resolved_command_and_environment() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("build.gradle"), "").unwrap();
    let launcher = root.join("configured-gradle");
    std::fs::write(&launcher, "#!/bin/sh\nprintf '%s\\n' \"$JAVA_HOME\" \"$GRADLE_USER_HOME\" > actual-env\n").unwrap();
    ide_core::script::make_executable(&launcher);
    let options = SyncOptions {
        gradle_command: Some(launcher.to_string_lossy().into_owned()),
        env: BTreeMap::from([
            ("JAVA_HOME".into(), "/jdk21".into()),
            ("GRADLE_USER_HOME".into(), "/gradle-cache".into()),
        ]),
        ..Default::default()
    };
    sync_gradle(root, &root.join("cache"), &options, &CancellationToken::new(), &|_| {}).unwrap();
    assert_eq!(std::fs::read_to_string(root.join("actual-env")).unwrap(), "/jdk21\n/gradle-cache\n");
}

/// A build without Isolated Projects is synced with the command line and script it had before #8261.
#[cfg(unix)]
#[test]
fn gradle_sync_without_isolated_projects_keeps_its_command_line() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("build.gradle"), "").unwrap();
    let launcher = root.join("gradle-stub");
    std::fs::write(&launcher, "#!/bin/sh\nprintf '%s\\n' \"$@\" >> actual-args\n").unwrap();
    ide_core::script::make_executable(&launcher);
    let options = SyncOptions {
        gradle_command: Some(launcher.to_string_lossy().into_owned()),
        env: BTreeMap::from([("GRADLE_USER_HOME".into(), root.join("gradle-home").to_string_lossy().into_owned())]),
        ..Default::default()
    };
    let cache = root.join("cache");
    sync_gradle(root, &cache, &options, &CancellationToken::new(), &|_| {}).unwrap();
    let script = gradle::cache_dir(&cache, "").join("openidea-model.gradle").to_string_lossy().into_owned();
    let expected = [
        "--console=plain",
        "-Dorg.gradle.configuration-cache=false",
        "-Dorg.gradle.unsafe.configuration-cache=off",
        "--init-script",
        script.as_str(),
        "tasks",
        "--all",
    ]
    .join("\n");
    assert_eq!(std::fs::read_to_string(root.join("actual-args")).unwrap(), expected + "\n");
    assert_eq!(std::fs::read_to_string(&script).unwrap(), MODEL_INIT_SCRIPT);
}

#[test]
fn gradle_reported_projects_replace_static_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = dunce::canonicalize(tmp.path()).unwrap();
    let root = ws.join("app");
    let billing = ws.join("billing");
    std::fs::create_dir_all(root.join("shared")).unwrap();
    std::fs::create_dir_all(billing.join("modules/core")).unwrap();
    // Computed includes: nothing a static reading can see.
    std::fs::write(root.join("settings.gradle"), "rootProject.name = 'Shop'\n['billing'].each { includeFlat it }")
        .unwrap();
    std::fs::write(billing.join("modules/core/build.gradle"), "apply plugin: 'java'").unwrap();
    // Built with serde: a Windows path holds backslashes, which raw JSON text would leave unescaped.
    let line = |p: ReportedProject| format!("@openidea-model\t{}\n", serde_json::to_string(&p).unwrap());
    let (r, b) = (root.display().to_string(), billing.display().to_string());
    let core_src = |p: &str| format!("{b}/modules/core/src/{p}");
    let set = |name: &str, test: bool, src: &[&str], res: &[&str]| gradle::ReportedSourceSet {
        name: name.into(),
        test,
        src: src.iter().map(|p| core_src(p)).collect(),
        res: res.iter().map(|p| core_src(p)).collect(),
        ..Default::default()
    };
    // A settings script's own println comes first; task listing lines follow.
    let out = format!(
        "configuring billing\n{}{}{}@openidea-model\t{{broken\n\nOther tasks\n-----------\nbilling:core:jar\n",
        line(ReportedProject { path: ":".into(), dir: r.clone(), ..ReportedProject::default() }),
        line(ReportedProject { path: ":billing".into(), dir: b.clone(), java: Some(17), ..ReportedProject::default() }),
        line(ReportedProject {
            path: ":billing:core".into(),
            dir: format!("{b}/modules/core"),
            java: Some(21),
            source_sets: vec![
                set("main", false, &["main/java"], &["main/resources"]),
                set("test", true, &["main/java", "test/java"], &[]),
            ],
            ..ReportedProject::default()
        }),
    );
    let projects = parse_reported_projects(&out);
    assert_eq!(projects.len(), 3, "the malformed line is skipped");
    // As the init script prints a set whose resources Gradle filters or renames.
    let processed = parse_reported_projects(&format!(
        "@openidea-model\t{}",
        r#"{"path":":","dir":"/p","sourceSets":[{"name":"main","test":false,"src":[],"res":[],"processed":{"task":"processResources","dir":"/p/build/resources/main"}}]}"#
    ));
    assert_eq!(
        processed[0].source_sets[0].processed,
        Some(gradle::ProcessedResources { task: "processResources".into(), dir: "/p/build/resources/main".into() })
    );
    let src = |p: &str| PathBuf::from(core_src(p));
    let core = PathBuf::from(format!("{b}/modules/core"));
    assert_eq!(
        gradle::reported_source_roots(&projects, &Default::default()),
        [
            (src("main/java"), gradle::ReportedRoot::Source, core.clone()),
            (src("main/resources"), gradle::ReportedRoot::Resources, core.clone()),
            (src("test/java"), gradle::ReportedRoot::Test, core),
        ]
    );
    let mut model = gradle::load(&root).unwrap();
    assert_eq!(model.projects.len(), 1);
    gradle::merge_reported_projects(&root, &mut model, &projects);
    let paths: Vec<_> = model.projects.iter().map(|p| (p.path.as_str(), p.name.as_str())).collect();
    assert_eq!(paths, [(":", "Shop"), (":billing", "billing"), (":billing:core", "core")]);
    assert_eq!(model.projects[0].dir, "");
    assert!(root.join(model.projects[2].build_file.as_ref().unwrap()).is_file());
    assert_eq!(
        gradle::external_roots(&root, model.projects.iter().map(|p| p.dir.as_str())),
        std::slice::from_ref(&billing)
    );
    assert_eq!(model.java_version, Some(21), "the newest version any module needs");
    assert_eq!(
        gradle::parse_tasks(&out),
        [(":billing:core".into(), GradleTask { name: "jar".into(), group: "other".into(), description: None })]
    );

    // The cached projects are parsed once per change of the cache file.
    let cache_dir = ws.join("cache");
    let write = |projects: &[ReportedProject]| {
        let cache = GradleCache { projects: projects.to_vec(), ..GradleCache::default() };
        write_cache(&cache_dir, GRADLE_CACHE, &cache).unwrap();
    };
    write(&projects);
    let first = reported_gradle_projects(&cache_dir);
    assert!(Arc::ptr_eq(&first, &reported_gradle_projects(&cache_dir)), "unchanged: not parsed again");
    assert_eq!(crate::gradle_external_roots(&root, &cache_dir, &Default::default()), [billing]);
    write(&projects[..1]);
    assert_eq!(reported_gradle_projects(&cache_dir).len(), 1, "a new sync is read");
    std::fs::remove_file(cache_dir.join(GRADLE_CACHE)).unwrap();
    assert!(reported_gradle_projects(&cache_dir).is_empty());
}

#[test]
fn gradle_cache_replaces_tasks_per_project() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    let cache_dir = tmp.path().join("cache");
    std::fs::create_dir_all(root.join("app")).unwrap();
    std::fs::write(root.join("settings.gradle"), "include 'app'").unwrap();
    std::fs::write(root.join("app/build.gradle"), "apply plugin: 'java'").unwrap();
    let mut model = gradle::load(&root).unwrap();
    let cache = GradleCache {
        hash: hash_gradle_files(&gradle::build_files(&root, &model)),
        at_ms: 1.0,
        error: None,
        tasks: vec![(":app".into(), GradleTask { name: "hello".into(), group: "demo".into(), description: None })],
        projects: [":", ":app"]
            .iter()
            .zip([root.clone(), root.join("app")])
            .map(|(path, dir)| ReportedProject {
                path: (*path).into(),
                dir: dir.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .collect(),
        resources: true,
        kotlin: true,
        test_tasks: true,
        included_tasks: true,
        android: true,
        last_android: Vec::new(),
    };
    write_cache(&cache_dir, GRADLE_CACHE, &cache).unwrap();
    apply_gradle_cache(&root, &cache_dir, &mut model);
    assert_eq!(model.projects[1].tasks.len(), 1);
    assert!(model.projects[0].tasks.iter().any(|t| t.name == "wrapper"), "root keeps its defaults");
    assert!(!model.stale);
    write_cache(&cache_dir, GRADLE_CACHE, &GradleCache { resources: false, ..cache.clone() }).unwrap();
    let mut m = gradle::load(&root).unwrap();
    apply_gradle_cache(&root, &cache_dir, &mut m);
    assert!(m.stale, "synced before resource processing was read");
    for (build, stale) in [(None, false), (Some(":buildSrc"), false), (Some(":inc"), true)] {
        let mut old = GradleCache { included_tasks: false, ..cache.clone() };
        old.projects[1].build = build.map(Into::into);
        write_cache(&cache_dir, GRADLE_CACHE, &old).unwrap();
        let mut m = gradle::load(&root).unwrap();
        apply_gradle_cache(&root, &cache_dir, &mut m);
        assert_eq!(m.stale, stale, "synced before the tasks of included builds were read: {build:?}");
    }
    write_cache(&cache_dir, GRADLE_CACHE, &GradleCache { kotlin: false, ..cache.clone() }).unwrap();
    let mut m = gradle::load(&root).unwrap();
    apply_gradle_cache(&root, &cache_dir, &mut m);
    assert!(m.stale, "synced before the Kotlin model was read");
    write_cache(&cache_dir, GRADLE_CACHE, &GradleCache { android: false, ..cache.clone() }).unwrap();
    let mut m = gradle::load(&root).unwrap();
    apply_gradle_cache(&root, &cache_dir, &mut m);
    assert!(!m.stale, "a build without Android needs no new sync for the Android model");
    std::fs::write(root.join("app/build.gradle"), "plugins { id 'com.android.application' }").unwrap();
    let mut m = gradle::load(&root).unwrap();
    let hash = hash_gradle_files(&gradle::build_files(&root, &m));
    write_cache(&cache_dir, GRADLE_CACHE, &GradleCache { hash: hash.clone(), ..cache.clone() }).unwrap();
    apply_gradle_cache(&root, &cache_dir, &mut m);
    assert!(!m.stale, "the same scripts, synced with the Android model");
    write_cache(&cache_dir, GRADLE_CACHE, &GradleCache { hash, android: false, ..cache.clone() }).unwrap();
    let mut m = gradle::load(&root).unwrap();
    apply_gradle_cache(&root, &cache_dir, &mut m);
    assert!(m.stale, "an Android build synced before the Android model was read");
    std::fs::write(root.join("app/build.gradle"), "apply plugin: 'java'").unwrap();
    let mut unread = cache.clone();
    unread.projects[0].android = Some(Default::default());
    write_cache(&cache_dir, GRADLE_CACHE, &unread).unwrap();
    let mut m = gradle::load(&root).unwrap();
    apply_gradle_cache(&root, &cache_dir, &mut m);
    assert!(m.stale, "synced before the unit test tasks were read");
    write_cache(&cache_dir, GRADLE_CACHE, &cache).unwrap();

    let stale_after = |script: &str| {
        std::fs::write(root.join("app/build.gradle"), script).unwrap();
        let mut m = gradle::load(&root).unwrap();
        apply_gradle_cache(&root, &cache_dir, &mut m);
        m.stale
    };
    assert!(!stale_after("// a note\napply   plugin: 'java'\n"), "comments and spacing don't count");
    assert!(stale_after("apply plugin: 'groovy'"));
    std::fs::write(root.join("app/build.gradle"), "apply plugin: 'java'").unwrap();
    std::fs::write(root.join("gradle.properties"), "org.gradle.jvmargs=-Xmx2g").unwrap();
    let mut m = gradle::load(&root).unwrap();
    apply_gradle_cache(&root, &cache_dir, &mut m);
    assert!(m.stale, "gradle.properties is watched");
}

/// The sync leaves Isolated Projects and the configuration cache on (#8261): the second sync
/// reuses the cache, and both cache what the same build reports without Isolated Projects.
/// Needs `JAVA_HOME` and Gradle (`OPENIDEA_TEST_GRADLE`, else `gradle` on the search path).
#[test]
fn gradle_sync_keeps_isolated_projects_and_reports_the_same_build() {
    let Some((gradle, _)) = gradle::test_gradle() else {
        eprintln!("skipped: needs JAVA_HOME and gradle (OPENIDEA_TEST_GRADLE)");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let files = [
        (
            "gradle.properties",
            "org.gradle.daemon=false\norg.gradle.configuration-cache=true\norg.gradle.isolated-projects=true\norg.gradle.unsafe.isolated-projects=true\n",
        ),
        (
            "settings.gradle",
            // A reused configuration cache skips the settings script: it counts the configurations.
            "rootProject.name = 'root'\ninclude 'lib', 'app'\nincludeBuild 'inc'\nnew File(settingsDir, 'configured.txt') << 'x'\n",
        ),
        ("build.gradle", ""),
        ("lib/build.gradle", "plugins { id 'java' }\nsourceSets.main.java.srcDirs = ['linked']\n"),
        ("app/build.gradle", "plugins { id 'java' }\ndependencies { implementation project(':lib') }\n"),
        ("inc/settings.gradle", "rootProject.name = 'inc'\ninclude 'tool'\n"),
        (
            "inc/tool/build.gradle",
            "plugins { id 'java' }\ntasks.register('launch') { group = 'Demo runs' }\ntasks.register('plain')\n\
                 tasks.register('broken') { throw new IllegalStateException('cannot be created') }\n",
        ),
        ("buildSrc/build.gradle", "plugins { id 'java' }\n"),
    ];
    for (rel, text) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut model = gradle::load(&root).unwrap();
    model.command = gradle.to_string_lossy().into_owned();
    let cache = root.join(".cache");
    let sync = || {
        sync_gradle_model(&root, &cache, &model, &SyncOptions::default(), &CancellationToken::new(), &|_| {}).unwrap();
        let mut cached: GradleCache = read_cache(&gradle::cache_dir(&cache, &model.dir), GRADLE_CACHE).unwrap();
        assert_eq!(cached.error, None);
        cached.tasks.sort_by(|a, b| (&a.0, &a.1.name).cmp(&(&b.0, &b.1.name)));
        cached.projects.sort_by(|a, b| a.path.cmp(&b.path));
        (cached.projects, cached.tasks)
    };
    let configured = || std::fs::read_to_string(root.join("configured.txt")).unwrap().len();
    let stored = sync();
    let paths: Vec<&str> = stored.0.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(paths, [":", ":app", ":buildSrc", ":inc", ":inc:tool", ":lib"]);
    assert!(stored.1.iter().any(|(project, task)| project == ":lib" && task.name == "compileJava"), "{:?}", stored.1);
    let included: Vec<_> = stored.1.iter().filter(|(project, _)| project == ":inc:tool").collect();
    assert!(included.iter().any(|(_, t)| t.name == "launch" && t.group == "demo runs"), "{included:?}");
    assert!(included.iter().any(|(_, t)| t.name == "plain" && t.group == "other"), "{included:?}");
    assert!(included.iter().all(|(_, t)| t.name != "broken"), "{included:?}");
    assert!(!stored.1.iter().any(|(project, _)| project == ":buildSrc"));
    let reused = sync();
    assert_eq!(configured(), 1, "the second sync configured the build again");
    assert_eq!(reused, stored);
    // The model script uses nothing deprecated, which this setting would fail the sync for.
    let strict = "org.gradle.daemon=false\norg.gradle.warning.mode=fail\n";
    std::fs::write(root.join("gradle.properties"), strict).unwrap();
    assert_eq!(sync(), stored, "the same build without Isolated Projects");
    assert_eq!(configured(), 2);
    // A reused cache would keep the folder a symbolic link pointed to.
    #[cfg(unix)]
    {
        let source = |projects: &[gradle::ReportedProject]| {
            projects.iter().find(|p| p.path == ":lib").unwrap().source_sets[0].src.clone()
        };
        std::fs::write(root.join("gradle.properties"), files[0].1).unwrap();
        for target in ["one", "two"] {
            std::fs::create_dir_all(root.join("lib").join(target)).unwrap();
            let _ = std::fs::remove_file(root.join("lib/linked"));
            std::os::unix::fs::symlink(target, root.join("lib/linked")).unwrap();
            assert_eq!(source(&sync().0), [root.join("lib").join(target).to_string_lossy()]);
        }
    }
    // The report rides on `tasks`: without it the sync reads the build as before.
    std::fs::write(root.join("gradle.properties"), files[0].1).unwrap();
    std::fs::write(root.join("build.gradle"), "tasks.named('tasks') { enabled = false }\n").unwrap();
    let read: Vec<String> = sync().0.into_iter().map(|p| p.path).collect();
    assert_eq!(read, [":", ":app", ":buildSrc", ":inc", ":inc:tool", ":lib"]);
}
