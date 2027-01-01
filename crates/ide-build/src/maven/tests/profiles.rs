use super::{CHILD_HEADER, PARENT_HEADER, canon, write, write_parent_child};
use crate::maven::MavenModel;
use crate::maven::model::activation::ProfileActivation;
use crate::maven::model::{jdk_matches, load_with, load_with_linked_jdk, load_with_repo};
use crate::maven::pom::PomNavigationOptions;
use crate::maven::pom::goto::managed_declarations_with;
use crate::maven::reactor::reactor_member_dirs;

#[test]
fn a_jdk_profile_controls_both_the_management_target_and_version() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<profiles>
  <profile>
    <id>jdk8</id>
    <activation><activeByDefault>true</activeByDefault></activation>
    <properties><managed.version>1.8</managed.version></properties>
    <dependencyManagement><dependencies>
      <dependency><groupId>com.example</groupId><artifactId>lib</artifactId><version>${{managed.version}}</version></dependency>
    </dependencies></dependencyManagement>
    <dependencies><dependency><groupId>com.example</groupId><artifactId>lib</artifactId></dependency></dependencies>
  </profile>
  <profile>
    <id>jdk21</id>
    <activation><jdk>21</jdk></activation>
    <properties><managed.version>21.0</managed.version></properties>
    <dependencyManagement><dependencies>
      <dependency><groupId>com.example</groupId><artifactId>lib</artifactId><version>${{managed.version}}</version></dependency>
    </dependencies></dependencyManagement>
  </profile>
</profiles></project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<dependencies>
  <dependency><groupId>com.example</groupId><artifactId>lib</artifactId></dependency>
</dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let options = PomNavigationOptions { jdk_version: Some(21), ..PomNavigationOptions::default() };
    let links = managed_declarations_with(&text, &path, options, Vec::new);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].version.as_deref(), Some("21.0"));
    assert_eq!(links[0].target.path, canon(&tmp.path().join("pom.xml")));

    let jdk8 = managed_declarations_with(
        &text,
        &path,
        PomNavigationOptions { jdk_version: Some(8), ..PomNavigationOptions::default() },
        Vec::new,
    );
    assert_eq!(jdk8[0].version.as_deref(), Some("1.8"));

    let selected = managed_declarations_with(
        &text,
        &path,
        PomNavigationOptions { profiles: vec!["jdk21".into()], ..PomNavigationOptions::default() },
        Vec::new,
    );
    assert_eq!(selected[0].version.as_deref(), Some("21.0"));
}

#[test]
fn jdk_profile_activation_supports_ranges_and_negation() {
    assert!(jdk_matches("21", Some(21)));
    assert!(jdk_matches("1.8", Some(8)));
    assert!(jdk_matches("[17,)", Some(21)));
    assert!(!jdk_matches("[17,21)", Some(21)));
    assert!(jdk_matches("![17,)", Some(8)));
}

#[test]
fn jdk_activated_profiles_contribute_modules_to_the_build_model() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("jdk21")).unwrap();
    std::fs::write(tmp.path().join("jdk21/pom.xml"), "<project><artifactId>jdk21</artifactId></project>").unwrap();
    std::fs::write(
            tmp.path().join("pom.xml"),
            r#"<project><groupId>com.example</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging>
<profiles><profile><id>jdk21</id><activation><jdk>21</jdk></activation><modules><module>jdk21</module></modules></profile></profiles>
</project>"#,
        )
        .unwrap();
    let off = load_with_linked_jdk(tmp.path(), None, &[], Some(17), &[]);
    assert!(!off.projects.iter().any(|project| project.artifact_id == "jdk21"));
    let on = load_with_linked_jdk(tmp.path(), None, &[], Some(21), &[]);
    assert!(on.projects.iter().any(|project| project.artifact_id == "jdk21"));
}

#[test]
fn jdk_profile_properties_select_modules_and_record_the_resolved_range() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project><artifactId>root</artifactId><packaging>pom</packaging>
              <properties><min.jdk>21</min.jdk></properties>
              <profiles><profile><id>modern</id>
                <activation><jdk>[${min.jdk},)</jdk></activation>
                <modules><module>modern</module></modules>
              </profile></profiles>
            </project>"#,
    );
    write(root, "modern/pom.xml", "<project><artifactId>modern</artifactId></project>");
    let load = |jdk| load_with_linked_jdk(root, None, &[], Some(jdk), &[]);
    let off = load(17);
    assert!(off.projects[0].modules.is_empty());
    assert!(off.jdk_activations.is_empty());
    let on = load(21);
    assert_eq!(on.projects[0].modules, ["modern/pom.xml"]);
    assert!(on.jdk_activations.contains("[21,)"));
}

#[test]
fn java_specification_version_activates_the_matching_maven_module() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging>
              <profiles>
                <profile><id>legacy</id><activation><property><name>java.specification.version</name><value>1.8</value></property></activation>
                  <modules><module>legacy</module></modules></profile>
                <profile><id>modern</id><activation><property><name>java.specification.version</name><value>25</value></property></activation>
                  <modules><module>modern</module></modules></profile>
              </profiles>
            </project>"#,
    );
    write(root, "legacy/pom.xml", "<project><artifactId>legacy</artifactId></project>");
    write(root, "modern/pom.xml", "<project><artifactId>modern</artifactId></project>");
    let modules = |jdk| load_with_linked_jdk(root, None, &[], jdk, &[]).projects[0].modules.clone();
    assert_eq!(modules(Some(8)), ["legacy/pom.xml"]);
    assert_eq!(modules(Some(25)), ["modern/pom.xml"]);
    assert!(modules(None).is_empty());
    write(root, ".mvn/maven.config", "-Djava.specification.version=1.8\n");
    assert_eq!(modules(Some(25)), ["legacy/pom.xml"]);
}

/// The `<os><family>` of the machine running the tests.
fn os_family() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "mac"
    } else {
        "unix"
    }
}

#[test]
fn profiles_maven_turns_on_by_itself_bring_their_modules() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let family = os_family();
    write(
        root,
        "pom.xml",
        &format!(
            r#"<project><groupId>demo</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging>
              <modules><module>core</module></modules>
              <properties><docs>docs-src</docs></properties>
              <profiles>
                <profile><id>dev</id><activation><activeByDefault>true</activeByDefault></activation><modules><module>dev</module></modules></profile>
                <profile><id>full</id><activation><property><name>!quick</name></property></activation><modules><module>extras</module></modules></profile>
                <profile><id>flavor</id><activation><property><name>flavor</name><value>x</value></property></activation><modules><module>flavored</module></modules></profile>
                <profile><id>native</id><activation><os><family>{family}</family></os></activation><modules><module>native</module></modules></profile>
                <profile><id>as400</id><activation><os><family>os/400</family></os></activation><modules><module>as400</module></modules></profile>
                <profile><id>with-docs</id><activation><file><exists>${{basedir}}/${{docs}}</exists></file></activation><modules><module>docs</module></modules></profile>
                <profile><id>unlocked</id><activation><file><missing>build.lock</missing></file></activation><modules><module>unlocked</module></modules></profile>
                <profile><id>modern</id><activation><jdk>[17,)</jdk></activation><modules><module>modern</module></modules></profile>
                <profile><id>future</id><activation><os><family>{family}</family></os><jdk>[30,)</jdk></activation><modules><module>future</module></modules></profile>
                <profile><id>ci</id><modules><module>it</module></modules></profile>
              </profiles>
            </project>"#
        ),
    );
    for m in ["core", "dev", "extras", "flavored", "native", "as400", "docs", "unlocked", "modern", "future", "it"] {
        write(root, &format!("{m}/pom.xml"), &format!("<project><artifactId>{m}</artifactId></project>"));
    }
    std::fs::create_dir(root.join("docs-src")).unwrap();
    write(root, ".mvn/maven.config", "-Pci\n-Dflavor=x\n");
    let dirs = |m: &MavenModel| m.projects.iter().map(|p| p.dir.clone()).collect::<Vec<_>>();
    let on =
        |m: &MavenModel| m.profiles.iter().filter(|p| p.active_by_default).map(|p| p.id.clone()).collect::<Vec<_>>();

    // The reactor `mvn validate` builds from these POMs on JDK 21: every condition of a
    // profile has to hold, and `dev` steps aside because other profiles of its POM are on.
    let model = load_with_linked_jdk(root, None, &[], Some(21), &[]);
    assert_eq!(dirs(&model), ["", "core", "extras", "flavored", "native", "docs", "unlocked", "modern", "it"]);
    assert_eq!(on(&model), ["full", "flavor", "native", "with-docs", "unlocked", "modern", "ci"]);

    write(root, ".mvn/maven.config", "-Dquick\n");
    std::fs::write(root.join("build.lock"), "").unwrap();
    let model = load_with_linked_jdk(root, None, &["!native".into(), "!with-docs".into()], Some(11), &[]);
    assert_eq!(dirs(&model), ["", "core", "dev"]);
    assert_eq!(on(&model), ["dev"]);
}

#[test]
fn packaging_profiles_use_the_module_being_built() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version><packaging>pom</packaging>
              <name>parent-${flavor}</name><properties><flavor>base</flavor></properties>
              <modules><module>api</module><module>web</module></modules>
              <profiles>
                <profile><id>lib</id><activation><property><name>packaging</name><value>jar</value></property></activation>
                  <properties><flavor>lib</flavor></properties></profile>
                <profile><id>web</id><activation><property><name>packaging</name><value>war</value></property></activation>
                  <properties><flavor>web</flavor></properties></profile>
              </profiles>
            </project>"#,
    );
    for (id, packaging) in [("api", ""), ("web", "<packaging>war</packaging>")] {
        write(
            root,
            &format!("{id}/pom.xml"),
            &format!(
                r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
                  <artifactId>{id}</artifactId>{packaging}<name>{id}-${{flavor}}</name></project>"#
            ),
        );
    }
    let names = |profiles: &[String]| {
        load_with(root, None, profiles).projects.into_iter().map(|p| p.display_name).collect::<Vec<_>>()
    };
    assert_eq!(names(&[]), ["parent-base", "api-lib", "web-web"]);
    assert_eq!(names(&["!web".into()]), ["parent-base", "api-lib", "web-base"]);
    write(root, ".mvn/maven.config", "-Dpackaging=war\n");
    assert_eq!(names(&[]), ["parent-web", "api-web", "web-web"]);
}

#[test]
fn packaging_profiles_select_reactor_modules() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project><artifactId>root</artifactId><packaging>pom</packaging>
              <profiles><profile><id>all</id><activation><property><name>packaging</name><value>pom</value></property></activation>
                <modules><module>child</module></modules></profile></profiles></project>"#,
    );
    write(root, "child/pom.xml", "<project><artifactId>child</artifactId></project>");
    assert!(reactor_member_dirs(root, &ProfileActivation::default()).contains(&canon(&root.join("child"))));
    assert_eq!(load_with_repo(root, None).projects[0].modules, ["child/pom.xml"]);
}

#[test]
fn profile_files_interpolate_packaging_and_its_user_override() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project><artifactId>root</artifactId><packaging>pom</packaging><profiles>
              <profile><id>match</id><activation><file><exists>flags/${packaging}.enabled</exists></file></activation>
                <modules><module>match</module></modules></profile>
              <profile><id>fallback</id><activation><file><missing>flags/${packaging}.enabled</missing></file></activation>
                <modules><module>fallback</module></modules></profile>
            </profiles></project>"#,
    );
    for id in ["match", "fallback"] {
        write(root, &format!("{id}/pom.xml"), &format!("<project><artifactId>{id}</artifactId></project>"));
    }
    let modules = || load_with_repo(root, None).projects[0].modules.clone();
    assert_eq!(modules(), ["fallback/pom.xml"]);
    write(root, "flags/pom.enabled", "");
    assert_eq!(modules(), ["match/pom.xml"]);
    assert!(reactor_member_dirs(root, &ProfileActivation::default()).contains(&canon(&root.join("match"))));
    write(root, ".mvn/maven.config", "-Dpackaging=war\n");
    assert_eq!(modules(), ["fallback/pom.xml"]);
}

#[test]
fn a_parent_profile_activated_by_a_file_looks_at_each_module() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version><packaging>pom</packaging>
              <modules><module>app</module><module>docs</module></modules>
              <profiles><profile><id>java</id><activation><file><exists>src/main/java</exists></file></activation>
                <dependencies><dependency><groupId>org.slf4j</groupId><artifactId>slf4j-api</artifactId><version>2.0.16</version></dependency></dependencies>
              </profile></profiles>
            </project>"#,
    );
    for m in ["app", "docs"] {
        write(
            root,
            &format!("{m}/pom.xml"),
            &format!(
                "<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent><artifactId>{m}</artifactId></project>"
            ),
        );
    }
    std::fs::create_dir_all(root.join("app/src/main/java")).unwrap();
    let model = load_with_linked_jdk(root, None, &[], None, &[]);
    let slf4j = |dir: &str| {
        model.projects.iter().find(|p| p.dir == dir).unwrap().dependencies.iter().any(|d| d.artifact_id == "slf4j-api")
    };
    // As in Maven, a parent's file condition is checked in the folder of the module being built.
    assert!(slf4j("app"));
    assert!(!slf4j("docs"));
    assert!(!slf4j(""));
}
