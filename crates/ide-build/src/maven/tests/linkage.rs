use crate::maven::linked::UnlinkedProjects;
use crate::maven::model::{load_linked, load_with_repo};
use ide_core::settings::MavenSettings;

#[test]
fn excludes_reactor_modules_and_profiles_but_keeps_other_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (name, body) in [
        (
            "a",
            "<modules><module>child</module><module>../shared</module></modules><profiles><profile><id>only-a</id></profile></profiles>",
        ),
        ("a/child", ""),
        ("shared", ""),
        ("b", ""),
    ] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(
            root.join(name).join("pom.xml"),
            format!("<project><artifactId>{name}</artifactId>{body}</project>"),
        )
        .unwrap();
    }
    let original = load_with_repo(root, None);
    let settings = MavenSettings { unlinked_projects: vec!["./a/pom.xml".into()], ..Default::default() };
    let unlinked = UnlinkedProjects::from_model(&original, &settings);
    assert!(unlinked.contains("a/child/pom.xml"));
    assert!(unlinked.contains("shared/pom.xml"));
    assert!(unlinked.contains("a/../shared/pom.xml"));
    assert!(!unlinked.contains("b/pom.xml"));
    let mut model = original.clone();
    unlinked.filter(&mut model);
    assert_eq!(model.projects.iter().map(|p| p.pom.as_str()).collect::<Vec<_>>(), ["b/pom.xml"]);
    assert!(model.profiles.is_empty());
    let mut restored = original.clone();
    UnlinkedProjects::from_model(&original, &MavenSettings::default()).filter(&mut restored);
    assert_eq!(restored, original);
}

/// The roots of a project ask for the unlinked POMs on every search: only those are read.
#[test]
fn unlinked_poms_come_with_their_modules_without_reading_the_other_poms() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    for (name, body) in [
        ("app/a", "<modules><module>child</module><module>../../outside</module></modules>"),
        ("app/a/child", "<modules><module>leaf</module></modules>"),
        ("app/a/child/leaf", ""),
        ("app/b", "<modules><module>c</module></modules>"),
        ("app/b/c", ""),
        ("outside", ""),
    ] {
        std::fs::create_dir_all(tmp.path().join(name)).unwrap();
        std::fs::write(
            tmp.path().join(name).join("pom.xml"),
            format!("<project><artifactId>{}</artifactId>{body}</project>", name.replace('/', "-")),
        )
        .unwrap();
    }
    let settings =
        MavenSettings { unlinked_projects: vec!["./a/pom.xml".into(), "gone/pom.xml".into()], ..Default::default() };
    let sorted = |unlinked: &UnlinkedProjects| {
        let mut poms: Vec<String> = unlinked.poms().map(str::to_owned).collect();
        poms.sort();
        poms
    };
    let loaded = UnlinkedProjects::load(&root, &settings);
    assert_eq!(sorted(&loaded), sorted(&UnlinkedProjects::from_model(&load_linked(&root, &settings), &settings)));
    assert_eq!(loaded.poms().count(), 5, "{:?}", sorted(&loaded));
    assert!(!loaded.contains("b/pom.xml"));

    // A module added later is noticed.
    std::fs::create_dir_all(root.join("a/late")).unwrap();
    std::fs::write(root.join("a/late/pom.xml"), "<project><artifactId>late</artifactId></project>").unwrap();
    std::fs::write(
        root.join("a/pom.xml"),
        "<project><artifactId>a</artifactId><modules><module>late</module></modules></project>",
    )
    .unwrap();
    assert!(UnlinkedProjects::load(&root, &settings).contains("a/late/pom.xml"));
}

/// `cargo test -p ide-build --release -- --ignored unlinked_load_time --nocapture`
#[test]
#[ignore = "measurement: the load time of 800 unlinked modules"]
fn unlinked_load_time() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..800 {
        let dir = tmp.path().join(format!("m{i}"));
        for sub in 0..10 {
            std::fs::create_dir_all(dir.join(format!("src/main/java/p{sub}"))).unwrap();
        }
        std::fs::write(dir.join("pom.xml"), format!("<project><artifactId>m{i}</artifactId></project>")).unwrap();
    }
    let settings = MavenSettings { unlinked_projects: vec!["m1/pom.xml".into()], ..Default::default() };
    for _ in 0..3 {
        let t = std::time::Instant::now();
        UnlinkedProjects::from_model(&load_linked(tmp.path(), &settings), &settings);
        let before = t.elapsed();
        let t = std::time::Instant::now();
        UnlinkedProjects::load(tmp.path(), &settings);
        println!("whole project {before:?}, unlinked only {:?}", t.elapsed());
    }
}

#[test]
fn language_server_imports_reactor_modules_individually_once_one_is_unlinked() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    // r ─┬─ x
    //    ├─ y ─┬─ y/y1
    //    │     └─ y/y2
    //    └─ z          other/ is a separate root.
    for (dir, modules) in [
        ("r", "<modules><module>x</module><module>y</module><module>z</module></modules>"),
        ("r/x", ""),
        ("r/y", "<modules><module>y1</module><module>y2</module></modules>"),
        ("r/y/y1", ""),
        ("r/y/y2", ""),
        ("r/z", ""),
        ("other", ""),
    ] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
        std::fs::write(
            root.join(dir).join("pom.xml"),
            format!("<project><artifactId>{dir}</artifactId>{modules}</project>"),
        )
        .unwrap();
    }
    let model = load_with_repo(root, None);
    let cases: [(&[&str], Option<&[&str]>); 5] = [
        // Nothing unlinked, or whole roots: the import exclusions do it.
        (&[], None),
        (&["other/pom.xml"], None),
        (&["r/pom.xml"], None),
        // A module of a linked reactor: every other linked POM, minus the aggregators above it.
        (&["r/y/y1/pom.xml"], Some(&["other/pom.xml", "r/x/pom.xml", "r/y/y2/pom.xml", "r/z/pom.xml"])),
        (&["./r/y/pom.xml"], Some(&["other/pom.xml", "r/x/pom.xml", "r/z/pom.xml"])),
    ];
    for (unlinked, expected) in cases {
        let settings =
            MavenSettings { unlinked_projects: unlinked.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        let mut poms = UnlinkedProjects::from_model(&model, &settings).import_poms(&model);
        if let Some(poms) = &mut poms {
            poms.sort();
        }
        assert_eq!(poms, expected.map(|e| e.iter().map(|s| s.to_string()).collect::<Vec<_>>()), "{unlinked:?}");
    }
}

#[test]
fn child_module_inherits_parent_declared_plugin_prefix_and_coordinates() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("child")).unwrap();
    std::fs::write(
        root.join("pom.xml"),
        r#"<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>parent</artifactId>
  <version>1.0.0-SNAPSHOT</version>
  <packaging>pom</packaging>
  <modules><module>child</module></modules>
  <build>
    <plugins>
      <plugin>
        <groupId>io.spring.javaformat</groupId>
        <artifactId>spring-javaformat-maven-plugin</artifactId>
        <version>0.0.38</version>
      </plugin>
    </plugins>
  </build>
</project>"#,
    )
    .unwrap();
    std::fs::write(
        root.join("child/pom.xml"),
        r#"<project>
  <modelVersion>4.0.0</modelVersion>
  <parent>
    <groupId>com.example</groupId>
    <artifactId>parent</artifactId>
    <version>1.0.0-SNAPSHOT</version>
  </parent>
  <artifactId>child</artifactId>
</project>"#,
    )
    .unwrap();

    let model = load_with_repo(root, None);
    for pom in ["pom.xml", "child/pom.xml"] {
        let proj = model.projects.iter().find(|p| p.pom == pom).expect(pom);
        let plugin = proj
            .plugins
            .iter()
            .find(|p| p.prefix == "spring-javaformat")
            .unwrap_or_else(|| panic!("spring-javaformat plugin missing on {pom}: {:?}", proj.plugins));
        assert_eq!(plugin.group_id, "io.spring.javaformat");
        assert_eq!(plugin.artifact_id, "spring-javaformat-maven-plugin");
        assert_eq!(plugin.version.as_deref(), Some("0.0.38"));
    }
}
