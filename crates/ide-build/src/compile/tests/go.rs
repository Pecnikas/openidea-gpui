use super::write;
use crate::BuildModel;
use crate::compile::plans::go::go_modules_plan;
use crate::compile::plans::plan;
use crate::compile::{BuildKind, BuildSystem};
use ide_core::CancellationToken;

#[test]
fn go_module_fallback_respects_exclusions_cancellation_and_explicit_workspaces() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let plan = |cancel: &CancellationToken| {
        go_modules_plan(root, BuildKind::Rebuild, &|dir| dir.ends_with("excluded"), cancel)
    };
    let cancel = CancellationToken::new();
    assert!(plan(&cancel).unwrap().is_none());
    for module in ["services/team/notes/api", "services/excluded/team/service", "vendor/library"] {
        write(root, &format!("{module}/go.mod"), "module example.com/test\n");
    }
    let build = plan(&cancel).unwrap().unwrap();
    assert_eq!(build.steps.len(), 1);
    assert_eq!(build.steps[0].cwd, root.join("services/team/notes/api"));
    assert_eq!(build.steps[0].args, ["build", "-a", "./..."]);
    let stopped = CancellationToken::new();
    stopped.cancel();
    assert_eq!(plan(&stopped).unwrap_err().kind, ide_core::error::ErrorKind::Cancelled);
    write(root, "go.work", "go 1.22\nuse ./missing\n");
    assert!(plan(&cancel).unwrap().is_none());
}

#[test]
fn go_workspace_build_commands_compile_members_with_local_dependencies() {
    let Some(go) = ide_core::process::find_executable("go", &ide_core::tool_path::search_path()) else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().join("workspace");
    write(root, "go.work", "go 1.22\nuse (\n ./app\n ./lib\n ../external\n)\n");
    write(root, "lib/go.mod", "module example.com/lib\ngo 1.22\n");
    write(root, "lib/lib.go", "package lib\nfunc Value() int { return 1 }\n");
    write(root, "app/go.mod", "module example.com/app\ngo 1.22\nrequire example.com/lib v0.0.0\n");
    write(root, "app/main.go", "package main\nimport \"example.com/lib\"\nfunc main(){_ = lib.Value()}\n");
    write(root, "../external/go.mod", "module example.com/external\ngo 1.22\nrequire example.com/lib v0.0.0\n");
    write(root, "../external/main.go", "package main\nimport \"example.com/lib\"\nfunc main(){_ = lib.Value()}\n");
    // std canonicalization also exercises verbatim paths on Windows.
    for root in [root.to_path_buf(), std::fs::canonicalize(root).unwrap()] {
        let plan =
            plan(&root, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new()).unwrap();
        for step in plan.steps {
            let result = std::process::Command::new(&go)
                .args(&step.args)
                .envs(&step.env)
                .env("GOPROXY", "off")
                .current_dir(&step.cwd)
                .output()
                .unwrap();
            assert!(result.status.success(), "{step:?}: {}", String::from_utf8_lossy(&result.stderr));
        }
    }
}

#[test]
fn go_workspace_builds_every_use_module() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("workspace");
    write(&root, "go.work", "go 1.22\nuse (\n  ./api\n  \"./lib with spaces\"\n  ../shared\n)\n");
    for module in ["api", "lib with spaces", "../shared"] {
        write(&root.join(module), "go.mod", "module example.com/p\ngo 1.22\n");
    }
    // Cover native paths, Windows verbatim paths and non-normalized module paths.
    let canonical = std::fs::canonicalize(&root).unwrap();
    for root in [&root, &canonical, &canonical.join("..").join("workspace")] {
        for kind in [BuildKind::Build, BuildKind::Rebuild, BuildKind::Artifacts] {
            let p = plan(root, &BuildModel::default(), kind, None, None, None, &CancellationToken::new()).unwrap();
            assert_eq!(p.system, BuildSystem::Go);
            assert_eq!(p.steps.len(), 3);
            for (step, module) in p.steps.iter().zip(["api", "lib with spaces", "../shared"]) {
                assert_eq!(step.cwd, dunce::canonicalize(root.join(module)).unwrap());
                assert_eq!(step.env["GOWORK"], dunce::canonicalize(root.join("go.work")).unwrap().to_string_lossy());
                let expected =
                    if kind == BuildKind::Rebuild { vec!["build", "-a", "./..."] } else { vec!["build", "./..."] };
                assert_eq!(step.args, expected);
            }
        }
    }
    let member = plan(
        &root,
        &BuildModel::default(),
        BuildKind::Build,
        Some(&root.join("api/pkg/a.go")),
        None,
        None,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(member.steps.len(), 1);
    assert_eq!(member.steps[0].cwd, root.join("api"));
    assert_eq!(member.steps[0].args, ["build", "./pkg/..."]);
    write(&root, "go.work", "use ./missing\n");
    assert!(
        plan(&root, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new())
            .unwrap_err()
            .to_string()
            .contains("go.mod")
    );
    write(&root, "go.work", "go 1.22\n");
    assert!(
        plan(&root, &BuildModel::default(), BuildKind::Build, None, None, None, &CancellationToken::new()).is_err()
    );
}

#[test]
fn dotnet_ef_builds_the_startup_project_then_runs_without_building() {
    let dir = tempfile::tempdir().unwrap();
    let (data, app) = (dir.path().join("Data/Data.csproj"), dir.path().join("App/App.csproj"));
    for file in [&data, &app] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "<Project />").unwrap();
    }
    let args = ["migrations".to_owned(), "add".to_owned(), "Init".to_owned()];
    let plan = crate::compile::plans::dotnet::dotnet_ef_plan(&data, &app, "net10.0", "", true, &args).unwrap();
    assert_eq!(plan.title, "dotnet ef migrations add Data.csproj");
    let [build, ef] = &plan.steps[..] else { panic!("two steps") };
    assert_eq!(build.args, ["build", "App.csproj", "-nologo", "-clp:NoSummary", "--framework", "net10.0"]);
    assert_eq!(build.cwd, app.parent().unwrap());
    // The tool manifest is found from the migrations project's folder.
    assert_eq!(ef.cwd, data.parent().unwrap());
    let (data_arg, app_arg) = (data.to_string_lossy(), app.to_string_lossy());
    let expected = ["ef", "migrations", "add", "Init", "--project", &data_arg, "--startup-project", &app_arg];
    assert_eq!(ef.args[..8], expected);
    assert_eq!(ef.args[8..], ["--framework", "net10.0", "--no-build"]);
    assert!(
        !crate::compile::plans::dotnet::dotnet_ef_plan(&data, &app, "", "", true, &args).unwrap().steps[1]
            .args
            .contains(&"--framework".into())
    );
    // Both steps use the configuration: `--no-build` looks for that configuration's output.
    let release = crate::compile::plans::dotnet::dotnet_ef_plan(&data, &app, "", "Release", true, &args).unwrap();
    assert!(release.steps.iter().all(|s| s.args.windows(2).any(|w| w == ["--configuration", "Release"])));
    let unbuilt = crate::compile::plans::dotnet::dotnet_ef_plan(&data, &app, "", "", false, &args).unwrap();
    assert_eq!(unbuilt.steps.iter().map(|s| s.args[0].as_str()).collect::<Vec<_>>(), ["ef"]);
    assert!(
        crate::compile::plans::dotnet::dotnet_ef_plan(&dir.path().join("Gone.csproj"), &app, "", "", true, &args)
            .is_err()
    );
    assert!(
        crate::compile::plans::dotnet::dotnet_ef_plan(&data, &dir.path().join("App.sln"), "", "", true, &args).is_err()
    );
}
