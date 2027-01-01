use crate::maven::effective::{parse_effective_pom, parse_effective_pom_in};
use crate::maven::goals::{pinned_plugin, plugin_goal};
use crate::maven::model::{MavenProfile, activation, plugin};
use crate::maven::reactor::reactor_dirs;
use crate::maven::settings::{local_repository_for, local_repository_of, settings_profiles, user_settings_file};
use crate::maven::version::{is_mvnd_command, maven_version};
use crate::maven::{MavenModel, MavenProject};
use std::path::{Path, PathBuf};

#[test]
fn mvnd_is_told_by_its_launcher_name() {
    for mvnd in ["mvnd", "/opt/mvnd/bin/mvnd", "mvnd.cmd", "mvnd.exe", "mvnd.sh", "MVND.CMD"] {
        assert!(is_mvnd_command(mvnd), "{mvnd}");
    }
    for mvn in ["mvn", "mvn.cmd", "/p/mvnw", "fake-mvnd", "mvnd-wrapper"] {
        assert!(!is_mvnd_command(mvn), "{mvn}");
    }
}

/// A plugin jar in `repo` whose descriptor declares `goals`.
fn write_plugin_jar(repo: &Path, group: &str, artifact: &str, version: &str, goals: &[&str]) {
    let dir = repo.join(group.replace('.', "/")).join(artifact).join(version);
    std::fs::create_dir_all(&dir).unwrap();
    let mojos: String = goals.iter().map(|g| format!("<mojo><goal>{g}</goal></mojo>")).collect();
    let descriptor = format!("<plugin><mojos>{mojos}</mojos></plugin>");
    let file = std::fs::File::create(dir.join(format!("{artifact}-{version}.jar"))).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    zip.start_file("META-INF/maven/plugin.xml", zip::write::SimpleFileOptions::default()).unwrap();
    std::io::Write::write_all(&mut zip, descriptor.as_bytes()).unwrap();
    zip.finish().unwrap();
}

/// A plugin jar whose descriptor declares `requiredMavenVersion` (none when `None`).
fn write_plugin_requiring(repo: &Path, artifact: &str, version: &str, maven: Option<&str>) {
    let dir = repo.join("org/apache/maven/plugins").join(artifact).join(version);
    std::fs::create_dir_all(&dir).unwrap();
    let required = maven.map(|m| format!("<requiredMavenVersion>{m}</requiredMavenVersion>")).unwrap_or_default();
    let file = std::fs::File::create(dir.join(format!("{artifact}-{version}.jar"))).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    zip.start_file("META-INF/maven/plugin.xml", zip::write::SimpleFileOptions::default()).unwrap();
    std::io::Write::write_all(&mut zip, format!("<plugin>{required}<mojos/></plugin>").as_bytes()).unwrap();
    zip.finish().unwrap();
}

/// #8114: with Maven 3.3.9, a cached maven-help-plugin 3.6.0 (needs Maven 3.9.0) made every
/// sync fail; the newest cached version that Maven can load is used, else an older pinned one.
#[test]
fn plugin_goals_skip_plugins_the_maven_cannot_load() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    let old = Some((3, 3, 9));
    assert_eq!(
        plugin_goal("help:effective-pom", Some(repo), old),
        "org.apache.maven.plugins:maven-help-plugin:3.3.0:effective-pom"
    );
    assert_eq!(
        plugin_goal("dependency:build-classpath", None, old),
        "org.apache.maven.plugins:maven-dependency-plugin:3.6.1:build-classpath"
    );
    assert_eq!(pinned_plugin("maven-help-plugin", Some((3, 0, 5))), "3.2.0");
    assert_eq!(pinned_plugin("maven-dependency-plugin", Some((3, 9, 6))), "3.8.1");
    write_plugin_requiring(repo, "maven-help-plugin", "3.6.0", Some("3.9.0"));
    write_plugin_requiring(repo, "maven-help-plugin", "3.4.1", Some("3.6.3"));
    write_plugin_requiring(repo, "maven-help-plugin", "3.3.0", None);
    assert_eq!(
        plugin_goal("help:effective-pom", Some(repo), old),
        "org.apache.maven.plugins:maven-help-plugin:3.3.0:effective-pom"
    );
    assert_eq!(
        plugin_goal("help:effective-pom", Some(repo), Some((3, 9, 6))),
        "org.apache.maven.plugins:maven-help-plugin:3.6.0:effective-pom"
    );
    // An unknown Maven keeps the newest, as before.
    assert_eq!(
        plugin_goal("help:effective-pom", Some(repo), None),
        "org.apache.maven.plugins:maven-help-plugin:3.6.0:effective-pom"
    );
}

/// Generate Maven Wrapper pins `wrapper:wrapper` like the other goals of the IDE's own:
/// 3.3.x needs Maven 3.6.3, 3.2.0 needs 3.2.5, else the last 3.1.x.
#[test]
fn wrapper_plugin_goal_pins_a_version_the_maven_can_load() {
    assert_eq!(
        plugin_goal("wrapper:wrapper", None, Some((3, 9, 6))),
        "org.apache.maven.plugins:maven-wrapper-plugin:3.3.4:wrapper"
    );
    assert_eq!(pinned_plugin("maven-wrapper-plugin", Some((3, 3, 9))), "3.2.0");
    assert_eq!(pinned_plugin("maven-wrapper-plugin", Some((3, 0, 5))), "3.1.1");
    assert_eq!(pinned_plugin("maven-wrapper-plugin", None), "3.3.4");
}

#[test]
fn cached_help_plugin_respects_its_pom_prerequisite() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    let dir = repo.join("org/apache/maven/plugins/maven-help-plugin/3.4.0");
    std::fs::create_dir_all(&dir).unwrap();
    let file = std::fs::File::create(dir.join("maven-help-plugin-3.4.0.jar")).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("META-INF/maven/plugin.xml", options).unwrap();
    std::io::Write::write_all(&mut zip, b"<plugin><mojos/></plugin>").unwrap();
    zip.start_file("META-INF/maven/org.apache.maven.plugins/maven-help-plugin/pom.xml", options).unwrap();
    let pom = br#"<project><prerequisites><maven>${mavenVersion}</maven></prerequisites>
            <properties><mavenVersion>3.6.3</mavenVersion></properties></project>"#;
    std::io::Write::write_all(&mut zip, pom).unwrap();
    zip.finish().unwrap();

    for (maven, version) in [((3, 3, 9), "3.3.0"), ((3, 6, 3), "3.4.0")] {
        assert_eq!(
            plugin_goal("help:effective-pom", Some(repo), Some(maven)),
            format!("org.apache.maven.plugins:maven-help-plugin:{version}:effective-pom")
        );
    }
}

#[test]
fn wrapper_version_comes_from_the_archive_name_on_a_mirror() {
    let tmp = tempfile::tempdir().unwrap();
    let wrapper = tmp.path().join(".mvn/wrapper");
    std::fs::create_dir_all(&wrapper).unwrap();
    let command = tmp.path().join("mvnw");
    let command = command.to_string_lossy();
    for mirror in ["apache-maven-releases", "apache-maven-3.9.9"] {
        std::fs::write(
            wrapper.join("maven-wrapper.properties"),
            format!(
                "distributionUrl=https://mirror.example/{mirror}/apache-maven-3.9.9-bin.zip?cache=apache-maven-1.0\n"
            ),
        )
        .unwrap();
        assert_eq!(maven_version(&command), Some((3, 9, 9)));
    }
    std::fs::write(
        wrapper.join("maven-wrapper.properties"),
        "distributionUrl=https://mirror.example/apache-maven-3.9.9/custom.zip\n",
    )
    .unwrap();
    assert_eq!(maven_version(&command), None);
}

#[test]
fn maven_version_comes_from_the_wrapper_or_the_installation() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join(".mvn/wrapper")).unwrap();
    std::fs::write(
            project.join(".mvn/wrapper/maven-wrapper.properties"),
            "distributionUrl=https://repo.maven.apache.org/maven2/org/apache/maven/apache-maven/3.3.9/apache-maven-3.3.9-bin.zip\n",
        )
        .unwrap();
    assert_eq!(maven_version(&project.join("mvnw").to_string_lossy()), Some((3, 3, 9)));
    assert_eq!(maven_version(&project.join("mvnw.cmd").to_string_lossy()), Some((3, 3, 9)));

    let home = tmp.path().join("apache-maven-3.9.6");
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::create_dir_all(home.join("lib")).unwrap();
    std::fs::write(home.join("bin/mvn"), "").unwrap();
    std::fs::write(home.join("lib/maven-core-3.9.6.jar"), "").unwrap();
    assert_eq!(maven_version(&home.join("bin/mvn").to_string_lossy()), Some((3, 9, 6)));

    // Homebrew: `<prefix>/bin/mvn` starts `libexec/bin/mvn`; the jars are in `libexec/lib`.
    let brew = tmp.path().join("Cellar/maven/4.0.0");
    std::fs::create_dir_all(brew.join("bin")).unwrap();
    std::fs::create_dir_all(brew.join("libexec/lib")).unwrap();
    std::fs::write(brew.join("bin/mvn"), "").unwrap();
    std::fs::write(brew.join("libexec/lib/maven-core-4.0.0-rc-5.jar"), "").unwrap();
    assert_eq!(maven_version(&brew.join("bin/mvn").to_string_lossy()), Some((4, 0, 0)));

    assert_eq!(maven_version(&tmp.path().join("nowhere/bin/mvn").to_string_lossy()), None);
}

#[test]
fn a_plugin_lists_the_goals_its_jar_declares() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    write_plugin_jar(
        repo,
        "org.apache.maven.plugins",
        "maven-checkstyle-plugin",
        "3.3.1",
        &["checkstyle", "checkstyle-aggregate", "help", "check"],
    );
    let p = plugin(
        "org.apache.maven.plugins",
        "maven-checkstyle-plugin",
        Some("3.3.1".into()),
        &["check".to_owned()],
        Some(repo),
    );
    assert_eq!(p.goals, ["check", "checkstyle", "checkstyle-aggregate", "help"], "every goal the plugin offers");
    assert_eq!(p.prefix, "checkstyle");
}

#[test]
fn settings_profiles_are_listed_with_the_active_ones_checked() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("settings.xml");
    std::fs::write(
        &file,
        r#"<settings>
  <profiles>
    <profile><id>nexus</id></profile>
    <profile><id>jdk21</id><activation><activeByDefault>true</activeByDefault></activation></profile>
    <profile><id>release</id></profile>
    <profile><id>nexus</id></profile>
    <profile><activation/></profile>
  </profiles>
  <activeProfiles><activeProfile>nexus</activeProfile></activeProfiles>
</settings>"#,
    )
    .unwrap();
    let p = |id: &str, active| MavenProfile { id: id.into(), active_by_default: active, ..Default::default() };
    assert_eq!(settings_profiles(&file), [p("nexus", true), p("jdk21", true), p("release", false)]);
    assert!(settings_profiles(&tmp.path().join("missing.xml")).is_empty());

    let mut s = ide_core::settings::MavenSettings::default();
    let home = dirs::home_dir().unwrap();
    assert_eq!(user_settings_file(tmp.path(), &s), Some(home.join(".m2/settings.xml")));
    s.user_settings = "conf/settings.xml".into();
    assert_eq!(user_settings_file(tmp.path(), &s), Some(tmp.path().join("conf/settings.xml")));
    s.user_settings = "~/work/settings.xml".into();
    assert_eq!(user_settings_file(tmp.path(), &s), Some(home.join("work/settings.xml")));
}

#[test]
fn maven_config_names_the_user_settings_when_none_is_configured() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let module = root.join("app");
    std::fs::create_dir_all(root.join(".mvn")).unwrap();
    std::fs::create_dir_all(&module).unwrap();
    let shared = root.join(".mvn/settings.xml");
    std::fs::write(
        &shared,
        "<settings><activeProfiles><activeProfile>corp</activeProfile></activeProfiles></settings>",
    )
    .unwrap();
    let absolute = root.join("ci-settings.xml");
    std::fs::write(&absolute, "<settings/>").unwrap();
    let default = dirs::home_dir().unwrap().join(".m2/settings.xml");
    let mut s = ide_core::settings::MavenSettings::default();
    let with_config = |text: &str| std::fs::write(root.join(".mvn/maven.config"), text).unwrap();

    with_config("-B\n--settings=.mvn/settings.xml\n");
    assert_eq!(user_settings_file(root, &s), Some(shared.clone()));
    // Its `<activeProfiles>` turn profiles on, as they do for `mvn`.
    assert_eq!(activation::ProfileActivation::new(root, &s, &[], None).profiles, ["corp"]);
    // A module folder opened on its own reads the `.mvn` of its build.
    assert_eq!(user_settings_file(&module, &s), Some(shared.clone()));
    with_config(&format!("-s\n{}\n", absolute.display()));
    assert_eq!(user_settings_file(root, &s), Some(absolute.clone()));
    with_config("-s.mvn/settings.xml");
    assert_eq!(user_settings_file(root, &s), Some(shared.clone()));
    with_config(&format!("-s .mvn/settings.xml\n--settings={}\n", absolute.display()));
    assert_eq!(user_settings_file(root, &s), Some(shared.clone()));

    // A missing file, and global settings, leave the default.
    with_config("-s missing.xml\n");
    assert_eq!(user_settings_file(root, &s), Some(default.clone()));
    with_config("-gs .mvn/settings.xml\n--global-settings=.mvn/settings.xml\n");
    assert_eq!(user_settings_file(root, &s), Some(default));

    with_config("-s .mvn/settings.xml\n");
    s.user_settings = "conf/settings.xml".into();
    assert_eq!(user_settings_file(root, &s), Some(root.join("conf/settings.xml")));
}

#[test]
fn a_settings_file_names_the_repository_to_read_goals_from() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = tmp.path().join("settings.xml");
    std::fs::write(
        &settings,
        "<settings><localRepository>${user.home}/repo-from-settings</localRepository></settings>",
    )
    .unwrap();
    let repo = local_repository_of(&settings).unwrap();
    assert!(repo.ends_with("repo-from-settings"), "{}", repo.display());
    assert!(!repo.to_string_lossy().contains("${user.home}"));
    // A settings file that names none leaves Maven's default alone.
    let plain = tmp.path().join("plain.xml");
    std::fs::write(&plain, "<settings><offline>true</offline></settings>").unwrap();
    assert!(local_repository_of(&plain).is_none());
    assert!(local_repository_of(&tmp.path().join("missing.xml")).is_none());
}

#[test]
fn settings_local_repository_expands_environment_variables() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = tmp.path().join("settings.xml");
    std::fs::write(
        &settings,
        "<settings><localRepository>${env.CARGO_MANIFEST_DIR}/cache</localRepository></settings>",
    )
    .unwrap();
    assert_eq!(local_repository_of(&settings), Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("cache")));
}

#[test]
fn last_local_repository_definition_wins_across_maven_option_forms() {
    for options in [
        vec!["-Dmaven.repo.local=first", "-Dmaven.repo.local=last"],
        vec!["-D", "maven.repo.local=last"],
        vec!["--define", "maven.repo.local=last", "-Dmaven.repo.local.tail=other"],
        vec!["-Dmaven.repo.local=first", "--define=maven.repo.local=last"],
    ] {
        let args = options.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(local_repository_for(&args), Some(PathBuf::from("last")), "{options:?}");
    }
}

#[test]
fn ide_goals_resolve_from_the_repository_the_run_uses() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = tmp.path().join("settings.xml");
    std::fs::write(&settings, "<settings><localRepository>/srv/m2</localRepository></settings>").unwrap();
    let s = settings.to_string_lossy().into_owned();
    let opts = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(local_repository_for(&opts(&["-s", &s])), Some(PathBuf::from("/srv/m2")));
    assert_eq!(local_repository_for(&opts(&[&format!("--settings={s}")])), Some(PathBuf::from("/srv/m2")));
    let explicit = opts(&["-s", &s, "-Dmaven.repo.local=/tmp/r"]);
    assert_eq!(local_repository_for(&explicit), Some(PathBuf::from("/tmp/r")));
    // No repository known: a pinned version, still by coordinates.
    assert_eq!(
        plugin_goal("dependency:build-classpath", None, None),
        "org.apache.maven.plugins:maven-dependency-plugin:3.8.1:build-classpath"
    );
}

/// Two attached projects list `/a/tools/shared`; only `/b` still has its module linked.
#[test]
fn an_attached_projects_reactors_do_not_follow_the_modules_of_another() {
    let project = |owner: &str, dir: &str, modules: &[&str], aggregated| MavenProject {
        project_root: Some(owner.into()),
        pom: format!("{dir}/pom.xml"),
        dir: dir.into(),
        modules: modules.iter().map(|m| format!("{m}/pom.xml")).collect(),
        aggregated,
        ..MavenProject::default()
    };
    let model = MavenModel {
        projects: vec![
            project("/a", "/a/tools", &["/a/tools/shared"], false),
            project("/a", "/a/tools/shared", &[], true),
            project("/b", "/b/top", &["/a/tools/shared"], false),
            project("/b", "/a/tools/shared", &["/a/tools/leaf"], true),
            project("/b", "/a/tools/leaf", &[], true),
        ],
        ..MavenModel::default()
    };
    let dirs = reactor_dirs(&model, Path::new("/window"));
    let of = |owner: &str, dir: &str| {
        dirs.get(&(owner.into(), format!("{dir}/pom.xml").into())).map(|dir| dir.to_string_lossy().into_owned())
    };
    assert_eq!(of("/a", "/a/tools/shared").as_deref(), Some("/a/tools"));
    assert_eq!(of("/a", "/a/tools/leaf"), None);
    assert_eq!(of("/b", "/a/tools/leaf").as_deref(), Some("/b/top"));
}

#[test]
fn effective_pom_goals_come_from_the_local_repository_it_is_given() {
    let tmp = tempfile::tempdir().unwrap();
    write_plugin_jar(tmp.path(), "org.apache.maven.plugins", "maven-demo-plugin", "1.0", &["run", "help"]);
    let text = "<project><groupId>g</groupId><artifactId>a</artifactId><build><plugins>\
            <plugin><groupId>org.apache.maven.plugins</groupId><artifactId>maven-demo-plugin</artifactId>\
            <version>1.0</version><executions><execution><goals><goal>run</goal></goals></execution></executions>\
            </plugin></plugins></build></project>";
    let with_repo = parse_effective_pom_in(text, Some(tmp.path()));
    assert_eq!(with_repo[0].1[0].goals, ["help", "run"], "the jar's own goals come first");
    // Without that repository the plugin is unknown: only what the project binds.
    assert_eq!(parse_effective_pom(text)[0].1[0].goals, ["run"]);
}

#[test]
fn a_snapshot_plugin_is_found_by_its_timestamped_jar() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("g/p/maven-demo-plugin/1.0-SNAPSHOT");
    std::fs::create_dir_all(&dir).unwrap();
    let descriptor = "<plugin><mojos><mojo><goal>run</goal></mojo></mojos></plugin>";
    let file = std::fs::File::create(dir.join("maven-demo-plugin-1.0-20240101.120000-3.jar")).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    zip.start_file("META-INF/maven/plugin.xml", zip::write::SimpleFileOptions::default()).unwrap();
    std::io::Write::write_all(&mut zip, descriptor.as_bytes()).unwrap();
    zip.finish().unwrap();
    // A sibling sources jar must not win.
    std::fs::File::create(dir.join("maven-demo-plugin-1.0-20240101.120000-3-sources.jar")).unwrap();
    let p = plugin("g.p", "maven-demo-plugin", Some("1.0-SNAPSHOT".into()), &[], Some(tmp.path()));
    assert_eq!(p.goals, ["run"]);
}

#[test]
fn a_plugin_without_its_jar_keeps_the_table_and_the_bound_goals() {
    let tmp = tempfile::tempdir().unwrap();
    let p = plugin(
        "org.apache.maven.plugins",
        "maven-checkstyle-plugin",
        Some("3.3.1".into()),
        &["check".to_owned()],
        Some(tmp.path()),
    );
    assert_eq!(p.goals, ["check"], "nothing beyond what the project binds");
    let known =
        plugin("org.apache.maven.plugins", "maven-compiler-plugin", Some("3.13.0".into()), &[], Some(tmp.path()));
    assert_eq!(known.goals, ["compile", "help", "testCompile"], "the common plugins keep their table");
}
