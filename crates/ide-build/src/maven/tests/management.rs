use super::{CHILD_HEADER, PARENT_HEADER, at, canon, write_parent_child};
use crate::maven::pom::goto::{ModulePom, PomManagedDeclaration, managed_declarations};
use crate::xml;
use std::path::{Path, PathBuf};

#[test]
fn management_matches_the_classifier_that_actually_controls_the_version() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<properties>
    <active.classifier>jdk21</active.classifier>
  </properties>
  <dependencyManagement>
    <dependencies>
      <dependency>
        <groupId>com.example</groupId>
        <artifactId>api</artifactId>
        <classifier>jdk8</classifier>
        <version>8.0</version>
      </dependency>
      <dependency>
        <groupId>com.example</groupId>
        <artifactId>api</artifactId>
        <classifier>jdk21</classifier>
        <version>21.0</version>
      </dependency>
    </dependencies>
  </dependencyManagement>
</project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<dependencies>
  <dependency>
    <groupId>com.example</groupId>
    <artifactId>api</artifactId>
    <classifier>${{active.classifier}}</classifier>
  </dependency>
</dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();

    let links = managed_declarations(&text, &path, None, Vec::new);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].version.as_deref(), Some("21.0"));
    assert_eq!(links[0].target.range.start, at(&parent, "<artifactId>api</artifactId>\n        <classifier>jdk21"));
}

#[test]
fn an_imported_bom_supplies_the_gutter_target_and_version() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let bom_path = repo.join("com/example/platform-bom/1.0/platform-bom-1.0.pom");
    std::fs::create_dir_all(bom_path.parent().unwrap()).unwrap();
    let bom = r#"<project>
  <groupId>com.example</groupId>
  <artifactId>platform-bom</artifactId>
  <version>1.0</version>
  <properties><managed.version>2.3</managed.version></properties>
  <dependencyManagement>
    <dependencies>
      <dependency>
        <groupId>com.example</groupId>
        <artifactId>bom-lib</artifactId>
        <version>${managed.version}</version>
      </dependency>
    </dependencies>
  </dependencyManagement>
</project>"#;
    std::fs::write(&bom_path, bom).unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>platform-bom</artifactId>
      <version>1.0</version>
      <type>pom</type>
      <scope>import</scope>
    </dependency>
  </dependencies>
</dependencyManagement>
</project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<dependencies>
  <dependency>
    <groupId>com.example</groupId>
    <artifactId>bom-lib</artifactId>
  </dependency>
</dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let links = managed_declarations(&text, &path, Some(repo), Vec::new);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].version.as_deref(), Some("2.3"));
    assert_eq!(links[0].target.path, canon(&bom_path));
    assert_eq!(links[0].target.range.start, at(bom, "<artifactId>bom-lib"));
}

#[test]
fn an_import_without_a_version_does_not_hide_the_next_bom() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let bom_path = repo.join("com/example/platform-bom/1.0/platform-bom-1.0.pom");
    std::fs::create_dir_all(bom_path.parent().unwrap()).unwrap();
    let bom = "<project><groupId>com.example</groupId><artifactId>platform-bom</artifactId><version>1.0</version><dependencyManagement><dependencies><dependency><groupId>com.example</groupId><artifactId>lib</artifactId><version>3.0</version></dependency></dependencies></dependencyManagement></project>";
    std::fs::write(&bom_path, bom).unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<dependencyManagement><dependencies>
  <dependency><groupId>com.example</groupId><artifactId>unversioned-bom</artifactId><type>pom</type><scope>import</scope></dependency>
  <dependency><groupId>com.example</groupId><artifactId>platform-bom</artifactId><version>1.0</version><type>pom</type><scope>import</scope></dependency>
</dependencies></dependencyManagement></project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<dependencies><dependency><groupId>com.example</groupId><artifactId>lib</artifactId></dependency></dependencies></project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let links = managed_declarations(&text, &path, Some(repo), Vec::new);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].version.as_deref(), Some("3.0"));
    assert_eq!(links[0].target.path, canon(&bom_path));
}

#[test]
fn a_workspace_bom_wins_over_an_installed_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let installed = repo.join("com/example/platform-bom/1.0/platform-bom-1.0.pom");
    std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
    std::fs::write(
            &installed,
            "<project><groupId>com.example</groupId><artifactId>platform-bom</artifactId><version>1.0</version><dependencyManagement><dependencies><dependency><groupId>com.example</groupId><artifactId>lib</artifactId><version>1.0</version></dependency></dependencies></dependencyManagement></project>",
        )
        .unwrap();
    let workspace = tmp.path().join("platform-bom/pom.xml");
    std::fs::create_dir_all(workspace.parent().unwrap()).unwrap();
    let workspace_text = "<project><groupId>com.example</groupId><artifactId>platform-bom</artifactId><version>1.0</version><dependencyManagement><dependencies><dependency><groupId>com.example</groupId><artifactId>lib</artifactId><version>2.0</version></dependency></dependencies></dependencyManagement></project>";
    std::fs::write(&workspace, workspace_text).unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<dependencyManagement><dependencies>
  <dependency><groupId>com.example</groupId><artifactId>platform-bom</artifactId><version>1.0</version><type>pom</type><scope>import</scope></dependency>
</dependencies></dependencyManagement></project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<dependencies><dependency><groupId>com.example</groupId><artifactId>lib</artifactId></dependency></dependencies></project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let modules = || {
        vec![ModulePom {
            group_id: "com.example".into(),
            artifact_id: "platform-bom".into(),
            version: "1.0".into(),
            pom: workspace.clone(),
        }]
    };
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let links = managed_declarations(&text, &path, Some(repo), modules);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].version.as_deref(), Some("2.0"));
    assert_eq!(links[0].target.path, canon(&workspace));
}

/// Writes the BOM `com.example:{artifact}:1.0` with `body` to the local repository `repo`.
fn write_bom(repo: &Path, artifact: &str, body: &str) -> PathBuf {
    let path = repo.join(format!("com/example/{artifact}/1.0/{artifact}-1.0.pom"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text = format!(
        "<project><groupId>com.example</groupId><artifactId>{artifact}</artifactId><version>1.0</version>{body}</project>"
    );
    std::fs::write(&path, text).unwrap();
    path
}

fn management(entries: &str) -> String {
    format!("<dependencyManagement><dependencies>{entries}</dependencies></dependencyManagement>")
}

fn managed_lib(artifact: &str, version: &str) -> String {
    format!(
        "<dependency><groupId>demo</groupId><artifactId>{artifact}</artifactId><version>{version}</version></dependency>"
    )
}

fn bom_import(artifact: &str) -> String {
    format!(
        "<dependency><groupId>com.example</groupId><artifactId>{artifact}</artifactId><version>1.0</version><type>pom</type><scope>import</scope></dependency>"
    )
}

/// Unversioned dependencies on `demo:{artifact}`, one a line.
fn unversioned<S: AsRef<str>>(artifacts: impl IntoIterator<Item = S>) -> String {
    let entries = artifacts
        .into_iter()
        .map(|a| format!("<dependency><groupId>demo</groupId><artifactId>{}</artifactId></dependency>\n", a.as_ref()));
    format!("<dependencies>\n{}</dependencies>", entries.collect::<String>())
}

/// The version and POM of each gutter link, in document order.
fn link_sources(links: &[PomManagedDeclaration]) -> Vec<(Option<&str>, &Path)> {
    links.iter().map(|l| (l.version.as_deref(), l.target.path.as_path())).collect()
}

#[test]
fn gutter_links_parse_no_more_poms_for_more_dependencies() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let names: Vec<String> = (0..12).map(|i| format!("lib{i}")).collect();
    write_bom(&repo, "bom", &management(&names.iter().map(|n| managed_lib(n, "1.0")).collect::<String>()));
    let parent = format!("{PARENT_HEADER}{}</project>", management(&bom_import("bom")));
    let parsed = |count: usize| {
        let child = format!("{CHILD_HEADER}{}</project>", unversioned(&names[..count]));
        write_parent_child(tmp.path(), &parent, &child);
        let before = xml::PARSED.get();
        let links = managed_declarations(&child, &tmp.path().join("app/pom.xml"), Some(repo.clone()), Vec::new);
        assert_eq!(links.len(), count);
        xml::PARSED.get() - before
    };
    assert_eq!(parsed(1), parsed(12));
}

#[test]
fn gutter_links_keep_each_poms_own_properties_and_the_first_bom() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let first = write_bom(
        &repo,
        "first",
        &format!(
            "<properties><shared>bom</shared><only.bom>9</only.bom></properties>{}",
            management(&(managed_lib("both", "1") + &managed_lib("in-bom", "${shared}")))
        ),
    );
    let second = write_bom(&repo, "second", &management(&(managed_lib("both", "2") + &managed_lib("late", "2"))));
    let parent = format!(
        "{PARENT_HEADER}<properties><own.version>4</own.version></properties>{}</project>",
        management(
            &[
                bom_import("first"),
                bom_import("second"),
                managed_lib("own", "${own.version}"),
                managed_lib("leak", "${only.bom}"),
            ]
            .concat()
        )
    );
    let child = format!(
        "{CHILD_HEADER}<properties><shared>child</shared></properties>{}</project>",
        unversioned(["both", "in-bom", "late", "own", "leak", "both", "unknown"])
    );
    write_parent_child(tmp.path(), &parent, &child);
    let links = managed_declarations(&child, &tmp.path().join("app/pom.xml"), Some(repo), Vec::new);
    let parent = canon(&tmp.path().join("pom.xml"));
    let (first, second) = (canon(&first), canon(&second));
    assert_eq!(
        link_sources(&links),
        [
            (Some("1"), first.as_path()),
            (Some("bom"), first.as_path()),
            (Some("2"), second.as_path()),
            (Some("4"), parent.as_path()),
            (Some("${only.bom}"), parent.as_path()),
            (Some("1"), first.as_path()),
        ]
    );
}

#[test]
fn gutter_links_read_unsaved_text_only_for_the_pom_itself() {
    let tmp = tempfile::tempdir().unwrap();
    // A BOM module whose parent is the POM being edited: it is read from disk, as saved.
    let root = |own: &str, inherited: &str| {
        format!(
            "{PARENT_HEADER}<properties><v>{inherited}</v></properties>{}{}</project>",
            management(&(bom_import("bom") + &managed_lib("own", own))),
            unversioned(["own", "in-bom", "own"])
        )
    };
    let bom = CHILD_HEADER.replace("app", "bom") + &management(&managed_lib("in-bom", "${v}")) + "</project>";
    write_parent_child(tmp.path(), &root("saved", "saved"), &bom);
    let module = tmp.path().join("app/pom.xml");
    let modules = || {
        vec![ModulePom {
            group_id: "com.example".into(),
            artifact_id: "bom".into(),
            version: "1.0".into(),
            pom: module.clone(),
        }]
    };
    let links = managed_declarations(&root("typed", "typed"), &tmp.path().join("pom.xml"), None, modules);
    let versions: Vec<_> = links.iter().map(|l| l.version.as_deref()).collect();
    assert_eq!(versions, [Some("typed"), Some("saved"), Some("typed")]);
}

#[test]
fn gutter_links_follow_a_repository_parent_and_stop_at_a_parent_cycle() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let child = format!(
        "{}{}</project>",
        CHILD_HEADER.replace("</parent>", "<relativePath>../missing/pom.xml</relativePath></parent>"),
        unversioned(["lib", "lib"])
    );
    let installed = write_bom(&repo, "parent", &management(&managed_lib("lib", "3")));
    let path = tmp.path().join("app/pom.xml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &child).unwrap();
    let links = managed_declarations(&child, &path, Some(repo), Vec::new);
    let installed = canon(&installed);
    assert_eq!(link_sources(&links), [(Some("3"), installed.as_path()); 2]);
    assert_eq!(managed_declarations(&child, &path, None, Vec::new).len(), 0);

    // The parent names the child as its own parent.
    let parent = format!(
        "{PARENT_HEADER}<parent><groupId>com.example</groupId><artifactId>app</artifactId><version>1.0</version><relativePath>app/pom.xml</relativePath></parent>{}</project>",
        management(&managed_lib("lib", "4"))
    );
    let child = format!("{CHILD_HEADER}{}</project>", unversioned(["lib", "missing", "lib"]));
    write_parent_child(tmp.path(), &parent, &child);
    let links = managed_declarations(&child, &path, None, Vec::new);
    let parent = canon(&tmp.path().join("pom.xml"));
    assert_eq!(link_sources(&links), [(Some("4"), parent.as_path()); 2]);
}

#[test]
fn gutter_links_take_plugins_from_the_parents_not_from_boms() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let plugins =
        |entries: &str| format!("<build><pluginManagement><plugins>{entries}</plugins></pluginManagement></build>");
    let plugin = |artifact: &str, version: &str| managed_lib(artifact, version).replace("dependency>", "plugin>");
    // The BOM manages a plugin too, and a dependency whose type makes its key look like the plugin's.
    let typed = managed_lib("tool", "9").replace("</dependency>", "<type>plugin</type></dependency>");
    let body =
        management(&(managed_lib("lib", "1") + &typed)) + &plugins(&(plugin("tool", "8") + &plugin("other", "8")));
    let bom = write_bom(&repo, "bom", &body);
    write_bom(&repo, "grand", &plugins(&plugin("tool", "2")));
    let parent = format!(
        "{}{}</project>",
        CHILD_HEADER.replace("parent</artifactId>", "grand</artifactId>").replace("app", "parent"),
        management(&bom_import("bom"))
    );
    let child = format!(
        "{CHILD_HEADER}{}<build><plugins>\n{}\n{}</plugins></build></project>",
        unversioned(["lib"]),
        "<plugin><groupId>demo</groupId><artifactId>tool</artifactId></plugin>",
        "<plugin><groupId>demo</groupId><artifactId>other</artifactId></plugin>",
    );
    write_parent_child(tmp.path(), &parent, &child);
    let links = managed_declarations(&child, &tmp.path().join("app/pom.xml"), Some(repo.clone()), Vec::new);
    let grand = canon(&repo.join("com/example/grand/1.0/grand-1.0.pom"));
    assert_eq!(link_sources(&links), [(Some("1"), canon(&bom).as_path()), (Some("2"), grand.as_path())]);
}

#[test]
fn gutter_links_cover_unversioned_dependencies_and_plugins_only() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<dependencyManagement>
  <dependencies>
    <dependency><groupId>com.example</groupId><artifactId>managed-lib</artifactId><version>1.0</version></dependency>
  </dependencies>
</dependencyManagement>
<build><pluginManagement><plugins>
  <plugin><groupId>com.example</groupId><artifactId>builder</artifactId><version>2.0</version></plugin>
</plugins></pluginManagement></build>
</project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<properties><own.version>3.0</own.version></properties>
<dependencies>
  <dependency><groupId>com.example</groupId><artifactId>managed-lib</artifactId></dependency>
  <dependency><groupId>com.example</groupId><artifactId>explicit-lib</artifactId><version>3.0</version></dependency>
  <dependency><groupId>com.example</groupId><artifactId>property-lib</artifactId><version>${{own.version}}</version></dependency>
</dependencies>
<build><plugins>
  <plugin><groupId>com.example</groupId><artifactId>builder</artifactId></plugin>
</plugins></build>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let links = managed_declarations(&text, &path, None, Vec::new);
    assert_eq!(links.len(), 2);
    assert_eq!(
        links.iter().map(|l| (l.line, l.version.as_deref())).collect::<Vec<_>>(),
        [(9, Some("1.0")), (14, Some("2.0"))]
    );
    assert!(links.iter().all(|l| l.target.path == canon(&tmp.path().join("pom.xml"))));
}
