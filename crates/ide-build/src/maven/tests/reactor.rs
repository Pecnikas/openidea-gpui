use super::write;
use crate::maven::linked::normalize_linked_poms;
use crate::maven::model::{load_with_linked, load_with_repo};
use crate::maven::reactor::is_maven_project;

/// A sibling Maven project is linked beside the opened root. Its reactor, including a
/// module that points back at the opened project, is read once. Neither POM is rewritten,
/// and only the linked project's directory is an extra content root — not the common
/// parent and not a module that lives outside that directory.
#[test]
fn external_sibling_keeps_its_directory_and_does_not_edit_poms() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let a = base.join("A");
    let b = base.join("B");
    let c = base.join("C");
    std::fs::create_dir_all(a.join("core")).unwrap();
    std::fs::create_dir_all(b.join("mod")).unwrap();
    std::fs::create_dir_all(&c).unwrap();
    let a_pom = "<project><groupId>demo</groupId><artifactId>a</artifactId><version>1</version><packaging>pom</packaging><modules><module>core</module></modules></project>";
    let b_pom = "<project><groupId>demo</groupId><artifactId>b</artifactId><version>1</version><packaging>pom</packaging><modules><module>mod</module><module>../A</module><module>../C</module><module>.</module></modules></project>";
    let c_pom = "<project><groupId>demo</groupId><artifactId>c</artifactId><version>1</version><modules><module>../B</module></modules></project>";
    std::fs::write(a.join("pom.xml"), a_pom).unwrap();
    std::fs::write(a.join("core/pom.xml"), "<project><artifactId>core</artifactId></project>").unwrap();
    std::fs::write(b.join("pom.xml"), b_pom).unwrap();
    std::fs::write(b.join("mod/pom.xml"), "<project><artifactId>bmod</artifactId></project>").unwrap();
    std::fs::write(c.join("pom.xml"), c_pom).unwrap();
    let wrapper = if cfg!(windows) { "mvnw.cmd" } else { "mvnw" };
    std::fs::write(a.join(wrapper), "#!/bin/sh\n").unwrap();
    std::fs::write(b.join(wrapper), "#!/bin/sh\n").unwrap();
    std::fs::write(base.join(wrapper), "#!/bin/sh\n").unwrap();

    let discovered = load_with_linked(&a, None, &[], &[]);
    assert_eq!(discovered.projects.iter().map(|p| p.artifact_id.as_str()).collect::<Vec<_>>(), ["a", "core"]);

    let stored = vec!["../B/pom.xml".into()];
    let linked = load_with_linked(&a, None, &[], &stored);
    let b_project = linked.projects.iter().find(|p| p.artifact_id == "b").unwrap();
    assert!(!b_project.aggregated);
    assert_eq!(b_project.pom, "../B/pom.xml");
    assert_eq!(dunce::canonicalize(a.join(&b_project.dir)).unwrap(), b);
    assert_eq!(dunce::canonicalize(&b_project.command).unwrap(), dunce::canonicalize(b.join(wrapper)).unwrap());
    let a_project = linked.projects.iter().find(|p| p.artifact_id == "a").unwrap();
    assert!(!a_project.aggregated);
    assert_eq!(a_project.modules, ["core/pom.xml"]);
    assert_eq!(dunce::canonicalize(&a_project.command).unwrap(), dunce::canonicalize(a.join(wrapper)).unwrap());
    assert_eq!(linked.projects.iter().filter(|p| p.artifact_id == "a").count(), 1);
    assert_eq!(linked.projects.iter().filter(|p| p.artifact_id == "b").count(), 1);
    assert!(linked.projects.iter().any(|p| p.artifact_id == "c" && p.aggregated));
    assert!(linked.projects.iter().any(|p| p.artifact_id == "bmod" && p.aggregated));
    let again = load_with_linked(&a, None, &[], &stored);
    assert_eq!(
        again.projects.iter().map(|p| &p.pom).collect::<Vec<_>>(),
        linked.projects.iter().map(|p| &p.pom).collect::<Vec<_>>()
    );

    let absolute = b.join("pom.xml").to_string_lossy().replace('\\', "/");
    let via_a = a.join("../B/pom.xml").to_string_lossy().replace('\\', "/");
    let normalized = normalize_linked_poms(
        &a,
        &[
            "../B/pom.xml".into(),
            absolute,
            via_a,
            a.join("pom.xml").to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
            "stub/pom.xml".into(),
            "notes.xml".into(),
        ],
    );
    assert_eq!(normalized.len(), 3, "{normalized:?}");
    assert_eq!(normalized[0], dunce::canonicalize(b.join("pom.xml")).unwrap().to_string_lossy().replace('\\', "/"));
    assert_eq!(normalized[1], "pom.xml");
    assert_eq!(normalized[2], "stub/pom.xml");
    let external_roots = |linked: &[String]| {
        let settings = ide_core::settings::MavenSettings { linked_projects: linked.to_vec(), ..Default::default() };
        crate::maven_external_roots(&a, &base.join("cache"), &settings, true)
    };
    assert_eq!(external_roots(&normalized), vec![b.clone()]);
    assert_eq!(external_roots(&stored), vec![b.clone()]);

    let removed = load_with_linked(&a, None, &[], &[]);
    assert!(removed.projects.iter().all(|p| p.artifact_id != "b"));
    assert_eq!(std::fs::read_to_string(a.join("pom.xml")).unwrap(), a_pom);
    assert_eq!(std::fs::read_to_string(b.join("pom.xml")).unwrap(), b_pom);
    assert_eq!(std::fs::read_to_string(c.join("pom.xml")).unwrap(), c_pom);
    assert!(b.join("mod/pom.xml").is_file());
}

/// The launcher recorded on an external project is that project's wrapper, and
/// running it uses the external directory as the working directory.
#[cfg(unix)]
#[test]
fn external_project_wrapper_runs_in_its_own_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let a = base.join("A");
    let b = base.join("B");
    std::fs::create_dir_all(b.join("src/main/java")).unwrap();
    std::fs::create_dir_all(&a).unwrap();
    std::fs::write(a.join("pom.xml"), "<project><artifactId>a</artifactId></project>").unwrap();
    std::fs::write(
        b.join("pom.xml"),
        "<project><artifactId>b</artifactId><build><sourceDirectory>src/main/java</sourceDirectory></build></project>",
    )
    .unwrap();
    std::fs::write(b.join("src/main/java/B.java"), "class B {}").unwrap();
    let script = b.join("mvnw");
    std::fs::write(&script, "#!/bin/sh\npwd > \"$1\"\nprintf 'BUILD SUCCESS\\n'\n").unwrap();
    #[cfg(unix)]
    {
        ide_core::script::make_executable(&script);
    }
    let model = load_with_linked(&a, None, &[], &["../B/pom.xml".into()]);
    let project = model.projects.iter().find(|p| p.artifact_id == "b").unwrap();
    let cwd = a.join(&project.dir);
    assert_eq!(dunce::canonicalize(&cwd).unwrap(), b);
    let marker = tmp.path().join("cwd");
    let out = crate::process::run(
        &project.command,
        &[marker.to_string_lossy().into_owned()],
        &cwd,
        &std::collections::BTreeMap::new(),
        &ide_core::CancellationToken::new(),
        |_, _| {},
    )
    .unwrap();
    assert!(out.success, "{}", out.text);
    let recorded = dunce::canonicalize(std::fs::read_to_string(&marker).unwrap().trim()).unwrap();
    assert_eq!(recorded, b);
}

/// #2877: an aggregator in a subfolder lists the root POM as `../`; linked, it holds every
/// module, the root one included, under the same POM paths the projects have.
#[test]
fn an_aggregator_in_a_subfolder_holds_the_root_pom() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let child = |id: &str, rel: &str| {
        format!(
            "<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version><relativePath>{rel}</relativePath></parent><artifactId>{id}</artifactId></project>"
        )
    };
    write(root, "pom.xml", &child("app", "parent/pom.xml"));
    write(
        root,
        "parent/pom.xml",
        "<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version><packaging>pom</packaging><modules><module>../</module><module>../infra</module></modules></project>",
    );
    write(root, "infra/pom.xml", &child("infra", "../parent/pom.xml"));

    let model = load_with_linked(root, None, &[], &["parent/pom.xml".into()]);
    let tops: Vec<&str> = model.projects.iter().filter(|p| !p.aggregated).map(|p| p.artifact_id.as_str()).collect();
    assert_eq!(tops, ["parent"]);
    let parent = model.projects.iter().find(|p| p.artifact_id == "parent").unwrap();
    assert_eq!(parent.modules, ["pom.xml", "infra/pom.xml"]);
    for pom in &parent.modules {
        assert!(model.projects.iter().any(|p| &p.pom == pom), "{pom}");
    }

    // A cycle (the root lists the aggregator, which lists the root) keeps the root on top.
    write(
        root,
        "pom.xml",
        "<project><groupId>demo</groupId><artifactId>app</artifactId><version>1.0</version><packaging>pom</packaging><modules><module>parent</module></modules></project>",
    );
    let model = load_with_linked(root, None, &[], &[]);
    let tops: Vec<&str> = model.projects.iter().filter(|p| !p.aggregated).map(|p| p.artifact_id.as_str()).collect();
    assert_eq!(tops, ["app"]);
}

#[test]
fn folders_of_separate_builds_and_module_cycles() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "a/pom.xml",
        "<project><groupId>g</groupId><artifactId>a</artifactId><modules><module>../b</module></modules></project>",
    );
    write(
        root,
        "b/pom.xml",
        "<project><groupId>g</groupId><artifactId>b</artifactId><modules><module>../a</module></modules></project>",
    );
    write(root, "c/target/pom.xml", "<project><artifactId>ignored</artifactId></project>");
    let model = load_with_repo(root, None);
    let names: Vec<&str> = model.projects.iter().map(|p| p.artifact_id.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert!(is_maven_project(root));
    assert!(!is_maven_project(&root.join("c")));
}
