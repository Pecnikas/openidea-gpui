//! Meson projects, as CLion's Meson support: `meson setup build` on the first open, then one
//! Build configuration per target and one Meson Application per executable, from the files
//! `meson introspect` reads (`build/meson-info/intro-targets.json`), and `meson test`.

use super::cmake::NEEDS_CONFIGURE;
use super::{ConfigExt, config};
use crate::{BeforeLaunchTask, RunConfig};
use serde_json::Value;
use std::path::Path;

/// The build directory, relative to the project.
pub const BUILD_DIR: &str = "build";

/// The run configuration kind of a Meson executable.
pub const APPLICATION: &str = "meson-application";

/// Whether `dir` holds a Meson project: its top `meson.build` declares it (`project(…)`); the
/// `meson.build` of a `subdir()` does not.
pub(crate) fn is_project(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("meson.build")).is_ok_and(|text| {
        text.lines()
            .any(|line| line.trim_start().strip_prefix("project").is_some_and(|r| r.trim_start().starts_with('(')))
    })
}

fn introspection(root: &Path, name: &str) -> Option<Vec<Value>> {
    let text = std::fs::read_to_string(root.join(BUILD_DIR).join("meson-info").join(name)).ok()?;
    serde_json::from_str(&text).ok()
}

fn before(config: &mut RunConfig, id: &str) {
    config.extras.before_launch.push(BeforeLaunchTask {
        kind: "build".into(),
        target: id.into(),
        ..Default::default()
    });
}

/// Whether `meson setup build` may run on its own: `build/` is missing, empty or Meson's already, not another
/// build system's (a CMake `build/`).
fn may_set_up(root: &Path) -> bool {
    let dir = root.join(BUILD_DIR);
    match std::fs::read_dir(&dir) {
        Ok(mut entries) => entries.next().is_none() || dir.join("meson-private").is_dir(),
        Err(_) => true,
    }
}

pub(super) fn detect(root: &Path, out: &mut Vec<RunConfig>) {
    if !is_project(root) {
        return;
    }
    let targets = introspection(root, "intro-targets.json");
    let configured = targets.is_some();
    let setup_id = "meson:setup";
    let build_id = "meson:build";
    let mut setup = if configured {
        config(setup_id, "Meson Setup", "meson", "meson", &["setup", "--reconfigure", BUILD_DIR])
    } else {
        config(setup_id, "Meson Setup", "meson", "meson", &["setup", BUILD_DIR])
    };
    setup.extras.params.insert("buildDir".into(), BUILD_DIR.into());
    if !configured && may_set_up(root) {
        setup.extras.params.insert(NEEDS_CONFIGURE.into(), "true".into());
    }
    out.push(setup);
    let mut build = config(build_id, "Meson Build", "meson", "meson", &["compile", "-C", BUILD_DIR]);
    if !configured {
        before(&mut build, setup_id);
    }
    out.push(build);
    let mut test =
        config("meson:test", "Meson Test", "meson", "meson", &["test", "-C", BUILD_DIR, "--print-errorlogs"]).test();
    test.extras.test_runner = Some("meson".into());
    before(&mut test, build_id);
    out.push(test);
    let canonical_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    for target in targets.iter().flatten() {
        let (Some(name), Some(kind)) = (target["name"].as_str(), target["type"].as_str()) else { continue };
        let runnable = kind == "executable";
        if !runnable && !kind.contains("librar") && kind != "shared module" {
            continue;
        }
        // `meson compile` takes a target as `[subdir/]name`.
        let defined_in = target["defined_in"].as_str().map(Path::new).and_then(Path::parent);
        let subdir = defined_in
            .and_then(|d| d.strip_prefix(root).or_else(|_| d.strip_prefix(&canonical_root)).ok())
            .map(|d| d.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let qualified = if subdir.is_empty() { name.to_owned() } else { format!("{subdir}/{name}") };
        let id = format!("meson:target:{qualified}");
        let target_build = format!("{id}:build");
        let mut build =
            config(&target_build, format!("Build {name}"), "meson", "meson", &["compile", "-C", BUILD_DIR, &qualified]);
        build.extras.params.insert("mesonTargetKind".into(), kind.into());
        out.push(build);
        let Some(binary) = target["filename"].as_array().and_then(|f| f.first()).and_then(Value::as_str) else {
            continue;
        };
        if !runnable {
            continue;
        }
        let mut run = config(&id, name, APPLICATION, binary, &[]).debug("lldb-dap");
        before(&mut run, &target_build);
        let sources: Vec<String> = target["target_sources"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|group| group["sources"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .map(|s| s.replace('\\', "/"))
            .collect();
        // A Google Test / Catch2 / doctest executable fills the test tree, as a CMake one.
        if let Some(framework) = super::cmake::test_framework(&canonical_root, &sources) {
            run = run.test();
            run.extras.test_runner = Some(framework.into());
        }
        run.extras.params.insert("cmakeSources".into(), sources.join("\n"));
        out.push(run);
    }
}

/// Whether `config` sets up or compiles a Meson project: what a before launch build step may run.
pub fn is_build(config: &RunConfig) -> bool {
    config.kind == "meson" && matches!(config.args.first().map(String::as_str), Some("setup" | "compile"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_cmake_build_directory_is_not_set_up_by_meson() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("meson.build"), "project('hello', 'c')\n").unwrap();
        std::fs::create_dir(root.join("build")).unwrap();
        std::fs::write(root.join("build/CMakeCache.txt"), "").unwrap();
        let mut out = Vec::new();
        detect(root, &mut out);
        assert_eq!(out[0].id, "meson:setup");
        assert!(!out[0].extras.params.contains_key(NEEDS_CONFIGURE));
    }

    #[test]
    fn an_unconfigured_project_is_set_up_before_it_builds() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("meson.build"), "project('hello', 'c')\nsubdir('src')\n").unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/meson.build"), "executable('hello', 'main.c')\n").unwrap();
        assert!(is_project(root));
        assert!(!is_project(&root.join("src")));
        let mut out = Vec::new();
        detect(root, &mut out);
        let ids: Vec<&str> = out.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["meson:setup", "meson:build", "meson:test"]);
        assert_eq!(out[0].args, ["setup", "build"]);
        assert_eq!(out[0].extras.params.get(NEEDS_CONFIGURE).map(String::as_str), Some("true"));
        assert_eq!(out[1].extras.before_launch[0].target, "meson:setup");
        assert_eq!(out[2].extras.test_runner.as_deref(), Some("meson"));
    }

    #[test]
    fn introspected_targets_build_and_executables_run() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let root = root.as_path();
        std::fs::write(root.join("meson.build"), "project('hello', 'cpp')\n").unwrap();
        std::fs::create_dir_all(root.join("build/meson-info")).unwrap();
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::write(root.join("tests/t.cpp"), "#include <gtest/gtest.h>\n").unwrap();
        let r = root.to_string_lossy();
        let targets = serde_json::json!([
            {"name": "hello", "type": "executable", "defined_in": format!("{r}/meson.build"),
             "filename": [format!("{r}/build/hello")],
             "target_sources": [{"language": "cpp", "sources": [format!("{r}/main.cpp")]}, {"linker": ["c++"]}]},
            {"name": "util", "type": "static library", "defined_in": format!("{r}/lib/meson.build"),
             "filename": [format!("{r}/build/lib/libutil.a")], "target_sources": []},
            {"name": "unit", "type": "executable", "defined_in": format!("{r}/tests/meson.build"),
             "filename": [format!("{r}/build/tests/unit")],
             "target_sources": [{"language": "cpp", "sources": [format!("{r}/tests/t.cpp")]}]},
            {"name": "gen", "type": "custom", "defined_in": format!("{r}/meson.build"), "filename": []}
        ]);
        std::fs::write(root.join("build/meson-info/intro-targets.json"), targets.to_string()).unwrap();
        let mut out = Vec::new();
        detect(root, &mut out);
        let ids: Vec<&str> = out.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "meson:setup",
                "meson:build",
                "meson:test",
                "meson:target:hello:build",
                "meson:target:hello",
                "meson:target:lib/util:build",
                "meson:target:tests/unit:build",
                "meson:target:tests/unit",
            ]
        );
        assert_eq!(out[0].args, ["setup", "--reconfigure", "build"]);
        assert!(!out[0].extras.params.contains_key(NEEDS_CONFIGURE));
        assert!(out[1].extras.before_launch.is_empty());
        assert_eq!(out[5].args, ["compile", "-C", "build", "lib/util"]);
        let hello = &out[4];
        assert_eq!((hello.kind.as_str(), hello.name.as_str()), (APPLICATION, "hello"));
        assert_eq!(hello.command, format!("{r}/build/hello"));
        assert_eq!(hello.debug_adapter.as_deref(), Some("lldb-dap"));
        assert_eq!(hello.extras.before_launch[0].target, "meson:target:hello:build");
        assert!(!hello.is_test);
        assert_eq!(out[7].extras.test_runner.as_deref(), Some("gtest"));
        assert!(is_build(&out[1]) && is_build(&out[0]) && !is_build(&out[2]));
    }
}
