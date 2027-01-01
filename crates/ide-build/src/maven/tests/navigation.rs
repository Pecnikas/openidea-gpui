use super::{CHILD_HEADER, PARENT_HEADER, at, canon, write_parent_child, write_pom};
use crate::maven::pom::goto::{
    ModulePom, PomGoto, PomGotoKind, goto_declaration, goto_declaration_in, managed_declarations,
    managed_declarations_with,
};
use crate::maven::pom::usages::{property_name_at, property_usages_in};
use crate::maven::pom::{PomNavigationOptions, pos_at};
use ide_core::{Pos, Range};
use std::path::Path;

#[test]
fn a_property_reference_finds_its_definition_in_the_same_pom() {
    let text = format!(
        r#"{CHILD_HEADER}<properties>
    <example.version>1.2.3</example.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>lib</artifactId>
      <version>${{example.version}}</version>
    </dependency>
  </dependencies>
</project>"#
    );
    let path = Path::new("/tmp/pom.xml");
    let goto = goto_declaration(&text, path, at(&text, "${example.version}"), None).unwrap();
    assert_eq!(goto.kind, PomGotoKind::Property);
    assert_eq!(goto.label, "example.version");
    assert_eq!(goto.path, path);
    let from = text.find("<example.version>").unwrap() + "<example.version>".len();
    let to = text.find("</example.version>").unwrap();
    assert_eq!(goto.range, Range::new(pos_at(&text, from), pos_at(&text, to)));
}

#[test]
fn a_custom_project_property_is_found_like_a_plain_one() {
    let text = format!(
        r#"{CHILD_HEADER}<properties>
    <project.port>8001</project.port>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>lib</artifactId>
      <version>${{project.port}}</version>
    </dependency>
  </dependencies>
</project>"#
    );
    let path = Path::new("/tmp/pom.xml");
    let goto = goto_declaration(&text, path, at(&text, "${project.port}"), None).unwrap();
    assert_eq!(goto.kind, PomGotoKind::Property);
    assert_eq!(goto.label, "project.port");
    assert_eq!(goto.path, path);
    let from = text.find("<project.port>").unwrap() + "<project.port>".len();
    let to = text.find("</project.port>").unwrap();
    assert_eq!(goto.range, Range::new(pos_at(&text, from), pos_at(&text, to)));
    // `${project.basedir}` has no element and no custom property: still nothing.
    let basedir = text.replace("${project.port}", "${project.basedir}");
    assert_eq!(goto_declaration(&basedir, path, at(&basedir, "${project.basedir}"), None), None);
}

#[test]
fn the_bare_builtin_shorthand_resolves_to_the_coordinate_and_a_custom_property_wins() {
    let text = format!(
        r#"{CHILD_HEADER}<artifactId>app</artifactId>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>lib</artifactId>
    </dependency>
  </dependencies>
  <properties>
    <groupId>custom</groupId>
  </properties>
  <description>${{artifactId}}-${{groupId}} docs</description>
</project>"#
    );
    let path = Path::new("/tmp/pom.xml");
    // `@artifactId@` in a filtered resource resolves to the own coordinate.
    let goto = goto_declaration(&text, path, at(&text, "${artifactId}"), None).unwrap();
    assert_eq!(goto.label, "artifactId");
    let from = text.find("<artifactId>app").unwrap() + "<artifactId>".len();
    assert_eq!(goto.range.start, pos_at(&text, from));
    // A custom property of the bare name wins over the shorthand. The click
    // sits inside the reference: the second one's `$` is behind the first's
    // closing `}`, which `property_ref_at` does not take for the `$` itself.
    let goto = goto_declaration(&text, path, at(&text, "groupId} docs"), None).unwrap();
    assert_eq!(goto.label, "groupId");
    let from = text.find("<groupId>custom").unwrap() + "<groupId>".len();
    assert_eq!(goto.range.start, pos_at(&text, from));
}

#[test]
fn an_inherited_property_reference_finds_its_definition_in_the_parent_pom() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<properties>
    <example.version>1.2.3</example.version>
  </properties>
</project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<dependencies>
  <dependency>
    <groupId>com.example</groupId>
    <artifactId>lib</artifactId>
    <version>${{example.version}}</version>
  </dependency>
</dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let goto = goto_declaration(&text, &path, at(&text, "${example.version}"), None).unwrap();
    assert_eq!(goto.kind, PomGotoKind::Property);
    assert_eq!(goto.path, canon(&tmp.path().join("pom.xml")));
    let from = parent.find("<example.version>").unwrap() + "<example.version>".len();
    assert_eq!(goto.range.start, pos_at(&parent, from));
}

#[test]
fn a_child_property_wins_over_the_parent_s_definition() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<properties>
    <example.version>1.0.0</example.version>
  </properties>
</project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<properties>
    <example.version>2.0.0</example.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>lib</artifactId>
      <version>${{example.version}}</version>
    </dependency>
  </dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let goto = goto_declaration(&text, &path, at(&text, "${example.version}"), None).unwrap();
    assert_eq!(goto.path, canon(&path), "the child's own definition");
    let from = text.find("<example.version>").unwrap() + "<example.version>".len();
    let to = text.find("</example.version>").unwrap();
    assert_eq!(goto.range, Range::new(pos_at(&text, from), pos_at(&text, to)));
    assert_eq!(&text[from..to], "2.0.0");
}

#[test]
fn a_managed_dependency_reference_finds_the_managing_declaration_in_the_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<properties>
    <example.version>1.2.3</example.version>
  </properties>
  <dependencyManagement>
    <dependencies>
      <dependency>
        <groupId>com.example</groupId>
        <artifactId>example-lib</artifactId>
        <version>${{example.version}}</version>
      </dependency>
    </dependencies>
  </dependencyManagement>
</project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<dependencies>
  <dependency>
    <groupId>com.example</groupId>
    <artifactId>example-lib</artifactId>
  </dependency>
</dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let goto = goto_declaration(&text, &path, at(&text, "<artifactId>example-lib"), None).unwrap();
    assert_eq!(goto.kind, PomGotoKind::ManagedDependency);
    assert_eq!(goto.label, "com.example:example-lib");
    assert_eq!(goto.path, canon(&tmp.path().join("pom.xml")));
    let from = parent.find("<artifactId>example-lib</artifactId>").unwrap();
    let to = from + "<artifactId>example-lib</artifactId>".len();
    assert_eq!(goto.range, Range::new(pos_at(&parent, from), pos_at(&parent, to)));
}

#[test]
fn a_managed_plugin_reference_finds_the_managing_declaration_in_the_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<build>
  <pluginManagement>
    <plugins>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-compiler-plugin</artifactId>
        <version>3.13.0</version>
      </plugin>
    </plugins>
  </pluginManagement>
</build>
</project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<build>
  <plugins>
    <plugin>
      <artifactId>maven-compiler-plugin</artifactId>
    </plugin>
  </plugins>
</build>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let goto = goto_declaration(&text, &path, at(&text, "<artifactId>maven-compiler-plugin"), None).unwrap();
    assert_eq!(goto.kind, PomGotoKind::ManagedPlugin);
    assert_eq!(goto.label, "org.apache.maven.plugins:maven-compiler-plugin");
    assert_eq!(goto.path, canon(&tmp.path().join("pom.xml")));
}

#[test]
fn an_inherited_property_is_found_in_a_parent_pom_of_the_local_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repository");
    let parent_dir = repo.join("com/example/parent/1.0");
    std::fs::create_dir_all(&parent_dir).unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<properties>
    <example.version>1.2.3</example.version>
  </properties>
</project>"#
    );
    std::fs::write(parent_dir.join("parent-1.0.pom"), &parent).unwrap();
    let child = format!(
        r#"{CHILD_HEADER}<dependencies>
  <dependency>
    <groupId>com.example</groupId>
    <artifactId>lib</artifactId>
    <version>${{example.version}}</version>
  </dependency>
</dependencies>
</project>"#
    );
    let path = tmp.path().join("app/pom.xml");
    std::fs::create_dir_all(tmp.path().join("app")).unwrap();
    std::fs::write(&path, &child).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let goto = goto_declaration(&text, &path, at(&text, "${example.version}"), Some(repo)).unwrap();
    assert_eq!(goto.kind, PomGotoKind::Property);
    assert_eq!(goto.path, canon(&parent_dir.join("parent-1.0.pom")));
    assert_eq!(
        goto.range.start,
        pos_at(&parent, parent.find("<example.version>").unwrap() + "<example.version>".len())
    );
}

#[test]
fn project_version_resolves_to_the_first_pom_declaring_its_own_version() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(r#"{PARENT_HEADER}<packaging>pom</packaging></project>"#);
    let child = format!(
        r#"{CHILD_HEADER}<dependencies>
  <dependency>
    <groupId>com.example</groupId>
    <artifactId>lib</artifactId>
    <version>${{project.version}}</version>
  </dependency>
</dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let goto = goto_declaration(&text, &path, at(&text, "${project.version}"), None).unwrap();
    assert_eq!(goto.path, canon(&tmp.path().join("pom.xml")), "the child has no own <version>");
    assert_eq!(goto.range.start, pos_at(&parent, parent.find("<version>").unwrap() + "<version>".len()));
}

#[test]
fn property_usages_finds_definitions_and_references() {
    let pom = "<project>\n  <properties>\n    <commons.version>3.14.0</commons.version>\n  </properties>\n  <dependencies>\n    <dependency>\n      <version>${commons.version}</version>\n    </dependency>\n    <plugin>\n      <version>${commons.version}</version>\n    </plugin>\n  </dependencies>\n</project>";
    let at = pom.find("${commons.version}").unwrap();
    let line = pom[..at].matches('\n').count() as u32;
    let col = pom[..at].rsplit('\n').next().unwrap().encode_utf16().count() as u32;
    let pos = Pos::new(line, col + 3);
    assert_eq!(property_name_at(pom, pos).as_deref(), Some("commons.version"));
    let decl_line = pom.find("<commons.version>").unwrap();
    let decl_pos = Pos::new(
        pom[..decl_line].matches('\n').count() as u32,
        pom[..decl_line + 4].rsplit('\n').next().unwrap().encode_utf16().count() as u32,
    );
    assert_eq!(property_name_at(pom, decl_pos).as_deref(), Some("commons.version"));
    assert_eq!(property_name_at(pom, Pos::new(0, 0)), None);

    let usages = property_usages_in(pom, "commons.version");
    assert_eq!(usages.len(), 3);
    assert_eq!(usages[0].start.line, 2);
    assert_eq!(usages[0].start.col, 5);
    assert_eq!(usages[0].end.col, 5 + "commons.version".len() as u32);
    assert_eq!(usages[1].start.line, 6);
    assert_eq!(usages[2].start.line, 9);
    assert!(property_usages_in(pom, "other.version").is_empty());
}

#[test]
fn property_usages_treat_pom_and_project_prefixes_as_aliases_both_ways() {
    let pom = "<project>\n  <name>App</name>\n  <properties>\n    <version>${pom.version}</version>\n  </properties>\n</project>";
    assert_eq!(property_usages_in(pom, "pom.version").len(), 1);
    assert_eq!(property_usages_in(pom, "project.version").len(), 1);
    assert!(property_usages_in(pom, "project.other").is_empty());
}

#[test]
fn property_navigation_lands_before_the_value_not_before_the_tag() {
    let text = format!(
        r#"{CHILD_HEADER}<properties>
    <commons-lang3.version>  3.22.0  </commons-lang3.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>org.apache.commons</groupId>
      <artifactId>commons-lang3</artifactId>
      <version>${{commons-lang3.version}}</version>
    </dependency>
  </dependencies>
</project>"#
    );
    let goto = goto_declaration(&text, Path::new("/tmp/pom.xml"), at(&text, "${commons-lang3.version}"), None).unwrap();
    assert_eq!(goto.kind, PomGotoKind::Property);
    let value_start = text.find("3.22.0").unwrap();
    let value_end = value_start + "3.22.0".len();
    assert_eq!(goto.range, Range::new(pos_at(&text, value_start), pos_at(&text, value_end)));
}

#[test]
fn clicks_without_a_resolvable_declaration_find_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>managed-lib</artifactId>
      <version>1.0</version>
    </dependency>
  </dependencies>
</dependencyManagement>
</project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<dependencies>
  <dependency>
    <groupId>com.example</groupId>
    <artifactId>direct-lib</artifactId>
    <version>${{missing.key}}</version>
  </dependency>
  <dependency>
    <groupId>com.example</groupId>
    <artifactId>other-lib</artifactId>
    <version>2.0</version>
  </dependency>
</dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    // The property is declared nowhere along the chain.
    assert_eq!(goto_declaration(&text, &path, at(&text, "${missing.key}"), None), None);
    // The dependency names its own version and no local repository has its POM.
    assert_eq!(goto_declaration(&text, &path, at(&text, "<artifactId>other-lib"), None), None);
    // A management entry declares the version; its artifact's POM is not at hand either.
    let parent_path = tmp.path().join("pom.xml");
    let parent_text = std::fs::read_to_string(&parent_path).unwrap();
    assert_eq!(goto_declaration(&parent_text, &parent_path, at(&parent_text, "<artifactId>managed-lib"), None), None);
    // Offsets beyond the document, and non-POM documents, find nothing.
    assert_eq!(goto_declaration(&text, &path, Pos::new(999, 0), None), None);
    assert_eq!(goto_declaration("<project></project>", &path, Pos::new(0, 3), None), None);
}

#[test]
fn an_explicit_version_never_falls_back_to_management() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<dependencyManagement>
  <dependencies>
    <dependency><groupId>com.example</groupId><artifactId>lib</artifactId><version>1.0</version></dependency>
  </dependencies>
</dependencyManagement>
</project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<dependencies>
  <dependency>
    <groupId>com.example</groupId>
    <artifactId>lib</artifactId>
    <version>2.0</version>
  </dependency>
</dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(goto_declaration(&text, &path, at(&text, "lib</artifactId>"), None), None);
}

#[test]
fn packaging_profiles_supply_managed_versions_and_property_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<packaging>pom</packaging><profiles><profile><id>web</id>
              <activation><property><name>packaging</name><value>war</value></property></activation>
              <properties><web.version>2.0</web.version></properties>
              <dependencyManagement><dependencies><dependency>
                <groupId>demo</groupId><artifactId>lib</artifactId><version>${{web.version}}</version>
              </dependency></dependencies></dependencyManagement>
            </profile></profiles></project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<packaging>war</packaging><name>Web ${{web.version}}</name>
              <dependencies><dependency><groupId>demo</groupId><artifactId>lib</artifactId></dependency></dependencies></project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let path = tmp.path().join("app/pom.xml");
    let links = managed_declarations_with(&child, &path, PomNavigationOptions::default(), Vec::new);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].version.as_deref(), Some("2.0"));
    let target = goto_declaration(&child, &path, at(&child, "${web.version}"), None).unwrap();
    assert_eq!(target.path, canon(&tmp.path().join("pom.xml")));
}

#[test]
fn a_module_is_matched_by_group_artifact_and_version() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(r#"{PARENT_HEADER}</project>"#);
    let child = format!(
        r#"{CHILD_HEADER}<dependencies>
  <dependency><groupId>com.example</groupId><artifactId>core</artifactId><version>1.0</version></dependency>
</dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let v2 = tmp.path().join("core-v2/pom.xml");
    let v1 = tmp.path().join("core-v1/pom.xml");
    for (path, version) in [(&v2, "2.0"), (&v1, "1.0")] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
                path,
                format!(
                    "<project><groupId>com.example</groupId><artifactId>core</artifactId><version>{version}</version></project>"
                ),
            )
            .unwrap();
    }
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let modules = || {
        vec![
            ModulePom {
                group_id: "com.example".into(),
                artifact_id: "core".into(),
                version: "2.0".into(),
                pom: v2.clone(),
            },
            ModulePom {
                group_id: "com.example".into(),
                artifact_id: "core".into(),
                version: "1.0".into(),
                pom: v1.clone(),
            },
        ]
    };
    let goto = goto_declaration_in(&text, &path, at(&text, "core</artifactId>"), None, modules).unwrap();
    assert_eq!(goto.path, v1);
}

#[test]
fn a_managed_reactor_module_opens_its_pom_and_keeps_a_management_gutter() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>core</artifactId>
      <version>2.0</version>
    </dependency>
  </dependencies>
</dependencyManagement>
</project>"#
    );
    let child = format!(
        r#"{CHILD_HEADER}<dependencies>
  <dependency>
    <groupId>com.example</groupId>
    <artifactId>core</artifactId>
  </dependency>
</dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let core = tmp.path().join("core/pom.xml");
    std::fs::create_dir_all(core.parent().unwrap()).unwrap();
    std::fs::write(
        &core,
        "<project><groupId>com.example</groupId><artifactId>core</artifactId><version>2.0</version></project>",
    )
    .unwrap();
    let modules = || {
        vec![ModulePom {
            group_id: "com.example".into(),
            artifact_id: "core".into(),
            version: "2.0".into(),
            pom: core.clone(),
        }]
    };

    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let goto = goto_declaration_in(&text, &path, at(&text, "core</artifactId>"), None, modules).unwrap();
    assert_eq!((goto.path.as_path(), goto.kind), (core.as_path(), PomGotoKind::ArtifactPom));

    let links = managed_declarations(&text, &path, None, modules);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].version.as_deref(), Some("2.0"));
    assert_eq!(links[0].target.path, canon(&tmp.path().join("pom.xml")));
    assert_eq!(links[0].target.kind, PomGotoKind::ManagedDependency);
}

#[test]
fn a_module_entry_opens_the_modules_pom() {
    let tmp = tempfile::tempdir().unwrap();
    let core = write_pom(tmp.path(), "core/pom.xml", "core");
    let alt = write_pom(tmp.path(), "tools/pom-alt.xml", "tools");
    let sibling = write_pom(tmp.path(), "sibling/pom.xml", "sibling");
    let util = write_pom(tmp.path(), "root/libs/util/pom.xml", "util");
    let next = write_pom(tmp.path(), "root/next/pom.xml", "next");
    let text = r#"<project>
  <artifactId>root</artifactId>
  <properties><libs.dir>libs</libs.dir></properties>
  <modules>
    <module>../core</module>
    <module>../tools/pom-alt.xml</module>
    <module>../sibling/</module>
    <module>missing</module>
  </modules>
  <subprojects><subproject>next</subproject></subprojects>
  <profiles>
    <profile>
      <id>extra</id>
      <modules><module>${libs.dir}/util</module></modules>
    </profile>
  </profiles>
</project>"#;
    let path = write_pom(tmp.path(), "root/pom.xml", "root");
    std::fs::write(&path, text).unwrap();
    let goto = |needle: &str| {
        goto_declaration(text, &path, at(text, needle), None).map(|g| PomGoto { path: canon(&g.path), ..g })
    };

    let found = goto("core</module>").unwrap();
    assert_eq!((found.path.as_path(), found.kind), (core.as_path(), PomGotoKind::ArtifactPom));
    assert_eq!(found.label, "../core");
    let artifact_id = "<artifactId>core</artifactId>";
    assert_eq!(found.range.start, at(&std::fs::read_to_string(&core).unwrap(), artifact_id));
    assert_eq!(goto("pom-alt.xml</module>").unwrap().path, alt);
    assert_eq!(goto("sibling/</module>").unwrap().path, sibling);
    assert_eq!(goto("next</subproject>").unwrap().path, next);
    // A profile's module, interpolated with the POM's properties; the reference itself
    // still goes to the property.
    assert_eq!(goto("/util</module>").unwrap().path, util);
    assert_eq!(goto("libs.dir}/util").unwrap().kind, PomGotoKind::Property);
    // A module whose POM does not exist has nothing to open, and an empty entry is not
    // the POM itself.
    assert_eq!(goto("missing</module>"), None);
    let empty = text.replace("<module>missing</module>", "<module> </module>");
    assert_eq!(goto_declaration(&empty, &path, at(&empty, " </module>"), None), None);
}

#[test]
fn a_module_element_outside_the_modules_list_is_not_a_module_entry() {
    let tmp = tempfile::tempdir().unwrap();
    write_pom(tmp.path(), "core/pom.xml", "core");
    let text = r#"<project>
  <artifactId>root</artifactId>
  <build><plugins><plugin>
    <artifactId>some-plugin</artifactId>
    <configuration><modules><module>core</module></modules></configuration>
  </plugin></plugins></build>
  <module>core</module>
</project>"#;
    let path = tmp.path().join("pom.xml");
    std::fs::write(&path, text).unwrap();
    let goto = |needle: &str| goto_declaration(text, &path, at(text, needle), None);
    assert_eq!(goto("core</module></modules></configuration>"), None);
    assert_eq!(goto("core</module>\n</project>"), None);
}

#[test]
fn a_parent_module_in_the_workspace_wins_over_its_installed_pom() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("app");
    let parent = tmp.path().join("parent/pom.xml");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(parent.parent().unwrap()).unwrap();
    let child = r#"<project>
  <parent>
    <groupId>com.example</groupId>
    <artifactId>parent</artifactId>
    <version>1.0</version>
    <relativePath/>
  </parent>
  <artifactId>app</artifactId>
</project>"#;
    std::fs::write(app.join("pom.xml"), child).unwrap();
    let parent_text =
        "<project><groupId>com.example</groupId><artifactId>parent</artifactId><version>1.0</version></project>";
    std::fs::write(&parent, parent_text).unwrap();
    let modules = || {
        vec![ModulePom {
            group_id: "com.example".into(),
            artifact_id: "parent".into(),
            version: "1.0".into(),
            pom: parent.clone(),
        }]
    };

    let path = app.join("pom.xml");
    let goto = goto_declaration_in(child, &path, at(child, "parent</artifactId>"), None, modules).unwrap();
    assert_eq!(goto.path, parent);
    assert_eq!(goto.range.start, at(parent_text, "<artifactId>parent"));
}

#[test]
fn artifacts_go_to_their_own_pom_in_the_project_or_the_local_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let bom_dir = repo.join("com/alibaba/cloud/spring-cloud-alibaba-dependencies/2.2.6.RELEASE");
    std::fs::create_dir_all(&bom_dir).unwrap();
    let bom = "<project>\n  <groupId>com.alibaba.cloud</groupId>\n  <artifactId>spring-cloud-alibaba-dependencies</artifactId>\n</project>";
    std::fs::write(bom_dir.join("spring-cloud-alibaba-dependencies-2.2.6.RELEASE.pom"), bom).unwrap();
    let parent = format!(
        r#"{PARENT_HEADER}<properties><alibaba.version>2.2.6.RELEASE</alibaba.version></properties>
<dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>com.alibaba.cloud</groupId>
      <artifactId>spring-cloud-alibaba-dependencies</artifactId>
      <version>${{alibaba.version}}</version>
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
    <artifactId>core</artifactId>
    <version>1.0</version>
  </dependency>
</dependencies>
</project>"#
    );
    write_parent_child(tmp.path(), &parent, &child);
    let core = tmp.path().join("core/pom.xml");
    std::fs::create_dir_all(core.parent().unwrap()).unwrap();
    std::fs::write(&core, "<project>\n  <groupId>com.example</groupId>\n  <artifactId>core</artifactId>\n</project>")
        .unwrap();
    let modules = || {
        vec![ModulePom {
            group_id: "com.example".into(),
            artifact_id: "core".into(),
            version: "1.0".into(),
            pom: core.clone(),
        }]
    };

    // A BOM import in <dependencyManagement> opens the BOM from the local repository.
    let parent_path = tmp.path().join("pom.xml");
    let parent_text = std::fs::read_to_string(&parent_path).unwrap();
    let at_bom = at(&parent_text, "spring-cloud-alibaba-dependencies<");
    let goto = goto_declaration_in(&parent_text, &parent_path, at_bom, Some(repo.clone()), modules).unwrap();
    assert_eq!(goto.path, bom_dir.join("spring-cloud-alibaba-dependencies-2.2.6.RELEASE.pom"));
    assert_eq!(goto.kind, PomGotoKind::ArtifactPom);
    assert_eq!(goto.range.start, pos_at(bom, bom.find("<artifactId>").unwrap()));

    // A dependency on a project module opens the module's POM.
    let path = tmp.path().join("app/pom.xml");
    let text = std::fs::read_to_string(&path).unwrap();
    let goto = goto_declaration_in(&text, &path, at(&text, "core</artifactId>"), Some(repo.clone()), modules).unwrap();
    assert_eq!((goto.path.as_path(), goto.label.as_str()), (core.as_path(), "com.example:core"));

    // The <parent> section opens the parent POM.
    let goto = goto_declaration_in(&text, &path, at(&text, "parent</artifactId>"), Some(repo), modules).unwrap();
    assert_eq!(goto.path, canon(&parent_path));
    assert_eq!(goto.kind, PomGotoKind::ArtifactPom);
}

#[test]
fn a_property_reference_after_non_ascii_text_is_still_found() {
    let text = format!(
        r#"{CHILD_HEADER}<properties>
    <!-- `Версия сборки: сборка 2026` -->
    <example.version>1.2.3</example.version>
  </properties>
  <dependencies>
    <dependency>
      <groupId>com.example</groupId>
      <artifactId>lib</artifactId>
      <!-- `Проверка: ссылка на свойство` -->
      <version>${{example.version}}</version>
    </dependency>
  </dependencies>
</project>"#
    );
    let path = Path::new("/tmp/pom.xml");
    let goto = goto_declaration(&text, path, at(&text, "${example.version}"), None).unwrap();
    assert_eq!(goto.kind, PomGotoKind::Property);
    assert_eq!(goto.path, path);
}
