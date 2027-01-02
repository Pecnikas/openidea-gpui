#[cfg(unix)]
use super::{cached_model, synced_with};
use crate::gradle::ReportedProject;
#[cfg(unix)]
use crate::maven::MavenModel;
use crate::maven::MissingPom;
use crate::maven::model::MavenDependency;
use crate::sync::gradle::{GRADLE_CACHE, GradleCache, apply_gradle_cache, hash_gradle_files};
use crate::sync::maven::{
    CachedMavenProject, MAVEN_CACHE, MAVEN_CACHE_VERSION, MavenCache, apply_maven_cache, hash_files, maven_sync_goals,
    missing_poms, sync_maven_options,
};
#[cfg(unix)]
use crate::sync::maven::{drop_own_missing_poms, sync_maven, sync_maven_skipping};
#[cfg(unix)]
use crate::sync::{SyncOptions, read_cache};
use crate::sync::{maven_offline, save_maven_offline, write_cache};
use crate::{gradle, maven};
#[cfg(unix)]
use ide_core::CancellationToken;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

#[test]
fn inherited_pom_changes_invalidate_the_child_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    let shared = tmp.path().join("shared");
    let cache = tmp.path().join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&shared).unwrap();
    let parent = shared.join("pom.xml");
    let write_version = |version: &str| {
        std::fs::write(
            &parent,
            format!(
                "<project><groupId>g</groupId><artifactId>parent</artifactId><version>1</version>\
                 <properties><lib.version>{version}</lib.version></properties></project>"
            ),
        )
        .unwrap();
    };
    write_version("1");
    std::fs::write(
        root.join("pom.xml"),
        r#"<project><parent><groupId>g</groupId><artifactId>parent</artifactId><version>1</version>
            <relativePath>../shared/pom.xml</relativePath></parent><artifactId>child</artifactId>
            <dependencies><dependency><groupId>g</groupId><artifactId>lib</artifactId>
            <version>${lib.version}</version></dependency></dependencies></project>"#,
    )
    .unwrap();
    let load = || maven::load_with_repo(&root, None);
    let original = load();
    let cached = MavenCache {
        version: MAVEN_CACHE_VERSION,
        hash: hash_files(&maven::build_files(&root, &original)),
        verbose: true,
        projects: vec![CachedMavenProject {
            key: original.projects[0].key(),
            dependencies: original.projects[0].dependencies.clone(),
            ..Default::default()
        }],
        ..Default::default()
    };
    write_cache(&cache, MAVEN_CACHE, &cached).unwrap();
    let read = || {
        let mut model = load();
        apply_maven_cache(&root, &cache, &mut model);
        model
    };
    assert!(!read().stale);
    write_version("2");
    let changed = read();
    assert!(changed.stale);
    assert_eq!(changed.projects[0].dependencies[0].version.as_deref(), Some("2"));
    std::fs::remove_file(parent).unwrap();
    assert!(read().stale);
}

#[test]
fn maven_option_files_make_the_cache_stale_once_recorded() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    let cache_dir = tmp.path().join("cache");
    std::fs::create_dir_all(root.join(".mvn")).unwrap();
    std::fs::write(root.join("pom.xml"), "<project><groupId>g</groupId><artifactId>a</artifactId></project>").unwrap();
    std::fs::write(root.join(".mvn/maven.config"), "-Pextra\n").unwrap();
    let load = || maven::load_with_repo(&root, None);
    let write = |option_hash: Option<String>| {
        let model = load();
        let cache = MavenCache {
            version: MAVEN_CACHE_VERSION,
            hash: hash_files(&maven::build_files(&root, &model)),
            verbose: true,
            option_hash,
            ..MavenCache::default()
        };
        write_cache(&cache_dir, MAVEN_CACHE, &cache).unwrap();
        model
    };
    let read = || {
        let mut model = load();
        apply_maven_cache(&root, &cache_dir, &mut model);
        model
    };
    // The upgrade alone doesn't trigger a reload, but the next workspace reload must include it.
    let model = write(None);
    let legacy = read();
    assert!(!legacy.stale);
    assert!(legacy.untracked_inputs);
    write(Some(hash_files(&model.option_files)));
    let current = read();
    assert!(!current.stale);
    assert!(!current.untracked_inputs);
    std::fs::write(root.join(".mvn/maven.config"), "-Pother\n").unwrap();
    assert!(read().stale);
    std::fs::remove_file(root.join(".mvn/maven.config")).unwrap();
    assert!(read().stale);
}

#[test]
fn caches_merge_and_go_stale() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    let cache_dir = tmp.path().join("cache");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("pom.xml"), "<project><groupId>g</groupId><artifactId>a</artifactId></project>").unwrap();
    let mut model = maven::load_with_repo(&root, None);
    assert!(model.synced_at.is_none());
    let cache = MavenCache {
        version: MAVEN_CACHE_VERSION,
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
            dependencies: vec![MavenDependency { artifact_id: "dep".into(), ..MavenDependency::default() }],
        }],
    };
    write_cache(&cache_dir, MAVEN_CACHE, &cache).unwrap();
    apply_maven_cache(&root, &cache_dir, &mut model);
    assert_eq!(model.synced_at, Some(5.0));
    assert!(!model.stale);
    assert_eq!(model.projects[0].plugins.len(), 1);
    assert_eq!(model.projects[0].dependencies[0].artifact_id, "dep");

    std::fs::write(
            root.join("pom.xml"),
            "<project><groupId>g</groupId><artifactId>a</artifactId><version>2</version>\
             <dependencies><dependency><groupId>g</groupId><artifactId>fresh</artifactId><version>1</version></dependency></dependencies>\
             </project>",
        )
        .unwrap();
    let mut model = maven::load_with_repo(&root, None);
    apply_maven_cache(&root, &cache_dir, &mut model);
    assert!(model.stale);
    // The POM changed: the stale effective dependencies must not hide the new one (#249).
    assert_eq!(model.projects[0].dependencies[0].artifact_id, "fresh");
}

#[test]
fn applied_script_edits_invalidate_the_cached_gradle_model() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    let cache_dir = tmp.path().join("cache");
    std::fs::create_dir_all(root.join("gradle")).unwrap();
    std::fs::write(root.join("build.gradle"), "apply from: 'gradle/dependencies.gradle'").unwrap();
    let applied = root.join("gradle/dependencies.gradle");
    std::fs::write(&applied, "implementation 'g:a:1'").unwrap();
    let model = gradle::load(&root).unwrap();
    let cache = GradleCache {
        hash: hash_gradle_files(&gradle::build_files(&root, &model)),
        projects: vec![ReportedProject {
            path: ":".into(),
            dir: root.to_string_lossy().into_owned(),
            ..Default::default()
        }],
        resources: true,
        kotlin: true,
        test_tasks: true,
        included_tasks: true,
        android: true,
        ..Default::default()
    };
    write_cache(&cache_dir, GRADLE_CACHE, &cache).unwrap();
    let stale = || {
        let mut model = gradle::load(&root).unwrap();
        apply_gradle_cache(&root, &cache_dir, &mut model);
        model.stale
    };
    assert!(!stale());
    std::fs::write(&applied, "// comment\nimplementation   'g:a:1'\n").unwrap();
    assert!(!stale());
    std::fs::write(&applied, "implementation 'g:a:2'").unwrap();
    assert!(stale());
    std::fs::remove_file(&applied).unwrap();
    assert!(stale());
}

#[test]
fn the_offline_mode_of_the_last_sync_is_kept_for_the_language_server() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    assert!(!maven_offline(&cache), "never synced: online");
    assert!(save_maven_offline(&cache, true).unwrap());
    assert!(maven_offline(&cache));
    assert!(!save_maven_offline(&cache, true).unwrap(), "unchanged");
    assert!(save_maven_offline(&cache, false).unwrap());
    assert!(!maven_offline(&cache));
    assert!(!save_maven_offline(&tmp.path().join("other"), false).unwrap(), "online is the default");
}

const DEPENDENCY_TREE: &str = "org.apache.maven.plugins:maven-dependency-plugin:3.8.1:tree";

const DEPENDENCY_TREE_JAR: &str =
    "org/apache/maven/plugins/maven-dependency-plugin/3.8.1/maven-dependency-plugin-3.8.1.jar";

#[test]
fn sync_reads_verbose_trees_with_a_pinned_plugin_unless_offline_without_it() {
    let tmp = tempfile::tempdir().unwrap();
    let help = "org.apache.maven.plugins:maven-help-plugin:3.5.1:effective-pom";
    let online = maven_sync_goals(Path::new("e.xml"), false, Some(tmp.path()), None);
    assert_eq!(online, [help, "-Doutput=e.xml", DEPENDENCY_TREE, "-Dverbose"]);
    // Offline with neither plugin cached: `effective-pom` is skipped so `mvn -o` does not fail
    // on an uncached `maven-help-plugin`, and the tree falls back to the project's own version.
    let offline = maven_sync_goals(Path::new("e.xml"), true, Some(tmp.path()), None);
    assert_eq!(offline, ["dependency:tree", "-Dverbose"]);
    // #5757 / #5844: offline, plugins in the local repository are named by their coordinates,
    // since the prefix needs group metadata a repository filled from a private mirror may lack;
    // a repository with `maven-dependency-plugin` but no 3.x `maven-help-plugin` runs only the tree.
    for (artifact, version) in [("maven-help-plugin", "2.2"), ("maven-dependency-plugin", "3.6.1")] {
        let jar = tmp.path().join(format!("org/apache/maven/plugins/{artifact}/{version}/{artifact}-{version}.jar"));
        std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
        std::fs::write(&jar, "").unwrap();
    }
    let offline = maven_sync_goals(Path::new("e.xml"), true, Some(tmp.path()), None);
    assert_eq!(offline, ["org.apache.maven.plugins:maven-dependency-plugin:3.6.1:tree", "-Dverbose"]);
    let help_jar = tmp.path().join("org/apache/maven/plugins/maven-help-plugin/3.4.0/maven-help-plugin-3.4.0.jar");
    std::fs::create_dir_all(help_jar.parent().unwrap()).unwrap();
    std::fs::write(&help_jar, "").unwrap();
    // A version folder without its jar (only the POM was fetched) doesn't count.
    std::fs::create_dir_all(tmp.path().join("org/apache/maven/plugins/maven-help-plugin/3.10.0")).unwrap();
    let offline = maven_sync_goals(Path::new("e.xml"), true, Some(tmp.path()), None);
    assert_eq!(offline[0], "org.apache.maven.plugins:maven-help-plugin:3.4.0:effective-pom");
    assert_eq!(offline[2], "org.apache.maven.plugins:maven-dependency-plugin:3.6.1:tree");
    // Downloaded by an online sync: offline keeps using it, the project's version may be missing.
    let jar = tmp.path().join(DEPENDENCY_TREE_JAR);
    std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
    std::fs::write(&jar, "").unwrap();
    assert_eq!(maven_sync_goals(Path::new("e.xml"), true, Some(tmp.path()), None)[2], DEPENDENCY_TREE);
}

/// #8114: an old Maven gets plugin versions it can load, also for the verbose tree.
#[test]
fn sync_goals_follow_the_maven_version() {
    let tmp = tempfile::tempdir().unwrap();
    let goals = maven_sync_goals(Path::new("e.xml"), false, Some(tmp.path()), Some((3, 3, 9)));
    assert_eq!(
        goals,
        [
            "org.apache.maven.plugins:maven-help-plugin:3.3.0:effective-pom",
            "-Doutput=e.xml",
            "org.apache.maven.plugins:maven-dependency-plugin:3.6.1:tree",
            "-Dverbose",
        ]
    );
}

#[test]
fn cache_written_before_omissions_existed_still_loads() {
    let json = r#"{"hash":"x","at_ms":1.0,"error":null,"projects":[{"key":"g:a","plugins":[],
            "dependencies":[{"groupId":"g","artifactId":"d","version":"1","type":"jar","classifier":null,
            "scope":"compile","optional":false,"children":[]}]}]}"#;
    let cache: MavenCache = serde_json::from_str(json).unwrap();
    assert!(cache.projects[0].dependencies[0].resolved());
    assert!(!cache.verbose, "reloaded to read the omitted occurrences");
}

#[test]
fn maven_sync_leaves_out_the_settings_thread_count() {
    // The sync pins its own `-T1`; the user's `-T` (Settings › Maven) would win
    // over it on the mvnd command line and interleave the parsed output.
    let options = ["-s".to_owned(), "settings.xml".to_owned(), "-T".to_owned(), "4".to_owned()];
    assert_eq!(sync_maven_options(&options), ["-s", "settings.xml"]);
    let options = ["--threads".to_owned(), "2C".to_owned(), "-Dmaven.repo.local=/m2".to_owned()];
    assert_eq!(sync_maven_options(&options), ["-Dmaven.repo.local=/m2"]);
    assert_eq!(sync_maven_options(&["-T4".to_owned()]), Vec::<String>::new());
    assert_eq!(sync_maven_options(&["--threads=4".to_owned()]), Vec::<String>::new());
    assert!(sync_maven_options(&[]).is_empty());
}

#[cfg(unix)]
#[test]
fn maven_sync_skips_excluded_wrappers_except_explicit_links() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["app", "scratch/tool", "scratch/linked"] {
        let path = root.join(dir);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("pom.xml"), "<project><artifactId>app</artifactId></project>").unwrap();
        std::fs::write(path.join("mvnw"), "#!/bin/sh\ntouch synced\n").unwrap();
    }
    let mut options = SyncOptions::default();
    options.maven_settings.linked_projects.push("scratch/linked/pom.xml".into());
    sync_maven_skipping(root, &root.join("cache"), &options, &CancellationToken::new(), &|_| {}, |dir| {
        dir == root.join("scratch")
    })
    .unwrap();
    assert!(root.join("app/synced").exists());
    assert!(root.join("scratch/linked/synced").exists());
    assert!(!root.join("scratch/tool/synced").exists());
}

#[cfg(unix)]
#[test]
fn maven_sync_runs_a_wrapper_without_the_execute_bit() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("pom.xml"), "<project><groupId>g</groupId><artifactId>a</artifactId></project>").unwrap();
    let mvnw = root.join("mvnw");
    std::fs::write(&mvnw, "#!/bin/sh\nprintf '%s\\n' \"$@\" > mvnw-args\n").unwrap();
    std::fs::set_permissions(&mvnw, std::fs::Permissions::from_mode(0o644)).unwrap();
    let cache = tmp.path().join("cache");
    sync_maven(&root, &cache, &SyncOptions::default(), &CancellationToken::new(), &|_| {}).unwrap();
    let args = std::fs::read_to_string(root.join("mvnw-args")).unwrap();
    assert!(args.contains("maven-help-plugin:"), "args: {args}");
    let loaded = crate::load_linked(&root, &cache, None, &Default::default(), &Default::default(), &Default::default());
    let maven = loaded.maven.unwrap();
    assert!(maven.synced_at.is_some() && maven.sync_error.is_none(), "{:?}", maven.sync_error);
    assert_eq!(std::fs::metadata(&mvnw).unwrap().permissions().mode() & 0o777, 0o644);
}

#[cfg(unix)]
#[test]
fn maven_sync_keeps_alternate_pom_results_separate() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let pom = "<project><groupId>g</groupId><artifactId>a</artifactId><version>1</version></project>";
    for name in ["pom.xml", "pom-xc.xml"] {
        std::fs::write(root.join(name), pom).unwrap();
    }
    std::fs::write(
            root.join("mvnw"),
            r#"#!/bin/sh
dep=default
while [ "$#" -gt 0 ]; do
    if [ "$1" = "-f" ] && [ "$2" = "pom-xc.xml" ]; then dep=alternate; fi
    shift
done
printf '%s\n' '[INFO] --- dependency:3.8.1:tree (default-cli) @ a ---' '[INFO] g:a:jar:1' "[INFO] \- g:$dep:jar:1:compile"
"#,
        )
        .unwrap();
    let options = SyncOptions {
        maven_settings: ide_core::settings::MavenSettings {
            linked_projects: vec!["pom-xc.xml".into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let cache = root.join("cache");
    sync_maven(root, &cache, &options, &CancellationToken::new(), &|_| {}).unwrap();
    let mut model = maven::load_linked(root, &options.maven_settings);
    apply_maven_cache(root, &cache, &mut model);
    assert_eq!(model.projects[0].dependencies[0].artifact_id, "default");
    assert_eq!(model.projects[1].dependencies[0].artifact_id, "alternate");
}

/// `root` with module `core`, and what `profile` adds when the JDK activates it: the module
/// `modern` or only a property. Synced with `jdk` by a launcher printing `core`'s tree.
#[cfg(unix)]
fn synced_with_a_jdk_profile(base: &Path, profile: &str, jdk: Option<u32>) -> (PathBuf, PathBuf) {
    let (root, cache) = (base.join("p"), base.join("cache"));
    let project = "<project><groupId>g</groupId><version>1</version>";
    for module in ["core", "modern"] {
        std::fs::create_dir_all(root.join(module)).unwrap();
        let pom = format!("{project}<artifactId>{module}</artifactId></project>");
        std::fs::write(root.join(module).join("pom.xml"), pom).unwrap();
    }
    let pom = format!(
        "{project}<artifactId>root</artifactId><packaging>pom</packaging><modules><module>core</module></modules>\
             <profiles><profile><id>modern</id><activation><jdk>[11,)</jdk></activation>{profile}</profile></profiles>\
             </project>"
    );
    std::fs::write(root.join("pom.xml"), pom).unwrap();
    let launcher = base.join("mvn");
    let tree = "[INFO] --- dependency:3.8.1:tree (default-cli) @ core ---\\n[INFO] g:core:jar:1\\n\
                    [INFO] \\\\- g:lib:jar:1:compile\\n[INFO]    \\\\- g:transitive:jar:1:compile\\n";
    std::fs::write(&launcher, format!("#!/bin/sh\nprintf '{tree}'\n")).unwrap();
    ide_core::script::make_executable(&launcher);
    let options = SyncOptions {
        maven_command: Some(launcher.to_string_lossy().into_owned()),
        jdk_version: jdk,
        ..Default::default()
    };
    sync_maven(&root, &cache, &options, &CancellationToken::new(), &|_| {}).unwrap();
    (root, cache)
}

#[cfg(unix)]
fn loaded_with_jdk((root, cache): &(PathBuf, PathBuf), jdk: Option<u32>) -> MavenModel {
    crate::load_linked_with_jdk(
        root,
        cache,
        None,
        &Default::default(),
        &Default::default(),
        &Default::default(),
        jdk,
        &Default::default(),
        |_| false,
    )
    .maven
    .unwrap()
}

#[cfg(unix)]
const MODULE: &str = "<modules><module>modern</module></modules>";

#[cfg(unix)]
const PROPERTY: &str = "<properties><x>1</x></properties>";

#[cfg(unix)]
#[test]
fn a_synced_model_with_a_jdk_profile_is_current() {
    for (profile, jdk, modules) in
        [(MODULE, Some(17), 3), (MODULE, Some(8), 2), (MODULE, None, 2), (PROPERTY, Some(17), 2)]
    {
        let tmp = tempfile::tempdir().unwrap();
        let model = loaded_with_jdk(&synced_with_a_jdk_profile(tmp.path(), profile, jdk), jdk);
        assert_eq!(model.projects.len(), modules, "{profile} {jdk:?}");
        assert!(!model.stale, "{profile} {jdk:?}");
        let core = model.projects.iter().find(|p| p.artifact_id == "core").unwrap();
        assert_eq!(core.dependencies[0].children[0].artifact_id, "transitive", "{profile} {jdk:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_jdk_change_is_stale_when_it_switches_a_profile() {
    for profile in [MODULE, PROPERTY] {
        for (synced, loaded, stale) in [
            (Some(17), Some(21), false),
            (Some(17), Some(8), true),
            (Some(8), Some(17), true),
            (Some(17), None, true),
            (None, Some(17), true),
            (None, Some(8), false),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let model = loaded_with_jdk(&synced_with_a_jdk_profile(tmp.path(), profile, synced), loaded);
            assert_eq!(model.stale, stale, "{profile} {synced:?} {loaded:?}");
            let core = model.projects.iter().find(|p| p.artifact_id == "core").unwrap();
            assert_eq!(core.dependencies.is_empty(), stale, "{profile} {synced:?} {loaded:?}");
        }
    }
}

#[cfg(unix)]
#[test]
fn a_sync_from_before_jdk_profiles_were_recorded_stays_current() {
    let tmp = tempfile::tempdir().unwrap();
    let project = synced_with_a_jdk_profile(tmp.path(), PROPERTY, Some(17));
    let mut json: serde_json::Value = read_cache(&project.1, MAVEN_CACHE).unwrap();
    assert!(json.as_object_mut().unwrap().remove("jdk_activations").is_some());
    write_cache(&project.1, MAVEN_CACHE, &json).unwrap();
    assert!(!loaded_with_jdk(&project, Some(17)).stale);
}

#[cfg(unix)]
#[test]
fn maven_sync_runs_the_daemon_command_serially() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("pom.xml"), "<project><groupId>g</groupId><artifactId>a</artifactId></project>").unwrap();
    let launcher = tmp.path().join("mvnd");
    std::fs::write(&launcher, "#!/bin/sh\nprintf '%s\\n' \"$@\" > mvnd-args\n").unwrap();
    ide_core::script::make_executable(&launcher);
    let options = SyncOptions { maven_command: Some(launcher.to_string_lossy().into_owned()), ..Default::default() };
    sync_maven(&root, &tmp.path().join("cache"), &options, &CancellationToken::new(), &|_| {}).unwrap();
    let args = std::fs::read_to_string(root.join("mvnd-args")).unwrap();
    // `-T1` pins the daemon serial so the dependency trees stay parseable.
    assert!(args.contains("-T1"), "args: {args}");
    assert!(args.contains("maven-help-plugin:"), "args: {args}");
}

/// #9099: plain Maven must not receive `-T1` — its multi-threaded builder
/// crashes with an NPE on some plugin sets when handed that flag.
#[cfg(unix)]
#[test]
fn maven_sync_leaves_the_thread_flag_out_for_plain_maven() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("pom.xml"), "<project><groupId>g</groupId><artifactId>a</artifactId></project>").unwrap();
    let launcher = tmp.path().join("mvn");
    std::fs::write(&launcher, "#!/bin/sh\nprintf '%s\\n' \"$@\" > mvn-args\n").unwrap();
    ide_core::script::make_executable(&launcher);
    let options = SyncOptions { maven_command: Some(launcher.to_string_lossy().into_owned()), ..Default::default() };
    sync_maven(&root, &tmp.path().join("cache"), &options, &CancellationToken::new(), &|_| {}).unwrap();
    let args = std::fs::read_to_string(root.join("mvn-args")).unwrap();
    assert!(!args.contains("-T1"), "args: {args}");
    assert!(args.contains("maven-help-plugin:"), "args: {args}");
}

#[cfg(unix)]
#[test]
fn a_sync_names_the_dependency_whose_pom_is_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let pom = "<project><groupId>g</groupId><artifactId>a</artifactId><version>1</version></project>";
    std::fs::write(root.join("pom.xml"), pom).unwrap();
    let tree = "[INFO] --- dependency:3.8.1:tree (default-cli) @ a ---\n[INFO] g:a:jar:1\n";
    let output = format!(
        "[WARNING] The POM for x:lib:jar:9 is missing, no dependency information available\n\
             {tree}[INFO] +- x:lib:jar:9:compile\n[INFO] \\- x:other:jar:2:compile\n"
    );
    // Maven looked in another local repository: nothing is known about the artifact.
    assert!(synced_with(&root, &output, false).missing_poms.is_empty());
    let folder = root.join("repo/x/lib/9");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("lib-9.pom.lastUpdated"), "").unwrap();
    let model = synced_with(&root, &output, false);
    assert_eq!(model.missing_poms, [MissingPom { dependency: "x:lib:9".into(), modules: vec!["a".into()] }]);
    assert!(model.sync_error.is_none() && !model.stale, "the sync worked");
    assert_eq!(model.projects[0].dependencies.len(), 2);
    // Published without a POM: nothing is wrong once the artifact is there, without another sync.
    std::fs::write(folder.join("lib-9.jar"), "").unwrap();
    assert!(cached_model(&root).missing_poms.is_empty());
    std::fs::remove_file(folder.join("lib-9.jar")).unwrap();
    // The version that lost to another one changes nothing, and neither does the project's own artifact.
    let lost = output.replace("+- x:lib:jar:9:compile", "+- (x:lib:jar:9:compile - omitted for conflict with 1)");
    assert!(synced_with(&root, &lost, false).missing_poms.is_empty());
    let mut own = model;
    own.missing_poms[0].dependency = "g:a:1".into();
    drop_own_missing_poms(&mut own);
    assert!(own.missing_poms.is_empty());
    // Corrected.
    assert!(synced_with(&root, tree, false).missing_poms.is_empty());
}

#[cfg(unix)]
#[test]
fn a_failed_sync_does_not_repeat_the_password_of_a_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let pom = "<project><groupId>g</groupId><artifactId>a</artifactId><version>1</version></project>";
    std::fs::write(root.join("pom.xml"), pom).unwrap();
    let error = "[ERROR] Could not transfer artifact x:lib:pom:9 from/to corp (https://me:p@ss/w@repo.corp/maven): 401";
    assert_eq!(
        synced_with(&root, error, true).sync_error.unwrap(),
        "Could not transfer artifact x:lib:pom:9 from/to corp (https://repo.corp/maven): 401"
    );
}

#[test]
fn missing_poms_list_every_project_once() {
    let dep = |version: &str| MavenDependency {
        group_id: "x".into(),
        artifact_id: "lib".into(),
        version: Some(version.into()),
        kind: "jar".into(),
        ..Default::default()
    };
    let parent = MavenDependency { children: vec![dep("9"), dep("9")], ..dep("1") };
    let trees = [("g:a".to_owned(), vec![parent]), ("g:b".to_owned(), vec![dep("9")])];
    let text = "[WARNING] The POM for x:lib:jar:tests:9 is missing, no dependency information available\n\
                    [WARNING] The POM for x:lib:jar:1 is invalid, transitive dependencies (if any) will not be available\n";
    let repo = tempfile::tempdir().unwrap();
    // Maven looked for the POM in another repository.
    assert!(missing_poms(text, &trees, repo.path(), |key| Some(key.to_owned())).is_empty());
    std::fs::create_dir_all(repo.path().join("x/lib/9")).unwrap();
    std::fs::write(repo.path().join("x/lib/9/lib-9.pom.lastUpdated"), "").unwrap();
    let missing = missing_poms(text, &trees, repo.path(), |key| Some(key.to_owned()));
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].pom, MissingPom { dependency: "x:lib:9".into(), modules: vec!["g:a".into(), "g:b".into()] });
    // The artifact of one project can be there while the other's isn't.
    let tests = MavenDependency { classifier: Some("tests".into()), ..dep("9") };
    let trees = [("g:a".to_owned(), vec![dep("9")]), ("g:b".to_owned(), vec![tests])];
    let missing = missing_poms(text, &trees, repo.path(), |key| Some(key.to_owned()));
    let files: Vec<_> = missing.iter().map(|m| m.file.file_name().unwrap()).collect();
    assert_eq!(files, ["lib-9.jar", "lib-9-tests.jar"]);
    // The name of its file isn't known here.
    for kind in ["ejb-client", "java-source", "javadoc"] {
        let trees = [("g:a".to_owned(), vec![MavenDependency { kind: kind.into(), ..dep("9") }])];
        assert!(missing_poms(text, &trees, repo.path(), |key| Some(key.to_owned())).is_empty(), "{kind}");
    }
}
