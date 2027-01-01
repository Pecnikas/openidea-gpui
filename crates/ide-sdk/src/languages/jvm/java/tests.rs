use super::*;

#[test]
fn vfox_installs_are_found_under_its_home() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("user");
    let jdk21 = test_jdk(&home, 21, ".vfox/cache/java/v-21.0.2/java-21.0.2");
    let jdk17 = test_jdk(&home, 17, ".version-fox/cache/java/v-17.0.9/java-17.0.9");
    test_jdk(&home, 11, ".vfox/cache/java/current/java-11");
    let found = |env: &dyn Fn(&str) -> Option<std::ffi::OsString>| -> Vec<Jdk> {
        vfox_jdk_homes(env, Some(&home)).iter().filter_map(|h| jdk_at(h)).collect()
    };
    // `~/.vfox` and the older `~/.version-fox`; only the `v-<version>` folders.
    assert_eq!(found(&|_| None), [jdk21.clone(), jdk17]);
    // `VFOX_HOME` moves it.
    let moved = tmp.path().join("elsewhere");
    let jdk25 = test_jdk(&moved, 25, "cache/java/v-25/java-25");
    let env = |name: &str| (name == "VFOX_HOME").then(|| moved.clone().into_os_string());
    assert_eq!(found(&env), [jdk25]);
}

#[test]
fn a_jdk_is_found_in_the_only_folder_of_the_one_chosen() {
    let tmp = tempfile::tempdir().unwrap();
    let jdk = test_jdk(tmp.path(), 21, "v-21.0.2/java-21.0.2");
    assert_eq!(jdk_at(&tmp.path().join("v-21.0.2")), None);
    assert_eq!(jdk_at_or_inside(&tmp.path().join("v-21.0.2")), Some(jdk.clone()));
    assert_eq!(jdk_at_or_inside(&jdk.home), Some(jdk));
    // Two folders: which one is meant is unknown.
    test_jdk(tmp.path(), 17, "v-21.0.2/other");
    assert_eq!(jdk_at_or_inside(&tmp.path().join("v-21.0.2")), None);
}

#[test]
fn java_runtime_accepts_a_jre_without_a_compiler() {
    let tmp = tempfile::tempdir().unwrap();
    let jre = test_jdk(tmp.path(), 17, "jre");
    std::fs::remove_file(jre.home.join("bin").join(crate::exe("javac"))).unwrap();
    let jdks = [test_jdk(tmp.path(), 11, "old"), jre.clone()];
    assert_eq!(java_runtime(&jdks, 17), Some(&jre));
    assert_eq!(java_runtime(&jdks, 21), None);
}

#[test]
fn jdk_6_is_detected_from_the_rt_jar_manifest() {
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("jdk6");
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::create_dir_all(home.join("jre/lib")).unwrap();
    std::fs::write(home.join("bin").join(crate::exe("java")), "").unwrap();
    let mut zip = zip::ZipWriter::new(std::fs::File::create(home.join("jre/lib/rt.jar")).unwrap());
    zip.start_file("META-INF/MANIFEST.MF", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(b"Manifest-Version: 1.0\r\nSpecification-Version: 1.6\r\n\r\n").unwrap();
    zip.finish().unwrap();
    let jdk = jdk_at(&home).expect("JDK 6 has no release file");
    assert_eq!(jdk.major, 6);
    assert_eq!(jdk.home, dunce::canonicalize(&home).unwrap());
}

fn test_jdk(root: &Path, major: u32, name: &str) -> Jdk {
    let home = root.join(name.trim_start_matches('/'));
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::write(
        home.join("release"),
        format!("JAVA_VERSION=\"{major}\"\nMODULES=\"java.base jdk.compiler jdk.jdi jdk.unsupported\"\n"),
    )
    .unwrap();
    write_test_java(&home);
    std::fs::write(home.join("bin").join(crate::exe("javac")), "").unwrap();
    // `jdk_at` reports the canonical home; `configure_jdtls` writes it to
    // JAVA_HOME, so tests compare against the same real path (macOS
    // /var→/private/var, Windows 8.3 short names).
    let home = dunce::canonicalize(home).unwrap();
    Jdk { major, home }
}

#[cfg(unix)]
#[test]
fn gradle_import_workspace_follows_the_effective_jvm() {
    use ide_core::settings::{GradleDistribution, Settings};

    let data = tempfile::tempdir().unwrap();
    let root = data.path();
    std::fs::write(root.join("build.gradle"), "plugins { id 'java' }").unwrap();
    let eight = test_jdk(root, 8, "jdk8");
    let latest = test_jdk(root, 25, "jdk25");
    let link = root.join("gradle");
    let switch = |version: &str| {
        let home = root.join(format!("gradle-{version}"));
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::create_dir_all(home.join("lib")).unwrap();
        std::fs::write(home.join("bin/gradle"), "").unwrap();
        std::fs::write(home.join(format!("lib/gradle-launcher-{version}.jar")), "").unwrap();
        if link.exists() {
            std::fs::remove_file(&link).unwrap();
        }
        std::os::unix::fs::symlink(home, &link).unwrap();
    };
    let workspace = |jdk: &Jdk, override_jvm: Option<&Jdk>, custom: bool| {
        let mut cfg: LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
        if custom {
            cfg.args = vec!["-data".into(), "/custom".into()];
        }
        let mut settings = Settings::default();
        settings.languages.java.jdk = jdk.home.display().to_string();
        let gradle = &mut settings.languages.java.gradle;
        gradle.distribution = GradleDistribution::Local;
        gradle.home = link.display().to_string();
        if let Some(jvm) = override_jvm {
            gradle.jvm = jvm.home.display().to_string();
        }
        crate::apply::configure_gradle_runtime(&mut cfg, root, root, &settings);
        assert_eq!(
            cfg.settings.as_ref().unwrap()["java"]["import"]["gradle"]["java"]["home"],
            json!(override_jvm.unwrap_or(jdk).home)
        );
        configure_jdtls(&mut cfg, root, root, &[], Some(jdk), None, 25, &[], None);
        cfg.args.windows(2).find(|a| a[0] == "-data").unwrap()[1].clone()
    };

    switch("8.14.7");
    let old = workspace(&eight, None, false);
    switch("9.9.4");
    let new = workspace(&latest, None, false);
    assert_ne!(old, new, "Buildship retains the previous Java home in the workspace");
    assert_eq!(new, workspace(&latest, None, false));
    assert_eq!(new, workspace(&eight, Some(&latest), false));
    assert_eq!(workspace(&latest, None, true), "/custom");
}

#[test]
fn unmanaged_source_models_have_separate_jdtls_workspaces() {
    let data = tempfile::tempdir().unwrap();
    let workspace = |paths: Option<serde_json::Value>| {
        let mut cfg: LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
        if let Some(paths) = paths {
            cfg.settings = Some(json!({"java": {"project": {"sourcePaths": paths}}}));
        }
        configure_jdtls(&mut cfg, Path::new("/project"), data.path(), &[], None, None, 25, &[], None);
        cfg.args.windows(2).find(|a| a[0] == "-data").unwrap()[1].clone()
    };
    let inferred = workspace(None);
    let source = workspace(Some(json!(["src/main/java"])));
    let tests = workspace(Some(json!(["src/main/java", "src/test/java"])));
    assert_ne!(inferred, source);
    assert_ne!(source, tests);
    assert_eq!(source, workspace(Some(json!(["src/main/java"]))));
    assert_eq!(inferred, workspace(None), "build-tool projects retain their existing cache key");
}

#[test]
fn provisioning_runtime_preserves_implicit_project_jdk() {
    let data = tempfile::tempdir().unwrap();
    let project_root = data.path().join("tools/jdks");
    let project_home = project_root.join("temurin-21");
    std::fs::create_dir_all(project_home.join("bin")).unwrap();
    std::fs::write(
        project_home.join("release"),
        "JAVA_VERSION=\"21.0.1\"\nMODULES=\"java.base jdk.compiler jdk.jdi jdk.unsupported\"\n",
    )
    .unwrap();
    write_test_java(&project_home);
    std::fs::write(project_home.join("bin").join(crate::exe("javac")), "").unwrap();
    let project = jdk_at(&project_home).unwrap();
    let discover = || jdk_homes(&project_root).filter_map(|home| jdk_at(&home)).collect::<Vec<_>>();
    let installed = discover();
    assert_eq!(pick_jdk(&installed, None), Some(&project));
    assert!(jdtls_runtime(&runtime_candidates(&installed, data.path()), 25).is_none());
    let home = language_server_runtimes_dir(data.path()).join("temurin-25");
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::write(
        home.join("release"),
        "JAVA_VERSION=\"25.0.1\"\nMODULES=\"java.base jdk.compiler jdk.jdi jdk.unsupported\"\n",
    )
    .unwrap();
    write_test_java(&home);
    std::fs::write(home.join("bin").join(crate::exe("javac")), "").unwrap();
    let candidates = runtime_candidates(&installed, data.path());
    assert_eq!(jdtls_runtime(&candidates, 25).unwrap().major, 25);
    assert_eq!(jdtls_runtime(&candidates, 21), Some(&project));
    assert_eq!(pick_jdk(&discover(), None), Some(&project));
    let explicit = jdk_at(&home).unwrap();
    assert_eq!(pick_jdk(std::slice::from_ref(&explicit), None), Some(&explicit));
    let mut cfg: LanguageServerConfig = serde_json::from_value(json!({"name":"jdtls", "command":"jdtls"})).unwrap();
    configure_jdtls(&mut cfg, data.path(), data.path(), &candidates, None, None, 25, &[], None);
    assert_eq!(cfg.env["JAVA_HOME"], explicit.home.to_string_lossy());
    let options = serde_json::to_string(&cfg.initialization_options).unwrap();
    assert!(!options.contains("temurin-25"), "runtime-only JDK must not become a compiler runtime");
    assert_eq!(
        cfg.initialization_options.as_ref().unwrap()["settings"]["java"]["configuration"]["runtimes"][0]["default"]
            .as_bool(),
        Some(true)
    );
}

#[test]
fn jdtls_rejects_jre_for_auto_explicit_and_managed_runtimes() {
    let tmp = tempfile::tempdir().unwrap();
    let jre = test_jdk(tmp.path(), 25, "jre");
    std::fs::write(jre.home.join("release"), "JAVA_VERSION=\"25\"\nMODULES=\"java.base java.compiler\"\n").unwrap();
    let jdk = test_jdk(tmp.path(), 25, "jdk");
    let installed = [jre.clone(), jdk.clone()];
    assert_eq!(jdtls_runtime(&installed, 25), Some(&jdk));
    assert!(jdtls_runtime(std::slice::from_ref(&jre), 25).is_none());
    let managed = language_server_runtimes_dir(tmp.path()).join("temurin-25");
    std::fs::create_dir_all(managed.parent().unwrap()).unwrap();
    std::fs::rename(&jre.home, &managed).unwrap();
    assert!(jdtls_runtime(&runtime_candidates(&[], tmp.path()), 25).is_none());
    let jre = jdk_at(&managed).unwrap();
    for env_override in [false, true] {
        let mut cfg: LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
        if env_override {
            cfg.env.insert("JAVA_HOME".into(), jre.home.to_string_lossy().into_owned());
        }
        configure_jdtls(&mut cfg, tmp.path(), tmp.path(), &installed[1..], None, Some(&jre), 25, &[], None);
        let err = cfg.launch_error.unwrap();
        assert!(
            err.contains("full JDK with jdk.compiler, jdk.jdi and jdk.unsupported")
                && err.contains("Download JDK 25")
                && err.contains(SERVER_JDK_SETTING),
            "{err}"
        );
    }
    std::fs::write(
        managed.join("release"),
        "JAVA_VERSION=\"25\"\nMODULES=\"java.base jdk.compiler jdk.jdi jdk.unsupported\"\n",
    )
    .unwrap();
    assert!(jdtls_runtime(&runtime_candidates(&[], tmp.path()), 25).is_some());
}

#[test]
fn implicit_compiler_default_matches_project_pick_with_duplicate_versions() {
    let fixtures = tempfile::tempdir().unwrap();
    let installed = [test_jdk(fixtures.path(), 21, "/jdk21a"), test_jdk(fixtures.path(), 21, "/jdk21b")];
    let server = test_jdk(fixtures.path(), 25, "/custom-server-runtime");
    let mut cfg: LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &installed, None, Some(&server), 25, &[], None);
    let opts = serde_json::to_value(cfg.initialization_options.unwrap()).unwrap();
    assert_eq!(
        opts["settings"]["java"]["configuration"]["runtimes"],
        json!([{
            "name": "JavaSE-21", "path": pick_jdk(&installed, None).unwrap().home, "default": true
        }])
    );
    assert_eq!(cfg.env["JAVA_HOME"], server.home.to_string_lossy());
}

#[test]
fn release_versions() {
    assert_eq!(parse_release("IMPLEMENTOR=\"x\"\nJAVA_VERSION=\"21.0.3\"\n"), Some(21));
    assert_eq!(parse_release("JAVA_VERSION=\"1.8.0_372\""), Some(8));
    assert_eq!(parse_release("JAVA_VERSION=\"25\""), Some(25));
    assert_eq!(parse_release("OTHER=1"), None);
}

#[cfg(unix)]
#[test]
fn issue_1668_unrunnable_jdk_does_not_hide_valid_runtimes() {
    let tmp = tempfile::tempdir().unwrap();
    let broken = test_jdk(tmp.path(), 8, "jdk1.8.0_202.jdk/Contents/Home");
    std::fs::write(broken.home.join("release"), "JAVA_VERSION=\"1.8.0_202\"\n").unwrap();
    std::fs::write(java_executable(&broken.home), "#!/bin/sh\nexit 126\n").unwrap();
    ide_core::script::make_executable(&java_executable(&broken.home));
    let working = test_jdk(tmp.path(), 8, "working8");
    std::fs::write(working.home.join("release"), "JAVA_VERSION=\"1.8.0_372\"\n").unwrap();
    let server = test_jdk(tmp.path(), 25, "jdk25");
    let installed = [broken.clone(), working.clone(), server.clone()];
    for project in [None, Some(&broken)] {
        for explicit in [None, Some(&server)] {
            let mut cfg: LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
            configure_jdtls(&mut cfg, tmp.path(), tmp.path(), &installed, project, explicit, 25, &[], None);
            assert_eq!(cfg.launch_error, None);
            assert_eq!(cfg.env["JAVA_HOME"], server.home.to_string_lossy());
            let options = serde_json::to_value(cfg.initialization_options.unwrap()).unwrap();
            let runtimes = options["settings"]["java"]["configuration"]["runtimes"].as_array().unwrap();
            assert_eq!(runtimes[0]["path"], json!(working.home));
            assert!(!runtimes.iter().any(|r| r["path"] == json!(broken.home)));
        }
    }
}

#[cfg(unix)]
#[test]
fn unusable_server_jdks_are_skipped_or_reported_without_losing_the_selected_path() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let server = test_jdk(tmp.path(), 25, "good25");
    for failure in ["exit126", "not-executable", "missing-javac", "jre", "timeout"] {
        let bad = test_jdk(tmp.path(), 25, failure);
        let java = java_executable(&bad.home);
        match failure {
            "exit126" => std::fs::write(&java, "#!/bin/sh\nexit 126\n").unwrap(),
            "not-executable" => std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o644)).unwrap(),
            "missing-javac" => std::fs::remove_file(bad.home.join("bin/javac")).unwrap(),
            "jre" => std::fs::write(bad.home.join("release"), "JAVA_VERSION=\"25\"\nIMAGE_TYPE=\"JRE\"\n").unwrap(),
            "timeout" => std::fs::write(&java, "#!/bin/sh\nexec /bin/sleep 10\n").unwrap(),
            _ => unreachable!(),
        }
        let installed = [bad.clone(), server.clone()];
        assert_eq!(jdtls_runtime(&installed, 25), Some(&server), "{failure}");
        assert_eq!(runtimes(&installed)[0]["path"], json!(server.home), "{failure}");
        for env_override in [false, true] {
            let mut cfg: LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
            if env_override {
                cfg.env.insert("JAVA_HOME".into(), bad.home.to_string_lossy().into_owned());
            }
            configure_jdtls(&mut cfg, tmp.path(), tmp.path(), &installed, None, Some(&bad), 25, &[], None);
            let error = cfg.launch_error.unwrap();
            assert!(error.contains(bad.home.to_string_lossy().as_ref()), "{error}");
            assert!(!error.contains(server.home.to_string_lossy().as_ref()), "{error}");
        }
        write_test_java(&bad.home);
        if matches!(failure, "exit126" | "not-executable" | "timeout") {
            assert!(java_runs(&java), "a replaced or repaired executable is probed again");
        }
    }
    let mut cfg: LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
    cfg.launch_error = Some("invalid selected JDK /outside/scan".into());
    configure_jdtls(&mut cfg, tmp.path(), tmp.path(), &[], None, None, 25, &[], None);
    assert_eq!(cfg.launch_error.as_deref(), Some("invalid selected JDK /outside/scan"));
}

#[cfg(unix)]
#[test]
fn a_java_that_ran_is_not_probed_again_while_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let jdk = test_jdk(tmp.path(), 25, "busy25");
    let java = java_executable(&jdk.home);
    let busy = tmp.path().join("busy");
    let probes = tmp.path().join("probes");
    // Times out once `busy` exists, as `java -version` can on a loaded machine.
    std::fs::write(
        &java,
        format!(
            "#!/bin/sh\necho >> '{}'\n[ -f '{}' ] && exec /bin/sleep 10\nexit 0\n",
            probes.display(),
            busy.display()
        ),
    )
    .unwrap();
    assert!(java_runs(&java));
    std::fs::write(&busy, "").unwrap();
    let long_ago = Instant::now().checked_sub(RESCAN_AFTER * 2).unwrap();
    JAVA_PROBES.lock().get_mut(&java).unwrap().at = long_ago;
    assert!(java_runs(&java), "a JDK that ran stays usable");
    assert!(java_execution_error(&java).is_none());
    assert_eq!(std::fs::read_to_string(&probes).unwrap().lines().count(), 1, "probed once");
}

#[cfg(unix)]
#[test]
fn a_jdk_8_slow_on_its_first_run_stays_the_java_8_runtime() {
    let tmp = tempfile::tempdir().unwrap();
    let jdk8 = test_jdk(tmp.path(), 8, "rosetta8");
    let jdk25 = test_jdk(tmp.path(), 25, "native25");
    // Longer than the 5 seconds a first run under Rosetta used to be allowed.
    std::fs::write(
        java_executable(&jdk8.home),
        "#!/bin/sh
/bin/sleep 6
echo 'openjdk version 1.8'
",
    )
    .unwrap();
    let rt = runtimes(&[jdk8.clone(), jdk25.clone()]);
    assert_eq!(rt[0], json!({ "name": "JavaSE-1.8", "path": jdk8.home }));
    assert_eq!(rt[1]["name"], "JavaSE-25");
}

#[cfg(unix)]
#[test]
fn slow_java_probe_does_not_hold_the_cache_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let jdk = test_jdk(tmp.path(), 25, "slow25");
    let ready = tmp.path().join("ready");
    std::fs::write(java_executable(&jdk.home), format!("#!/bin/sh\ntouch '{}'\nexec /bin/sleep 2\n", ready.display()))
        .unwrap();
    std::thread::scope(|scope| {
        let probe = scope.spawn(|| java_runs(&java_executable(&jdk.home)));
        let started = Instant::now();
        while !ready.exists() && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready.exists(), "the probe must start");
        // Another test can hold it for a moment, but not for half as long as this probe runs.
        let free = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            JAVA_PROBES.try_lock().is_some()
        });
        assert!(free, "a running java -version must not lock out cached or unrelated probes");
        assert!(probe.join().unwrap());
    });
}

#[cfg(unix)]
#[test]
fn only_excluded_jdks_change_the_generated_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let project = test_jdk(tmp.path(), 8, "project8");
    let server = test_jdk(tmp.path(), 25, "server25");
    let other_server = test_jdk(tmp.path(), 26, "server26");
    let workspace = |jdks: &[Jdk], server: &Jdk, custom: bool| {
        let mut cfg: LanguageServerConfig = toml::from_str("name = 'jdtls'\ncommand = 'jdtls'").unwrap();
        if custom {
            cfg.args.extend(["-data".into(), "/own/workspace".into()]);
        }
        configure_jdtls(&mut cfg, tmp.path(), tmp.path(), jdks, Some(&project), Some(server), 25, &[], None);
        cfg.args.windows(2).find(|a| a[0] == "-data").unwrap()[1].clone()
    };
    let installed = [project.clone(), server.clone()];
    let before = workspace(&installed, &server, false);
    let original = tmp.path().join("lsp/jdtls").join(path_key(tmp.path()));
    assert_eq!(before, original.to_string_lossy(), "working JDKs retain the pre-existing workspace");
    assert_eq!(before, workspace(&[], &other_server, false), "installing or removing working JDKs keeps the path");
    std::fs::write(java_executable(&project.home), "#!/bin/sh\nexit 126\n").unwrap();
    let after = workspace(&installed, &server, false);
    assert_ne!(before, after, "the workspace holding the now-invalid JDK must not be reused");
    assert_eq!(after, workspace(&installed, &server, false));
    assert_eq!(after, workspace(std::slice::from_ref(&other_server), &other_server, false));
    assert_eq!(after, workspace(&[server.clone(), project.clone(), project.clone()], &server, false));
    assert_eq!(workspace(&installed, &server, true), "/own/workspace");
    write_test_java(&project.home);
    assert_eq!(before, workspace(&installed, &server, false), "repairing the JDK restores the original path");
}

#[test]
fn jdtls_workspace_and_runtimes() {
    let fixtures = tempfile::tempdir().unwrap();
    if cfg!(windows) {
        return; // Unix paths and shells
    }
    let mut cfg: LanguageServerConfig = toml::from_str("name = \"jdtls\"\ncommand = \"jdtls\"").unwrap();
    let jdks = [
        test_jdk(fixtures.path(), 25, "/jdk25"),
        test_jdk(fixtures.path(), 21, "/jdk21a"),
        test_jdk(fixtures.path(), 21, "/jdk21b"),
        test_jdk(fixtures.path(), 8, "/jdk8"),
    ];
    let bundles = [PathBuf::from("/tools/java-debug/bin/com.microsoft.java.debug.plugin.jar")];
    configure_jdtls(
        &mut cfg,
        Path::new("/p/demo"),
        Path::new("/data"),
        &jdks,
        None,
        None,
        JDTLS_MIN_JAVA,
        &bundles,
        None,
    );
    let defaults: Vec<String> = crate::jdtls::DEFAULT_VM_ARGS.iter().map(|a| format!("--jvm-arg={a}")).collect();
    let n = defaults.len();
    assert_eq!(cfg.args[..n], defaults, "our JVM options come first");
    assert_eq!(cfg.args[n], "-data");
    assert!(cfg.args[n + 1].starts_with("/data/lsp/jdtls/"), "{}", cfg.args[n + 1]);
    assert_eq!(cfg.args[n + 2], "--jvm-arg=-Djava.import.generatesMetadataFilesAtProjectRoot=false");
    assert!(
        cfg.args.iter().any(|a| a == "--jvm-arg=-Djdk.util.zip.disableZip64ExtraFieldValidation=true"),
        "jars JDK 25 rejects must still load: {:?}",
        cfg.args
    );
    let opts = serde_json::to_value(cfg.initialization_options.clone().unwrap()).unwrap();
    let rt = &opts["settings"]["java"]["configuration"]["runtimes"];
    assert_eq!(rt[0], json!({ "name": "JavaSE-1.8", "path": jdks[3].home }));
    assert_eq!(rt[1], json!({ "name": "JavaSE-21", "path": jdks[1].home }));
    assert_eq!(rt[2], json!({ "name": "JavaSE-25", "path": jdks[0].home, "default": true }));
    assert_eq!(opts["bundles"], json!(["/tools/java-debug/bin/com.microsoft.java.debug.plugin.jar"]));
    assert_eq!(cfg.env["JAVA_HOME"], jdks[0].home.to_string_lossy(), "first JDK new enough to run jdtls");
    assert_eq!(cfg.launch_error, None);

    // Deterministic (reconfigure compares configs) and idempotent.
    let before = cfg.clone();
    configure_jdtls(
        &mut cfg,
        Path::new("/p/demo"),
        Path::new("/data"),
        &jdks,
        None,
        None,
        JDTLS_MIN_JAVA,
        &bundles,
        None,
    );
    assert_eq!(cfg, before);

    // The project JDK is the default runtime, and runs the server when new enough.
    let project = test_jdk(fixtures.path(), 21, "/jdk21b");
    let mut cfg: LanguageServerConfig = toml::from_str("name = \"jdtls\"\ncommand = \"jdtls\"").unwrap();
    configure_jdtls(
        &mut cfg,
        Path::new("/p"),
        Path::new("/data"),
        &jdks,
        Some(&project),
        None,
        JDTLS_MIN_JAVA,
        &[],
        None,
    );
    let opts = serde_json::to_value(cfg.initialization_options.clone().unwrap()).unwrap();
    let rt = &opts["settings"]["java"]["configuration"]["runtimes"];
    assert_eq!(rt[1], json!({ "name": "JavaSE-21", "path": project.home, "default": true }));
    assert_eq!(cfg.env["JAVA_HOME"], project.home.to_string_lossy());

    let mut other: LanguageServerConfig = toml::from_str("name = \"pyright\"\ncommand = \"x\"").unwrap();
    configure_jdtls(&mut other, Path::new("/p"), Path::new("/data"), &jdks, None, None, JDTLS_MIN_JAVA, &bundles, None);
    assert!(other.args.is_empty() && other.initialization_options.is_none());
}

#[test]
fn jdtls_proxy_properties_respect_exact_user_overrides() {
    use ide_core::proxy_settings::{ProxyMode, ProxySettings};
    let proxy = ProxySettings { mode: ProxyMode::Manual, host: "ide.proxy".into(), port: 3128, ..Default::default() };
    for (user_arg, overridden) in [
        ("--jvm-arg=-Dhttp.proxyHost=user.proxy", true),
        ("--jvm-arg=-Dhttp.proxyHost", true),
        ("--jvm-arg=-Dhttp.proxyHostSuffix=unrelated", false),
        ("--jvm-arg=-Dother=-Dhttp.proxyHost", false),
        ("/workspace/-Dhttp.proxyHost", false),
    ] {
        let mut forms = vec![vec![user_arg.to_owned()]];
        if let Some(value) = user_arg.strip_prefix("--jvm-arg=") {
            forms.push(vec!["--jvm-arg".into(), value.into()]);
        }
        for mut args in forms {
            let user_args = args.clone();
            add_jdtls_proxy_args(&mut args, &proxy);
            assert_eq!(args[..user_args.len()], user_args);
            assert_eq!(args.contains(&"--jvm-arg=-Dhttp.proxyHost=ide.proxy".into()), !overridden, "{user_arg}");
            assert!(args.contains(&"--jvm-arg=-Dhttps.proxyHost=ide.proxy".into()));
            let before = args.clone();
            add_jdtls_proxy_args(&mut args, &proxy);
            assert_eq!(args, before, "idempotent: {user_arg}");
        }
    }
}

#[test]
fn a_jar_jdk_25_rejects_loads_and_the_users_value_wins() {
    // aspectjweaver 1.8.10 carries a ZIP64 extra field size 25 refuses to read; on the
    // JVM that runs jdtls that is a build path error in every project using it.
    let mut args = Vec::new();
    set_jvm_property(&mut args, ZIP64_LENIENCY);
    assert_eq!(args, ["--jvm-arg=-Djdk.util.zip.disableZip64ExtraFieldValidation=true"]);
    set_jvm_property(&mut args, ZIP64_LENIENCY);
    assert_eq!(args.len(), 1, "added once");
    for user in [
        "--jvm-arg=-Djdk.util.zip.disableZip64ExtraFieldValidation=false".to_owned(),
        "--jvm-arg=-Djdk.util.zip.disableZip64ExtraFieldValidation".to_owned(),
    ] {
        let mut own = vec![user.clone()];
        set_jvm_property(&mut own, ZIP64_LENIENCY);
        assert_eq!(own, [user], "the user decides");
    }
}

#[test]
fn jdtls_lombok_agent() {
    let jdtls = || -> LanguageServerConfig { toml::from_str("name = \"jdtls\"\ncommand = \"jdtls\"").unwrap() };
    let jar = Path::new("/m2/lombok-1.18.48.jar");
    let mut cfg = jdtls();
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &[], None, None, JDTLS_MIN_JAVA, &[], Some(jar));
    let agent = format!("--jvm-arg=-javaagent:{}", jar.to_string_lossy());
    assert!(cfg.args.contains(&agent), "{:?}", cfg.args);
    let mut plain = jdtls();
    configure_jdtls(&mut plain, Path::new("/p"), Path::new("/data"), &[], None, None, JDTLS_MIN_JAVA, &[], None);
    let data = |c: &LanguageServerConfig| c.args[c.args.iter().position(|a| a == "-data").unwrap() + 1].clone();
    assert_ne!(data(&cfg), data(&plain), "a separate workspace, so everything is rebuilt with the agent");
    let patched = Path::new("/managed/lombok-1.18.48-openidea.4.jar");
    let mut fixed = jdtls();
    configure_jdtls(
        &mut fixed,
        Path::new("/p"),
        Path::new("/data"),
        &[],
        None,
        None,
        JDTLS_MIN_JAVA,
        &[],
        Some(patched),
    );
    assert_ne!(data(&cfg), data(&fixed), "the patch must rebuild classes compiled with the official agent");
    let mut previous = jdtls();
    configure_jdtls(
        &mut previous,
        Path::new("/p"),
        Path::new("/data"),
        &[],
        None,
        None,
        JDTLS_MIN_JAVA,
        &[],
        Some(Path::new("/managed/lombok-1.18.48-openidea.3.jar")),
    );
    assert_ne!(data(&previous), data(&fixed), "the new patch must rebuild classes compiled with the previous bundle");
    let before = cfg.clone();
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &[], None, None, JDTLS_MIN_JAVA, &[], Some(jar));
    assert_eq!(cfg, before, "idempotent");

    let mut cfg = jdtls();
    cfg.args.push("--jvm-arg=-javaagent:/own/lombok.jar".into());
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &[], None, None, JDTLS_MIN_JAVA, &[], Some(jar));
    assert!(!cfg.args.contains(&agent), "the user's agent wins");
    let mut own = jdtls();
    own.args.push("--jvm-arg=-javaagent:/own/lombok.jar".into());
    configure_jdtls(&mut own, Path::new("/p"), Path::new("/data"), &[], None, None, JDTLS_MIN_JAVA, &[], None);
    assert_eq!(cfg.args, own.args, "its workspace follows the agent in use");
}

#[test]
fn jdtls_needs_a_new_enough_jdk_to_run() {
    let fixtures = tempfile::tempdir().unwrap();
    let jdtls = || -> LanguageServerConfig { toml::from_str("name = \"jdtls\"\ncommand = \"jdtls\"").unwrap() };
    let old = [test_jdk(fixtures.path(), 17, "/jdk17"), test_jdk(fixtures.path(), 8, "/jdk8")];
    let mut cfg = jdtls();
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &old, None, None, JDTLS_MIN_JAVA, &[], None);
    assert!(!cfg.env.contains_key("JAVA_HOME"));
    let err = cfg.launch_error.unwrap();
    assert!(err.contains("JDK 21 or newer") && err.contains("found JDK 8, 17"), "{err}");
    // The user cannot be sent to JAVA_HOME alone: the language server JDK is a setting.
    assert!(err.contains(SERVER_JDK_SETTING) && !err.contains("point JAVA_HOME at it"), "{err}");

    let mut cfg = jdtls();
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &[], None, None, JDTLS_MIN_JAVA, &[], None);
    assert!(cfg.launch_error.unwrap().contains("no JDK was found"));

    // An explicit JAVA_HOME is the user's call.
    let mut cfg = jdtls();
    cfg.env.insert("JAVA_HOME".into(), "/custom".into());
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &old, None, None, JDTLS_MIN_JAVA, &[], None);
    assert_eq!((cfg.env["JAVA_HOME"].as_str(), cfg.launch_error), ("/custom", None));

    let mixed = [old[0].clone(), test_jdk(fixtures.path(), 21, "/jdk21")];
    assert_eq!(jdtls_runtime(&mixed, 21).unwrap().major, 21);

    // A jdtls whose bundles need 25 doesn't start on 21, and says what it needs.
    let mut cfg = jdtls();
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &mixed, None, None, 25, &[], None);
    let err = cfg.launch_error.unwrap();
    assert!(err.contains("JDK 25 or newer") && err.contains("found JDK 17, 21"), "{err}");
    assert!(err.contains("Download JDK 25"), "offers the download: {err}");
}

#[test]
fn issue_49_jdtls_needs_25_with_8_17_21_installed() {
    let fixtures = tempfile::tempdir().unwrap();
    let jdtls = || -> LanguageServerConfig { toml::from_str("name = \"jdtls\"\ncommand = \"jdtls\"").unwrap() };
    let installed = [
        test_jdk(fixtures.path(), 21, "/jdk21"),
        test_jdk(fixtures.path(), 17, "/jdk17"),
        test_jdk(fixtures.path(), 8, "/jdk8"),
    ];
    let mut cfg = jdtls();
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &installed, None, None, 25, &[], None);
    let err = cfg.launch_error.unwrap();
    assert!(err.starts_with("jdtls needs JDK 25 or newer to run (found JDK 8, 17, 21)"), "{err}");
    assert!(err.contains("Download JDK 25"), "{err}");

    // Once a JDK 25 has been downloaded, Auto runs jdtls on it.
    let temurin = test_jdk(fixtures.path(), 25, "/tools/jdks/temurin-25");
    let downloaded = [installed.as_slice(), std::slice::from_ref(&temurin)].concat();
    let mut cfg = jdtls();
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &downloaded, None, None, 25, &[], None);
    assert_eq!(cfg.launch_error, None);
    assert_eq!(cfg.env["JAVA_HOME"], temurin.home.to_string_lossy());
}

#[test]
fn issue_2227_a_project_java_home_too_old_for_the_server_is_replaced() {
    // A project's JAVA_HOME (JDK 8 for compilation) must not run jdtls when
    // the chosen server_jdk — or any usable JDK — is new enough.
    let fixtures = tempfile::tempdir().unwrap();
    let jdtls = || -> LanguageServerConfig { toml::from_str("name = \"jdtls\"\ncommand = \"jdtls\"").unwrap() };
    let project = test_jdk(fixtures.path(), 8, "/jdk8");
    let server = test_jdk(fixtures.path(), 25, "/jdk25");

    // The chosen server JDK overrides the project's JAVA_HOME.
    let mut cfg = jdtls();
    cfg.env.insert("JAVA_HOME".into(), project.home.to_string_lossy().into_owned());
    configure_jdtls(
        &mut cfg,
        Path::new("/p"),
        Path::new("/data"),
        std::slice::from_ref(&project),
        None,
        Some(&server),
        25,
        &[],
        None,
    );
    assert_eq!(cfg.launch_error, None);
    assert_eq!(cfg.env["JAVA_HOME"], server.home.to_string_lossy());

    // Auto picks any usable installed JDK over the stale JAVA_HOME.
    let mut cfg = jdtls();
    cfg.env.insert("JAVA_HOME".into(), project.home.to_string_lossy().into_owned());
    let installed = [project.clone(), server.clone()];
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &installed, None, None, 25, &[], None);
    assert_eq!(cfg.launch_error, None);
    assert_eq!(cfg.env["JAVA_HOME"], server.home.to_string_lossy());

    // A JAVA_HOME new enough for the server stays.
    let mut cfg = jdtls();
    cfg.env.insert("JAVA_HOME".into(), server.home.to_string_lossy().into_owned());
    configure_jdtls(&mut cfg, Path::new("/p"), Path::new("/data"), &installed, None, None, 25, &[], None);
    assert_eq!(cfg.launch_error, None);
    assert_eq!(cfg.env["JAVA_HOME"], server.home.to_string_lossy());

    // Nothing usable to replace it with: the too-old JAVA_HOME loses to the
    // same missing-runtime error a missing JAVA_HOME gives.
    let mut cfg = jdtls();
    cfg.env.insert("JAVA_HOME".into(), project.home.to_string_lossy().into_owned());
    configure_jdtls(
        &mut cfg,
        Path::new("/p"),
        Path::new("/data"),
        std::slice::from_ref(&project),
        None,
        None,
        25,
        &[],
        None,
    );
    assert!(cfg.launch_error.unwrap().contains("JDK 25 or newer"), "auto must say what to install");
}

#[test]
fn missing_jdk_for_the_project_release() {
    let jdks = [Jdk { major: 17, home: PathBuf::from("/jdk17") }, Jdk { major: 8, home: PathBuf::from("/jdk8") }];
    assert_eq!(missing_jdk_message(&jdks, Some(17)), None);
    assert_eq!(missing_jdk_message(&jdks, Some(11)), None);
    assert_eq!(missing_jdk_message(&jdks, None), None);
    let msg = missing_jdk_message(&jdks, Some(21)).unwrap();
    assert!(msg.contains("needs JDK 21 or newer (found JDK 8, 17)") && msg.contains("Download JDK 21"), "{msg}");
    assert!(missing_jdk_message(&[], Some(8)).unwrap().contains("no JDK was found"));
}

#[test]
fn downloaded_jdks_are_found() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("jdks/temurin-25.0.1");
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::write(home.join("release"), "JAVA_VERSION=\"25.0.1\"\n").unwrap();
    std::fs::write(home.join("bin").join(crate::exe("java")), "").unwrap();
    // macOS bundles: <dir>/Contents/Home
    let bundle = tmp.path().join("jdks/temurin-21.0.5/Contents/Home");
    std::fs::create_dir_all(bundle.join("bin")).unwrap();
    std::fs::write(bundle.join("release"), "JAVA_VERSION=\"21.0.5\"\n").unwrap();
    std::fs::write(bundle.join("bin").join(crate::exe("java")), "").unwrap();
    add_jdk_root(&tmp.path().join("jdks"));
    let found = rescan_jdks();
    let home = dunce::canonicalize(&home).unwrap();
    let bundle = dunce::canonicalize(&bundle).unwrap();
    assert!(found.iter().any(|j| j.home == home && j.major == 25), "{found:?}");
    assert!(found.iter().any(|j| j.home == bundle && j.major == 21), "{found:?}");
    assert!(is_downloaded(&home) && !is_downloaded(Path::new("/elsewhere")));
}

#[test]
fn jdks_beside_the_one_set_up_are_found() {
    let tmp = tempfile::tempdir().unwrap();
    let jdk = |home: &str, version: &str| {
        let home = tmp.path().join(home);
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(home.join("release"), format!("JAVA_VERSION=\"{version}\"\n")).unwrap();
        for tool in ["java", "javac"] {
            std::fs::write(home.join("bin").join(crate::exe(tool)), "").unwrap();
        }
        home
    };
    let versions = |home: PathBuf| {
        let mut found: Vec<u32> = jdk_homes_beside(&[home]).iter().filter_map(|h| Some(jdk_at(h)?.major)).collect();
        found.sort_unstable();
        found.dedup();
        found
    };
    let java_home = jdk("tools/jdk-24.0.2", "24.0.2");
    jdk("tools/jdk1.8.0_491", "1.8.0_491");
    std::fs::create_dir_all(tmp.path().join("tools/maven/bin")).unwrap();
    // The runtime a program brings is no JDK to build with.
    let runtime = jdk("tools/database", "25");
    std::fs::remove_file(runtime.join("bin").join(crate::exe("javac"))).unwrap();
    assert_eq!(versions(java_home), [8, 24]);
    // macOS bundles lie side by side, not their `Contents/Home`.
    let bundle = jdk("bundles/jdk-21.jdk/Contents/Home", "21");
    jdk("bundles/jdk-17.jdk/Contents/Home", "17");
    assert_eq!(versions(bundle), [17, 21]);
    // A home that is no JDK (`JAVA_HOME=/usr`): the folders beside it aren't searched.
    assert!(versions(tmp.path().join("tools/maven")).is_empty());
}

#[test]
fn jdks_added_by_hand_are_listed_until_removed() {
    let tmp = tempfile::tempdir().unwrap();
    // A macOS bundle picked as its folder: listed by its `Contents/Home`.
    let bundle = tmp.path().join("odd place/my-jdk.jdk");
    let home = bundle.join("Contents/Home");
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::write(home.join("release"), "JAVA_VERSION=\"17.0.9\"\nIMPLEMENTOR=\"Acme\"\n").unwrap();
    std::fs::write(home.join("bin").join(crate::exe("java")), "").unwrap();
    let home = dunce::canonicalize(&home).unwrap();
    set_added_jdks([bundle.clone()]);
    assert!(installed_jdks().iter().any(|j| j.home == home && j.major == 17));
    assert!(is_added(&home));
    let sdk = crate::jdk_sdk(&jdk_at(&bundle).unwrap());
    assert_eq!((sdk.name.as_str(), sdk.source.as_str()), ("Acme 17.0.9", "added"));
    set_added_jdks(Vec::new());
    assert!(!installed_jdks().iter().any(|j| j.home == home));
    assert!(!is_added(&home));
}

#[test]
fn jdtls_runs_on_the_chosen_server_jdk() {
    let fixtures = tempfile::tempdir().unwrap();
    let jdtls = || -> LanguageServerConfig { toml::from_str("name = \"jdtls\"\ncommand = \"jdtls\"").unwrap() };
    let jdk = |major: u32, home: &str| test_jdk(fixtures.path(), major, home);
    let installed = [jdk(25, "/jdk25"), jdk(21, "/jdk21"), jdk(17, "/jdk17")];
    let project = jdk(17, "/jdk17");
    let run = |server: Option<&Jdk>, min_java: u32| {
        let mut cfg = jdtls();
        configure_jdtls(
            &mut cfg,
            Path::new("/p"),
            Path::new("/data"),
            &installed,
            Some(&project),
            server,
            min_java,
            &[],
            None,
        );
        cfg
    };

    // Project on JDK 17, server on the chosen 21: each keeps its own JDK.
    let cfg = run(Some(&jdk(21, "/jdk21")), JDTLS_MIN_JAVA);
    assert_eq!(
        (cfg.env["JAVA_HOME"].clone(), cfg.launch_error),
        (jdk(21, "/jdk21").home.to_string_lossy().into_owned(), None)
    );
    let opts = serde_json::to_value(cfg.initialization_options.unwrap()).unwrap();
    let rt = &opts["settings"]["java"]["configuration"]["runtimes"];
    assert_eq!(rt[0], json!({ "name": "JavaSE-17", "path": project.home, "default": true }), "still compiles on 17");

    // Not set: the first installed JDK new enough, as before.
    assert_eq!(run(None, JDTLS_MIN_JAVA).env["JAVA_HOME"], jdk(25, "/jdk25").home.to_string_lossy());

    // A chosen JDK outside the scanned locations.
    let own = jdk(25, "/opt/own-jdk");
    let cfg = run(Some(&own), 25);
    assert_eq!(cfg.env["JAVA_HOME"], own.home.to_string_lossy());

    // Too old for this jdtls: the user's choice is not overridden, it is explained.
    let old = jdk(21, "/jdk21");
    let cfg = run(Some(&old), 25);
    assert!(!cfg.env.contains_key("JAVA_HOME"));
    let err = cfg.launch_error.unwrap();
    // The message embeds jdk.home as written to disk, so match that instead of the
    // "/jdk21" literal: its separators are platform-native since test_jdk
    // materializes real directories.
    assert!(err.contains(old.home.to_string_lossy().as_ref()) && err.contains("JDK 25 or newer"), "{err}");
    assert!(err.contains(SERVER_JDK_SETTING), "both messages point at the same setting: {err}");
}

#[test]
fn bundle_manifests_give_the_java_jdtls_needs() {
    let ee = |m: &str| manifest_min_java(m);
    assert_eq!(ee("Bundle-RequiredExecutionEnvironment: JavaSE-25\n"), Some(25));
    assert_eq!(ee("Bundle-RequiredExecutionEnvironment: JavaSE-17, JavaSE-1.8\n"), Some(8));
    // The capability wins, also when folded over continuation lines.
    let folded = "Require-Capability: osgi.service;filter:=\"(x=1)\",osgi.ee;filter:=\"(&(osgi.ee=Ja\r\n \
                      vaSE)(version=21))\"\r\nBundle-RequiredExecutionEnvironment: JavaSE-17\r\n";
    assert_eq!(ee(folded), Some(21));
    assert_eq!(ee("Bundle-Name: x\n"), None);

    let home = tempfile::tempdir().unwrap();
    let plugins = home.path().join("plugins");
    std::fs::create_dir(&plugins).unwrap();
    let jar = |name: &str, manifest: &str| {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(plugins.join(name)).unwrap());
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("META-INF/MANIFEST.MF", opts).unwrap();
        std::io::Write::write_all(&mut zip, manifest.as_bytes()).unwrap();
        zip.finish().unwrap();
    };
    jar(
        "org.eclipse.jdt.ls.core_1.63.0.jar",
        "Require-Capability: osgi.ee;filter:=\"(&(osgi.ee=JavaSE)(version=21))\"\n",
    );
    jar("org.eclipse.core.filesystem_1.12.0.jar", "Bundle-RequiredExecutionEnvironment: JavaSE-25\n");
    jar("plain.jar", "Manifest-Version: 1.0\n");
    std::fs::write(plugins.join("notes.txt"), "not a jar").unwrap();
    assert_eq!(bundles_min_java(home.path()), Some(25));
    assert_eq!(bundles_min_java(&home.path().join("missing")), None);
}

#[test]
fn picks_the_jdk_matching_the_project() {
    let jdks = [
        Jdk { major: 25, home: PathBuf::from("/jdk25") },
        Jdk { major: 21, home: PathBuf::from("/jdk21") },
        Jdk { major: 17, home: PathBuf::from("/jdk17") },
    ];
    assert_eq!(pick_jdk(&jdks, Some(21)).unwrap().major, 21);
    assert_eq!(pick_jdk(&jdks, Some(19)).unwrap().major, 21, "oldest newer one");
    assert_eq!(pick_jdk(&jdks, Some(26)).unwrap().major, 25, "newest as last resort");
    assert_eq!(pick_jdk(&jdks, None).unwrap().major, 25);
    assert!(pick_jdk(&[], Some(21)).is_none());
    assert_eq!(java_executable(Path::new("/jdk21")), Path::new("/jdk21/bin").join(crate::exe("java")));
}

#[test]
fn project_java_version_inherits_from_the_parent_build() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("pom.xml"),
        "<project><artifactId>shop-parent</artifactId><properties><maven.compiler.source>17</maven.compiler.source></properties></project>",
    )
    .unwrap();
    let module = root.join("shop-web");
    std::fs::create_dir(&module).unwrap();
    std::fs::write(
        module.join("pom.xml"),
        "<project><parent><artifactId>shop-parent</artifactId></parent><artifactId>shop-web</artifactId></project>",
    )
    .unwrap();
    assert_eq!(project_java_version(&module), Some(17));

    // A parent from elsewhere (spring-boot-starter-parent) is not the pom one folder up.
    std::fs::write(
        module.join("pom.xml"),
        "<project><parent><artifactId>spring-boot-starter-parent</artifactId></parent></project>",
    )
    .unwrap();
    assert_eq!(project_java_version(&module), None);

    // Nor when the pom above has that same parent itself, or the module asks for the repository's.
    let above = std::fs::read_to_string(root.join("pom.xml")).unwrap();
    std::fs::write(
        root.join("pom.xml"),
        above.replacen("<project>", "<project><parent><artifactId>spring-boot-starter-parent</artifactId></parent>", 1),
    )
    .unwrap();
    assert_eq!(project_java_version(&module), None);
    std::fs::write(
        module.join("pom.xml"),
        "<project><parent><artifactId>shop-parent</artifactId><relativePath/></parent></project>",
    )
    .unwrap();
    assert_eq!(project_java_version(&module), None);

    // `relativePath` says where the parent is; poms naming each other end the search.
    let nested = root.join("services/api");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(
        nested.join("pom.xml"),
        "<project><parent><artifactId>shop-parent</artifactId><relativePath>../../pom.xml</relativePath></parent></project>",
    )
    .unwrap();
    assert_eq!(project_java_version(&nested), Some(17));
    let (a, b) = (root.join("a"), root.join("b"));
    for (dir, id, parent) in [(&a, "a", "b"), (&b, "b", "a")] {
        std::fs::create_dir(dir).unwrap();
        std::fs::write(
            dir.join("pom.xml"),
            format!("<project><parent><artifactId>{parent}</artifactId><relativePath>../{parent}</relativePath></parent><artifactId>{id}</artifactId></project>"),
        )
        .unwrap();
    }
    assert_eq!(project_java_version(&a), None);

    // A module that sets its own version keeps it.
    std::fs::write(
        module.join("pom.xml"),
        "<project><parent><artifactId>shop-parent</artifactId></parent><properties><java.version>21</java.version></properties></project>",
    )
    .unwrap();
    assert_eq!(project_java_version(&module), Some(21));

    // A Gradle subproject takes the toolchain of the build above it.
    let gradle = tmp.path().join("gradle");
    let app = gradle.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(gradle.join("settings.gradle.kts"), "include(\"app\")").unwrap();
    std::fs::write(
        gradle.join("build.gradle.kts"),
        "java { toolchain { languageVersion = JavaLanguageVersion.of(21) } }",
    )
    .unwrap();
    std::fs::write(app.join("build.gradle.kts"), "plugins { java }").unwrap();
    assert_eq!(project_java_version(&app), Some(21));
}

#[test]
fn project_java_version_reads_the_named_parent_pom() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let module = root.join("app");
    std::fs::create_dir(&module).unwrap();
    std::fs::write(
        module.join("pom.xml"),
        "<project><parent><artifactId>base</artifactId><relativePath>../parent.xml</relativePath></parent></project>",
    )
    .unwrap();
    std::fs::write(
        root.join("parent.xml"),
        "<project><artifactId>base</artifactId><properties><java.version>17</java.version></properties></project>",
    )
    .unwrap();
    std::fs::write(root.join("pom.xml"), "<project><properties><java.version>8</java.version></properties></project>")
        .unwrap();
    assert_eq!(project_java_version(&module), Some(17));
}

#[test]
fn project_java_version_ignores_commented_out_pom_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let module = tmp.path().join("app");
    std::fs::create_dir(&module).unwrap();
    let pom = module.join("pom.xml");
    std::fs::write(
        &pom,
        "<project><!-- <release>8</release> -->
              <properties><maven.compiler.release>21</maven.compiler.release></properties></project>",
    )
    .unwrap();
    assert_eq!(project_java_version(&module), Some(21));

    std::fs::write(
        tmp.path().join("pom.xml"),
        "<project><!-- <artifactId>old</artifactId> --><artifactId>base</artifactId>
              <properties><java.version>17</java.version></properties></project>",
    )
    .unwrap();
    std::fs::write(
        &pom,
        "<project><parent><artifactId>base</artifactId><!-- <relativePath/> --></parent>
              <artifactId>app</artifactId></project>",
    )
    .unwrap();
    assert_eq!(project_java_version(&module), Some(17));
}

#[test]
fn project_java_versions() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    assert_eq!(project_java_version(dir), None);
    std::fs::write(dir.join("pom.xml"), "<properties>\n<java.version>21</java.version>\n</properties>").unwrap();
    assert_eq!(project_java_version(dir), Some(21));
    std::fs::write(dir.join("pom.xml"), "<maven.compiler.source>1.8</maven.compiler.source>").unwrap();
    assert_eq!(project_java_version(dir), Some(8));
    // The compiler plugin's level, then `maven.compiler.*`; `java.version` reaches the compiler
    // only through a parent such as spring-boot-starter-parent.
    let compiler = "<plugin><artifactId>maven-compiler-plugin</artifactId><configuration><release>21</release></configuration></plugin>";
    for (pom, version) in [
        (
            format!(
                "<properties><java.version>17</java.version></properties><build><plugins>{compiler}</plugins></build>"
            ),
            21,
        ),
        ("<java.version>17</java.version><maven.compiler.release>21</maven.compiler.release>".to_owned(), 21),
        ("<java.version>17</java.version><maven.compiler.source>11</maven.compiler.source>".to_owned(), 11),
    ] {
        std::fs::write(dir.join("pom.xml"), &pom).unwrap();
        assert_eq!(project_java_version(dir), Some(version), "{pom}");
    }
    std::fs::remove_file(dir.join("pom.xml")).unwrap();
    std::fs::write(
        dir.join("build.gradle.kts"),
        "java {\n  toolchain {\n    languageVersion = JavaLanguageVersion.of(17)\n  }\n}",
    )
    .unwrap();
    assert_eq!(project_java_version(dir), Some(17));
    std::fs::write(dir.join("build.gradle.kts"), "java { sourceCompatibility = JavaVersion.VERSION_11 }").unwrap();
    assert_eq!(project_java_version(dir), Some(11));
    std::fs::write(dir.join("build.gradle.kts"), "sourceCompatibility = '1.8'").unwrap();
    assert_eq!(project_java_version(dir), Some(8));
    for (script, version) in [
        ("kotlin { jvmToolchain(21) }", Some(21)),
        ("kotlin { jvmToolchain(17) }", Some(17)),
        ("kotlin { jvmToolchain(projectVersion) }", None),
    ] {
        std::fs::write(dir.join("build.gradle.kts"), script).unwrap();
        assert_eq!(project_java_version(dir), version);
    }
}

#[test]
fn project_java_version_ignores_commented_out_gradle_settings() {
    for (file, script, version) in [
        ("build.gradle", "// sourceCompatibility = 8\nsourceCompatibility = '17'", Some(17)),
        (
            "build.gradle.kts",
            "/* java { toolchain { languageVersion.set(JavaLanguageVersion.of(11)) } } */\nkotlin { jvmToolchain(21) }",
            Some(21),
        ),
        ("build.gradle.kts", "// kotlin { jvmToolchain(17) }", None),
        ("build.gradle", "def url = 'https://example.org'; targetCompatibility = '1.8'", Some(8)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(file), script).unwrap();
        assert_eq!(project_java_version(dir.path()), version, "{script}");
    }
}

#[test]
fn java_version_after_a_gradle_property_read() {
    let dir = tempfile::tempdir().unwrap();
    let script = "val previous = java.sourceCompatibility\njava { sourceCompatibility = JavaVersion.VERSION_17 }";
    std::fs::write(dir.path().join("build.gradle.kts"), script).unwrap();
    assert_eq!(project_java_version(dir.path()), Some(17));
}

#[test]
fn project_java_version_stops_at_gradle_statement_boundaries() {
    for (file, script, version) in [
        ("build.gradle", "java { sourceCompatibility = JavaVersion.VERSION_11; }", 11),
        ("build.gradle", "java { targetCompatibility = '1.8'}", 8),
        ("build.gradle", "java { sourceCompatibility =\n    JavaVersion.VERSION_17\n}", 17),
        ("build.gradle.kts", "java { targetCompatibility =\r\n    JavaVersion.VERSION_1_8\r\n}", 8),
        ("build.gradle.kts", "java { sourceCompatibility = JavaVersion.VERSION_17}", 17),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(file), script).unwrap();
        assert_eq!(project_java_version(dir.path()), Some(version), "{script}");
    }
}
