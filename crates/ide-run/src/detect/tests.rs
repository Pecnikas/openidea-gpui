
use super::*;
use crate::detect::game_engines::unreal_configs;
use crate::detect::node::detect_node;
use crate::detect::python::{uses_pytest, uses_unittest};
#[cfg(unix)]
use crate::detect::ruby::{detect_ruby, rake_files};
use std::fs;
use std::path::Path;

fn node_ids(files: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let mut out = Vec::new();
    detect_node(dir.path(), &Search::new(&|_| false, &[]), &mut out);
    out.into_iter().map(|c| (c.id, c.cwd.map(|d| d.0.to_string_lossy().into_owned()))).collect()
}

#[test]
fn a_member_whose_id_is_taken_by_a_root_script_is_named_by_its_folder() {
    let ids = node_ids(&[
        ("package.json", r#"{"workspaces": ["apps/*"], "scripts": {"web:build": "x"}}"#),
        ("apps/web/package.json", r#"{"name": "web", "scripts": {"build": "x", "lint": "x"}}"#),
    ]);
    let ids: Vec<&str> = ids.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["npm:web:build", "npm:apps/web:build", "npm:web:lint"]);
}

#[test]
fn members_with_the_same_package_name_keep_both_scripts() {
    let ids = node_ids(&[
        ("package.json", r#"{"workspaces": ["apps/*", "libs/*"]}"#),
        ("apps/a/package.json", r#"{"name": "same", "scripts": {"build": "x"}}"#),
        ("libs/b/package.json", r#"{"name": "same", "scripts": {"build": "x"}}"#),
    ]);
    let ids: Vec<&str> = ids.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["npm:same:build", "npm:libs/b:build"]);
}

#[cfg(unix)]
#[test]
fn rake_discovery_skips_links_and_non_regular_entries() {
    use std::os::unix::{fs::symlink, net::UnixListener};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    let tasks = root.join("lib/tasks");
    let shared = dir.path().join("other");
    fs::create_dir_all(tasks.join("nested")).unwrap();
    fs::create_dir_all(shared.join("tasks")).unwrap();
    fs::write(shared.join("foreign.rake"), "task :foreign").unwrap();
    fs::write(shared.join("tasks/another.rake"), "task :another").unwrap();
    let local = tasks.join("nested/local.rake");
    fs::write(&local, "task :local").unwrap();
    symlink(&shared, root.join("rakelib")).unwrap();
    symlink(&shared, tasks.join("shared")).unwrap();
    symlink(shared.join("foreign.rake"), tasks.join("link.rake")).unwrap();
    let _socket = UnixListener::bind(tasks.join("socket.rake")).unwrap();
    assert_eq!(rake_files(&root), [local]);
    fs::rename(root.join("lib"), root.join("old")).unwrap();
    symlink(&shared, root.join("lib")).unwrap();
    assert!(rake_files(&root).is_empty());
    symlink(shared.join("foreign.rake"), root.join("Rakefile")).unwrap();
    let mut configs = Vec::new();
    detect_ruby(&root, &mut configs);
    assert!(configs.iter().all(|c| c.kind != "rake"));
}

#[test]
fn every_unreal_project_offers_the_editor_the_game_and_a_dedicated_server() {
    let configs = unreal_configs(Path::new("/p/Game.uproject"), "UE/UnrealEditor.exe");
    let listed: Vec<(&str, &str)> = configs.iter().map(|c| (c.id.as_str(), c.name.as_str())).collect();
    assert_eq!(
        listed,
        [("unreal:editor", "Unreal Editor"), ("unreal:game", "Unreal Game"), ("unreal:server", "Unreal Server"),]
    );
    assert_eq!(configs[0].args, ["/p/Game.uproject"]);
    assert_eq!(configs[1].args, ["/p/Game.uproject", "-game"]);
    assert_eq!(configs[2].args, ["/p/Game.uproject", "-server"]);
    assert!(configs.iter().all(|c| c.command == "UE/UnrealEditor.exe" && c.cwd.is_none()));
    assert!(configs.iter().all(|c| c.debug_adapter.as_deref() == Some("lldb-dap") && c.kind == "unreal"));
}

#[test]
fn dependency_and_build_folders_contribute_no_configurations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let scheme = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/xcode/App.xcodeproj/xcshareddata/xcschemes/App.xcscheme"),
    )
    .unwrap();
    let package = "// swift-tools-version:5.9\nimport PackageDescription\nlet package = Package(\n    name: \"Tool\",\n    products: [.executable(name: \"tool\", targets: [\"Tool\"])],\n    targets: [.executableTarget(name: \"Tool\")]\n)\n";
    write("App.xcodeproj/xcshareddata/xcschemes/App.xcscheme", &scheme);
    write("Packages/Tool/Package.swift", package);
    write("SourcePackages/checkouts/lib/Rakefile", "task :build do\nend\n");
    write("SourcePackages/checkouts/lib/Package.swift", package);
    write("Pods/Pods.xcodeproj/xcshareddata/xcschemes/Pod.xcscheme", &scheme);
    write("Carthage/Checkouts/lib/Makefile", "all:\n\ttrue\n");
    write("DerivedData/App/SourcePackages/checkouts/lib/Package.swift", package);
    let mut ids: Vec<_> = detect(root).into_iter().map(|c| c.id).collect();
    ids.sort();
    assert_eq!(ids, ["swiftpm:run:tool:Packages/Tool", "xcode:run:App.xcodeproj:App", "xcode:test:App.xcodeproj:App"]);
}

#[test]
fn a_flutter_app_hides_the_detected_gradle_just_and_make_configurations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write("pubspec.yaml", "dependencies:\n  flutter:\n    sdk: flutter\n");
    write("lib/main.dart", "void main() {}\n");
    write("android/settings.gradle", "include ':app'\n");
    write("android/build.gradle", "// android\n");
    write("justfile", "build:\n\ttrue\n");
    write("Makefile", "all:\n\ttrue\n");
    write(
        "linux/CMakeLists.txt",
        "cmake_minimum_required(VERSION 3.10)\nproject(runner LANGUAGES CXX)\nadd_executable(app main.cc)\n",
    );
    let detected: Vec<_> = detect(root);
    assert!(detected.iter().any(|c| c.kind.starts_with("cmake")));
    assert!(detected.iter().any(|c| c.kind == "gradle"));
    assert!(detected.iter().any(|c| c.kind == "just"));
    assert!(detected.iter().any(|c| c.kind == "make"));
    let listed: Vec<_> =
        detected.iter().filter(|c| !hides_detected_kind(root, &c.kind)).map(|c| c.id.as_str()).collect();
    assert_eq!(listed, ["flutter:run"]);
}

#[test]
fn other_projects_keep_their_gradle_just_and_make_configurations() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Makefile"), "all:\n\ttrue\n").unwrap();
    assert!(!hides_detected_kind(dir.path(), "make"));
    // A Dart package has no `lib/main.dart` entry point, so it is not a Flutter app.
    fs::write(dir.path().join("pubspec.yaml"), "dependencies:\n  flutter:\n    sdk: flutter\n").unwrap();
    assert!(!hides_detected_kind(dir.path(), "make"));
}

fn write_file(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn unittest_detection_ignores_more_than_fifty_non_test_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_file(root, "pyproject.toml", "[project]\nname = \"x\"\n");
    write_file(root, "tests/__pycache__/test_cached.cpython-312.pyc", "");
    write_file(root, "tests/conftest.py", "");
    for i in 0..60 {
        write_file(root, &format!("tests/fixture_{i:02}.txt"), "");
        write_file(root, &format!("tests/helper_{i:02}.py"), "");
    }
    write_file(root, "tests/test_app.py", "import unittest\n\nclass T(unittest.TestCase):\n    pass\n");
    assert!(uses_unittest(root));
    assert!(!uses_pytest(root));
    let ids: Vec<_> = detect(root).into_iter().map(|c| c.id).collect();
    assert_eq!(ids, vec!["unittest".to_owned()]);
}

#[test]
fn a_pytest_import_wins_over_unittest_after_many_non_test_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_file(root, "pyproject.toml", "[project]\nname = \"x\"\n");
    write_file(root, "tests/conftest.py", "");
    for i in 0..60 {
        write_file(root, &format!("tests/fixture_{i:02}.txt"), "");
    }
    write_file(root, "tests/test_a.py", "import unittest\n");
    write_file(root, "tests/test_b.py", "import pytest\n");
    assert!(!uses_unittest(root));
    let ids: Vec<_> = detect(root).into_iter().map(|c| c.id).collect();
    assert_eq!(ids, vec!["pytest".to_owned()]);
}

#[test]
fn runner_environments_detect_pytest_from_declared_dependencies() {
    const POETRY: &str = "[tool.poetry]\nname = \"x\"\n[tool.poetry.group.dev.dependencies]\npytest = \"^8\"\n";
    const PDM: &str = "[tool.pdm]\nname = \"x\"\n[tool.pdm.dev-dependencies]\ndev = [\"pytest\"]\n";
    for (runner, lock, pyproject) in [
        ("uv", "uv.lock", "[project]\nname = \"x\"\ndependencies = [\"pytest\"]\n"),
        ("poetry", "poetry.lock", POETRY),
        ("pdm", "pdm.lock", PDM),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file(root, "pyproject.toml", pyproject);
        write_file(root, lock, "");
        let configs = detect(root);
        let pytest = configs.iter().find(|c| c.id == "pytest").expect("pytest config");
        assert_eq!(pytest.command.as_str(), runner);
        assert_eq!(pytest.args.iter().map(String::as_str).collect::<Vec<_>>(), ["run", "pytest"]);
        assert!(pytest.is_test);
    }
}

#[test]
fn a_runner_environment_with_unittest_tests_stays_unittest() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_file(root, "pyproject.toml", "[project]\nname = \"x\"\n");
    write_file(root, "uv.lock", "");
    write_file(root, "tests/test_x.py", "import unittest\n");
    let ids: Vec<_> = detect(root).into_iter().map(|c| c.id).collect();
    assert_eq!(ids, vec!["unittest".to_owned()]);
}
