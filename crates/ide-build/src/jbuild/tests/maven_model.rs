//! The model of a Maven build, and when it is read again.

use super::{build_output_tail, write};
use crate::compile::BuildEvent;
use crate::compile::maven_build_step;
use crate::jbuild::build::launch_projects;
use crate::jbuild::model::{CompilerConfig, ProjectModel, ReactorModel, SourceSet};
use crate::jbuild::{maven_project_selection, model};
use crate::{BuildModel, maven};
use ide_core::CancellationToken;
use std::fs;
use std::path::PathBuf;

#[test]
fn build_output_tail_keeps_the_last_150_lines_across_streams() {
    let lines = |range: std::ops::Range<usize>| range.map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
    let events = [
        BuildEvent::Output { text: lines(0..100), stderr: false },
        BuildEvent::Progress { message: "building".into(), fraction: None },
        BuildEvent::Output { text: lines(100..155), stderr: true },
    ];
    assert_eq!(build_output_tail(&events), lines(5..155));
}

#[test]
fn war_web_files_and_build_outputs_do_not_invalidate_the_java_build_model() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "pom.xml",
        "<project><groupId>demo</groupId><artifactId>app</artifactId><version>1</version><packaging>war</packaging></project>",
    );
    let maven = maven::load(root);
    let step = maven_build_step("mvn", &[], root);
    let fingerprint = || {
        model::prepare_fingerprint(
            root,
            &[&maven.projects[0]],
            &step,
            None,
            "test",
            Vec::new(),
            &CancellationToken::new(),
        )
        .unwrap()
        .unwrap()
    };
    write(root, "src/main/webapp/index.jsp", "first");
    write(root, "src/main/proto/service.proto", "original");
    let before = fingerprint();
    write(root, "src/main/webapp/index.jsp", "second");
    write(root, "src/main/webapp/css/app.css", "body {}");
    assert!(before == fingerprint());
    // `src` can be a module itself.
    write(root, "src/target/classes/META-INF/NOTICE", "built");
    assert!(before == fingerprint());
    // The Develocity extension writes it while Maven runs.
    write(root, ".mvn/.develocity/develocity-workspace-id", "id");
    assert!(before == fingerprint());
    write(root, ".mvn/maven.config", "-Pdev");
    assert!(before != fingerprint());
    fs::remove_file(root.join(".mvn/maven.config")).unwrap();
    write(root, "src/main/proto/service.proto", "changed");
    assert!(before != fingerprint());
}

#[test]
fn a_model_is_reused_with_the_repository_maven_is_told_to_use() {
    let tmp = tempfile::tempdir().unwrap();
    // The opened folder is a module: `.mvn` is above it.
    let (build, root) = (tmp.path().join("build"), tmp.path().join("build/app"));
    let parent = "<groupId>corp</groupId><artifactId>parent</artifactId><version>1</version>";
    write(
        &root,
        "pom.xml",
        &format!("<project><parent>{parent}<relativePath/></parent><artifactId>app</artifactId></project>"),
    );
    let repo = tmp.path().join("repo");
    write(&repo, "corp/parent/1/parent-1.pom", &format!("<project>{parent}</project>"));
    fs::create_dir_all(tmp.path().join("empty")).unwrap();
    let env = |vars: [Option<String>; 2]| {
        let [opts, args] = vars.map(|value| value.map(Into::into));
        ide_core::project_env::set(&build, vec![("MAVEN_OPTS".into(), opts), ("MAVEN_ARGS".into(), args)]);
    };
    let config = |name: &str, text: &str| write(&build, &format!(".mvn/{name}"), text);
    let model = BuildModel { maven: Some(maven::load(&root)), ..Default::default() };
    let project = &model.maven.as_ref().unwrap().projects[0];
    let fingerprint = |args: &[&str]| {
        let (step, cancel) = (maven_build_step("mvn", args, &root), CancellationToken::new());
        model::prepare_fingerprint(&root, &[project], &step, None, "test", Vec::new(), &cancel).unwrap()
    };
    let option = |name: &str| format!("-Dmaven.repo.local={}", tmp.path().join(name).display());

    env([None, None]);
    config("maven.config", "");
    assert!(fingerprint(&[]).is_none(), "the parent isn't in the default repository");
    config("jvm.config", &format!("-Xmx1g {}\n", option("repo")));
    assert!(fingerprint(&[]).is_some(), "jvm.config");
    config("jvm.config", &format!("# {}\n-Xmx1g\n", option("repo")));
    assert!(fingerprint(&[]).is_none(), "a comment");
    config("jvm.config", &option("repo"));
    env([Some(option("empty")), None]);
    assert!(fingerprint(&[]).is_none(), "Maven versions differ in which of the two wins");
    config("jvm.config", "");
    env([Some(option("repo")), None]);
    assert!(fingerprint(&[]).is_some(), "MAVEN_OPTS");
    env([Some(option("empty")), None]);
    config("maven.config", &format!("{}\n", option("repo")));
    assert!(fingerprint(&[]).is_some(), "maven.config wins over MAVEN_OPTS");
    config("maven.config", "-Dmaven.repo.local=../../repo\n");
    assert!(fingerprint(&[]).is_some(), "from the folder Maven runs in");
    env([None, Some(option("empty"))]);
    assert!(fingerprint(&[]).is_none(), "MAVEN_ARGS wins over maven.config");
    env([None, None]);
    let explicit = option("empty");
    assert!(fingerprint(&[&explicit]).is_none(), "the option of the step wins");
    let launch =
        || crate::compile::launch_fingerprint(&root, &model, &root, false, None, &CancellationToken::new()).unwrap();
    assert!(launch().is_some(), "a launch Maven builds");

    // What Maven reads still makes both stale.
    config("maven.config", "-Dmaven.repo.local=../../repo\n-s\n../settings.xml\n");
    write(&build, "settings.xml", "<settings/>");
    let mut before = (fingerprint(&[]).unwrap(), launch().unwrap());
    assert!(before == (fingerprint(&[]).unwrap(), launch().unwrap()));
    let changes: [(&str, &dyn Fn()); 4] = [
        ("parent", &|| {
            write(&repo, "corp/parent/1/parent-1.pom", &format!("<project>{parent}<name>n</name></project>"))
        }),
        ("settings", &|| write(&build, "settings.xml", "<settings><offline/></settings>")),
        ("options", &|| config("maven.config", "-Dmaven.repo.local=../../repo\n-s\n../settings.xml\n-Pdev\n")),
        ("environment", &|| env([None, Some("-Pdev".into())])),
    ];
    for (what, change) in changes {
        change();
        let after = (fingerprint(&[]).unwrap(), launch().unwrap());
        assert!(before.0 != after.0, "the model after {what}");
        assert!(before.1 != after.1, "the launch after {what}");
        before = after;
    }
    ide_core::project_env::remove(&build);
}

#[test]
fn maven_resources_select_projects_by_coordinates_not_by_basedir() {
    // Maven reports absolute basedirs whose spelling can differ from the opened folder on Windows
    // (`D:/worktree/jxc/organ` against `d:\\worktree\\jxc`); coordinates always name a reactor project.
    let project = |dir: &str, artifact: &str| ProjectModel {
        dir: PathBuf::from(dir),
        group_id: "org.starry".into(),
        artifact_id: artifact.into(),
        ..Default::default()
    };
    let projects = [
        project("D:/worktree/jxc/organ", "organ"),
        project("D:/worktree/jxc", "cloud"),
        project("D:/worktree/jxc/organ", "organ"),
    ];
    assert_eq!(maven_project_selection(projects.iter()), "org.starry:cloud,org.starry:organ");
}

#[test]
fn maven_compile_goal_overrides_apply_to_cached_models_and_can_be_removed() {
    let goal = "org.apache.maven.plugins:maven-jar-plugin:jar";
    let project = ProjectModel {
        artifact_id: "app".into(),
        other_compilers: vec![format!("{goal}@default-jar"), format!("{goal}@extra-jar")],
        ..Default::default()
    };
    let cached: ProjectModel = serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
    assert!(cached.unsupported(false, &[]).unwrap().contains(goal));
    assert_eq!(cached.unsupported(false, &[goal.into()]), None);
    assert_eq!(cached.unsupported(false, &[format!(" {goal} ")]), None);
    assert!(cached.unsupported(false, &[]).unwrap().contains(goal));
    assert_eq!(cached.other_compilers, project.other_compilers);
}

#[test]
fn maven_compile_goal_overrides_match_exact_goals_and_keep_other_executions() {
    let jar = "org.apache.maven.plugins:maven-jar-plugin:jar";
    let kotlin = "org.jetbrains.kotlin:kotlin-maven-plugin:compile";
    let mut project = ProjectModel {
        artifact_id: "app".into(),
        other_compilers: vec![format!("{jar}@default-jar")],
        ..Default::default()
    };
    for unmatched in [
        "",
        "*",
        "org.apache.maven.plugins:maven-jar-plugin",
        "maven-jar-plugin:jar",
        "org.apache.maven.plugins:maven-jar-plugin:test-jar",
        "org.apache.maven.plugins:*:jar",
    ] {
        assert!(project.unsupported(false, &[unmatched.into()]).is_some(), "{unmatched}");
    }
    project.other_compilers.push(format!("{kotlin}@compile"));
    let reason = project.unsupported(false, &[jar.into()]).unwrap();
    assert!(reason.contains(kotlin));
    assert!(!reason.contains(jar));
}

#[test]
fn maven_compile_goal_overrides_do_not_affect_gradle_or_other_safety_checks() {
    let goal = "org.apache.maven.plugins:maven-jar-plugin:jar";
    let ignored = [goal.into()];
    let mut project = ProjectModel {
        artifact_id: "app".into(),
        other_compilers: vec![format!("{goal}@default-jar")],
        ..Default::default()
    };
    project.gradle_path = Some(":app".into());
    assert!(project.unsupported(false, &ignored).is_some());
    project.gradle_path = None;
    project.problems.push("unresolved dependency".into());
    assert!(project.unsupported(false, &ignored).unwrap().contains("unresolved dependency"));
    project.problems.clear();
    project.test_generators.push("org.example:generator:test@tests".into());
    assert_eq!(project.unsupported(false, &ignored), None);
    assert!(project.unsupported(true, &ignored).unwrap().contains("generates test sources"));
    project.test_generators.clear();
    project.main.compiler = Some(CompilerConfig { compiler_id: Some("eclipse".into()), ..Default::default() });
    assert!(project.unsupported(false, &ignored).unwrap().contains("eclipse"));
    project.main.compiler = Some(CompilerConfig { multi_release_output: Some(true), ..Default::default() });
    assert!(project.unsupported(false, &ignored).unwrap().contains("multi-release"));
    project.main.compiler =
        Some(CompilerConfig { processor_path_error: Some("missing processor".into()), ..Default::default() });
    assert!(project.unsupported(false, &ignored).unwrap().contains("missing processor"));
}

/// A reactor module that only reaches another one through `-processorpath`: javac loads the
/// processor from that folder, so it has to be compiled before its consumer, whether the processor
/// is the last one of a chain or the middle one (#8976).
#[test]
fn launch_projects_compile_reactor_annotation_processors_before_their_consumers() {
    let set = |output: &str, processor_path: &[&str]| SourceSet {
        output: PathBuf::from(output),
        compiler: (!processor_path.is_empty()).then(|| CompilerConfig {
            processor_path: Some(processor_path.iter().map(PathBuf::from).collect()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let project = |dir: &str, artifact: &str, main: SourceSet| ProjectModel {
        dir: PathBuf::from(dir),
        artifact_id: artifact.into(),
        main,
        test: set(&format!("{dir}/test-classes"), &[]),
        ..Default::default()
    };
    // `base` generates code `i18n` reads, and `app` compiles with `i18n` as its processor only:
    // nothing on its classpath names either processor, so neither edge existed before.
    let base = project("/r/base", "base-processor", set("/r/base/classes", &[]));
    let i18n = project("/r/i18n", "i18n-processor", set("/r/i18n/classes", &["/r/base/classes"]));
    let lib = project("/r/lib", "lib", set("/r/lib/classes", &[]));
    let app = project("/r/app", "app", set("/r/app/classes", &["/r/i18n/classes"]));
    let app = ProjectModel { main: SourceSet { classpath: vec![PathBuf::from("/r/lib/classes")], ..app.main }, ..app };
    let model = ReactorModel { version: 1, projects: vec![app.clone(), i18n.clone(), base.clone(), lib.clone()] };

    let compile_order = |target: &ProjectModel, test: bool| -> Vec<String> {
        launch_projects(&model, target, test).iter().map(|(p, t)| format!("{}:{t}", p.artifact_id)).collect()
    };
    let members = |order: &[String]| {
        let mut sorted = order.to_vec();
        sorted.sort();
        sorted
    };
    let before = |order: &[String], dependency: &str, consumer: &str| {
        let index = |name: &str| order.iter().position(|p| p == name).unwrap();
        assert!(index(dependency) < index(consumer), "{dependency} compiled after {consumer}: {order:?}");
    };

    // `app` compiles with `i18n`, which reads `base`'s generated code: neither processor is on
    // `app`'s classpath, so both edges have to come from the processor path.
    let order = compile_order(&app, false);
    assert_eq!(members(&order), ["app:false", "base-processor:false", "i18n-processor:false", "lib:false"]);
    before(&order, "base-processor:false", "i18n-processor:false");
    before(&order, "i18n-processor:false", "app:false");
    before(&order, "lib:false", "app:false");
    // A processor that is also on the classpath is compiled once.
    let both = ProjectModel {
        main: SourceSet {
            classpath: vec![PathBuf::from("/r/lib/classes"), PathBuf::from("/r/i18n/classes")],
            ..app.main.clone()
        },
        ..app.clone()
    };
    assert_eq!(members(&compile_order(&both, false)), members(&order));
    // The test source set has its own processor path, compiled before the tests.
    let app = ProjectModel { test: set("/r/app/test-classes", &["/r/i18n/classes"]), ..app };
    let order = compile_order(&app, true);
    assert_eq!(members(&order), ["app:false", "app:true", "base-processor:false", "i18n-processor:false", "lib:false"]);
    before(&order, "app:false", "app:true");
    before(&order, "i18n-processor:false", "app:true");
}
