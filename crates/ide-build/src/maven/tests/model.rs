use super::{PARENT, write};
use crate::maven::MavenModel;
use crate::maven::effective::parse_effective_pom;
use crate::maven::goals::goal_prefix;
use crate::maven::linked::normalize_linked_poms;
use crate::maven::model::activation::ProfileActivation;
use crate::maven::model::resolver::{ContextScope, Resolver};
use crate::maven::model::{MavenDependency, load_linked, load_resolving, load_with, load_with_linked, load_with_repo};
use crate::maven::reactor::{has_projects, is_maven_project, reactor_member_dirs};
use ide_core::maven_config::interpolate;
use std::collections::HashMap;
use std::path::Path;

#[test]
fn maven_4_subprojects_are_modules() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project xmlns="http://maven.apache.org/POM/4.1.0"><modelVersion>4.1.0</modelVersion>
              <groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version><packaging>pom</packaging>
              <subprojects><subproject>core</subproject></subprojects>
              <profiles><profile><id>extra</id><subprojects><subproject>extra</subproject></subprojects></profile></profiles>
            </project>"#,
    );
    write(root, "core/pom.xml", "<project><artifactId>core</artifactId></project>");
    write(root, "extra/pom.xml", "<project><artifactId>extra</artifactId></project>");
    let model = load_with_repo(root, None);
    assert_eq!(model.projects[0].modules, ["core/pom.xml"]);
    assert!(model.projects.iter().any(|p| p.pom == "core/pom.xml" && p.aggregated));
}

/// Maven reads `/core` below the folder of the POM, not from the root of the file system.
#[test]
fn pom_paths_with_a_leading_separator_are_relative_to_the_pom() {
    let tmp = tempfile::tempdir().unwrap();
    let above = dunce::canonicalize(tmp.path()).unwrap();
    let root = above.join("project");
    write(
        &above,
        "parent/pom.xml",
        "<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version><packaging>pom</packaging>\
             <properties><maven.compiler.release>17</maven.compiler.release></properties></project>",
    );
    write(
        &root,
        "pom.xml",
        r"<project><groupId>demo</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging>
              <modules><module>/core</module><module>//nested/web</module><module>\tools\cli</module></modules></project>",
    );
    write(
        &root,
        "core/pom.xml",
        "<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version>\
             <relativePath>/../../parent/pom.xml</relativePath></parent><artifactId>core</artifactId></project>",
    );
    write(&root, "nested/web/pom.xml", "<project><artifactId>web</artifactId></project>");
    write(&root, "tools/cli/pom.xml", "<project><artifactId>cli</artifactId></project>");

    let model = load_with_repo(&root, None);
    assert_eq!(model.projects[0].modules, ["core/pom.xml", "nested/web/pom.xml", "tools/cli/pom.xml"]);
    let core = model.projects.iter().find(|p| p.artifact_id == "core").unwrap();
    assert_eq!(core.java_version, Some(17), "the parent at `relativePath`");
    let members = reactor_member_dirs(&root, &ProfileActivation::default());
    assert!(["core", "nested/web", "tools/cli"].iter().all(|dir| members.contains(&root.join(dir))), "{members:?}");
}

#[test]
fn modules_inherit_the_compiler_level_of_the_parent_plugin_configuration() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let parent = |build: &str| {
        format!(
            r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version><packaging>pom</packaging>
                  <modules><module>core</module><module>app</module></modules>
                  <properties><jdk>17</jdk></properties>{build}</project>"#
        )
    };
    let child = |name: &str, build: &str| {
        format!(
            r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version></parent>
                  <artifactId>{name}</artifactId>{build}</project>"#
        )
    };
    let compiler = |level: &str| {
        format!(
            "<plugin><artifactId>maven-compiler-plugin</artifactId><configuration><source>{level}</source></configuration></plugin>"
        )
    };
    let versions = |model: &MavenModel| -> Vec<(String, Option<u32>)> {
        model.projects.iter().map(|p| (p.pom.clone(), p.java_version)).collect()
    };
    let app_build = format!("<build><plugins>{}</plugins></build>", compiler("21"));
    write(root, "core/pom.xml", &child("core", ""));
    write(root, "app/pom.xml", &child("app", &app_build));
    for build in [
        format!("<build><pluginManagement><plugins>{}</plugins></pluginManagement></build>", compiler("${jdk}")),
        format!("<build><plugins>{}</plugins></build>", compiler("1.8")),
    ] {
        write(root, "pom.xml", &parent(&build));
        let expected = if build.contains("1.8") { 8 } else { 17 };
        assert_eq!(
            versions(&load_with_repo(root, None)),
            [
                ("pom.xml".to_owned(), Some(expected)),
                ("core/pom.xml".to_owned(), Some(expected)),
                ("app/pom.xml".to_owned(), Some(21)),
            ],
            "{build}"
        );
    }
}

#[test]
fn maven_config_defines_override_pom_and_active_profile_properties() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project>
              <groupId>demo</groupId><artifactId>app</artifactId><version>${revision}</version>
              <properties><revision>1.0</revision><maven.compiler.release>8</maven.compiler.release></properties>
              <profiles><profile><id>ci</id><properties><revision>1.1</revision></properties></profile></profiles>
            </project>"#,
    );
    let model = |config: &str| {
        write(root, ".mvn/maven.config", config);
        let project = &load_with_repo(root, None).projects[0];
        (project.version.clone(), project.java_version)
    };
    assert_eq!(model("-Pci\n-Drevision=2.0\n-Dmaven.compiler.release=11\n"), ("2.0".into(), Some(11)));
    assert_eq!(model("-Pci\n"), ("1.1".into(), Some(8)));
}

#[test]
fn maven_config_defines_select_the_same_modules_in_the_model_and_reactor() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project>
              <artifactId>root</artifactId><packaging>pom</packaging>
              <properties><module.dir>missing</module.dir></properties>
              <modules><module>${module.dir}</module></modules>
            </project>"#,
    );
    write(root, "child/pom.xml", "<project><artifactId>child</artifactId><version>${revision}</version></project>");
    write(root, ".mvn/maven.config", "-Dmodule.dir=child\n-Drevision=2.0\n");
    let members = reactor_member_dirs(root, &ProfileActivation::default());
    assert!(members.contains(&dunce::canonicalize(root.join("child")).unwrap()));
    let model = load_with_repo(root, None);
    assert_eq!(model.projects[0].modules, ["child/pom.xml"]);
    assert_eq!(model.projects[1].version, "2.0");
}

#[test]
fn profile_files_use_the_multi_module_directory_above_the_project() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let app = root.join("app");
    write(root, ".mvn/maven.config", "");
    write(
        &app,
        "pom.xml",
        r#"<project><artifactId>app</artifactId><packaging>pom</packaging><profiles>
              <profile><id>extra</id><activation><file>
                <exists>${maven.multiModuleProjectDirectory}/enable-extra</exists>
              </file></activation><modules><module>extra</module></modules></profile>
            </profiles></project>"#,
    );
    write(&app, "extra/pom.xml", "<project><artifactId>extra</artifactId></project>");
    let extra = dunce::canonicalize(app.join("extra")).unwrap();
    let members = || reactor_member_dirs(&app, &ProfileActivation::default());
    assert!(!members().contains(&extra));
    write(root, "enable-extra", "");
    assert!(members().contains(&extra));
    assert_eq!(load_with_repo(&app, None).projects[0].modules, ["extra/pom.xml"]);
}

#[test]
fn the_compiler_plugin_decides_the_java_level_before_the_properties() {
    let tmp = tempfile::tempdir().unwrap();
    let plugins = |config: &str| {
        format!(
            "<plugins><plugin><artifactId>maven-compiler-plugin</artifactId><configuration>{config}</configuration></plugin></plugins>"
        )
    };
    let build = |config: &str| format!("<build>{}</build>", plugins(config));
    let managed = |config: &str| format!("<build><pluginManagement>{}</pluginManagement></build>", plugins(config));
    let properties = |props: &str| format!("<properties>{props}</properties>");
    // spring-boot-starter-parent passes `java.version` on as `maven.compiler.release`.
    let boot =
        properties("<java.version>17</java.version><maven.compiler.release>${java.version}</maven.compiler.release>");
    let parent = |content: &str| {
        format!(
            "<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version><packaging>pom</packaging>\
                 <modules><module>app</module></modules>{content}</project>"
        )
    };
    let module = |parent: &str, content: &str| {
        format!("<project>{parent}<artifactId>app</artifactId><version>1</version>{content}</project>")
    };
    let local = "<parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>";
    let unknown = "<parent><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-parent</artifactId>\
                       <version>3.4.1</version><relativePath/></parent>";
    // (parent, module): what `mvn compile` passes to javac for each, with the parent in the project.
    let cases = [
        (boot.clone(), module(local, &build("<release>21</release>"))),
        (
            managed("<release>21</release>"),
            module(local, &properties("<maven.compiler.release>17</maven.compiler.release>")),
        ),
        (
            properties("<maven.compiler.release>17</maven.compiler.release>"),
            module(local, &build("<source>11</source><target>11</target>")),
        ),
        (build("<release>17</release>"), module(local, &build("<source>21</source>"))),
        (
            properties("<java.version>17</java.version>"),
            module(local, &properties("<maven.compiler.source>11</maven.compiler.source>")),
        ),
        (properties("<java.version>17</java.version>"), module(local, "")),
        // Before its parent is downloaded, `java.version` is all there is to go by.
        (String::new(), module(unknown, &properties("<java.version>17</java.version>"))),
    ];
    let mut levels = Vec::new();
    for (i, (parent_content, module)) in cases.iter().enumerate() {
        let root = tmp.path().join(i.to_string());
        write(&root, "pom.xml", &parent(parent_content));
        write(&root, "app/pom.xml", module);
        levels.push(load_with_repo(&root, None).projects.iter().find(|p| p.dir == "app").unwrap().java_version);
    }
    assert_eq!(levels, [Some(21), Some(21), Some(17), Some(17), Some(11), None, Some(17)]);
}

#[test]
fn a_property_in_a_managed_scope_can_import_a_bom() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    let repo = tmp.path().join("repo");
    write(
        &root,
        "pom.xml",
        "<project><groupId>g</groupId><artifactId>app</artifactId><version>1</version>\
             <properties><bom.scope>import</bom.scope></properties>\
             <dependencyManagement><dependencies><dependency>\
             <groupId>g</groupId><artifactId>bom</artifactId><version>1</version>\
             <type>pom</type><scope>${bom.scope}</scope></dependency></dependencies></dependencyManagement></project>",
    );
    assert!(load_with_repo(&root, Some(repo.clone())).untracked_inputs);
    write(
        &repo,
        "g/bom/1/bom-1.pom",
        "<project><groupId>g</groupId><artifactId>bom</artifactId><version>1</version></project>",
    );
    assert!(load_with_repo(&root, Some(repo)).untracked_inputs);
}

#[test]
fn source_encoding_comes_from_the_pom_properties_and_is_inherited() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version>
              <packaging>pom</packaging><modules><module>legacy</module><module>modern</module></modules>
              <properties><legacy.charset>ISO-8859-15</legacy.charset>
                <project.build.sourceEncoding>${legacy.charset}</project.build.sourceEncoding></properties>
            </project>"#,
    );
    write(
        root,
        "legacy/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version></parent>
              <artifactId>legacy</artifactId></project>"#,
    );
    write(
        root,
        "modern/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version></parent>
              <artifactId>modern</artifactId>
              <properties><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties></project>"#,
    );
    write(
        root,
        "plain/pom.xml",
        r#"<project><artifactId>plain</artifactId>
              <properties><project.build.sourceEncoding>${undefined.charset}</project.build.sourceEncoding></properties></project>"#,
    );
    let encodings = |root: &Path| -> Vec<(String, Option<String>)> {
        load_with_repo(root, None).projects.into_iter().map(|p| (p.dir, p.source_encoding)).collect()
    };
    assert_eq!(
        encodings(root),
        [
            (String::new(), Some("ISO-8859-15".to_owned())),
            ("legacy".to_owned(), Some("ISO-8859-15".to_owned())),
            ("modern".to_owned(), Some("UTF-8".to_owned())),
        ]
    );
    assert_eq!(encodings(&root.join("plain")), [(String::new(), None)]);
    assert_eq!(encodings(&root.join("legacy")), [(String::new(), Some("ISO-8859-15".to_owned()))]);
    write(root, "bare/pom.xml", "<project><artifactId>bare</artifactId></project>");
    assert_eq!(encodings(&root.join("bare")), [(String::new(), None)]);
}

#[test]
fn interpolates_optional_before_reading_the_dependency_flag() {
    let tmp = tempfile::tempdir().unwrap();
    let pom = r#"<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>app</artifactId><version>1</version>
              <properties><opt.in>true</opt.in><opt.out>false</opt.out></properties>
              <dependencies>
                <dependency><groupId>g</groupId><artifactId>a</artifactId><version>1</version><optional>${opt.in}</optional></dependency>
                <dependency><groupId>g</groupId><artifactId>b</artifactId><version>1</version><optional>${opt.out}</optional></dependency>
                <dependency><groupId>g</groupId><artifactId>c</artifactId><version>1</version><optional>TRUE</optional></dependency>
                <dependency><groupId>g</groupId><artifactId>d</artifactId><version>1</version></dependency>
              </dependencies>
            </project>"#;
    write(tmp.path(), "pom.xml", pom);
    let model = load_with_repo(tmp.path(), None);
    let flags = |deps: &[MavenDependency]| deps.iter().map(|d| d.optional).collect::<Vec<_>>();
    assert_eq!(flags(&model.projects[0].dependencies), [true, false, true, false]);

    let effective = pom.replace("${opt.in}", "true").replace("${opt.out}", "false");
    assert_eq!(flags(&parse_effective_pom(&effective)[0].2), [true, false, true, false]);
}

#[test]
fn interpolates_dependency_keys_before_looking_up_managed_versions_and_scopes() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>app</artifactId><version>1</version>
              <properties><platform>linux</platform><lib.type>jar</lib.type></properties>
              <dependencyManagement><dependencies><dependency>
                <groupId>${project.groupId}</groupId><artifactId>native</artifactId><classifier>linux</classifier>
                <version>2</version><scope>runtime</scope>
              </dependency></dependencies></dependencyManagement>
              <dependencies>
                <dependency><groupId>demo</groupId><artifactId>native</artifactId>
                  <type>${lib.type}</type><classifier>${platform}</classifier></dependency>
                <dependency><groupId>demo</groupId><artifactId>native</artifactId><classifier>mac</classifier></dependency>
              </dependencies>
            </project>"#,
    );
    let model = load_with_repo(tmp.path(), None);
    let deps = &model.projects[0].dependencies;
    assert_eq!((deps[0].version.as_deref(), deps[0].scope.as_str()), (Some("2"), "runtime"));
    assert_eq!((deps[0].kind.as_str(), deps[0].classifier.as_deref()), ("jar", Some("linux")));
    assert_eq!((deps[1].version.as_deref(), deps[1].scope.as_str()), (None, "compile"));
}

#[test]
fn interpolates_dependency_keys_in_the_declaring_bom_and_keeps_local_overrides() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    write(
        &repo,
        "g/bom/1/bom-1.pom",
        r#"<project><groupId>g</groupId><artifactId>bom</artifactId><version>1</version><packaging>pom</packaging>
              <properties><platform>linux</platform></properties>
              <dependencyManagement><dependencies>
                <dependency><groupId>g</groupId><artifactId>lib</artifactId><classifier>${platform}</classifier><version>2</version></dependency>
                <dependency><groupId>g</groupId><artifactId>lib</artifactId><classifier>mac</classifier><version>3</version></dependency>
              </dependencies></dependencyManagement>
            </project>"#,
    );
    write(
        tmp.path(),
        "pom.xml",
        r#"<project><groupId>g</groupId><artifactId>app</artifactId><version>1</version>
              <properties><platform>mac</platform></properties>
              <dependencyManagement><dependencies>
                <dependency><groupId>g</groupId><artifactId>bom</artifactId><version>1</version><type>pom</type><scope>import</scope></dependency>
                <dependency><groupId>g</groupId><artifactId>lib</artifactId><classifier>${platform}</classifier><version>4</version></dependency>
              </dependencies></dependencyManagement>
              <dependencies>
                <dependency><groupId>g</groupId><artifactId>lib</artifactId><classifier>linux</classifier></dependency>
                <dependency><groupId>g</groupId><artifactId>lib</artifactId><classifier>mac</classifier></dependency>
              </dependencies>
            </project>"#,
    );
    let model = load_with_repo(tmp.path(), Some(repo));
    let deps = &model.projects[0].dependencies;
    assert_eq!((deps[0].version.as_deref(), deps[1].version.as_deref()), (Some("2"), Some("4")));
}

#[test]
fn imported_bom_interpolates_managed_scope_before_the_consumer() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    write(
        &repo,
        "g/bom/1/bom-1.pom",
        r#"<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>bom</artifactId><version>1</version><packaging>pom</packaging>
              <properties><lib.scope>runtime</lib.scope></properties>
              <dependencyManagement><dependencies>
                <dependency><groupId>g</groupId><artifactId>lib</artifactId><version>2</version><scope>${lib.scope}</scope></dependency>
                <dependency><groupId>g</groupId><artifactId>other</artifactId><version>3</version><scope>${lib.scope}</scope></dependency>
              </dependencies></dependencyManagement>
            </project>"#,
    );
    write(
        tmp.path(),
        "pom.xml",
        r#"<project><modelVersion>4.0.0</modelVersion><groupId>g</groupId><artifactId>app</artifactId><version>1</version>
              <properties><lib.scope>test</lib.scope></properties>
              <dependencyManagement><dependencies>
                <dependency><groupId>g</groupId><artifactId>bom</artifactId><version>1</version><type>pom</type><scope>import</scope></dependency>
              </dependencies></dependencyManagement>
              <dependencies>
                <dependency><groupId>g</groupId><artifactId>lib</artifactId></dependency>
                <dependency><groupId>g</groupId><artifactId>other</artifactId><scope>provided</scope></dependency>
              </dependencies>
            </project>"#,
    );
    let model = load_with_repo(tmp.path(), Some(repo));
    let deps = &model.projects[0].dependencies;
    assert_eq!(deps[0].scope, "runtime");
    assert_eq!(deps[1].scope, "provided");
}

#[test]
fn multi_module_reactor_without_dot_mvn_shares_parent_and_bom_contexts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("reactor");
    let repo = tmp.path().join("repo");
    write(
        &repo,
        "g/bom/1/bom-1.pom",
        r#"<project><groupId>g</groupId><artifactId>bom</artifactId><version>1</version><packaging>pom</packaging>
              <properties><lib.ver>2.5</lib.ver></properties>
              <dependencyManagement><dependencies>
                <dependency><groupId>g</groupId><artifactId>lib</artifactId><version>${lib.ver}</version></dependency>
              </dependencies></dependencyManagement>
            </project>"#,
    );
    let module_count = 20usize;
    let modules: String = (0..module_count).map(|i| format!("<module>mod-{i}</module>")).collect();
    write(
        &root,
        "pom.xml",
        &format!(
            r#"<project><groupId>g</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging>
                  <dependencyManagement><dependencies>
                    <dependency><groupId>g</groupId><artifactId>bom</artifactId><version>1</version><type>pom</type><scope>import</scope></dependency>
                  </dependencies></dependencyManagement>
                  <modules>{modules}</modules>
                </project>"#
        ),
    );
    for i in 0..module_count {
        write(
            &root,
            &format!("mod-{i}/pom.xml"),
            &format!(
                r#"<project>
                      <parent><groupId>g</groupId><artifactId>root</artifactId><version>1</version></parent>
                      <artifactId>mod-{i}</artifactId>
                      <dependencies><dependency><groupId>g</groupId><artifactId>lib</artifactId></dependency></dependencies>
                    </project>"#
            ),
        );
    }
    let mut resolver = Resolver::new(Some(repo), ProfileActivation::default());
    let model = load_resolving(&mut resolver, &root, &[], vec![root.join("pom.xml")]);
    assert_eq!(model.projects.len(), module_count + 1);
    for project in &model.projects[1..] {
        assert_eq!(project.dependencies[0].version.as_deref(), Some("2.5"));
    }
    // Only root (for `pom` and `jar`) and the imported BOM (`pom`) are cached; leaf `jar`
    // modules are skipped, and every cached entry shares `ContextScope::Default`.
    assert_eq!(resolver.contexts.len(), 3);
    assert!(resolver.contexts.keys().all(|(_, scope, _)| *scope == ContextScope::Default));
    assert_eq!(resolver.resolved_boms.len(), 1);
}

#[test]
fn module_maven_config_and_per_project_profiles_stay_isolated() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("reactor");
    write(
        &root,
        "pom.xml",
        r#"<project><groupId>g</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging>
              <properties><from.config>base</from.config></properties>
              <dependencyManagement><dependencies>
                <dependency><groupId>g</groupId><artifactId>cfg</artifactId><version>${from.config}</version></dependency>
              </dependencies></dependencyManagement>
              <modules><module>a</module><module>b</module><module>c</module></modules>
            </project>"#,
    );
    for name in ["a", "b", "c"] {
        write(
            &root,
            &format!("{name}/pom.xml"),
            &format!(
                r#"<project>
                      <parent><groupId>g</groupId><artifactId>root</artifactId><version>1</version></parent>
                      <artifactId>{name}</artifactId>
                      <dependencies><dependency><groupId>g</groupId><artifactId>cfg</artifactId></dependency></dependencies>
                    </project>"#
            ),
        );
    }
    write(&root, "a/.mvn/maven.config", "-Dfrom.config=custom\n");

    let mut resolver = Resolver::new(None, ProfileActivation::default());
    let model = load_resolving(&mut resolver, &root, &[], vec![root.join("pom.xml")]);
    let version =
        |name: &str| model.projects.iter().find(|p| p.artifact_id == name).unwrap().dependencies[0].version.as_deref();
    assert_eq!(version("a"), Some("custom"));
    assert_eq!(version("b"), Some("base"));
    assert_eq!(version("c"), Some("base"));
    // `root` is cached once for `pom` (Default), once for `jar` (Default, shared by `b` and `c`),
    // and once for `jar` (`Config(a/.mvn/maven.config)`).
    assert_eq!(resolver.contexts.len(), 3);

    // Now add a file-activated profile on the root parent: each module gets its own `Project` scope.
    write(
        &root,
        "pom.xml",
        r#"<project><groupId>g</groupId><artifactId>root</artifactId><version>1</version><packaging>pom</packaging>
              <properties><from.config>base</from.config><from.file>off</from.file></properties>
              <profiles>
                <profile>
                  <id>flag</id>
                  <activation><file><exists>flag.txt</exists></file></activation>
                  <properties><from.file>on</from.file></properties>
                </profile>
              </profiles>
              <dependencyManagement><dependencies>
                <dependency><groupId>g</groupId><artifactId>cfg</artifactId><version>${from.config}</version></dependency>
                <dependency><groupId>g</groupId><artifactId>file</artifactId><version>${from.file}</version></dependency>
              </dependencies></dependencyManagement>
              <modules><module>a</module><module>b</module><module>c</module></modules>
            </project>"#,
    );
    for name in ["a", "b", "c"] {
        write(
            &root,
            &format!("{name}/pom.xml"),
            &format!(
                r#"<project>
                      <parent><groupId>g</groupId><artifactId>root</artifactId><version>1</version></parent>
                      <artifactId>{name}</artifactId>
                      <dependencies>
                        <dependency><groupId>g</groupId><artifactId>cfg</artifactId></dependency>
                        <dependency><groupId>g</groupId><artifactId>file</artifactId></dependency>
                      </dependencies>
                    </project>"#
            ),
        );
    }
    write(&root, "b/flag.txt", "");

    let model = load_with_repo(&root, None);
    let versions = |name: &str| {
        let project = model.projects.iter().find(|p| p.artifact_id == name).unwrap();
        (project.dependencies[0].version.as_deref(), project.dependencies[1].version.as_deref())
    };
    assert_eq!(versions("a"), (Some("custom"), Some("off")));
    assert_eq!(versions("b"), (Some("base"), Some("on")));
    assert_eq!(versions("c"), (Some("base"), Some("off")));
}

#[test]
fn cyclic_repository_bom_import_marks_resolver_incomplete() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    let repo = tmp.path().join("repo");
    write(
        &repo,
        "g/bom-a/1/bom-a-1.pom",
        r#"<project><groupId>g</groupId><artifactId>bom-a</artifactId><version>1</version><packaging>pom</packaging>
              <dependencyManagement><dependencies>
                <dependency><groupId>g</groupId><artifactId>bom-b</artifactId><version>1</version><type>pom</type><scope>import</scope></dependency>
              </dependencies></dependencyManagement>
            </project>"#,
    );
    write(
        &repo,
        "g/bom-b/1/bom-b-1.pom",
        r#"<project><groupId>g</groupId><artifactId>bom-b</artifactId><version>1</version><packaging>pom</packaging>
              <dependencyManagement><dependencies>
                <dependency><groupId>g</groupId><artifactId>bom-a</artifactId><version>1</version><type>pom</type><scope>import</scope></dependency>
              </dependencies></dependencyManagement>
            </project>"#,
    );
    write(
        &root,
        "pom.xml",
        r#"<project><groupId>g</groupId><artifactId>app</artifactId><version>1</version>
              <dependencyManagement><dependencies>
                <dependency><groupId>g</groupId><artifactId>bom-a</artifactId><version>1</version><type>pom</type><scope>import</scope></dependency>
              </dependencies></dependencyManagement>
            </project>"#,
    );
    let mut resolver = Resolver::new(Some(repo), ProfileActivation::default());
    load_resolving(&mut resolver, &root, &[], vec![root.join("pom.xml")]);
    assert!(resolver.incomplete);
    assert!(resolver.resolved_boms.is_empty());
}

#[test]
fn multi_module_parent_properties_and_managed_versions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "pom.xml", PARENT);
    write(
        root,
        "core/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version></parent>
              <artifactId>core</artifactId>
              <dependencies><dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId></dependency></dependencies>
            </project>"#,
    );
    write(
        root,
        "app/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version></parent>
              <artifactId>app</artifactId><name>Demo App</name><packaging>war</packaging>
              <dependencies>
                <dependency><groupId>${project.groupId}</groupId><artifactId>core</artifactId><version>${project.version}</version></dependency>
                <dependency><groupId>x</groupId><artifactId>opt</artifactId><version>2</version><optional>true</optional><scope>provided</scope></dependency>
              </dependencies>
              <build><plugins>
                <plugin><groupId>org.springframework.boot</groupId><artifactId>spring-boot-maven-plugin</artifactId>
                  <executions><execution><goals><goal>repackage</goal><goal>custom</goal></goals></execution></executions>
                </plugin>
              </plugins></build>
            </project>"#,
    );
    write(root, "extra/pom.xml", "<project><artifactId>extra</artifactId></project>");
    let model = load_with_repo(root, None);
    let names: Vec<(&str, &str, bool)> =
        model.projects.iter().map(|p| (p.pom.as_str(), p.display_name.as_str(), p.aggregated)).collect();
    assert_eq!(
        names,
        [("pom.xml", "parent build", false), ("core/pom.xml", "core", true), ("app/pom.xml", "Demo App", true)]
    );
    let parent = &model.projects[0];
    assert_eq!(parent.modules, ["core/pom.xml", "app/pom.xml"]);
    assert_eq!(parent.packaging, "pom");
    assert_eq!(parent.dir, "");
    let prefixes: Vec<&str> = parent.plugins.iter().map(|p| p.prefix.as_str()).collect();
    assert_eq!(prefixes, ["clean", "install", "deploy", "site"]);

    let core = &model.projects[1];
    assert_eq!((core.group_id.as_str(), core.version.as_str(), core.dir.as_str()), ("demo", "1.0", "core"));
    assert_eq!(core.parent.as_deref(), Some("demo:parent:1.0"));
    assert_eq!(core.java_version, Some(21));
    let junit = &core.dependencies[0];
    assert_eq!((junit.version.as_deref(), junit.scope.as_str()), (Some("5.10.2"), "test"));
    let surefire = core.plugins.iter().find(|p| p.prefix == "surefire").unwrap();
    assert_eq!(surefire.version.as_deref(), Some("3.2.5"));
    assert_eq!(surefire.goals, ["help", "test"]);
    assert!(core.plugins.iter().any(|p| p.prefix == "jar"));

    let app = &model.projects[2];
    assert_eq!(app.packaging, "war");
    let deps: Vec<(String, Option<String>, String, bool)> = app
        .dependencies
        .iter()
        .map(|d| (d.artifact_id.clone(), d.version.clone(), d.scope.clone(), d.optional))
        .collect();
    assert_eq!(
        deps,
        [
            ("core".into(), Some("1.0".into()), "compile".into(), false),
            ("opt".into(), Some("2".into()), "provided".into(), true)
        ]
    );
    assert_eq!(app.dependencies[0].group_id, "demo");
    let boot = &app.plugins[0];
    assert_eq!((boot.prefix.as_str(), boot.group_id.as_str()), ("spring-boot", "org.springframework.boot"));
    assert!(boot.goals.contains(&"run".to_owned()) && boot.goals.contains(&"custom".to_owned()));
    assert!(boot.goals.windows(2).all(|w| w[0] <= w[1]), "sorted");
    assert!(app.plugins.iter().any(|p| p.prefix == "war") && !app.plugins.iter().any(|p| p.prefix == "jar"));

    let profiles: Vec<(&str, bool)> = model.profiles.iter().map(|p| (p.id.as_str(), p.active_by_default)).collect();
    assert_eq!(profiles, [("dev", true), ("extra", false)]);
    assert_eq!(parent.profiles, ["dev", "extra"]);
    assert_eq!(core.profiles, ["dev", "extra"], "a module inherits its parent's profiles");
    assert!(model.projects.iter().all(|p| p.command == if cfg!(windows) { "mvn.cmd" } else { "mvn" }));
}

/// Add Maven Projects: a POM inside the project that no reactor lists becomes an
/// independent top-level project; one the root reactor lists stays its module.
#[test]
fn linked_poms_outside_the_reactor_are_top_level_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        "<project><groupId>demo</groupId><artifactId>main</artifactId><version>1.0</version><packaging>pom</packaging><modules><module>core</module></modules></project>",
    );
    write(
        root,
        "core/pom.xml",
        "<project><groupId>demo</groupId><artifactId>core</artifactId><version>1.0</version></project>",
    );
    write(
        root,
        "stub/pom.xml",
        "<project><groupId>demo</groupId><artifactId>stub</artifactId><version>1.0</version></project>",
    );
    let top = |m: &MavenModel| m.projects.iter().map(|p| (p.dir.clone(), p.aggregated)).collect::<Vec<_>>();

    assert_eq!(top(&load_with_linked(root, None, &[], &[])), [("".into(), false), ("core".into(), true)]);
    let linked: Vec<String> =
        ["stub/pom.xml", "./core/pom.xml", "../outside/pom.xml", "missing/pom.xml"].map(String::from).into();
    assert_eq!(
        top(&load_with_linked(root, None, &[], &linked)),
        [("".into(), false), ("core".into(), true), ("stub".into(), false)]
    );

    // Deeper than the folder search reaches: only the link makes it a Maven project.
    let deep = tempfile::tempdir().unwrap();
    write(deep.path(), "a/b/c/tool/pom.xml", "<project><artifactId>tool</artifactId></project>");
    let settings =
        ide_core::settings::MavenSettings { linked_projects: vec!["a/b/c/tool/pom.xml".into()], ..Default::default() };
    assert!(!has_projects(deep.path(), &Default::default()));
    assert!(has_projects(deep.path(), &settings));
    assert_eq!(top(&load_linked(deep.path(), &settings)), [("a/b/c/tool".into(), false)]);
}

#[test]
fn explicitly_linked_alternate_pom_is_loaded_beside_the_default() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "pom.xml", "<project><artifactId>default</artifactId></project>");
    write(root, "pom-xc.xml", "<project><artifactId>alternate</artifactId></project>");
    write(root, "build.xml", "<project><artifactId>other</artifactId></project>");

    let linked = normalize_linked_poms(root, &["./pom-xc.xml".into(), "pom-xc.xml".into(), "build.xml".into()]);
    assert_eq!(linked, ["pom-xc.xml"]);
    let projects = |links: &[String]| {
        load_with_linked(root, None, &[], links).projects.into_iter().map(|p| p.pom).collect::<Vec<_>>()
    };
    assert_eq!(projects(&[]), ["pom.xml"]);
    assert_eq!(projects(&linked), ["pom.xml", "pom-xc.xml"]);
}

#[test]
fn chosen_profiles_bring_their_modules_and_dependencies() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version><packaging>pom</packaging>
              <modules><module>core</module></modules>
              <profiles>
                <profile><id>flink-1.17</id><activation><activeByDefault>true</activeByDefault></activation>
                  <modules><module>flink-1.17</module></modules></profile>
                <profile><id>flink-1.20</id><modules><module>flink-1.20</module></modules>
                  <dependencies><dependency><groupId>org.apache.flink</groupId><artifactId>flink-core</artifactId><version>1.20.0</version></dependency></dependencies>
                </profile>
              </profiles>
            </project>"#,
    );
    for m in ["core", "flink-1.17", "flink-1.20"] {
        write(
            root,
            &format!("{m}/pom.xml"),
            &format!(
                "<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version></parent><artifactId>{m}</artifactId></project>"
            ),
        );
    }
    let dirs = |m: &MavenModel| m.projects.iter().map(|p| p.dir.clone()).collect::<Vec<_>>();
    let flink = |m: &MavenModel, dir: &str| {
        m.projects.iter().find(|p| p.dir == dir).unwrap().dependencies.iter().any(|d| d.artifact_id == "flink-core")
    };

    let default = load_with(root, None, &[]);
    assert_eq!(dirs(&default), ["", "core", "flink-1.17"]);
    assert!(!flink(&default, "core"));

    // Choosing another profile of the POM turns its activeByDefault one off (as `-P` does).
    let chosen = load_with(root, None, &["flink-1.20".into()]);
    assert_eq!(dirs(&chosen), ["", "core", "flink-1.20"]);
    assert!(flink(&chosen, "core"), "a module inherits the chosen profile's dependencies");

    let both = load_with(root, None, &["flink-1.20".into(), "flink-1.17".into()]);
    assert_eq!(dirs(&both), ["", "core", "flink-1.17", "flink-1.20"]);
    assert_eq!(dirs(&load_with(root, None, &["!flink-1.17".into()])), ["", "core"]);
}

#[test]
fn profiles_of_a_parent_pom_are_inherited() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version>
              <packaging>pom</packaging><modules><module>child</module></modules>
              <profiles>
                <profile><id>jdk8</id></profile>
                <profile><id>jdk21</id><activation><activeByDefault>true</activeByDefault></activation></profile>
              </profiles>
            </project>"#,
    );
    write(
        root,
        "child/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1.0</version></parent>
              <artifactId>child</artifactId>
              <profiles><profile><id>own</id></profile></profiles>
            </project>"#,
    );
    let model = load_with_repo(root, None);
    let child = &model.projects[1];
    // `-Pjdk8` on the module activates the parent's profile, so it is listed.
    assert_eq!(child.profiles, ["jdk8", "jdk21", "own"]);
    let profiles: Vec<(&str, bool)> = model.profiles.iter().map(|p| (p.id.as_str(), p.active_by_default)).collect();
    assert_eq!(profiles, [("jdk8", false), ("jdk21", true), ("own", false)]);
}

/// A profile `<os>`-activated on this machine shows as active by default in the tool
/// window, so unchecking it sends an explicit `-P !id` — the only way to keep Maven's
/// own `<os>` activation from putting the profile in the build (#8171). An `<os>`
/// block naming another platform stays unchecked.
#[test]
fn os_activated_profiles_count_as_active_by_default_here() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (windows, this_machine) = match std::env::consts::OS {
        "macos" => ("<family>windows</family>", "<family>mac</family>"),
        "linux" => ("<family>windows</family>", "<family>unix</family>"),
        _ => ("<name>linux</name>", "<family>windows</family>"),
    };
    write(
        root,
        "pom.xml",
        format!(
            r#"<project><groupId>demo</groupId><artifactId>demo</artifactId><version>1.0</version>
                  <profiles>
                    <profile><id>other-platform</id><activation><os>{}</os></activation></profile>
                    <profile><id>this-platform</id><activation><os>{}</os></activation></profile>
                  </profiles>
                </project>"#,
            windows, this_machine
        )
        .as_str(),
    );
    let model = load_with_repo(root, None);
    let profile = |id: &str| model.profiles.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("missing {id}"));
    assert!(profile("this-platform").active_by_default, "<os> activation on this machine counts as active by default");
    assert!(!profile("other-platform").active_by_default, "another platform's <os> activation stays off");

    // A name without a family works too, and an empty <os> block (no fields) never matches.
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>demo</artifactId><version>1.0</version>
              <profiles>
                <profile><id>by-name</id><activation><os><name>not-an-os</name></os></activation></profile>
              </profiles>
            </project>"#,
    );
    let model = load_with_repo(root, None);
    assert!(!model.profiles.iter().any(|p| p.id == "by-name" && p.active_by_default));

    // A negated family matches every other platform, as in Maven.
    let other = if std::env::consts::OS == "windows" { "mac" } else { "windows" };
    write(
        root,
        "pom.xml",
        format!(
            r#"<project><groupId>demo</groupId><artifactId>demo</artifactId><version>1.0</version>
                  <profiles>
                    <profile><id>not-other</id><activation><os><family>!{other}</family></os></activation></profile>
                  </profiles>
                </project>"#
        )
        .as_str(),
    );
    let model = load_with_repo(root, None);
    assert!(model.profiles.iter().any(|p| p.id == "not-other" && p.active_by_default));
}

#[test]
fn parent_and_bom_from_the_local_repository_and_wrapper() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let root = tmp.path().join("proj");
    write(
        &repo,
        "org/boot/boot-parent/3.0/boot-parent-3.0.pom",
        r#"<project><groupId>org.boot</groupId><artifactId>boot-parent</artifactId><version>3.0</version>
              <properties><java.version>17</java.version><lib.version>9.9</lib.version>
                <maven.compiler.release>${java.version}</maven.compiler.release></properties>
              <dependencyManagement><dependencies>
                <dependency><groupId>org.boot</groupId><artifactId>bom</artifactId><version>${project.parent.version}</version><type>pom</type><scope>import</scope></dependency>
                <dependency><groupId>org.boot</groupId><artifactId>web</artifactId><version>${lib.version}</version></dependency>
              </dependencies></dependencyManagement>
              <build><plugins><plugin><groupId>org.boot</groupId><artifactId>boot-maven-plugin</artifactId><version>${project.version}</version></plugin></plugins></build>
              <parent><groupId>org.boot</groupId><artifactId>root</artifactId><version>3.0</version></parent>
            </project>"#,
    );
    write(
        &repo,
        "org/boot/root/3.0/root-3.0.pom",
        "<project><groupId>org.boot</groupId><artifactId>root</artifactId><version>3.0</version></project>",
    );
    write(
        &repo,
        "org/boot/bom/3.0/bom-3.0.pom",
        r#"<project><groupId>org.boot</groupId><artifactId>bom</artifactId><version>3.0</version>
              <properties><json.version>2.1</json.version></properties>
              <dependencyManagement><dependencies>
                <dependency><groupId>org.json</groupId><artifactId>json</artifactId><version>${json.version}</version></dependency>
                <dependency><groupId>org.boot</groupId><artifactId>web</artifactId><version>0.1</version></dependency>
              </dependencies></dependencyManagement>
            </project>"#,
    );
    write(
        &root,
        "pom.xml",
        r#"<project><parent><groupId>org.boot</groupId><artifactId>boot-parent</artifactId><version>3.0</version><relativePath/></parent>
              <groupId>com.example</groupId><artifactId>demo</artifactId><version>0.1-SNAPSHOT</version>
              <dependencies>
                <dependency><groupId>org.boot</groupId><artifactId>web</artifactId></dependency>
                <dependency><groupId>org.json</groupId><artifactId>json</artifactId></dependency>
                <dependency><groupId>unknown</groupId><artifactId>x</artifactId></dependency>
              </dependencies>
            </project>"#,
    );
    let wrapper = if cfg!(windows) { "mvnw.cmd" } else { "mvnw" };
    write(&root, wrapper, "#!/bin/sh");
    let model = load_with_repo(&root, Some(repo));
    let p = &model.projects[0];
    assert_eq!(p.java_version, Some(17));
    let versions: Vec<Option<&str>> = p.dependencies.iter().map(|d| d.version.as_deref()).collect();
    assert_eq!(versions, [Some("9.9"), Some("2.1"), None], "parent's own entry wins over its BOM");
    let boot = p.plugins.iter().find(|pl| pl.artifact_id == "boot-maven-plugin").unwrap();
    assert_eq!(boot.version.as_deref(), Some("0.1-SNAPSHOT"), "interpolated with the child's version");
    assert_eq!(boot.prefix, "boot");
    assert!(p.command.ends_with(wrapper) && Path::new(&p.command).is_absolute());
}

#[test]
fn non_utf8_pom_with_declared_encoding_is_a_build() {
    // Issue #2439: a GBK `pom.xml` is not valid UTF-8; it must still load
    // instead of vanishing as "No maven project".
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (bytes, _, _) = encoding_rs::GBK.encode(
        "<?xml version=\"1.0\" encoding=\"GBK\"?>\n<project><groupId>g</groupId>\
             <artifactId>应用</artifactId><version>1</version><name>演示</name></project>",
    );
    std::fs::write(root.join("pom.xml"), bytes.as_ref()).unwrap();
    let model = load_with_repo(root, None);
    assert_eq!(model.projects.len(), 1);
    assert_eq!(model.projects[0].artifact_id, "应用");
    assert_eq!(model.projects[0].display_name, "演示");
    assert!(is_maven_project(root));
}

#[test]
fn aggregate_pom_in_src_is_a_build() {
    // Issue #1001: `src/pom.xml` aggregating modules under `src/` is recognized,
    // with its modules loaded — while `src` stays unsearched otherwise.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "src/pom.xml",
        "<project><groupId>g</groupId><artifactId>parent</artifactId><packaging>pom</packaging>\
             <modules><module>app</module></modules></project>",
    );
    write(root, "src/app/pom.xml", "<project><groupId>g</groupId><artifactId>app</artifactId></project>");
    let model = load_with_repo(root, None);
    let names: Vec<&str> = model.projects.iter().map(|p| p.artifact_id.as_str()).collect();
    assert_eq!(names, ["parent", "app"]);
    assert!(is_maven_project(root));
}

#[test]
fn property_interpolation() {
    let props: HashMap<String, String> = [("a", "${b}-x"), ("b", "1"), ("project.version", "2"), ("self", "${self}")]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    assert_eq!(interpolate("v${a}/${pom.version}/${missing}/${", &props), "v1-x/2/${missing}/${");
    assert_eq!(interpolate("${self}", &props), "${self}");
}

#[test]
fn prefixes() {
    assert_eq!(goal_prefix("maven-surefire-plugin"), "surefire");
    assert_eq!(goal_prefix("spring-boot-maven-plugin"), "spring-boot");
    assert_eq!(goal_prefix("frontend-plugin"), "frontend");
    assert_eq!(goal_prefix("odd"), "odd");
}
