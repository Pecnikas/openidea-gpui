//! Runs of the `fixtures/rust-app` crate the way the Run tool window starts them: a configuration made with the
//! Cargo form (features, backtrace), gutter tests and Rerun Failed with cargo-nextest as the test runner, and the
//! gutter of a doctest and of a criterion benchmark. Real `cargo` and `cargo-nextest` on `PATH`.
//!
//! `cargo test -p ide-gpui --test lang rust_cargo_e2e:: -- --ignored --nocapture`

use ide_core::IdeEvent;
use ide_gpui::testing::testtree::{CargoParser, Counts, Results, rerun_failed};
use ide_gpui::{exec::runtypes, exec::targets};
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
    setup_with(|root| copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/rust-app"), root))
}

/// A host with the project `make` writes open in [`WINDOW`].
fn setup_with(make: impl FnOnce(&Path)) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("rust-app");
    make(&root);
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
    // Only a configuration's own backtrace setting and profile may reach the runs: with one set here (nextest sets
    // `NEXTEST_PROFILE` for the tests it runs), the test runs again in a process without them.
    let own = ["RUST_BACKTRACE", "NEXTEST_PROFILE"];
    if own.iter().any(|name| std::env::var_os(name).is_some()) {
        let module = module_path!().split_once("::").unwrap().1;
        let name = format!("{module}::cargo_form_and_nextest_runs_of_the_rust_fixture");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--ignored", "--nocapture"])
            .env_remove(own[0])
            .env_remove(own[1])
            .stderr(std::process::Stdio::inherit())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        // A name that matches no test also exits with 0.
        assert!(out.status.success() && said.contains("1 passed"), "{name}: {}\n{said}", out.status);
        return;
    }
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
    // Every test runs, however many others were under way when one failed.
    std::fs::create_dir_all(root.join(".config")).unwrap();
    std::fs::write(root.join(".config/nextest.toml"), "[profile.default]\nfail-fast = false\n").unwrap();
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

    // A profile of the project, a filter and a test that passes only when it is tried again.
    std::fs::write(root.join(".config/nextest.toml"), "[profile.ci]\nretries = 1\nfail-fast = false\n").unwrap();
    let flaky = "#[test]\nfn second_time_lucky() {\n    let mark = std::env::temp_dir().join(std::env::var(\"FLAKY\").unwrap());\n    \
                 let tried = mark.exists();\n    std::fs::write(&mark, \"\").unwrap();\n    assert!(tried);\n}\n\n\
                 #[test]\nfn never_lucky() {\n    panic!(\"no\");\n}\n";
    std::fs::write(root.join("tests/luck.rs"), flaky).unwrap();
    let nextest = std::fs::read_to_string(root.join(runtypes::NEXTEST_CONFIG)).unwrap();
    assert_eq!(runtypes::nextest_profiles(&nextest), ["ci"]);
    let mut q = cargo.new_params();
    for (key, value) in [("command", "nextest"), ("nextestProfile", "ci"), ("filterset", "test(lucky)")] {
        q.insert(key.into(), value.into());
    }
    let mut luck = cargo.apply(base(&root), q);
    luck.env.insert("FLAKY".into(), root.join("target/flaky").display().to_string());
    assert_eq!(luck.args, ["nextest", "run", "--profile", "ci", "-E", "test(lucky)"]);
    let (code, out) = run_to_end(&host, luck.clone(), &events).await;
    println!("{out}");
    assert_eq!(code, Some(100), "{out}");
    let results = tree(&out);
    assert_eq!(results.counts(), Counts { passed: 1, failed: 1, skipped: 0, running: 0 }, "a flaky test passed: {out}");
    // Rerun Failed keeps the profile and the filter, and runs the failed test alone.
    let again = rerun_failed(&luck, &results.failed_paths()).unwrap();
    assert_eq!(again.args[..6], luck.args[..]);
    let (code, out) = run_to_end(&host, again, &events).await;
    println!("{out}");
    assert_eq!(code, Some(100), "{out}");
    assert_eq!(tree(&out).counts(), Counts { passed: 0, failed: 1, skipped: 0, running: 0 }, "{out}");
    std::fs::remove_file(root.join("tests/luck.rs")).unwrap();

    // A gutter test with nextest as the runner.
    let lib = root.join("src/lib.rs");
    let text = std::fs::read_to_string(&lib).unwrap();
    let target = targets::find("src/lib.rs", &text).into_iter().find(|t| t.name == "formats_prices").unwrap();
    let gutter = targets::config(&target, &lib, "src/lib.rs").unwrap();
    assert!(gutter.id.starts_with("gutter:"));
    let gutter = targets::with_rust_test_runner(gutter, targets::nextest(&host, WINDOW));
    assert_eq!(gutter.args, ["nextest", "run", "-p", "inventory", "--lib", "--", "tests::formats_prices", "--exact"]);
    let (code, out) = run_to_end(&host, gutter, &events).await;
    println!("{out}");
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("PASS") && out.contains("inventory tests::formats_prices"), "{out}");
    let counts = tree(&out).counts();
    assert_eq!((counts.passed, counts.failed), (1, 0), "{out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs cargo, and criterion from crates.io or Cargo's cache"]
async fn doctest_and_benchmark_gutter_runs() {
    let Env { _tmp, root, host, events } = setup();

    // The gutter of the `///` example of `format_price` runs `cargo test --doc` for it alone.
    let lib = root.join("src/lib.rs");
    let text = std::fs::read_to_string(&lib).unwrap();
    let found = targets::find("src/lib.rs", &text);
    let doctest = found.iter().find(|t| t.kind == targets::Kind::Doctest).unwrap();
    assert_eq!(doctest.name, "format_price (line 112)");
    assert!(!targets::debuggable(doctest));
    let config = targets::config(doctest, &lib, "src/lib.rs").unwrap();
    assert_eq!(config.args, ["test", "-p", "inventory", "--doc", "--", "format_price"]);
    // A gutter run of a doctest stays with cargo test when the runner is nextest.
    let config = targets::with_rust_test_runner(config, true);
    let (code, out) = run_to_end(&host, config.clone(), &events).await;
    println!("{out}");
    assert_eq!(code, Some(0), "{out}");
    let results = tree(&out);
    assert_eq!(results.counts().passed, 1, "{out}");
    assert_eq!(results.state_of(&doctest.path), Some(ide_gpui::testing::testtree::Status::Passed));

    // A failing doctest is a node at its code block, and Rerun Failed runs it alone.
    std::fs::write(&lib, text.replace("format_price(1234), \"$12.34\"", "format_price(1234), \"$12.3\"")).unwrap();
    let mut all = config.clone();
    all.args = vec!["test".into()];
    let (code, out) = run_to_end(&host, all.clone(), &events).await;
    println!("{out}");
    assert_eq!(code, Some(101), "{out}");
    let results = tree(&out);
    assert_eq!(results.counts().failed, 1, "{out}");
    let failed = results.failed_paths();
    assert_eq!(failed, [["Doc-tests inventory", "src/lib.rs", "format_price (line 112)"]]);
    let again = rerun_failed(&all, &failed).unwrap();
    assert_eq!(again.args, ["test", "--doc", "--", "format_price"]);
    let (code, out) = run_to_end(&host, again, &events).await;
    println!("{out}");
    assert_eq!(code, Some(101), "{out}");
    assert!(out.contains("running 1 test"), "{out}");
    assert_eq!(tree(&out).counts(), Counts { passed: 0, failed: 1, skipped: 0, running: 0 }, "{out}");

    // A criterion benchmark of the crate runs from its `bench_function` line with `cargo bench`.
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap().replace(
        "[dev-dependencies]\n",
        "[dev-dependencies]\ncriterion = { version = \"0.5\", default-features = false }\n\n\
         [[bench]]\nname = \"prices\"\nharness = false\n",
    );
    std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    std::fs::create_dir_all(root.join("benches")).unwrap();
    let bench = "use criterion::{Criterion, criterion_group, criterion_main};\n\
                 use std::hint::black_box;\n\n\
                 fn prices(c: &mut Criterion) {\n\
                 \x20   let mut group = c.benchmark_group(\"format\");\n\
                 \x20   group.bench_function(\"price\", |b| b.iter(|| inventory::format_price(black_box(1234))));\n\
                 \x20   group.finish();\n\
                 }\n\n\
                 criterion_group!(benches, prices);\n\
                 criterion_main!(benches);\n";
    let file = root.join("benches/prices.rs");
    std::fs::write(&file, bench).unwrap();
    let found = targets::find("benches/prices.rs", bench);
    assert_eq!(found.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["format/price", "prices"]);
    let mut config = targets::config(&found[0], &file, "benches/prices.rs").unwrap();
    assert_eq!(config.args, ["bench", "-p", "inventory", "--bench", "prices", "--", "format/price", "--exact"]);
    config.args.extend(["--warm-up-time", "0.2", "--measurement-time", "0.5"].map(String::from));
    let (code, out) = run_to_end(&host, config, &events).await;
    println!("{out}");
    assert_eq!(code, Some(0), "{out}");
    let results = tree(&out);
    assert_eq!(results.state_of(&found[0].path), Some(ide_gpui::testing::testtree::Status::Passed), "{out}");
    assert_eq!(results.counts().passed, 1, "{out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs cargo"]
async fn cargo_window_reads_the_workspace_and_its_choices_reach_the_runs() {
    let Env { _tmp, root: _, host, events } = setup_with(|root| {
        let write = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("Cargo.toml", "[workspace]\nmembers = [\"app\", \"core\"]\nresolver = \"2\"\n");
        write(
            "app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.2.0\"\nedition = \"2021\"\n\n\
             [features]\ndefault = []\nloud = []\n\n[[bin]]\nname = \"tool\"\nrequired-features = [\"loud\"]\n",
        );
        write(
            "app/src/main.rs",
            "fn main() {\n    println!(\"loud={} release={}\", cfg!(feature = \"loud\"), !cfg!(debug_assertions));\n}\n",
        );
        write("app/src/bin/tool.rs", "fn main() {\n    println!(\"tool\");\n}\n");
        write(
            "core/Cargo.toml",
            "[package]\nname = \"core\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\nsimd = []\n",
        );
        write("core/src/lib.rs", "pub fn f() {}\n");
        write("core/examples/demo.rs", "fn main() {}\n");
    });

    // Reload Project: real `cargo metadata` through the host.
    let workspace = ide_host::ops::build::cargo_workspace(&host, WINDOW).await.unwrap();
    assert_eq!(workspace.root_package, None);
    let names: Vec<&str> = workspace.packages.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["app", "core"]);
    let app = &workspace.packages[0];
    let targets: Vec<(&str, &str)> = app.targets.iter().map(|t| (t.name.as_str(), t.kind.as_str())).collect();
    assert_eq!(targets, [("app", "bin"), ("tool", "bin")]);
    assert_eq!(app.features.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["loud"]);
    let core = &workspace.packages[1];
    assert!(core.targets.iter().any(|t| (t.name.as_str(), t.kind.as_str()) == ("demo", "example")));

    // Double-click on the `app` binary, with nothing chosen.
    let run = |config: ide_run::RunConfig| ide_gpui::exec::targets::with_project_cargo_options(config, &host, WINDOW);
    let bin = ide_gpui::lang::rust::packages::cargo::target_config(&workspace.root, app, &app.targets[0]);
    assert_eq!(bin.args, ["run", "-p", "app", "--bin", "app"]);
    let (code, out) = run_to_end(&host, run(bin.clone()), &events).await;
    println!("{out}");
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("loud=false release=false"), "{out}");

    // `loud` and `core/simd` checked, the release profile: the next run of the binary has its package's feature.
    let set = |key: &str, value: &str| {
        ops::project::settings_set(&host, WINDOW, SettingsScope::Project, key.into(), value.into()).unwrap();
    };
    set("languages.rust.features", r#"["app/loud", "core/simd"]"#);
    set("languages.rust.profile", r#""release""#);
    let config = run(bin);
    assert_eq!(config.args, ["run", "--release", "--features", "app/loud", "-p", "app", "--bin", "app"]);
    let (code, out) = run_to_end(&host, config, &events).await;
    println!("{out}");
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("loud=true release=true"), "{out}");

    // A target with required features names them; a typed command runs as typed.
    let tool = ide_gpui::lang::rust::packages::cargo::target_config(&workspace.root, app, &app.targets[1]);
    assert_eq!(tool.args, ["run", "-p", "app", "--bin", "tool", "--features", "app/loud"]);
    let (code, out) = run_to_end(&host, run(tool), &events).await;
    assert_eq!(code, Some(0), "{out}");
    assert!(out.lines().any(|l| l == "tool"), "{out}");
    let typed =
        ide_gpui::lang::rust::packages::cargo::command_config(&workspace.root, "cargo build -p core --features simd")
            .unwrap();
    let typed = run(typed);
    assert_eq!(typed.args, ["build", "-p", "core", "--features", "simd"]);
    let (code, out) = run_to_end(&host, typed, &events).await;
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("Finished `dev` profile"), "{out}");
}
