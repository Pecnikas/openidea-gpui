//! Which test target of an Xcode project a source file belongs to, and the `xcodebuild test` that runs tests of it.

use super::schemes::{XcodeScheme, is_pods_dir, root_workspace, schemes};
use crate::RunConfig;
use ide_core::ipc_path::to_ipc;
use ide_language::apple::pbxproj::{self, TestBundle};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

/// A test target that compiles a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestTarget {
    /// The folder of the `.xcodeproj`.
    pub dir: PathBuf,
    pub project: PathBuf,
    pub name: String,
    pub bundle: TestBundle,
    /// A pattern for `pgrep -f` that finds the process its tests run in; `None` when the project does not say which app
    /// that is.
    pub process: Option<String>,
}

/// `name` in an extended regular expression, where a backslash before any other character has no meaning.
fn escaped(name: &str) -> String {
    let special = |c: char| r"\.^$|()[]{}*+?".contains(c);
    name.chars().flat_map(|c| special(c).then_some('\\').into_iter().chain([c])).collect()
}

/// Starts with `[/]`, so that the pattern does not match the command line it is written in.
fn process_of(target: &pbxproj::Target) -> Option<String> {
    let product = target.product.as_deref().unwrap_or(&target.name);
    // The executable of an app has its name, at the top of the bundle on iOS and in `Contents/MacOS` on the Mac.
    let app = |name: &str| {
        let name = escaped(name);
        format!(r"[/]{name}\.app/(Contents/MacOS/)?{name}( |$)")
    };
    let known = |name: &str| !name.is_empty() && !name.contains("$(");
    match (target.tests?, &target.test_host) {
        (TestBundle::Ui, _) => known(product).then(|| app(&format!("{product}-Runner"))),
        (TestBundle::Unit, Some(host)) => host.rsplit('/').next().filter(|name| known(name)).map(app),
        (TestBundle::Unit, None) => known(product).then(|| format!(r"[/]xctest .*[/]{}\.xctest", escaped(product))),
    }
}

/// The project files read before, by path, with the time and size they had.
type Known = HashMap<PathBuf, ((SystemTime, u64), Arc<pbxproj::Project>)>;

/// `project.pbxproj` of `project`, read again once it changed: all the icons of a file ask at once.
fn read(project: &Path) -> Option<Arc<pbxproj::Project>> {
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Default::default);
    let path = project.join("project.pbxproj");
    let meta = std::fs::metadata(&path).ok()?;
    let stamp = (meta.modified().ok()?, meta.len());
    let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, found)) = known().get(&path)
        && *at == stamp
    {
        return Some(found.clone());
    }
    let found = Arc::new(pbxproj::parse(&std::fs::read_to_string(&path).ok()?));
    known().insert(path, (stamp, found.clone()));
    Some(found)
}

/// The test target of the nearest Xcode project above `file`, up to `root`, that compiles it.
pub fn test_target_of(file: &Path, root: &Path) -> Option<TestTarget> {
    for dir in file.ancestors().skip(1).take_while(|d| d.starts_with(root)) {
        if is_pods_dir(dir) {
            return None;
        }
        let rel = to_ipc(file.strip_prefix(dir).ok()?);
        let mut projects: Vec<PathBuf> = ide_core::project_roots::children(dir);
        projects.retain(|p| p.extension().is_some_and(|e| e == "xcodeproj"));
        for project in projects {
            let Some(found) = read(&project) else { continue };
            let target = found.targets.iter().find_map(|t| Some((t, t.tests.filter(|_| t.has(&rel))?)));
            if let Some((target, bundle)) = target {
                return Some(TestTarget {
                    dir: dir.to_path_buf(),
                    project,
                    name: target.name.clone(),
                    bundle,
                    process: process_of(target),
                });
            }
        }
    }
    None
}

/// The targets that a test plan runs; `None` when it cannot be read.
pub fn plan_targets(plan: &Path) -> Option<Vec<String>> {
    let plan: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(plan).ok()?).ok()?;
    let targets = plan["testTargets"].as_array()?.iter().filter(|t| t["enabled"] != false);
    Some(targets.filter_map(|t| t["target"]["name"].as_str().map(str::to_owned)).collect())
}

/// Whether a scheme tests the target, and the test plan to name for it: none for the scheme's default one.
fn tests(scheme: &XcodeScheme, target: &str) -> Option<Option<String>> {
    if scheme.testables.iter().any(|t| t == target) {
        return Some(None);
    }
    let has = |plan: &PathBuf| plan_targets(plan).is_some_and(|all| all.iter().any(|t| t == target));
    if scheme.default_test_plan.as_ref().is_some_and(has) {
        return Some(None);
    }
    let plan = scheme.test_plans.iter().find(|p| has(p))?;
    Some(Some(plan.file_stem()?.to_string_lossy().into_owned()))
}

/// `AppTests`, `AppUITests` → `App`.
fn tested(target: &str) -> &str {
    let name = target.strip_suffix("Tests").unwrap_or(target);
    name.strip_suffix("UI").or_else(|| name.strip_suffix("Unit")).unwrap_or(name)
}

/// Runs the tests and suites `paths` (`[Cart, testTotal]`; an empty one is the whole target) of `target`, with the
/// scheme that tests it, as `name`. `None` when no scheme does. Debug attaches to the process of the tests.
pub fn test_config(target: &TestTarget, paths: &[Vec<String>], name: &str) -> Option<RunConfig> {
    let all = schemes(&target.dir);
    let listed = all.iter().filter_map(|s| Some((s, tests(s, &target.name)?)));
    let own = tested(&target.name);
    let (scheme, plan) = listed.min_by_key(|(s, plan)| (s.name != own, plan.is_some(), !s.shared)).or_else(|| {
        // Xcode makes the schemes of a project without any, and tests its test targets with the app's one.
        let made = all.iter().filter(|s| !s.shared && !s.has_tests);
        made.min_by_key(|s| s.name != own).map(|s| (s, None))
    })?;
    let workspace = root_workspace(&target.dir);
    let (flag, container) = match &workspace {
        Some(workspace) => ("-workspace", workspace),
        None => ("-project", &target.project),
    };
    let container = container.file_name()?.to_string_lossy().into_owned();
    let only = |path: &Vec<String>| {
        let parts: Vec<&str> = std::iter::once(&target.name).chain(path).map(String::as_str).collect();
        parts.join("/")
    };
    let only: Vec<String> = paths.iter().map(only).collect();
    let mut extras = crate::RunExtras::default();
    if let Some(process) = &target.process {
        extras.params.insert(super::TEST_PROCESS_PARAM.into(), process.clone());
    }
    let mut args = vec!["test".to_owned(), flag.to_owned(), container, "-scheme".to_owned(), scheme.name.clone()];
    if let Some(plan) = plan {
        args.extend(["-testPlan".to_owned(), plan]);
    }
    args.extend(only.iter().map(|only| format!("-only-testing:{only}")));
    Some(RunConfig {
        id: format!("xcode:gutter:{}:{name}", only.first()?),
        name: name.to_owned(),
        kind: "xcode-test".into(),
        command: "xcodebuild".into(),
        args,
        cwd: Some(target.dir.clone().into()),
        env: Default::default(),
        detected: false,
        is_test: true,
        debug_adapter: target.process.as_ref().map(|_| "lldb-dap".to_owned()),
        allow_parallel: false,
        extras,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: &str = r#"{ objects = {
        P = { isa = PBXProject; mainGroup = G; targets = (A, T, U); };
        G = { isa = PBXGroup; children = (S1, S2); sourceTree = "<group>"; };
        S1 = { isa = PBXFileSystemSynchronizedRootGroup; path = ShopTests; sourceTree = "<group>"; };
        S2 = { isa = PBXFileSystemSynchronizedRootGroup; path = ShopUITests; sourceTree = "<group>"; };
/* Begin PBXNativeTarget section */
        A = {
            isa = PBXNativeTarget;
            name = Shop;
            productType = "com.apple.product-type.application";
        };
/* End PBXNativeTarget section */
        T = { isa = PBXNativeTarget; name = ShopTests; fileSystemSynchronizedGroups = (S1); productType = "com.apple.product-type.bundle.unit-test"; };
        U = { isa = PBXNativeTarget; name = ShopUITests; fileSystemSynchronizedGroups = (S2); productType = "com.apple.product-type.bundle.ui-testing"; };
    }; rootObject = P; }"#;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn scheme(tests: &str) -> String {
        format!("<Scheme><TestAction buildConfiguration=\"Debug\">{tests}</TestAction></Scheme>")
    }

    fn args(root: &Path, file: &str, path: &[&str]) -> Option<String> {
        let path: Vec<String> = path.iter().map(|p| (*p).to_owned()).collect();
        test_config(&test_target_of(&root.join(file), root)?, &[path], "x").map(|c| c.args.join(" "))
    }

    #[test]
    fn a_test_runs_with_the_scheme_and_the_plan_that_have_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "ios/Shop.xcodeproj/project.pbxproj", PROJECT);
        let found = test_target_of(&root.join("ios/ShopUITests/Login/LoginTests.swift"), root).unwrap();
        assert_eq!((found.name.as_str(), found.bundle, found.dir), ("ShopUITests", TestBundle::Ui, root.join("ios")));
        assert_eq!(
            found.process.as_deref(),
            Some(r"[/]ShopUITests-Runner\.app/(Contents/MacOS/)?ShopUITests-Runner( |$)")
        );
        assert_eq!(test_target_of(&root.join("ios/Shop/Cart.swift"), root), None);
        assert_eq!(
            args(root, "ios/ShopTests/CartTests.swift", &["CartTests", "testTotal"]).unwrap(),
            "test -project Shop.xcodeproj -scheme Shop -only-testing:ShopTests/CartTests/testTotal",
            "a scheme Xcode makes itself"
        );

        let schemes = "ios/Shop.xcodeproj/xcshareddata/xcschemes";
        let reference = r#"<Testables><TestableReference skipped="NO"><BuildableReference BlueprintName="ShopTests"/></TestableReference></Testables>"#;
        write(root, &format!("{schemes}/Alpha.xcscheme"), &scheme(reference));
        let plans = r#"<TestPlans><TestPlanReference reference="container:Unit.xctestplan" default="YES"/><TestPlanReference reference="container:UI.xctestplan"/></TestPlans>"#;
        write(root, &format!("{schemes}/Shop.xcscheme"), &scheme(plans));
        let plan = |target: &str| format!(r#"{{"testTargets":[{{"target":{{"name":"{target}"}}}}],"version":1}}"#);
        write(root, "ios/Unit.xctestplan", &plan("ShopTests"));
        write(root, "ios/UI.xctestplan", &plan("ShopUITests"));
        assert_eq!(
            args(root, "ios/ShopTests/CartTests.swift", &["CartTests"]).unwrap(),
            "test -project Shop.xcodeproj -scheme Shop -only-testing:ShopTests/CartTests"
        );
        assert_eq!(
            args(root, "ios/ShopUITests/LoginTests.swift", &[]).unwrap(),
            "test -project Shop.xcodeproj -scheme Shop -testPlan UI -only-testing:ShopUITests"
        );
        write(root, "ios/UI.xctestplan", r#"{"testTargets":[{"enabled":false,"target":{"name":"ShopUITests"}}]}"#);
        assert_eq!(args(root, "ios/ShopUITests/LoginTests.swift", &[]), None, "no scheme tests it");
    }
}
