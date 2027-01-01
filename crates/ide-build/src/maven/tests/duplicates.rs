use crate::maven::effective::effective_pom_project;
use crate::maven::pom::PomNavigationOptions;
use crate::maven::pom::duplicates::{duplicate_dependencies, duplicate_dependencies_with};
use crate::maven::pom::problems::{PomModelProblemKind, pom_model_problems};
use crate::maven::pom::undefined::undefined_properties;
use crate::maven::pom::usages::pom_dependency_versions;
use ide_core::{Pos, Range};
use std::path::Path;

#[test]
fn duplicate_dependencies_flags_same_key_across_versions_and_scopes_with_exact_ranges() {
    let pom = r#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <dependencies>
    <dependency>
      <groupId>org.projectlombok</groupId>
      <artifactId>lombok</artifactId>
      <version>1.18.30</version>
    </dependency>
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter</artifactId>
      <scope>test</scope>
    </dependency>
    <dependency>
      <groupId>org.projectlombok</groupId>
      <artifactId>lombok</artifactId>
      <version>1.18.34</version>
      <scope>provided</scope>
    </dependency>
  </dependencies>
</project>"#;
    let dups = duplicate_dependencies(pom, Path::new("/tmp/missing/pom.xml"), None);
    assert_eq!(dups.len(), 2);
    assert_eq!(dups[0].coordinate, "org.projectlombok:lombok");
    assert_eq!(dups[0].other_lines, vec![14]);
    assert_eq!(dups[0].extra_other_lines, 0);
    assert_eq!(dups[0].open_tag, Range::new(Pos::new(3, 4), Pos::new(3, 16)));
    assert_eq!(dups[0].element, Range::new(Pos::new(3, 4), Pos::new(7, 17)));

    assert_eq!(dups[1].coordinate, "org.projectlombok:lombok");
    assert_eq!(dups[1].other_lines, vec![4]);
    assert_eq!(dups[1].extra_other_lines, 0);
    assert_eq!(dups[1].open_tag, Range::new(Pos::new(13, 4), Pos::new(13, 16)));
    assert_eq!(dups[1].element, Range::new(Pos::new(13, 4), Pos::new(18, 17)));
}

#[test]
fn duplicate_dependencies_lists_multiple_lines_and_handles_same_line_entries() {
    let pom = "<project>\n  <dependencies>\n    <dependency><groupId>g</groupId><artifactId>a</artifactId></dependency>\n    <dependency><groupId>g</groupId><artifactId>a</artifactId></dependency>\n    <dependency><groupId>g</groupId><artifactId>a</artifactId></dependency>\n  </dependencies>\n</project>";
    let dups = duplicate_dependencies(pom, Path::new("pom.xml"), None);
    assert_eq!(
        dups.iter().map(|d| d.other_lines.clone()).collect::<Vec<_>>(),
        vec![vec![4, 5], vec![3, 5], vec![3, 4]]
    );

    let same_line = "<project><dependencies><dependency><groupId>g</groupId><artifactId>a</artifactId></dependency><dependency><groupId>g</groupId><artifactId>a</artifactId></dependency></dependencies></project>";
    let same = duplicate_dependencies(same_line, Path::new("pom.xml"), None);
    assert_eq!(same.len(), 2);
    assert_eq!(same[0].other_lines, vec![1]);
    assert_eq!(same[1].other_lines, vec![1]);
}

#[test]
fn duplicate_dependencies_matches_maven_management_key_for_type_and_classifier() {
    let pom = r#"<project>
  <dependencies>
    <dependency><groupId>io.netty</groupId><artifactId>netty-transport</artifactId></dependency>
    <dependency><groupId>io.netty</groupId><artifactId>netty-transport</artifactId><type>jar</type></dependency>
    <dependency><groupId>io.netty</groupId><artifactId>netty-transport</artifactId><type>pom</type></dependency>
    <dependency><groupId>io.netty</groupId><artifactId>netty-transport</artifactId><classifier>linux-x86_64</classifier></dependency>
    <dependency><groupId>io.netty</groupId><artifactId>netty-transport</artifactId><classifier>osx-aarch_64</classifier></dependency>
    <dependency><groupId>io.netty</groupId><artifactId>netty-transport</artifactId><type>jar</type><classifier>linux-x86_64</classifier></dependency>
  </dependencies>
</project>"#;
    let dups = duplicate_dependencies(pom, Path::new("pom.xml"), None);
    assert_eq!(
        dups.iter().map(|d| (d.coordinate.as_str(), d.other_lines.as_slice())).collect::<Vec<_>>(),
        vec![
            ("io.netty:netty-transport", &[4][..]),
            ("io.netty:netty-transport", &[3][..]),
            ("io.netty:netty-transport:jar:linux-x86_64", &[8][..]),
            ("io.netty:netty-transport:jar:linux-x86_64", &[6][..]),
        ]
    );
}

#[test]
fn duplicate_dependencies_scopes_independently_across_blocks_and_ignores_plugin_config_and_exclusions() {
    let pom = r#"<project>
  <dependencyManagement>
    <dependencies>
      <dependency><groupId>g</groupId><artifactId>shared</artifactId><version>1.0</version></dependency>
      <dependency><groupId>g</groupId><artifactId>bom</artifactId><type>pom</type><scope>import</scope></dependency>
      <dependency><groupId>g</groupId><artifactId>bom</artifactId><type>pom</type><scope>import</scope></dependency>
    </dependencies>
  </dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>g</groupId>
      <artifactId>shared</artifactId>
      <exclusions>
        <exclusion><groupId>g</groupId><artifactId>excluded</artifactId></exclusion>
      </exclusions>
    </dependency>
    <dependency><groupId>g</groupId><artifactId>excluded</artifactId></dependency>
  </dependencies>
  <profiles>
    <profile>
      <id>dev</id>
      <dependencies>
        <dependency><groupId>g</groupId><artifactId>shared</artifactId><version>2.0</version></dependency>
      </dependencies>
    </profile>
    <profile>
      <id>prod</id>
      <dependencies>
        <dependency><groupId>g</groupId><artifactId>shared</artifactId><version>3.0</version></dependency>
        <dependency><groupId>g</groupId><artifactId>only-prod</artifactId></dependency>
        <dependency><groupId>g</groupId><artifactId>only-prod</artifactId></dependency>
      </dependencies>
    </profile>
  </profiles>
  <build>
    <plugins>
      <plugin>
        <artifactId>p1</artifactId>
        <configuration>
          <dependencies>
            <dependency><groupId>g</groupId><artifactId>cfg</artifactId></dependency>
            <dependency><groupId>g</groupId><artifactId>cfg</artifactId></dependency>
          </dependencies>
        </configuration>
        <dependencies>
          <dependency><groupId>g</groupId><artifactId>driver</artifactId></dependency>
          <dependency><groupId>g</groupId><artifactId>driver</artifactId></dependency>
        </dependencies>
      </plugin>
      <plugin>
        <artifactId>p2</artifactId>
        <dependencies>
          <dependency><groupId>g</groupId><artifactId>driver</artifactId></dependency>
        </dependencies>
      </plugin>
    </plugins>
    <pluginManagement>
      <plugins>
        <plugin>
          <artifactId>pm</artifactId>
          <dependencies>
            <dependency><groupId>g</groupId><artifactId>pm-dep</artifactId></dependency>
            <dependency><groupId>g</groupId><artifactId>pm-dep</artifactId></dependency>
          </dependencies>
        </plugin>
      </plugins>
    </pluginManagement>
  </build>
</project>"#;
    let dups = duplicate_dependencies(pom, Path::new("pom.xml"), None);
    assert_eq!(
        dups.iter().map(|d| (d.coordinate.as_str(), d.open_tag.start.line + 1)).collect::<Vec<_>>(),
        vec![
            ("g:bom:pom", 5),
            ("g:bom:pom", 6),
            ("g:only-prod", 30),
            ("g:only-prod", 31),
            ("g:driver", 46),
            ("g:driver", 47),
            ("g:pm-dep", 62),
            ("g:pm-dep", 63),
        ]
    );
}

#[test]
fn duplicate_dependencies_handles_comments_cdata_namespaces_utf16_and_incomplete_xml() {
    let commented = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <dependencies>
    <!-- <dependency><groupId>g</groupId><artifactId>a</artifactId></dependency> -->
    <dependency><groupId><![CDATA[g]]></groupId><artifactId>a</artifactId></dependency>
    <dependency><groupId>g</groupId><artifactId><![CDATA[a&amp;b]]></artifactId></dependency>
    <dependency><groupId>g</groupId><artifactId>a&amp;b</artifactId></dependency>
  </dependencies>
</project>"#;
    assert!(duplicate_dependencies(commented, Path::new("pom.xml"), None).is_empty());

    let prefixed = r#"<m:project xmlns:m="http://maven.apache.org/POM/4.0.0">
  <m:dependencies>
    <m:dependency desc="a>b"><m:groupId>g</m:groupId><m:artifactId>a</m:artifactId></m:dependency>
    <m:dependency><m:groupId>g</m:groupId><m:artifactId>a</m:artifactId></m:dependency>
  </m:dependencies>
</m:project>"#;
    let dups = duplicate_dependencies(prefixed, Path::new("pom.xml"), None);
    assert_eq!(dups.len(), 2);
    assert_eq!(dups[0].open_tag, Range::new(Pos::new(2, 4), Pos::new(2, 29)));

    // Non-Maven XML namespaces are rejected.
    let msbuild = r#"<Project xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
  <dependencies>
    <dependency><groupId>g</groupId><artifactId>a</artifactId></dependency>
    <dependency><groupId>g</groupId><artifactId>a</artifactId></dependency>
  </dependencies>
</Project>"#;
    assert!(duplicate_dependencies(msbuild, Path::new("pom.xml"), None).is_empty());

    let wrong_ns = r#"<project xmlns="http://example.com/other">
  <dependencies>
    <dependency><groupId>g</groupId><artifactId>a</artifactId></dependency>
    <dependency><groupId>g</groupId><artifactId>a</artifactId></dependency>
  </dependencies>
</project>"#;
    assert!(duplicate_dependencies(wrong_ns, Path::new("pom.xml"), None).is_empty());

    // Incomplete XML while typing returns empty cleanly.
    let incomplete = "<project><dependencies><dependency><groupId>g</groupId><artifactId>a</artifactId></dependency><dependency><groupId>g</groupId><artifactId>a</artifactId></dependencies></project>";
    assert!(duplicate_dependencies(incomplete, Path::new("pom.xml"), None).is_empty());

    // UTF-16 columns stay accurate after surrogate-pair emoji in a comment on the same line.
    let emoji = "<project>\n  <dependencies>\n    <!-- 🚀 --><dependency><groupId>g</groupId><artifactId>a</artifactId></dependency>\n    <dependency><groupId>g</groupId><artifactId>a</artifactId></dependency>\n  </dependencies>\n</project>";
    let emoji_dups = duplicate_dependencies(emoji, Path::new("pom.xml"), None);
    assert_eq!(emoji_dups.len(), 2);
    // "    <!-- 🚀 -->" is 4 + 5 + 2 (UTF-16) + 4 = 15 UTF-16 code units.
    assert_eq!(emoji_dups[0].open_tag, Range::new(Pos::new(2, 15), Pos::new(2, 27)));
}

#[test]
fn duplicate_dependencies_resolves_builtin_profile_parent_repo_and_unsaved_properties() {
    // Built-ins (`project.groupId`, `project.parent.*`, `parent.*`), late `<properties>`, and profile scoping.
    let self_contained = r#"<project>
  <parent>
    <groupId>com.acme</groupId>
    <artifactId>root</artifactId>
    <version>1.0.0</version>
  </parent>
  <groupId>${project.parent.groupId}.services</groupId>
  <dependencies>
    <dependency><groupId>${project.parent.groupId}</groupId><artifactId>${core.art}</artifactId></dependency>
    <dependency><groupId>com.acme</groupId><artifactId>core</artifactId></dependency>
    <dependency><groupId>${project.groupId}</groupId><artifactId>auth</artifactId></dependency>
    <dependency><groupId>com.acme.services</groupId><artifactId>auth</artifactId></dependency>
  </dependencies>
  <profiles>
    <profile>
      <id>p1</id>
      <properties><scoped.group>org.one</scoped.group></properties>
      <dependencies>
        <dependency><groupId>${scoped.group}</groupId><artifactId>x</artifactId></dependency>
        <dependency><groupId>org.one</groupId><artifactId>x</artifactId></dependency>
      </dependencies>
    </profile>
    <profile>
      <id>p2</id>
      <dependencies>
        <dependency><groupId>${scoped.group}</groupId><artifactId>x</artifactId></dependency>
        <dependency><groupId>org.one</groupId><artifactId>x</artifactId></dependency>
      </dependencies>
    </profile>
  </profiles>
  <properties>
    <core.art>core</core.art>
  </properties>
</project>"#;
    let dups = duplicate_dependencies(self_contained, Path::new("/tmp/missing/pom.xml"), None);
    assert_eq!(
        dups.iter().map(|d| (d.coordinate.as_str(), d.open_tag.start.line + 1)).collect::<Vec<_>>(),
        vec![
            ("com.acme:core", 9),
            ("com.acme:core", 10),
            ("com.acme.services:auth", 11),
            ("com.acme.services:auth", 12),
            ("org.one:x", 19),
            ("org.one:x", 20),
        ]
    );

    // Parent POM inherited properties + active profile selection + unsaved open-buffer edits winning over disk.
    let tmp = tempfile::tempdir().unwrap();
    let parent_header = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <groupId>com.example</groupId>
  <artifactId>parent</artifactId>
  <version>1.0</version>
"#;
    let child_header = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <parent>
    <groupId>com.example</groupId>
    <artifactId>parent</artifactId>
    <version>1.0</version>
  </parent>
  <artifactId>app</artifactId>
"#;
    let parent = format!(
        r#"{parent_header}
  <properties>
    <inherited.group>com.inherited</inherited.group>
    <overridden.art>from-parent</overridden.art>
  </properties>
  <profiles>
    <profile>
      <id>jdk21</id>
      <activation><jdk>21</jdk></activation>
      <properties><jdk.classifier>jdk21</jdk.classifier></properties>
    </profile>
  </profiles>
</project>"#
    );
    let child_on_disk = format!(
        r#"{child_header}
  <dependencies>
    <dependency><groupId>com.other</groupId><artifactId>unique</artifactId></dependency>
  </dependencies>
</project>"#
    );
    std::fs::create_dir_all(tmp.path().join("app")).unwrap();
    std::fs::write(tmp.path().join("pom.xml"), &parent).unwrap();
    let child_path = tmp.path().join("app/pom.xml");
    std::fs::write(&child_path, &child_on_disk).unwrap();

    // Unsaved buffer defines `<overridden.art>` + duplicates resolved via parent and JDK-activated profile!
    let unsaved_child = format!(
        r#"{child_header}
  <properties>
    <overridden.art>from-unsaved-child</overridden.art>
  </properties>
  <dependencies>
    <dependency><groupId>${{inherited.group}}</groupId><artifactId>${{overridden.art}}</artifactId></dependency>
    <dependency><groupId>com.inherited</groupId><artifactId>from-unsaved-child</artifactId></dependency>
    <dependency><groupId>com.acme</groupId><artifactId>native</artifactId><classifier>${{jdk.classifier}}</classifier></dependency>
    <dependency><groupId>com.acme</groupId><artifactId>native</artifactId><classifier>jdk21</classifier></dependency>
  </dependencies>
</project>"#
    );
    let with_jdk21 = duplicate_dependencies_with(
        &unsaved_child,
        &child_path,
        PomNavigationOptions { jdk_version: Some(21), ..PomNavigationOptions::default() },
    );
    assert_eq!(
        with_jdk21.iter().map(|d| d.coordinate.as_str()).collect::<Vec<_>>(),
        vec![
            "com.inherited:from-unsaved-child",
            "com.inherited:from-unsaved-child",
            "com.acme:native:jar:jdk21",
            "com.acme:native:jar:jdk21",
        ]
    );
    // Without JDK 21 (or `-Pjdk21`), `${jdk.classifier}` does not match `jdk21`.
    let with_jdk17 = duplicate_dependencies_with(
        &unsaved_child,
        &child_path,
        PomNavigationOptions { jdk_version: Some(17), ..PomNavigationOptions::default() },
    );
    assert_eq!(
        with_jdk17.iter().map(|d| d.coordinate.as_str()).collect::<Vec<_>>(),
        vec!["com.inherited:from-unsaved-child", "com.inherited:from-unsaved-child"]
    );

    // Parent POM resolved from local repository (`local_repo`) when absent via `relativePath`.
    let repo = tmp.path().join("m2");
    let repo_parent_dir = repo.join("com/remote/base-parent/3.0.0");
    std::fs::create_dir_all(&repo_parent_dir).unwrap();
    std::fs::write(
        repo_parent_dir.join("base-parent-3.0.0.pom"),
        r#"<project>
  <groupId>com.remote</groupId>
  <artifactId>base-parent</artifactId>
  <version>3.0.0</version>
  <properties><remote.group>org.remote.lib</remote.group></properties>
</project>"#,
    )
    .unwrap();
    let standalone_child = r#"<project>
  <parent>
    <groupId>com.remote</groupId>
    <artifactId>base-parent</artifactId>
    <version>3.0.0</version>
    <relativePath/>
  </parent>
  <artifactId>svc</artifactId>
  <dependencies>
    <dependency><groupId>${remote.group}</groupId><artifactId>api</artifactId></dependency>
    <dependency><groupId>org.remote.lib</groupId><artifactId>api</artifactId></dependency>
  </dependencies>
</project>"#;
    let repo_dups = duplicate_dependencies(standalone_child, &tmp.path().join("svc/pom.xml"), Some(repo));
    assert_eq!(repo_dups.len(), 2);
    assert_eq!(repo_dups[0].coordinate, "org.remote.lib:api");

    // `.mvn/maven.config` `-D` user properties and later active profiles beat earlier profile `<properties>`,
    // and `<profile><properties>` cannot clobber built-in `project.*` properties.
    let cfg_dir = tmp.path().join("cfg");
    std::fs::create_dir_all(cfg_dir.join(".mvn")).unwrap();
    std::fs::write(cfg_dir.join(".mvn/maven.config"), "-Dshared.group=org.cli.override\n").unwrap();
    let precedence_pom = r#"<project>
  <groupId>com.real</groupId>
  <artifactId>app</artifactId>
  <profiles>
    <profile>
      <id>p1</id>
      <properties>
        <shared.group>org.from.p1</shared.group>
        <active.art>from-p1</active.art>
        <project.groupId>com.fake</project.groupId>
      </properties>
      <dependencies>
        <dependency><groupId>${shared.group}</groupId><artifactId>u</artifactId></dependency>
        <dependency><groupId>org.cli.override</groupId><artifactId>u</artifactId></dependency>
        <dependency><groupId>${shared.group}</groupId><artifactId>no-dup</artifactId></dependency>
        <dependency><groupId>org.from.p1</groupId><artifactId>no-dup</artifactId></dependency>
        <dependency><groupId>com.a</groupId><artifactId>${active.art}</artifactId></dependency>
        <dependency><groupId>com.a</groupId><artifactId>from-p2</artifactId></dependency>
        <dependency><groupId>${project.groupId}</groupId><artifactId>bi</artifactId></dependency>
        <dependency><groupId>com.real</groupId><artifactId>bi</artifactId></dependency>
      </dependencies>
    </profile>
    <profile>
      <id>p2</id>
      <properties>
        <active.art>from-p2</active.art>
      </properties>
    </profile>
    <profile>
      <id>inactive</id>
      <properties>
        <shared.group>org.from.inactive</shared.group>
        <project.groupId>com.fake</project.groupId>
      </properties>
      <dependencies>
        <dependency><groupId>${shared.group}</groupId><artifactId>k</artifactId></dependency>
        <dependency><groupId>org.cli.override</groupId><artifactId>k</artifactId></dependency>
        <dependency><groupId>${project.groupId}</groupId><artifactId>bi2</artifactId></dependency>
        <dependency><groupId>com.real</groupId><artifactId>bi2</artifactId></dependency>
      </dependencies>
    </profile>
  </profiles>
</project>"#;
    let prec_dups = duplicate_dependencies_with(
        precedence_pom,
        &cfg_dir.join("pom.xml"),
        PomNavigationOptions { profiles: vec!["p1".into(), "p2".into()], ..PomNavigationOptions::default() },
    );
    assert_eq!(
        prec_dups.iter().map(|d| d.coordinate.as_str()).collect::<Vec<_>>(),
        vec![
            "org.cli.override:u",
            "org.cli.override:u",
            "com.a:from-p2",
            "com.a:from-p2",
            "com.real:bi",
            "com.real:bi",
            "org.cli.override:k",
            "org.cli.override:k",
            "com.real:bi2",
            "com.real:bi2",
        ]
    );
}

#[test]
fn duplicate_dependencies_bounds_exponential_properties_and_caps_thousands_of_duplicates() {
    let fan = |name: &str| format!("${{{name}}}").repeat(20);
    let bomb_pom = format!(
        r#"<project>
  <properties>
    <p0></p0>
    <p1>{}</p1>
    <p2>{}</p2>
    <p3>{}</p3>
    <p4>{}</p4>
    <p5>{}</p5>
    <p6>{}</p6>
    <bomb>{}</bomb>
    <cyc.a>${{cyc.b}}</cyc.a>
    <cyc.b>${{cyc.a}}</cyc.b>
  </properties>
  <dependencies>
    <dependency><groupId>g-${{p6}}</groupId><artifactId>dag</artifactId></dependency>
    <dependency><groupId>g-${{p6}}</groupId><artifactId>dag</artifactId></dependency>
    <dependency><groupId>${{bomb}}</groupId><artifactId>x</artifactId></dependency>
    <dependency><groupId>${{bomb}}</groupId><artifactId>x</artifactId></dependency>
    <dependency><groupId>${{cyc.a}}</groupId><artifactId>y</artifactId></dependency>
    <dependency><groupId>${{cyc.a}}</groupId><artifactId>y</artifactId></dependency>
  </dependencies>
</project>"#,
        fan("p0"),
        fan("p1"),
        fan("p2"),
        fan("p3"),
        fan("p4"),
        fan("p5"),
        "${bomb}".repeat(10),
    );
    let dups = duplicate_dependencies(&bomb_pom, Path::new("pom.xml"), None);
    assert_eq!(dups.len(), 6);

    // 3,000 duplicates stay O(K) and cap `other_lines` at 5 with exact `extra_other_lines`.
    let count = 3000usize;
    let mut big = String::from("<project>\n  <dependencies>\n");
    for _ in 0..count {
        big.push_str("    <dependency><groupId>g</groupId><artifactId>a</artifactId></dependency>\n");
    }
    big.push_str("  </dependencies>\n</project>");
    let big_dups = duplicate_dependencies(&big, Path::new("pom.xml"), None);
    assert_eq!(big_dups.len(), count);
    assert_eq!(big_dups[0].other_lines, vec![4, 5, 6, 7, 8]);
    assert_eq!(big_dups[0].extra_other_lines, (count - 6) as u32);
}

#[test]
fn undefined_properties_resolves_own_parent_profiles_builtins_and_comments() {
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <properties>
    <own.version>1.0</own.version>
    <indirect>${own.version}</indirect>
  </properties>
  <dependencies>
    <!-- commented ${in.comment} is not a reference -->
    <dependency>
      <groupId>${undefined.group}</groupId>
      <artifactId>lib</artifactId>
      <version>${own.version}</version>
    </dependency>
    <dependency>
      <groupId>${project.groupId}</groupId>
      <artifactId>lib2</artifactId>
      <version>${pom.version}</version>
    </dependency>
    <dependency>
      <groupId>${maven.build.timestamp}</groupId>
      <artifactId>lib3</artifactId>
      <version>${profile.only}</version>
    </dependency>
  </dependencies>
  <profiles>
    <profile>
      <id>extra</id>
      <properties>
        <profile.only>2.0</profile.only>
      </properties>
    </profile>
  </profiles>
</project>"#;
    let found = undefined_properties(pom, Path::new("pom.xml"), None);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "undefined.group");
    assert_eq!(found[0].range.start.line, 8);
    assert_eq!(found[0].range.start.col, 15);
    assert_eq!(found[0].range.end.col, 15 + "${undefined.group}".len() as u32);
}

#[test]
fn undefined_properties_inherits_parent_and_ignores_invalid_poms() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("pom.xml"),
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <groupId>com.acme</groupId>
  <artifactId>parent</artifactId>
  <version>1.0.0</version>
  <packaging>pom</packaging>
  <properties>
    <shared.group>org.acme.shared</shared.group>
  </properties>
</project>"#,
    )
    .unwrap();
    let child = tmp.path().join("app/pom.xml");
    std::fs::create_dir_all(tmp.path().join("app")).unwrap();
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <parent>
    <groupId>com.acme</groupId>
    <artifactId>parent</artifactId>
    <version>1.0.0</version>
  </parent>
  <artifactId>app</artifactId>
  <dependencies>
    <dependency>
      <groupId>${shared.group}</groupId>
      <artifactId>core</artifactId>
      <version>${child.missing}</version>
    </dependency>
  </dependencies>
</project>"#;
    let found = undefined_properties(pom, &child, None);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "child.missing");

    assert!(undefined_properties("<project><a>${x}</a>", Path::new("pom.xml"), None).is_empty());
    assert!(
        undefined_properties(
            r#"<project xmlns="http://example.com"><a>${x}</a></project>"#,
            Path::new("pom.xml"),
            None
        )
        .is_empty()
    );
}

#[test]
fn pom_model_problems_reports_missing_coordinates_versions_and_invalid_values() {
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <packaging>weird</packaging>
  <dependencyManagement>
    <dependencies>
      <dependency>
        <groupId>com.acme</groupId>
        <artifactId>managed</artifactId>
        <version>2.0</version>
      </dependency>
    </dependencies>
  </dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>com.acme</groupId>
      <artifactId>managed</artifactId>
    </dependency>
    <dependency>
      <artifactId>no-group</artifactId>
      <version>1.0</version>
    </dependency>
    <dependency>
      <groupId>com.acme</groupId>
      <artifactId>unmanaged</artifactId>
      <scope>runtime</scope>
    </dependency>
    <dependency>
      <groupId>com.acme</groupId>
      <artifactId>bad</artifactId>
      <version>1.0</version>
      <scope>compile-time</scope>
      <optional>perhaps</optional>
    </dependency>
  </dependencies>
</project>"#;
    let found = pom_model_problems(pom, Path::new("pom.xml"), None);
    assert!(found.iter().any(|p| p.kind == PomModelProblemKind::InvalidValue
        && p.detail == "packaging"
        && p.value.as_deref() == Some("weird")));
    assert!(found.iter().any(|p| p.kind == PomModelProblemKind::MissingCoordinate
        && p.detail == "groupId"
        && p.container.as_deref() == Some("dependency")));
    assert!(found.iter().any(|p| p.kind == PomModelProblemKind::MissingVersion
        && p.detail == "com.acme:unmanaged"
        && p.insert_at.is_some()));
    assert!(found.iter().any(|p| p.kind == PomModelProblemKind::InvalidValue
        && p.detail == "scope"
        && p.value.as_deref() == Some("compile-time")));
    assert!(found.iter().any(|p| p.kind == PomModelProblemKind::InvalidValue
        && p.detail == "optional"
        && p.value.as_deref() == Some("perhaps")));
    assert!(!found.iter().any(|p| p.kind == PomModelProblemKind::MissingVersion && p.detail == "com.acme:managed"));
    assert!(
        !found.iter().any(|p| p.kind == PomModelProblemKind::InvalidValue && p.value.as_deref() == Some("runtime"))
    );
}

#[test]
fn pom_model_problems_reports_duplicates() {
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <properties>
    <used.version>1.0</used.version>
    <used.version>2.0</used.version>
    <maven.compiler.release>17</maven.compiler.release>
  </properties>
  <build>
    <plugins>
      <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13</version></plugin>
      <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13</version></plugin>
    </plugins>
  </build>
  <profiles>
    <profile><id>dev</id></profile>
    <profile><id>dev</id></profile>
  </profiles>
  <repositories>
    <repository><id>central</id><url>https://repo</url></repository>
    <repository><id>central</id><url>https://repo</url></repository>
  </repositories>
  <dependencies>
    <dependency><groupId>g</groupId><artifactId>a</artifactId><version>${used.version}</version></dependency>
  </dependencies>
</project>"#;
    let found = pom_model_problems(pom, Path::new("pom.xml"), None);
    assert!(found.iter().any(|p| p.kind == PomModelProblemKind::DuplicateDefinition
            && p.detail == "property"
            && p.value.as_deref() == Some("used.version")
            && p.first_line == Some(3)
            // The values differ and Maven uses the last one, so neither is safe to remove.
            && p.element.is_none()));
    assert!(found.iter().any(|p| p.kind == PomModelProblemKind::DuplicateDefinition
        && p.detail == "plugin"
        && p.value.as_deref() == Some("org.apache.maven.plugins:maven-compiler-plugin")
        && p.element.is_some()));
    assert!(found.iter().any(|p| p.kind == PomModelProblemKind::DuplicateDefinition
        && p.detail == "profile"
        && p.value.as_deref() == Some("dev")));
    assert!(found.iter().any(|p| p.kind == PomModelProblemKind::DuplicateDefinition
        && p.detail == "repository"
        && p.value.as_deref() == Some("central")));
}

#[test]
fn pom_model_problems_report_unknown_elements_and_a_bad_model_version() {
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>3.0.0</modelVersion>
  <dependancies>
    <dependency><groupId>g</groupId></dependency>
  </dependancies>
  <dependencies>
    <dependency>
      <groupId>g</groupId>
      <artifactId>a</artifactId>
      <version>1.0</version>
      <scope>test</scope>
    </dependency>
  </dependencies>
  <properties><any.prop>x</any.prop></properties>
</project>"#;
    let found = pom_model_problems(pom, Path::new("pom.xml"), None);
    assert!(found.iter().any(|p| p.kind == PomModelProblemKind::InvalidValue
        && p.detail == "modelVersion"
        && p.value.as_deref() == Some("3.0.0")));
    // Typo of <dependencies>, with the closest known element suggested; its children
    // are not descended into and the free-form <properties> stays quiet.
    let unknown: Vec<_> = found.iter().filter(|p| p.kind == PomModelProblemKind::UnknownElement).cloned().collect();
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0].detail, "dependancies");
    assert_eq!(unknown[0].container.as_deref(), Some("project"));
    assert_eq!(unknown[0].value.as_deref(), Some("dependencies"));
}

#[test]
fn pom_dependency_versions_reads_literal_versions_with_utf16_offsets() {
    let pom = "<project>\n  <dependencies>\n    <dependency>\n      <groupId>org.apache.commons</groupId>\n      <artifactId>commons-lang3</artifactId>\n      <version>3.14.0</version>\n    </dependency>\n    <dependency>\n      <groupId>g</groupId>\n      <artifactId>prop</artifactId>\n      <version>${ver}</version>\n    </dependency>\n    <dependency>\n      <groupId>g</groupId>\n      <artifactId>snap</artifactId>\n      <version>1.0-SNAPSHOT</version>\n    </dependency>\n    <dependency>\n      <groupId>g</groupId>\n      <artifactId>range</artifactId>\n      <version>[1.0,2.0)</version>\n    </dependency>\n  </dependencies>\n</project>";
    let found = pom_dependency_versions(pom);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].group_id, "org.apache.commons");
    assert_eq!(found[0].artifact_id, "commons-lang3");
    assert_eq!(found[0].version, "3.14.0");
    let start = pom.find("3.14.0").unwrap();
    let end = start + "3.14.0".len();
    assert_eq!(found[0].from, pom[..start].encode_utf16().count() as u32);
    assert_eq!(found[0].to, pom[..end].encode_utf16().count() as u32);

    assert!(pom_dependency_versions("<project><a>${x}</a>").is_empty());
}

#[test]
fn effective_pom_project_extracts_the_requested_module_with_declaration() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<projects>
  <project>
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.acme</groupId>
    <artifactId>parent</artifactId>
    <version>1.0</version>
  </project>
  <project>
    <modelVersion>4.0.0</modelVersion>
    <parent>
      <groupId>com.acme</groupId>
      <artifactId>parent</artifactId>
      <version>1.0</version>
    </parent>
    <artifactId>app</artifactId>
    <dependencies>
      <dependency><groupId>g</groupId><artifactId>a</artifactId><version>1.2</version></dependency>
    </dependencies>
  </project>
</projects>"#;
    let app = effective_pom_project(xml, "com.acme:app").unwrap();
    assert!(app.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<project>"));
    assert!(app.contains("<artifactId>app</artifactId>"));
    assert!(app.contains("<version>1.2</version>"));
    assert_eq!(app.matches("<project>").count(), 1);
    assert!(!app.contains("<packaging>pom</packaging>"));
    let parent = effective_pom_project(xml, "com.acme:parent").unwrap();
    assert!(parent.contains("<artifactId>parent</artifactId>"));
    assert!(!parent.contains("<artifactId>app</artifactId>"));
    assert!(effective_pom_project(xml, "com.acme:missing").is_none());
    let single = r#"<project><groupId>g</groupId><artifactId>a</artifactId></project>"#;
    assert_eq!(effective_pom_project(single, "g:a").unwrap(), format!("{single}\n"));
}

#[test]
fn undefined_properties_ignores_java_system_properties_and_plugin_generated_values() {
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <properties>
    <os.name>${os.name}</os.name>
    <user.home>${user.home}</user.home>
    <java.home>${java.home}</java.home>
    <java.version>${java.version}</java.version>
  </properties>
  <build>
    <plugins>
      <plugin>
        <artifactId>maven-surefire-plugin</artifactId>
        <configuration>
          <argLine>-Dconfig.dir=${git.dirty} -Dclassifier=${os.detected.classifier}</argLine>
        </configuration>
      </plugin>
    </plugins>
  </build>
  <dependencies>
    <dependency>
      <groupId>${really.missing}</groupId>
      <artifactId>a</artifactId>
    </dependency>
  </dependencies>
</project>"#;
    let found = undefined_properties(pom, Path::new("pom.xml"), None);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "really.missing");

    let with_plugin = pom.replace("maven-surefire-plugin", "git-commit-id-plugin");
    assert!(undefined_properties(&with_plugin, Path::new("pom.xml"), None).is_empty());
}

#[test]
fn pom_model_problems_accepts_schema_containers_and_skips_interpolated_values() {
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>${model.ver}</modelVersion>
  <packaging>${packaging.type}</packaging>
  <licenses><license><name>Apache 2</name><url>https://apache.org</url></license></licenses>
  <developers><developer><id>dev</id><roles><role>maintainer</role></roles></developer></developers>
  <contributors><contributor><name>Ada</name></contributor></contributors>
  <mailingLists><mailingList><name>dev</name><otherArchives><otherArchive>https://a</otherArchive></otherArchives></mailingList></mailingLists>
  <ciManagement><system>jenkins</system><notifiers><notifier><type>mail</type><address>a@b</address></notifier></notifiers></ciManagement>
  <distributionManagement>
    <snapshotRepository><id>snap</id><url>https://repo</url></snapshotRepository>
  </distributionManagement>
  <repositories><repository><id>r</id><url>https://repo</url></repository></repositories>
  <pluginRepositories><pluginRepository><id>pr</id><url>https://repo</url></pluginRepository></pluginRepositories>
  <build><extensions><extension><groupId>g</groupId><artifactId>ext</artifactId></extension></extensions></build>
  <reporting><plugins><plugin><artifactId>p</artifactId><reportSets><reportSet><inherited>true</inherited><reports><report>r</report></reports></reportSet></reportSets></plugin></plugins></reporting>
</project>"#;
    let found = pom_model_problems(pom, Path::new("pom.xml"), None);
    assert!(found.is_empty(), "unexpected problems: {found:?}");
}

#[test]
fn pom_model_problems_skips_missing_version_when_parent_or_bom_is_unreadable() {
    let tmp = tempfile::tempdir().unwrap();
    let child = tmp.path().join("app/pom.xml");
    std::fs::create_dir_all(tmp.path().join("app")).unwrap();
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <parent><groupId>com.acme</groupId><artifactId>parent</artifactId><version>1.0</version></parent>
  <artifactId>app</artifactId>
  <dependencyManagement>
    <dependencies>
      <dependency><groupId>com.acme</groupId><artifactId>bom</artifactId><version>1.0</version><type>pom</type><scope>import</scope></dependency>
    </dependencies>
  </dependencyManagement>
  <dependencies>
    <dependency><groupId>com.acme</groupId><artifactId>unmanaged</artifactId></dependency>
    <dependency><groupId>com.acme</groupId><artifactId>managed</artifactId><version>1.0</version><scope>runtime</scope><optional>${opt}</optional></dependency>
  </dependencies>
</project>"#;
    // Neither the parent POM nor the BOM is in the local repository: no version error.
    assert!(pom_model_problems(pom, &child, Some(tmp.path().join("m2"))).is_empty());

    // Write the parent and the BOM into that local repository; now the missing version is real.
    let repo = tmp.path().join("m2/com/acme");
    std::fs::create_dir_all(repo.join("parent/1.0")).unwrap();
    std::fs::write(
            repo.join("parent/1.0/parent-1.0.pom"),
            "<project><groupId>com.acme</groupId><artifactId>parent</artifactId><version>1.0</version><packaging>pom</packaging></project>",
        )
        .unwrap();
    std::fs::create_dir_all(repo.join("bom/1.0")).unwrap();
    std::fs::write(
            repo.join("bom/1.0/bom-1.0.pom"),
            "<project><groupId>com.acme</groupId><artifactId>bom</artifactId><version>1.0</version><packaging>pom</packaging></project>",
        )
        .unwrap();
    let found = pom_model_problems(pom, &child, Some(tmp.path().join("m2")));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, PomModelProblemKind::MissingVersion);
    assert_eq!(found[0].detail, "com.acme:unmanaged");
}

#[test]
fn pom_model_problems_allows_bom_and_extension_defined_packagings() {
    let pom = |packaging: &str, extra: &str| {
        format!(
            r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><packaging>{packaging}</packaging>{extra}</project>"#
        )
    };
    assert!(pom_model_problems(&pom("bom", ""), Path::new("pom.xml"), None).is_empty());
    assert!(
            pom_model_problems(
                &pom("hpi", "<build><plugins><plugin><artifactId>maven-hpi-plugin</artifactId><extensions>true</extensions></plugin></plugins></build>"),
                Path::new("pom.xml"),
                None
            )
            .is_empty()
        );
    assert!(
            pom_model_problems(
                &pom("aar", "<build><extensions><extension><groupId>com.android.tools.build</groupId><artifactId>gradle</artifactId></extension></extensions></build>"),
                Path::new("pom.xml"),
                None
            )
            .is_empty()
        );
    assert!(pom_model_problems(&pom("weird", ""), Path::new("pom.xml"), None).iter().any(|p| {
        p.kind == PomModelProblemKind::InvalidValue && p.detail == "packaging" && p.value.as_deref() == Some("weird")
    }));
}

#[test]
fn pom_inspections_wait_for_the_parent_chain_and_respect_its_extensions() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("app");
    std::fs::create_dir_all(&app).unwrap();
    let child = app.join("pom.xml");
    let m2 = Some(tmp.path().join("m2"));
    let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <parent><groupId>com.acme</groupId><artifactId>parent</artifactId><version>1.0</version></parent>
  <artifactId>app</artifactId>
  <packaging>hpi</packaging>
  <description>${from.parent}</description>
</project>"#;
    let counts =
        || (undefined_properties(pom, &child, m2.clone()).len(), pom_model_problems(pom, &child, m2.clone()).len());
    assert_eq!(counts(), (0, 0), "the parent isn't there yet");

    let parent = |build: &str| {
        let text = format!(
            "<project><groupId>com.acme</groupId><artifactId>parent</artifactId><version>1.0</version><packaging>pom</packaging>{build}</project>"
        );
        std::fs::write(tmp.path().join("pom.xml"), text).unwrap();
    };
    parent("");
    assert_eq!(counts(), (1, 1));
    parent(
        "<build><plugins><plugin><artifactId>os-maven-plugin</artifactId><extensions>true</extensions></plugin></plugins></build>",
    );
    assert_eq!(counts(), (0, 0));

    parent("");
    std::fs::create_dir_all(tmp.path().join(".mvn")).unwrap();
    std::fs::write(tmp.path().join(".mvn/extensions.xml"), "<extensions/>").unwrap();
    assert_eq!(counts(), (0, 0));
}

#[test]
fn pom_model_problems_leaves_inferred_and_profile_managed_versions_alone() {
    let dependency =
        "<dependencies><dependency><groupId>g</groupId><artifactId>a</artifactId></dependency></dependencies>";
    let problems = |pom: String| pom_model_problems(&pom, Path::new("pom.xml"), None);
    let model = |version: &str| {
        format!("<project xmlns=\"http://maven.apache.org/POM/{version}\"><parent/>{dependency}</project>")
    };
    assert!(problems(model("4.1.0")).is_empty());
    assert!(!problems(model("4.0.0")).is_empty());

    let managed = dependency.replace("</artifactId>", "</artifactId><version>1</version>");
    let profile = |management: &str| {
        format!("<project><profiles><profile><id>p</id>{management}{dependency}</profile></profiles></project>")
    };
    assert!(problems(profile(&format!("<dependencyManagement>{managed}</dependencyManagement>"))).is_empty());
    assert_eq!(problems(profile("")).len(), 1);
}

#[test]
fn pom_model_problems_adds_no_second_element_beside_an_empty_one() {
    let pom = "<project><dependencies><dependency><groupId></groupId><artifactId>a</artifactId></dependency>\
                   <dependency><groupId>g</groupId><artifactId>a</artifactId><version/></dependency></dependencies></project>";
    let found = pom_model_problems(pom, Path::new("pom.xml"), None);
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|p| p.insert_at.is_none()));
}
