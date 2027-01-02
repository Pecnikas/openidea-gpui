//! The schemes of Xcode containers.

use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XcodeScheme {
    pub name: String,
    /// The `.xcodeproj` or `.xcworkspace` the scheme belongs to.
    pub container: PathBuf,
    /// False for a scheme only found under `xcuserdata/` (not shared with the team), or one Xcode
    /// autocreates.
    pub shared: bool,
    pub launch_configuration: Option<String>,
    pub test_configuration: Option<String>,
    /// The `LaunchAction`'s enabled command-line arguments, each as Xcode stores it (one entry may
    /// hold several shell words).
    pub arguments: Vec<String>,
    /// The `LaunchAction`'s enabled environment variables.
    pub environment: Vec<(String, String)>,
    /// The targets the `TestAction` names and does not skip.
    pub testables: Vec<String>,
    /// The `.xctestplan` files the `TestAction` references.
    pub test_plans: Vec<PathBuf>,
    pub default_test_plan: Option<PathBuf>,
    /// The `TestAction` runs something: a test plan, or a testable that is not skipped.
    pub has_tests: bool,
}

/// The schemes of every `.xcodeproj` / `.xcworkspace` directly in `root`, sorted by container
/// and then by name. Unreadable or malformed scheme files are skipped.
pub fn schemes(root: &Path) -> Vec<XcodeScheme> {
    let Ok(entries) = fs::read_dir(root) else { return Vec::new() };
    let mut containers: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.extension().is_some_and(|ext| ext == "xcodeproj" || ext == "xcworkspace"))
        .collect();
    containers.sort();
    containers.iter().flat_map(|c| container_schemes(c)).collect()
}

/// The `.xcworkspace` in `root` that its projects are built through. CocoaPods, Tuist and
/// SwiftPM-workspace projects link their dependencies only in the workspace, which often has no
/// schemes of its own, so the projects' schemes are built through it too. Without a `Podfile`
/// only a workspace that is named after an `.xcodeproj` in `root`, or that references one
/// ([`references_project`]), counts: a leftover or unrelated workspace would lack the schemes.
/// With a `Podfile` it is the one `pod install` wrote: named after a project, else the first by
/// name.
pub fn root_workspace(root: &Path) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    let has_ext = |p: &Path, ext: &str| p.extension().is_some_and(|e| e == ext);
    let projects: Vec<&PathBuf> = dirs.iter().filter(|p| has_ext(p, "xcodeproj")).collect();
    let workspaces: Vec<&PathBuf> = dirs.iter().filter(|p| has_ext(p, "xcworkspace")).collect();
    let named = workspaces.iter().find(|w| projects.iter().any(|p| p.file_stem() == w.file_stem()));
    if root.join("Podfile").is_file() {
        return named.or(workspaces.first()).map(|w| (*w).clone());
    }
    let names: Vec<&str> = projects.iter().filter_map(|p| p.file_name()?.to_str()).collect();
    named.or_else(|| workspaces.iter().find(|w| references_project(w, &names))).map(|w| (*w).clone())
}

/// Whether the workspace's `contents.xcworkspacedata` has a `FileRef` to one of `projects` (bundle
/// names in the workspace's own folder), as `group:App.xcodeproj` or `container:App.xcodeproj`.
fn references_project(workspace: &Path, projects: &[&str]) -> bool {
    let Ok(data) = fs::read_to_string(workspace.join("contents.xcworkspacedata")) else { return false };
    data.split("location").skip(1).filter_map(|rest| rest.split('"').nth(1)).any(|location| {
        let path = location.strip_prefix("group:").or_else(|| location.strip_prefix("container:"));
        path.map(|p| p.trim_start_matches("./")).is_some_and(|p| projects.contains(&p))
    })
}

/// The `Pods/` folder of a CocoaPods project: its `Pods.xcodeproj` is generated, not the app.
pub fn is_pods_dir(dir: &Path) -> bool {
    dir.file_name().is_some_and(|n| n == "Pods") && dir.parent().is_some_and(|p| p.join("Podfile").is_file())
}

fn container_schemes(container: &Path) -> Vec<XcodeScheme> {
    let mut out: Vec<XcodeScheme> = Vec::new();
    let mut add = |dir: PathBuf, shared: bool| {
        let Ok(entries) = fs::read_dir(dir) else { return };
        let mut files: Vec<PathBuf> =
            entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "xcscheme")).collect();
        files.sort();
        for file in files {
            let Some(name) = file.file_stem().and_then(|s| s.to_str()) else { continue };
            // A shared scheme wins over a personal copy of the same name.
            if out.iter().any(|s| s.name == name) {
                continue;
            }
            let Some(xml) = fs::read_to_string(&file).ok() else { continue };
            if let Some(mut scheme) = parse_scheme(&xml, container) {
                scheme.name = name.to_owned();
                scheme.shared = shared;
                out.push(scheme);
            }
        }
    };
    add(container.join("xcshareddata/xcschemes"), true);
    if let Ok(users) = fs::read_dir(container.join("xcuserdata")) {
        let mut users: Vec<PathBuf> = users.flatten().map(|e| e.path()).collect();
        users.sort();
        for user in users {
            add(user.join("xcschemes"), false);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    if out.is_empty() && container.join("project.pbxproj").is_file() {
        out = autocreated_schemes(container);
    }
    out
}

/// The schemes Xcode autocreates for a project without `.xcscheme` files: one per target other
/// than a test bundle (which the app's scheme tests), named after it, as `xcodebuild -list` names
/// them. Read from `project.pbxproj` rather than asked of `xcodebuild -list`, which resolves the
/// project's Swift packages first: seconds online, and a hang behind an unreachable network.
/// They have no settings of their own: Xcode builds them with its defaults.
fn autocreated_schemes(project: &Path) -> Vec<XcodeScheme> {
    let Ok(pbxproj) = fs::read_to_string(project.join("project.pbxproj")) else { return Vec::new() };
    target_schemes(&pbxproj)
        .into_iter()
        .map(|name| XcodeScheme { name, container: project.to_owned(), ..Default::default() })
        .collect()
}

/// The names of the non-test targets in a `project.pbxproj` as Xcode, XcodeGen, Tuist and
/// CocoaPods write it: an object per target in the `PBX…Target` sections, one key per line.
/// Sorted, as `xcodebuild -list` sorts schemes.
fn target_schemes(pbxproj: &str) -> Vec<String> {
    let unquote = |v: &str| {
        let v = v.trim().trim_end_matches(';').trim();
        v.strip_prefix('"').and_then(|v| v.strip_suffix('"')).map_or_else(|| v.to_owned(), |v| v.replace("\\\"", "\""))
    };
    let mut names = Vec::new();
    let (mut in_section, mut in_list) = (false, false);
    let (mut name, mut is_test) = (None, false);
    for line in pbxproj.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix("/* Begin ") {
            in_section =
                ["PBXNativeTarget ", "PBXAggregateTarget ", "PBXLegacyTarget "].iter().any(|t| section.starts_with(t));
        } else if line.starts_with("/* End ") {
            in_section = false;
        } else if !in_section {
        } else if in_list {
            in_list = line != ");";
        } else if line.ends_with("= (") {
            in_list = true;
        } else if line == "};" {
            names.extend(name.take().filter(|_| !is_test));
            is_test = false;
        } else if let Some(value) = line.strip_prefix("name = ") {
            name = Some(unquote(value));
        } else if let Some(value) = line.strip_prefix("productType = ") {
            is_test = [".unit-test", ".ui-testing"].iter().any(|t| unquote(value).ends_with(t));
        }
    }
    names.sort();
    names.dedup();
    names
}

/// Parses one `.xcscheme` file. `name` and `shared` are left for the caller, which knows the file.
pub fn parse_scheme(xml: &str, container: &Path) -> Option<XcodeScheme> {
    let mut scheme = XcodeScheme { container: container.to_owned(), ..Default::default() };
    let mut reader = Reader::from_str(xml);
    let mut stack: Vec<String> = Vec::new();
    let mut seen_root = false;
    let mut in_testable = false;
    loop {
        let event = reader.read_event().ok()?;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let name = tag.local_name().as_ref().to_owned();
                if stack.is_empty() {
                    if seen_root || name != "Scheme" {
                        return None;
                    }
                    seen_root = true;
                }
                let attr = |key: &str| -> Option<String> {
                    tag.attributes()
                        .flatten()
                        .find(|a| a.key.as_ref() == key)
                        .and_then(|a| a.normalized_value(XmlVersion::Implicit1_0).ok().map(|v| v.into_owned()))
                };
                let enabled = || attr("isEnabled").as_deref() == Some("YES");
                let action = stack.get(1).map(String::as_str);
                match (action, name.as_str()) {
                    (None, "LaunchAction") => scheme.launch_configuration = attr("buildConfiguration"),
                    (None, "TestAction") => scheme.test_configuration = attr("buildConfiguration"),
                    (Some("LaunchAction"), "CommandLineArgument") if enabled() => {
                        scheme.arguments.extend(attr("argument"));
                    }
                    (Some("LaunchAction"), "EnvironmentVariable") if enabled() => {
                        if let Some(key) = attr("key") {
                            scheme.environment.push((key, attr("value").unwrap_or_default()));
                        }
                    }
                    (Some("TestAction"), "TestableReference") => {
                        in_testable = attr("skipped").as_deref() != Some("YES");
                        scheme.has_tests |= in_testable;
                    }
                    (Some("TestAction"), "BuildableReference")
                        if in_testable && stack.last().is_some_and(|open| open == "TestableReference") =>
                    {
                        scheme.testables.extend(attr("BlueprintName"));
                    }
                    (Some("TestAction"), "TestPlanReference") => {
                        scheme.has_tests = true;
                        if let Some(plan) = attr("reference").map(|r| resolve(&r, container)) {
                            if attr("default").as_deref() == Some("YES") {
                                scheme.default_test_plan = Some(plan.clone());
                            }
                            scheme.test_plans.push(plan);
                        }
                    }
                    _ => {}
                }
                if !empty {
                    stack.push(name);
                }
            }
            Event::End(_) => {
                stack.pop()?;
            }
            Event::Eof => return (seen_root && stack.is_empty()).then_some(scheme),
            _ => {}
        }
    }
}

/// Resolves a scheme file reference such as `container:Tests/All.xctestplan`, which is relative
/// to the folder holding the `.xcodeproj` / `.xcworkspace`.
fn resolve(reference: &str, container: &Path) -> PathBuf {
    match reference.split_once(':') {
        Some(("absolute", path)) => PathBuf::from(path),
        Some((_, path)) => container.parent().unwrap_or(container).join(path),
        None => container.parent().unwrap_or(container).join(reference),
    }
}
