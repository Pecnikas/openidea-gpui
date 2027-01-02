use super::*;

fn java_config() -> ide_language::LanguageServerConfig {
    let language: ide_language::LanguageConfig =
        toml::from_str(include_str!("../../../../../../languages/java.toml")).unwrap();
    language.language_servers.into_iter().next().unwrap()
}

#[test]
fn a_module_without_java_configuration_reports_its_build_file_errors() {
    let at = |path: &str, severity, message: &str| {
        let d = lsp_types::Diagnostic { severity: Some(severity), message: message.into(), ..Default::default() };
        (PathBuf::from(path), d)
    };
    use lsp_types::DiagnosticSeverity as S;
    let diagnostics = [
        at("/w/pom.xml", S::ERROR, "Non-resolvable import POM"),
        at(
            "/w/app-server/pom.xml",
            S::ERROR,
            "Could not calculate build plan: Plugin x:y:9.9.9 could not be resolved:\nFailure to find…",
        ),
        at("/w/app-server/pom.xml", S::WARNING, "Overriding managed version"),
        at("/w/app-server/src/main/java/Main.java", S::ERROR, "Main cannot be resolved"),
        at("/w/app-system/pom.xml", S::ERROR, "Another module's error"),
        at("/w/app-server/build.gradle", S::ERROR, "Could not run phased build action"),
    ];
    assert_eq!(
        build_file_errors(&diagnostics, Path::new("/w"), Path::new("/w/app-server")),
        [
            "app-server/pom.xml: Could not calculate build plan: Plugin x:y:9.9.9 could not be resolved",
            "app-server/build.gradle: Could not run phased build action",
            "pom.xml: Non-resolvable import POM",
        ]
    );
    assert!(build_file_errors(&diagnostics, Path::new("/w"), Path::new("/w/app-module")).len() == 1);
}

#[test]
fn an_unresolvable_build_plugin_is_explained() {
    let diagnostic = |severity, message: &str| lsp_types::Diagnostic {
        severity: Some(severity),
        message: message.into(),
        ..Default::default()
    };
    let error = diagnostic(
        lsp_types::DiagnosticSeverity::ERROR,
        "CoreException: Could not calculate build plan: Plugin org.apache.maven.plugins:maven-compiler-plugin:3.13.0 or one of its dependencies could not be resolved: Failure to find org.apache.maven.plugins:maven-compiler-plugin:jar:3.13.0 in https://nexus.corp/repository/public",
    );
    let info = diagnostic(
        lsp_types::DiagnosticSeverity::INFORMATION,
        "Plugin execution not covered by lifecycle configuration",
    );
    let (root, pom) = (Path::new("/w"), Path::new("/w/app/pom.xml"));
    let (plugin, body) = build_plan_failure(pom, root, &[info.clone(), error.clone()]).unwrap();
    assert_eq!(
        plugin,
        "Plugin org.apache.maven.plugins:maven-compiler-plugin:3.13.0 or one of its dependencies could not be resolved"
    );
    assert!(body.starts_with(&format!("app/pom.xml: {plugin}. Java navigation")), "{body}");
    assert!(!body.contains("nexus.corp"));
    assert_eq!(build_plan_failure(pom, root, &[info]), None);
    assert_eq!(build_plan_failure(Path::new("/w/app/src/Main.java"), root, &[error]), None);
}

#[test]
fn a_build_plan_failure_only_logged_is_explained() {
    // m2e's log when `maven-resources-plugin` is missing: no marker on pom.xml.
    let log = "Nov 11, 2026, 9:29:04 PM Failed to configure some Maven project(s)\n\
            org.eclipse.core.runtime.CoreException: Could not calculate build plan: Plugin org.apache.maven.plugins:maven-resources-plugin:3.4.0 or one of its dependencies could not be resolved:\n\
            \tThe following artifacts could not be resolved: org.apache.maven.plugins:maven-resources-plugin:pom:3.4.0 (absent): Could not transfer artifact from/to central (https://nexus.corp/repository/public)\n\
            \tat org.eclipse.m2e.core.internal.project.registry.MavenProjectFacade.lambda$5(MavenProjectFacade.java:550)\n\
            Caused by: org.apache.maven.plugin.PluginResolutionException: Could not calculate build plan: elsewhere";
    let (plugin, body) = logged_build_plan_failure(log).unwrap();
    assert_eq!(
        plugin,
        "Plugin org.apache.maven.plugins:maven-resources-plugin:3.4.0 or one of its dependencies could not be resolved"
    );
    assert!(body.starts_with(&format!("{plugin}. Maven can't build this project")), "{body}");
    assert!(!body.contains("nexus.corp"));
    // Only the message itself counts, not a cause deep in a stack trace.
    assert_eq!(
        logged_build_plan_failure(
            "Errors occurred during the build.\n\tat x\n\tat y\nCaused by: Could not calculate build plan: z"
        ),
        None
    );
}

#[test]
fn a_failed_gradle_sync_is_explained_with_its_root_cause() {
    let log = "Nov 25, 2026, 2:00:14 PM Synchronize project repro failed due to an error connecting to the Gradle build.\n\
            org.gradle.tooling.BuildActionFailureException: The supplied phased action failed with an exception.\n\
            \tat org.gradle.tooling.internal.consumer.connection.PhasedActionAwareConsumerConnection.doRun(PhasedActionAwareConsumerConnection.java:58)\n\
            Caused by: org.gradle.api.plugins.InvalidPluginException: An exception occurred applying plugin request [id: 'war']\n\
            \tat x\n\
            Caused by: java.lang.IllegalArgumentException: Unable to determine constructor argument #2: missing parameter of type IdeArtifactRegistry, or no service of type IdeArtifactRegistry.\n\
            \tat org.gradle.groovy.scripts.DefaultScript.apply(DefaultScript.java:133)\n\
            \t... 12 more";
    let (project, body) = gradle_sync_failure(log).unwrap();
    assert_eq!(project, "repro");
    assert_eq!(
        body,
        "Gradle could not sync repro. Java code insight may not work until the build syncs. Fix the build, then reload the Gradle project. \
            Cause: Unable to determine constructor argument #2: missing parameter of type IdeArtifactRegistry, or no service of type IdeArtifactRegistry."
    );

    // Without a `Caused by`, the logged exception's own message.
    let (_, body) = gradle_sync_failure(
        "Synchronize project app failed due to an error in the referenced Gradle build.\n\
            org.gradle.tooling.BuildException: Could not run build action.\n\tat y",
    )
    .unwrap();
    assert!(body.ends_with(" Cause: Could not run build action."), "{body}");

    // A cause that is a plain sentence keeps its colons.
    let (_, body) = gradle_sync_failure(
        "Synchronize project app failed due to an error connecting to the Gradle build.\nx\nCaused by: Build failed: see above",
    )
    .unwrap();
    assert!(body.ends_with(" Cause: Build failed: see above"), "{body}");

    assert_eq!(gradle_sync_failure("Synchronizing projects\nCaused by: x.Y: z"), None);
    assert_eq!(gradle_sync_failure("Failed to configure some Maven project(s)"), None);
}

#[test]
fn source_settings_preserve_java_defaults_and_library_resolution() {
    let mut cfg = java_config();
    configure_source_paths(&mut cfg, Some(vec!["src/main/java".into(), "tests".into()]));
    let settings = crate::server::handler::all_settings(&cfg);
    assert_eq!(settings["java"]["project"]["sourcePaths"], json!(["src/main/java", "tests"]));
    assert_eq!(settings["java"]["project"]["referencedLibraries"], json!(["lib/**/*.jar"]));
    assert_eq!(settings["java"]["autobuild"]["enabled"], true);
    assert_eq!(settings["java"]["contentProvider"]["preferred"], "fernflowerContentProvider");
    assert!(settings.get("bundles").is_none());
    assert!(settings.get("settings").is_none(), "didChangeConfiguration takes java settings directly");
}

#[test]
fn unmarked_and_managed_source_models_are_not_overridden() {
    let mut cfg = java_config();
    let initial = cfg.clone();
    configure_source_paths(&mut cfg, None);
    assert_eq!(cfg, initial);
    assert!(crate::server::handler::all_settings(&cfg).pointer("/java/project/sourcePaths").is_none());
    configure_source_paths(&mut cfg, Some(vec!["custom".into()]));
    assert!(source_paths_removed(&cfg, &initial));
    assert!(!source_paths_removed(&initial, &cfg));
    let mut other = initial;
    other.name = "other".into();
    let initial = other.clone();
    configure_source_paths(&mut other, Some(vec!["custom".into()]));
    assert_eq!(other, initial);
}

#[test]
fn maven_settings_change_requires_restart() {
    let mut current = java_config();
    current.settings = Some(json!({
        "java": {
            "maven": { "downloadSources": false, "updateSnapshots": false },
            "configuration": { "maven": { "userSettings": "/a/settings.xml" } }
        }
    }));
    let unchanged = current.clone();
    assert!(!maven_settings_changed(&current, &unchanged));

    let mut snapshots = current.clone();
    snapshots.settings.as_mut().unwrap()["java"]["maven"]["updateSnapshots"] = json!(true);
    assert!(maven_settings_changed(&current, &snapshots));

    let mut sources = current.clone();
    sources.settings.as_mut().unwrap()["java"]["maven"]["downloadSources"] = json!(true);
    assert!(maven_settings_changed(&current, &sources));

    let mut user_settings = current.clone();
    user_settings.settings.as_mut().unwrap()["java"]["configuration"]["maven"]["userSettings"] =
        json!("/b/settings.xml");
    assert!(maven_settings_changed(&current, &user_settings));

    current.name = "other".into();
    snapshots.name = "other".into();
    assert!(!maven_settings_changed(&current, &snapshots));
}

#[test]
fn explicit_java_protocol_settings_override_defaults_in_either_shape() {
    for wrapped in [false, true] {
        let mut cfg = java_config();
        let settings = json!({"java": {"project": {"referencedLibraries": ["vendor/*.jar"]}}});
        cfg.settings = Some(if wrapped { json!({ "settings": settings }) } else { settings });
        configure_source_paths(&mut cfg, Some(vec!["custom".into()]));
        let settings = crate::server::handler::all_settings(&cfg);
        assert_eq!(settings["java"]["project"]["referencedLibraries"], json!(["vendor/*.jar"]));
        assert_eq!(settings["java"]["project"]["sourcePaths"], json!(["custom"]));
    }
}

#[test]
fn run_without_an_editor_discovers_a_trigger_inside_its_source_roots() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src/demo/engine")).unwrap();
    let file = dir.path().join("src/demo/engine/Main.java");
    std::fs::write(&file, "package demo.engine; public class Main {}").unwrap();
    assert_eq!(source_trigger(dir.path(), &[json!("generated"), json!("src")]), Some(file));
    assert_eq!(source_trigger(dir.path(), &[json!("tests")]), None);
}

#[tokio::test]
async fn cancellation_ends_a_pending_wait() {
    let cancel = CancellationToken::new();
    let waiting = cancellable_wait(&cancel, std::future::pending::<()>());
    let cancelling = async {
        tokio::task::yield_now().await;
        cancel.cancel();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(1), async { tokio::join!(waiting, cancelling) })
        .await
        .expect("cancelled wait must finish");
    assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
}

#[tokio::test]
async fn a_fallback_jdtls_hidden_behind_an_available_server_is_not_said_to_serve() {
    let tmp = tempfile::tempdir().unwrap();
    let languages = Arc::new(ide_language::LanguageRegistry::load(None).unwrap());
    let manager = LspManager::new(tmp.path().to_owned(), languages, Arc::new(|_: ide_core::IdeEvent| {}));
    let module = tmp.path().join("module");
    std::fs::create_dir_all(&module).unwrap();
    std::fs::write(module.join("pom.xml"), "<project/>").unwrap();
    let file = module.join("A.kt");
    // With java-analyzer first, the `fallback` rule hides jdtls even before anything was launched.
    manager.set_servers_hook(analyzer_first());
    assert!(!manager.jdtls_serves(&file), "jdtls is a fallback behind java-analyzer");
    manager.set_servers_hook(Box::new(|language, servers| {
        servers
            .iter()
            .filter(|s| language.as_str() != "java" || s.name != "java-analyzer")
            .cloned()
            .map(|mut s| {
                if s.name == "jdtls" {
                    s.fallback = false;
                }
                s
            })
            .collect()
    }));
    assert!(manager.jdtls_serves(&file), "with java-analyzer out of the way, jdtls serves the file");
}

#[test]
fn launch_errors_are_sorted_and_capped() {
    let diag = |line: u32, severity, message: &str| lsp_types::Diagnostic {
        range: lsp_types::Range::new(lsp_types::Position::new(line, 4), lsp_types::Position::new(line, 9)),
        severity: Some(severity),
        message: message.into(),
        ..Default::default()
    };
    let (errors, count) = compile_errors(
        vec![
            (PathBuf::from("/p/B.java"), diag(1, lsp_types::DiagnosticSeverity::ERROR, "b")),
            (PathBuf::from("/p/A.java"), diag(9, lsp_types::DiagnosticSeverity::ERROR, "a2\nmore")),
            (PathBuf::from("/p/A.java"), diag(2, lsp_types::DiagnosticSeverity::WARNING, "warning")),
            (PathBuf::from("/p/A.java"), diag(3, lsp_types::DiagnosticSeverity::ERROR, "a1")),
        ],
        2,
    );
    assert_eq!(count, 3);
    let shown: Vec<(u32, u32, &str)> = errors.iter().map(|e| (e.line, e.column, e.message.as_str())).collect();
    assert_eq!(shown, [(4, 5, "a1"), (10, 5, "a2")]);
}

#[test]
fn compiler_defaults_require_redirected_metadata_and_respect_server_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("compiler defaults 测试.prefs");
    std::fs::write(&file, format!("{}=warning\n{}=ignore\nother=error\n", ACCESS_OPTIONS[0], ACCESS_OPTIONS[1]))
        .unwrap();
    let mut cfg: ide_language::LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
    let with_url = |cfg: &mut ide_language::LanguageServerConfig, url: String| {
        cfg.initialization_options =
            Some(toml::Value::try_from(json!({"settings": {"java": {"settings": {"url": url}}}})).unwrap());
    };
    with_url(&mut cfg, crate::protocol::uri::path_to_uri_string(&file));
    assert_eq!(compiler_defaults(&cfg), json!({}));
    for prefix in ["", "--jvm-arg="] {
        cfg.args = vec![format!("{prefix}-Djava.import.generatesMetadataFilesAtProjectRoot=false")];
        assert_eq!(compiler_defaults(&cfg), json!({ACCESS_OPTIONS[0]: "warning", ACCESS_OPTIONS[1]: "ignore"}));
    }
    with_url(&mut cfg, file.to_string_lossy().into_owned());
    assert_eq!(compiler_defaults(&cfg), json!({ACCESS_OPTIONS[0]: "warning", ACCESS_OPTIONS[1]: "ignore"}), "a path");
    cfg.args.push("--jvm-arg=-Djava.import.generatesMetadataFilesAtProjectRoot=true".into());
    assert_eq!(compiler_defaults(&cfg), json!({}), "the final JVM property wins");
    cfg.args.pop();
    cfg.settings = Some(json!({"java": {"settings": {"url": "https://example.invalid/custom.prefs"}}}));
    assert_eq!(compiler_defaults(&cfg), json!({}), "explicit server settings win");
}

#[test]
fn project_settings_are_never_updated_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(!cache_owned_maven_settings(root));
    std::fs::write(root.join("pom.xml"), "<project/>").unwrap();
    assert!(cache_owned_maven_settings(root));
    let lsp_uri = crate::protocol::uri::path_to_uri_string(root);
    let java_uri = lsp_uri.replacen("file://", "file:", 1);
    for uri in [lsp_uri, java_uri] {
        assert_eq!(crate::protocol::uri::uri_to_path(&uri).as_deref(), Some(root));
        assert!(cache_owned_maven_settings(&crate::protocol::uri::uri_to_path(&uri).unwrap()));
    }
    std::fs::create_dir(root.join(".settings")).unwrap();
    assert!(!cache_owned_maven_settings(root), "even unrelated Eclipse settings belong to the project");
    let prefs = root.join(".settings/org.eclipse.jdt.core.prefs");
    std::fs::write(&prefs, format!("{}=error\n", ACCESS_OPTIONS[0])).unwrap();
    assert!(!cache_owned_maven_settings(root));
    assert_eq!(std::fs::read_to_string(prefs).unwrap(), format!("{}=error\n", ACCESS_OPTIONS[0]));
}

#[test]
fn a_failed_gradle_sync_keeps_its_cause_on_one_line() {
    let marker = "The supplied phased action failed with an exception.\n\
            A problem occurred configuring root project 'app'.\n\
            A problem occurred evaluating root project 'app'.\n\
            missing generated schema";
    assert_eq!(
        launch_message(marker),
        "The supplied phased action failed with an exception. Cause: missing generated schema"
    );
    assert_eq!(
        launch_message("The supplied phased action failed with an exception."),
        "The supplied phased action failed with an exception."
    );
    // Other messages keep their first line only.
    assert_eq!(launch_message("x cannot be resolved\nmore detail"), "x cannot be resolved");
}

#[test]
fn access_warnings_do_not_hide_real_compile_errors() {
    let path = PathBuf::from("src/Main.java");
    let restriction =
        "Access restriction: The type 'BASE64Decoder' is not accessible (restriction on required library rt.jar)";
    let diagnostic = |severity, message: &str| lsp_types::Diagnostic {
        severity: Some(severity),
        message: message.into(),
        ..Default::default()
    };
    let warnings: Vec<_> = [restriction, "The type 'BASE64Encoder' is discouraged"]
        .into_iter()
        .map(|message| (path.clone(), diagnostic(lsp_types::DiagnosticSeverity::WARNING, message)))
        .collect();
    assert_eq!(compile_errors(warnings.clone(), 10), (Vec::new(), 0));
    let mut diagnostics = warnings;
    diagnostics
        .push((path.clone(), diagnostic(lsp_types::DiagnosticSeverity::ERROR, "Missing cannot be resolved to a type")));
    let (errors, count) = compile_errors(diagnostics, 10);
    assert_eq!(count, 1);
    assert_eq!(errors[0].message, "Missing cannot be resolved to a type");
    // A project's explicit error severity must still be respected.
    let (_, count) = compile_errors(vec![(path, diagnostic(lsp_types::DiagnosticSeverity::ERROR, restriction))], 10);
    assert_eq!(count, 1);
}

fn error_at(path: impl Into<PathBuf>) -> (PathBuf, lsp_types::Diagnostic) {
    (
        path.into(),
        lsp_types::Diagnostic {
            severity: Some(lsp_types::DiagnosticSeverity::ERROR),
            message: "boom".into(),
            ..Default::default()
        },
    )
}

#[test]
fn launch_errors_include_dependencies_but_only_the_launched_modules_tests() {
    for output in ["target/classes", "build/classes/java/main", "build/classes/kotlin/main"] {
        let cp = JavaClasspath {
            class_paths: vec!["/p/web/target/classes".into(), format!("/p/service/{output}"), "/m2/lib.jar".into()],
            module_paths: vec!["/p/api/target/classes".into()],
            ..Default::default()
        };
        let paths = [
            "/p/web/src/main/java/Main.java",
            "/p/web/src/test/java/MainTest.java",
            "/p/service/src/main/java/Service.java",
            "/p/service/src/test/java/ServiceTest.java",
            "/p/other/src/main/java/Other.java",
            "/p/web-other/src/main/java/Other.java",
            "/p/api/src/main/java/Api.java",
            "/p/web/src/testing/Real.java",
        ];
        for (test, expected) in [(false, 4), (true, 5)] {
            let scope = LaunchScope::new(Path::new("/p/web"), test, Some(&cp));
            assert_eq!(launch_compile_errors(&scope, paths.iter().map(|p| error_at(*p)).collect()).1, expected);
            assert!(scope.includes(Path::new("/p/service/src/main/java/Service.java")));
            assert!(!scope.includes(Path::new("/p/service/src/test/java/ServiceTest.java")));
        }
    }
}

#[test]
fn debug_launch_ignores_mdep_reactor_packaging_errors() {
    let cp = JavaClasspath {
        class_paths: vec!["/p/app/target/classes".into(), "/p/library/target/classes".into()],
        ..Default::default()
    };
    let scope = LaunchScope::new(Path::new("/p/app"), false, Some(&cp));
    let diagnostic = |message: &str| lsp_types::Diagnostic {
        severity: Some(lsp_types::DiagnosticSeverity::ERROR),
        message: message.into(),
        range: lsp_types::Range::new(lsp_types::Position::new(299, 21), lsp_types::Position::new(299, 31)),
        ..Default::default()
    };
    // m2e's BuildProblemInfo: the CoreException message, then the execution key,
    // then the stack whose cause is the plugin's MDEP-187 / MDEP-98 text.
    let copy = "Failed to execute mojo org.apache.maven.plugins:maven-dependency-plugin:3.6.1:copy-dependencies {execution: copy-dependencies} (org.apache.maven.plugins:maven-dependency-plugin:3.6.1:copy-dependencies:copy-dependencies:package)\n\norg.eclipse.core.runtime.CoreException: Failed to execute mojo org.apache.maven.plugins:maven-dependency-plugin:3.6.1:copy-dependencies {execution: copy-dependencies}\n\t at org.eclipse.m2e.core.project.configurator.MojoExecutionBuildParticipant.build(MojoExecutionBuildParticipant.java:57)\nCaused by: org.apache.maven.plugin.MojoExecutionException:\nArtifact has not been packaged yet. When used on reactor artifact, copy should be executed after packaging: see MDEP-187.";
    let unpack = "Failed to execute mojo org.apache.maven.plugins:maven-dependency-plugin:3.6.1:unpack-dependencies {execution: unpack-dependencies}\nCaused by: org.apache.maven.plugin.MojoExecutionException: Artifact has not been packaged yet. When used on reactor artifact, unpack should be executed after packaging: see MDEP-98.";
    let other_mojo = "Failed to execute mojo org.apache.maven.plugins:maven-compiler-plugin:3.13.0:compile {execution: default-compile}";
    let (errors, count) = launch_compile_errors(
        &scope,
        vec![
            (PathBuf::from("/p/app/pom.xml"), diagnostic(copy)),
            (PathBuf::from("/p/app/pom.xml"), diagnostic(unpack)),
            (PathBuf::from("/p/app/src/main/java/App.java"), diagnostic("App cannot be resolved to a type")),
            (PathBuf::from("/p/app/pom.xml"), diagnostic(other_mojo)),
        ],
    );
    assert_eq!(count, 2);
    assert_eq!(&*errors[0].path, Path::new("/p/app/pom.xml"));
    assert_eq!(errors[0].message, other_mojo);
    assert_eq!(&*errors[1].path, Path::new("/p/app/src/main/java/App.java"));
    assert_eq!(errors[1].message, "App cannot be resolved to a type");
    let (_, only_packaging) = launch_compile_errors(&scope, vec![(PathBuf::from("/p/app/pom.xml"), diagnostic(copy))]);
    assert_eq!(only_packaging, 0);
}

#[test]
fn unresolved_classpaths_retain_all_errors() {
    for cp in [
        None,
        Some(JavaClasspath::default()),
        Some(JavaClasspath { class_paths: vec!["/unknown/output".into()], ..Default::default() }),
        Some(JavaClasspath { class_paths: vec!["/m2/lib.jar".into()], ..Default::default() }),
        Some(JavaClasspath {
            class_paths: vec!["/p/web/target/classes".into(), "/unknown/output".into()],
            ..Default::default()
        }),
    ] {
        let scope = LaunchScope::new(Path::new("/p/web"), false, cp.as_ref());
        let diagnostics = ["/p/service/src/main/java/Service.java", "/p/other/src/test/java/Test.java"];
        assert_eq!(launch_compile_errors(&scope, diagnostics.into_iter().map(error_at).collect()).1, 2);
    }
}

#[test]
fn launch_scope_normalizes_windows_drive_letters_and_separators() {
    let cp = JavaClasspath { class_paths: vec![r"C:\p\web\target\classes".into()], ..Default::default() };
    let scope = LaunchScope::new(Path::new(r"c:\p\web"), false, Some(&cp));
    assert!(scope.includes(Path::new("C:/p/web/src/main/java/Main.java")));
    assert!(!scope.includes(Path::new(r"C:\p\web\src\test\java\MainTest.java")));
    assert!(!scope.includes(Path::new("C:/p/web-other/src/main/java/Main.java")));
}

#[cfg(unix)]
#[test]
fn launch_scope_resolves_symlinks_and_project_reference_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let module = tmp.path().join("web");
    let dependency = tmp.path().join("service");
    std::fs::create_dir_all(module.join("src/main/java")).unwrap();
    std::fs::create_dir_all(&dependency).unwrap();
    std::fs::write(dependency.join(".project"), "").unwrap();
    let alias = tmp.path().join("alias");
    std::os::unix::fs::symlink(&module, &alias).unwrap();
    let cp = JavaClasspath {
        class_paths: vec![
            alias.join("target/classes").to_string_lossy().into_owned(),
            crate::protocol::uri::path_to_uri_string(&dependency),
        ],
        ..Default::default()
    };
    let scope = LaunchScope::new(&alias, false, Some(&cp));
    assert!(scope.includes(&dunce::canonicalize(&module).unwrap().join("src/main/java/Deleted.java")));
    assert!(scope.includes(&dependency.join("src/main/java/Service.java")));
    assert!(!scope.includes(&dependency.join("src/test/java/ServiceTest.java")));
}

#[test]
fn classpaths() {
    let v = json!({
        "projectRoot": "file:///p/demo",
        "classpaths": ["/p/demo/target/classes", "/m2/spring-core.jar"],
        "modulepaths": [],
    });
    let cp = parse_classpaths(&v);
    assert_eq!(cp.project_root, Some("/p/demo".into()));
    assert_eq!(cp.class_paths, ["/p/demo/target/classes", "/m2/spring-core.jar"]);
    assert!(cp.module_paths.is_empty());
    assert_eq!(parse_classpaths(&Value::Null), JavaClasspath::default());
    let java_style = parse_classpaths(&json!({ "projectRoot": "file:/p/my%20demo" }));
    assert_eq!(java_style.project_root, Some("/p/my demo".into()));
}

#[test]
fn compiler_outputs_come_before_the_maven_folder_with_the_resources() {
    let outputs = HashMap::from([("/p/app/target/classes".to_owned(), "/ws/app/target/classes".to_owned())]);
    let mut paths = vec!["/p/app/target/classes".to_owned(), "/m2/a.jar".to_owned()];
    insert_compiler_outputs(&mut paths, &outputs);
    assert_eq!(paths, ["/ws/app/target/classes", "/p/app/target/classes", "/m2/a.jar"]);
}

#[test]
fn missing_outputs_are_project_folders_that_no_longer_exist() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("demo");
    let kept = root.join("app/target/classes");
    std::fs::create_dir_all(&kept).unwrap();
    let deleted = root.join("core/target/classes");
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let cp = JavaClasspath {
        project_root: None,
        class_paths: vec![s(&kept), s(&deleted), s(&root.join("lib/absent.jar")), s(&dir.path().join("elsewhere"))],
        module_paths: vec![s(&root.join("api/target/classes"))],
    };
    assert_eq!(missing_outputs(&cp, &root), [deleted, root.join("api/target/classes")]);
}

#[test]
fn main_class_project_names_the_project_jdtls_imported() {
    let item =
        |main: &str, project: &str| json!({ "mainClass": main, "projectName": project, "filePath": "/p/Main.java" });
    let found = json!([item("com.example.Demo", "com.example-corona"), item("com.example.Tool", "com.example-tools")]);
    assert_eq!(parse_main_class_project(&found, Some("com.example.Demo")).as_deref(), Some("com.example-corona"));
    // No main class to match (an attach) or an unknown one: only an unambiguous project.
    assert_eq!(parse_main_class_project(&found, None), None);
    assert_eq!(parse_main_class_project(&found, Some("com.example.Other")), None);
    let one = json!([item("a.Main", "com.example-corona"), item("a.Other", "com.example-corona")]);
    assert_eq!(parse_main_class_project(&one, None).as_deref(), Some("com.example-corona"));
    assert_eq!(parse_main_class_project(&json!([item("a.Main", "")]), None), None);
    assert_eq!(parse_main_class_project(&json!([]), None), None);
    assert_eq!(parse_main_class_project(&Value::Null, Some("a.Main")), None);
}

#[test]
fn ports_settings_and_status() {
    assert_eq!(parse_debug_server(&json!(53122)), Some((53122, None)));
    assert_eq!(parse_debug_server(&json!("4711")), Some((4711, None)));
    assert_eq!(parse_debug_server(&json!(70000)), None);
    assert_eq!(parse_debug_server(&Value::Null), None);
    // java-debug 0.60.1+ asked for protocol version 2.
    assert_eq!(
        parse_debug_server(&json!({ "port": 53122, "authToken": "a1B2_c3", "host": "127.0.0.1" })),
        Some((53122, Some("a1B2_c3".to_owned())))
    );
    assert_eq!(parse_debug_server(&json!({ "port": 53122 })), None);
    assert_eq!(parse_debug_server(&json!({ "port": 53122, "authToken": "x\r\nContent-Length: 2" })), None);
    assert_eq!(java_debug_auth_preamble("a1B2_c3"), "JavaDebug-Auth: a1B2_c3\r\n\r\n");
    let s = json!({ "org.eclipse.jdt.ls.core.vm.location": "/jdk21" });
    assert_eq!(parse_vm_location(&s), Some(PathBuf::from("/jdk21")));
    assert_eq!(parse_vm_location(&json!({})), None);
    assert_eq!(JavaBuildStatus::from_code(1), JavaBuildStatus::Succeeded);
    assert_eq!(JavaBuildStatus::from_code(2), JavaBuildStatus::WithErrors);
    assert_eq!(JavaBuildStatus::from_code(0), JavaBuildStatus::Failed);
}

#[test]
fn error_classification() {
    let e = IdeError::invalid("Given URI does not belong to any Java project.");
    assert!(not_imported(&e));
    assert!(not_imported(&IdeError::invalid(
        "Launch configuration 1793342372874 references non-existing project knowledge."
    )));
    assert!(missing_bundle(&IdeError::invalid("No delegateCommandHandler for vscode.java.startDebugSession")));
    assert!(!missing_bundle(&e));
}

#[test]
fn configure_project_structure_sets_output_referenced_libraries_and_web_facets() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let lib_dir = root.join("lib");
    std::fs::create_dir_all(&lib_dir).unwrap();
    let jar_path = lib_dir.join("helper.jar");
    let src_path = lib_dir.join("helper-sources.jar");
    std::fs::write(&jar_path, b"").unwrap();
    std::fs::write(&src_path, b"").unwrap();

    let mut structure = ide_core::settings::ProjectStructureSettings {
        compiler_output: "out/production".into(),
        libraries: vec![ide_core::settings::ProjectLibrary {
            name: "helper".into(),
            classes: vec!["lib/helper.jar".into()],
            sources: vec!["lib/helper-sources.jar".into()],
            javadocs: vec![],
            scope: ide_core::settings::DependencyScope::Compile,
        }],
        facets: vec![ide_core::settings::FacetConfig {
            kind: "web".into(),
            module: ".".into(),
            descriptor: "src/main/webapp/WEB-INF/web.xml".into(),
            web_root: "src/main/webapp".into(),
        }],
        ..Default::default()
    };
    structure.modules.insert(
        "submod".into(),
        ide_core::settings::ModuleStructureSettings { compiler_output: "submod/classes".into(), ..Default::default() },
    );

    let mut cfg: ide_language::LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
    configure_project_structure(&mut cfg, root, root, &structure);

    let settings = cfg.settings.as_ref().unwrap();
    assert_eq!(settings.pointer("/java/project/outputPath").and_then(Value::as_str), Some("out/production"));
    let include = settings
        .pointer("/java/project/referencedLibraries/include")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    assert!(include.iter().any(|p| p.ends_with("lib/helper.jar")));
    assert!(include.iter().any(|p| p.ends_with("src/main/webapp/WEB-INF/lib/**/*.jar")));
    let sources = settings.pointer("/java/project/referencedLibraries/sources").and_then(Value::as_object).unwrap();
    assert!(sources.values().any(|v| v.as_str().is_some_and(|s| s.ends_with("lib/helper-sources.jar"))));

    // Module-specific compiler output overrides project-wide compiler output.
    let mut sub_cfg: ide_language::LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
    configure_project_structure(&mut sub_cfg, root, &root.join("submod"), &structure);
    assert_eq!(
        sub_cfg.settings.as_ref().unwrap().pointer("/java/project/outputPath").and_then(Value::as_str),
        Some("classes")
    );
    let sub_settings = sub_cfg.settings.as_ref().unwrap();
    let libs = sub_settings.pointer("/java/project/referencedLibraries/include").unwrap().as_array().unwrap();
    assert!(libs.contains(&json!(root.join("lib/helper.jar").to_string_lossy().replace('\\', "/"))));
    assert!(!libs.iter().any(|v| v.as_str().is_some_and(|p| p.contains("WEB-INF"))));
}

#[test]
fn project_libraries_preserve_existing_globs_exclusions_and_source_attachments() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg: ide_language::LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
    cfg.settings = Some(json!({"java": {"project": {"referencedLibraries": {
        "include": ["vendor/**/*.jar"], "exclude": ["vendor/old.jar"],
        "sources": {"vendor/base.jar": "vendor/base-sources.jar"}
    }}}}));
    let structure = ide_core::settings::ProjectStructureSettings {
        libraries: vec![ide_core::settings::ProjectLibrary {
            classes: vec!["lib/new.jar".into()],
            sources: vec!["lib/new-sources.jar".into()],
            ..Default::default()
        }],
        ..Default::default()
    };
    configure_project_structure(&mut cfg, tmp.path(), tmp.path(), &structure);
    let libraries = cfg.settings.as_ref().unwrap().pointer("/java/project/referencedLibraries").unwrap();
    assert_eq!(libraries["include"][0], "vendor/**/*.jar");
    assert_eq!(libraries["exclude"], json!(["vendor/old.jar"]));
    assert_eq!(libraries["sources"]["vendor/base.jar"], "vendor/base-sources.jar");
    assert_eq!(libraries["sources"].as_object().unwrap().len(), 2);
}

#[test]
fn absolute_output_inside_the_module_becomes_relative() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg: ide_language::LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
    let mut structure = ide_core::settings::ProjectStructureSettings {
        compiler_output: tmp.path().join("out").to_string_lossy().into_owned(),
        ..Default::default()
    };
    configure_project_structure(&mut cfg, tmp.path(), tmp.path(), &structure);
    assert_eq!(cfg.settings.as_ref().unwrap().pointer("/java/project/outputPath"), Some(&json!("out")));
    structure.compiler_output = tmp.path().parent().unwrap().join("elsewhere").to_string_lossy().into_owned();
    configure_project_structure(&mut cfg, tmp.path(), tmp.path(), &structure);
    assert!(cfg.launch_error.as_deref().unwrap().contains("inside its module"));
}

#[test]
fn directory_library_root_expands_to_recursive_jar_glob_for_jdtls() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let web_lib = root.join("WebRoot/WEB-INF/lib");
    std::fs::create_dir_all(&web_lib).unwrap();
    std::fs::write(web_lib.join("gson.jar"), b"").unwrap();

    let structure = ide_core::settings::ProjectStructureSettings {
        libraries: vec![ide_core::settings::ProjectLibrary {
            name: "lib".into(),
            classes: vec!["WebRoot/WEB-INF/lib".into()],
            sources: vec![],
            javadocs: vec![],
            scope: ide_core::settings::DependencyScope::Runtime,
        }],
        ..Default::default()
    };
    let mut cfg: ide_language::LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
    configure_project_structure(&mut cfg, root, root, &structure);

    let include = cfg
        .settings
        .as_ref()
        .unwrap()
        .pointer("/java/project/referencedLibraries/include")
        .and_then(Value::as_array)
        .unwrap();
    let expected = format!("{}/**/*.jar", web_lib.to_string_lossy().replace('\\', "/"));
    assert!(include.contains(&json!(expected)), "include={include:?}");
    // A class folder without jars stays a plain path.
    let classes = root.join("classes");
    std::fs::create_dir_all(&classes).unwrap();
    let structure = ide_core::settings::ProjectStructureSettings {
        libraries: vec![ide_core::settings::ProjectLibrary {
            name: "classes".into(),
            classes: vec!["classes".into()],
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut cfg: ide_language::LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
    configure_project_structure(&mut cfg, root, root, &structure);
    let include = cfg.settings.as_ref().unwrap().pointer("/java/project/referencedLibraries/include").cloned();
    assert!(!format!("{include:?}").contains("classes/**"), "include={include:?}");
}

struct RefreshHold {
    entered: std::sync::atomic::AtomicBool,
    open: std::sync::atomic::AtomicBool,
}

impl RefreshHold {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: std::sync::atomic::AtomicBool::new(false),
            open: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn hold(&self) {
        self.entered.store(true, std::sync::atomic::Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !self.open.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn entered(&self) -> bool {
        self.entered.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn open(&self) {
        self.open.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

struct RefreshRecorder {
    uris: std::sync::Mutex<Vec<String>>,
    hold_first: Option<Arc<RefreshHold>>,
    held: std::sync::atomic::AtomicBool,
}

impl ide_jsonrpc::Handler for RefreshRecorder {
    fn on_notification(&self, _: &str, _: Value) {}

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        if method == "workspace/executeCommand" && params["command"] == "java.project.refreshDiagnostics" {
            if let Some(uri) = params["arguments"][0].as_str() {
                self.uris.lock().unwrap().push(uri.to_owned());
            }
            if let Some(hold) = &self.hold_first
                && !self.held.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                hold.hold();
            }
        }
        Ok(Value::Null)
    }
}

struct RefreshHarness {
    _dir: tempfile::TempDir,
    mgr: Arc<crate::LspManager>,
    server: Arc<Server>,
    generation: u64,
    run: Running,
    recorder: Arc<RefreshRecorder>,
    _server_peer: ide_jsonrpc::Peer,
}

fn start_refresh_harness(hold_first: Option<Arc<RefreshHold>>) -> RefreshHarness {
    let dir = tempfile::tempdir().unwrap();
    let mgr = crate::LspManager::new(
        dir.path().to_owned(),
        Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        Arc::new(|_: ide_core::IdeEvent| {}),
    );
    let cfg: ide_language::LanguageServerConfig = toml::from_str("name = \"jdtls\"\ncommand = \"jdtls\"").unwrap();
    let server = Arc::new(Server::new(cfg, dir.path().to_owned(), LanguageId::new("java")));
    let recorder = Arc::new(RefreshRecorder {
        uris: std::sync::Mutex::new(Vec::new()),
        hold_first,
        held: std::sync::atomic::AtomicBool::new(false),
    });
    let (client_io, server_io) = tokio::io::duplex(1 << 16);
    let (sr, sw) = tokio::io::split(server_io);
    let server_peer = ide_jsonrpc::Peer::connect(sr, sw, recorder.clone());
    let (cr, cw) = tokio::io::split(client_io);
    let client = ide_jsonrpc::Peer::connect(cr, cw, Arc::new(ide_jsonrpc::NoopHandler));
    let generation = server.begin_start().unwrap();
    let run = Running {
        generation,
        peer: client,
        caps: Arc::new(parking_lot::RwLock::new(crate::protocol::caps::ServerCaps::parse(json!({})))),
        watchers: Default::default(),
        documents: Default::default(),
        opened_projects: Default::default(),
        trace: Default::default(),
        workspace_projects: Default::default(),
        roslyn_projects_loaded: Default::default(),
    };
    assert!(server.mark_ready(generation, run.clone()));
    RefreshHarness { _dir: dir, mgr, server, generation, run, recorder, _server_peer: server_peer }
}

fn closed_java_error(path: PathBuf) -> (PathBuf, lsp::Diagnostic) {
    (
        path,
        lsp::Diagnostic {
            severity: Some(lsp::DiagnosticSeverity::ERROR),
            message: "stale".into(),
            ..Default::default()
        },
    )
}

async fn wait_until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "condition not reached in time");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn closed_java_refresh_stops_when_the_generation_is_retired() {
    let hold = RefreshHold::new();
    let h = start_refresh_harness(Some(hold.clone()));
    for i in 0..3 {
        let (path, diag) = closed_java_error(h._dir.path().join(format!("Closed{i}.java")));
        h.server.set_diagnostics(path, vec![diag]);
    }
    let refresh = {
        let mgr = h.mgr.clone();
        let server = h.server.clone();
        let run = h.run.clone();
        let generation = h.generation;
        tokio::spawn(async move { mgr.refresh_java_diagnostics(&server, &run, generation, true).await })
    };
    wait_until(|| hold.entered()).await;
    let sink: ide_core::SharedSink = Arc::new(|_: ide_core::IdeEvent| {});
    h.server.on_closed(h.generation, &sink, None);
    hold.open();
    refresh.await.unwrap();
    assert_eq!(
        h.recorder.uris.lock().unwrap().len(),
        1,
        "a retired generation must not refresh the remaining closed files"
    );
}

#[tokio::test]
async fn closed_java_refresh_takes_files_with_errors_first() {
    let h = start_refresh_harness(None);
    let (warned, mut warning) = closed_java_error(h._dir.path().join("A.java"));
    warning.severity = Some(lsp::DiagnosticSeverity::WARNING);
    h.server.set_diagnostics(warned.clone(), vec![warning]);
    for name in ["B.java", "C.java"] {
        let (path, diag) = closed_java_error(h._dir.path().join(name));
        h.server.set_diagnostics(path, vec![diag]);
    }
    h.mgr.refresh_java_diagnostics(&h.server, &h.run, h.generation, true).await;
    let refreshed = h.recorder.uris.lock().unwrap().clone();
    assert_eq!(refreshed.len(), 3, "{refreshed:?}");
    assert_eq!(refreshed[2], crate::protocol::uri::path_to_uri_string(&warned), "{refreshed:?}");
}
