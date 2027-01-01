//! The modules `go list` names.

use super::*;

pub(crate) fn go_groups(root: &Path, project: &Path, s: &Settings, cancel: &CancellationToken) -> Vec<LibraryGroup> {
    let Some(mut files) = manifests(root, GO_MANIFESTS) else { return Vec::new() };
    if !root.join("go.mod").is_file() && !root.join("go.work").is_file() {
        return Vec::new();
    }
    if let Ok(work) = std::fs::read_to_string(root.join("go.work")) {
        for module in ide_core::go::work_modules(&work) {
            files.extend([root.join(&module).join("go.mod"), root.join(&module).join("go.sum")]);
        }
    }
    files.extend([root.join("go.work.sum"), root.join("vendor/modules.txt")]);
    let g = &s.languages.go;
    cached_cancellable(root, "go", serde_json::to_string(g).unwrap_or_default(), &files, cancel, || {
        let goroot = crate::apply::goroot(root, s);
        let Some(go) = tool(goroot.as_ref().map(|r| r.join("bin")), "go") else { return Vec::new() };
        let goroot_s = goroot.as_ref().map(|p| p.to_string_lossy().into_owned());
        let gopath = crate::apply::setting_path(root, &g.gopath).map(|p| p.to_string_lossy().into_owned());
        let module_env = crate::go::module_environment(root, &g.modules);
        let mut env: Vec<(&str, &str)> = module_env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        // Let Go select the same toolchain as gopls, without fetching modules or toolchains.
        // GONOPROXY would otherwise allow direct downloads even with GOPROXY=off.
        env.extend([("GOPROXY", "off"), ("GONOPROXY", "none")]);
        env.extend(goroot_s.as_deref().map(|v| ("GOROOT", v)));
        env.extend(gopath.as_deref().map(|v| ("GOPATH", v)));
        let mut out = Vec::new();
        let args = &["env", "GOROOT", "GOVERSION"];
        let vars = match query_in_cancellable_outcome(&go, args, root, &env, QUERY_TIMEOUT, cancel) {
            QueryOutcome::Ok(vars) => Some(vars),
            QueryOutcome::Failed => {
                // The requested toolchain may not be cached yet. Still show the bundled SDK.
                env.push(("GOTOOLCHAIN", "local"));
                query_in_cancellable(&go, args, root, &env, QUERY_TIMEOUT, cancel)
            }
            QueryOutcome::TimedOut | QueryOutcome::Cancelled => None,
        };
        if let Some(vars) = vars {
            let mut lines = vars.lines().map(str::trim);
            let (dir, version) = (lines.next().unwrap_or_default(), lines.next().unwrap_or_default());
            let name = match version.strip_prefix("go") {
                Some(v) if !v.is_empty() => format!("Go SDK {v}"),
                _ => "Go SDK".into(),
            };
            if !dir.is_empty() {
                out.extend(group(name, "go", library_roots(vec![Path::new(dir).join("src")])));
            }
        }
        let flags = module_env.get("GOFLAGS").map(String::as_str).unwrap_or("");
        let vendor = root.join("vendor");
        let use_vendor = vendor.is_dir()
            && (flags.split_whitespace().any(|f| f == "-mod=vendor")
                || (g.modules.auto_vendor && !flags.split_whitespace().any(|f| f.starts_with("-mod="))));
        if use_vendor {
            if let Ok(text) = std::fs::read_to_string(vendor.join("modules.txt")) {
                let modules = vendor_roots(&vendor, &text);
                out.extend(group("Go Modules", "goModules", named_roots(modules)));
            }
        } else if let Some(text) =
            query_in_cancellable(&go, &["list", "-m", "-e", "-json", "all"], root, &env, GRAPH_TIMEOUT, cancel)
        {
            out.extend(group("Go Modules", "goModules", named_roots(parse_go_modules(&text, project))));
        }
        out
    })
}

fn vendor_roots(vendor: &Path, text: &str) -> Vec<(String, PathBuf)> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .filter_map(|line| {
            let module = line.strip_prefix("# ")?.split_whitespace().next()?;
            if module == "=>" || !seen.insert(module) {
                return None;
            }
            let path = vendor.join(module);
            path.is_dir().then(|| (module.to_string(), path))
        })
        .collect()
}

/// `(path@version, dir)` of the modules that are libraries: everything whose source is
/// outside the opened project. Source inside it is the user's own code — the target of a
/// `replace`, say — and stays editable; a `vendor` copy is the exception, checked in and
/// kept read-only.
pub(crate) fn parse_go_modules(text: &str, project: &Path) -> Vec<(String, PathBuf)> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Module {
        path: String,
        version: Option<String>,
        dir: Option<PathBuf>,
        #[serde(default)]
        main: bool,
    }
    serde_json::Deserializer::from_str(text)
        .into_iter::<Module>()
        .map_while(Result::ok)
        .filter(|m| !m.main)
        // A module whose source sits in the project is the user's own code, not a library.
        .filter(|m| m.dir.as_deref().is_none_or(|dir| !is_project_source(project, dir)))
        .filter_map(|m| {
            let name = match &m.version {
                Some(v) => format!("{}@{v}", m.path),
                None => m.path.clone(),
            };
            Some((name, m.dir?))
        })
        .collect()
}

#[cfg(test)]
mod go_cache_tests {
    use super::*;

    #[test]
    fn a_declared_types_node_is_node_js_core_only() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("package.json"), r#"{"devDependencies":{"@types/node":"^22","vitest":"^2"}}"#)
            .unwrap();
        for dep in ["@types/node", "vitest"] {
            std::fs::create_dir_all(root.join("node_modules").join(dep)).unwrap();
        }
        let groups: Vec<_> = node_libraries(root, None)
            .into_iter()
            .map(|g| (g.kind, g.roots.into_iter().map(|r| r.name).collect::<Vec<_>>()))
            .collect();
        assert_eq!(
            groups,
            [
                ("nodeCore".to_owned(), vec!["@types/node".to_owned()]),
                ("nodeModules".to_owned(), vec!["vitest".to_owned()])
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn go_libraries_follow_the_selected_toolchain_offline_and_fall_back_to_local() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for dir in ["sdk/bin", "sdk/src", "cached/src", "vendor/example.com/lib"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("go.mod"), "module example.com/app\ngo 1.27.5\n").unwrap();
        let go = root.join("sdk/bin/go");
        std::fs::write(
            &go,
            r#"#!/bin/sh
[ "$GOPROXY" = off ] || exit 1
case "$1" in
  env)
    if [ "$GOTOOLCHAIN" = local ]; then
      echo "$GOROOT"
      echo go1.26.4
    elif [ -d "$GOROOT/../cached" ]; then
      echo "${GOROOT%/*}/cached"
      echo go1.27.5
    else
      exit 1
    fi ;;
  list)
    [ "$GOTOOLCHAIN" = auto ] && [ "$GONOPROXY" = none ] || exit 1
    echo "{\"Path\":\"example.com/lib\",\"Dir\":\"${GOROOT%/*}/vendor/example.com/lib\"}" ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(go, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut settings = Settings::default();
        let g = &mut settings.languages.go;
        g.goroot = "sdk".into();
        g.modules.auto_vendor = false;
        g.modules.env.insert("GOPROXY".into(), "direct".into());
        g.modules.env.insert("GONOPROXY".into(), "*".into());
        g.modules.env.insert("GOTOOLCHAIN".into(), "auto".into());
        let detect = |settings: &Settings| go_groups(root, root, settings, &CancellationToken::new());
        let groups = detect(&settings);
        assert_eq!(groups[0].name, "Go SDK 1.27.5");
        assert_eq!(groups[0].roots[0].path, root.join("cached/src"));
        assert_eq!(groups[1].kind, "goModules");

        settings.languages.go.modules.env.insert("GOTOOLCHAIN".into(), "local".into());
        assert_eq!(detect(&settings)[0].name, "Go SDK 1.26.4");
        std::fs::remove_dir_all(root.join("cached")).unwrap();
        settings.languages.go.modules.env.insert("GOTOOLCHAIN".into(), "auto".into());
        assert_eq!(detect(&settings)[0].roots[0].path, root.join("sdk/src"));
    }

    #[test]
    fn go_libraries_follow_deep_modules_and_respect_workspace_membership() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let api = root.join("services/team/notes/api");
        let shared = root.join("shared");
        for dir in [&shared, &api, &root.join("vendor/example.com/lib")] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("go.mod"), "module example.com/test\n").unwrap();
        }
        let roots = || library_project_roots(root, &|_| false, &[], &CancellationToken::new());
        assert_eq!(roots(), [root.to_path_buf(), api.clone(), shared]);
        std::fs::write(root.join("go.work"), "go 1.22\nuse ./services/team/notes/api\n").unwrap();
        assert_eq!(roots(), [root.to_path_buf(), api]);
    }

    #[test]
    fn library_discovery_includes_declared_workspace_members_beyond_the_search_depth() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("package.json"), r#"{"workspaces":["nested/very/deep/packages/*"]}"#).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers=['nested/very/deep/crates/*']\n").unwrap();
        std::fs::write(root.join("go.work"), "go 1.22\nuse ./nested/very/deep/go\n").unwrap();
        for (dir, marker) in [("packages/web", "package.json"), ("crates/api", "Cargo.toml"), ("go", "go.mod")] {
            let member = root.join("nested/very/deep").join(dir);
            std::fs::create_dir_all(&member).unwrap();
            std::fs::write(member.join(marker), "").unwrap();
        }
        let roots = library_project_roots(root, &|_| false, &[], &CancellationToken::new());
        for member in ["packages/web", "crates/api", "go"] {
            assert!(roots.contains(&root.join("nested/very/deep").join(member)), "{member}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn cancelled_sdk_queries_do_not_poison_the_next_refresh() {
        use std::time::Instant;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname='app'\nversion='0.1.0'\n").unwrap();
        let bin = root.join("tools");
        std::fs::create_dir(&bin).unwrap();
        let library = root.join("stdlib");
        std::fs::create_dir(&library).unwrap();
        let started = root.join("rustc-started");
        for (name, script) in [
            ("rustc", format!("#!/bin/sh\ntouch '{}'\nexec sleep 60\n", started.display())),
            ("cargo", "#!/bin/sh\nexit 1\n".into()),
        ] {
            let path = bin.join(name);
            std::fs::write(&path, script).unwrap();
            ide_core::script::make_executable(&path);
        }
        let mut settings = Settings::default();
        settings.languages.rust.toolchain = "tools".into();
        settings.languages.rust.stdlib = "stdlib".into();
        let cancel = CancellationToken::new();
        std::thread::scope(|scope| {
            let task = scope.spawn(|| project_libraries_stream(root, &settings, &[], &|_| false, &cancel, &|_| {}));
            let deadline = Instant::now() + Duration::from_secs(5);
            while !started.is_file() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            cancel.cancel();
            task.join().unwrap();
            assert!(started.is_file());
        });
        std::fs::write(bin.join("rustc"), "#!/bin/sh\necho 'rustc 1.2.3'\n").unwrap();
        let groups = project_libraries(root, &settings, &[]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "Rust 1.2.3");
        assert_eq!(groups[0].roots[0].path, library);
    }

    #[test]
    fn libraries_keep_downloaded_crates_when_an_offline_graph_is_incomplete() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        let home = tmp.path().join("cargo");
        std::fs::create_dir_all(&root).unwrap();
        let serde = home.join("registry/src/index.crates.io-test/serde-1.0.200");
        std::fs::create_dir_all(&serde).unwrap();
        std::fs::write(serde.join("Cargo.toml"), "").unwrap();
        std::fs::write(
            root.join("Cargo.lock"),
            r#"
            version = 4
            [[package]]
            name = "serde"
            version = "1.0.200"
            source = "registry+https://github.com/rust-lang/crates.io-index"
            [[package]]
            name = "not-downloaded"
            version = "9.0.0"
            source = "registry+https://github.com/rust-lang/crates.io-index"
        "#,
        )
        .unwrap();
        assert_eq!(cargo_lock_roots(&root, &home), [("serde 1.0.200".into(), serde)]);
    }

    #[cfg(unix)]
    #[test]
    fn failed_cargo_queries_are_retried_without_manifest_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers=['members/*']\n").unwrap();
        let member = root.join("members/app");
        std::fs::create_dir_all(&member).unwrap();
        std::fs::write(member.join("Cargo.toml"), "[package]\nname='app'\nversion='0.1.0'\n").unwrap();
        let bin = root.join("tools");
        std::fs::create_dir(&bin).unwrap();
        for name in ["cargo", "rustc"] {
            let path = bin.join(name);
            std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
            ide_core::script::make_executable(&path);
        }
        let mut settings = Settings::default();
        settings.languages.rust.toolchain = "tools".into();
        assert!(project_libraries(root, &settings, &[]).is_empty());
        // Outside the project: a path dependency inside it is the project's own code.
        let external = tempfile::tempdir().unwrap();
        let source = external.path().join("local");
        std::fs::create_dir(&source).unwrap();
        let json = serde_json::json!({"packages": [{"id":"dep", "name":"dep", "version":"1.0.0", "source":null,
            "manifest_path":source.join("Cargo.toml")}], "workspace_members":[]});
        let calls = root.join("metadata-calls");
        std::fs::write(bin.join("cargo"), format!("#!/bin/sh\nif [ \"$1\" = locate-project ]; then echo '{}'; exit; fi\necho called >> '{}'\ncat <<'JSON'\n{json}\nJSON\n", root.join("Cargo.toml").display(), calls.display())).unwrap();
        let groups = project_libraries(root, &settings, &[]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].kind, "cargo");
        assert_eq!(groups[0].roots[0].path, source);
        assert_eq!(std::fs::read_to_string(calls).unwrap().lines().count(), 1);

        // The manifest now names a crate that isn't downloaded: the offline graph fails, the last one stays.
        std::fs::write(
            bin.join("cargo"),
            format!(
                "#!/bin/sh\nif [ \"$1\" = locate-project ]; then echo '{}'; exit; fi\nexit 101\n",
                root.join("Cargo.toml").display()
            ),
        )
        .unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers=['members/*']\n# edited\n").unwrap();
        let groups = project_libraries(root, &settings, &[]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].roots[0].path, source);
    }

    #[cfg(unix)]
    #[test]
    fn cargo_metadata_writes_no_lock_file_for_a_crate_outside_the_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers=['app']\nexclude=['vendored']\n").unwrap();
        for name in ["app", "vendored"] {
            std::fs::create_dir(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("Cargo.toml"), format!("[package]\nname='{name}'\nversion='0.1.0'\n"))
                .unwrap();
        }
        let bin = root.join("tools");
        std::fs::create_dir(&bin).unwrap();
        let calls = root.join("metadata-calls");
        // Like cargo: an excluded crate is its own workspace.
        let cargo = format!(
            "#!/bin/sh\nif [ \"$1\" = locate-project ]; then case \"$(pwd -P)\" in */vendored) echo \"$(pwd -P)/Cargo.toml\";; *) echo '{}';; esac; exit; fi\necho \"$(pwd -P) $*\" >> '{}'\nexit 1\n",
            root.join("Cargo.toml").display(),
            calls.display()
        );
        for (name, script) in [("cargo", cargo.as_str()), ("rustc", "#!/bin/sh\nexit 1\n")] {
            std::fs::write(bin.join(name), script).unwrap();
            ide_core::script::make_executable(&bin.join(name));
        }
        let mut settings = Settings::default();
        settings.languages.rust.toolchain = "tools".into();
        let metadata = |dir: &Path| {
            let prefix = format!("{} metadata ", dir.display());
            let calls = std::fs::read_to_string(&calls).unwrap();
            calls.lines().rev().find_map(|l| l.strip_prefix(&prefix).map(str::to_owned))
        };

        project_libraries(&root, &settings, &[]);
        // The project's own workspace resolves as before, writing its Cargo.lock if it has none.
        assert_eq!(metadata(&root).as_deref(), Some("--format-version 1 --offline"));
        assert_eq!(metadata(&root.join("vendored")).as_deref(), Some("--format-version 1 --offline --locked"));

        // A crate with its own Cargo.lock keeps resolving with it.
        std::fs::write(root.join("vendored/Cargo.lock"), "version = 4\n").unwrap();
        project_libraries(&root, &settings, &[]);
        assert_eq!(metadata(&root.join("vendored")).as_deref(), Some("--format-version 1 --offline"));
    }

    #[cfg(unix)]
    #[test]
    fn libraries_publish_node_and_maven_while_cargo_is_running_and_cancel_it() {
        use std::sync::mpsc;
        use std::time::Instant;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname='app'\nversion='0.1.0'\n").unwrap();
        std::fs::write(root.join("package.json"), r#"{"dependencies":{"dep":"1"}}"#).unwrap();
        std::fs::create_dir_all(root.join("node_modules/dep")).unwrap();
        let bin = root.join("tools");
        std::fs::create_dir(&bin).unwrap();
        let started = root.join("cargo-started");
        for (name, script) in [
            ("rustc", "#!/bin/sh\nexit 1\n".to_owned()),
            (
                "cargo",
                format!(
                    "#!/bin/sh\nif [ \"$1\" = locate-project ]; then echo '{}'; exit; fi\ntouch '{}'\nexec sleep 60\n",
                    root.join("Cargo.toml").display(),
                    started.display()
                ),
            ),
        ] {
            let path = bin.join(name);
            std::fs::write(&path, script).unwrap();
            ide_core::script::make_executable(&path);
        }
        let mut settings = Settings::default();
        settings.languages.rust.toolchain = "tools".into();
        settings.languages.java.maven.local_repository = root.join("m2").to_string_lossy().into_owned();
        let jar = root.join("m2/g/a/1/a-1.jar");
        std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
        std::fs::write(jar, "").unwrap();
        let deps = [BuildDependency { gradle: false, group: "g".into(), artifact: "a".into(), version: "1".into() }];
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let task = scope.spawn(|| {
                project_libraries_stream(root, &settings, &deps, &|_| false, &cancel, &|g| {
                    tx.send(g).unwrap();
                })
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut kinds = Vec::new();
            while Instant::now() < deadline
                && !(kinds.contains(&"nodeModules".to_owned())
                    && kinds.contains(&"maven".to_owned())
                    && started.is_file())
            {
                if let Ok(groups) = rx.recv_timeout(Duration::from_millis(20)) {
                    kinds.extend(groups.into_iter().map(|g| g.kind));
                }
            }
            cancel.cancel();
            task.join().unwrap();
            assert!(started.is_file(), "cargo query should have started");
            assert!(kinds.contains(&"nodeModules".to_owned()));
            assert!(kinds.contains(&"maven".to_owned()));
            assert!(Instant::now() < deadline, "cancellation should stop the graph query promptly");
        });
    }

    #[test]
    fn finds_published_version_catalogs_in_the_gradle_cache_and_maven_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut s = Settings::default();
        s.languages.java.gradle.user_home = root.join("gradle").to_string_lossy().into_owned();
        s.languages.java.maven.local_repository = root.join("m2").to_string_lossy().into_owned();
        let cached = root.join("gradle/caches/modules-2/files-2.1/com.acme/catalog/1.2/abc123/catalog-1.2.toml");
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::write(&cached, "[libraries]").unwrap();
        assert_eq!(published_version_catalog(root, &s, "com.acme:catalog:1.2"), Some(cached));
        let local = root.join("m2/com/acme/other/2.0/other-2.0.toml");
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, "[libraries]").unwrap();
        assert_eq!(published_version_catalog(root, &s, " com.acme:other:2.0 "), Some(local));
        for missing in ["com.acme:catalog:9", "com.acme:catalog", "a:b:c:d", "../x:y:z"] {
            assert_eq!(published_version_catalog(root, &s, missing), None, "{missing}");
        }
    }

    #[test]
    fn dependency_jars_come_from_the_configured_gradle_home() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut s = Settings::default();
        s.languages.java.gradle.user_home = root.join("gradle").to_string_lossy().into_owned();
        // Only in the home Gradle runs with, not in `$GRADLE_USER_HOME` / `~/.gradle`.
        let jar = root.join("gradle/caches/modules-2/files-2.1/com.acme/lib/1.0/abc123/lib-1.0.jar");
        std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
        std::fs::write(&jar, b"jar").unwrap();

        let deps =
            [BuildDependency { gradle: true, group: "com.acme".into(), artifact: "lib".into(), version: "1.0".into() }];
        let groups = dependency_groups(root, &s, &deps);
        assert_eq!(groups.len(), 1, "{groups:?}");
        assert_eq!(groups[0].name, "Gradle: com.acme:lib:1.0");
        assert_eq!(groups[0].roots[0].name, "lib-1.0.jar");
    }

    #[test]
    fn a_dependency_jar_downloaded_after_the_listing_shows_up() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("build.gradle"), "").unwrap();
        let mut s = Settings::default();
        s.languages.java.gradle.user_home = root.join("gradle").to_string_lossy().into_owned();
        s.languages.java.maven.local_repository = root.join("m2").to_string_lossy().into_owned();
        let write = |path: PathBuf| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"x").unwrap();
            path
        };
        let gradle_jar =
            |artifact: &str, hash: &str| {
                write(root.join(format!(
                    "gradle/caches/modules-2/files-2.1/com.acme/{artifact}/1.0/{hash}/{artifact}-1.0.jar"
                )))
            };
        let dep = |gradle: bool, group: &str, artifact: &str| BuildDependency {
            gradle,
            group: group.into(),
            artifact: artifact.into(),
            version: "1.0".into(),
        };
        let deps = [
            dep(true, "com.acme", "lib"),
            dep(true, "com.acme", "added"),
            dep(false, "com.acme", "pomonly"),
            // Never resolvable: it must not keep the listing from being cached.
            dep(true, "..", "bad"),
        ];
        let lib = gradle_jar("lib", "a1");
        // Gradle has the pom of `added`, not its jar yet; Maven only the pom of `pomonly`.
        write(root.join("gradle/caches/modules-2/files-2.1/com.acme/added/1.0/b2/added-1.0.pom"));
        // Gradle can create the jar's hash directory before publishing the jar into it.
        std::fs::create_dir_all(root.join("gradle/caches/modules-2/files-2.1/com.acme/added/1.0/c3")).unwrap();
        write(root.join("m2/com/acme/pomonly/1.0/pomonly-1.0.pom"));
        let names = || dependency_groups(root, &s, &deps).into_iter().map(|g| g.name).collect::<Vec<_>>();
        assert_eq!(names(), ["Gradle: com.acme:lib:1.0"]);
        // Cached despite the missing jars: a change no stamp covers doesn't show.
        std::fs::remove_file(&lib).unwrap();
        assert_eq!(names(), ["Gradle: com.acme:lib:1.0"]);
        assert_eq!(names(), ["Gradle: com.acme:lib:1.0"]);
        // A sync downloads the jar of a dependency just added to a subproject's build script:
        // Neither the build manifest nor the version folder changes when the jar appears.
        gradle_jar("added", "c3");
        assert_eq!(names(), ["Gradle: com.acme:added:1.0"]);
        write(root.join("m2/com/acme/pomonly/1.0/pomonly-1.0.jar"));
        assert_eq!(names(), ["Maven: com.acme:pomonly:1.0", "Gradle: com.acme:added:1.0"]);
    }

    #[test]
    fn vendor_roots_include_local_replacements_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("example.com/local")).unwrap();
        let text = "# example.com/local v0.0.0 => ../local\n## explicit; go 1.22\nexample.com/local\n# example.com/local => ../local\n";
        assert_eq!(
            vendor_roots(dir.path(), text),
            vec![("example.com/local".into(), dir.path().join("example.com/local"))]
        );
    }

    #[test]
    fn go_commands_invalidate_the_graph_even_when_manifests_are_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let count = std::cell::Cell::new(0);
        let detect = || {
            count.set(count.get() + 1);
            Vec::new()
        };
        cached(dir.path(), "go", "same".into(), &[], detect);
        cached(dir.path(), "go", "same".into(), &[], detect);
        assert_eq!(count.get(), 1);
        invalidate_go(dir.path());
        cached(dir.path(), "go", "same".into(), &[], detect);
        assert_eq!(count.get(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn cargo_locate_project_and_watched_failed_metadata_are_cached_and_invalidated() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname='app'\nversion='0.1.0'\n").unwrap();
        let bin = root.join("tools");
        std::fs::create_dir(&bin).unwrap();
        let locate_calls = root.join("locate-calls");
        let meta_calls = root.join("meta-calls");
        let cargo = format!(
            "#!/bin/sh\nif [ \"$1\" = locate-project ]; then echo x >> '{}'; echo '{}'; exit 0; fi\necho x >> '{}'\nexit 101\n",
            locate_calls.display(),
            root.join("Cargo.toml").display(),
            meta_calls.display(),
        );
        for (name, script) in [("cargo", cargo.as_str()), ("rustc", "#!/bin/sh\nexit 1\n")] {
            let path = bin.join(name);
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut settings = Settings::default();
        settings.languages.rust.toolchain = "tools".into();

        // While watched, both locate-project and deterministic metadata failures are cached.
        let guard = watch_library_root(&root);
        assert!(project_libraries(&root, &settings, &[]).is_empty());
        assert_eq!(std::fs::read_to_string(&locate_calls).unwrap().lines().count(), 1);
        assert_eq!(std::fs::read_to_string(&meta_calls).unwrap().lines().count(), 1);

        assert!(project_libraries(&root, &settings, &[]).is_empty());
        assert_eq!(std::fs::read_to_string(&locate_calls).unwrap().lines().count(), 1);
        assert_eq!(std::fs::read_to_string(&meta_calls).unwrap().lines().count(), 1);

        // Watcher notification for a Cargo.toml change clears the failure cache immediately
        // (e.g. a previously missing path dependency appearing elsewhere in the workspace).
        let sibling_manifest = root.join("deps/missing/Cargo.toml");
        invalidate_watched_paths(&root, std::slice::from_ref(&sibling_manifest), &[], &[], false);
        assert!(project_libraries(&root, &settings, &[]).is_empty());
        assert_eq!(std::fs::read_to_string(&locate_calls).unwrap().lines().count(), 1);
        assert_eq!(std::fs::read_to_string(&meta_calls).unwrap().lines().count(), 2);

        // Editing Cargo.toml invalidates locate-project as well.
        std::fs::write(root.join("Cargo.toml"), "[package]\nname='app'\nversion='0.2.0'\n# edited\n").unwrap();
        assert!(project_libraries(&root, &settings, &[]).is_empty());
        assert_eq!(std::fs::read_to_string(&locate_calls).unwrap().lines().count(), 2);
        assert_eq!(std::fs::read_to_string(&meta_calls).unwrap().lines().count(), 3);

        // Dropping the watch guard disables and clears watcher-backed caches immediately.
        drop(guard);
        assert!(project_libraries(&root, &settings, &[]).is_empty());
        assert_eq!(std::fs::read_to_string(&meta_calls).unwrap().lines().count(), 4);
    }

    #[test]
    fn has_sources_skips_dependency_dirs_honours_cancel_and_invalidates_via_watcher() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for skipped in ["node_modules", "target", "venv", "__pycache__"] {
            let file = root.join(skipped).join("Ignored.java");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "class Ignored {}").unwrap();
        }
        let settings = Settings::default();
        let _guard = watch_library_root(root);
        assert!(!has_sources(SourceScan::Java, root, root, &settings, &CancellationToken::new()));

        // Adding a `.java` file two levels down does not change `root`'s mtime;
        // watcher invalidation must immediately clear the cached negative result.
        let nested = root.join("src/com/example/App.java");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, "class App {}").unwrap();
        invalidate_watched_paths(root, std::slice::from_ref(&nested), &[], &[], false);
        assert!(has_sources(SourceScan::Java, root, root, &settings, &CancellationToken::new()));

        // Removing the nested `.java` file invalidates the cached positive result too.
        std::fs::remove_file(&nested).unwrap();
        invalidate_watched_paths(root, &[], &[], std::slice::from_ref(&nested), false);
        assert!(!has_sources(SourceScan::Java, root, root, &settings, &CancellationToken::new()));

        // A cancelled walk returns false and never poisons the cache.
        let java_dir = tempfile::tempdir().unwrap();
        let _java_guard = watch_library_root(java_dir.path());
        std::fs::write(java_dir.path().join("Main.java"), "class Main {}").unwrap();
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(!has_sources(SourceScan::Java, java_dir.path(), java_dir.path(), &settings, &cancelled));
        assert!(has_sources(SourceScan::Java, java_dir.path(), java_dir.path(), &settings, &CancellationToken::new()));
    }

    #[test]
    fn has_sources_checks_project_source_roots_for_every_root() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path();
        std::fs::create_dir_all(project.join("java-src")).unwrap();
        std::fs::write(project.join("java-src/App.java"), "class App {}").unwrap();
        std::fs::create_dir_all(project.join("module")).unwrap();
        let mut settings = Settings::default();
        settings.project_structure.source_roots = vec!["java-src".into()];
        let module = project.join("module");
        assert!(has_sources(SourceScan::Java, &module, project, &settings, &CancellationToken::new()));
    }

    #[test]
    fn classpath_entries_resolve_lib_paths_against_the_module() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("guava.jar"), "").unwrap();
        std::fs::create_dir_all(root.join("classes")).unwrap();
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::write(root.join("lib/servlet.jar"), "").unwrap();
        let text = r#"<?xml version="1.0" encoding="UTF-8"?>
<classpath>
    <classpathentry kind="src" path="src"/>
    <classpathentry kind="con" path="org.eclipse.jdt.launching.JRE_CONTAINER"/>
    <classpathentry kind="lib" path="guava.jar" sourcepath="sources.zip"/>
    <classpathentry kind="lib" path="classes"/>
    <classpathentry kind="lib" path="/lib/servlet.jar"/>
    <classpathentry kind="lib" path="missing.jar"/>
    <classpathentry kind="output" path="bin"/>
</classpath>"#;
        std::fs::write(root.join("sources.zip"), "").unwrap();
        assert_eq!(
            classpath_entries(root, text),
            vec![root.join("sources.zip"), root.join("classes"), root.join("lib/servlet.jar")]
        );
    }

    #[test]
    fn classpath_groups_lists_jars_per_module() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join(".classpath"), r#"<classpath><classpathentry kind="lib" path="a.jar"/></classpath>"#)
            .unwrap();
        std::fs::write(root.join("a.jar"), "").unwrap();
        let module = root.join("module-b");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(
            module.join(".classpath"),
            r#"<classpath><classpathentry kind="lib" path="../shared.jar"/></classpath>"#,
        )
        .unwrap();
        std::fs::write(root.join("shared.jar"), "").unwrap();
        let groups = classpath_groups(&[root.to_path_buf(), module]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].kind, "classpath");
        assert_eq!(groups[0].roots.len(), 1);
        assert!(groups[0].roots[0].path.to_string_lossy().ends_with("a.jar!"));
        assert_eq!(groups[1].roots.len(), 1);
    }
}
