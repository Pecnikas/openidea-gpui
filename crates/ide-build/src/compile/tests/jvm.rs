use super::write;
use crate::compile::launch::launch_plan;
use crate::compile::plans::{Narrowing, modules, plan};
use crate::compile::{BuildKind, BuildSystem};
use crate::{BuildModel, maven};
use ide_core::CancellationToken;
use std::collections::HashSet;

#[test]
fn independent_gradle_builds_keep_their_launchers_and_task_paths() {
    let wrapper = if cfg!(windows) { "gradlew.bat" } else { "gradlew" };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for dir in ["a", "b"] {
        std::fs::create_dir_all(root.join(dir).join("app/src/main/java")).unwrap();
        std::fs::write(root.join(dir).join("settings.gradle"), "include 'app'").unwrap();
        std::fs::write(root.join(dir).join("app/build.gradle"), "plugins { id 'java' }").unwrap();
        std::fs::write(root.join(dir).join(wrapper), "").unwrap();
    }
    let settings = ide_core::settings::GradleSettings {
        linked_projects: Some(vec!["a".into(), "b".into()]),
        ..Default::default()
    };
    let mut model =
        crate::load_linked(root, &root.join("cache"), None, &Default::default(), &settings, &Default::default());
    model.gradle[0].env.insert("JAVA_HOME".into(), "/jdk-a".into());
    model.gradle[1].env.insert("JAVA_HOME".into(), "/jdk-b".into());
    let all = crate::compile::plans::plan(
        root,
        &model,
        crate::compile::BuildKind::Build,
        None,
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(all.steps.len(), 2);
    assert_eq!(all.steps[0].cwd, root.join("a"));
    assert_eq!(all.steps[1].cwd, root.join("b"));
    let module = crate::compile::plans::plan(
        root,
        &model,
        crate::compile::BuildKind::Rebuild,
        Some(&root.join("b/app")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(module.steps.len(), 1);
    assert_eq!(module.steps[0].program, root.join("b").join(wrapper).to_string_lossy());
    assert_eq!(module.steps[0].cwd, root.join("b"));
    assert_eq!(module.steps[0].env["JAVA_HOME"], "/jdk-b");
    assert_eq!(module.steps[0].args, ["--console=plain", ":app:clean", ":app:classes", ":app:testClasses"]);
    // A directly linked build owns its module even when another composite reports it too.
    let direct = model.gradle[1].projects[0].clone();
    model.gradle[0].projects.push(direct);
    assert_eq!(model.gradle_for_module(root, &root.join("b")).unwrap().dir, "b");
    let mut nested = model.gradle[1].projects[1].clone();
    nested.path = ":b:app".into();
    model.gradle[0].projects.push(nested);
    let nested = crate::compile::plans::plan(
        root,
        &model,
        crate::compile::BuildKind::Build,
        Some(&root.join("b/app")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(nested.steps[0].program, root.join("b").join(wrapper).to_string_lossy());
    assert_eq!(nested.steps[0].args, ["--console=plain", ":app:classes", ":app:testClasses"]);
    model.gradle.clear();
    assert!(
        crate::compile::plans::plan(
            root,
            &model,
            crate::compile::BuildKind::Build,
            Some(&root.join("b/app")),
            None,
            None,
            &CancellationToken::new()
        )
        .is_err()
    );
}

#[test]
fn absolute_linked_roots_build_the_project_and_external_source_module() {
    let wrapper = if cfg!(windows) { "gradlew.bat" } else { "gradlew" };
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let root = base.join("workspace");
    let external = base.join("external");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir_all(external.join("app/src/main/java")).unwrap();
    std::fs::write(external.join("settings.gradle"), "include 'app'").unwrap();
    let source = external.join("app/src/main/java/App.java");
    std::fs::write(&source, "class App {}").unwrap();
    std::fs::write(external.join(wrapper), "").unwrap();
    let settings = ide_core::settings::GradleSettings {
        linked_projects: Some(vec![external.to_string_lossy().into_owned()]),
        ..Default::default()
    };
    let mut model =
        crate::load_linked(&root, &base.join("cache"), None, &Default::default(), &settings, &Default::default());
    model.gradle[0].env.insert("JAVA_HOME".into(), "/external-jdk".into());
    let all = crate::compile::plans::plan(
        &root,
        &model,
        crate::compile::BuildKind::Build,
        None,
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(all.steps[0].cwd, external);
    // Linked roots are saved with forward slashes, so on Windows the program mixes separators.
    assert_eq!(std::path::Path::new(&all.steps[0].program), external.join(wrapper));
    let module = crate::compile::plans::plan(
        &root,
        &model,
        crate::compile::BuildKind::Rebuild,
        Some(&source),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(module.steps[0].cwd, external);
    assert_eq!(module.steps[0].env["JAVA_HOME"], "/external-jdk");
    assert_eq!(module.steps[0].args, ["--console=plain", ":app:clean", ":app:classes", ":app:testClasses"]);
    let other = base.join("unlinked");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("build.gradle"), "").unwrap();
    assert!(
        crate::compile::plans::plan(
            &root,
            &model,
            crate::compile::BuildKind::Build,
            Some(&other),
            None,
            None,
            &CancellationToken::new()
        )
        .is_err()
    );
}

#[test]
fn sbt_build_module_scopes_tasks_and_uses_the_build_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "build.sbt", "lazy val core = project\n");
    write(root, "core/src/main/scala/Main.scala", "object Main");
    let model = BuildModel { sbt: crate::sbt::load(root), ..BuildModel::default() };
    for (kind, tasks) in [
        (BuildKind::Build, vec!["core/compile", "core/Test/compile"]),
        (BuildKind::Rebuild, vec!["core/clean", "core/compile", "core/Test/compile"]),
        (BuildKind::Artifacts, vec!["core/package"]),
    ] {
        let plan = plan(
            root,
            &model,
            kind,
            Some(&root.join("core/src/main/scala/Main.scala")),
            None,
            None,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(plan.system, BuildSystem::Sbt);
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].cwd, root);
        assert_eq!(&plan.steps[0].args[2..], tasks);
    }
}

#[test]
fn sbt_build_module_handles_custom_project_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "build.sbt", "lazy val api = (project in file(\"modules/web\"))\n");
    write(root, "modules/web/src/main/scala/Main.scala", "object Main");
    let model = BuildModel { sbt: crate::sbt::load(root), ..BuildModel::default() };
    let result = plan(
        root,
        &model,
        BuildKind::Build,
        Some(&root.join("modules/web/src/main/scala/Main.scala")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(result.steps[0].cwd, root);
    assert_eq!(result.steps[0].args, ["-batch", "-Dsbt.color=false", "api/compile", "api/Test/compile"]);
}

#[test]
fn sbt_workspace_builds_nested_builds_and_scopes_their_modules() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "services/api/build.sbt", "lazy val core = project\n");
    write(root, "services/api/core/src/main/scala/Main.scala", "object Main");
    write(root, "services/web/build.sbt", "name := \"web\"\n");
    let mut model = BuildModel { sbt: crate::sbt::load(root), ..BuildModel::default() };
    assert_eq!(model.sbt.len(), 2);
    for build in &mut model.sbt {
        build.command = format!("launcher-{}", build.dir.rsplit('/').next().unwrap());
    }
    let workspace_plan = plan(root, &model, BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(workspace_plan.system, BuildSystem::Sbt);
    assert_eq!(workspace_plan.steps.len(), 2);
    for build in &model.sbt {
        let step = workspace_plan.steps.iter().find(|s| s.cwd == root.join(&build.dir)).unwrap();
        assert_eq!(step.program, build.command);
        assert_eq!(step.args, ["-batch", "-Dsbt.color=false", "compile", "Test/compile"]);
    }

    let plan = plan(
        root,
        &model,
        BuildKind::Build,
        Some(&root.join("services/api/core/src/main/scala/Main.scala")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.steps[0].cwd, root.join("services/api"));
    assert_eq!(plan.steps[0].program, "launcher-api");
    assert_eq!(plan.steps[0].args, ["-batch", "-Dsbt.color=false", "core/compile", "core/Test/compile"]);
}

#[test]
fn sbt_workspace_builds_alongside_other_discovered_builds() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "api/build.sbt", "name := \"api\"\n");
    write(root, "service/pom.xml", "<project><artifactId>service</artifactId></project>");
    let model = crate::load(root, &root.join("cache"), None);
    let plan = plan(root, &model, BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(plan.steps.len(), 2);
    let sbt = plan.steps.iter().find(|s| s.cwd == root.join("api")).unwrap();
    assert_eq!(sbt.program, "sbt");
    assert_eq!(sbt.args, ["-batch", "-Dsbt.color=false", "compile", "Test/compile"]);
    let maven = &model.maven.as_ref().unwrap().projects[0];
    assert!(plan.steps.iter().any(|s| s.cwd == root.join("service") && s.program == maven.command));
}

#[test]
fn sbt_root_build_works_without_a_loaded_model() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "build.sbt", "name := \"api\"\n");
    let plan =
        plan(root, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(plan.system, BuildSystem::Sbt);
    assert_eq!(plan.steps[0].cwd, root);
    assert_eq!(plan.steps[0].program, "sbt");
    assert_eq!(plan.steps[0].args, ["-batch", "-Dsbt.color=false", "compile", "Test/compile"]);
}

#[test]
fn maven_compile_steps_skip_jacoco_but_artifacts_do_not() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("demo");
    write(&root, "pom.xml", "<project><artifactId>demo</artifactId></project>");
    let model = crate::load(&root, &tmp.path().join("cache"), None);
    for (kind, expected) in [(BuildKind::Build, true), (BuildKind::Rebuild, true), (BuildKind::Artifacts, false)] {
        let plan = plan(&root, &model, kind, None, None, None, &CancellationToken::new()).unwrap();
        assert_eq!(plan.steps[0].args.iter().any(|arg| arg == "-Djacoco.skip=true"), expected, "{kind:?}: {plan:?}");
    }
}

#[test]
fn build_project_selects_each_linked_pom_in_the_same_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "pom.xml", "<project><artifactId>default</artifactId></project>");
    write(root, "pom-xc.xml", "<project><artifactId>alternate</artifactId></project>");
    let model = BuildModel {
        maven: Some(maven::load_linked(
            root,
            &ide_core::settings::MavenSettings { linked_projects: vec!["pom-xc.xml".into()], ..Default::default() },
        )),
        ..Default::default()
    };
    let cache = root.join("cache");
    let mut narrowing = Narrowing { cache: &cache, unchanged: HashSet::new() };
    let cancel = CancellationToken::new();
    let steps = plan(root, &model, BuildKind::Build, None, None, Some(&mut narrowing), &cancel).unwrap().steps;
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].cwd, steps[1].cwd);
    assert!(!steps[0].args.iter().any(|arg| arg == "-f"));
    assert!(steps[1].args.windows(2).any(|args| args == ["-f", "pom-xc.xml"]));

    modules::record_module_build(&cache, root, &model, std::time::SystemTime::now(), &cancel);
    let steps = plan(root, &model, BuildKind::Build, None, None, Some(&mut narrowing), &cancel).unwrap().steps;
    assert!(steps.is_empty());

    write(root, "pom-xc.xml", "<project><artifactId>changed</artifactId></project>");
    let steps = plan(root, &model, BuildKind::Build, None, None, Some(&mut narrowing), &cancel).unwrap().steps;
    assert_eq!(steps.len(), 1);
    assert!(steps[0].args.windows(2).any(|args| args == ["-f", "pom-xc.xml"]));
}

#[test]
fn gradle_builds_the_selected_variant_of_android_modules() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("g");
    write(&root, "settings.gradle", "include 'app', 'lib', 'docs', 'shared'");
    write(&root, "app/build.gradle", "plugins { id 'com.android.application' }");
    write(&root, "lib/build.gradle", "plugins { id 'java-library' }");
    write(&root, "docs/build.gradle", "");
    write(&root, "shared/build.gradle", "plugins { id 'com.android.kotlin.multiplatform.library' }");
    let mut model = crate::load(&root, &tmp.path().join("cache"), None);
    let args = |model: &BuildModel, module: Option<&str>, kind| {
        let module = module.map(|m| root.join(m));
        let plan =
            crate::compile::plans::plan(&root, model, kind, module.as_deref(), None, None, &CancellationToken::new());
        plan.unwrap().steps[0].args[1..].to_vec()
    };
    assert_eq!(args(&model, None, BuildKind::Build), ["classes", "testClasses"]);

    // What a sync reports (`android::add_unit_test_tasks` and the task list).
    for p in &mut model.gradle[0].projects {
        p.android = ["app", "shared"].contains(&p.dir.as_str());
        if p.dir == "app" {
            p.android_variant = Some("freeDebug".into());
            p.tasks = vec![crate::GradleTask { name: "compileFreeDebugUnitTestSources".into(), ..Default::default() }];
        }
    }
    let app = [":app:assembleFreeDebug", ":app:compileFreeDebugUnitTestSources"];
    let lib = [":lib:classes", ":lib:testClasses"];
    assert_eq!(args(&model, Some("app"), BuildKind::Build), app);
    assert_eq!(args(&model, Some("app"), BuildKind::Rebuild), [&[":app:clean"], &app[..]].concat());
    assert_eq!(args(&model, Some("lib"), BuildKind::Build), lib);
    // A module without variants has only `assemble`; one without classes (root, docs) nothing.
    let all = [&app[..], &lib, &[":shared:assemble"]].concat();
    assert_eq!(args(&model, None, BuildKind::Build), all);
    assert_eq!(args(&model, None, BuildKind::Rebuild), [&["clean"], &all[..]].concat());
}

#[test]
fn sibling_reactor_launch_uses_relative_module_selector() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "parent/pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><groupId>t</groupId><artifactId>parent</artifactId><version>1</version><packaging>pom</packaging><modules><module>../common</module><module>../app</module></modules></project>",
    );
    write(
        root,
        "common/pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><parent><groupId>t</groupId><artifactId>parent</artifactId><version>1</version><relativePath>../parent/pom.xml</relativePath></parent><artifactId>common</artifactId></project>",
    );
    write(
        root,
        "app/pom.xml",
        "<project><modelVersion>4.0.0</modelVersion><parent><groupId>t</groupId><artifactId>parent</artifactId><version>1</version><relativePath>../parent/pom.xml</relativePath></parent><artifactId>app</artifactId></project>",
    );
    let model = BuildModel { maven: Some(maven::load(root)), ..Default::default() };
    let plan =
        launch_plan(root, &model, &root.join("app"), false, BuildKind::Build, &CancellationToken::new()).unwrap();
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.steps[0].cwd, root.join("parent"));
    let pl = plan.steps[0].args.iter().position(|a| a == "-pl").unwrap();
    assert_eq!(&plan.steps[0].args[pl..pl + 3], &["-pl", "../app", "-am"]);
}
