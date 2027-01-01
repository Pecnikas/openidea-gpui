use crate::maven;
use crate::maven::model::MavenDependency;
use crate::sync::errors::{error_summary, truncation_note};
use crate::sync::maven::{CachedMavenProject, MAVEN_CACHE, MavenCache, apply_maven_cache, hash_files, maven_building};
use crate::sync::write_cache;

#[test]
fn a_cache_from_an_older_ide_is_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    let cache_dir = tmp.path().join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("pom.xml"), "<project><groupId>g</groupId><artifactId>a</artifactId></project>").unwrap();
    let mut model = maven::load_with_repo(&root, None);
    let cache = MavenCache {
        // What an older build wrote: no plugin descriptors were read back then, so
        // its goal lists would shadow the ones the model now knows.
        version: 0,
        hash: hash_files(&maven::build_files(&root, &model)),
        at_ms: 5.0,
        error: None,
        verbose: true,
        jdk_activations: None,
        option_hash: None,
        missing_poms: Vec::new(),
        projects: vec![CachedMavenProject {
            key: "g:a".into(),
            pom: None,
            plugins: vec![maven::plugin(
                "org.apache.maven.plugins",
                "maven-clean-plugin",
                Some("3.2.0".into()),
                &[],
                None,
            )],
            dependencies: vec![MavenDependency { artifact_id: "cached".into(), ..MavenDependency::default() }],
        }],
    };
    write_cache(&cache_dir, MAVEN_CACHE, &cache).unwrap();
    apply_maven_cache(&root, &cache_dir, &mut model);
    assert!(model.synced_at.is_none(), "the cache is dropped, the model stays unsynced");
    assert!(model.projects[0].dependencies.iter().all(|d| d.artifact_id != "cached"));
}

#[test]
fn progress_and_error_lines() {
    assert_eq!(
        maven_building("[INFO] Building core 1.0-SNAPSHOT        [2/3]"),
        Some(("core 1.0-SNAPSHOT".into(), 2, 3))
    );
    assert_eq!(maven_building("[INFO] Building jar: x.jar"), None);
    let text = "[INFO] x\n[ERROR] Failed to execute goal\n[ERROR] \n[ERROR] Re-run Maven using -X\n";
    let out = |text: &str, truncated| crate::process::Output { success: false, text: text.to_owned(), truncated };
    assert_eq!(error_summary(&out(text, false)), "Failed to execute goal");
    let text = "[INFO] root ... SUCCESS [  0.001 s]\n[ERROR] lib ........ FAILURE [  0.040 s]\n[ERROR] BUILD FAILURE\n\
                    [ERROR] Plugin x:y:1 could not be resolved: -> [Help 1]\n[ERROR] [Help 1] http://x\n";
    assert_eq!(error_summary(&out(text, false)), "Plugin x:y:1 could not be resolved: -> [Help 1]");
    let text = "[ERROR] [ERROR] Some problems were encountered while processing the POMs:\n\
                    [FATAL] Non-parseable POM /p/a/pom.xml: end tag\n @ \n\
                    [ERROR] The build could not read 1 project -> [Help 1]\n[ERROR]   \n\
                    [ERROR]   The project  (/p/a/pom.xml) has 1 error\n\
                    [ERROR]     Non-parseable POM /p/a/pom.xml: end tag @ line 9 -> [Help 2]\n";
    assert_eq!(
        error_summary(&out(text, false)),
        "Non-parseable POM /p/a/pom.xml: end tag @ line 9 -> [Help 2]\nThe project  (/p/a/pom.xml) has 1 error"
    );
    let text = "[ERROR]   The project g:a:1 (/p/a/pom.xml) has 1 error\n[ERROR]     No version @ line 9\n\
                    [ERROR]   The project g:b:1 (/p/b/pom.xml) has 1 error\n[ERROR]     No version @ line 9\n\
                    [ERROR]   The project g:c:1 (/p/c/pom.xml) has 1 error\n[ERROR]     No version @ line 9\n";
    let summary = error_summary(&out(text, false));
    assert!(summary.starts_with("No version @ line 9\nThe project g:a:1 "), "{summary}");
    assert!(summary.contains("g:b:1") && summary.contains("g:c:1"), "{summary}");
    assert_eq!(error_summary(&out("one\nlast line\n\n", false)), "last line");
    let missing_jar = "错误: 找不到或无法加载主类 org.gradle.wrapper.GradleWrapperMain\n";
    assert!(error_summary(&out(missing_jar, false)).starts_with("gradle/wrapper/gradle-wrapper.jar is missing"));
    let gradle = "> Task :build-logic:jar\n> Task :app:compileJava FAILED\n\nFAILURE: Build failed with an exception.\n\n\
* What went wrong:\nExecution failed for task ':app:compileJava'.\n> Failed to calculate the value of task\n   > Cannot find a Java installation on your machine\n\n* Try:\n> Run with --stacktrace\n";
    let summary = error_summary(&out(gradle, false));
    assert!(summary.contains("Cannot find a Java installation") && !summary.contains("> Task"), "{summary}");
    // A truncated capture says so instead of hiding that lines are missing.
    assert!(error_summary(&out(text, true)).ends_with("this summary may miss lines]"));
    // sbt prints lowercase `[error]` lines and, when loading fails, an interactive
    // retry prompt that must not become the summary.
    let sbt = "[warn] Project loading failed: (r)etry, (q)uit, (l)ast, or (i)gnore? (default: r)\n\
                   [error] /p/build.sbt:1:8: not found: value garbage\n\
                   [error] one error found\n";
    assert_eq!(error_summary(&out(sbt, false)), "/p/build.sbt:1:8: not found: value garbage\none error found");
    // sbt 1.13 prints the definition's compiler errors unprefixed, then only `EvalException`.
    let sbt = "/p/build.sbt:106: error: value setngs is not a member of sbt.Project\n\
                   \x20 .setngs(cnSettings)\n\
                   /p/build.sbt:143: error: not found: value commttings\n\
                   sbt.compiler.EvalException: Type error in expression\n\
                   [error] sbt.compiler.EvalException: Type error in expression\n\
                   [error] Use 'last' for the full log.\n\
                   [warn] Project loading failed: (r)etry, (q)uit, (l)ast, or (i)gnore? (default: r)\n";
    assert_eq!(
        error_summary(&out(sbt, false)),
        "/p/build.sbt:106: error: value setngs is not a member of sbt.Project\n\
             /p/build.sbt:143: error: not found: value commttings"
    );
}

#[test]
fn a_truncated_successful_run_is_surfaced_not_silent() {
    let out = |truncated| crate::process::Output { success: true, text: String::new(), truncated };
    assert!(truncation_note(&out(false)).is_none());
    let note = truncation_note(&out(true)).unwrap();
    assert!(note.starts_with("the build printed more than the retained 32 MiB"), "{note}");
    assert!(note.ends_with("the model may be incomplete"));
}
