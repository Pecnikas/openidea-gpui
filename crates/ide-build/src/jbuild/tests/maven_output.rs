//! What the IDE's Java build may write and delete in the project's own folders.

use super::*;
use crate::compile::{BuildEvent, BuildKind};
use crate::jbuild::build::state_path_of;
use crate::jbuild::model;
use crate::jbuild::tests::outputs::lib_named;
use ide_core::CancellationToken;
#[cfg(unix)]
use ide_core::needs;
#[cfg(unix)]
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex as StdMutex;

const APP: &str =
    "package a;\npublic class A { public static void main(String[] args) { System.out.println(\"a\"); } }\n";

fn app_only(files: &[(&str, &str)]) -> Option<Fixture> {
    Fixture::new(
        &[&[("lib/src/main/java/l/L.java", &*lib_named("one")), ("app/src/main/java/a/A.java", APP)], files].concat(),
    )
}

/// The class folder the app runs from, which must run.
fn launched(f: &Fixture) -> PathBuf {
    let built = f.launch(false);
    assert_eq!(built.failure, None, "{:?}", built.messages);
    assert_eq!(run_app(&built.class_paths), "a");
    built.class_paths[0].clone()
}

fn cached(f: &Fixture) -> PathBuf {
    model::output_root(&f.cache, f.key).join("t.app/classes")
}

fn with_output(folder: &str) -> String {
    APP_POM.replace("<build>", &format!("<build><outputDirectory>{folder}</outputDirectory>"))
}

/// The files below `dir`, with their content.
#[cfg(unix)]
fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.insert(path.clone(), fs::read(path).unwrap());
            }
        }
    }
    files
}

#[cfg(unix)]
#[test]
fn nothing_is_written_or_deleted_behind_a_symbolic_link() {
    use std::os::unix::fs::symlink;
    // Each link leads to files a build would replace or take for its own.
    type Link = fn(&Path, &Path);
    let links: [(&str, Link); 3] = [
        ("target", |app, elsewhere| symlink(elsewhere, app.join("target")).unwrap()),
        ("a folder of the output", |app, elsewhere| {
            fs::create_dir_all(app.join("target/classes")).unwrap();
            symlink(elsewhere.join("classes/a"), app.join("target/classes/a")).unwrap();
        }),
        ("a file of the output", |app, elsewhere| {
            fs::create_dir_all(app.join("target/classes")).unwrap();
            symlink(elsewhere.join("classes/app.txt"), app.join("target/classes/app.txt")).unwrap();
        }),
    ];
    for (what, link) in links {
        for built_before in [false, true] {
            let Some(f) = app_only(&[("app/src/main/resources/app.txt", "resource")]) else { return };
            let elsewhere = tempfile::tempdir().unwrap();
            for file in ["classes/a/A.class", "classes/a/Other.class", "classes/app.txt"] {
                write(elsewhere.path(), file, "somebody's");
            }
            let app = f.root.join("app");
            if built_before {
                // The prepared model says the folder is fit to write.
                assert_eq!(launched(&f), f.out("t.app/classes"));
                fs::remove_dir_all(app.join("target")).unwrap();
            }
            link(&app, elsewhere.path());
            let before = tree(elsewhere.path());
            assert_eq!(launched(&f), cached(&f), "{what}, {built_before}");
            f.write("app/src/main/resources/app.txt", "changed");
            f.write("app/src/main/java/a/A.java", &APP.replace("class A", "class A /**/"));
            assert_eq!(launched(&f), cached(&f), "{what}, {built_before}");
            assert_eq!(fs::read_to_string(cached(&f).join("app.txt")).unwrap(), "changed");
            assert!(tree(elsewhere.path()) == before, "{what}, {built_before}");
            assert!(f.steps_of_launch().is_empty(), "{what}, {built_before}");
        }
    }
}

#[test]
fn a_folder_the_ide_must_not_change_is_left_alone() {
    let outside = tempfile::tempdir().unwrap();
    let outside = dunce::canonicalize(outside.path()).unwrap().join("classes");
    let cases = [
        ("outside the project", with_output(&outside.display().to_string()), outside.clone()),
        ("among the sources", with_output("src/main/webapp/WEB-INF/classes"), "src/main/webapp/WEB-INF/classes".into()),
        (
            "among the resources",
            APP_POM
                .replace("src/main/resources", "${project.basedir}")
                .replace("<filtering>", "<includes><include>**/*.properties</include></includes><filtering>"),
            "target/classes".into(),
        ),
    ];
    for (what, pom, folder) in cases {
        assert!(pom != APP_POM, "{what}");
        let Some(f) = app_only(&[("app/pom.xml", &pom)]) else { return };
        assert_eq!(launched(&f), cached(&f), "{what}");
        assert!(!f.root.join("app").join(folder).exists(), "{what}");
        assert!(f.steps_of_launch().is_empty(), "{what}");
    }
}

#[test]
fn classes_the_project_keeps_in_git_stay_as_they_are() {
    let Some(f) = app_only(&[("app/target/classes/old/Kept.class", "tracked"), ("app/src/main/resources/r.txt", "1")])
    else {
        return;
    };
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).current_dir(&f.root).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    git(&["init", "-q"]);
    git(&["add", "-f", "app", "lib", "pom.xml"]);
    assert_eq!(launched(&f), cached(&f));
    f.write("app/src/main/resources/r.txt", "22");
    assert_eq!(launched(&f), cached(&f));
    assert_eq!(fs::read_to_string(cached(&f).join("r.txt")).unwrap(), "22");
    assert_eq!(git(&["status", "--porcelain", "-uall", "app/target"]), "A  app/target/classes/old/Kept.class\n");
    // The other project of the build has no such files.
    assert!(f.out("t.lib/classes/l/L.class").is_file());
}

/// Skipped for root, who may write anywhere.
#[cfg(unix)]
#[test]
fn a_read_only_output_folder_is_left_alone() {
    use std::os::unix::fs::PermissionsExt;
    for built_before in [false, true] {
        let Some(f) = app_only(&[("app/target/classes/Kept.txt", "kept")]) else { return };
        if built_before {
            assert_eq!(launched(&f), f.out("t.app/classes"));
        }
        let classes = f.root.join("app/target/classes");
        let mode = |mode| fs::set_permissions(&classes, fs::Permissions::from_mode(mode)).unwrap();
        mode(0o555);
        if fs::write(classes.join("probe"), "").is_ok() {
            mode(0o755);
            needs::skipped("not-root", "root ignores file permissions");
            return;
        }
        let run_from = launched(&f);
        mode(0o755);
        assert_eq!(run_from, cached(&f), "{built_before}");
        assert!(classes.join("Kept.txt").is_file());
    }
}

#[test]
fn an_output_folder_of_the_projects_choice_is_kept_up_to_date() {
    let Some(f) = app_only(&[
        ("app/pom.xml", &with_output("web/WEB-INF/classes")),
        ("app/src/main/java/a/Gone.java", "package a;\nclass Gone {}\n"),
        ("app/web/WEB-INF/web.xml", "<web-app/>"),
    ]) else {
        return;
    };
    let (_, mvn) = tools().unwrap();
    let status = std::process::Command::new(mvn).args(["-q", "-B", "compile"]).current_dir(&f.root).status().unwrap();
    assert!(status.success());
    let classes = f.root.join("app/web/WEB-INF/classes");
    assert!(classes.join("a/Gone.class").is_file());
    // Only Maven, which keeps its records in `target`, knows what the class came from.
    fs::remove_file(f.root.join("app/src/main/java/a/Gone.java")).unwrap();
    assert_eq!(launched(&f), classes);
    assert!(!classes.join("a/Gone.class").exists());
    assert!(f.root.join("app/web/WEB-INF/web.xml").is_file());
    assert!(f.steps_of_launch().is_empty());
}

#[test]
fn a_license_taken_from_the_project_folder_keeps_the_build_in_place_and_quiet() {
    let pom = APP_POM.replace(
        "<resources>",
        "<resources><resource><directory>${project.basedir}</directory><targetPath>META-INF</targetPath>\
         <includes><include>LICENSE</include></includes></resource>",
    );
    assert!(pom != APP_POM);
    let Some(f) = app_only(&[("app/pom.xml", &pom), ("app/LICENSE", "mine")]) else { return };
    assert_eq!(launched(&f), f.out("t.app/classes"));
    assert!(f.out("t.app/classes/META-INF/LICENSE").is_file());
    // What the build itself writes below that folder is no changed resource.
    assert!(f.steps_of_launch().is_empty());
}

#[test]
fn a_class_of_a_killed_build_goes_with_its_source() {
    let Some(f) = app_only(&[]) else { return };
    assert_eq!(launched(&f), f.out("t.app/classes"));
    let state = state_path_of(&model::reactor_dir(&f.cache, f.key), "t:app", false, "compile");
    f.write("app/src/main/java/a/New.java", "package a;\nclass New {}\n");
    // The state as it is while javac runs.
    let during = StdMutex::new(Vec::new());
    let on_event = |event: BuildEvent| {
        if matches!(event, BuildEvent::Step { .. }) {
            *during.lock().unwrap() = fs::read(&state).unwrap();
        }
    };
    let app = f.root.join("app");
    let target = Target::Launch { module: &app, test: false, include_provided: false };
    f.java_build(&[]).build(target, BuildKind::Build, &CancellationToken::new(), &on_event).unwrap();
    let class = f.out("t.app/classes/a/New.class");
    assert!(class.is_file());
    fs::write(&state, during.into_inner().unwrap()).unwrap();
    fs::remove_file(f.root.join("app/src/main/java/a/New.java")).unwrap();
    launched(&f);
    assert!(!class.exists());
}

#[test]
fn a_half_copied_resource_is_not_taken_for_complete() {
    let copies = "<build><plugins><plugin><artifactId>maven-resources-plugin</artifactId><version>3.3.1</version><executions><execution>\
        <id>deploy</id><phase>process-resources</phase><goals><goal>copy-resources</goal></goals><configuration>\
        <outputDirectory>${project.basedir}/deploy</outputDirectory><resources><resource><directory>conf</directory>\
        </resource></resources></configuration></execution></executions></plugin></plugins></build></project>";
    let Some(f) = app_only(&[
        ("lib/pom.xml", &LIB_POM.replace("</project>", copies)),
        ("lib/src/main/resources/data.txt", "all of it"),
        ("lib/conf/server.txt", "theirs"),
    ]) else {
        return;
    };
    launched(&f);
    // Killed while Maven copied: half a file, newer than its source, and no record of the run.
    f.write("lib/target/classes/data.txt", "all");
    f.write("lib/deploy/server.txt", "edited since");
    let dir = model::reactor_dir(&f.cache, f.key);
    fs::remove_file(dir.join("prepare.json")).unwrap();
    fs::remove_dir_all(dir.join("state")).unwrap();
    launched(&f);
    assert_eq!(fs::read_to_string(f.out("t.lib/classes/data.txt")).unwrap(), "all of it");
    // Outside the output folders the plugin's own rule holds: 3.3.1 keeps a newer file.
    assert_eq!(fs::read_to_string(f.root.join("lib/deploy/server.txt")).unwrap(), "edited since");
}

#[test]
fn a_project_that_moves_to_the_cache_leaves_its_classes_to_the_language_server() {
    let Some(f) = app_only(&[]) else { return };
    let classes = launched(&f);
    assert_eq!(classes, f.out("t.app/classes"));
    f.write("app/.project", "<projectDescription/>");
    f.write("app/src/main/java/a/A.java", &APP.replace("class A", "class A /**/"));
    assert_eq!(launched(&f), cached(&f));
    assert!(classes.join("a/A.class").is_file());
}

#[test]
fn builds_of_overlapping_folders_wait_for_each_other() {
    let tmp = tempfile::tempdir().unwrap();
    let [outer, inner, other] = ["p", "p/sub", "p2"].map(|dir| tmp.path().join(dir));
    for dir in [&inner, &other] {
        fs::create_dir_all(dir).unwrap();
    }
    let claim = |root: &Path, outside: &[&PathBuf], maven: bool| {
        // Cancelled as it reports that it waits.
        let cancel = CancellationToken::new();
        let outside = outside.iter().map(|dir| (*dir).clone());
        crate::compile::claim_maven_outputs(root, outside, maven, &cancel, &|_| cancel.cancel()).ok()
    };
    let ide = claim(&outer, &[], false).unwrap();
    assert!(claim(&outer, &[], false).is_some(), "one window's builds have locks of their own");
    assert!(claim(&inner, &[], false).is_none(), "another window on a folder inside");
    assert!(claim(&other, &[&inner], false).is_none(), "a linked project inside");
    assert!(claim(&other, &[], true).is_some());
    assert!(claim(&outer, &[], true).is_none() && claim(&inner, &[], true).is_none());
    drop(ide);
    let maven = claim(&inner, &[], true).unwrap();
    assert!(claim(&outer, &[], false).is_none() && claim(&inner, &[], false).is_none());
    drop(maven);
    assert!(claim(&outer, &[], true).is_some());
}
