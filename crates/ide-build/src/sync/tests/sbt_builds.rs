#[cfg(unix)]
use crate::sync::SyncProgress;
#[cfg(unix)]
use crate::sync::sbt::apply_sbt_dependencies;
use crate::sync::sbt::{SBT_CACHE, SbtCache, apply_sbt_cache, reported_sbt_projects, sync_sbt};
use crate::sync::{SyncOptions, read_cache};
use ide_core::CancellationToken;
use std::path::PathBuf;

/// Needs sbt (`OPENIDEA_TEST_SBT`, else `sbt` on the search path) and a JDK.
#[test]
fn sbt_sync_reports_projects_the_root_does_not_aggregate() {
    let sbt = std::env::var_os("OPENIDEA_TEST_SBT")
        .map(PathBuf::from)
        .or_else(|| ide_core::process::find_executable("sbt", &ide_core::tool_path::search_path()));
    let Some(sbt) = sbt else {
        eprintln!("skipped: needs sbt (OPENIDEA_TEST_SBT)");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    // Unix permits a quote in the path; on Windows, the temp path exercises backslash escaping.
    let root = dunce::canonicalize(temp.path()).unwrap();
    #[cfg(not(windows))]
    let root = root.join("a\"build");
    let files = [
        ("project/build.properties", "sbt.version=1.10.7\n"),
        (
            "build.sbt",
            "lazy val core = project\nlazy val bench = project.dependsOn(core)\nlazy val root = (project in file(\".\")).aggregate(core)\n",
        ),
    ];
    for (rel, text) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut build = crate::sbt::load(&root).remove(0);
    build.command = sbt.to_string_lossy().into_owned();
    let cache = root.join(".cache");
    let error = sync_sbt(&root, &cache, &build, &SyncOptions::default(), &CancellationToken::new(), &|_| {}).unwrap();
    assert_eq!(error, None);
    let projects = reported_sbt_projects(&crate::sbt::cache_dir(&cache, ""));
    let mut ids: Vec<&str> = projects.iter().map(|p| p.id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["bench", "core", "root"], "each project once, aggregated or not");
    let bench = projects.iter().find(|p| p.id == "bench").unwrap();
    assert_eq!(PathBuf::from(&bench.base), root.join("bench"));
    // Every project resolved its classpath: sbt puts scala-library on all of them.
    let cached: SbtCache = read_cache(&crate::sbt::cache_dir(&cache, ""), SBT_CACHE).unwrap();
    for id in ["core", "bench", "root"] {
        let deps = cached.deps.iter().find(|d| d.id == id).unwrap_or_else(|| panic!("{id} has no deps line"));
        assert!(
            deps.dependencies.iter().any(|x| x.group == "org.scala-lang" && x.name == "scala-library"),
            "{id} resolved without scala-library: {:?}",
            deps.dependencies
        );
    }
    // `bench` depends on `core`: the sibling is a project of the build, not a library.
    let bench_deps = cached.deps.iter().find(|d| d.id == "bench").unwrap();
    assert!(
        !bench_deps.dependencies.iter().any(|x| x.group == "core" && x.version == "0.1.0-SNAPSHOT"),
        "the dependsOn sibling leaked into the libraries: {:?}",
        bench_deps.dependencies
    );
}

/// Shell lines setting `$src` to the plugin source folder the `--addPluginSbtFile` file adds.
#[cfg(unix)]
const FIND_PLUGIN_SOURCE: &str = "plugin=; for a in \"$@\"; do case $a in --addPluginSbtFile=*) plugin=${a#--addPluginSbtFile=};; esac; done\n\
         src=$(sed -n 's/.*file(\"\\(.*\\)\").*/\\1/p' \"$plugin\")\n";

#[cfg(unix)]
#[test]
fn sbt_sync_reports_evaluated_roots_without_writing_into_the_build() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("build.sbt"), "").unwrap();
    let report = serde_json::json!({
        "id": "core", "base": root.join("core"),
        "mainSrc": [root.join("core/src/main/scala")], "testSrc": [],
        "mainRes": [], "testRes": [], "target": root.join("core/target"),
    });
    // The fake sbt follows `--addPluginSbtFile` to the plugin source, records that it was
    // there while it ran and where it was, then prints the line the real plugin prints.
    let launcher = root.join("sbt");
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\n{FIND_PLUGIN_SOURCE}\
                 test -f \"$src/OpenideaReport.scala\" && echo yes > plugin-was-there\n\
                 echo \"$src\" > plugin-dir\n\
                 printf '@openidea-model\\t{report}\\n'\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cache = root.join("cache");
    let builds = crate::sbt::load(root);
    assert_eq!(builds.len(), 1);
    assert_eq!(builds[0].command, "./sbt");
    let error =
        sync_sbt(root, &cache, &builds[0], &SyncOptions::default(), &CancellationToken::new(), &|_| {}).unwrap();
    assert_eq!(error, None);
    assert_eq!(std::fs::read_to_string(root.join("plugin-was-there")).unwrap(), "yes\n");
    // The plugin lived outside the build and is gone; the build's `project/` was never touched.
    let plugin_dir = PathBuf::from(std::fs::read_to_string(root.join("plugin-dir")).unwrap().trim());
    assert!(!plugin_dir.starts_with(root), "{plugin_dir:?}");
    assert!(!plugin_dir.exists(), "{plugin_dir:?}");
    assert!(!root.join("project").exists());
    let projects = reported_sbt_projects(&crate::sbt::cache_dir(&cache, ""));
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, "core");
    // Fresh after the sync; a comment does not change that, a real edit does.
    let state = || {
        let mut b = crate::sbt::load(root).remove(0);
        apply_sbt_cache(root, &cache, &mut b);
        (b.synced_at.is_some(), b.stale)
    };
    assert_eq!(state(), (true, false));
    std::fs::write(root.join("build.sbt"), "// a note\n").unwrap();
    assert_eq!(state(), (true, false));
    std::fs::write(root.join("build.sbt"), "lazy val core = project\n").unwrap();
    assert_eq!(state(), (true, true));
    std::fs::write(root.join("build.sbt"), "").unwrap();
    std::fs::create_dir_all(root.join("project")).unwrap();
    std::fs::write(root.join("project/Dependencies.scala"), "object Dependencies").unwrap();
    assert_eq!(state(), (true, true), "project/*.scala is part of the build");
    std::fs::remove_file(root.join("project/Dependencies.scala")).unwrap();
    std::fs::write(root.join("project/metals.sbt"), "addSbtPlugin(x)").unwrap();
    assert_eq!(state(), (true, false), "Metals' own plugin file is not the user's build");
    let roots = crate::sbt_source_roots(root, &cache, &Default::default());
    assert_eq!(
        roots
            .iter()
            .map(|(d, k, _)| (d.strip_prefix(root).unwrap().to_string_lossy().into_owned(), *k))
            .collect::<Vec<_>>(),
        [
            ("core/src/main/scala".to_string(), crate::gradle::ReportedRoot::Source),
            ("core/target".to_string(), crate::gradle::ReportedRoot::Excluded),
        ]
    );
}

#[cfg(unix)]
#[test]
fn sbt_sync_keeps_an_edit_during_evaluation_stale() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cache = root.join("cache");
    std::fs::write(root.join("build.sbt"), "name := \"before\"\n").unwrap();
    let launcher = root.join("sbt");
    // Save new input after the launcher has consumed the old one, without a timing race.
    std::fs::write(
        &launcher,
        "#!/bin/sh\nset -e\ncp build.sbt evaluated\nprintf '%s\\n' 'name := \"after\"' > build.sbt\n",
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut build = crate::sbt::load(root).remove(0);
    for (evaluated, stale) in [("before", true), ("after", false)] {
        let error =
            sync_sbt(root, &cache, &build, &SyncOptions::default(), &CancellationToken::new(), &|_| {}).unwrap();
        assert_eq!(error, None);
        assert_eq!(std::fs::read_to_string(root.join("evaluated")).unwrap(), format!("name := \"{evaluated}\"\n"));
        apply_sbt_cache(root, &cache, &mut build);
        assert_eq!(build.stale, stale, "evaluated {evaluated}");
    }
}

/// The dependency lines are cached without the build's own modules, and the next model load
/// merges them into the projects. A cache from before dependencies were read merges none.
#[cfg(unix)]
#[test]
fn sbt_sync_caches_dependencies_and_the_model_merges_them() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("build.sbt"), "lazy val core = project\nlazy val bench = project.dependsOn(core)\n")
        .unwrap();
    let model = serde_json::json!({
        "id": "core", "org": "com.acme", "version": "1.0", "base": root.join("core"),
        "mainSrc": [], "testSrc": [], "mainRes": [], "testRes": [], "target": root.join("core/target"),
    });
    let deps = serde_json::json!({
        "id": "core",
        "dependencies": [
            {"group": "org.scala-lang", "name": "scala-library", "version": "2.13.16"},
            {"group": "com.acme", "name": "core_2.13", "version": "1.0"},
        ],
    });
    // The fake sbt prints the lines the real plugin prints.
    let launcher = root.join("sbt");
    std::fs::write(&launcher, format!("#!/bin/sh\nprintf '@openidea-model\\t{model}\\n@openidea-deps\\t{deps}\\n'"))
        .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cache = root.join("cache");
    let mut build = crate::sbt::load(root).remove(0);
    build.command = "./sbt".into();
    let error = sync_sbt(root, &cache, &build, &SyncOptions::default(), &CancellationToken::new(), &|_| {}).unwrap();
    assert_eq!(error, None);
    let cached: SbtCache = read_cache(&crate::sbt::cache_dir(&cache, ""), SBT_CACHE).unwrap();
    let core = cached.deps.iter().find(|d| d.id == "core").unwrap();
    let names: Vec<&str> = core.dependencies.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["scala-library"], "the dependsOn sibling is not a library");
    // The next model load lists them under the project.
    let mut builds = crate::sbt::load(root);
    apply_sbt_dependencies(&cache, &mut builds);
    let core = builds[0].projects.iter().find(|p| p.id == "core").unwrap();
    let names: Vec<String> = core.dependencies.iter().map(|d| format!("{}:{}", d.group, d.name)).collect();
    assert_eq!(names, ["org.scala-lang:scala-library"]);
    assert!(builds[0].projects.iter().find(|p| p.id == "bench").unwrap().dependencies.is_empty());
    // A cache from before dependencies were read merges none.
    let dir = crate::sbt::cache_dir(&cache, "");
    std::fs::write(dir.join(SBT_CACHE), r#"{"at_ms":0,"error":null,"projects":[]}"#).unwrap();
    let mut builds = crate::sbt::load(root);
    apply_sbt_dependencies(&cache, &mut builds);
    assert!(builds[0].projects.iter().all(|p| p.dependencies.is_empty()));
}

#[test]
fn sbt_sync_caches_a_launcher_that_cannot_start_and_honours_cancellation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("build.sbt"), "").unwrap();
    let build = crate::sbt::SbtBuild {
        dir: String::new(),
        command: "./missing-sbt".into(),
        version: None,
        projects: Vec::new(),
        synced_at: None,
        stale: false,
    };
    let cache = root.join("cache");
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(sync_sbt(root, &cache, &build, &SyncOptions::default(), &cancel, &|_| {}).is_err());
    // A launcher that cannot start is an error of the sync, not of the whole reload.
    let error = sync_sbt(root, &cache, &build, &SyncOptions::default(), &CancellationToken::new(), &|_| {}).unwrap();
    assert!(error.is_some());
    let cached: SbtCache = read_cache(&crate::sbt::cache_dir(&cache, ""), SBT_CACHE).unwrap();
    assert!(cached.error.is_some());
    assert!(cached.projects.is_empty());
    assert!(!root.join("project").exists());
    // A failed reload of unchanged files is not offered again until a build file changes.
    let stale = || {
        let mut b = build.clone();
        apply_sbt_cache(root, &cache, &mut b);
        b.stale
    };
    assert!(!stale());
    std::fs::write(root.join("build.sbt"), "lazy val core = project\n").unwrap();
    assert!(stale());
}

/// Two windows reloading one build: the first import's sbt is still running when the
/// second starts. Both compile the same `project/` definition, so they take turns, and
/// each still finds its own plugin source until its sbt exits.
#[cfg(unix)]
#[test]
fn concurrent_sbt_syncs_of_one_build_both_get_the_report() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    std::fs::write(root.join("build.sbt"), "").unwrap();
    let report = serde_json::json!({
        "id": "core", "base": root.join("core"),
        "mainSrc": [root.join("core/src/main/scala")], "testSrc": [],
        "mainRes": [], "testRes": [], "target": root.join("core/target"),
    });
    // The first launcher (it wins the `mkdir`) stays open until the second import has
    // started: its sbt running (`second-started`) or it waiting for this build
    // (`second-waiting`). A launcher that overlaps another (`running` exists) fails, as
    // two sbt processes compiling one `project/target` would; every launcher prints the
    // report only if its plugin source is still there after a pause.
    let launcher = root.join("sbt");
    std::fs::write(
            &launcher,
            format!(
                "#!/bin/sh\n{FIND_PLUGIN_SOURCE}\
                 mkdir running 2>/dev/null || {{ echo overlap >> reported; exit 1; }}\n\
                 if mkdir first 2>/dev/null; then\n\
                   i=0; while [ ! -e second-started ] && [ ! -e second-waiting ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done\n\
                 else\n\
                   touch second-started\n\
                 fi\n\
                 sleep 0.5\n\
                 rmdir running\n\
                 test -f \"$src/OpenideaReport.scala\" || exit 0\n\
                 echo run >> reported\n\
                 printf '@openidea-model\\t{report}\\n'\n"
            ),
        )
        .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    let build = crate::sbt::load(&root).remove(0);
    let sync = |cache: PathBuf, waiting: Option<PathBuf>| {
        let (root, build) = (root.clone(), build.clone());
        std::thread::spawn(move || {
            let progress = move |p: SyncProgress| {
                if let Some(w) = &waiting
                    && p.message.starts_with("Waiting")
                {
                    std::fs::write(w, "").unwrap();
                }
            };
            sync_sbt(&root, &cache, &build, &SyncOptions::default(), &CancellationToken::new(), &progress).unwrap()
        })
    };
    let first = sync(root.join("cache-a"), None);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !root.join("first").exists() {
        assert!(std::time::Instant::now() < deadline, "the first launcher never started");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let second = sync(root.join("cache-b"), Some(root.join("second-waiting")));
    assert_eq!(first.join().unwrap(), None);
    assert_eq!(second.join().unwrap(), None);
    assert_eq!(std::fs::read_to_string(root.join("reported")).unwrap(), "run\nrun\n");
    for cache in ["cache-a", "cache-b"] {
        let projects = reported_sbt_projects(&crate::sbt::cache_dir(&root.join(cache), ""));
        assert_eq!(projects.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["core"], "{cache}");
    }
    assert!(!root.join("project").exists());
}
