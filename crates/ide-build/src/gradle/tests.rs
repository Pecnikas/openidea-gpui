use crate::gradle::isolated_projects::{isolated_projects, no_isolated_projects, user_home};
use crate::gradle::reported::{
    MODEL_LINE, ReportedProject, ReportedRoot, ReportedSourceSet, claim, merge_reported_projects,
    parse_reported_projects, project_at, reported_source_roots,
};
use crate::gradle::script::{
    applied_scripts, resolve_script, script_dependencies, script_java_version, script_properties, scripts_of,
    statements,
};
use crate::gradle::settings::parse_settings;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
#[test]
fn discovered_builds_are_reused_until_forgotten() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::write(root.join("a/settings.gradle"), "").unwrap();
    assert_eq!(crate::gradle::linked::cached_build_dirs(root), vec![root.join("a")]);
    std::fs::create_dir_all(root.join("b")).unwrap();
    std::fs::write(root.join("b/build.gradle"), "").unwrap();
    // A walk per call is thousands of round trips on a network share.
    assert_eq!(crate::gradle::linked::cached_build_dirs(root), vec![root.join("a")]);
    crate::gradle::linked::forget_build_dirs(&root.join("b"));
    assert_eq!(crate::gradle::linked::cached_build_dirs(root), vec![root.join("a"), root.join("b")]);
    // A sync sees a new build at once, and so does every later lookup.
    std::fs::create_dir_all(root.join("c")).unwrap();
    std::fs::write(root.join("c/build.gradle"), "").unwrap();
    let all = vec![root.join("a"), root.join("b"), root.join("c")];
    assert_eq!(crate::gradle::linked::build_dirs(root), all);
    assert_eq!(crate::gradle::linked::cached_build_dirs(root), all);
}

#[test]
fn default_linkage_discovers_all_shallow_builds() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for file in [
        "Cargo.toml",
        "package.json",
        "fixtures/kotlin-gradle/settings.gradle.kts",
        "fixtures/kotlin-gradle/build.gradle.kts",
        "fixtures/kotlin-gradle/tools/settings.gradle",
        "services/backend/api/settings.gradle",
        "standalone/build.gradle",
        "ignored/src/settings.gradle",
        "ignored/out/build.gradle",
        "node_modules/example/settings.gradle",
        "target/example/build.gradle",
        "build/example/settings.gradle",
        "dist/example/build.gradle",
        "vendor/example/settings.gradle",
        ".hidden/settings.gradle",
        "too/deep/to/find/settings.gradle",
    ] {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }
    let models = super::load_linked(root, &Default::default());
    assert_eq!(
        models.iter().map(|m| m.dir.as_str()).collect::<Vec<_>>(),
        ["fixtures/kotlin-gradle", "ignored/src", "services/backend/api", "standalone"]
    );
    std::fs::write(root.join("build.gradle.kts"), "").unwrap();
    let models = super::load_linked(root, &Default::default());
    assert_eq!(models.len(), 1);
    assert!(models[0].dir.is_empty());
}

#[test]
fn internal_build_dirs_lists_sibling_builds_inside_the_root_only() {
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let root = base.join("workspace");
    for name in ["repo-a", "repo-b"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("settings.gradle"), "").unwrap();
    }
    let external = base.join("external");
    std::fs::create_dir_all(&external).unwrap();
    std::fs::write(external.join("build.gradle"), "").unwrap();
    // Discovered: sibling builds come back; a build at the root itself would not (below).
    assert_eq!(
        crate::gradle::linked::internal_build_dirs(&root, &Default::default()),
        vec![root.join("repo-a"), root.join("repo-b")]
    );
    // Linked: explicit linkage yields the same set; entries outside `root` stay out.
    let linked = ide_core::settings::GradleSettings {
        linked_projects: Some(vec!["repo-a".into(), "repo-b".into(), "../external".into()]),
        ..Default::default()
    };
    assert_eq!(
        crate::gradle::linked::internal_build_dirs(&root, &linked),
        vec![root.join("repo-a"), root.join("repo-b")]
    );
    // A build at the root itself (`""`) is not listed, leaving nothing inside `root`.
    std::fs::write(root.join("build.gradle.kts"), "").unwrap();
    crate::gradle::linked::forget_build_dirs(&root);
    assert_eq!(crate::gradle::linked::internal_build_dirs(&root, &Default::default()), Vec::<PathBuf>::new());
}

#[cfg(unix)]
#[test]
fn default_linkage_does_not_follow_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::create_dir(root.join("real")).unwrap();
    std::fs::write(root.join("real/build.gradle"), "").unwrap();
    std::os::unix::fs::symlink(root.join("real"), root.join("alias")).unwrap();
    let models = super::load_linked(root, &Default::default());
    assert_eq!(models.iter().map(|m| m.dir.as_str()).collect::<Vec<_>>(), ["real"]);
}

#[test]
fn a_path_from_the_ui_finds_the_saved_link() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    let external = temp.path().join("external");
    for dir in [root.join("a"), external.clone()] {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.gradle"), "").unwrap();
    }
    let native = |p: &std::path::Path| p.to_string_lossy().into_owned();
    // Saved by linking; unlinking may send a native, absolute or non-canonical spelling.
    for (dir, sent) in [
        ("a", native(&root.join("a"))),
        ("a", "a".to_owned()),
        ("a", native(&root.join("a").join("..").join("a"))),
        ("../external", native(&external)),
    ] {
        let saved = crate::gradle::linked::normalize_linked_projects(&root, &[dir.into()]).unwrap();
        assert_eq!(crate::gradle::linked::linked_project_key(&root, &sent), saved[0], "{sent}");
    }
    // A folder deleted since it was linked still matches its saved entry.
    assert_eq!(crate::gradle::linked::linked_project_key(&root, r"gone\build"), "gone/build");
}

#[test]
fn explicit_linkage_preserves_default_discovery_and_can_unlink_every_build() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for dir in ["a", "b"] {
        std::fs::create_dir(root.join(dir)).unwrap();
        std::fs::write(root.join(dir).join("settings.gradle"), format!("rootProject.name = '{dir}'")).unwrap();
    }
    assert_eq!(
        super::load_linked(root, &Default::default()).iter().map(|m| m.dir.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    let mut settings = ide_core::settings::GradleSettings {
        linked_projects: Some(vec!["b".into(), "./b".into(), "a".into()]),
        ..Default::default()
    };
    let models = super::load_linked(root, &settings);
    assert_eq!(models.iter().map(|g| g.dir.as_str()).collect::<Vec<_>>(), ["b", "a"]);
    settings.linked_projects = Some(vec![]);
    assert!(super::load_linked(root, &settings).is_empty());
    assert!(crate::gradle::linked::normalize_linked_projects(root, &["missing".into()]).is_err());
    assert!(crate::gradle::linked::normalize_linked_projects(root, &["".into()]).is_err());
    assert!(super::load_build(root, root).is_none(), "exact loading never picks a child");
}

#[cfg(unix)]
#[test]
fn linked_directories_deduplicate_symlinks_and_keep_external_builds() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    let external = temp.path().join("external");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&external).unwrap();
    std::fs::write(external.join("build.gradle"), "").unwrap();
    std::os::unix::fs::symlink(&external, root.join("alias")).unwrap();
    let dirs =
        crate::gradle::linked::normalize_linked_projects(&root, &["alias".into(), "../external".into()]).unwrap();
    assert_eq!(dirs, [external.canonicalize().unwrap().to_string_lossy().to_string()]);
}
#[test]
fn script_dependencies_read_string_and_map_notations() {
    let script = r#"
plugins { id 'java' }
dependencies {
    implementation 'com.google.guava:guava:33.0.0-jre'
    api("org.slf4j:slf4j-api:2.0.9")
    testImplementation "junit:junit:4.13.2@jar"
    // implementation 'commented:out:1.0'
    compileOnly group: 'org.projectlombok', name: 'lombok', version: '1.18.30'
    runtimeOnly(group = "com.h2database", name = "h2", version = "2.2.224")
    implementation "org.x:dyn:${ver}"
    implementation 'org.x:range:1.+'
    implementation libs.okhttp
    implementation project(':core')
    classpath 'not:a:library'
}
"#;
    let deps = script_dependencies(script, &BTreeMap::new());
    let names: Vec<String> = deps.iter().map(|(g, a, v)| format!("{g}:{a}:{v}")).collect();
    assert_eq!(
        names,
        [
            "com.google.guava:guava:33.0.0-jre",
            "org.slf4j:slf4j-api:2.0.9",
            "junit:junit:4.13.2",
            "org.projectlombok:lombok:1.18.30",
            "com.h2database:h2:2.2.224",
        ]
    );
}

#[test]
fn applied_scripts_read_groovy_and_kotlin_forms() {
    let script = r#"
            apply plugin: 'java'
            apply from: 'gradle/dependencies.gradle'
            apply from: file('gradle/extra.gradle')
            apply(from = "gradle/kotlin.gradle.kts")
            apply(from = file("gradle/kotlin-file.gradle.kts"))
            // apply from: 'commented.gradle'
            reapply from: 'not-a-call.gradle'
        "#;
    assert_eq!(
        applied_scripts(script),
        [
            "gradle/dependencies.gradle",
            "gradle/extra.gradle",
            "gradle/kotlin.gradle.kts",
            "gradle/kotlin-file.gradle.kts"
        ]
    );
}

#[test]
fn ext_values_fill_in_dependency_versions() {
    let script = r#"
            ext {
                gsonVersion = '2.8.9'
                junit = "4.13.2"
            }
            ext.logback = '1.4.14'
            dependencies {
                implementation "com.google.code.gson:gson:${gsonVersion}"
                testImplementation "junit:junit:$junit"
                implementation "ch.qos.logback:logback-classic:${ext.logback}"
                implementation 'org.plain:literal:1.0'
                implementation "org.x:unknown:${missing}"
            }
        "#;
    let names: Vec<String> = script_dependencies(script, &script_properties(script))
        .into_iter()
        .map(|(g, a, v)| format!("{g}:{a}:{v}"))
        .collect();
    assert_eq!(
        names,
        [
            "com.google.code.gson:gson:2.8.9",
            "junit:junit:4.13.2",
            "ch.qos.logback:logback-classic:1.4.14",
            "org.plain:literal:1.0",
        ]
    );
}

#[test]
fn extra_properties_support_brackets_and_kotlin_delegates() {
    for declaration in [
        "ext.x = '1.2'",
        "ext { x = '1.2' }",
        "ext[\"x\"] = '1.2'",
        "extra[\"x\"] = \"1.2\"",
        "val x by extra(\"1.2\")",
    ] {
        let script = format!("{declaration}\ndependencies {{ implementation \"g:a:${{x}}\" }}");
        assert_eq!(
            script_dependencies(&script, &script_properties(&script)),
            [("g".into(), "a".into(), "1.2".into())],
            "{declaration}"
        );
    }
}

#[test]
fn resolves_a_dependency_declared_through_an_ext_map_reference() {
    let script = r#"
            ext.versions = [
                springBoot : '2.0.8.RELEASE',
                exampleCommon : '1.0.30-SNAPSHOT',
            ]

            ext.libraries = [
                exampleCommon : "com.example:example-common:${versions.exampleCommon}",
                springWeb : "org.springframework:spring-web:${versions.springBoot}",
                poi : ["org.example:easypoi-base:${versions.springBoot}",
                    "org.example:easypoi-web:${versions.springBoot}"],
                flextable : dependencies.create("com.example:internal-flextable:0.2.8-SNAPSHOT") {
                    exclude group: 'org.apache.tomcat.embed', module: 'tomcat-embed-core'
                    force = true
                },
            ]

            dependencies {
                compile libraries.exampleCommon
                compile libraries.springWeb
                compile libraries.poi
                compile libraries.flextable
                compile 'org.apache.commons:commons-collections4:4.1'
            }
        "#;
    assert_eq!(
        script_dependencies(script, &script_properties(script)),
        [
            ("com.example".into(), "example-common".into(), "1.0.30-SNAPSHOT".into()),
            ("org.springframework".into(), "spring-web".into(), "2.0.8.RELEASE".into()),
            ("org.example".into(), "easypoi-base".into(), "2.0.8.RELEASE".into()),
            ("org.example".into(), "easypoi-web".into(), "2.0.8.RELEASE".into()),
            ("com.example".into(), "internal-flextable".into(), "0.2.8-SNAPSHOT".into()),
            ("org.apache.commons".into(), "commons-collections4".into(), "4.1".into())
        ]
    );
}

#[test]
fn parsers_ignore_apply_and_ext_inside_strings() {
    let script = r#"
            println "apply from: 'fake.gradle'"
            println "ext.x = 'bogus'"
            ext.real = '1'
        "#;
    assert!(applied_scripts(script).is_empty());
    assert_eq!(script_properties(script), BTreeMap::from([("real".into(), "1".into())]));
}

#[test]
fn dependency_statements_preserve_interpolation_and_escaped_quotes() {
    let script = r#"dependencies { implementation "g:a:${v}"; api(group = "g", name = "b", version = "${v}-RC1") }; dependencies { runtimeOnly 'g:c:2' }"#;
    let properties = BTreeMap::from([("v".into(), "1.2".into())]);
    assert_eq!(
        script_dependencies(script, &properties),
        [
            ("g".into(), "a".into(), "1.2".into()),
            ("g".into(), "b".into(), "1.2-RC1".into()),
            ("g".into(), "c".into(), "2".into())
        ]
    );
    assert_eq!(
        statements(r#"println "escaped\"; {still quoted}"; implementation 'g:a:1'"#),
        [r#"println "escaped\"; {still quoted}""#, " implementation 'g:a:1'"]
    );
}

#[test]
fn dependency_versions_skip_unresolved_names_and_expressions() {
    let script = r#"dependencies {
            implementation "g:missing:${unknown}"
            implementation "g:expression:${1 + 2}"
            implementation "g:cyclic:${cycle}"
            implementation 'g:range:[1,2)'
            implementation 'g:dynamic:1.+'
        }"#;
    let properties = BTreeMap::from([("cycle".into(), "${cycle}".into())]);
    assert!(script_dependencies(script, &properties).is_empty());
}

#[test]
fn extra_property_references_support_qualified_and_bracket_access() {
    let script = r#"dependencies {
            implementation "g:a:${ext.x}"
            implementation "g:b:${extra.x}"
            implementation "g:c:${ext['x']}"
            implementation "g:d:${extra["x"]}"
        }"#;
    let properties = BTreeMap::from([("x".into(), "1".into())]);
    assert_eq!(script_dependencies(script, &properties).len(), 4);
}

#[test]
fn applied_scripts_are_read_recursively_and_survive_cycles() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("gradle")).unwrap();
    std::fs::write(root.join("build.gradle"), "apply from: 'gradle/deps.gradle'\n").unwrap();
    std::fs::write(root.join("gradle/deps.gradle"), "apply from: '$rootDir/gradle/more.gradle'\n").unwrap();
    std::fs::write(root.join("gradle/more.gradle"), "apply from: 'deps.gradle'\n").unwrap();

    let scripts: Vec<String> = scripts_of(root, root, root, Path::new("build.gradle"))
        .into_iter()
        .map(|(path, _)| path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(scripts, ["build.gradle", "gradle/deps.gradle", "gradle/more.gradle"]);
    assert_eq!(build_files(root, &load(root).unwrap()).len(), 3);
}

#[test]
fn applied_paths_prefer_the_project_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("gradle")).unwrap();
    std::fs::write(root.join("build.gradle"), "apply from: 'gradle/deps.gradle'").unwrap();
    std::fs::write(root.join("gradle/deps.gradle"), "apply from: 'versions.gradle'").unwrap();
    std::fs::write(root.join("versions.gradle"), "right").unwrap();
    std::fs::write(root.join("gradle/versions.gradle"), "wrong").unwrap();
    let scripts = scripts_of(root, root, root, Path::new("build.gradle"));
    assert_eq!(scripts.len(), 3);
    assert_eq!(scripts[2].1, "right");
}

#[test]
fn nested_applied_paths_are_relative_to_the_project_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("gradle")).unwrap();
    std::fs::write(root.join("build.gradle"), "apply from: 'gradle/a.gradle'").unwrap();
    std::fs::write(root.join("gradle/a.gradle"), "apply from: 'gradle/b.gradle'").unwrap();
    std::fs::write(root.join("gradle/b.gradle"), "").unwrap();
    let scripts = scripts_of(root, root, root, Path::new("build.gradle"));
    assert_eq!(scripts.len(), 3);
    assert_eq!(scripts[2].0, root.join("gradle/b.gradle"));
}

#[test]
fn applied_paths_fall_back_to_the_applying_script_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("gradle")).unwrap();
    std::fs::write(root.join("build.gradle"), "apply from: 'gradle/a.gradle'").unwrap();
    std::fs::write(root.join("gradle/a.gradle"), "apply from: 'c.gradle'").unwrap();
    std::fs::write(root.join("gradle/c.gradle"), "").unwrap();
    let scripts = scripts_of(root, root, root, Path::new("build.gradle"));
    assert_eq!(scripts.len(), 3);
    assert_eq!(scripts[2].0, root.join("gradle/c.gradle"));
}

#[test]
fn applied_paths_resolve_gradle_directory_variables() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let project = root.join("app");
    let script = project.join("gradle/deps.gradle");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(root.join("shared.gradle"), "").unwrap();
    std::fs::write(project.join("local.gradle"), "").unwrap();
    for prefix in ["$rootDir", "${rootDir}", "$rootProject.projectDir", "${rootProject.projectDir}"] {
        assert_eq!(
            resolve_script(&format!("{prefix}/shared.gradle"), &script, &project, root),
            Some(root.join("shared.gradle")),
            "{prefix}"
        );
    }
    for prefix in ["$projectDir", "${projectDir}"] {
        assert_eq!(
            resolve_script(&format!("{prefix}/local.gradle"), &script, &project, root),
            Some(project.join("local.gradle")),
            "{prefix}"
        );
    }
    assert_eq!(
        resolve_script(root.join("shared.gradle").to_str().unwrap(), &script, &project, root),
        Some(root.join("shared.gradle"))
    );
}

#[test]
fn applied_scripts_skip_urls_and_missing_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    // Even a local path resembling a URL must not be read.
    if !cfg!(windows) {
        for scheme in ["http", "https"] {
            let local = root.join(format!("{scheme}:/example.com/deps.gradle"));
            std::fs::create_dir_all(local.parent().unwrap()).unwrap();
            std::fs::write(local, "implementation 'g:remote:1'").unwrap();
        }
    }
    std::fs::write(root.join("build.gradle"), "apply from: 'http://example.com/deps.gradle'\napply(from = \"https://example.com/deps.gradle\")\napply from: 'missing.gradle'").unwrap();
    assert_eq!(scripts_of(root, root, root, Path::new("build.gradle")).len(), 1);
}

#[test]
fn applied_scripts_deduplicate_self_application_and_path_aliases() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("gradle")).unwrap();
    std::fs::write(
        root.join("build.gradle"),
        "apply from: 'build.gradle'\napply from: 'gradle/../build.gradle'\napply from: 'gradle/a.gradle'",
    )
    .unwrap();
    std::fs::write(root.join("gradle/a.gradle"), "apply from: '../build.gradle'").unwrap();
    assert_eq!(scripts_of(root, root, root, Path::new("build.gradle")).len(), 2);
}

#[cfg(unix)]
#[test]
fn applied_scripts_deduplicate_symlink_cycles() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("build.gradle"), "apply from: 'alias/build.gradle'").unwrap();
    std::os::unix::fs::symlink(root, root.join("alias")).unwrap();
    assert_eq!(scripts_of(root, root, root, Path::new("build.gradle")).len(), 1);
}

#[test]
fn applied_script_traversal_bounds_depth_and_total_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for i in 0..300 {
        std::fs::write(root.join(format!("{i}.gradle")), format!("apply from: '{}.gradle'", i + 1)).unwrap();
    }
    let chain = scripts_of(root, root, root, Path::new("0.gradle"));
    assert_eq!(chain.len(), 33);
    let fanout: String = (0..300).map(|i| format!("apply from: '{i}.gradle'\n")).collect();
    std::fs::write(root.join("build.gradle"), fanout).unwrap();
    assert_eq!(scripts_of(root, root, root, Path::new("build.gradle")).len(), 256);
}

#[test]
fn applied_scripts_use_their_composite_build_root() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("included/app")).unwrap();
    std::fs::write(root.join("build.gradle"), "").unwrap();
    std::fs::write(root.join("included/build.gradle"), "").unwrap();
    std::fs::write(root.join("included/app/build.gradle"), "apply from: \"${rootDir}/deps.gradle\"").unwrap();
    std::fs::write(root.join("included/deps.gradle"), "implementation 'g:included:1'").unwrap();
    let mut model = load(root).unwrap();
    for (path, dir) in [(":included", "included"), (":included:app", "included/app")] {
        let mut project = project_at(root, path.into(), path.into(), &root.join(dir));
        project.build = Some(":included".into());
        model.projects.push(project);
    }
    assert!(build_files(root, &model).contains(&root.join("included/deps.gradle")));
    let model = crate::BuildModel { maven: None, gradle: vec![model], sbt: Vec::new() };
    assert_eq!(crate::dependency_coordinates(root, &model, root.join(".cache").as_path())[0].artifact_id, "included");
}

use super::*;

#[test]
fn a_selected_root_beats_another_modules_hidden_claim_in_either_order() {
    let shared = PathBuf::from("/p/shared/src");
    let a = (shared.clone(), ReportedRoot::Hidden, "/p/a");
    let b = (shared.clone(), ReportedRoot::Source, "/p/b");
    let c = (shared.clone(), ReportedRoot::Test, "/p/c");
    for order in [[&a, &b, &c], [&b, &a, &c], [&c, &a, &b]] {
        let (mut out, mut index) = (Vec::new(), HashMap::new());
        for (dir, kind, owner) in order {
            claim(&mut out, &mut index, dir.clone(), *kind, owner);
        }
        assert_eq!(out.len(), 1);
        let expected = if order[0].1 == ReportedRoot::Test { ReportedRoot::Test } else { ReportedRoot::Source };
        assert_eq!(out[0].1, expected, "the first active role wins, Hidden never does: {order:?}");
    }
    let (mut hidden_only, mut index) = (Vec::new(), HashMap::new());
    claim(&mut hidden_only, &mut index, shared.clone(), ReportedRoot::Hidden, "/p/a");
    claim(&mut hidden_only, &mut index, shared, ReportedRoot::Hidden, "/p/b");
    assert_eq!(hidden_only.len(), 1);
}

#[test]
fn a_build_folder_shared_with_a_source_set_keeps_the_role_reported_first() {
    let project = |dir: &str, src: &str, build: &str| ReportedProject {
        dir: dir.into(),
        build_dir: Some(build.into()),
        source_sets: vec![ReportedSourceSet { name: "main".into(), src: vec![src.into()], ..Default::default() }],
        ..Default::default()
    };
    let reported = [
        project("/p/a", "/p/a/src", "/p/out"),
        project("/p/b", "/p/out", "/p/a/src"),
        project("/p/c", "/p/out/", "/p/out"),
        project("/p/d", "/p/a/SRC", "/p/a/src/build"),
    ];
    let roots = reported_source_roots(&reported, &BTreeMap::new());
    let got: Vec<_> = roots.iter().map(|(d, k, o)| (d.to_str().unwrap(), *k, o.to_str().unwrap())).collect();
    assert_eq!(
        got,
        [
            ("/p/a/src", ReportedRoot::Source, "/p/a"),
            ("/p/out", ReportedRoot::Excluded, "/p/a"),
            ("/p/a/src", ReportedRoot::Excluded, "/p/b"),
            ("/p/out", ReportedRoot::Excluded, "/p/c"),
            ("/p/a/SRC", ReportedRoot::Source, "/p/d"),
            ("/p/a/src/build", ReportedRoot::Excluded, "/p/d"),
        ]
    );
}

#[test]
fn another_variants_folder_becomes_a_source_root_after_being_a_build_folder() {
    let android = crate::android::ReportedAndroid {
        build_types: ["debug", "release"]
            .map(|name| crate::android::BuildType { name: name.into(), ..Default::default() })
            .into(),
        source_sets: vec![crate::android::AndroidSourceSet {
            name: "release".into(),
            src: vec!["/p/shared".into()],
            ..Default::default()
        }],
        ..Default::default()
    };
    let reported = [
        ReportedProject { dir: "/p/a".into(), android: Some(android), ..Default::default() },
        ReportedProject { dir: "/p/b".into(), build_dir: Some("/p/shared".into()), ..Default::default() },
        ReportedProject {
            dir: "/p/c".into(),
            source_sets: vec![ReportedSourceSet { src: vec!["/p/shared".into()], ..Default::default() }],
            ..Default::default()
        },
    ];
    let shared = PathBuf::from("/p/shared");
    assert_eq!(
        reported_source_roots(&reported, &BTreeMap::new()),
        [
            (shared.clone(), ReportedRoot::Source, PathBuf::from("/p/c")),
            (shared, ReportedRoot::Excluded, PathBuf::from("/p/b")),
        ]
    );
}

#[test]
fn isolated_projects_are_read_from_the_build_and_the_user_home() {
    let temp = tempfile::tempdir().unwrap();
    let (build, home) = (temp.path().join("build"), temp.path().join("home"));
    std::fs::create_dir_all(&build).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let enabled = |user_home: Option<&Path>| isolated_projects(&build, user_home);
    assert!(!enabled(Some(&home)), "no gradle.properties");
    std::fs::write(build.join("gradle.properties"), "org.gradle.jvmargs=-Xmx2g\n").unwrap();
    assert!(!enabled(Some(&home)), "not enabled");
    std::fs::write(build.join("gradle.properties"), "org.gradle.isolated-projects=true\n").unwrap();
    assert!(enabled(Some(&home)), "the build's gradle.properties");
    assert!(enabled(None));
    std::fs::write(home.join("gradle.properties"), "org.gradle.isolated-projects=false\n").unwrap();
    assert!(!enabled(Some(&home)), "the user home overrides the build");
    std::fs::write(build.join("gradle.properties"), "").unwrap();
    std::fs::write(home.join("gradle.properties"), "org.gradle.unsafe.isolated-projects = true\n").unwrap();
    assert!(enabled(Some(&home)), "the user home's gradle.properties, Gradle 8 name");
    std::fs::write(build.join("gradle.properties"), "org.gradle.isolated-projects=false\n").unwrap();
    assert!(!enabled(Some(&home)), "disabled under either name wins");
}

#[test]
fn the_gradle_user_home_is_the_builds_setting_then_the_environment_then_dot_gradle() {
    let dir = Path::new("/build");
    let env = BTreeMap::from([("GRADLE_USER_HOME".to_owned(), "/setting".to_owned())]);
    let inherited = || Some(std::ffi::OsString::from("/inherited"));
    let home = || Some(PathBuf::from("/home/u"));
    assert_eq!(user_home(dir, &env, inherited(), home()), Some(PathBuf::from("/setting")));
    assert_eq!(user_home(dir, &BTreeMap::new(), inherited(), home()), Some(PathBuf::from("/inherited")));
    assert_eq!(user_home(dir, &BTreeMap::new(), None, home()), Some(PathBuf::from("/home/u/.gradle")));
    let relative = Some(std::ffi::OsString::from("gradle-home"));
    assert_eq!(user_home(dir, &BTreeMap::new(), relative, home()), Some(PathBuf::from("/build/gradle-home")));
}

#[test]
fn builds_without_isolated_projects_keep_their_command_line() {
    let temp = tempfile::tempdir().unwrap();
    let env = BTreeMap::from([("GRADLE_USER_HOME".to_owned(), temp.path().join("home").display().to_string())]);
    assert!(no_isolated_projects(temp.path(), &env).is_empty());
    std::fs::write(temp.path().join("gradle.properties"), "org.gradle.isolated-projects=true\n").unwrap();
    assert_eq!(
        no_isolated_projects(temp.path(), &env),
        ["-Dorg.gradle.isolated-projects=false", "-Dorg.gradle.unsafe.isolated-projects=false"]
    );
}

#[test]
fn settings_scripts() {
    let kts = r#"
            // include("commented")
            rootProject.name = "gradle-demo"
            include("app", "lib")
            include(":libs:core")
            /* include("block") */
            includeBuild("plugins")
        "#;
    let s = parse_settings(kts);
    assert_eq!(s.name.as_deref(), Some("gradle-demo"));
    assert_eq!(s.includes, [":app", ":lib", ":libs:core"]);
    assert!(s.dirs.is_empty());

    let groovy = "rootProject.name = 'demo'\ninclude 'a',\n        'b'\ninclude ':c'\nprintln 'x'\n";
    let s = parse_settings(groovy);
    assert_eq!(s.name.as_deref(), Some("demo"));
    assert_eq!(s.includes, [":a", ":b", ":c"]);
}

#[test]
fn settings_include_flat_and_project_dirs() {
    let groovy = r#"
            includeFlat 'svc-a'
            includeFlat 'svc-b', 'svc-c' // trailing comment
            ['x', 'y'].each { m -> include ":svc-a:$m" }
            include ':wo'
            project(':wo').projectDir = file('../svc-a/.worktrees/wo')
            project(":dyn").projectDir = file("${rootDir}/dyn")
            includeFlated 'not-a-call'
        "#;
    let s = parse_settings(groovy);
    assert_eq!(s.includes, [":svc-a", ":svc-b", ":svc-c", ":wo"]);
    assert_eq!(
        s.dirs.into_iter().collect::<Vec<_>>(),
        [
            (":svc-a".into(), "../svc-a".into()),
            (":svc-b".into(), "../svc-b".into()),
            (":svc-c".into(), "../svc-c".into()),
            (":wo".into(), "../svc-a/.worktrees/wo".into()),
        ]
    );

    let kts = "includeFlat(\"k\")\nproject(\":k\").projectDir = file(\"../other\")";
    let s = parse_settings(kts);
    assert_eq!(s.includes, [":k"]);
    assert_eq!(s.dirs.get(":k").map(String::as_str), Some("../other"));
}

#[test]
fn loads_include_flat_siblings() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();
    std::fs::create_dir_all(ws.join("root")).unwrap();
    std::fs::create_dir_all(ws.join("svc")).unwrap();
    std::fs::write(ws.join("root/settings.gradle"), "rootProject.name = 'Root'\nincludeFlat 'svc'").unwrap();
    std::fs::write(ws.join("svc/build.gradle"), "plugins { id 'java' }").unwrap();
    let root = ws.join("root");
    let m = load(&root).unwrap();
    let svc = m.projects.iter().find(|p| p.path == ":svc").unwrap();
    assert_eq!(Path::new(&svc.dir), ws.join("svc"));
    assert_eq!(svc.build_file.as_deref().map(Path::new), Some(ws.join("svc/build.gradle").as_path()));
    assert!(root.join(svc.build_file.as_ref().unwrap()).is_file());
}

#[test]
fn task_list_output() {
    let out = "\
------------------------------------------------------------
Tasks runnable from root project 'gradle-demo'
------------------------------------------------------------

Application tasks
-----------------
app:run - Runs this project as a JVM application

Build Setup tasks
-----------------
init - Initializes a new Gradle build.
wrapper - Generates Gradle wrapper files.

Other tasks
-----------
app:compileJava - Compiles main Java source.
prepareKotlinBuildScriptModel
libs:core:jar

Rules
-----
Pattern: clean<TaskName>: Cleans the output files of a task.
";
    let tasks = parse_tasks(out);
    let flat: Vec<(&str, &str, &str, Option<&str>)> =
        tasks.iter().map(|(p, t)| (p.as_str(), t.group.as_str(), t.name.as_str(), t.description.as_deref())).collect();
    assert_eq!(
        flat,
        [
            (":app", "application", "run", Some("Runs this project as a JVM application")),
            (":", "build setup", "init", Some("Initializes a new Gradle build.")),
            (":", "build setup", "wrapper", Some("Generates Gradle wrapper files.")),
            (":app", "other", "compileJava", Some("Compiles main Java source.")),
            (":", "other", "prepareKotlinBuildScriptModel", None),
            (":libs:core", "other", "jar", None),
        ]
    );
}

#[test]
fn loads_projects_and_default_tasks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("settings.gradle.kts"), "rootProject.name = \"demo\"\ninclude(\"app\")").unwrap();
    std::fs::create_dir_all(root.join("app")).unwrap();
    std::fs::write(root.join("app/build.gradle.kts"), "plugins { application }").unwrap();
    let wrapper = if cfg!(windows) { "gradlew.bat" } else { "gradlew" };
    std::fs::write(root.join(wrapper), "#!/bin/sh").unwrap();
    let m = load(root).unwrap();
    assert_eq!(m.dir, "");
    let ps: Vec<(&str, &str, &str, Option<&str>)> = m
        .projects
        .iter()
        .map(|p| (p.path.as_str(), p.name.as_str(), p.dir.as_str(), p.build_file.as_deref()))
        .collect();
    assert_eq!(ps, [(":", "demo", "", None), (":app", "app", "app", Some("app/build.gradle.kts"))]);
    assert!(m.projects[0].tasks.iter().any(|t| t.name == "wrapper"));
    assert!(!m.projects[0].tasks.iter().any(|t| t.name == "build"));
    assert!(m.projects[1].tasks.iter().any(|t| t.name == "run" && t.group == "application"));
    assert!(m.command.ends_with(wrapper));
    assert_eq!(build_files(root, &m).len(), 2);
    assert_eq!(m.java_version, None);
    assert_eq!(script_java_version("java { toolchain { languageVersion = JavaLanguageVersion.of(21) } }"), Some(21));
    assert_eq!(script_java_version("sourceCompatibility = JavaVersion.VERSION_1_8"), Some(8));
    assert_eq!(script_java_version("kotlin { jvmToolchain(17) }"), Some(17));
    assert_eq!(script_java_version("sourceCompatibility = '11'"), Some(11));
    assert_eq!(script_java_version("sourceCompatibility =\n    JavaVersion.VERSION_17"), Some(17));
    assert_eq!(script_java_version("sourceCompatibility\r\n21"), None);

    let none = tempfile::tempdir().unwrap();
    assert!(load(none.path()).is_none());
}

#[test]
fn kotlin_model_is_reported_merged_and_optional_in_old_caches() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("settings.gradle.kts"), "include(\":app\")").unwrap();
    let app = tmp.path().join("app").to_string_lossy().into_owned();
    let out = format!(
        "{MODEL_LINE}{{\"path\":\":app\",\"dir\":{app:?},\"kotlin\":{{\"sets\":[{{\"name\":\"nativeMain\",\"src\":[\"/a\"],\"dependsOn\":[\"commonMain\"]}}],\
\"targets\":[{{\"name\":\"macosArm64\",\"platform\":\"native\",\"konan\":\"macos_arm64\",\"sets\":[\"nativeMain\"],\
\"binaries\":[{{\"name\":\"executable\",\"buildType\":\"DEBUG\",\"task\":\"runDebugExecutableMacosArm64\",\"entryPoint\":null}}]}}]}}}}\n\
{MODEL_LINE}{{\"path\":\":\",\"dir\":{root:?}}}\n",
        root = tmp.path().to_string_lossy()
    );
    let reported = parse_reported_projects(&out);
    let mut model = load(tmp.path()).unwrap();
    merge_reported_projects(tmp.path(), &mut model, &reported);
    let kotlin = model.projects.iter().find(|p| p.path == ":app").unwrap().kotlin.clone().unwrap();
    assert_eq!(kotlin.sets[0].depends_on, ["commonMain"]);
    let target = &kotlin.targets[0];
    assert_eq!(
        (target.konan.as_deref(), target.sets.as_slice()),
        (Some("macos_arm64"), &["nativeMain".to_owned()][..])
    );
    assert!(target.test_sets.is_empty());
    assert_eq!(target.binaries[0].task.as_deref(), Some("runDebugExecutableMacosArm64"));
    assert!(model.projects.iter().find(|p| p.path == ":").unwrap().kotlin.is_none());

    let mut json = serde_json::to_value(&model).unwrap();
    for p in json["projects"].as_array_mut().unwrap() {
        p.as_object_mut().unwrap().remove("kotlin");
    }
    let old: GradleModel = serde_json::from_value(json).unwrap();
    assert!(old.projects.iter().all(|p| p.kotlin.is_none()));
}

#[test]
fn builds_linked_in_idea_join_the_discovered_ones_until_the_settings_link_builds() {
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let root = base.join("workspace");
    for dir in ["workspace", "workspace/mc/1.7.10", "workspace/mc/1.12.2", "workspace/mc/other", "external"] {
        std::fs::create_dir_all(base.join(dir)).unwrap();
        std::fs::write(base.join(dir).join("settings.gradle"), "").unwrap();
    }
    let settings = ide_core::settings::GradleSettings::default();
    let dirs = || {
        let models = super::load_linked(&root, &settings);
        models.into_iter().map(|m| (m.dir, m.linked_in_idea)).collect::<Vec<_>>()
    };
    assert_eq!(dirs(), [(String::new(), false)], "a build nested in another is not discovered");
    assert_eq!(crate::gradle::linked::explicit_links(&root, &settings), None);

    let link = |path: &str| {
        format!(
            r#"<GradleProjectSettings><option name="externalProjectPath" value="{path}" /><option name="modules">
                   <set><option value="$PROJECT_DIR$/mc/other" /></set></option></GradleProjectSettings>"#
        )
    };
    let links = ["$PROJECT_DIR$", "$PROJECT_DIR$/mc/1.12.2", "$PROJECT_DIR$/mc/1.7.10", "$PROJECT_DIR$/../external"];
    let links = links.into_iter().chain(["$PROJECT_DIR$/gone"]).map(link).collect::<String>();
    std::fs::create_dir(root.join(".idea")).unwrap();
    std::fs::write(
        root.join(".idea/gradle.xml"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><project version="4"><component name="GradleSettings">
                   <option name="linkedExternalProjectsSettings">{links}</option></component></project>"#
        ),
    )
    .unwrap();
    let external = super::rel(&root, &base.join("external"));
    let expected =
        [(String::new(), false), ("mc/1.12.2".into(), true), ("mc/1.7.10".into(), true), (external.clone(), true)];
    assert_eq!(dirs(), expected);
    let all = ["", "mc/1.12.2", "mc/1.7.10", external.as_str()];
    assert_eq!(crate::gradle::linked::linked_dirs_cached(&root, &settings), all);
    assert_eq!(crate::gradle::linked::explicit_links(&root, &settings).unwrap(), all);

    let unlinked = ide_core::settings::GradleSettings { linked_projects: Some(vec!["".into()]), ..settings.clone() };
    assert_eq!(super::load_linked(&root, &unlinked).len(), 1, "the project's own links win");
    std::fs::write(root.join(".idea/gradle.xml"), "<project").unwrap();
    assert_eq!(dirs().len(), 1);
}

#[test]
fn java_version_after_a_gradle_property_read() {
    let script = "val previous = java.sourceCompatibility\njava { sourceCompatibility = JavaVersion.VERSION_17 }";
    assert_eq!(script_java_version(script), Some(17));
}

#[test]
fn merges_included_builds_and_build_src_by_identity_path() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path();
    for d in ["shop/app", "shop/buildSrc", "lib/core"] {
        std::fs::create_dir_all(ws.join(d)).unwrap();
    }
    std::fs::write(ws.join("shop/settings.gradle"), "rootProject.name = 'shop'\ninclude 'app'").unwrap();
    std::fs::write(ws.join("lib/settings.gradle"), "include 'core'").unwrap();
    let root = ws.join("shop");
    // In evaluation order, as the init script prints it: nested builds first.
    let line = |path: &str, d: &str, build: Option<&str>| {
        let project = ReportedProject {
            path: path.into(),
            dir: ws.join(d).to_string_lossy().into_owned(),
            build: build.map(Into::into),
            resolvable_configurations: match path {
                ":" => Some(vec!["reviewTools".into(), "runtimeClasspath".into()]),
                ":lib:core" => Some(Vec::new()),
                _ => None,
            },
            ..ReportedProject::default()
        };
        format!("{MODEL_LINE}{}\n", serde_json::to_string(&project).unwrap())
    };
    let out = [
        line(":lib", "lib", Some(":lib")),
        line(":lib:core", "lib/core", Some(":lib")),
        line(":buildSrc", "shop/buildSrc", Some(":buildSrc")),
        line(":", "shop", None),
        line(":app", "shop/app", None),
    ]
    .concat();
    let mut model = load(&root).unwrap();
    merge_reported_projects(&root, &mut model, &parse_reported_projects(&out));
    let projects: Vec<_> =
        model.projects.iter().map(|p| (p.path.as_str(), p.name.as_str(), p.build.as_deref())).collect();
    assert_eq!(
        projects,
        [
            (":", "shop", None),
            (":app", "app", None),
            (":buildSrc", "buildSrc", Some(":buildSrc")),
            (":lib", "lib", Some(":lib")),
            (":lib:core", "core", Some(":lib")),
        ]
    );
    let build_src = &model.projects[2];
    assert!(build_src.tasks.is_empty(), "buildSrc tasks cannot run from the root build");
    assert_eq!(
        model.projects[0].resolvable_configurations,
        Some(vec!["reviewTools".into(), "runtimeClasspath".into()])
    );
    assert_eq!(model.projects[1].resolvable_configurations, None);
    assert_eq!(model.projects[4].resolvable_configurations, Some(Vec::new()));
    assert!(!model.projects[4].tasks.is_empty());
    assert!(build_files(&root, &model).contains(&ws.join("lib/settings.gradle")));
}

#[test]
fn reported_test_tasks_carry_the_source_folders_they_run() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let src = |dir: &str| root.join(dir).to_string_lossy().into_owned();
    let set = |name: &str, dirs: &[&str], tasks: &[&str]| ReportedSourceSet {
        name: name.into(),
        test: !tasks.is_empty(),
        src: dirs.iter().map(|d| src(d)).collect(),
        test_tasks: tasks.iter().map(|t| (*t).into()).collect(),
        ..ReportedSourceSet::default()
    };
    // As `gradle-model.gradle` prints a project with a JVM test suite.
    let reported = ReportedProject {
        path: ":app".into(),
        dir: src("app"),
        source_sets: vec![
            set("main", &["app/src/main/java"], &[]),
            set("test", &["app/src/test/java"], &["test"]),
            set(
                "integrationTest",
                &["app/src/integrationTest/java", "app/src/integrationTest/kotlin"],
                &["integrationTest"],
            ),
        ],
        ..ReportedProject::default()
    };
    let line = format!("{MODEL_LINE}{}\n", serde_json::to_string(&reported).unwrap());
    assert!(line.contains(r#""testTasks":["integrationTest"]"#), "{line}");
    let mut model = GradleModel::default();
    merge_reported_projects(&root, &mut model, &parse_reported_projects(&line));
    let task = |name: &str, folders: &[&str]| GradleTestTask {
        name: name.into(),
        source_folders: folders.iter().map(|f| (*f).into()).collect(),
    };
    assert_eq!(
        model.projects[0].test_tasks,
        Some(vec![
            task("test", &["app/src/test/java"]),
            task("integrationTest", &["app/src/integrationTest/java", "app/src/integrationTest/kotlin"]),
        ])
    );
}
