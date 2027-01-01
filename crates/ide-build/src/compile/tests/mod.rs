mod go;
mod jvm;
mod launch;
mod native;
mod parking_lot_free;
mod run;

use super::{BuildEvent, BuildKind, BuildPlan, BuildSystem};
use crate::compile::output::progress_of;
use crate::compile::plans::dotnet::{dotnet_steps, dotnet_target};
use crate::compile::plans::plan;
use crate::{BuildModel, maven};
use ide_core::CancellationToken;
use ide_core::settings::CMakeProfile;
use std::path::{Path, PathBuf};

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

#[test]
fn plans_per_build_system() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("demo");
    write(&root, "pom.xml", "<project><artifactId>demo</artifactId><modules><module>core</module></modules></project>");
    write(&root, "core/pom.xml", "<project><artifactId>core</artifactId></project>");
    write(&root, "core/src/main/java/A.java", "class A {}");
    let model = crate::load(&root, &tmp.path().join("cache"), None);
    let p = plan(&root, &model, BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(p.system, BuildSystem::Maven);
    assert_eq!(p.title, "demo");
    assert_eq!(p.steps.len(), 1);
    assert_eq!(
        p.steps[0].args,
        ["-B", "-Dstyle.color=never", maven::LOCAL_REPO_TRACKING_ARG, "-Djacoco.skip=true", "test-compile"]
    );
    let p = plan(
        &root,
        &model,
        BuildKind::Rebuild,
        Some(&root.join("core/src/main/java/A.java")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(
        p.steps[0].args,
        [
            "-B",
            "-Dstyle.color=never",
            maven::LOCAL_REPO_TRACKING_ARG,
            "-Djacoco.skip=true",
            "-pl",
            "core",
            "-am",
            "clean",
            "test-compile"
        ]
    );
    assert_eq!(p.steps[0].cwd, root);
    assert_eq!(p.title, "demo: build module 'core'");

    let g = tmp.path().join("g");
    write(&g, "settings.gradle", "include 'app'");
    write(&g, "app/build.gradle", "apply plugin: 'java'");
    let model = crate::load(&g, &tmp.path().join("cache2"), None);
    let p = plan(&g, &model, BuildKind::Build, Some(&g.join("app/src/A.java")), None, None, &CancellationToken::new())
        .unwrap();
    assert_eq!(p.system, BuildSystem::Gradle);
    assert_eq!(p.steps[0].args, ["--console=plain", ":app:classes", ":app:testClasses"]);
    assert_eq!(
        plan(&g, &model, BuildKind::Artifacts, None, None, None, &CancellationToken::new()).unwrap().steps[0].args,
        ["--console=plain", "assemble"]
    );

    let c = tmp.path().join("c");
    write(&c, "Cargo.toml", "[package]\nname='c'");
    let p = plan(&c, &BuildModel::default(), BuildKind::Rebuild, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(p.system, BuildSystem::Cargo);
    assert_eq!(p.steps.len(), 2);
    assert_eq!(p.steps[0].args[0], "clean");

    let sbt = tmp.path().join("sbt");
    write(&sbt, "build.sbt", "lazy val core = project");
    let model = BuildModel { sbt: crate::sbt::load(&sbt), ..BuildModel::default() };
    let p = plan(&sbt, &model, BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(p.system, BuildSystem::Sbt);
    assert_eq!(p.steps[0].program, "sbt");
    assert_eq!(p.steps[0].args, ["-batch", "-Dsbt.color=false", "compile", "Test/compile"]);

    let go = tmp.path().join("go");
    write(&go, "go.mod", "module x");
    let p = plan(
        &go,
        &BuildModel::default(),
        BuildKind::Build,
        Some(&go.join("pkg/a/a.go")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(p.steps[0].args, ["build", "./pkg/a/..."]);
    assert_eq!(p.steps[0].cwd, go);

    let ts = tmp.path().join("ts");
    write(&ts, "package.json", r#"{"scripts":{"build":"vite build"}}"#);
    write(&ts, "tsconfig.json", "{}");
    write(&ts, "pnpm-lock.yaml", "");
    let p = plan(&ts, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(p.steps[0].args, ["--noEmit", "--pretty", "false", "-p", "."]);
    let p =
        plan(&ts, &BuildModel::default(), BuildKind::Artifacts, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(
        (p.steps[0].program.as_str(), p.steps[0].args.as_slice()),
        ("pnpm", &["run".to_owned(), "build".to_owned()][..])
    );

    // CMake's Visual Studio generator writes solutions that are no .NET projects.
    let native = tmp.path().join("native");
    let entry = |file: &str| format!("Project(\"{{8BC9CEB8}}\") = \"app\", \"{file}\", \"{{5D3B}}\"\nEndProject\n");
    write(&native, "app.sln", &(entry("ALL_BUILD.vcxproj") + &entry("src\\app.VCXPROJ")));
    assert_eq!(dotnet_target(&native), None);
    write(&native, "app.sln", &(entry("src\\app.vcxproj") + &entry("Api\\Api.csproj")));
    assert_eq!(dotnet_target(&native), Some(native.join("app.sln")));

    // .NET: the solution, else the project; a module build is the file's project. An ASP.NET
    // project's package.json (its front end) doesn't make it a TypeScript build.
    let net = tmp.path().join("net");
    write(&net, "App.sln", "");
    write(&net, "src/Api/Api.csproj", "<Project/>");
    write(&net, "src/Api/package.json", "{}");
    write(&net, "src/Api/Program.cs", "");
    let p = plan(&net, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(p.system, BuildSystem::Dotnet);
    assert_eq!(p.steps[0].args, ["build", "App.sln", "-nologo", "-clp:NoSummary"]);
    assert_eq!(p.steps[0].env["MSBUILDTERMINALLOGGER"], "off");
    let p = plan(
        &net,
        &BuildModel::default(),
        BuildKind::Rebuild,
        Some(&net.join("src/Api/Program.cs")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(p.steps[0].args, ["build", "Api.csproj", "-nologo", "-clp:NoSummary", "--no-incremental"]);
    assert_eq!(p.steps[0].cwd, net.join("src/Api"));
    let p =
        plan(&net, &BuildModel::default(), BuildKind::Artifacts, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(p.steps[0].args[0], "publish");
    // A run configuration's project is built even when its folder holds other projects or a
    // solution that sort first (#8179).
    write(&net, "src/Host/Legacy.csproj", "<Project/>");
    write(&net, "src/Host/Main.csproj", "<Project/>");
    write(&net, "src/Host/All.sln", "");
    for name in ["Main.csproj", "All.sln", "Legacy.csproj"] {
        let file = net.join("src/Host").join(name);
        let p =
            plan(&net, &BuildModel::default(), BuildKind::Build, Some(&file), None, None, &CancellationToken::new())
                .unwrap();
        assert_eq!(p.steps[0].args[1], name);
    }
    let p = plan(
        &net,
        &BuildModel::default(),
        BuildKind::Build,
        Some(&net.join("src/Host/Program.cs")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(p.steps[0].args[1], "All.sln");

    // A JS project with an iOS Package.swift stays a JS project.
    let mixed = tmp.path().join("mixed");
    write(&mixed, "Package.swift", "// swift-tools-version:5.9");
    write(&mixed, "package.json", "{}");
    let p = plan(&mixed, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new());
    assert!(p.is_ok_and(|p| p.system == BuildSystem::TypeScript));

    // Swift Package Manager: Build Module builds the file's package.
    let swift = tmp.path().join("swift");
    write(&swift, "Package.swift", "// swift-tools-version:5.9");
    write(&swift, "Sources/App/main.swift", "");
    let args = |p: &BuildPlan| p.steps.iter().map(|s| (s.program.clone(), s.args.join(" "))).collect::<Vec<_>>();
    let p =
        plan(&swift, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(p.system, BuildSystem::SwiftPm);
    assert_eq!(args(&p), [("swift".to_owned(), "build --build-tests".to_owned())]);
    let main = swift.join("Sources/App/main.swift");
    let p = plan(
        tmp.path(),
        &BuildModel::default(),
        BuildKind::Rebuild,
        Some(&main),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(p.steps[0].cwd, swift);
    assert_eq!(
        args(&p),
        [("swift".to_owned(), "package clean".to_owned()), ("swift".to_owned(), "build --build-tests".to_owned())]
    );
    let p = plan(&swift, &BuildModel::default(), BuildKind::Artifacts, None, None, None, &CancellationToken::new())
        .unwrap();
    assert_eq!(args(&p), [("swift".to_owned(), "build -c release".to_owned())]);
    assert_eq!(
        progress_of("[5/10] Compiling Tally Receipt.swift"),
        Some(("Compiling Tally Receipt.swift".to_owned(), Some(0.5)))
    );

    let cm = tmp.path().join("cm");
    write(&cm, "CMakeLists.txt", "project(app)");
    let args = |p: &BuildPlan| p.steps.iter().map(|s| s.args.join(" ")).collect::<Vec<_>>();
    let jobs = format!("-j {}", ide_core::build_jobs::default_jobs());
    let p = plan(&cm, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(p.system, BuildSystem::CMake);
    assert_eq!(
        args(&p),
        [
            "-S . -B build -DCMAKE_BUILD_TYPE=Debug -DCMAKE_EXPORT_COMPILE_COMMANDS=ON".to_owned(),
            format!("--build build --config Debug {jobs}"),
        ],
        "an unconfigured project is configured first"
    );
    write(&cm, "cmake-build-release/CMakeCache.txt", "");
    let p = plan(&cm, &BuildModel::default(), BuildKind::Rebuild, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(
        p.steps[0].args,
        ["-S", ".", "-B", "cmake-build-release", "-DCMAKE_EXPORT_COMPILE_COMMANDS=ON"],
        "configured again, as it was, when it has no File API reply"
    );
    assert!(cm.join("cmake-build-release/.cmake/api/v1/query/client-openidea/codemodel-v2").is_file());
    std::fs::create_dir_all(cm.join("cmake-build-release").join(ide_core::cmake_file_api::REPLY)).unwrap();
    let p = plan(&cm, &BuildModel::default(), BuildKind::Rebuild, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(
        args(&p),
        [format!("--build cmake-build-release --config Debug --clean-first {jobs}")],
        "a configured directory is reused"
    );
    let profile = CMakeProfile {
        build_type: "Release".into(),
        generator: "Ninja".into(),
        build_args: vec!["-j".into(), "8".into()],
        ..CMakeProfile::default()
    };
    let p = plan(
        &cm,
        &BuildModel::default(),
        BuildKind::Build,
        None,
        Some(std::slice::from_ref(&profile)),
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(args(&p), ["--build cmake-build-release --config Release -j 8"]);
    // CLion accepts cache variables in Build options; `cmake --build` fails on them, so a
    // build directory that is configured again gets them, and the build keeps the rest.
    let clion = CMakeProfile {
        build_type: "Release".into(),
        build_dir: "cmake-build-clion".into(),
        build_args: vec!["-DDEBUG=0".into(), "-j".into(), "3".into()],
        ..CMakeProfile::default()
    };
    let p = plan(
        &cm,
        &BuildModel::default(),
        BuildKind::Build,
        None,
        Some(std::slice::from_ref(&clion)),
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(
        args(&p),
        [
            "-S . -B cmake-build-clion -DCMAKE_BUILD_TYPE=Release -DCMAKE_EXPORT_COMPILE_COMMANDS=ON -DDEBUG=0"
                .to_owned(),
            "--build cmake-build-clion --config Release -j 3".to_owned(),
        ]
    );
    // A configured directory keeps the values its cache holds, so a changed cache variable
    // must configure again: skipping it would build with the old value and say nothing.
    std::fs::create_dir_all(cm.join("cmake-build-clion").join(ide_core::cmake_file_api::REPLY)).unwrap();
    write(&cm, "cmake-build-clion/CMakeCache.txt", "DEBUG:BOOL=0\n");
    let same = plan(
        &cm,
        &BuildModel::default(),
        BuildKind::Build,
        None,
        Some(std::slice::from_ref(&clion)),
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(
        args(&same),
        ["--build cmake-build-clion --config Release -j 3"],
        "the cache already holds the value, so the build reuses the directory"
    );
    let changed = CMakeProfile { build_args: vec!["-DDEBUG=1".into(), "-j".into(), "3".into()], ..clion };
    let p =
        plan(&cm, &BuildModel::default(), BuildKind::Build, None, Some(&[changed]), None, &CancellationToken::new())
            .unwrap();
    assert_eq!(
        args(&p)[0],
        "-S . -B cmake-build-clion -DCMAKE_BUILD_TYPE=Release -DCMAKE_EXPORT_COMPILE_COMMANDS=ON -DDEBUG=1",
        "a cache variable the build directory does not hold configures again"
    );
    let p = plan(
        &cm,
        &BuildModel::default(),
        BuildKind::Build,
        None,
        Some(&[CMakeProfile::default()]),
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(p.steps[0].args[..4], ["-S", ".", "-B", "cmake-build-debug"]);
    let preset = CMakeProfile {
        build_dir: "out/dev".into(),
        preset: Some(ide_core::settings::CMakePresetRef {
            configure: "dev".into(),
            build: Some("dev-build".into()),
            ..Default::default()
        }),
        ..CMakeProfile::default()
    };
    let p = plan(
        &cm,
        &BuildModel::default(),
        BuildKind::Build,
        None,
        Some(std::slice::from_ref(&preset)),
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(
        args(&p),
        ["--preset dev -DCMAKE_EXPORT_COMPILE_COMMANDS=ON".to_owned(), format!("--build --preset dev-build {jobs}")],
        "a preset profile configures and builds with its presets"
    );

    let siblings = tmp.path().join("siblings");
    write(&siblings, "core/pom.xml", "<project><artifactId>core</artifactId></project>");
    write(&siblings, "system/pom.xml", "<project><artifactId>system</artifactId></project>");
    let model = crate::load(&siblings, &tmp.path().join("cache3"), None);
    let p = plan(&siblings, &model, BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
    assert_eq!(p.system, BuildSystem::Maven);
    assert_eq!(
        p.steps.iter().map(|s| s.cwd.clone()).collect::<Vec<_>>(),
        [siblings.join("core"), siblings.join("system")]
    );

    let none = tmp.path().join("none");
    std::fs::create_dir_all(&none).unwrap();
    assert!(
        plan(&none, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new()).is_err()
    );
}

#[test]
fn dotnet_format_runs_on_the_given_solution_or_project() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["App.sln", "App.slnx", "App.csproj", "App.vbproj", "App.fsproj", "A.cs"] {
        std::fs::write(dir.path().join(name), "").unwrap();
    }
    for name in ["App.sln", "App.slnx", "App.csproj", "App.vbproj"] {
        let plan = crate::compile::plans::dotnet::dotnet_format_plan(&dir.path().join(name), false).unwrap();
        assert_eq!(plan.steps[0].args, ["format", name, "--verbosity", "normal"]);
        assert_eq!(plan.steps[0].cwd, dir.path());
        let verify = crate::compile::plans::dotnet::dotnet_format_plan(&dir.path().join(name), true).unwrap();
        assert_eq!(verify.steps[0].args, ["format", name, "--verify-no-changes"]);
    }
    for name in ["App.fsproj", "A.cs", "Missing.sln"] {
        assert!(crate::compile::plans::dotnet::dotnet_format_plan(&dir.path().join(name), false).is_err(), "{name}");
    }
}

/// The real `dotnet format` (`-- --ignored`): verifying reports and changes nothing, formatting rewrites.
#[test]
#[ignore = "needs the .NET SDK"]
fn dotnet_format_reports_and_rewrites_with_the_real_sdk() {
    let found = std::process::Command::new("dotnet").arg("--version").output().is_ok_and(|o| o.status.success());
    if !found {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    for args in [
        &["new", "console", "-n", "App", "-o", "App"][..],
        &["new", "sln", "-n", "Sln", "--format", "slnx"],
        &["new", "sln", "-n", "Classic", "--format", "sln"],
        &["sln", "Sln.slnx", "add", "App/App.csproj"],
        &["sln", "Classic.sln", "add", "App/App.csproj"],
    ] {
        assert!(std::process::Command::new("dotnet").args(args).current_dir(&root).status().unwrap().success());
    }
    let source = root.join("App").join("中 A.cs");
    let messy = "class A{void M( ){var x=1;}}\n";
    for target in ["Sln.slnx", "Classic.sln", "App/App.csproj"] {
        std::fs::write(&source, messy).unwrap();
        let run = |verify| {
            let plan = crate::compile::plans::dotnet::dotnet_format_plan(&root.join(target), verify).unwrap();
            crate::compile::runner::run(&root, &plan, &CancellationToken::new(), &|_| {}).unwrap()
        };
        let verified = run(true);
        assert!(!verified.success, "{target}");
        let message = verified.messages.iter().find(|m| m.code.as_deref() == Some("WHITESPACE")).unwrap();
        assert!(message.path.as_ref().unwrap().ends_with("中 A.cs"), "{message:?}");
        assert_eq!(std::fs::read_to_string(&source).unwrap(), messy);
        assert!(run(false).success, "{target}");
        assert_ne!(std::fs::read_to_string(&source).unwrap(), messy);
        assert!(run(true).success, "{target}");
    }
}

#[test]
fn dotnet_publish_runs_on_one_project_file() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["App.csproj", "App.fsproj", "App.vbproj", "Sln.slnx"] {
        std::fs::write(dir.path().join(name), "").unwrap();
    }
    let options = ["-p:PublishProfile=My Folder".to_owned()];
    for name in ["App.csproj", "App.fsproj", "App.vbproj"] {
        let plan = crate::compile::plans::dotnet::dotnet_publish_plan(&dir.path().join(name), &options).unwrap();
        assert_eq!(plan.steps[0].args, ["publish", name, "-nologo", "-clp:NoSummary", "-p:PublishProfile=My Folder"]);
    }
    for name in ["Sln.slnx", "Missing.csproj"] {
        assert!(crate::compile::plans::dotnet::dotnet_publish_plan(&dir.path().join(name), &[]).is_err(), "{name}");
    }
}

/// The real `dotnet publish` (`-- --ignored`): publishes, reports compile errors, and stops
/// when cancelled.
#[test]
#[ignore = "needs the .NET SDK"]
fn dotnet_publish_publishes_fails_and_cancels_with_the_real_sdk() {
    let found = std::process::Command::new("dotnet").arg("--version").output().is_ok_and(|o| o.status.success());
    if !found {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let new = ["new", "console", "-n", "App", "-o", "App"];
    assert!(std::process::Command::new("dotnet").args(new).current_dir(&root).status().unwrap().success());
    let project = root.join("App").join("App.csproj");
    let options = ["--output".to_owned(), "out dir".to_owned()];
    let plan = crate::compile::plans::dotnet::dotnet_publish_plan(&project, &options).unwrap();

    let published = crate::compile::runner::run(&root, &plan, &CancellationToken::new(), &|_| {}).unwrap();
    assert!(published.success);
    let output = root.join("App").join("out dir").join("App.dll");
    assert!(output.is_file());

    std::fs::remove_dir_all(root.join("App").join("out dir")).unwrap();
    let token = CancellationToken::new();
    let cancel = token.clone();
    let result = crate::compile::runner::run(&root, &plan, &token, &|e| {
        if matches!(e, BuildEvent::Output { .. }) {
            cancel.cancel();
        }
    });
    assert!(result.is_err(), "a cancelled publish is not a result");
    assert!(!output.exists());

    std::fs::write(root.join("App").join("Program.cs"), "nope\n").unwrap();
    let failed = crate::compile::runner::run(&root, &plan, &CancellationToken::new(), &|_| {}).unwrap();
    assert!(!failed.success);
    assert!(failed.messages.iter().any(|m| m.path.as_ref().is_some_and(|p| p.ends_with("Program.cs"))));
}

/// `t4` (dotnet-t4): the `T4` variable, else `PATH`, else `~/.dotnet/tools`. With `CI` set a missing
/// tool fails the test; elsewhere the test skips.
fn t4_program() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "t4.exe" } else { "t4" };
    let found = std::env::var_os("T4")
        .map(PathBuf::from)
        .into_iter()
        .chain(
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| Path::new(&h).join(".dotnet/tools").join(exe)),
        )
        .find(|p| p.is_file())
        .or_else(|| {
            std::process::Command::new("t4")
                .arg("--version")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|_| "t4".into())
        });
    assert!(found.is_some() || std::env::var_os("CI").is_none(), "CI needs dotnet-t4 installed");
    found
}

#[test]
fn t4_plan_runs_one_template() {
    let dir = tempfile::tempdir().unwrap();
    let template = dir.path().join("Model.tt");
    std::fs::write(&template, "x").unwrap();
    let plan = crate::compile::plans::dotnet::t4_plan(Path::new("/tools/t4"), &template).unwrap();
    assert_eq!(plan.title, "t4 Model.tt");
    assert_eq!(
        (plan.steps[0].program.as_str(), plan.steps[0].args.as_slice()),
        ("/tools/t4", &["Model.tt".to_owned()][..])
    );
    assert_eq!(plan.steps[0].cwd, dir.path());
    std::fs::write(dir.path().join("Model.cs"), "x").unwrap();
    assert!(
        crate::compile::plans::dotnet::t4_plan(Path::new("t4"), &dir.path().join("Model.cs")).is_err(),
        "only .tt templates"
    );
    assert!(crate::compile::plans::dotnet::t4_plan(Path::new("t4"), &dir.path().join("Gone.tt")).is_err());
}

/// Renders a template to the file its `output` directive names, and reports a failing one at the
/// template's own line.
#[test]
fn t4_renders_and_reports_errors_with_the_real_tool() {
    let Some(program) = t4_program() else { return };
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let template = root.join("Model.tt");
    std::fs::write(
        &template,
        "<#@ output extension=\".gen.cs\" #>\n<# for (int i = 0; i < 2; i++) { #>\nclass C<#= i #> {}\n<# } #>\n",
    )
    .unwrap();
    let plan = crate::compile::plans::dotnet::t4_plan(&program, &template).unwrap();
    let done = crate::compile::runner::run(&root, &plan, &CancellationToken::new(), &|_| {}).unwrap();
    assert!(done.success, "{:?}", done.messages);
    let text = std::fs::read_to_string(root.join("Model.gen.cs")).unwrap();
    assert!(text.contains("class C0 {}") && text.contains("class C1 {}"), "{text}");

    std::fs::write(&template, "<# int x = \"s\"; #>\n").unwrap();
    let failed = crate::compile::runner::run(&root, &plan, &CancellationToken::new(), &|_| {}).unwrap();
    assert!(!failed.success);
    let at = failed.messages.iter().find(|m| m.path.as_deref() == Some(template.as_path()));
    assert_eq!(at.and_then(|m| m.range).map(|r| r.start.line), Some(0), "{:?}", failed.messages);
}

/// The `dotnet` CLI only builds SDK-style projects: a legacy (non-SDK-style) project targets
/// the full .NET Framework, and the SDK's MSBuild dies in `GenerateResource` (MSB4216), so
/// build/publish plans reject it with an actionable error instead.
#[test]
fn dotnet_build_and_publish_reject_a_legacy_framework_project_with_an_actionable_error() {
    let dir = tempfile::tempdir().unwrap();
    let legacy = concat!(
        "<Project xmlns=\"http://schemas.microsoft.com/developer/msbuild/2003\" ToolsVersion=\"15.0\">",
        "<PropertyGroup><TargetFrameworkVersion>v4.8</TargetFrameworkVersion><OutputType>WinExe</OutputType></PropertyGroup>",
        "</Project>"
    );
    std::fs::create_dir_all(dir.path().join("Legacy")).unwrap();
    let project = dir.path().join("Legacy/Legacy.csproj");
    std::fs::write(&project, legacy).unwrap();
    std::fs::write(dir.path().join("LegacyRoot.csproj"), legacy).unwrap();
    for plan in [
        dotnet_steps(project.parent().unwrap(), BuildKind::Build, Some(&project)).map(|_| ()),
        dotnet_steps(project.parent().unwrap(), BuildKind::Artifacts, Some(&project)).map(|_| ()),
        dotnet_steps(dir.path(), BuildKind::Build, None).map(|_| ()),
    ] {
        let err = plan.unwrap_err().to_string();
        assert!(err.contains("MSBuild"), "{err}");
        assert!(err.contains(".NET Framework"), "{err}");
    }
    // Both legacy markers alone reject too: the msbuild/2003 namespace, or a declared
    // TargetFrameworkVersion without the namespace.
    for (name, xml) in [
        ("LegacyNamespace.csproj", "<Project xmlns=\"http://schemas.microsoft.com/developer/msbuild/2003\" />"),
        (
            "LegacyVersion.csproj",
            "<Project><PropertyGroup><TargetFrameworkVersion>v4.8</TargetFrameworkVersion></PropertyGroup></Project>",
        ),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, xml).unwrap();
        assert!(dotnet_steps(dir.path(), BuildKind::Build, Some(&path)).is_err(), "{name}");
    }
    // SDK-style, plain and hybrid projects keep building with dotnet.
    for (name, xml) in [
        ("Modern.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\" />"),
        ("Plain.csproj", "<Project />"),
        (
            "Hybrid.csproj",
            "<Project xmlns=\"http://schemas.microsoft.com/developer/msbuild/2003\" Sdk=\"Microsoft.NET.Sdk\" />",
        ),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, xml).unwrap();
        assert!(dotnet_steps(dir.path(), BuildKind::Build, Some(&path)).is_ok(), "{name}");
    }
    let sln = dir.path().join("Apps.sln");
    std::fs::write(&sln, "").unwrap();
    assert!(dotnet_steps(dir.path(), BuildKind::Build, None).is_ok(), "a solution still builds");
}
