//! Runs of the `fixtures/rust-app` crate the way the Run tool window starts them: a configuration made with the
//! Cargo form (features, backtrace), and gutter tests and Rerun Failed with cargo-nextest as the test runner.
//! Real `cargo` and `cargo-nextest` on `PATH`.
//!
//! `cargo test -p ide-gpui --test rust_cargo_e2e -- --ignored --nocapture`

use ide_core::IdeEvent;
use ide_gpui::testtree::{CargoParser, Counts, Results, rerun_failed};
use ide_gpui::{runtypes, targets};
use ide_host::{Host, HostConfig, ops};
use ide_workspace::SettingsScope;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WINDOW: &str = "main";

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() == "target" {
            continue;
        }
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

async fn run_to_end(
    host: &Host,
    config: ide_run::RunConfig,
    events: &Arc<Mutex<Vec<IdeEvent>>>,
) -> (Option<i32>, String) {
    let out = Arc::new(Mutex::new(String::new()));
    let sink = out.clone();
    let before = events.lock().unwrap().len();
    let channel = ops::Channel::new(move |chunk: ide_run::OutputChunk| {
        if let ide_run::OutputChunk::Stdout { text } | ide_run::OutputChunk::Stderr { text } = chunk {
            sink.lock().unwrap().push_str(&text);
        }
    });
    ops::run::run_start(host, WINDOW, config, channel, None).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let exit = events.lock().unwrap()[before..].iter().find_map(|e| match e {
            IdeEvent::RunExited { code, .. } => Some(*code),
            _ => None,
        });
        if let Some(code) = exit {
            // The last chunks may follow the exit event.
            tokio::time::sleep(Duration::from_millis(300)).await;
            return (code, out.lock().unwrap().clone());
        }
        assert!(Instant::now() < deadline, "the run did not end: {}", out.lock().unwrap());
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn tree(output: &str) -> Results {
    let mut parser = CargoParser::default();
    let mut results = Results::default();
    for line in output.lines() {
        results.apply(parser.feed(line));
    }
    results
}

fn base(root: &Path) -> ide_run::RunConfig {
    ide_run::RunConfig {
        id: "cargo-form".into(),
        name: "inventory".into(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args: Vec::new(),
        cwd: Some(root.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

struct Env {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    host: Arc<Host>,
    events: Arc<Mutex<Vec<IdeEvent>>>,
}

fn setup() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("rust-app");
    copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/rust-app"), &root);
    // Only a configuration's own backtrace setting reaches the runs below.
    unsafe { std::env::remove_var("RUST_BACKTRACE") };
    let data = base.join("app/data");
    let events: Arc<Mutex<Vec<IdeEvent>>> = Arc::default();
    let host = Arc::new(Host::new(HostConfig {
        config_dir: base.join("app/config"),
        data_dir: data.clone(),
        local_data_dir: data,
        languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        syntax: Arc::default(),
        sink_for: Box::new({
            let events = events.clone();
            move |_| {
                let events = events.clone();
                Arc::new(move |e: IdeEvent| events.lock().unwrap().push(e))
            }
        }),
        owner: |w| w,
        runtime: tokio::runtime::Handle::current(),
        project_environment: false,
    }));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project(WINDOW, &root).unwrap();
    Env { _tmp: tmp, root, host, events }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs cargo and cargo-nextest"]
async fn cargo_form_and_nextest_runs_of_the_rust_fixture() {
    let Env { _tmp, root, host, events } = setup();
    let cargo = runtypes::type_for("cargo").unwrap();

    // The form: `cargo test --features failing-tests` with a backtrace, which reaches the test's environment.
    let mut q = cargo.new_params();
    q.insert("command".into(), "test".into());
    q.insert("features".into(), "failing-tests".into());
    q.insert("backtrace".into(), "1".into());
    let config = cargo.apply(base(&root), q);
    assert_eq!(config.args, ["test", "--features", "failing-tests"]);
    assert!(config.is_test);
    let (code, out) = run_to_end(&host, config.clone(), &events).await;
    println!("{out}");
    assert_eq!(code, Some(101), "{out}");
    assert!(out.contains("test tests::intentionally_failing ... FAILED"), "{out}");
    assert!(out.contains("stack backtrace:"), "RUST_BACKTRACE=1 did not reach the test: {out}");
    assert_eq!(cargo.form_params(&config), Some(config.extras.params.clone()));

    // The project's test runner becomes nextest: the same form with `nextest run`, its tree and Rerun Failed.
    ops::project::settings_set(
        &host,
        WINDOW,
        SettingsScope::Project,
        "languages.rust.testRunner".into(),
        "\"nextest\"".into(),
    )
    .unwrap();
    assert!(targets::nextest(&host, WINDOW));
    let mut q = config.extras.params.clone();
    q.insert("command".into(), "nextest".into());
    q.insert("backtrace".into(), String::new());
    let config = cargo.apply(base(&root), q);
    assert_eq!(config.args, ["nextest", "run", "--features", "failing-tests"]);
    let (code, out) = run_to_end(&host, config.clone(), &events).await;
    println!("{out}");
    assert_eq!(code, Some(100), "{out}");
    assert!(!out.contains("stack backtrace:"), "a backtrace without RUST_BACKTRACE: {out}");
    let results = tree(&out);
    let counts = results.counts();
    assert_eq!(counts.failed, 1, "{out}");
    assert!(counts.passed >= 5, "{out}");
    let failed = results.failed_paths();
    let again = rerun_failed(&config, &failed).unwrap();
    assert_eq!(again.args[..4], ["nextest", "run", "--features", "failing-tests"]);
    let (code, out) = run_to_end(&host, again, &events).await;
    println!("{out}");
    assert_eq!(code, Some(100), "{out}");
    assert_eq!(tree(&out).counts(), Counts { passed: 0, failed: 1, skipped: 0, running: 0 }, "{out}");

    // A gutter test with nextest as the runner.
    let lib = root.join("src/lib.rs");
    let text = std::fs::read_to_string(&lib).unwrap();
    let target = targets::find("src/lib.rs", &text).into_iter().find(|t| t.name == "formats_prices").unwrap();
    let gutter = targets::config(&target, &lib, "src/lib.rs").unwrap();
    assert!(gutter.id.starts_with("gutter:"));
    let gutter = targets::with_rust_test_runner(gutter, targets::nextest(&host, WINDOW));
    assert_eq!(gutter.args, ["nextest", "run", "--", "tests::formats_prices", "--exact"]);
    let (code, out) = run_to_end(&host, gutter, &events).await;
    println!("{out}");
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("PASS") && out.contains("inventory tests::formats_prices"), "{out}");
    let counts = tree(&out).counts();
    assert_eq!((counts.passed, counts.failed), (1, 0), "{out}");
}
