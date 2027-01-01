//! Makefile and Meson projects with the real tools: the compilation database clangd reads for a
//! Makefile project, and a Meson project's targets, built and run.
//! `cargo test -p ide-host --test lang cpp_build_e2e:: -- --ignored` (needs make, cc, clangd and meson).

use crate::common;

use ide_build::compile::{BuildEvent, BuildKind};
use ide_core::{Pos, RequestId};
use ide_host::{Host, ops};
use ide_lsp::types::GotoKind;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const WINDOW: &str = "main";

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn open(root: &Path) -> Arc<Host> {
    let host = Arc::new(Host::new(common::host_config(&root.join(".app"))));
    host.trust.decide(root, true, false).unwrap();
    host.open_project(WINDOW, root).unwrap();
    host
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs make, cc and clangd"]
async fn a_makefile_projects_compilation_database_lets_clangd_resolve_its_include_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("calc");
    write(&root, "Makefile", "CFLAGS = -Iinclude -Wall\napp: src/main.o src/util.o\n\t$(CC) -o $@ $^\n");
    write(&root, "include/util.h", "#pragma once\nint twice(int x);\n");
    write(&root, "src/util.c", "#include \"util.h\"\nint twice(int x) { return 2 * x; }\n");
    write(
        &root,
        "src/main.c",
        "#include <stdio.h>\n#include \"util.h\"\nint main(void) { printf(\"%d\\n\", twice(21)); }\n",
    );
    let host = open(&root);
    let doc = ops::doc::doc_open(&host, WINDOW, root.join("src/main.c")).await.unwrap().id;

    let database = ops::build::build_compile_database(&host, WINDOW, RequestId::next()).await.unwrap();
    assert_eq!(database.path, root.join("compile_commands.json"));
    assert_eq!(database.entries, 2);
    assert!(!root.join("app").exists(), "the database is read from make -n: nothing is built");

    // `"util.h"` resolves under `-Iinclude`, which only the database tells clangd.
    let header = root.join("include/util.h");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let found = ops::lsp::lsp_goto(&host, WINDOW, doc, Pos::new(1, 12), GotoKind::Definition).await;
        if found.as_ref().is_ok_and(|locs| locs.iter().any(|l| *l.path == *header)) {
            break;
        }
        assert!(Instant::now() < deadline, "clangd did not resolve the include: {found:?}");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn build(host: &Host, target: Option<&str>) -> (bool, Vec<String>) {
    let output = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = output.clone();
    let result = ops::build::build_run(
        host,
        WINDOW,
        BuildKind::Build,
        None,
        target.map(str::to_owned),
        RequestId::next(),
        Vec::new(),
        ops::Channel::new(move |event: BuildEvent| {
            if let BuildEvent::Output { text, .. } = event {
                sink.lock().unwrap().push(text);
            }
        }),
    )
    .await
    .unwrap();
    let output = output.lock().unwrap().clone();
    (result.success, output)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs meson, ninja and cc"]
async fn a_meson_project_lists_its_executable_which_builds_and_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("hello");
    write(&root, "meson.build", "project('hello', 'c')\nsubdir('src')\n");
    write(&root, "src/meson.build", "executable('hello', 'main.c')\n");
    write(&root, "src/main.c", "#include <stdio.h>\nint main(void) { puts(\"Hello from Meson\"); return 0; }\n");
    let host = open(&root);
    let configs = ops::run::configs(&host, WINDOW).unwrap();
    let setup = configs.iter().find(|c| c.id == "meson:setup").expect("the setup configuration");
    assert_eq!(setup.extras.params.get(ide_run::CMAKE_NEEDS_CONFIGURE).map(String::as_str), Some("true"));

    // Build Project sets the project up, then compiles it.
    let (built, output) = build(&host, None).await;
    assert!(built, "{}", output.concat());
    assert!(root.join("build/meson-info/intro-targets.json").is_file(), "{}", output.concat());

    let configs = ops::run::configs(&host, WINDOW).unwrap();
    let app = configs.iter().find(|c| c.id == "meson:target:src/hello").expect("the executable's configuration");
    assert_eq!(app.kind, ide_run::MESON_APPLICATION);
    assert_eq!(app.debug_adapter.as_deref(), Some("lldb-dap"));
    let step = &app.extras.before_launch[0];
    assert_eq!((step.kind.as_str(), step.target.as_str()), ("build", "meson:target:src/hello:build"));

    // Its before launch step builds the target alone, then it runs.
    std::fs::remove_file(&app.command).unwrap();
    let (built, output) = build(&host, Some(&step.target)).await;
    assert!(built, "{}", output.concat());
    let ran = std::process::Command::new(&app.command).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "Hello from Meson\n");
}
