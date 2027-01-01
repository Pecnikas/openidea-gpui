use super::write;
use crate::maven::MavenProject;
use crate::maven::effective::build_files;
use crate::maven::model::{launch_inputs, load_with_repo};

#[test]
fn launch_inputs_skip_generated_sources_under_the_project_build_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        "<project><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version>\
             <packaging>pom</packaging><modules><module>app</module></modules></project>",
    );
    write(
        root,
        "app/pom.xml",
        r#"<project><parent><groupId>demo</groupId><artifactId>parent</artifactId><version>1</version></parent>
               <artifactId>app</artifactId><build><plugins><plugin>
                 <groupId>org.codehaus.mojo</groupId><artifactId>build-helper-maven-plugin</artifactId>
                 <executions><execution><configuration><sources>
                   <source>${project.build.directory}/generated-sources/java</source>
                 </sources></configuration></execution></executions>
               </plugin></plugins></build></project>"#,
    );
    let model = load_with_repo(root, None);
    let projects: Vec<&MavenProject> = model.projects.iter().collect();
    let inputs = launch_inputs(root, &projects, None).expect("portable launch inputs");
    assert!(!inputs.contains(&root.join("app/target/generated-sources/java")), "{inputs:?}");
    assert!(inputs.contains(&root.join("app/src")), "conventional sources stay fingerprinted");
}

#[test]
fn launch_inputs_expand_user_home_in_file_activation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>app</artifactId><version>1</version>
               <profiles><profile><id>home</id><activation><file>
                 <missing>${user.home}/.openidea-launch-inputs-absent</missing>
               </file></activation></profile></profiles></project>"#,
    );
    let model = load_with_repo(root, None);
    let projects: Vec<&MavenProject> = model.projects.iter().collect();
    let inputs = launch_inputs(root, &projects, None).expect("user.home resolves like activation does");
    let home = dirs::home_dir().unwrap();
    assert!(inputs.contains(&home.join(".openidea-launch-inputs-absent")), "{inputs:?}");
}

#[test]
fn launch_inputs_disable_reuse_for_file_activation_on_the_build_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        r#"<project><groupId>demo</groupId><artifactId>app</artifactId><version>1</version>
               <build><directory>${project.basedir}/custom-build</directory></build>
               <profiles><profile><id>generated</id><activation><file>
                 <exists>${project.build.directory}/enable-profile</exists>
               </file></activation></profile></profiles></project>"#,
    );
    let model = load_with_repo(root, None);
    let projects: Vec<&MavenProject> = model.projects.iter().collect();
    assert!(launch_inputs(root, &projects, None).is_none());
}

#[test]
fn cache_inputs_follow_the_relative_parent_chain_of_retained_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let root = base.join("reactor");
    write(
        &base,
        "shared/pom.xml",
        "<project><groupId>g</groupId><artifactId>shared</artifactId><version>1</version></project>",
    );
    write(
        &root,
        "pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>shared</artifactId><version>1</version>\
            <relativePath>../shared</relativePath></parent><artifactId>parent</artifactId><packaging>pom</packaging>\
            <modules><module>a</module><module>b</module></modules></project>",
    );
    for name in ["a", "b"] {
        write(
            &root,
            &format!("{name}/pom.xml"),
            &format!(
                "<project><parent><groupId>g</groupId><artifactId>parent</artifactId>\
                <version>1</version></parent><artifactId>{name}</artifactId></project>"
            ),
        );
    }
    let mut model = load_with_repo(&root, None);
    let files = build_files(&root, &model);
    assert_eq!(files.len(), 4);
    assert!(files.contains(&base.join("shared/pom.xml")));
    model.projects.retain(|p| p.artifact_id == "a");
    model.refresh_parent_files();
    let files = build_files(&root, &model);
    assert_eq!(files.len(), 3);
    assert!(files.contains(&root.join("pom.xml")));
    assert!(files.contains(&base.join("shared/pom.xml")));
    model.projects.clear();
    model.refresh_parent_files();
    assert!(build_files(&root, &model).is_empty());
}

#[test]
fn cache_inputs_follow_a_relative_parent_chain_past_the_model_depth() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    // p0 at the top, p11 under it, and the module inheriting p11.
    let mut dir = base.clone();
    for level in 0..12 {
        let parent = if level == 0 {
            String::new()
        } else {
            format!("<parent><groupId>g</groupId><artifactId>p{}</artifactId><version>1</version></parent>", level - 1)
        };
        write(
            &dir,
            "pom.xml",
            &format!(
                "<project>{parent}<groupId>g</groupId><artifactId>p{level}</artifactId><version>1</version></project>"
            ),
        );
        dir.push(format!("l{level}"));
    }
    write(
        &dir,
        "pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>p11</artifactId><version>1</version></parent>\
            <artifactId>m</artifactId></project>",
    );
    let files = build_files(&dir, &load_with_repo(&dir, None));
    assert_eq!(files.len(), 13, "{files:?}");
    assert!(files.contains(&base.join("pom.xml")), "{files:?}");
}

#[test]
fn an_imported_bom_missing_from_the_repository_is_an_untracked_input() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    let pom = |deps: &str| {
        format!(
            "<project><groupId>g</groupId><artifactId>app</artifactId><version>1</version>\
                <dependencyManagement><dependencies>{deps}</dependencies></dependencyManagement></project>"
        )
    };
    write(&root, "pom.xml", &pom(""));
    let repo = tmp.path().join("repo");
    assert!(!load_with_repo(&root, Some(repo.clone())).untracked_inputs);
    write(
        &root,
        "pom.xml",
        &pom("<dependency><groupId>g</groupId><artifactId>bom</artifactId><version>1</version>\
                <type>pom</type><scope>import</scope></dependency>"),
    );
    assert!(load_with_repo(&root, Some(repo.clone())).untracked_inputs);
    // Found in the repository it is still read from outside the hashed POMs.
    write(
        &repo,
        "g/bom/1/bom-1.pom",
        "<project><groupId>g</groupId><artifactId>bom</artifactId><version>1</version></project>",
    );
    let model = load_with_repo(&root, Some(repo));
    assert!(model.untracked_inputs);
}

#[test]
fn a_profile_activated_by_a_file_is_an_untracked_input() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    write(
        &root,
        "pom.xml",
        "<project><groupId>g</groupId><artifactId>app</artifactId><version>1</version><profiles><profile>\
            <id>extra</id><activation><file><exists>../other/extra/pom.xml</exists></file></activation>\
            </profile></profiles></project>",
    );
    assert!(load_with_repo(&root, None).untracked_inputs);
}

#[test]
fn maven_options_in_dot_mvn_are_listed_while_they_exist() {
    for name in ["maven.config", "extensions.xml", "jvm.config"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("app");
        write(
            &root,
            "pom.xml",
            "<project><groupId>g</groupId><artifactId>app</artifactId><version>1</version></project>",
        );
        write(&root, ".mvn/wrapper/maven-wrapper.properties", "");
        assert!(load_with_repo(&root, None).option_files.is_empty(), "{name}");
        write(&root, &format!(".mvn/{name}"), "");
        let model = load_with_repo(&root, None);
        assert!(!model.untracked_inputs, "{name}");
        assert_eq!(model.option_files, [root.join(".mvn").join(name)], "{name}");
        assert_eq!(build_files(&root, &model), [root.join("pom.xml")], "{name}");
    }
}

#[test]
fn cache_inputs_stop_at_a_relative_parent_cycle() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("r");
    write(
        &root,
        "pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>b</artifactId><version>1</version>\
            <relativePath>b/pom.xml</relativePath></parent><artifactId>a</artifactId></project>",
    );
    write(
        &root,
        "b/pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>a</artifactId><version>1</version>\
            <relativePath>../pom.xml</relativePath></parent><artifactId>b</artifactId></project>",
    );
    let model = load_with_repo(&root, None);
    assert_eq!(model.parent_poms["pom.xml"], [(root.join("b/pom.xml"), None)]);
    assert_eq!(build_files(&root, &model), [root.join("pom.xml"), root.join("b/pom.xml")]);
}

#[test]
fn cache_inputs_skip_relative_parents_of_repository_poms() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    write(
        &repo,
        "g/base/1/base-1.pom",
        "<project><groupId>g</groupId><artifactId>base</artifactId><version>1</version></project>",
    );
    write(
        &repo,
        "g/parent/1/parent-1.pom",
        "<project><parent><groupId>g</groupId><artifactId>base</artifactId><version>1</version>\
            <relativePath>../../base/1/base-1.pom</relativePath></parent><artifactId>parent</artifactId></project>",
    );
    let root = tmp.path().join("app");
    write(
        &root,
        "pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>parent</artifactId><version>1</version>\
            <relativePath/></parent><artifactId>app</artifactId></project>",
    );
    let model = load_with_repo(&root, Some(repo));
    assert_eq!(build_files(&root, &model), [root.join("pom.xml")]);
}

#[test]
fn cache_inputs_skip_a_relative_parent_of_another_version() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "shared/pom.xml",
        "<project><groupId>g</groupId><artifactId>parent</artifactId><version>2</version></project>",
    );
    let root = tmp.path().join("app");
    write(
        &root,
        "pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>parent</artifactId><version>1</version>\
            <relativePath>../shared</relativePath></parent><artifactId>app</artifactId></project>",
    );
    assert_eq!(build_files(&root, &load_with_repo(&root, None)), [root.join("pom.xml")]);
}

#[cfg(unix)]
#[test]
fn cache_inputs_take_the_parent_of_a_symlinked_module_lexically() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let coords = "<groupId>g</groupId><artifactId>root</artifactId><version>1</version>";
    write(
        &base,
        "reactor/pom.xml",
        &format!("<project>{coords}<packaging>pom</packaging><modules><module>module</module></modules></project>"),
    );
    write(&base, "external/pom.xml", &format!("<project>{coords}<packaging>pom</packaging></project>"));
    write(
        &base,
        "external/child/pom.xml",
        &format!("<project><parent>{coords}</parent><artifactId>child</artifactId></project>"),
    );
    std::os::unix::fs::symlink(base.join("external/child"), base.join("reactor/module")).unwrap();
    let root = base.join("reactor");
    let files = build_files(&root, &load_with_repo(&root, None));
    assert!(!files.contains(&base.join("external/pom.xml")), "{files:?}");
}

#[cfg(unix)]
#[test]
fn a_symlinked_module_takes_the_relative_parent_next_to_the_link() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    write(
        &base,
        "reactor/pom.xml",
        "<project><groupId>g</groupId><artifactId>agg</artifactId><version>1</version>\
            <packaging>pom</packaging><modules><module>module</module></modules></project>",
    );
    // Next to the link: Maven reads it, and goes on to its own parent.
    write(
        &base,
        "shared/pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>top</artifactId><version>1</version>\
            <relativePath>../top</relativePath></parent><artifactId>p</artifactId><version>1</version></project>",
    );
    write(
        &base,
        "top/pom.xml",
        "<project><groupId>g</groupId><artifactId>top</artifactId><version>1</version></project>",
    );
    // Next to the link target, with another version.
    write(
        &base,
        "external/shared/pom.xml",
        "<project><groupId>g</groupId><artifactId>p</artifactId><version>2</version></project>",
    );
    write(
        &base,
        "external/deep/child/pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>p</artifactId><version>1</version>\
            <relativePath>../../shared/pom.xml</relativePath></parent><artifactId>child</artifactId></project>",
    );
    std::os::unix::fs::symlink(base.join("external/deep/child"), base.join("reactor/module")).unwrap();
    let root = base.join("reactor");
    let model = load_with_repo(&root, None);
    let files = build_files(&root, &model);
    assert!(files.contains(&base.join("shared/pom.xml")), "{files:?}");
    assert!(files.contains(&base.join("top/pom.xml")), "{files:?}");
    assert!(!files.contains(&base.join("external/shared/pom.xml")), "{files:?}");
    // The model reads the parent through the link, but Maven reads the lexical path, which is hashed.
    assert!(!model.untracked_inputs);
}

#[cfg(unix)]
#[test]
fn a_symlinked_module_skips_a_parent_only_next_to_the_link() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    write(
        &base,
        "reactor/pom.xml",
        "<project><groupId>g</groupId><artifactId>agg</artifactId><version>1</version>\
            <packaging>pom</packaging><modules><module>module</module></modules></project>",
    );
    write(
        &base,
        "shared/pom.xml",
        "<project><groupId>g</groupId><artifactId>p</artifactId><version>1</version></project>",
    );
    write(
        &base,
        "external/deep/child/pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>p</artifactId><version>1</version>\
            <relativePath>../../shared/pom.xml</relativePath></parent><artifactId>child</artifactId></project>",
    );
    std::os::unix::fs::symlink(base.join("external/deep/child"), base.join("reactor/module")).unwrap();
    let root = base.join("reactor");
    // Maven then takes the parent from the repository.
    write(
        &base,
        "repo/g/p/1/p-1.pom",
        "<project><groupId>g</groupId><artifactId>p</artifactId><version>1</version></project>",
    );
    let files = build_files(&root, &load_with_repo(&root, Some(base.join("repo"))));
    assert!(!files.contains(&base.join("shared/pom.xml")), "{files:?}");
}

#[test]
fn cache_inputs_include_a_relative_parent_declared_with_a_version_range() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "shared/pom.xml",
        "<project><groupId>g</groupId><artifactId>parent</artifactId><version>1.5</version><packaging>pom</packaging></project>",
    );
    let root = tmp.path().join("app");
    write(
        &root,
        "pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>parent</artifactId><version>[1,2)</version>\
            <relativePath>../shared</relativePath></parent><artifactId>app</artifactId><version>1</version></project>",
    );
    let files = build_files(&root, &load_with_repo(&root, None));
    assert!(files.contains(&tmp.path().join("shared/pom.xml")), "{files:?}");
}

#[cfg(unix)]
#[test]
fn cache_inputs_skip_a_lexical_parent_that_is_not_a_file() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    write(
        &base,
        "ext/parent.xml",
        "<project><groupId>g</groupId><artifactId>p</artifactId><version>1</version></project>",
    );
    std::fs::create_dir_all(base.join("ext/nested")).unwrap();
    write(
        &base,
        "app/pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>p</artifactId><version>1</version>\
            <relativePath>link/../parent.xml</relativePath></parent><artifactId>app</artifactId></project>",
    );
    std::os::unix::fs::symlink(base.join("ext/nested"), base.join("app/link")).unwrap();
    // Reading a FIFO with no writer blocks.
    assert!(std::process::Command::new("mkfifo").arg(base.join("app/parent.xml")).status().unwrap().success());
    let root = base.join("app");
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || send.send(build_files(&root, &load_with_repo(&root, None))).unwrap());
    let files = receive.recv_timeout(std::time::Duration::from_secs(20)).expect("load returned");
    assert!(!files.contains(&base.join("app/parent.xml")), "{files:?}");
}

#[test]
fn cache_inputs_take_a_relative_parent_written_with_backslashes() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "shared/pom.xml",
        "<project><groupId>g</groupId><artifactId>parent</artifactId><version>1</version></project>",
    );
    let root = tmp.path().join("app");
    write(
        &root,
        "pom.xml",
        r"<project><parent><groupId>g</groupId><artifactId>parent</artifactId><version>1</version>
            <relativePath>..\shared\pom.xml</relativePath></parent><artifactId>app</artifactId></project>",
    );
    let files = build_files(&root, &load_with_repo(&root, None));
    assert!(files.contains(&tmp.path().join("shared/pom.xml")), "{files:?}");
}

#[cfg(unix)]
#[test]
fn cache_inputs_through_a_symlinked_root_list_each_pom_once() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().join("real");
    write(
        &real,
        "pom.xml",
        "<project><groupId>g</groupId><artifactId>root</artifactId><version>1</version>\
            <packaging>pom</packaging><modules><module>a</module></modules></project>",
    );
    write(
        &real,
        "a/pom.xml",
        "<project><parent><groupId>g</groupId><artifactId>root</artifactId><version>1</version></parent>\
            <artifactId>a</artifactId></project>",
    );
    let alias = tmp.path().join("alias");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    assert_eq!(build_files(&alias, &load_with_repo(&alias, None)).len(), 2);
}
