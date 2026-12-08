//! Ruby with the real tools, on `fixtures/ruby-app`: the Minitest and RSpec test trees built from the
//! host reporter's records (which never reach the console), Rerun Failed, the gutter's Run targets
//! through Rake, Minitest, RSpec and Bundler, and debug sessions through rdbg.
//!
//! Needs `ruby` and `bundle` with the fixture's gems (rake, minitest, rspec, debug) installed; the
//! tests are ignored by default: `cargo test -p ide-gpui --test ruby -- --ignored --test-threads 1`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::run::Run;
use ide_gpui::testtree::Status::{Failed, Passed};
use ide_gpui::testtree::{self, RECORD_MARK};
use std::path::Path;

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A trusted rig on a copy of `fixtures/ruby-app`.
fn shelf(cx: &mut TestAppContext) -> Rig {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ruby-app");
    let mut rig = rig_prepared(cx, &[], false, |project| {
        copy_dir(&fixture, project);
        if !project.join("Gemfile.lock").exists() {
            let lock = std::process::Command::new("bundle").args(["lock", "--local"]).current_dir(project).status();
            assert!(lock.is_ok_and(|s| s.success()), "bundle lock --local in the fixture copy");
        }
    });
    rig.trust();
    rig
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn config(kind: &str, command: &str, args: &[&str], cwd: &Path, is_test: bool) -> ide_run::RunConfig {
    ide_run::RunConfig {
        id: format!("test:{kind}"),
        name: kind.into(),
        kind: kind.into(),
        command: command.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: Some(cwd.to_path_buf().into()),
        env: [("OPENIDEA_FAIL".to_owned(), "1".to_owned())].into_iter().collect(),
        detected: false,
        is_test,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// Starts `config` and waits for its end in whichever tab it opens: the tab and its console text.
fn run_ended(rig: &mut Rig, config: ide_run::RunConfig) -> (usize, String) {
    let run = run(rig);
    let ids = |r: &Run| (0..r.tab_count()).filter_map(|t| r.run_id(t)).collect::<Vec<_>>();
    let before = run.read_with(&rig.cx, |r, _| ids(r));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    let r = run.clone();
    let tab = std::rc::Rc::new(std::cell::Cell::new(0));
    let found = tab.clone();
    rig.until("the run to end", move |cx| {
        r.read_with(cx, |r, _| {
            let new = (0..r.tab_count())
                .find(|&t| r.run_id(t).is_some_and(|id| !before.contains(&id)) && r.exit_code(t).is_some());
            new.inspect(|&t| found.set(t)).is_some()
        })
    });
    let tab = tab.get();
    let out = run.read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default());
    (tab, out)
}

fn names(path: &[&str]) -> Vec<String> {
    path.iter().map(|n| (*n).to_owned()).collect()
}

#[gpui_kit::test]
#[ignore = "needs ruby and bundle with rake and minitest"]
fn a_minitest_run_fills_the_tree_keeps_records_out_of_the_console_and_reruns_the_failed_test(cx: &mut TestAppContext) {
    let mut rig = shelf(&mut *cx);
    let root = rig.project().canonicalize().unwrap();
    let rake = config("rake", "bundle", &["exec", "rake", "test"], &root, true);
    let (tab, out) = run_ended(&mut rig, testtree::with_reporting(rake.clone()));
    assert!(!out.contains(RECORD_MARK), "the reporter's records stay out of the console: {out}");
    assert!(out.contains("4 runs") || out.contains("4 tests"), "{out}");

    let run = run(&rig);
    let panel = run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the results", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let state = |path: &[&str]| panel.read_with(&rig.cx, |p, _| p.state_of(&names(path)));
    assert_eq!(state(&["LibraryTest", "test_by_author"]), Some(Passed), "{out}");
    assert_eq!(state(&["LibraryTest", "test_opt_in_failure"]), Some(Failed));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed, counts.skipped), (3, 1, 0), "{out}");
    let gutter = run.read_with(&rig.cx, |r, cx| r.test_state(&names(&["LibraryTest", "test_classics"]), cx));
    assert_eq!(gutter, Some(Passed));

    let failed = panel.read_with(&rig.cx, |p, _| p.failed());
    assert_eq!(failed, [names(&["LibraryTest", "test_opt_in_failure"])]);
    let rerun = testtree::rerun_failed(&testtree::with_reporting(rake), &failed).unwrap();
    assert!(rerun.args.iter().any(|a| a == "TESTOPTS=-v --name=LibraryTest#test_opt_in_failure"), "{:?}", rerun.args);
    let (tab, out) = run_ended(&mut rig, rerun);
    assert!(out.contains("1 runs") || out.contains("1 tests"), "only the failed test ran again: {out}");
    let panel = run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the new tree", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.counts().passed), 0);
}

#[gpui_kit::test]
#[ignore = "needs ruby and bundle with rspec"]
fn an_rspec_run_nests_groups_and_reruns_the_failed_example_by_its_full_description(cx: &mut TestAppContext) {
    let mut rig = shelf(&mut *cx);
    let root = rig.project().canonicalize().unwrap();
    let rspec = config("rspec", "bundle", &["exec", "rspec"], &root, true);
    let (tab, out) = run_ended(&mut rig, testtree::with_reporting(rspec.clone()));
    assert!(!out.contains(RECORD_MARK), "{out}");
    assert!(out.contains("4 examples, 1 failure"), "RSpec's own output is kept: {out}");

    let run = run(&rig);
    let panel = run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the results", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let state = |path: &[&str]| panel.read_with(&rig.cx, |p, _| p.state_of(&names(path)));
    assert_eq!(state(&["Shelf::Book", "#classic?", "is true after fifty years"]), Some(Passed));
    let failing = ["Shelf::Book", "when OPENIDEA_FAIL is set", "fails on purpose"];
    assert_eq!(state(&failing), Some(Failed));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed), (3, 1));

    let failed = panel.read_with(&rig.cx, |p, _| p.failed());
    assert_eq!(failed, [names(&failing)]);
    let rerun = testtree::rerun_failed(&testtree::with_reporting(rspec), &failed).unwrap();
    assert_eq!(rerun.args, ["exec", "rspec", "-e", "Shelf::Book when OPENIDEA_FAIL is set fails on purpose"]);
    let (_, out) = run_ended(&mut rig, rerun);
    assert!(out.contains("1 example, 1 failure"), "only the failed example ran again: {out}");

    // Without the variable the example is pending: a skipped node.
    let mut quiet = config("rspec", "bundle", &["exec", "rspec", "spec/book_spec.rb"], &root, true);
    quiet.env.clear();
    let (tab, _) = run_ended(&mut rig, testtree::with_reporting(quiet));
    let panel = run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the skipped example", move |cx| p.read_with(cx, |p, _| p.counts().skipped == 1));
    assert!(panel.read_with(&rig.cx, |p, _| p.failed().is_empty() && p.state_of(&names(&failing)).is_none()));
}
