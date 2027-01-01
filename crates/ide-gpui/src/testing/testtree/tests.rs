use super::cargo::{PANIC, doctest_filter};
use super::panel::shared_package_path;
use super::pytest::py_split;
use super::ruby::{from_record, ruby_record};
use super::*;
use core::prelude::v1::test;

fn run(lines: &[&str]) -> Results {
    let mut parser = CargoParser::default();
    let mut results = Results::default();
    for l in lines {
        results.apply(parser.feed(l));
    }
    results
}

const OUTPUT: &[&str] = &[
    "     Running unittests src/lib.rs (target/debug/deps/app-1)",
    "test math::adds ... ok",
    "test math::fails ... FAILED",
    "test slow ... ignored",
    "failures:",
    "",
    "---- math::fails stdout ----",
    "thread 'math::fails' panicked at src/math.rs:12:5:",
    "assertion failed",
    "failures:",
    "    math::fails",
    "test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.02s",
];

#[test]
fn a_run_works_in_its_own_folder_on_a_windows_host_too() {
    let root = Path::new("C:/src/app");
    let dir = |cwd: &str| run_dir(Some(Path::new(cwd)), Some(root)).unwrap();
    assert_eq!(dir("web"), Path::new("C:/src/app/web"));
    assert_eq!(dir("C:/src/app/web"), Path::new("C:/src/app/web"));
    assert_eq!(run_dir(None, Some(root)).unwrap(), root);
}

#[test]
fn libtest_output_becomes_a_tree_with_counts_output_and_a_location() {
    let r = run(OUTPUT);
    assert_eq!(r.counts(), Counts { passed: 1, failed: 1, skipped: 1, running: 0 });
    assert_eq!(r.total_ms(), Some(20.));
    let fails = r.index[&vec!["src/lib.rs".to_owned(), "math".into(), "fails".into()]];
    assert_eq!(
        r.get(fails).unwrap().location.as_ref().map(|t| (t.path.as_str(), t.line)),
        Some(("src/math.rs", Some(12)))
    );
    assert_eq!(r.output(fails), ["thread 'math::fails' panicked at src/math.rs:12:5:", "assertion failed"]);
    let math = r.index[&vec!["src/lib.rs".to_owned(), "math".into()]];
    assert_eq!(r.status(math), Some(Status::Failed));
    assert_eq!(r.failed_paths(), [["src/lib.rs", "math", "fails"]]);
}

#[test]
fn the_names_of_benchmarks_and_should_panic_tests_have_no_padding_or_mode() {
    let r = run(&[
        "     Running unittests src/lib.rs (target/release/deps/a-300010c2bc30a84b)",
        "test tests::plain ... ignored",
        "test tests::boom    ... FAILED",
        "test tests::bytes   ... bench:         290.56 ns/iter (+/- 565.60) = 3448 MB/s",
        "test tests::panics - should panic ... ok",
    ]);
    let mut names: Vec<_> = r.index.keys().filter(|p| p.len() == 3).map(|p| p[2].as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["boom", "bytes", "panics", "plain"]);
    assert_eq!(r.failed_paths(), [["src/lib.rs", "tests", "boom"]]);
}

/// `cargo nextest run --no-fail-fast` 0.9.152 on `fixtures/rust-app` with `--features failing-tests`, an excerpt.
const NEXTEST_OUTPUT: &[&str] = &[
    "    Starting 10 tests across 3 binaries",
    "        PASS [   0.008s] ( 1/10) inventory tests::formats_prices",
    "        FAIL [   0.125s] ( 5/10) inventory tests::intentionally_failing",
    "  stderr ───",
    "    thread 'tests::intentionally_failing' (14898) panicked at src/lib.rs:162:9:",
    "    assertion `left == right` failed",
    "        PASS [   0.016s] (10/10) inventory::integration unknown_sku_is_an_error",
    "────────────",
    "     Summary [   0.147s] 10 tests run: 9 passed, 1 failed",
    "        FAIL [   0.125s] ( 5/10) inventory tests::intentionally_failing",
    "error: test run failed",
];

#[test]
fn nextest_output_becomes_a_tree_by_binary_and_reruns_with_nextest() {
    let r = run(NEXTEST_OUTPUT);
    assert_eq!(r.counts(), Counts { passed: 9, failed: 1, skipped: 0, running: 0 });
    assert_eq!(r.total_ms(), Some(147.));
    let failing = r.index[&vec!["inventory".to_owned(), "tests".into(), "intentionally_failing".into()]];
    assert_eq!(
        r.get(failing).unwrap().location.as_ref().map(|t| (t.path.as_str(), t.line)),
        Some(("src/lib.rs", Some(162)))
    );
    assert!(r.index.contains_key(&vec!["inventory::integration".to_owned(), "unknown_sku_is_an_error".into()]));
    let config = RunConfig {
        id: "n".into(),
        name: "n".into(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args: vec!["nextest".into(), "run".into()],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let again = rerun_failed(&config, &r.failed_paths()).unwrap();
    assert_eq!(again.args, ["nextest", "run", "--", "tests::intentionally_failing", "--exact"]);
}

/// `cargo test --doc` (rustc 1.100) of a crate with a failing doctest.
const DOCTEST_OUTPUT: &[&str] = &[
    "   Doc-tests probe",
    "",
    "running 4 tests",
    "test src/lib.rs - Inv::new (line 15) - compile ... ok",
    "test src/lib.rs - inner::X (line 49) ... ignored",
    "test src/lib.rs - Wrap<T>::get (line 24) ... ok",
    "test src/lib.rs - Inv::speak (line 38) ... FAILED",
    "",
    "failures:",
    "",
    "---- src/lib.rs - Inv::speak (line 38) stdout ----",
    "Test executable failed (exit status: 101).",
    "",
    "stderr:",
    "",
    "thread 'main' (21571) panicked at src/lib.rs:3:1:",
    "fails",
    "",
    "failures:",
    "    src/lib.rs - Inv::speak (line 38)",
    "",
    "test result: FAILED. 2 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.26s",
];

#[test]
fn doctests_are_nodes_under_their_file_at_their_code_block_and_rerun_by_name() {
    let r = run(DOCTEST_OUTPUT);
    assert_eq!(r.counts(), Counts { passed: 2, failed: 1, skipped: 1, running: 0 });
    let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let speak = r.index[&path(&["Doc-tests probe", "src/lib.rs", "Inv::speak (line 38)"])];
    assert_eq!(
        r.get(speak).unwrap().location.as_ref().map(|t| (t.path.as_str(), t.line)),
        Some(("src/lib.rs", Some(38)))
    );
    assert!(r.output(speak).iter().any(|l| l == "fails"));
    assert_eq!(r.state_of(&path(&["Inv::new (line 15) - compile"])), Some(Status::Passed));
    let config = RunConfig {
        id: "gutter:src/lib.rs:Inv::speak (line 38)".into(),
        name: "d".into(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args: vec!["test".into()],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let again = rerun_failed(&config, &r.failed_paths()).unwrap();
    assert_eq!(again.args, ["test", "--doc", "--", "Inv::speak"]);
    assert!(rerun_failed_doctests(&config, &r.failed_paths()).is_none());
    // With other tests: those exactly (`tests::a`, not `tests::a_b`), then the doctests in a run of their own.
    let mixed = [path(&["src/lib.rs", "tests", "a"]), r.failed_paths()[0].clone()];
    let again = rerun_failed(&config, &mixed).unwrap();
    assert_eq!(again.args, ["test", "--tests", "--", "tests::a", "--exact"]);
    let runs: Vec<Vec<String>> =
        rerun_failed_runs(&config, &mixed, &Default::default()).into_iter().map(|c| c.args).collect();
    assert_eq!(runs, [vec!["test", "--tests", "--", "tests::a", "--exact"], vec!["test", "--doc", "--", "Inv::speak"]]);
    assert_eq!(rerun_failed_runs(&config, &r.failed_paths(), &Default::default()).len(), 1);
    let crate_level = path(&["Doc-tests probe", "src/lib.rs", "(line 3)"]);
    assert_eq!(doctest_filter(&crate_level), "src/lib.rs");
}

#[test]
fn benchmarks_are_nodes_with_their_timing() {
    let r = run(&[
        "     Running unittests src/lib.rs (target/release/deps/app-1)",
        "test benches::adds ... bench:          17.21 ns/iter (+/- 0.40)",
        "     Running benches/fib.rs (target/release/deps/fib-97d2e326223ad600)",
        "Benchmarking fib 10",
        "Benchmarking fib 10: Warming up for 200.00 ms",
        "Benchmarking fib 10: Collecting 100 samples in estimated 500.26 ms (4.3M iterations)",
        "Benchmarking fib 10: Analyzing",
        "fib 10                  time:   [113.71 ns 114.00 ns 114.27 ns]",
        "Found 6 outliers among 100 measurements (6.00%)",
        "Benchmarking small/a rather long benchmark name: Analyzing",
        "small/a rather long benchmark name",
        "                        time:   [9.8623 ns 9.8909 ns 9.9209 ns]",
        "Benchmarking slow",
        "Benchmarking slow: Warming up for 3.0000 s",
    ]);
    let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let adds = r.index[&path(&["src/lib.rs", "benches", "adds"])];
    assert_eq!(r.status(adds), Some(Status::Passed));
    assert_eq!(r.output(adds), ["bench:          17.21 ns/iter (+/- 0.40)"]);
    let fib = r.index[&path(&["benches/fib.rs", "fib 10"])];
    assert_eq!(r.output(fib), ["fib 10                  time:   [113.71 ns 114.00 ns 114.27 ns]"]);
    let long = r.index[&path(&["benches/fib.rs", "small/a rather long benchmark name"])];
    assert_eq!(r.status(long), Some(Status::Passed));
    assert_eq!(r.counts(), Counts { passed: 3, failed: 0, skipped: 0, running: 1 });
    assert!(recognised(&RunConfig {
        id: "b".into(),
        name: "b".into(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args: vec!["bench".into()],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }));
}

#[test]
fn a_gutter_target_takes_the_last_result_of_its_path() {
    let r = run(OUTPUT);
    let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(r.state_of(&path(&["math", "fails"])), Some(Status::Failed));
    assert_eq!(r.state_of(&path(&["adds"])), Some(Status::Passed));
    assert_eq!(r.state_of(&path(&["slow"])), None);
    assert_eq!(r.state_of(&path(&["other"])), None);
}

#[test]
fn passed_tests_are_filtered_out_until_asked_for() {
    let r = run(OUTPUT);
    let names = |p, i| {
        r.rows(p, i, &HashSet::new()).iter().filter_map(|&(n, _)| r.get(n).map(|n| n.name.clone())).collect::<Vec<_>>()
    };
    assert_eq!(names(false, true), ["src/lib.rs", "math", "fails", "slow"]);
    assert_eq!(names(true, false), ["src/lib.rs", "math", "adds", "fails"]);
}

#[test]
fn rerun_names_the_failed_tests_exactly() {
    let config = RunConfig {
        id: "c".into(),
        name: "t".into(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args: vec!["test".into(), "--".into(), "--nocapture".into(), "--exact".into()],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    assert!(recognised(&config));
    let again = rerun_failed(&config, &run(OUTPUT).failed_paths()).unwrap();
    assert_eq!(again.args, ["test", "--", "--nocapture", "math::fails", "--exact"]);
    assert_eq!(format_duration(1250.), "1.25 s");
}

#[test]
fn a_panic_location_may_have_a_drive_spaces_and_quotes_in_its_path() {
    for (line, path) in [
        ("thread 'm' panicked at src/math.rs:12:5:", "src/math.rs"),
        (r"thread 'm' panicked at C:\my src\a.rs:3:5:", r"C:\my src\a.rs"),
        ("thread 'm' (7) panicked at /tmp/it's here/x.rs:9:1:", "/tmp/it's here/x.rs"),
        ("thread 'main' panicked at 'boom: 1:2:3', src/main.rs:3:5", "src/main.rs"),
        ("thread 'main' panicked at \"a\", src/lib.rs:4:2", "src/lib.rs"),
    ] {
        let m = PANIC.captures(line).unwrap_or_else(|| panic!("{line}"));
        assert_eq!(&m[1], path, "{line}");
    }
    assert_eq!(&PANIC.captures("panicked at /a b/c.rs:3:5:").unwrap()[3], "5");
}

#[test]
fn a_rustc_test_build_reads_libtest_output_and_reruns_the_failed_names_exactly() {
    let mut config = cfg("rustc", "/run/hello-1", &["--exact"]);
    assert_eq!((framework_of(&config), recognised(&config)), (Some(Framework::Cargo), true));
    let r = parse(
        &config,
        "running 3 tests\ntest tests::a ... ok\ntest tests::b ... FAILED\ntest c ... FAILED\n\nfailures:\n",
    );
    assert_eq!(r.counts(), Counts { passed: 1, failed: 2, skipped: 0, running: 0 });
    let failed = r.failed_paths();
    assert!(failed.contains(&vec!["tests".to_owned(), "b".to_owned()]) && failed.contains(&vec!["c".to_owned()]));
    assert_eq!(failed.len(), 2);
    let again = rerun_failed(&config, &failed).unwrap();
    assert_eq!((again.kind.as_str(), again.command.as_str()), ("rustc", "/run/hello-1"));
    assert_eq!(again.args, ["c", "tests::b", "--exact"]);
    assert!(rerun_failed(&config, &[]).is_none());
    config.is_test = false;
    assert_eq!((framework_of(&config), recognised(&config)), (None, false), "a program, not tests");
}

#[test]
fn lines_split_across_chunks_are_parsed_whole() {
    let (feed, _rx) = Shared::new(&cfg("cargo", "cargo", &["test"]));
    let mut f = feed.lock();
    f.push("test a::b .");
    f.push(".. ok\n\x1b[32mtest c ... FAILED\x1b[0m\n");
    assert_eq!(f.results.counts(), Counts { passed: 1, failed: 1, skipped: 0, running: 0 });
}

#[test]
fn a_nested_kotest_leaf_loses_the_spec_name_gradle_puts_before_it() {
    let c = cfg("gradle", "gradle", &["test"]);
    let r = parse(
        &c,
        "shop.OrderSpec > Given: an order > When: paid > shop.OrderSpec.Then: it ships FAILED\nshop.CartSpec > shop.CartSpec.x PASSED\n",
    );
    assert_eq!(own(&r, &["shop.OrderSpec", "Given: an order", "When: paid", "Then: it ships"]), Some(Status::Failed));
    assert_eq!(own(&r, &["shop.CartSpec", "shop.CartSpec.x"]), Some(Status::Passed));
}

#[test]
fn a_gradle_test_run_cleans_its_test_tasks_first() {
    let c = cfg("gradle", "./gradlew", &[":app:test", "--tests", "shop.CartSpec", "integrationTest", "-x", "lintTest"]);
    assert_eq!(
        with_reporting(c).args,
        [
            ":app:cleanTest",
            ":app:test",
            "--tests",
            "shop.CartSpec",
            "cleanIntegrationTest",
            "integrationTest",
            "-x",
            "lintTest"
        ]
    );
    let mut again = cfg("gradle", "gradle", &["cleanTest", "test", "--tests", "a.B", "--no-build-cache"]);
    again.env.insert("kotest_filter_specs".into(), "a.B".into());
    assert_eq!(with_reporting(again.clone()).args, again.args);
    assert_eq!(with_reporting(cfg("gradle", "gradle", &["test"])).args, ["cleanTest", "test"]);
    let mut kotest = cfg("gradle", "gradle", &["test"]);
    kotest.env.insert("kotest_filter_specs".into(), "a.B".into());
    assert_eq!(with_reporting(kotest).args, ["cleanTest", "test", "--no-build-cache"]);
    // A task run that is no test run stays as it is.
    let build = RunConfig { is_test: false, ..cfg("gradle", "gradle", &["test"]) };
    assert_eq!(with_reporting(build).args, ["test"]);
}

#[test]
fn kotest_failures_rerun_their_specs_through_kotest_filters() {
    let c = cfg("gradle", "./gradlew", &["test"]);
    let mut r = Results::default();
    r.apply(JvmParser::default().feed("shop.CartSpec > discounts > ten percent FAILED"));
    r.apply(JvmParser::default().feed("shop.OrderSpec > Given: an order > When: paid > Then: it ships FAILED"));
    r.apply(JvmParser::default().feed("shop.MathTest > adds() FAILED"));
    // The specs failed different tests: each reruns in a run of its own, the first with the JUnit tests.
    let runs = rerun_failed_runs(&c, &r.failed_paths(), &Default::default());
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].args, ["test", "--tests", "shop.MathTest.adds", "--tests", "shop.CartSpec"]);
    assert_eq!(runs[0].env["kotest_filter_specs"], r"shop\.CartSpec");
    assert_eq!(runs[0].env["kotest_filter_tests"], "discounts( -- ten percent( -- *)?)?");
    assert_eq!(runs[1].args, ["test", "--tests", "shop.OrderSpec"]);
    assert_eq!(runs[1].env["kotest_filter_specs"], r"shop\.OrderSpec");
    assert_eq!(runs[1].env["kotest_filter_tests"], "an order( -- paid( -- it ships( -- *)?)?)?");
    assert_eq!(rerun_failed(&c, &r.failed_paths()).as_ref(), runs.first());
    // A test named like a method is a Kotest one when the reports show its class is a spec.
    let mut r = Results::default();
    r.apply(JvmParser::default().feed("shop.CartSpec > fails FAILED"));
    let plain = rerun_failed(&c, &r.failed_paths()).unwrap();
    assert_eq!(plain.args, ["test", "--tests", "shop.CartSpec.fails"]);
    let kotest = ["shop.CartSpec".to_owned()].into_iter().collect();
    let again = rerun_failed_in(&c, &r.failed_paths(), &kotest).unwrap();
    assert_eq!(again.args, ["test", "--tests", "shop.CartSpec"]);
    assert_eq!(again.env["kotest_filter_tests"], "fails( -- *)?");
}

#[test]
fn an_invocation_of_a_parameterized_junit_test_reruns_its_method() {
    let c = cfg("gradle", "./gradlew", &["test"]);
    let mut r = Results::default();
    r.apply(JvmParser::default().feed("shop.MathTest > adds(int, int) > [1] 1, 2 FAILED"));
    let again = rerun_failed(&c, &r.failed_paths()).unwrap();
    assert_eq!(again.args, ["test", "--tests", "shop.MathTest.adds"]);
    assert!(!again.env.contains_key("kotest_filter_specs"), "{:?}", again.env);
}

fn report(class: &str, name: &str, output: Option<&str>) -> ide_run::junit::TestCaseReport {
    ide_run::junit::TestCaseReport {
        class_name: class.into(),
        name: ide_run::junit::method_name(name).into(),
        method: ide_run::junit::method_name(name) != name,
        status: ide_run::junit::TestCaseStatus::Failed,
        duration_ms: None,
        message: None,
        output: output.map(str::to_owned),
        stdout: None,
    }
}

fn failed_reruns(c: &RunConfig, r: &Results) -> Vec<RunConfig> {
    let failed: Vec<_> = r.failed_paths().into_iter().map(|p| r.rerun_path(p)).collect();
    rerun_failed_runs(c, &failed, &r.kotest)
}

#[test]
fn failed_junit_tests_named_in_words_and_nested_ones_rerun_alone() {
    let c = cfg("gradle", "./gradlew", &["test"]);
    let (feed, _wake) = Shared::new(&c);
    let mut shared = feed.lock();
    for line in [
        "LibraryTest > overdue loans() FAILED",
        "LibraryTest > lends, twice (again)() FAILED",
        "LibraryTest > lends many(int) > copy 1 FAILED",
        "LibraryTest > Fines > late fee grows() FAILED",
        "LibraryTest > Fines > Waived > none() FAILED",
        "LibraryTest > when closed > no loans() FAILED",
    ] {
        shared.push(&format!("{line}\n    org.opentest4j.AssertionFailedError at LibraryTest.kt:14\n\n"));
    }
    shared.finish(Some(1));
    assert_eq!(own(&shared.results, &["LibraryTest", "Fines", "late fee grows"]), Some(Status::Failed));
    let filters = |r: &Results| {
        let runs = failed_reruns(&c, r);
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert!(runs[0].env.is_empty(), "{:?}", runs[0].env);
        runs[0].args.iter().skip(1).filter(|a| *a != "--tests").cloned().collect::<Vec<_>>()
    };
    assert_eq!(
        filters(&shared.results),
        [
            "LibraryTest.overdue loans",
            "LibraryTest.lends, twice (again)",
            "LibraryTest.lends many",
            "LibraryTest$Fines.late fee grows",
            "LibraryTest$Fines$Waived.none",
            "LibraryTest$*.no loans",
        ]
    );
    // The reports know the classes: no test shows twice, and each filter is exact.
    let class = "com.example.LibraryTest";
    shared.add_reports(vec![
        report(class, "overdue loans()", None),
        report(class, "lends, twice (again)()", None),
        report(class, "copy 1", None),
        report("com.example.LibraryTest$Fines", "late fee grows()", None),
        report("com.example.LibraryTest$Fines$Waived", "none()", None),
        report("com.example.LibraryTest$Closed", "no loans()", None),
    ]);
    assert_eq!(shared.results.counts().failed, 6);
    assert_eq!(
        filters(&shared.results),
        [
            "com.example.LibraryTest.overdue loans",
            "com.example.LibraryTest.lends, twice (again)",
            "LibraryTest.lends many",
            "com.example.LibraryTest$Fines.late fee grows",
            "com.example.LibraryTest$Fines$Waived.none",
            "com.example.LibraryTest$Closed.no loans",
        ]
    );
}

#[test]
fn a_report_of_the_outer_class_is_not_a_nested_test_of_the_same_name() {
    let (feed, _wake) = Shared::new(&cfg("gradle", "./gradlew", &["test"]));
    let mut shared = feed.lock();
    shared.push("ATest > Inner > adds() FAILED\n");
    shared.finish(Some(1));
    shared.add_reports(vec![report("a.ATest", "adds()", None), report("a.ATest$Inner", "adds()", None)]);
    assert_eq!(shared.results.failed_paths(), [vec!["ATest", "Inner", "adds"], vec!["a.ATest", "adds"]]);
}

#[test]
fn a_failed_maven_test_named_in_words_reruns_alone() {
    let c = cfg("maven", "./mvnw", &["test"]);
    let (feed, _wake) = Shared::new(&c);
    let mut shared = feed.lock();
    shared.finish(Some(1));
    let trace = |class: &str, name: &str| {
        format!("org.opentest4j.AssertionFailedError: no\n\tat {class}.{name}(LibraryTest.kt:40)\n")
    };
    let (outer, inner) = ("a.LibraryTest", "a.LibraryTest$Fines");
    shared.add_reports(vec![
        report(outer, "overdue loans, twice", Some(&trace(outer, "overdue loans, twice"))),
        report(outer, "waits for it", Some(&trace("a.LibraryTest$waits for it$1", "invokeSuspend"))),
        report(inner, "late fee grows", Some(&trace(inner, "late fee grows"))),
    ]);
    let runs = failed_reruns(&c, &shared.results);
    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[0].args,
        ["test", "-Dtest=a.LibraryTest#overdue loans? twice+waits for it,a.LibraryTest$Fines#late fee grows"]
    );
}

#[test]
fn a_kotest_test_named_like_a_call_stays_a_kotest_one() {
    let c = cfg("gradle", "./gradlew", &["test"]);
    let (feed, _wake) = Shared::new(&c);
    let mut shared = feed.lock();
    shared.push("shop.CartSpec > calls pay() FAILED\nshop.CartSpec > discounts > shop.CartSpec.ten percent FAILED\n");
    shared.finish(Some(1));
    let engine = "\tat shop.CartSpec$1$1.invokeSuspend(CartSpec.kt:9)\n\tat io.kotest.engine.TestX.run(TestX.kt:1)";
    shared.add_reports(vec![report("shop.CartSpec", "ten percent", Some(engine))]);
    let runs = failed_reruns(&c, &shared.results);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].args, ["test", "--tests", "shop.CartSpec"]);
    let kotest = &runs[0].env["kotest_filter_tests"];
    assert_eq!(kotest, r"(calls pay\(\)( -- *)?|discounts( -- ten percent( -- *)?)?)");
}

#[test]
fn kotest_reruns_keep_each_spec_with_its_own_failed_tests() {
    let c = cfg("gradle", "./gradlew", &["test"]);
    let kotest = ["shop.ASpec".to_owned(), "shop.BSpec".to_owned()].into_iter().collect();
    let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let failed = [path(&["shop.ASpec", "one"]), path(&["shop.BSpec", "two"])];
    let first = rerun_failed_in(&c, &failed, &kotest).unwrap();
    assert_eq!(first.args, ["test", "--tests", "shop.ASpec"]);
    assert_eq!(first.env["kotest_filter_specs"], r"shop\.ASpec");
    assert_eq!(first.env["kotest_filter_tests"], "one( -- *)?");
    let runs = rerun_failed_runs(&c, &failed, &kotest);
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[1].args, ["test", "--tests", "shop.BSpec"]);
    assert_eq!(runs[1].env["kotest_filter_tests"], "two( -- *)?");
    // Specs that failed the same tests share a run.
    let same = [path(&["shop.ASpec", "one"]), path(&["shop.BSpec", "one"])];
    let runs = rerun_failed_runs(&c, &same, &kotest);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].env["kotest_filter_specs"], r"(shop\.ASpec|shop\.BSpec)");
}

#[test]
fn only_a_gradle_run_reads_gradle_reports() {
    assert!(gradle_test_modules(&cfg("go", "go", &["test"]), "").is_empty());
    assert!(gradle_test_modules(&cfg("cargo", "cargo", &["test"]), "/p").is_empty());
    assert_eq!(gradle_test_modules(&cfg("gradle", "./gradlew", &["test"]), "/p"), ["/p"]);
}

fn cfg(kind: &str, command: &str, args: &[&str]) -> RunConfig {
    RunConfig {
        id: "c".into(),
        name: "t".into(),
        kind: kind.into(),
        command: command.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

#[test]
fn jest_and_vitest_runs_print_their_json_report_once_and_their_reruns_keep_it() {
    let dir = tempfile::tempdir().unwrap();
    let scripts = r#"{"scripts": {"test": "jest", "test:failing": "OPENIDEA_FAIL=1 jest", "unit": "vitest run",
            "both": "tsc && jest", "lint": "eslint ."}}"#;
    std::fs::create_dir(dir.path().join("web")).unwrap();
    std::fs::write(dir.path().join("web/package.json"), scripts).unwrap();
    let root = Some(dir.path());
    let in_web = |args: &[&str]| {
        let mut c = cfg("npm", "npm", args);
        c.cwd = Some(std::path::PathBuf::from("web").into());
        with_report(c, root).args
    };
    assert_eq!(in_web(&["run", "test"]), ["run", "test", "--", "--json", "--testLocationInResults"]);
    assert_eq!(in_web(&["test"]), ["test", "--", "--json", "--testLocationInResults"]);
    assert_eq!(in_web(&["run", "test:failing"]).last().unwrap(), "--testLocationInResults");
    assert_eq!(in_web(&["run", "unit"]), ["run", "unit", "--", "--reporter=default", "--reporter=json"]);
    // Arguments would reach the last command only, or no runner: left alone and read from the console.
    assert_eq!(in_web(&["run", "both"]), ["run", "both"]);
    assert_eq!(in_web(&["run", "lint"]), ["run", "lint"]);
    let bun = |args: &[&str]| {
        let mut c = cfg("bun", "bun", args);
        c.cwd = Some(std::path::PathBuf::from("web").into());
        with_report(c, root).args
    };
    assert_eq!(bun(&["test"]), ["test"], "bun test is bun's own runner, not the script");
    assert_eq!(bun(&["run", "test"]).last().unwrap(), "--testLocationInResults");

    let mut gutter = cfg("node", "npx", &["vitest", "run", "test/a.test.js", "-t", "a b"]);
    gutter.extras.test_runner = Some("vitest".into());
    let gutter = with_report(gutter, None);
    assert_eq!(gutter.args[5..], ["--reporter=default", "--reporter=json"]);
    assert_eq!(js_report(&gutter), Some(jsrecords::VITEST_REPORT));
    assert_eq!(with_report(gutter.clone(), None).args, gutter.args, "added once");
    let jest = with_report(cfg("node", "npx", &["jest", "a.test.js"]), None);
    assert_eq!(jest.args, ["jest", "a.test.js", "--json", "--testLocationInResults"]);
    assert!(with_report(cfg("node", "node", &["main.js"]), None).args == ["main.js"]);

    // A rerun keeps the report and selects the failed tests.
    let mut c = cfg("npm", "npm", &["run", "test"]);
    c.cwd = Some(std::path::PathBuf::from("web").into());
    let c = with_report(c, root);
    let failed = vec!["test/a.test.js".to_owned(), "Ledger".into(), "fails (1)".into()];
    let rerun = with_report(rerun_failed(&c, &[failed]).unwrap(), root);
    let expected = ["run", "test", "--", "--json", "--testLocationInResults", "test/a.test.js", "-t"];
    assert_eq!(rerun.args[..7], expected);
    assert_eq!(rerun.args[7], r"^(?:Ledger fails \(1\))$");
    assert_eq!(js_report(&rerun), Some(jsrecords::JEST_REPORT));
}

#[test]
fn the_gutter_and_json_report_agree_about_the_package_runner() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("order.test.ts");
    let run = cfg("npm", "npm", &["run", "test"]);
    for (script, runner, mark) in [
        ("env NODE_ENV=test ./node_modules/.bin/jest.cmd --ci", JsTestRunner::Jest, Some(jsrecords::JEST_REPORT)),
        ("cross-env CI=1 pnpm exec vitest run", JsTestRunner::Vitest, Some(jsrecords::VITEST_REPORT)),
        ("tsc && jest", JsTestRunner::Jest, None),
        ("jest\nnpm run clean", JsTestRunner::Jest, None),
        ("vitest run > out", JsTestRunner::Vitest, None),
        ("vitest run | tee test.log", JsTestRunner::Vitest, None),
        ("node --test", JsTestRunner::NodeTest, None),
        ("mocha", JsTestRunner::Mocha, None),
    ] {
        let json = serde_json::json!({"scripts": {"test": script}});
        std::fs::write(dir.path().join("package.json"), json.to_string()).unwrap();
        assert_eq!(crate::exec::targets::js_runner(&file), Some(runner), "{script}");
        let reported = with_report(run.clone(), Some(dir.path()));
        assert_eq!(js_report(&reported), mark, "{script}");
    }
}

#[test]
fn update_snapshots_targets_only_failed_snapshot_assertions_in_each_file() {
    let config = with_report(cfg("node", "npx", &["jest"]), None);
    let report = serde_json::json!({"testResults": [
        {"name": "a.test.js", "assertionResults": [
            {"title":"a (snap)", "status":"failed", "failureMessages":["Error: expect(received).toMatchSnapshot()\n\nSnapshot name: `a (snap) 1`"]},
            {"title":"other", "status":"failed", "failureMessages":["Error: expected 1 to be 2"]},
            {"title":"passed", "status":"passed", "failureMessages":[]}
        ]},
        {"name": "b.test.js", "assertionResults": [
            {"title":"second", "status":"failed", "failureMessages":["Error: Snapshot `second 1` mismatched"]}
        ]}
    ]});
    let line = format!("{}1,{}", jsrecords::JEST_REPORT, &report.to_string()[1..]);
    let mut r = parse(&config, &line);
    assert!(r.snapshot_runs(&config).unwrap().is_empty(), "cannot update a running test");
    r.finish(Some(1));
    let runs = r.snapshot_runs(&config).unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].args[3..], ["--runTestsByPath", "a.test.js", "-t", r"^(?:a \(snap\))$"]);
    assert_eq!(runs[1].args[3..], ["--runTestsByPath", "b.test.js", "-t", "^(?:second)$"]);
    assert!(r.snapshot_runs(&cfg("node", "node", &["--test"])).unwrap().is_empty());
}

#[test]
fn update_snapshots_runs_the_failed_file_alone_without_the_runs_own_file_filters() {
    let report = |name: &str| {
        let tests = serde_json::json!([{"title":"a", "status":"failed", "failureMessages":["Snapshot name: `a 1`"]}]);
        serde_json::json!({"testResults": [{"name": "src/a.test.js", "assertionResults": tests}]}).to_string().replacen(
            '{',
            &format!("{name}1,"),
            1,
        )
    };
    let snapshot_args = |config: RunConfig, mark: &str| {
        let mut r = parse(&config, &report(mark));
        r.finish(Some(1));
        r.snapshot_runs(&config).unwrap().pop_front().unwrap().args
    };
    let jest = with_report(cfg("node", "npx", &["jest", "--config", "jest.config.js", "src", "-t", "x"]), None);
    assert_eq!(
        snapshot_args(jest, jsrecords::JEST_REPORT),
        ["jest", "--config", "jest.config.js", "--json", "--testLocationInResults", "--runTestsByPath"]
            .into_iter()
            .chain(["src/a.test.js", "-t", "^(?:a)$"])
            .collect::<Vec<_>>()
    );
    let mut script = cfg("npm", "npm", &["test", "--", "src", "lib"]);
    script.extras.test_runner = Some("jest".into());
    let script = with_report(script, None);
    assert_eq!(
        snapshot_args(script, jsrecords::JEST_REPORT),
        ["test", "--", "--json", "--testLocationInResults", "--runTestsByPath", "src/a.test.js", "-t", "^(?:a)$"]
    );
    let vitest = with_report(cfg("node", "npx", &["vitest", "run", "src", "--reporter", "dot"]), None);
    assert_eq!(
        snapshot_args(vitest, jsrecords::VITEST_REPORT),
        ["vitest", "run", "--reporter", "dot", "--reporter=default", "--reporter=json", "src/a.test.js", "-t"]
            .into_iter()
            .chain(["^(?:a)$"])
            .collect::<Vec<_>>()
    );
}

/// The values of the run's options stay (Jest 30 and Vitest 5 option lists, kebab-case spellings, Jest's arrays
/// that take every value up to the next option); only its file filters go.
#[test]
fn update_snapshots_keeps_the_values_of_every_option_that_takes_one() {
    let failed = vec!["src/a.test.js".to_owned(), "a".to_owned()];
    let args = |args: &[&str]| js_file_args(&with_report(cfg("node", "npx", args), None), &[&failed]).unwrap();
    let kept = |args: &[&str], report: &[&str]| -> Vec<String> {
        let filters = args.iter().filter(|a| !matches!(**a, "src" | "lib"));
        filters.chain(report).map(|a| (*a).to_owned()).collect()
    };
    let jest: Vec<&str> = "jest --cacheDirectory /tmp/c --changed-since main --coverageReporters text lcov \
                               --testMatch **/*.test.js --ci src --coverageProvider v8 lib"
        .split_ascii_whitespace()
        .collect();
    let report = ["--json", "--testLocationInResults", "--runTestsByPath", "src/a.test.js", "-t", "^(?:a)$"];
    assert_eq!(args(&jest), kept(&jest, &report));
    let vitest =
        ["vitest", "run", "--coverage.reporter", "text", "--project", "web", "--changed", "main", "--run", "src"];
    let report = ["--reporter=default", "--reporter=json", "src/a.test.js", "-t", "^(?:a)$"];
    assert_eq!(args(&vitest), kept(&vitest, &report));
}

#[test]
fn vitest_snapshots_are_not_updated_for_a_file_whose_path_is_part_of_another_files() {
    let runs = |runner: &str, files: &[&str]| {
        let failed =
            serde_json::json!({"title":"a", "status":"failed", "failureMessages":["Snapshot `a 1` mismatched"]});
        let passed = serde_json::json!({"title":"b", "status":"passed", "failureMessages":[]});
        let results: Vec<_> = files
            .iter()
            .map(|f| {
                let test = if *f == "a.test.ts" { &failed } else { &passed };
                serde_json::json!({"name": f, "assertionResults": [test]})
            })
            .collect();
        let config = with_report(cfg("node", "npx", &[runner, "run"]), None);
        let report = serde_json::json!({"testResults": results}).to_string();
        let mut r = parse(&config, &format!("{}1,{}", js_report(&config).unwrap(), &report[1..]));
        r.finish(Some(1));
        r.snapshot_runs(&config).map(|runs| runs.len())
    };
    let refused = runs("vitest", &["a.test.ts", "Data.test.ts"]).unwrap_err();
    assert!(refused.contains("a.test.ts would also update Data.test.ts"), "{refused}");
    assert_eq!(runs("vitest", &["a.test.ts", "b.test.ts"]), Ok(1));
    assert_eq!(runs("jest", &["a.test.ts", "data.test.ts"]), Ok(1), "Jest takes exact paths");
}

#[test]
fn pnpm_exec_forwards_the_report_and_rerun_flags_directly() {
    let c = with_report(cfg("node", "pnpm", &["exec", "vitest", "run", "order.test.ts"]), None);
    assert_eq!(c.args, ["exec", "vitest", "run", "order.test.ts", "--reporter=default", "--reporter=json"]);
    let again = rerun_failed(&c, &[vec!["order.test.ts".into(), "creates".into()]]).unwrap();
    assert_eq!(
        again.args,
        ["exec", "vitest", "run", "order.test.ts", "--reporter=default", "--reporter=json", "-t", "^(?:creates)$"]
    );
}

fn parse(config: &RunConfig, text: &str) -> Results {
    let mut parser = parser_for(config);
    let mut r = Results::default();
    for l in text.lines() {
        r.apply(parser.feed(l));
    }
    r.apply(parser.end());
    r
}

fn at(r: &Results, path: &[&str]) -> Option<usize> {
    r.index.get(&path.iter().map(|s| s.to_string()).collect::<Vec<_>>()).copied()
}

fn own(r: &Results, path: &[&str]) -> Option<Status> {
    at(r, path).and_then(|i| r.get(i)?.own)
}

fn rerun_args(config: &RunConfig, r: &Results) -> Vec<String> {
    rerun_failed(config, &r.failed_paths()).unwrap().args
}

const GO: &str = "=== RUN   TestAdd\n--- PASS: TestAdd (0.00s)\n=== RUN   TestSub\n    math_test.go:12: expected 0, got 1\n--- FAIL: TestSub (0.01s)\n=== RUN   TestTable\n=== RUN   TestTable/zero\n=== RUN   TestTable/one\n--- PASS: TestTable (0.00s)\n    --- PASS: TestTable/zero (0.00s)\n    --- SKIP: TestTable/one (0.00s)\nFAIL\nFAIL\texample.com/calc\t0.004s\nok  \texample.com/util\t(cached)\n?   \texample.com/cmd\t[no test files]\n";

#[test]
fn go_tests_and_subtests_group_under_their_package_and_rerun_by_pattern() {
    let c = cfg("go", "go", &["test", "-v", "./..."]);
    let r = parse(&c, GO);
    assert_eq!(own(&r, &["example.com/calc", "TestAdd"]), Some(Status::Passed));
    let sub = at(&r, &["example.com/calc", "TestSub"]).unwrap();
    assert_eq!((r.get(sub).unwrap().own, r.get(sub).unwrap().ms), (Some(Status::Failed), Some(10.)));
    let loc = r.get(sub).unwrap().location.clone().unwrap();
    assert_eq!((loc.path.as_str(), loc.line, loc.by_name), ("math_test.go", Some(12), true));
    assert_eq!(own(&r, &["example.com/calc", "TestTable", "one"]), Some(Status::Skipped));
    assert_eq!(own(&r, &["example.com/util"]), Some(Status::Passed));
    assert_eq!(rerun_args(&c, &r), ["test", "-run", "^TestSub$", "-v", "./..."]);
}

#[test]
fn go_packages_are_named_without_the_path_they_share() {
    let short = |packages: &[&str]| -> Vec<String> {
        let shared = shared_package_path(packages);
        packages.iter().map(|p| p[shared..].to_owned()).collect()
    };
    assert_eq!(short(&["example.com/shop/cart", "example.com/shop/money"]), ["cart", "money"]);
    assert_eq!(short(&["example.com/shop", "example.com/shop/cart/tax"]), ["shop", "shop/cart/tax"]);
    assert_eq!(short(&["example.com/shop/cart", "example.com/shop/cash"]), ["cart", "cash"]);
    assert_eq!(short(&["example.com/shop/cart"]), ["cart"]);
    assert_eq!(short(&["money"]), ["money"]);
}

#[test]
fn a_passed_jvm_test_is_found_in_the_source_of_its_class() {
    let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let test = jvm_test(&path(&["com.acme.OrderTest", "adds()"]));
    assert_eq!(test, Some(("com.acme.OrderTest".into(), Some("adds()".into()))));
    assert_eq!(jvm_test(&path(&["example.com/shop", "TestCart"])), None);
    assert_eq!(jvm_test(&path(&["src/lib.rs", "adds"])), None);
    let java = "package com.acme;

class OrderTest {
  void helper() { adds(); }

  @Test void adds() {}

                      @ParameterizedTest
  public void takes(int n) {}
}
";
    let at = |test| jvm_test_line(java, "com.acme.OrderTest", test);
    assert_eq!(at(Some("adds()")), Some(6), "its declaration, not a call");
    assert_eq!(at(Some("takes(int)[1]")), Some(9));
    assert_eq!(at(None), Some(3));
    assert_eq!(at(Some("gone")), Some(3));
    let kotlin = "class MoneyTest {
  @Test
  fun `adds two amounts`() {}
  fun plain() {}
}
";
    let at = |test| jvm_test_line(kotlin, "a.MoneyTest", Some(test));
    assert_eq!((at("adds two amounts()"), at("plain()")), (Some(3), Some(4)));
    let nested = "class A {\n  @Test fun `is sent`() {}\n  inner class Paid {\n    @Test fun `is sent`() {}\n  }\n}\n";
    assert_eq!(jvm_test_line(nested, "a.A$Paid", Some("is sent")), Some(4), "the nested class's own");
    assert_eq!(jvm_test_line(nested, "a.A", Some("is sent")), Some(2));
    assert_eq!(jvm_test_line(nested, "a.A$Paid", None), Some(3));
}

#[test]
fn go_benchmark_results_become_nodes() {
    let c = cfg("go", "go", &["test", "-v", "-run", "^$", "-bench", "^BenchmarkSum$"]);
    let r = parse(
        &c,
        "goos: linux\nBenchmarkSum\nBenchmarkSum-4   \t     100\t        45.50 ns/op\nBenchmarkSum/small\nBenchmarkSum/small-4         \t      10\t        45.50 ns/op\nPASS\nok  \texample.com/calc\t0.016s\n",
    );
    assert_eq!(own(&r, &["example.com/calc", "BenchmarkSum"]), Some(Status::Passed));
    assert_eq!(own(&r, &["example.com/calc", "BenchmarkSum", "small"]), Some(Status::Passed));
}

#[test]
fn a_go_benchmark_with_only_custom_metrics_becomes_a_node() {
    let c = cfg("go", "go", &["test", "-v", "-run", "^$", "-bench", "."]);
    let r = parse(
        &c,
        "BenchmarkScan\nBenchmarkScan-4   \t     100\t        12.00 items/op\nBenchmarkMem-4 \t 5\t 3.1e+06 ns/op\t      16 B/op\t       1 allocs/op\nPASS\nok  \texample.com/calc\t0.016s\n",
    );
    assert_eq!(own(&r, &["example.com/calc", "BenchmarkScan"]), Some(Status::Passed));
    assert_eq!(own(&r, &["example.com/calc", "BenchmarkMem"]), Some(Status::Passed));
}

#[test]
fn go_without_verbose_locates_failures_printed_after_the_result() {
    let c = cfg("go", "go", &["test"]);
    let r = parse(&c, "--- FAIL: TestSub (0.00s)\n    math_test.go:9: nope\nFAIL\nFAIL\texample.com/calc\t0.002s\n");
    let i = at(&r, &["example.com/calc", "TestSub"]).unwrap();
    assert_eq!(r.get(i).unwrap().location.as_ref().and_then(|l| l.line), Some(9));
}

#[test]
fn a_go_test_run_gets_v_and_shows_its_test_and_subtests() {
    let gutter = cfg("go", "go", &["test", "-run", "^TestSum$"]);
    let c = with_reporting(gutter.clone());
    assert_eq!(c.args, ["test", "-v", "-run", "^TestSum$"]);
    assert_eq!(with_reporting(c.clone()).args, c.args);
    assert_eq!(with_reporting(cfg("go", "go", &["run", "."])).args, ["run", "."]);
    assert_eq!(
        with_reporting(cfg("go", "go", &["test", "./...", "-args", "-v"])).args,
        ["test", "-v", "./...", "-args", "-v"]
    );
    assert_eq!(
        with_reporting(cfg("go", "go", &["test", "./...", "--args", "-v"])).args,
        ["test", "-v", "./...", "--args", "-v"]
    );
    assert_eq!(with_reporting(cfg("go", "go", &["test", "--v", "./..."])).args, ["test", "--v", "./..."]);
    let failed = [vec!["p".to_owned(), "TestA".to_owned()]];
    let args: Vec<String> = ["test", "--run", "Old", "--race", "./..."].map(str::to_owned).to_vec();
    assert_eq!(
        go_args(&args, &failed.iter().collect::<Vec<_>>()).unwrap(),
        ["test", "-run", "^TestA$", "--race", "./..."]
    );
    let r = parse(
        &c,
        "=== RUN   TestSum\n=== RUN   TestSum/empty\n=== RUN   TestSum/one\n--- PASS: TestSum (0.00s)\n    --- PASS: TestSum/empty (0.00s)\n    --- PASS: TestSum/one (0.01s)\nPASS\nok  \texample.com/shop/pkg/money\t0.004s\n",
    );
    let pkg = "example.com/shop/pkg/money";
    assert_eq!(own(&r, &[pkg, "TestSum"]), Some(Status::Passed));
    assert_eq!(own(&r, &[pkg, "TestSum", "empty"]), Some(Status::Passed));
    assert_eq!(own(&r, &[pkg, "TestSum", "one"]), Some(Status::Passed));
    assert!(r.get(at(&r, &[pkg, "TestSum", "one"]).unwrap()).unwrap().ms.is_some());
}

const PYTEST: &str = "============================= test session starts ==============================\ncollected 4 items\n\ntests/test_math.py::test_add PASSED                                      [ 25%]\ntests/test_math.py::test_sub FAILED                                      [ 50%]\ntests/test_math.py::TestDiv::test_zero[1] SKIPPED (no zero)              [ 75%]\ntests/test_math.py::TestDiv::test_ok PASSED                              [100%]\n\n=================================== FAILURES ===================================\n___________________________________ test_sub ___________________________________\n\n    def test_sub():\n>       assert 1 - 1 == 1\nE       assert 0 == 1\n\ntests/test_math.py:7: AssertionError\n=========================== short test summary info ============================\nFAILED tests/test_math.py::test_sub - assert 0 == 1\n=============== 1 failed, 2 passed, 1 skipped in 0.12s ===============\n";

#[test]
fn pytest_verbose_ids_become_a_tree_with_failure_sections() {
    let c = cfg("pytest", "pytest", &["tests/", "-k", "x", "-v"]);
    let r = parse(&c, PYTEST);
    assert_eq!(own(&r, &["tests/test_math.py", "test_add"]), Some(Status::Passed));
    assert_eq!(own(&r, &["tests/test_math.py", "TestDiv", "test_zero", "[1]"]), Some(Status::Skipped));
    let sub = at(&r, &["tests/test_math.py", "test_sub"]).unwrap();
    assert_eq!(r.get(sub).unwrap().location.as_ref().and_then(|l| l.line), Some(7));
    assert!(r.output(sub).iter().any(|l| l.contains("assert 0 == 1")));
    assert_eq!(r.counts(), Counts { passed: 2, failed: 1, skipped: 1, running: 0 });
    assert_eq!(rerun_args(&c, &r), ["-v", "tests/test_math.py::test_sub"]);
}

/// `test_a.py`, run by pytest 9.2 (traceback bodies shortened): `test_u` and `test_msg` are `TestCase` methods.
const SUBTEST_SECTIONS: &str = r#"
=================================== FAILURES ===================================
___________________________ T.test_msg [a - b] (i=1) ___________________________

E           AssertionError: boom - x

test_a.py:11: AssertionError
__________________________________ T.test_msg __________________________________

E       AssertionError: own

test_a.py:12: AssertionError
----------------------------- Captured stdout call -----------------------------
SUBFAILED[a - b] (i=1)                            [ 16%]
________________________________ T.test_u (i=1) ________________________________

E               AssertionError: 1 == 1

test_a.py:7: AssertionError
____________________________ test_sub [even] (i=1) _____________________________

E               assert 1 != 1

test_a.py:22: AssertionError
___________________________________ test_sub ___________________________________
contains 1 failed subtest
___________________________ test_par[a b] (p='a b') ____________________________

E           AssertionError: assert 'a b' == 'c'

test_a.py:35: AssertionError
________________________________ test_par[a b] _________________________________
contains 1 failed subtest
=========================== short test summary info ============================
SUBFAILED[a - b] (i=1) test_a.py::T::test_msg - AssertionError: boom - x
FAILED test_a.py::T::test_msg - AssertionError: own
SUBFAILED(i=1) test_a.py::T::test_u - AssertionError: 1 == 1
SUBFAILED[even] (i=1) test_a.py::test_sub - assert 1 != 1
FAILED test_a.py::test_sub - contains 1 failed subtest
SUBFAILED(p='a b') test_a.py::test_par[a b] - AssertionError: assert 'a b' ==...
FAILED test_a.py::test_par[a b] - contains 1 failed subtest
"#;
const SUBTEST_TOTAL: &str = "============== 7 failed, 4 passed, 4 subtests passed in 0.05s ==============\n";

#[test]
fn a_failed_pytest_subtest_fails_its_test() {
    let sections = format!("{SUBTEST_SECTIONS}{SUBTEST_TOTAL}");
    let verbose = r#"test_a.py::T::test_clean PASSED                                          [ 14%]
test_a.py::T::test_msg FAILED                                            [ 28%]
test_a.py::T::test_u PASSED                                              [ 42%]
test_a.py::test_sub SUBPASSED[even] (i=0)                                [ 57%]
test_a.py::test_sub SUBFAILED[even] (i=1)                                [ 57%]
test_a.py::test_sub FAILED                                               [ 57%]
test_a.py::test_par[a b] SUBFAILED(p='a b')                              [ 71%]
test_a.py::test_par[a b] FAILED                                          [ 71%]
test_a.py::test_par[c] SUBPASSED(p='c PASSED d')                         [ 85%]
test_a.py::test_par[c] PASSED                                            [ 85%]
test_a.py::test_skip SUBSKIPPED[s] (no)                                  [100%]
test_a.py::test_skip PASSED                                              [100%]
"#;
    let xdist = r#"[gw1] [ 14%] SUBPASSED(i='0') test_a.py::T::test_clean 
[gw1] [ 14%] PASSED test_a.py::T::test_clean 
[gw0] [ 28%] SUBFAILED[a - b] (i=1) test_a.py::T::test_msg 
[gw0] [ 28%] FAILED test_a.py::T::test_msg 
[gw1] [ 42%] SUBFAILED(i=1) test_a.py::T::test_u 
[gw1] [ 42%] PASSED test_a.py::T::test_u 
[gw0] [ 57%] SUBFAILED[even] (i=1) test_a.py::test_sub 
[gw0] [ 57%] FAILED test_a.py::test_sub 
[gw0] [ 71%] SUBFAILED(p='a b') test_a.py::test_par[a b] 
[gw0] [ 71%] FAILED test_a.py::test_par[a b] 
[gw0] [ 85%] PASSED test_a.py::test_par[c] 
[gw0] [100%] PASSED test_a.py::test_skip 
"#;
    let progress = "test_a.py .F.uFuF..                                                      [100%]\n";
    let plugin = r#"test_a.py::T::test_clean PASSED                                          [ 14%]
test_a.py::T::test_msg FAILED                                            [ 28%]
test_a.py::T::test_u PASSED                                              [ 42%]
test_a.py::test_sub [even] (i=0) SUBPASS                                 [ 57%]
test_a.py::test_sub [even] (i=1) SUBFAIL                                 [ 57%]
test_a.py::test_sub PASSED                                               [ 57%]
test_a.py::test_par[a b] (p='a b') SUBFAIL                               [ 71%]
test_a.py::test_par[a b] PASSED                                          [ 71%]
test_a.py::test_par[c] (p='c PASSED d') SUBPASS                          [ 85%]
test_a.py::test_par[c] PASSED                                            [ 85%]
test_a.py::test_skip [s] SUBSKIP (no)                                    [100%]
test_a.py::test_skip PASSED                                              [100%]
"#;
    // The plugin (pytest < 9) lets a test with failed subtests pass, and puts the words last.
    let plugin_sections = Regex::new(r"(?m)^SUBFAILED(\S.*?[\])]) (test_a)").unwrap();
    let plugin_sections = plugin_sections.replace_all(SUBTEST_SECTIONS, "$1 SUBFAIL $2");
    let plugin_sections = Regex::new(r"(?m)^FAILED test_a.py::test_.*\n").unwrap().replace_all(&plugin_sections, "");
    let plugin_sections = Regex::new(r"(?m)^_+ test_\S+(?: b\])? _+\ncontains 1 failed subtest\n")
        .unwrap()
        .replace_all(&plugin_sections, "");
    let total = "============== 5 failed, 6 passed, 4 subtests passed in 0.06s ==============\n";
    let runs = [
        format!("{verbose}{sections}"),
        format!("{xdist}{sections}"),
        format!("{progress}{sections}"),
        format!("{plugin}{plugin_sections}{total}"),
    ];
    for run in runs {
        let r = parse(&cfg("pytest", "pytest", &[]), &run);
        let mut failed: Vec<String> = r.failed_paths().iter().map(|p| pytest_node_id(p)).collect();
        failed.sort();
        let want =
            ["test_a.py::T::test_msg", "test_a.py::T::test_u", "test_a.py::test_par[a b]", "test_a.py::test_sub"];
        assert_eq!(failed, want, "{run}");
        let output = |p: &[&str]| r.output(at(&r, p).unwrap()).join("\n");
        let line = |p: &[&str]| r.get(at(&r, p).unwrap()).unwrap().location.as_ref().and_then(|l| l.line);
        let u = output(&["test_a.py", "T", "test_u"]);
        assert!(u.starts_with("T.test_u (i=1)") && u.contains("1 == 1"), "{u}");
        assert_eq!(line(&["test_a.py", "T", "test_u"]), Some(7));
        let msg = output(&["test_a.py", "T", "test_msg"]);
        for part in ["T.test_msg [a - b] (i=1)", "boom - x", "AssertionError: own"] {
            assert!(msg.contains(part), "{part} in {msg}");
        }
        assert!(output(&["test_a.py", "test_sub"]).contains("assert 1 != 1"));
        assert!(output(&["test_a.py", "test_par", "[a b]"]).contains("'a b' == 'c'"));
        assert_eq!(line(&["test_a.py", "test_par", "[a b]"]), Some(35));
        // Subtests aren't tests of their own: 7 tests ran.
        assert_eq!(r.counts(), Counts { passed: 3, failed: 4, skipped: 0, running: 0 }, "{run}");
    }
}

#[test]
fn pytest_subtests_that_did_not_fail_leave_their_test_alone() {
    let c = cfg("pytest", "pytest", &[]);
    let r = parse(
        &c,
        "test_a.py::test_ok SUBPASSED[a PASSED b]   [ 50%]\ntest_a.py::test_ok SUBSKIPPED[s] (no)   [ 50%]\ntest_a.py::test_ok SUBXFAIL(i=1) (known)   [ 50%]\ntest_a.py::test_ok SKIPPED (later)   [ 50%]\ntest_a.py::test_case[x SUBFAILED(i=1)] PASSED   [100%]\n",
    );
    assert_eq!(own(&r, &["test_a.py", "test_ok"]), Some(Status::Skipped));
    assert_eq!(own(&r, &["test_a.py", "test_case", "[x SUBFAILED(i=1)]"]), Some(Status::Passed));
    assert_eq!(r.nodes.len(), 4);
    // Skipped after a failed subtest: one failed test.
    let r = parse(
        &c,
        "test_a.py::test_x SUBFAILED(i=1)   [ 50%]\ntest_a.py::test_x SKIPPED (later)   [ 50%]\ntest_a.py::test_y PASSED   [100%]\n=== 1 failed, 1 passed, 1 skipped in 0.01s ===\n",
    );
    assert_eq!(r.counts(), Counts { passed: 1, failed: 1, skipped: 0, running: 0 });
    // Printed text (`-s`) and commands name no test or file.
    let r = parse(
        &c,
        "test_a.py::test_x working... SUBFAILED(i=1)\ntest_a.py::test_x working... (i=1) SUBFAIL\nrun.py -F\nmanage.py -x\ntest_a.py::test_x FAILED\n",
    );
    assert_eq!(r.nodes.len(), 2);
}

#[test]
fn a_pytest_file_may_start_with_any_letter() {
    assert_eq!(py_split("\u{65e5}\u{672c}.py"), ["\u{65e5}\u{672c}.py"]);
    assert_eq!(py_split("\u{65e5}.py::test_x[a]"), ["\u{65e5}.py", "test_x", "[a]"]);
}

#[test]
fn pytest_subtests_of_one_name_in_two_files_go_to_their_own_test() {
    let section = |f: &str| format!("____ test_sub (i=1) ____\nE   from {f}\n\n{f}:3: AssertionError\n");
    let run = format!(
        "a.py u.   [ 50%]\nb.py u.   [100%]\n=== FAILURES ===\n{}{}=== short test summary info ===\nSUBFAILED(i=1) a.py::test_sub - from a.py\nSUBFAILED(i=1) b.py::test_sub - from b.py\n=== 2 failed, 2 passed in 0.01s ===\n",
        section("a.py"),
        section("b.py")
    );
    let r = parse(&cfg("pytest", "pytest", &[]), &run);
    for f in ["a.py", "b.py"] {
        let output = r.output(at(&r, &[f, "test_sub"]).unwrap()).join("\n");
        assert!(output.contains(&format!("from {f}")), "{output}");
    }
    assert_eq!(r.counts(), Counts { passed: 0, failed: 2, skipped: 0, running: 0 });
}

#[test]
fn pytest_progress_letters_of_reruns_and_unnamed_subtests() {
    let c = cfg("pytest", "pytest", &[]);
    let r = parse(&c, "a.py R..   [ 50%]\nb.py RRF   [ 75%]\nc.py Rs   [ 90%]\nd.py u.   [100%]\n");
    let state = |f: &str| at(&r, &[f]).and_then(|i| r.get(i).unwrap().own);
    assert_eq!(["a.py", "b.py", "c.py"].map(state), [Status::Passed, Status::Failed, Status::Skipped].map(Some));
    assert!(at(&r, &["d.py"]).is_none());
    let r = parse(
        &c,
        "a.py::test_x FAILED   [100%]\n=== FAILURES ===\n____ test_x ____\n--- Captured stdout call ---\nsetup.py -\n",
    );
    assert!(r.output(at(&r, &["a.py", "test_x"]).unwrap()).iter().any(|l| l == "setup.py -"));
    // `-rA`: what a passing test printed isn't its place.
    let r = parse(
        &c,
        "a.py::test_ok PASSED   [100%]\n=== PASSES ===\n____ test_ok ____\nlib/foo.py:10: Warning: x\n=== short test summary info ===\nPASSED a.py::test_ok\n=== 1 passed in 0.01s ===\n",
    );
    let i = at(&r, &["a.py", "test_ok"]).unwrap();
    assert!(r.output(i).iter().any(|l| l.contains("lib/foo.py:10")) && r.get(i).unwrap().location.is_none());
}

#[test]
fn a_run_without_a_folder_works_in_the_project() {
    let root = Path::new("/p");
    assert_eq!(run_dir(None, Some(root)).as_deref(), Some(root));
    assert_eq!(run_dir(Some(Path::new("tests")), Some(root)).as_deref(), Some(Path::new("/p/tests")));
    assert_eq!(run_dir(Some(Path::new("/q")), Some(root)).as_deref(), Some(Path::new("/q")));
    assert_eq!(run_dir(None, None), None);
}

#[test]
fn pytest_non_verbose_failures_are_resolved_from_the_short_summary() {
    let c = cfg("pytest", "pytest", &[]);
    let r = parse(
        &c,
        "tests/test_a.py .F\n=== FAILURES ===\n___ test_two[1.5] ___\n\nE   boom\ntests/test_a.py:4: Error\n=== short test summary info ===\nFAILED tests/test_a.py::test_two[1.5] - boom\n=== 1 failed, 1 passed in 0.01s ===\n",
    );
    let i = at(&r, &["tests/test_a.py", "test_two", "[1.5]"]).unwrap();
    assert_eq!(r.get(i).unwrap().own, Some(Status::Failed));
    assert_eq!(r.get(i).unwrap().location.as_ref().and_then(|l| l.line), Some(4));
}

#[test]
fn pytest_results_keep_a_file_path_with_spaces() {
    let c = cfg("pytest", "pytest", &[]);
    let r = parse(
        &c,
        "integration tests/test_api.py::test_ok PASSED [ 50%]\nintegration tests/test_api.py::TestA::test_b[x y] FAILED [100%]\n=== short test summary info ===\nFAILED integration tests/test_api.py::TestA::test_b[x y] - boom\n=== 1 failed, 1 passed in 0.01s ===\n",
    );
    assert_eq!(own(&r, &["integration tests/test_api.py", "test_ok"]), Some(Status::Passed));
    assert_eq!(own(&r, &["integration tests/test_api.py", "TestA", "test_b", "[x y]"]), Some(Status::Failed));
}

#[test]
fn a_pytest_failure_in_a_folder_with_a_space_has_its_line() {
    let c = cfg("pytest", "pytest", &[]);
    let r = parse(
        &c,
        "мои тесты/test_a.py::test_b FAILED [ 50%]\nмои тесты/test_a.py::test_c SUBFAILED[a b] (i=1) [100%]\n=== FAILURES ===\n___ test_b ___\n\nE   x.py:1: not here\n\nмои тесты/test_a.py:4: Error\n=== short test summary info ===\nFAILED мои тесты/test_a.py::test_b - boom\nSUBFAILED[a b] (i=1) мои тесты/test_a.py::test_c - boom\n=== 2 failed in 0.01s ===\n",
    );
    let i = at(&r, &["мои тесты/test_a.py", "test_b"]).unwrap();
    let place = r.get(i).unwrap().location.clone().unwrap();
    assert_eq!((place.path.as_str(), place.line), ("мои тесты/test_a.py", Some(4)));
    assert_eq!(own(&r, &["мои тесты/test_a.py", "test_c"]), Some(Status::Failed));
    assert_eq!(r.roots.len(), 1);
}

#[test]
fn pytest_cases_are_shown_as_written_and_rerun_by_their_id() {
    let id = r"tests/test_a.py::test_user[\u0438\u043c\u044f \n \xe9]";
    let c = cfg("pytest", "python", &["-m", "pytest", "tests/unit", "-n", "4", "-x", "other/dir", "--ds", "a.b"]);
    let r = parse(&c, &format!("{id} FAILED [100%]\n=== 1 failed in 0.01s ===\n"));
    let i = at(&r, &["tests/test_a.py", "test_user", r"[\u0438\u043c\u044f \n \xe9]"]).unwrap();
    assert_eq!(r.get(i).unwrap().name, r"[имя \n é]");
    // A folder among the arguments would run everything in it again.
    assert_eq!(rerun_args(&c, &r), ["-m", "pytest", "-n", "4", "-x", "--ds", "a.b", id]);
}

#[test]
fn a_surefire_failure_is_not_added_to_the_test_before_it() {
    for next in [
        "[ERROR] com.acme.OrderTest.add(int)[1] -- Time elapsed: 0.01 s <<< FAILURE!",
        "[ERROR] com.acme.OrderTest.adds two numbers -- Time elapsed: 1,200.25 s <<< ERROR!",
        "[ERROR] com.acme.LegacyTest.old[1: v.2 (x)] -- Time elapsed: 0 s <<< FAILURE!",
        "[ERROR] com.acme.OrderTest.info(TestInfo)  Time elapsed: 0.01 s  <<< FAILURE!",
        "adds two numbers(com.acme.OrderTest)  Time elapsed: 0.01 sec  <<< FAILURE!",
    ] {
        let mut parser = JvmParser::default();
        let mut output = Vec::new();
        for line in [
            "[ERROR] com.acme.OrderTest.plain -- Time elapsed: 1,200.25 s <<< FAILURE!",
            "java.lang.AssertionError: plain",
            next,
            "java.lang.AssertionError: other",
        ] {
            for event in parser.feed(line) {
                match event {
                    Event::Output { path, line } => output.push((path.join("."), line)),
                    Event::Result { ms, .. } => assert_eq!(ms, Some(1_200_250.0), "{next}"),
                    _ => {}
                }
            }
        }
        let plain = ("com.acme.OrderTest.plain".to_owned(), "java.lang.AssertionError: plain".to_owned());
        assert_eq!(output, [plain], "{next}");
    }
}

#[test]
fn gradle_logging_and_surefire_reports_are_read_and_rerun() {
    let c = cfg("gradle", "./gradlew", &["test", "--tests", "Old"]);
    let r = parse(
        &c,
        "> Task :test\n\nOrderControllerTest > shouldListOrders() PASSED\n\nOrderControllerTest > shouldCreateOrder() FAILED\n    org.opentest4j.AssertionFailedError at OrderControllerTest.kt:22\n\nOrderControllerTest > Paging > firstPage() SKIPPED\n\n3 tests completed, 1 failed, 1 skipped\n",
    );
    assert_eq!(own(&r, &["OrderControllerTest", "shouldListOrders"]), Some(Status::Passed));
    assert_eq!(own(&r, &["OrderControllerTest", "Paging", "firstPage"]), Some(Status::Skipped));
    let i = at(&r, &["OrderControllerTest", "shouldCreateOrder"]).unwrap();
    let loc = r.get(i).unwrap().location.clone().unwrap();
    assert_eq!((loc.path.as_str(), loc.line, loc.by_name), ("OrderControllerTest.kt", Some(22), true));
    assert_eq!(r.counts(), Counts { passed: 1, failed: 1, skipped: 1, running: 0 });
    assert_eq!(rerun_args(&c, &r), ["test", "--tests", "OrderControllerTest.shouldCreateOrder"]);

    let m = cfg("maven", "mvn", &["test"]);
    let r = parse(
        &m,
        "[INFO] Running com.acme.OrderTest\n[ERROR] Tests run: 2, Failures: 1, Errors: 0, Skipped: 0, Time elapsed: 0.05 s <<< FAILURE! -- in com.acme.OrderTest\n[ERROR] com.acme.OrderTest.shouldTotal -- Time elapsed: 0.01 s <<< FAILURE!\norg.opentest4j.AssertionFailedError: expected: <3> but was: <2>\n\tat org.junit.jupiter.api.AssertionUtils.fail(AssertionUtils.java:151)\n\tat com.acme.OrderTest.shouldTotal(OrderTest.java:31)\n\n[INFO] Tests run: 1, Failures: 0, Errors: 0, Skipped: 0, Time elapsed: 0.01 s -- in com.acme.UserTest\n[ERROR] Tests run: 3, Failures: 1, Errors: 0, Skipped: 0\n",
    );
    assert_eq!(own(&r, &["com.acme.UserTest"]), Some(Status::Passed));
    let i = at(&r, &["com.acme.OrderTest", "shouldTotal"]).unwrap();
    let loc = r.get(i).unwrap().location.clone().unwrap();
    assert_eq!((loc.path.as_str(), loc.line), ("com/acme/OrderTest.java", Some(31)));
    assert_eq!(r.counts(), Counts { passed: 2, failed: 1, skipped: 0, running: 0 });
    assert_eq!(rerun_args(&m, &r), ["test", "-Dtest=com.acme.OrderTest#shouldTotal"]);
}

const JEST: &str = "PASS src/math.test.ts\n  math\n    \u{2713} adds (2 ms)\n    nested\n      \u{2713} deep (1 ms)\n  \u{2713} top level\n\nFAIL src/order.test.ts (5.2 s)\n  orders\n    \u{2713} lists (3 ms)\n    \u{2715} creates (12 ms)\n    \u{25cb} skipped later\n\n  \u{25cf} orders \u{203a} creates\n\n    expect(received).toBe(expected) // Object.is equality\n\n    Expected: 2\n    Received: 1\n\n      at Object.<anonymous> (node_modules/expect/build/index.js:1:1)\n      at Object.<anonymous> (src/order.test.ts:14:21)\n\nTest Suites: 1 failed, 1 passed, 2 total\nTests:       1 failed, 1 skipped, 4 passed, 6 total\nSnapshots:   0 total\nTime:        6.1 s\n";

#[test]
fn jest_describe_blocks_nest_by_indentation_and_failures_link_to_the_project_frame() {
    let c = cfg("npm", "npx", &["jest"]);
    let r = parse(&c, JEST);
    assert_eq!(own(&r, &["src/math.test.ts", "math", "adds"]), Some(Status::Passed));
    assert_eq!(at(&r, &["src/math.test.ts", "math", "adds"]).and_then(|i| r.get(i)?.ms), Some(2.));
    assert_eq!(own(&r, &["src/math.test.ts", "math", "nested", "deep"]), Some(Status::Passed));
    assert_eq!(own(&r, &["src/math.test.ts", "top level"]), Some(Status::Passed));
    assert_eq!(own(&r, &["src/order.test.ts", "orders", "skipped later"]), Some(Status::Skipped));
    let i = at(&r, &["src/order.test.ts", "orders", "creates"]).unwrap();
    let loc = r.get(i).unwrap().location.clone().unwrap();
    assert_eq!((loc.path.as_str(), loc.line, loc.col), ("src/order.test.ts", Some(14), Some(21)));
    assert!(r.output(i).iter().any(|l| l.contains("Expected: 2")));
    assert_eq!(r.counts(), Counts { passed: 4, failed: 1, skipped: 1, running: 0 });
    assert_eq!(r.total_ms(), Some(6100.));
    assert_eq!(
        rerun_args(&c, &r),
        ["jest", "--", "src/order.test.ts", "-t", "^(?:orders creates)$"]
            .map(String::from)
            .iter()
            .filter(|a| *a != "--")
            .cloned()
            .collect::<Vec<_>>()
    );
}

#[test]
fn vitest_failure_headers_and_flat_verbose_lines_are_read() {
    let c = cfg("npm", "npx", &["vitest", "run"]);
    let r = parse(
        &c,
        " \u{2713} src/a.test.ts > suite > fine 2ms\n FAIL  src/b.test.ts > Cart > removes item\nAssertionError: x\n \u{276f} src/b.test.ts:5:13\n\u{23af}\u{23af}\u{23af}\n Tests  1 failed | 1 passed (2)\n   Duration  1.5s\n",
    );
    assert_eq!(own(&r, &["src/a.test.ts", "suite", "fine"]), Some(Status::Passed));
    let i = at(&r, &["src/b.test.ts", "Cart", "removes item"]).unwrap();
    assert_eq!(r.get(i).unwrap().location.as_ref().and_then(|l| l.line), Some(5));
    assert_eq!(r.counts(), Counts { passed: 1, failed: 1, skipped: 0, running: 0 });
}

#[test]
fn vitests_notes_after_a_duration_are_not_part_of_the_name() {
    let c = cfg("npm", "npx", &["vitest", "run"]);
    let r = parse(
        &c,
        " RUN  v3.2.4 /p\n\n \u{276f} src/a.test.ts (4 tests | 1 failed) 816ms 13 MB heap used\n   \u{2713} Cart > flaky 3ms (retry x1)\n   \u{2713} Cart > both 2ms (retry x4) (repeat x1)\n   \u{2713} Cart > waits (retry x2) 0ms\n   \u{d7} Cart > always fails 1ms (retry x2)\n     \u{2192} expected 1 to be 2\n\n FAIL  src/a.test.ts > Cart > always fails\nAssertionError: expected 1 to be 2\n",
    );
    for name in ["flaky", "both", "waits (retry x2)"] {
        assert_eq!(own(&r, &["src/a.test.ts", "Cart", name]), Some(Status::Passed), "{name}");
    }
    assert_eq!(r.failed_paths(), [["src/a.test.ts", "Cart", "always fails"]]);
    assert_eq!(r.counts(), Counts { passed: 3, failed: 1, skipped: 0, running: 0 });

    // Titles that look like those notes stay.
    let r = parse(
        &c,
        " RUN  v5.0.5 /p\n\n \u{2713} src/a.test.ts > waits 5ms [fast] 1ms\n \u{2713} src/a.test.ts > caps at 12 MB heap used 1ms 11 MB heap used\n \u{2193} src/a.test.ts > waits 5ms [slow] 0ms [not today]\n \u{2193} src/a.test.ts > parses [1, 2]\n",
    );
    for (name, status) in [
        ("waits 5ms [fast]", Status::Passed),
        ("caps at 12 MB heap used", Status::Passed),
        ("waits 5ms [slow]", Status::Skipped),
        ("parses [1, 2]", Status::Skipped),
    ] {
        assert_eq!(own(&r, &["src/a.test.ts", name]), Some(status), "{name}");
    }
}

#[test]
fn module_tasks_name_the_folders_of_their_xml_reports() {
    let c = cfg("gradle", "./gradlew", &["-Pa=b", ":core:model:test", "--tests", "X", ":app:test", ":test", "test"]);
    assert_eq!(gradle_test_modules(&c, ""), ["core/model", "app", ""]);
    assert_eq!(gradle_test_modules(&c, "gshop"), ["gshop/core/model", "gshop/app", "gshop"]);
    let root = cfg("gradle", "gradle", &["test", "--tests", "shop.CartSpec", "-x", "lint"]);
    assert_eq!(gradle_test_modules(&root, "/p/shop"), ["/p/shop"]);
    let (feed, _wake) = Shared::new(&c);
    let case = |name: &str, status| ide_run::junit::TestCaseReport {
        class_name: "shop.core.model.MoneyTest".into(),
        name: name.into(),
        method: false,
        status,
        duration_ms: Some(3.0),
        message: None,
        output: None,
        stdout: None,
    };
    let mut shared = feed.lock();
    shared.finish(Some(0));
    assert_eq!(shared.results.counts(), Counts::default());
    shared.add_reports(vec![
        case("addsCents", ide_run::junit::TestCaseStatus::Passed),
        case("fails", ide_run::junit::TestCaseStatus::Failed),
    ]);
    assert_eq!(shared.results.counts(), Counts { passed: 1, failed: 1, skipped: 0, running: 0 });
}

#[test]
fn a_line_of_stderr_does_not_split_a_record_on_stdout() {
    let (feed, _wake) = Shared::new(&cfg("swiftpm", "swift", &["test"]));
    let mut shared = feed.lock();
    let id = "M.S/fails()/A.swift:3:4";
    shared.push(&format!(r#"{{"kind":"event","payload":{{"kind":"testStarted","testID":"{id}"}},"version":0}}"#));
    shared.push("\n");
    let issue = format!(
        r#"{{"kind":"event","payload":{{"kind":"issueRecorded","issue":{{"isKnown":false}},"testID":"{id}"}},"version":0}}"#
    );
    let (head, tail) = issue.split_at(issue.len() / 2);
    shared.push(head);
    shared.push_from(true, "diagnostic on stderr\n");
    shared.push(&format!("{tail}\n"));
    shared.push(&format!(r#"{{"kind":"event","payload":{{"kind":"testEnded","testID":"{id}"}},"version":0}}"#));
    shared.push("\n");
    shared.finish(Some(1));
    assert_eq!(shared.results.state_of(&["M", "S", "fails()"].map(String::from)), Some(Status::Failed));
}

#[test]
fn an_unfinished_line_is_bounded() {
    let (feed, _wake) = Shared::new(&cfg("cargo", "cargo", &["test"]));
    let mut shared = feed.lock();
    let chunk = "x".repeat(64 * 1024);
    for _ in 0..(MAX_LINE / chunk.len() + 4) {
        shared.push(&chunk);
        assert!(shared.pending[0].len() <= MAX_LINE + chunk.len());
    }
    shared.push("\ntest a ... ok\n");
    assert_eq!(shared.results.state_of(&["a".to_owned()]), Some(Status::Passed));
}

#[test]
fn swift_results_without_a_folder_of_their_own_are_rooted_in_the_projects_package() {
    let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app");
    let config = cfg("swiftpm", "swift", &["test"]);
    assert!(config.cwd.is_none());
    let dir = run_dir(config.cwd.as_deref(), Some(&package));
    let (feed, _wake) = Shared::in_dir(&config, dir.as_deref());
    let mut shared = feed.lock();
    shared.push(include_str!("../../../tests/fixtures/swift-test-linux.txt"));
    shared.finish(Some(1));
    let xc = ["TallyTests", "TallyXCTests", "testTotalAddsPrices"].map(String::from);
    let st = ["TallyTests", "TallySuite", "addsPrices()"].map(String::from);
    assert_eq!(shared.results.state_of(&xc), Some(Status::Passed));
    assert_eq!(shared.results.state_of(&st), Some(Status::Passed));
    let rows = shared.results.rows(true, true, &Default::default());
    let roots: Vec<&str> = rows
        .iter()
        .filter(|(_, depth)| *depth == 0)
        .filter_map(|(i, _)| Some(shared.results.get(*i)?.name.as_str()))
        .collect();
    assert_eq!(roots, ["TallyTests"], "XCTest and Swift Testing in one tree");
    assert_eq!(shared.cwd, package.to_string_lossy());
}

#[test]
fn xml_reports_add_the_tests_a_gradle_log_left_out() {
    let c = cfg("gradle", "./gradlew", &[":core:model:test"]);
    let (feed, _wake) = Shared::new(&c);
    let case = |name: &str, status| ide_run::junit::TestCaseReport {
        class_name: "shop.core.model.MoneyTest".into(),
        name: name.into(),
        method: false,
        status,
        duration_ms: Some(3.0),
        message: None,
        output: None,
        stdout: None,
    };
    let mut shared = feed.lock();
    shared.results.apply(vec![result(vec!["MoneyTest".into(), "addsCents".into()], Status::Failed, None)]);
    shared.finish(Some(1));
    shared.add_reports(vec![
        case("addsCents", ide_run::junit::TestCaseStatus::Failed),
        case("formats", ide_run::junit::TestCaseStatus::Passed),
        case("later", ide_run::junit::TestCaseStatus::Skipped),
    ]);
    assert_eq!(shared.results.counts(), Counts { passed: 1, failed: 1, skipped: 1, running: 0 });
    assert_eq!(shared.results.rows(true, true, &Default::default()).len(), 5);
}

#[test]
fn frameworks_are_told_from_kind_and_command() {
    let f = |k, c, a: &[&str]| framework_of(&cfg(k, c, a));
    assert_eq!(f("go", "go", &["test"]), Some(Framework::Go));
    assert_eq!(f("go", "go", &["run", "./cmd/app"]), None);
    assert_eq!(f("go", "go", &["mod", "tidy"]), None);
    assert_eq!(f("", "python", &["-m", "pytest"]), Some(Framework::Pytest));
    assert_eq!(f("python", "uv", &["run", "pytest", "-x"]), Some(Framework::Pytest));
    assert_eq!(f("python", ".venv/bin/python", &["-X", "dev", "-m", "pytest"]), Some(Framework::Pytest));
    // A program has no tests to show, whatever it is given.
    let program = |args: &[&str]| framework_of(&RunConfig { is_test: false, ..cfg("python", "python3", args) });
    assert_eq!(program(&["/home/me/loop.py", "pytest"]), None);
    assert_eq!(program(&["-m", "app"]), None);
    assert_eq!(program(&["-c", "import sys; sys.exit(0)"]), None);
    assert_eq!(program(&["-m", "pytest"]), Some(Framework::Pytest));
    assert_eq!(f("", "./gradlew", &["test"]), Some(Framework::Jvm));
    assert_eq!(f("", "npx", &["vitest"]), Some(Framework::Js));
    assert_eq!(f("", "make", &["test"]), None);
}

#[test]
fn node_test_mocha_and_jasmine_read_records_and_rerun_by_full_name() {
    let mut script = cfg("npm", "npm", &["run", "test"]);
    script.extras.test_runner = Some("node-test".into());
    assert_eq!(framework_of(&script), Some(Framework::NodeTest));
    assert_eq!(framework_of(&cfg("node", "node", &["--test", "test/a.js"])), Some(Framework::NodeTest));
    assert_eq!(framework_of(&cfg("node", "node", &["server.js", "--test"])), None);
    assert_eq!(framework_of(&cfg("node", "/p/node_modules/.bin/mocha", &["test/a.js"])), Some(Framework::Mocha));
    assert_eq!(framework_of(&cfg("node", "npx", &["jasmine", "spec/a.js"])), Some(Framework::Jasmine));
    assert!(with_reporting(script.clone()).env["NODE_OPTIONS"].contains("--test-reporter=spec"));

    let record =
        |path: &[&str], status: &str| format!("{}{{\"path\":{:?},\"status\":\"{status}\"}}", jsrecords::MARK, path);
    let lines = [
        "\u{25b6} inventory".to_owned(),
        record(&["test/a.js", "inventory", "counts"], "passed"),
        record(&["test/a.js", "inventory", "shipping", "refuses \"more\" (x)"], "failed"),
        record(&["test/b.js", "loads"], "failed"),
        record(&["test/b.js", "later"], "skipped"),
    ];
    let r = parse(&script, &lines.join("\n"));
    assert_eq!(own(&r, &["test/a.js", "inventory", "counts"]), Some(Status::Passed));
    assert_eq!((r.counts().passed, r.counts().failed, r.counts().skipped), (1, 2, 1));

    let node = rerun_failed(&script, &r.failed_paths()).unwrap();
    assert_eq!(node.args, ["run", "test", "--", "test/a.js", "test/b.js"]);
    assert_eq!(
        node.env["NODE_OPTIONS"],
        r#"--test-name-pattern="^(?:inventory shipping refuses \"more\" \\(x\\)|loads)$""#
    );
    let mocha = cfg("node", "npx", &["mocha", "test/a.js", "--grep", "^inventory counts$"]);
    assert_eq!(
        rerun_args(&mocha, &r),
        ["mocha", "test/a.js", "test/b.js", "--grep", r#"^(?:inventory shipping refuses "more" \(x\)|loads)$"#]
    );
    let mut jasmine = cfg("npm", "pnpm", &["run", "test"]);
    jasmine.extras.test_runner = Some("jasmine".into());
    assert_eq!(
        rerun_args(&jasmine, &r),
        [
            "run",
            "test",
            "--",
            "test/a.js",
            "test/b.js",
            r#"--filter=^(?:inventory shipping refuses "more" \(x\)|loads)(?: |$)"#
        ]
    );
}

const MINITEST_RECORDS: &str = r##"Run options: --seed 1

# Running:

@@OPENIDEA@@{"t":"start","c":"Outer::MixedTest","n":"test_pass","f":"/p/test/mixed_test.rb","l":5}
.@@OPENIDEA@@{"t":"result","c":"Outer::MixedTest","n":"test_pass","s":"passed","d":1.0765999945760996e-05,"f":"/p/test/mixed_test.rb","l":5,"m":""}
@@OPENIDEA@@{"t":"start","c":"Outer::MixedTest","n":"test_fail","f":"/p/test/mixed_test.rb","l":9}
F@@OPENIDEA@@{"t":"result","c":"Outer::MixedTest","n":"test_fail","s":"failed","d":3.638099997260724e-05,"f":"/p/test/mixed_test.rb","l":9,"m":"Expected: 4\n  Actual: 3","af":"/p/test/mixed_test.rb","al":10}
@@OPENIDEA@@{"t":"start","c":"Outer::MixedTest","n":"test_skip","f":"/p/test/mixed_test.rb","l":17}
S@@OPENIDEA@@{"t":"result","c":"Outer::MixedTest","n":"test_skip","s":"skipped","d":6.413999926735414e-06,"f":"/p/test/mixed_test.rb","l":17,"m":"later","af":"/p/test/mixed_test.rb","al":18}
@@OPENIDEA@@{"t":"start","c":"Outer::MixedTest","n":"test_error","f":"/p/test/mixed_test.rb","l":13}
E@@OPENIDEA@@{"t":"result","c":"Outer::MixedTest","n":"test_error","s":"failed","d":3.39670000357728e-05,"f":"/p/test/mixed_test.rb","l":13,"m":"RuntimeError: boom\n    test/mixed_test.rb:14:in `test_error'","af":"/p/test/mixed_test.rb","al":14}
@@OPENIDEA@@{"t":"start","c":"Outer::MixedTest","n":"test_prints","f":"/p/test/mixed_test.rb","l":21}
hello from test
.@@OPENIDEA@@{"t":"result","c":"Outer::MixedTest","n":"test_prints","s":"passed","d":6.783000003451889e-06,"f":"/p/test/mixed_test.rb","l":21,"m":""}


Finished in 0.003778s, 1323.6061 runs/s, 794.1636 assertions/s.

  1) Failure:
Outer::MixedTest#test_fail [test/mixed_test.rb:10]:
Expected: 4
  Actual: 3

5 runs, 3 assertions, 1 failures, 1 errors, 1 skips
@@OPENIDEA@@{"t":"summary","runs":5,"failures":1,"errors":1,"skips":1,"d":0.0019943469999361696}
"##;

const MINITEST_VERBOSE: &str = "Run options: -v --seed 1

# Running:

Outer::MixedTest#test_pass = 0.00 s = .
Outer::MixedTest#test_fail = 0.00 s = F
Outer::MixedTest#test_skip = 0.00 s = S
Outer::MixedTest#test_error = 0.00 s = E
Outer::MixedTest#test_prints = hello from test
0.00 s = .

Finished in 0.006555s, 762.7835 runs/s, 457.6701 assertions/s.

  1) Failure:
Outer::MixedTest#test_fail [test/mixed_test.rb:10]:
Expected: 4
  Actual: 3

  2) Skipped:
Outer::MixedTest#test_skip [test/mixed_test.rb:18]:
later

  3) Error:
Outer::MixedTest#test_error:
RuntimeError: boom
    /usr/lib/ruby/3.3.0/minitest/test.rb:94:in `block in run'
    test/mixed_test.rb:14:in `test_error'

5 runs, 3 assertions, 1 failures, 1 errors, 1 skips
";

fn location(r: &Results, path: &[&str]) -> Option<(String, Option<u32>)> {
    let target = r.get(at(r, path)?)?.location.clone()?;
    Some((target.path, target.line))
}

fn ruby_tree_is_checked(r: &Results, file: &str) {
    let t = |n: &'static str| ["Outer::MixedTest", n];
    assert_eq!(own(r, &t("test_pass")), Some(Status::Passed));
    assert_eq!(own(r, &t("test_fail")), Some(Status::Failed));
    assert_eq!(own(r, &t("test_error")), Some(Status::Failed));
    assert_eq!(own(r, &t("test_skip")), Some(Status::Skipped));
    assert_eq!(own(r, &t("test_prints")), Some(Status::Passed));
    assert_eq!(location(r, &t("test_fail")), Some((file.to_owned(), Some(10))), "the failed assertion");
    assert_eq!(location(r, &t("test_error")), Some((file.to_owned(), Some(14))), "the error's frame in the test");
    let fail = r.get(at(r, &t("test_fail")).unwrap()).unwrap();
    assert!(fail.output.iter().any(|l| l.contains("Expected: 4")), "{:?}", fail.output);
    assert_eq!(r.summary.map(|s| (s.0, s.1, s.2)), Some((2, 2, 1)));
}

#[test]
fn minitest_reporter_records_become_the_tree_with_failure_locations() {
    let c = cfg("rake", "bundle", &["exec", "rake", "test"]);
    assert!(recognised(&c));
    let r = parse(&c, MINITEST_RECORDS);
    ruby_tree_is_checked(&r, "/p/test/mixed_test.rb");
    assert_eq!(location(&r, &["Outer::MixedTest", "test_pass"]), Some(("/p/test/mixed_test.rb".into(), Some(5))));
    // The failure sections that follow the records add nothing.
    assert_eq!(r.get(at(&r, &["Outer::MixedTest", "test_fail"]).unwrap()).unwrap().output.len(), 2);
}

#[test]
fn minitest_verbose_output_alone_gives_the_same_tree() {
    let r = parse(&cfg("ruby", "ruby", &["-Itest", "test/mixed_test.rb", "-v"]), MINITEST_VERBOSE);
    ruby_tree_is_checked(&r, "test/mixed_test.rb");
    let prints = r.get(at(&r, &["Outer::MixedTest", "test_prints"]).unwrap()).unwrap();
    assert_eq!(prints.output, ["hello from test"]);
}

#[test]
fn a_ruby_script_is_no_test_run() {
    let mut script = cfg("ruby", "ruby", &["bin/tool"]);
    script.is_test = false;
    assert!(!recognised(&script));
    assert_eq!(with_reporting(script.clone()).args, script.args);
}

#[test]
fn reporter_records_never_reach_the_console_even_split_across_chunks() {
    let mut whole = RecordFilter::default();
    assert_eq!(whole.filter(MINITEST_RECORDS).matches(RECORD_MARK).count(), 0);
    for size in [1, 3, 7, 13, 64] {
        let mut f = RecordFilter::default();
        let mut out = String::new();
        let chars: Vec<char> = MINITEST_RECORDS.chars().collect();
        for chunk in chars.chunks(size) {
            out.push_str(&f.filter(&chunk.iter().collect::<String>()));
        }
        out.push_str(&f.flush());
        assert!(!out.contains("OPENIDEA") && !out.contains("\"t\":"), "{size}: {out}");
        assert!(out.contains("\n.\n") || out.contains(".\nF"), "the progress marks stay: {out}");
        assert!(out.contains("hello from test\n") && out.contains("5 runs, 3 assertions"), "{out}");
    }
    let mut f = RecordFilter::default();
    assert_eq!(f.filter("price @@ 3"), "price @@ 3");
    assert_eq!(f.filter("total @@OPEN"), "total ");
    assert_eq!(f.flush(), "@@OPEN");
    let plain = "report @@OPENIDEA@@not a record\n@@OPENIDEA@@{\"t\":\"other\"}\n";
    assert_eq!(f.filter(plain), plain);
    assert_eq!(f.filter("support@"), "support");
    assert_eq!(f.flush(), "@");
}

#[test]
fn ruby_reporter_uses_stdout_even_when_stderr_interrupts_a_record() {
    let (feed, _rx) = Shared::new(&cfg("rspec", "rspec", &["spec"]));
    let mut shared = feed.lock();
    shared.push("@@OPENIDEA@@{\"t\":\"result\",\"p\":[\"Book\",\"title\"],");
    shared.push_from(true, "warning\n@@OPENIDEA@@{\"t\":\"summary\",\"runs\":4}\n");
    shared.push("\"s\":\"failed\",\"m\":\"wrong title\"}\n");
    shared.finish(Some(1));
    assert_eq!(own(&shared.results, &["Book", "title"]), Some(Status::Failed));
    assert!(shared.results.summary.is_none());
}

#[test]
fn minitest_runs_get_verbose_output_unless_they_chose() {
    let args = |c: RunConfig| with_reporting(c).args;
    assert_eq!(args(cfg("rake", "rake", &["test"])), ["test", "TESTOPTS=-v"]);
    assert_eq!(
        args(cfg("rake", "rake", &["test", "TESTOPTS=--name=A#test_x"])),
        ["test", "TESTOPTS=--name=A#test_x -v"]
    );
    assert_eq!(args(cfg("rake", "rake", &["test", "TESTOPTS=--verbose"])), ["test", "TESTOPTS=--verbose"]);
    assert_eq!(args(cfg("ruby", "ruby", &["-Itest", "t.rb"])), ["-Itest", "t.rb", "-v"]);
    assert_eq!(args(cfg("rspec", "rspec", &[])), Vec::<String>::new());
}

#[test]
fn malformed_records_neither_overflow_nor_nest_without_end() {
    let big = format!("{{\"t\":\"summary\",\"runs\":1,\"failures\":{},\"errors\":1,\"skips\":{}}}", u32::MAX, u32::MAX);
    let (_, record) = ruby_record(&format!("{RECORD_MARK}{big}")).unwrap();
    match from_record(record).as_slice() {
        [Event::Summary { passed, failed, .. }] => assert_eq!((*passed, *failed), (0, u32::MAX)),
        other => panic!("{}", other.len()),
    }
    let deep = format!("{{\"t\":\"start\",\"p\":{:?}}}", vec!["g"; 10_000]);
    assert!(ruby_record(&format!("{RECORD_MARK}{deep}")).is_none());
}

#[test]
fn rerun_failed_minitest_tests_by_name() {
    let r = parse(&cfg("rake", "rake", &["test"]), MINITEST_RECORDS);
    let rake = cfg("rake", "bundle", &["exec", "rake", "test", "TESTOPTS=-v --name=Old#test_y"]);
    let name = "--name=/^(Outer::MixedTest#test_fail|Outer::MixedTest#test_error)$/";
    // Rake's shell is cmd on Windows.
    let opts = if cfg!(windows) { format!("TESTOPTS=-v \"{name}\"") } else { format!("TESTOPTS=-v '{name}'") };
    assert_eq!(rerun_args(&rake, &r), ["exec", "rake", "test", opts.as_str()]);
    let runner = cfg("ruby", "ruby", &["-Ilib", "-Itest", "-e", "RUNNER", "test", "-v"]);
    assert_eq!(
        rerun_args(&runner, &r).last().unwrap(),
        "--name=/^(Outer::MixedTest#test_fail|Outer::MixedTest#test_error)$/"
    );
    let one = rerun_failed(&cfg("rake", "rake", &["test"]), &[vec!["A::BTest".into(), "test_x".into()]]).unwrap();
    assert_eq!(one.args, ["test", "TESTOPTS=--name=A::BTest#test_x"]);
    // A Minitest spec's group is the class name, spaces and quotes included; the shell Rake runs reads it whole.
    let spec = vec!["Customer's cart".to_owned(), "test_0001_totals".to_owned()];
    let kept = cfg("rake", "rake", &["test", "TESTOPTS=-v --seed='1 2' --name=Old#test_y"]);
    let args = rerun_failed(&kept, &[spec]).unwrap().args;
    if cfg!(unix) {
        assert_eq!(args, ["test", "TESTOPTS=-v '--seed=1 2' '--name=Customer'\\''s cart#test_0001_totals'"]);
    }
    assert_eq!(
        rake_words(&args[1]["TESTOPTS=".len()..]),
        ["-v", "--seed=1 2", "--name=Customer's cart#test_0001_totals"]
    );
}

const RSPEC_RECORDS: &str = r##"@@OPENIDEA@@{"t":"group","p":["Shelf::Book"],"f":"/p/spec/book_spec.rb","l":5}
@@OPENIDEA@@{"t":"start","p":["Shelf::Book","strips the title"],"f":"/p/spec/book_spec.rb","l":8}
.@@OPENIDEA@@{"t":"result","p":["Shelf::Book","strips the title"],"s":"passed","d":0.000391046,"m":"","f":"/p/spec/book_spec.rb","l":8}
@@OPENIDEA@@{"t":"group","p":["Shelf::Book","#classic?"],"f":"/p/spec/book_spec.rb","l":12}
@@OPENIDEA@@{"t":"start","p":["Shelf::Book","#classic?","is true after fifty years"],"f":"/p/spec/book_spec.rb","l":13}
.@@OPENIDEA@@{"t":"result","p":["Shelf::Book","#classic?","is true after fifty years"],"s":"passed","d":0.000228483,"m":"","f":"/p/spec/book_spec.rb","l":13}
@@OPENIDEA@@{"t":"group","p":["Shelf::Book","when OPENIDEA_FAIL is set"],"f":"/p/spec/book_spec.rb","l":22}
@@OPENIDEA@@{"t":"start","p":["Shelf::Book","when OPENIDEA_FAIL is set","fails on purpose"],"f":"/p/spec/book_spec.rb","l":23}
F@@OPENIDEA@@{"t":"result","p":["Shelf::Book","when OPENIDEA_FAIL is set","fails on purpose"],"s":"failed","d":0.004815414,"m":"expected: \"Dune\"\n     got: \"Dune by Frank Herbert (1965)\"\n\n(compared using ==)\n","f":"/p/spec/book_spec.rb","l":23,"af":"/p/spec/book_spec.rb","al":25}
*@@OPENIDEA@@{"t":"result","p":["Shelf::Book","later"],"s":"skipped","d":0.0001,"m":"Temporarily skipped with xit","f":"/p/spec/book_spec.rb","l":30}

Finished in 0.00801 seconds (files took 0.05938 seconds to load)
4 examples, 1 failure, 1 pending
@@OPENIDEA@@{"t":"summary","runs":4,"passed":2,"failures":1,"errors":0,"skips":1,"d":0.008007272}
"##;

#[test]
fn rspec_records_become_nested_groups_and_reruns_use_full_descriptions() {
    let c = cfg("rspec", "bundle", &["exec", "rspec"]);
    assert!(recognised(&c));
    assert_eq!(with_reporting(c.clone()).args, c.args, "RSpec runs keep their own format");
    let r = parse(&c, RSPEC_RECORDS);
    assert_eq!(own(&r, &["Shelf::Book", "strips the title"]), Some(Status::Passed));
    assert_eq!(own(&r, &["Shelf::Book", "#classic?", "is true after fifty years"]), Some(Status::Passed));
    let failed = ["Shelf::Book", "when OPENIDEA_FAIL is set", "fails on purpose"];
    assert_eq!(own(&r, &failed), Some(Status::Failed));
    assert_eq!(own(&r, &["Shelf::Book", "later"]), Some(Status::Skipped));
    assert_eq!(location(&r, &failed), Some(("/p/spec/book_spec.rb".into(), Some(25))));
    assert_eq!(location(&r, &["Shelf::Book", "#classic?"]), Some(("/p/spec/book_spec.rb".into(), Some(12))));
    assert_eq!(r.get(at(&r, &["Shelf::Book"]).unwrap()).unwrap().children.len(), 4);
    assert_eq!(r.summary.map(|s| (s.0, s.1, s.2)), Some((2, 1, 1)));

    assert_eq!(rspec_description(&failed.map(String::from)), "Shelf::Book when OPENIDEA_FAIL is set fails on purpose");
    assert_eq!(rspec_description(&["A".into(), "#b".into(), ".c".into(), "::D".into(), "e".into()]), "A#b.c::D e");
    let narrowed = cfg("rspec", "rspec", &["--format", "d", "spec/book_spec.rb:13", "spec/models", "-e", "old"]);
    assert_eq!(
        rerun_args(&narrowed, &r),
        [
            "--format",
            "d",
            "spec/book_spec.rb",
            "spec/models",
            "-e",
            "Shelf::Book when OPENIDEA_FAIL is set fails on purpose"
        ]
    );
    let rake = cfg("rake", "rake", &["spec"]);
    let it = vec!["Shelf::Book".to_owned(), "it's done".to_owned()];
    assert_eq!(rerun_failed(&rake, &[it]).unwrap().args, ["spec", "SPEC_OPTS=-e 'Shelf::Book it'\\''s done'"]);
    assert_eq!(with_reporting(rake).args, ["spec"]);
}

#[test]
fn the_output_of_parallel_go_tests_goes_to_the_test_named_last() {
    let c = cfg("go", "go", &["test", "-v", "./..."]);
    let r = parse(
        &c,
        "=== RUN   TestA\n=== PAUSE TestA\n=== RUN   TestB\n=== PAUSE TestB\n=== CONT  TestA\n    par_test.go:10: a starts\n=== CONT  TestB\n    par_test.go:18: b is fine\n=== NAME  TestA\n    par_test.go:12: a is wrong\n--- FAIL: TestA (0.20s)\n--- PASS: TestB (0.30s)\nFAIL\nFAIL\texample.com/par\t0.464s\n",
    );
    let output = |r: &Results, path: &[&str]| r.get(at(r, path).unwrap()).unwrap().output.clone();
    assert_eq!(
        output(&r, &["example.com/par", "TestA"]),
        ["    par_test.go:10: a starts", "    par_test.go:12: a is wrong"]
    );
    assert_eq!(output(&r, &["example.com/par", "TestB"]), ["    par_test.go:18: b is fine"]);
    for marker in ["=== ATTR  TestA/one owner me", "=== ARTIFACTS TestA/one /tmp/artifacts", "=== NAME  TestA/one"] {
        let r = parse(
            &c,
            &format!(
                "=== RUN   TestA\n=== RUN   TestA/one\n=== RUN   TestA/two\n    a_test.go:16: two logs\n{marker}\n    a_test.go:12: one failed\n--- FAIL: TestA (0.00s)\n    --- FAIL: TestA/one (0.00s)\n    --- PASS: TestA/two (0.00s)\nFAIL\nFAIL\texample.com/par\t0.2s\n"
            ),
        );
        assert_eq!(output(&r, &["example.com/par", "TestA", "one"]), ["    a_test.go:12: one failed"], "{marker}");
        assert_eq!(output(&r, &["example.com/par", "TestA", "two"]), ["    a_test.go:16: two logs"], "{marker}");
    }
    for banner in ["=== ARTIFACTS ===", "=== NAME of the build ==="] {
        let r = parse(
            &c,
            &format!(
                "=== RUN   TestA\n{banner}\n    dist/app.js\n--- PASS: TestA (0.00s)\nPASS\nok  \texample.com/par\t0.2s\n"
            ),
        );
        assert_eq!(output(&r, &["example.com/par", "TestA"]), ["    dist/app.js"], "{banner}");
    }
}

/// cargo-nextest 0.9.154, `--status-level all`, without the tests' output.
const NEXTEST_OUTCOMES: &str = r#"        SKIP [         ] (─────) app tests::ignored
  TRY 1 FAIL [   0.019s] (─────) app tests::flaky
  TRY 1 FAIL [   0.029s] (─────) app tests::retry_fails
     SIGABRT [   0.030s] ( 1/13) app tests::aborts
     SIGKILL [   0.039s] ( 2/13) app tests::killed
  TRY 1 FAIL [   0.040s] (─────) app tests::flaky_strict
  TRY 1 KILL [   0.039s] (─────) app tests::retry_killed
        PASS [   0.040s] ( 3/13) app tests::passes
        FAIL [   0.048s] ( 4/13) app tests::fails
  TRY 2 PASS [   0.029s] ( 5/13) app tests::flaky
  TRY 2 FAIL [   0.023s] (─────) app tests::retry_fails
  TRY 2 PASS [   0.015s] ( 6/13) app tests::flaky_strict
           - test configured to fail if flaky
  TRY 2 KILL [   0.018s] (─────) app tests::retry_killed
  TRY 3 FAIL [   0.009s] ( 7/13) app tests::retry_fails
  TRY 3 KILL [   0.014s] ( 8/13) app tests::retry_killed
   LEAK-FAIL [   0.149s] ( 9/13) app tests::leak_fail
 FAIL + LEAK [   0.237s] (10/13) app tests::fails_leaking
        LEAK [   0.256s] (11/13) app tests::leaks
 TERMINATING [>  1.000s] (─────) app tests::times_out
 TERMINATING [>  1.000s] (─────) app tests::time_pass
TIMEOUT-PASS [   1.017s] (12/13) app tests::time_pass
     TIMEOUT [   1.016s] (13/13) app tests::times_out
────────────
"#;
const NEXTEST_OUTCOMES_SUMMARY: &str = r#"     Summary [   1.021s] 13 tests run: 4 passed (1 flaky, 1 leaky), 8 failed (1 due to being leaky), 1 timed out, 1 skipped
 SLOW+TMPASS [   1.017s] (12/13) app tests::time_pass
   FLAKY 2/3 [   0.029s] ( 5/13) app tests::flaky
 FLKY-FL 2/3 [   0.015s] ( 6/13) app tests::flaky_strict
"#;

fn nextest_tests(text: &str) -> (Results, Vec<(String, Option<Status>)>) {
    let r = parse(&cfg("cargo", "cargo", &["nextest", "run"]), text);
    let own = at(&r, &["app", "tests"]).map(|i| r.get(i).unwrap().children.clone()).unwrap_or_default();
    let mut own: Vec<_> = own.iter().map(|&c| r.get(c).unwrap()).map(|n| (n.name.clone(), n.own)).collect();
    own.sort_by(|a, b| a.0.cmp(&b.0));
    (r, own)
}

#[test]
fn every_nextest_status_tells_whether_the_test_passed() {
    let passed = ["flaky", "leaks", "passes", "time_pass"];
    for text in [NEXTEST_OUTCOMES.to_owned(), format!("{NEXTEST_OUTCOMES}{NEXTEST_OUTCOMES_SUMMARY}")] {
        let (r, own) = nextest_tests(&text);
        assert_eq!(own.len(), 14);
        for (name, status) in own {
            let expected = match &*name {
                "ignored" => Status::Skipped,
                name if passed.contains(&name) => Status::Passed,
                _ => Status::Failed,
            };
            assert_eq!(status, Some(expected), "{name}");
        }
        let c = r.counts();
        assert_eq!((c.passed, c.failed, c.skipped), (4, 9, 1));
    }
    for status in ["XFAIL", "ABORT", "ABORT SIG 64"] {
        let (_, own) = nextest_tests(&format!("{status:>12} [   0.010s] (1/1) app tests::a"));
        assert_eq!(own, [("a".to_owned(), Some(Status::Failed))], "{status}");
    }
}

#[test]
fn a_nextest_attempt_without_a_counter_waits_for_the_last_one() {
    let attempts = r#"  TRY 1 FAIL [   0.012s] app tests::flaky
  TRY 1 FAIL [   0.012s] app tests::fails
  TRY 2 START [         ] app tests::flaky
  TRY 2 PASS [   0.010s] app tests::flaky
  TRY 2 SIG 64 [   0.011s] app tests::fails
"#;
    let flaky = ("flaky".to_owned(), Some(Status::Passed));
    assert_eq!(nextest_tests(attempts).1, std::slice::from_ref(&flaky));
    let summary = "     Summary [   0.060s] 2 tests run: 1 passed (1 flaky), 1 failed, 10 skipped\n   FLAKY 2/2 [   0.010s] app tests::flaky\n  TRY 2 SIG 64 [   0.011s] app tests::fails";
    let failed = ("fails".to_owned(), Some(Status::Failed));
    assert_eq!(nextest_tests(&format!("{attempts}{summary}")).1, [failed, flaky]);
    let stress = "        PASS [   0.015s] [ 1/10] (1/1) app tests::a\n        FAIL [   0.015s] [10/10] (1/1) app tests::a\n        PASS [   0.015s] [3] (1/1) app tests::b";
    let expected = [("a".to_owned(), Some(Status::Failed)), ("b".to_owned(), Some(Status::Passed))];
    assert_eq!(nextest_tests(stress).1, expected);
    let (r, own) =
        nextest_tests("     Summary [   0.022s] 3/13 tests run: 1 passed, 1 failed, 1 exec failed, 2 skipped");
    assert!(own.is_empty());
    assert_eq!((r.counts().passed, r.counts().failed, r.total_ms()), (1, 2, Some(22.)));
    let notices = "  SETUP PASS [   0.015s] (1/1) db: ./start-db\n        SLOW [> 60.000s] (───) app tests::a\n  TRY 2 SLOW [> 60.000s] (───) app tests::a";
    assert!(nextest_tests(notices).0.nodes.is_empty());
}

/// `ruby spec_test.rb -v --seed 1` (Minitest 5.25.5), trimmed: a run without the IDE's reporter.
const MINITEST_SPECS: &str = r#"Run options: -v --seed 1

# Running:

Thing#test_0003_raises on: x = 0.00 s = E
Thing#test_0004_is skipped = 0.00 s = S
Thing#test_0005_prints first = hello = there
0.00 s = .
Thing#test_0010_calls #test_x = 0.00 s = .
Thing#test_0002_fails [a] = b = 0.00 s = F
Thing#test_0001_does a thing = 0.00 s = .
Thing#test_0008_a = b = 0.00 s = .
Thing#test_0011_спека ok = 0.00 s = .
Thing#test_0006_logs a call = 
calling Foo#test_connection with x = 5
Foo#test_a b = 1
0.00 s = .
Thing::#test_connection#test_0001_opens it = 0.00 s = .
Thing::#save#test_0001_keeps the order = 0.00 s = .
Thing::#save#test_0002_fails = 0.00 s = F
PlainTest#test_two words = 0.00 s = .
PlainTest#test_: Stack should be empty.  = 0.00 s = .
PlainTest#test_plain = 0.00 s = .

Finished in 0.000843s, 21352.3128 runs/s, 3558.7188 assertions/s.

  1) Error:
Thing#test_0003_raises on: x:
RuntimeError: boom
    spec_test.rb:5:in `block (2 levels) in <main>'

  2) Skipped:
Thing#test_0004_is skipped [spec_test.rb:6]:
later

  3) Failure:
Thing#test_0002_fails [a] = b [spec_test.rb:4]:
Expected: 2
  Actual: 1

  4) Failure:
Thing::#save#test_0002_fails [spec_test.rb:16]:
msg

15 runs, 3 assertions, 2 failures, 1 errors, 1 skips"#;
/// `ruby print_test.rb -v --seed 1` (Minitest 5.25.4; 5.11.3 prints the same).
const MINITEST_PRINTS: &str = r#"Spec#test_0001_prints a = b = abc0.00 s = .
Spec#test_0002_prints a word = abc0.00 s = .
PrintTest#test_a_plain = 0.00 s = .
PrintTest#test_b_print = abc0.00 s = .
PrintTest#test_d_lines = one
two0.00 s = .
PrintTest#test_e_fail = bad 0.00 s = F
PrintTest#test_f_error = x = 0.00 s = E
PrintTest#test_g_skip = s0.00 s = S
PrintTest#test_i_version = v1.0.00 s = .
PrintTest#test_k_puts_nl = a

0.00 s = .

Finished in 0.000677s, 20679.4672 runs/s, 17725.2576 assertions/s.

  1) Failure:
PrintTest#test_e_fail [print_test.rb:8]:
Expected: 1
  Actual: 2"#;

/// Every test of a Minitest run: its class, name, status and output.
fn minitest_tests(text: &str) -> Vec<(String, String, Status, Vec<String>)> {
    let r = parse(&cfg("ruby", "ruby", &["a_test.rb", "-v"]), text);
    let leaves = r.nodes.iter().filter(|n| n.path.len() == 2);
    leaves.map(|n| (n.path[0].clone(), n.name.clone(), n.own.unwrap(), n.output.clone())).collect()
}

#[test]
fn minitest_names_keep_their_spaces_and_punctuation() {
    use Status::*;
    let found: Vec<_> = minitest_tests(MINITEST_SPECS).into_iter().map(|t| (t.0, t.1, t.2)).collect();
    let expected = [
        ("Thing", "test_0003_raises on: x", Failed),
        ("Thing", "test_0004_is skipped", Skipped),
        ("Thing", "test_0005_prints first", Passed),
        ("Thing", "test_0010_calls #test_x", Passed),
        ("Thing", "test_0002_fails [a] = b", Failed),
        ("Thing", "test_0001_does a thing", Passed),
        ("Thing", "test_0008_a = b", Passed),
        ("Thing", "test_0011_спека ok", Passed),
        ("Thing", "test_0006_logs a call", Passed),
        ("Thing::#test_connection", "test_0001_opens it", Passed),
        ("Thing::#save", "test_0001_keeps the order", Passed),
        ("Thing::#save", "test_0002_fails", Failed),
        ("PlainTest", "test_two words", Passed),
        ("PlainTest", "test_: Stack should be empty. ", Passed),
        ("PlainTest", "test_plain", Passed),
    ];
    assert_eq!(found, expected.map(|(class, name, status)| (class.to_owned(), name.to_owned(), status)));
    let r = parse(&cfg("ruby", "ruby", &["spec_test.rb", "-v"]), MINITEST_SPECS);
    let output = |path: &[&str]| r.get(at(&r, path).unwrap()).unwrap().output.clone();
    // What a test prints stays with it, even when it looks like a test.
    assert_eq!(output(&["Thing", "test_0005_prints first"]), ["hello = there"]);
    let logs = ["calling Foo#test_connection with x = 5", "Foo#test_a b = 1"];
    assert_eq!(output(&["Thing", "test_0006_logs a call"]), logs);
    assert!(output(&["Thing", "test_0002_fails [a] = b"]).contains(&"  Actual: 1".to_owned()));
    let line = |path: &[&str]| location(&r, path).and_then(|l| l.1);
    assert_eq!(line(&["Thing", "test_0002_fails [a] = b"]), Some(4));
    assert_eq!(line(&["Thing", "test_0003_raises on: x"]), Some(5));
    assert_eq!(line(&["Thing::#save", "test_0002_fails"]), Some(16));
}

#[test]
fn a_minitest_failure_section_goes_to_the_test_its_header_starts_with() {
    let failed = |result: &str, header: &str| {
        minitest_tests(&format!("{result}\n\nFinished in 0.1s\n\n  1) Failure:\n{header}\nmsg")).remove(0)
    };
    let test = |name: &str, output: &[&str]| {
        ("T".to_owned(), name.to_owned(), Status::Failed, output.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>())
    };
    let header = "T#test_x [test/cases [old]/a_test.rb:5]:";
    assert_eq!(failed("T#test_x = 0.00 s = F", header), test("test_x", &[header, "msg"]));
    // An error has no place in its header.
    let header = "T#test_0001_parses [10:30]:";
    assert_eq!(
        failed("T#test_0001_parses [10:30] = 0.00 s = E", header),
        test("test_0001_parses [10:30]", &[header, "msg"])
    );
    let header = "T#test_0008_a = b [a_test.rb:4]:";
    assert_eq!(failed("T#test_0008_a = b = out\n0.00 s = F", header), test("test_0008_a", &["b = out", header, "msg"]));
    // A failure without a backtrace.
    let header = "T#test_x [unknown:-1]:";
    assert_eq!(failed("T#test_x = 0.00 s = F", header), test("test_x", &[header, "msg"]));
    for line in ["total = 0.10 s = .", "a # b = 0.10 s = .", "#test_x = 0.10 s = ."] {
        assert!(minitest_tests(line).is_empty(), "{line}");
    }
}

#[test]
fn a_minitest_result_is_read_after_output_without_a_newline() {
    use Status::*;
    let run = |text: &str| -> Vec<(String, Status, Vec<String>)> {
        minitest_tests(text).into_iter().map(|t| (t.1, t.2, t.3)).collect()
    };
    let tests = |expected: &[(&str, Status, &[&str])]| -> Vec<(String, Status, Vec<String>)> {
        let owned = |lines: &[&str]| lines.iter().map(|l| (*l).to_owned()).collect();
        expected.iter().map(|(name, status, output)| ((*name).to_owned(), *status, owned(output))).collect()
    };
    let expected = tests(&[
        ("test_0001_prints a", Passed, &["b = abc"]),
        ("test_0002_prints a word", Passed, &["abc"]),
        ("test_a_plain", Passed, &[]),
        ("test_b_print", Passed, &["abc"]),
        ("test_d_lines", Passed, &["one", "two"]),
        ("test_e_fail", Failed, &["bad ", "PrintTest#test_e_fail [print_test.rb:8]:", "Expected: 1", "  Actual: 2"]),
        ("test_f_error", Failed, &["x = "]),
        ("test_g_skip", Skipped, &["s"]),
        ("test_i_version", Passed, &["v1."]),
        ("test_k_puts_nl", Passed, &["a", ""]),
    ]);
    assert_eq!(run(MINITEST_PRINTS), expected);
    let ends_early = tests(&[("test_a", Passed, &["calling Bar#test_0001_x = 5"])]);
    assert_eq!(run("A#test_a = calling Bar#test_0001_x = 5\n0.00 s = ."), ends_early);
    // The last result counts when the test prints a line that ends like one.
    let last = tests(&[("test_a", Failed, &["took ", "more"]), ("test_b", Passed, &[])]);
    assert_eq!(run("A#test_a = took 0.10 s = .\nmore\n0.00 s = F\nA#test_b = 0.00 s = ."), last);
    let config = cfg("ruby", "ruby", &["a_test.rb", "-v"]);
    let ms = |text: &str| parse(&config, text).nodes[0].ms.or(parse(&config, text).nodes[1].ms);
    assert_eq!((ms("A#test_a = v1.0.25 s = ."), ms("A#test_a = ...12.34 s = .")), (Some(250.), Some(12340.)));
}
