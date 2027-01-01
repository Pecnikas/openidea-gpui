//! .NET steps: build, publish, format, EF and T4.

use crate::compile::output::parse::Format;
use crate::compile::{BuildKind, BuildPlan, BuildStep, BuildSystem};
use ide_core::{IdeError, IdeResult};
use std::path::{Path, PathBuf};

/// The solution (`.sln` / `.slnx`) or project (`.csproj` / `.fsproj` / `.vbproj`) file `dir`
/// builds: a solution first, then a project; the first by name when there are several.
pub(in crate::compile) fn dotnet_target(dir: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    files.sort();
    let ext = |p: &Path| p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let solution = files.iter().find(|p| matches!(ext(p).as_str(), "sln" | "slnx") && !is_native_solution(p));
    solution.or_else(|| files.iter().find(|p| matches!(ext(p).as_str(), "csproj" | "fsproj" | "vbproj"))).cloned()
}

/// Whether a solution lists native C++ projects only, as CMake's Visual Studio generator writes; the `dotnet` CLI
/// can't build those. One without projects stays: a new solution is empty until a project is added.
fn is_native_solution(file: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(file) else { return false };
    let mut projects = text
        .split('"')
        .filter_map(|part| part.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .filter(|ext| ext.ends_with("proj") && ext.chars().all(|c| c.is_ascii_alphanumeric()))
        .peekable();
    projects.peek().is_some() && projects.all(|ext| ext == "vcxproj" || ext == "vcproj")
}

/// Whether the `dotnet` CLI can drive `file`: solutions and projects without legacy .NET
/// Framework markers. A non-SDK-style project (`<Project xmlns="…msbuild/2003">`, like the New
/// Project templates check, or one declaring `TargetFrameworkVersion`) targets the full .NET
/// Framework, whose MSBuild the CLI cannot run — its build dies in `GenerateResource` (MSB4216).
fn builds_with_dotnet(file: &Path) -> bool {
    let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if matches!(ext.as_str(), "sln" | "slnx") {
        return true;
    }
    let Ok(src) = std::fs::read_to_string(file) else { return true };
    let Ok(doc) = roxmltree::Document::parse(&src) else { return true };
    let root = doc.root_element();
    if !root.tag_name().name().eq_ignore_ascii_case("Project") || root.has_attribute("Sdk") {
        return true;
    }
    let legacy_namespace =
        root.namespaces().any(|ns| ns.uri() == "http://schemas.microsoft.com/developer/msbuild/2003");
    // Matches the New Project templates' SDK-style check.
    !legacy_namespace && !src.to_ascii_lowercase().contains("<targetframeworkversion")
}

/// The actionable error for a legacy .NET Framework project, which the `dotnet` CLI cannot build.
fn dotnet_framework_error(file: &Path) -> IdeError {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    IdeError::invalid(format!(
        "{name} is a legacy .NET Framework project and the dotnet CLI can only build SDK-style projects; \
         build it with the full .NET Framework MSBuild from Visual Studio or the Build Tools, or convert it to an SDK-style project"
    ))
}

/// `dotnet build` of `file` when it is a solution or project in `dir` (a run configuration's
/// project), else of the directory's solution or project; Rebuild skips incremental builds,
/// Build Artifacts publishes. The summary that repeats every message is left out.
pub(in crate::compile) fn dotnet_steps(dir: &Path, kind: BuildKind, file: Option<&Path>) -> IdeResult<Vec<BuildStep>> {
    let given = file.filter(|f| {
        f.parent() == Some(dir)
            && f.is_file()
            && f.extension().is_some_and(|e| {
                matches!(
                    e.to_string_lossy().to_ascii_lowercase().as_str(),
                    "sln" | "slnx" | "csproj" | "fsproj" | "vbproj"
                )
            })
    });
    let target = given
        .map(Path::to_path_buf)
        .or_else(|| dotnet_target(dir))
        .ok_or_else(|| IdeError::not_found("no .NET solution or project found"))?;
    if !builds_with_dotnet(&target) {
        return Err(dotnet_framework_error(&target));
    }
    let target = target.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let verb = if kind == BuildKind::Artifacts { "publish" } else { "build" };
    let mut step = BuildStep::new("dotnet", &[verb, &target, "-nologo", "-clp:NoSummary"], dir, Format::Msbuild);
    if kind == BuildKind::Rebuild {
        step.args.push("--no-incremental".into());
    }
    // The classic console logger prints the canonical `file(line,col): error` lines; the
    // terminal logger (.NET 8+) only appears on a terminal, but rules it out for older SDKs too.
    step.env.insert("MSBUILDTERMINALLOGGER".into(), "off".into());
    Ok(vec![step])
}

/// `dotnet publish` of one project file with the publish dialog's `options` (`-p:PublishProfile=…`,
/// or `--configuration` / `--runtime` / `--output`).
pub fn dotnet_publish_plan(file: &Path, options: &[String]) -> IdeResult<BuildPlan> {
    dotnet_project_plan(file, "publish", options)
}

/// `dotnet build` of one project file: what its run configuration starts.
pub fn dotnet_build_plan(file: &Path, options: &[String]) -> IdeResult<BuildPlan> {
    dotnet_project_plan(file, "build", options)
}

/// `dotnet ef <args>` on the migrations in `project`, run by `startup`. The startup project is built
/// first (unless `build` is off): `dotnet ef` only says "Build failed", while `dotnet build` reports where.
/// `framework` and `configuration` apply to both; empty ones are left to the project.
pub fn dotnet_ef_plan(
    project: &Path,
    startup: &Path,
    framework: &str,
    configuration: &str,
    build: bool,
    args: &[String],
) -> IdeResult<BuildPlan> {
    let options: Vec<String> = [("--framework", framework), ("--configuration", configuration)]
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .flat_map(|(flag, value)| [(*flag).to_owned(), (*value).to_owned()])
        .collect();
    let mut plan = dotnet_project_plan(startup, "build", &options)?;
    if !build {
        plan.steps.clear();
    }
    // Validates the migrations project too.
    let dir = dotnet_project_plan(project, "ef", &[])?.steps.remove(0).cwd;
    let mut step = BuildStep::new("dotnet", &["ef"], &dir, Format::Msbuild);
    step.args.extend_from_slice(args);
    step.args.extend(["--project".into(), project.to_string_lossy().into_owned()]);
    step.args.extend(["--startup-project".into(), startup.to_string_lossy().into_owned()]);
    step.args.extend(options);
    step.args.push("--no-build".into());
    let command = args.iter().take(2).map(String::as_str).collect::<Vec<_>>().join(" ");
    let name = project.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    plan.title = format!("dotnet ef {command} {name}");
    plan.steps.push(step);
    Ok(plan)
}

/// `t4 <template>`: `dotnet-t4` (the program, found by the host) renders a `.tt` template next to
/// itself, to the file its `output` directive names (`.txt` without one).
pub fn t4_plan(program: &Path, template: &Path) -> IdeResult<BuildPlan> {
    let ext = template.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let (Some(dir), Some(name), true) = (template.parent(), template.file_name(), ext == "tt") else {
        return Err(IdeError::invalid("T4 runs a .tt template"));
    };
    if !template.is_file() {
        return Err(IdeError::not_found(format!("{} does not exist", template.display())));
    }
    let name = name.to_string_lossy();
    let step = BuildStep::new(program.to_string_lossy(), &[&name], dir, Format::T4);
    Ok(BuildPlan { system: BuildSystem::Dotnet, title: format!("t4 {name}"), steps: vec![step] })
}

fn dotnet_project_plan(file: &Path, verb: &str, options: &[String]) -> IdeResult<BuildPlan> {
    let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let (Some(dir), Some(name), true) =
        (file.parent(), file.file_name(), matches!(ext.as_str(), "csproj" | "fsproj" | "vbproj"))
    else {
        return Err(IdeError::invalid(format!("dotnet {verb} needs a C#, F# or VB project")));
    };
    if !file.is_file() {
        return Err(IdeError::not_found(format!("{} does not exist", file.display())));
    }
    let name = name.to_string_lossy();
    let mut step = BuildStep::new("dotnet", &[verb, &name, "-nologo", "-clp:NoSummary"], dir, Format::Msbuild);
    step.args.extend_from_slice(options);
    step.env.insert("MSBUILDTERMINALLOGGER".into(), "off".into());
    Ok(BuildPlan { system: BuildSystem::Dotnet, title: format!("dotnet {verb} {name}"), steps: vec![step] })
}

/// `dotnet format` of a solution or C# / VB project file; `verify` only reports what it would
/// change and fails when there is anything.
pub fn dotnet_format_plan(file: &Path, verify: bool) -> IdeResult<BuildPlan> {
    let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let (Some(dir), Some(name), true) =
        (file.parent(), file.file_name(), matches!(ext.as_str(), "sln" | "slnx" | "csproj" | "vbproj"))
    else {
        return Err(IdeError::invalid("dotnet format needs a solution or a C# / VB project"));
    };
    if !file.is_file() {
        return Err(IdeError::not_found(format!("{} does not exist", file.display())));
    }
    let name = name.to_string_lossy();
    // Verbose output names the files it changed; verifying changes none.
    let options: &[&str] = if verify { &["--verify-no-changes"] } else { &["--verbosity", "normal"] };
    let mut step = BuildStep::new("dotnet", &["format", &name], dir, Format::Msbuild);
    step.args.extend(options.iter().map(|o| (*o).to_owned()));
    step.env.insert("MSBUILDTERMINALLOGGER".into(), "off".into());
    Ok(BuildPlan { system: BuildSystem::Dotnet, title: format!("dotnet format {name}"), steps: vec![step] })
}
