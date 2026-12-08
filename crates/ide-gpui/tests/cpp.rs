//! C and C++ with the real tools: CMake projects that configure and reload by themselves.
//!
//! Needs `cmake` and a C++ compiler on PATH; the tests that use them are ignored by default:
//! `cargo test -p ide-gpui --test cpp -- --ignored --test-threads 1`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::run::Run;
use ide_run::RunConfig;

const CMAKE: &[u8] = b"cmake_minimum_required(VERSION 3.16)\nproject(demo CXX)\nadd_executable(app main.cpp)\n";
const MAIN: &[u8] = b"#include <cstdio>\n\nint main() {\n    std::puts(\"hello from app\");\n    return 0;\n}\n";

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn configs(rig: &Rig) -> Vec<RunConfig> {
    run(rig).read_with(&rig.cx, |r, _| r.configs().to_vec())
}

/// `Rig::until` that lets the IDE's debounce timers fire (the test clock only moves when told to).
fn until(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    rig.until(what, |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        done(cx)
    });
}

fn wait_config(rig: &mut Rig, kind: &str, name: &str) -> RunConfig {
    let run = run(rig);
    let what = format!("the {kind} configuration '{name}'");
    until(rig, &what, |cx| run.read_with(cx, |r, _| r.configs().iter().any(|c| c.kind == kind && c.name == name)));
    configs(rig).into_iter().find(|c| c.kind == kind && c.name == name).unwrap()
}

fn cmake_project(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Rig {
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    rig
}

#[gpui_kit::test]
#[ignore = "needs cmake and a C++ compiler"]
fn a_cmake_project_configures_itself_and_follows_its_cmakelists(cx: &mut TestAppContext) {
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", CMAKE), ("main.cpp", MAIN)]);
    let root = rig.project();
    let app = wait_config(&mut rig, "cmake-application", "app");
    assert!(app.command.ends_with("build/app"), "the target's binary: {}", app.command);
    assert!(root.join("build/CMakeCache.txt").is_file(), "configured into build/");
    assert!(root.join("build/compile_commands.json").is_file(), "with a compilation database for clangd");
    let run = run(&rig);
    assert_eq!(run.read_with(&rig.cx, |r, _| r.tab_name(0).map(str::to_owned)).as_deref(), Some("CMake Configure"));

    std::fs::write(root.join("second.cpp"), MAIN).unwrap();
    let cmake = [CMAKE, b"add_executable(second second.cpp)\n".as_slice()].concat();
    std::fs::write(root.join("CMakeLists.txt"), cmake).unwrap();
    // The edit configures the project again by itself, and the new target shows up.
    wait_config(&mut rig, "cmake-application", "second");

    let cache = root.join("build/CMakeCache.txt");
    std::fs::write(root.join("build/CMakeFiles/marker"), b"").unwrap();
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.reload_cmake(true, cx)));
    let marker = root.join("build/CMakeFiles/marker");
    until(&mut rig, "the cache is reset", |_| !marker.exists());
    until(&mut rig, "the project is configured again", |_| {
        std::fs::read_to_string(&cache).is_ok_and(|c| c.contains("CMAKE_BUILD_TYPE:STRING=Debug"))
    });
    wait_config(&mut rig, "cmake-application", "second");
}
