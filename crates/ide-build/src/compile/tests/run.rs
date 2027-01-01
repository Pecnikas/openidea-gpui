use super::{parking_lot_free, write};
#[cfg(unix)]
use crate::compile::output::parse::RawMessage;
use crate::compile::output::parse::{ColUnit, Format};
#[cfg(unix)]
use crate::compile::output::{Lines, diagnostics, resolve};
use crate::compile::output::{PathMap, identifier_len, utf16_col};
use crate::compile::runner::run;
#[cfg(unix)]
use crate::compile::{BuildEvent, Cleanup};
use crate::compile::{BuildPlan, BuildStep, BuildSystem};
use crate::{BuildModel, maven};
#[cfg(unix)]
use ide_core::Severity;
use ide_core::{CancellationToken, Pos, Range};
use std::collections::BTreeMap;
#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::time::{Duration, Instant};

#[test]
fn columns_become_utf16() {
    assert_eq!(utf16_col(Some("a😀b"), 3, ColUnit::Char), 3);
    assert_eq!(utf16_col(Some("a😀b"), 6, ColUnit::Byte), 3);
    assert_eq!(utf16_col(Some("a😀b"), 4, ColUnit::Utf16), 3);
    assert_eq!(utf16_col(None, 5, ColUnit::Char), 4);
    assert_eq!(utf16_col(Some("ab"), 5, ColUnit::Char), 4);
    assert_eq!(identifier_len("x 😀ab_1 c", 2), 0);
    assert_eq!(identifier_len("x é_1 c", 2), 3);
}

#[test]
fn resolves_a_member_build_s_workspace_relative_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    write(&root, "client/src/main.rs", "fn main() {}\n");
    write(&root, "client/src/lib.rs", "\n");
    write(&root, "src/lib.rs", "\n");
    let map = PathMap { root: root.clone(), canonical: None };
    let member = root.join("client");
    let base = member.to_str();
    // Build Module runs in the member; rustc names its files from the workspace root.
    assert_eq!(map.resolve("client/src/main.rs", &member, base), root.join("client/src/main.rs"));
    // A crate built from its own directory names them from there.
    assert_eq!(map.resolve("src/lib.rs", &member, base), member.join("src/lib.rs"));
}

// Uses Unix absolute paths for the canonical root.
#[cfg(unix)]
#[test]
fn resolves_paths_against_cwd_and_canonical_root() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    write(&root, "src/a.ts", "let é = 1;\nlet x: number = 'a';\n");
    let map = PathMap { root: root.clone(), canonical: Some(PathBuf::from("/canon/p")) };
    assert_eq!(map.resolve("/canon/p/src/a.ts", &root, None), root.join("src/a.ts"));
    assert_eq!(map.resolve("./src/../src/a.ts", &root, None), root.join("src/a.ts"));
    let mut lines = Lines::default();
    let raw = RawMessage {
        severity: Severity::Error,
        text: "bad".into(),
        path: Some("src/a.ts".into()),
        line: Some(2),
        col: Some(5),
        end_line: None,
        end_col: None,
        unit: ColUnit::Utf16,
        code: Some("TS2322".into()),
        base: None,
        origin: None,
    };
    let m = resolve(raw, &root, &map, &mut lines);
    assert_eq!(m.path.as_deref(), Some(root.join("src/a.ts").as_path()));
    assert_eq!(m.range, Some(Range::new(Pos::new(1, 4), Pos::new(1, 5))), "the identifier at the column");
    let d = diagnostics(&[m]);
    assert_eq!(d[&root.join("src/a.ts")][0].source.as_deref(), Some("build"));
}

#[cfg(unix)]
#[test]
fn nested_step_event_includes_relative_working_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("workspace");
    let sub = root.join("nested/subproj");
    std::fs::create_dir_all(&sub).unwrap();
    let plan = BuildPlan {
        system: BuildSystem::CMake,
        title: "subproj: CMake Configure".into(),
        steps: vec![BuildStep::cmake("true", Vec::new(), sub.clone(), BTreeMap::new())],
    };
    let events = std::sync::Mutex::new(Vec::new());
    let res = run(&root, &plan, &CancellationToken::new(), &|e| events.lock().unwrap().push(e)).unwrap();
    assert!(res.success);
    let step_cmd = events
        .lock()
        .unwrap()
        .iter()
        .find_map(|e| match e {
            BuildEvent::Step { command, .. } => Some(command.clone()),
            _ => None,
        })
        .expect("step event emitted");
    assert_eq!(step_cmd, "true  (in nested/subproj)");
}

#[test]
#[cfg_attr(windows, ignore = "Unix paths and shells")]
fn runs_a_failing_build_and_reports_messages() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    write(&root, "main.go", "package main\n");
    let script = "echo '# demo'; echo './main.go:1:9: undefined: x' >&2; exit 1";
    let mut step = BuildStep::new("sh", &["-c", script], &root, Format::Go);
    step.env.insert("A".into(), "1".into());
    let plan = BuildPlan { system: BuildSystem::Go, title: "p".into(), steps: vec![step] };
    let events = parking_lot_free::Events::default();
    let result = run(&root, &plan, &CancellationToken::new(), &|e| events.push(e)).unwrap();
    assert!(!result.success);
    assert_eq!((result.errors, result.warnings), (1, 0));
    let m = &result.messages[0];
    assert_eq!(m.path.as_deref(), Some(root.join("main.go").as_path()));
    assert_eq!(m.range, Some(Range::new(Pos::new(0, 8), Pos::new(0, 12))));
    let kinds = events.kinds();
    assert_eq!(kinds.first().map(String::as_str), Some("started"));
    assert!(kinds.iter().any(|k| k == "message") && kinds.iter().any(|k| k == "output"));

    let cancel = CancellationToken::new();
    cancel.cancel();
    let slow = BuildPlan {
        system: BuildSystem::Go,
        title: "p".into(),
        steps: vec![BuildStep::new("sh", &["-c", "sleep 5"], &root, Format::Go)],
    };
    assert_eq!(run(&root, &slow, &cancel, &|_| {}).err().unwrap().kind, ide_core::error::ErrorKind::Cancelled);
}

#[cfg(unix)]
#[test]
fn a_cancelled_step_runs_its_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let marker = root.join("cleaned");
    let mut step = BuildStep::new("sh", &["-c", "sleep 5"], &root, Format::Go);
    // What a `docker run` step carries: `docker rm --force` of the container it started.
    step.cleanup = Some(Cleanup {
        program: "sh".into(),
        args: vec!["-c".into(), format!("printf done > '{}'", marker.display())],
        env: BTreeMap::new(),
    });
    let plan = BuildPlan { system: BuildSystem::Go, title: "p".into(), steps: vec![step] };
    let token = CancellationToken::new();
    let cancel = token.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        cancel.cancel();
    });
    let started = Instant::now();
    assert_eq!(run(&root, &plan, &token, &|_| {}).err().unwrap().kind, ide_core::error::ErrorKind::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(4), "the step was killed, not waited for");
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "done", "what the step started is ended too");
}

#[cfg(unix)]
fn sh_plan(root: &Path, script: &str) -> BuildPlan {
    BuildPlan {
        system: BuildSystem::Go,
        title: "p".into(),
        steps: vec![BuildStep::new("sh", &["-c", script], root, Format::Go)],
    }
}

/// Starts a build that runs until `root` has a file `go`, and waits until it has its turn. `log` gets its end.
#[cfg(unix)]
fn running_build(root: &Path, log: &Arc<Mutex<Vec<&'static str>>>) -> std::thread::JoinHandle<()> {
    // Gives up after a minute, for a test that fails before it writes `go`.
    let plan = sh_plan(root, "i=0; while [ ! -e go ] && [ $i -lt 1200 ]; do sleep 0.05; i=$((i+1)); done; touch built");
    let (root, log) = (root.to_path_buf(), log.clone());
    let (started, has_turn) = std::sync::mpsc::channel();
    let build = std::thread::spawn(move || {
        let result = run(&root, &plan, &CancellationToken::new(), &|e| match e {
            BuildEvent::Started { .. } => started.send(()).unwrap(),
            BuildEvent::Output { text, .. } if text.contains("Process finished") => {
                log.lock().unwrap().push("first ended")
            }
            _ => {}
        });
        assert!(result.unwrap().success);
    });
    has_turn.recv_timeout(Duration::from_secs(60)).expect("the first build starts");
    build
}

#[cfg(unix)]
#[test]
fn concurrent_builds_of_one_root_wait_for_each_other() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    std::fs::create_dir_all(&root).unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let first = running_build(&root, &log);
    // The duplicate start of the same project must not compile over the
    // running build's outputs; it waits for the turn.
    let second = run(&root, &sh_plan(&root, "test -e built"), &CancellationToken::new(), &|e| match e {
        // The first build ends only once the second one has said why it has not started.
        BuildEvent::Progress { message, .. } if message.starts_with("Waiting for the running build") => {
            log.lock().unwrap().push("second waits");
            std::fs::write(root.join("go"), "").unwrap();
        }
        BuildEvent::Started { .. } => log.lock().unwrap().push("second starts"),
        _ => {}
    });
    std::fs::write(root.join("go"), "").unwrap();
    first.join().unwrap();
    assert_eq!(*log.lock().unwrap(), ["second waits", "first ended", "second starts"]);
    assert!(second.unwrap().success, "the second build finds what the first one built");
}

#[cfg(unix)]
#[test]
fn a_cancelled_duplicate_build_gives_up_the_turn_without_blocking() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("p");
    std::fs::create_dir_all(&root).unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let first = running_build(&root, &log);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let error = run(&root, &sh_plan(&root, "true"), &cancel, &|_| {}).unwrap_err();
    assert_eq!(error.kind, ide_core::error::ErrorKind::Cancelled);
    assert!(log.lock().unwrap().is_empty(), "cancelled while the first build still runs");
    std::fs::write(root.join("go"), "").unwrap();
    first.join().unwrap();
    assert_eq!(*log.lock().unwrap(), ["first ended"]);
}

pub(super) fn reactor_model() -> BuildModel {
    let project = |dir: &str, deps: &[&str]| maven::MavenProject {
        pom: format!("{dir}/pom.xml"),
        dir: dir.into(),
        group_id: "probe".into(),
        artifact_id: dir.into(),
        version: "1".into(),
        aggregated: true,
        dependencies: deps
            .iter()
            .map(|d| maven::MavenDependency {
                group_id: "probe".into(),
                artifact_id: (*d).into(),
                version: Some("1".into()),
                scope: "compile".into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let mut projects = vec![
        project("app", &["middle"]),
        project("middle", &["lib"]),
        project("lib", &["app"]),
        project("unrelated", &[]),
    ];
    projects.insert(
        0,
        maven::MavenProject {
            pom: "pom.xml".into(),
            artifact_id: "reactor".into(),
            command: "mvnw".into(),
            modules: projects.iter().map(|p| p.pom.clone()).collect(),
            options: vec!["-s".into(), "settings.xml".into()],
            env: BTreeMap::from([("JAVA_HOME".into(), "/jdk".into())]),
            ..Default::default()
        },
    );
    BuildModel { maven: Some(maven::MavenModel { projects, ..Default::default() }), ..Default::default() }
}
