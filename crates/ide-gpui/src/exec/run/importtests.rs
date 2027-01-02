//! Import Tests from File: saved test reports (an export, or a CI job's JUnit XML files) in tabs of their own. Nothing ran, so
//! the tab can't be rerun and its results are no gutter state.

use super::*;
use crate::testing::testimport::{Imported, JunitTree, Report};
use testtree::{IMPORTED as KIND, imported};

/// How many files that could not be imported the notification names.
const MAX_NAMED_FILES: usize = 6;

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

type Failure = (PathBuf, String);

/// The tabs the reports at `paths` give, by name, and the files that give none.
fn read_reports(paths: &[PathBuf]) -> (Vec<(String, Imported)>, Vec<Failure>) {
    const EMPTY: &str = "The report has no tests.";
    let (mut tabs, mut failures) = (Vec::new(), Vec::new());
    let mut junit = JunitTree::default();
    let mut junit_files: Vec<&PathBuf> = Vec::new();
    for path in paths {
        let report = std::fs::read(path)
            .map(|bytes| crate::testing::testimport::parse(&String::from_utf8_lossy(&bytes), &mut junit))
            .map_err(|e| e.to_string());
        let why = match report {
            Ok(Some(Report::Junit)) => {
                junit_files.push(path);
                continue;
            }
            Ok(Some(Report::Run(run))) if !run.results.roots.is_empty() => {
                tabs.push((run.name.clone().unwrap_or_else(|| file_name(path)), *run));
                continue;
            }
            Ok(Some(Report::Run(_))) => EMPTY.to_owned(),
            Ok(None) => "The file is not a JUnit XML report or exported test results.".to_owned(),
            Err(why) => why,
        };
        failures.push((path.clone(), why));
    }
    let tree = junit.finish();
    if let Some(first) = junit_files.first().filter(|_| !tree.results.roots.is_empty()) {
        // Reports of a build are named after its classes, their folder after the build's task.
        let folder = first.parent().map(file_name).filter(|n| junit_files.len() > 1 && !n.is_empty());
        tabs.push((folder.unwrap_or_else(|| file_name(first)), tree));
    } else if tabs.is_empty() {
        failures.extend(junit_files.into_iter().map(|path| (path.clone(), EMPTY.to_owned())));
    }
    (tabs, failures)
}

impl Run {
    /// Whether the tab shown ran something, which can be run again.
    pub(super) fn active_ran(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|t| !imported(&t.config))
    }

    pub fn pick_test_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(crate::app::locale::text("Import")),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                this.update(cx, |this, cx| this.import_tests(paths, cx)).ok();
            }
        })
        .detach();
    }

    /// Shows the test reports at `paths`: the JUnit XML ones as one tree, exported runs in a tab each.
    pub fn import_tests(&mut self, mut paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        paths.sort();
        let project = self.key.clone();
        let one = paths.len() == 1;
        let read = cx.background_executor().spawn(async move { read_reports(&paths) });
        cx.spawn(async move |this, cx| {
            let (tabs, failures) = read.await;
            this.update(cx, |this, cx| {
                // The project was closed or switched meanwhile.
                if this.key != project {
                    return;
                }
                if !failures.is_empty() {
                    let mut lines: Vec<String> = failures
                        .iter()
                        .take(MAX_NAMED_FILES)
                        .map(|(file, why)| {
                            let why = crate::app::locale::text(why);
                            if one { why.to_string() } else { format!("{}: {why}", file_name(file)) }
                        })
                        .collect();
                    if failures.len() > lines.len() {
                        lines.push("\u{2026}".to_owned());
                    }
                    let message = match tabs.is_empty() {
                        true => "Cannot import test results: {error}",
                        false => "Some files were not imported: {error}",
                    };
                    this.tell(crate::app::locale::message(message, "error", &lines.join("\n")), cx);
                }
                for (name, report) in tabs {
                    this.show_imported(name, report, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn show_imported(&mut self, name: String, report: Imported, cx: &mut Context<Self>) {
        let Imported { results, output, .. } = report;
        let root = self.key.as_ref().map(|k| k.0.clone());
        self.serial += 1;
        let serial = self.serial;
        let config = RunConfig {
            id: format!("{KIND}:{serial}"),
            name: name.clone(),
            kind: KIND.into(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let failed = results.counts().failed > 0;
        let whole = output.into_iter().chain(results.roots.iter().flat_map(|&r| results.output(r)));
        let whole: String = whole.flat_map(|line| [line, "\r\n".to_owned()]).collect();
        let (sink, feed) = pipe();
        let id = Rc::new(Cell::new(None::<RunId>));
        let view = self.output_view(id.clone(), feed, false, root.clone(), cx);
        sink.try_send(whole);
        let (shared, wake) = testtree::Shared::in_dir(&config, root.as_deref());
        shared.lock().results = results;
        let data = self.backend.dirs.data.clone();
        let panel = cx.new(|cx| TestPanel::new(shared.clone(), wake, config.clone(), data, cx));
        let base = root.clone();
        let sub = cx.subscribe(&panel, move |this, _, event: &TestEvt, cx| match event {
            TestEvt::Jump { target, focus } => {
                let link = Link::File { start: 0, end: 0, target: target.clone() };
                open_link_with(link, *focus, &this.workspace, this.window.get(), &this.backend, base.clone(), cx);
            }
            TestEvt::JumpJvm { class, test, focus } => {
                open_jvm_test(class, test.clone(), *focus, &this.workspace, this.window.get(), &this.backend, cx)
            }
            TestEvt::ShowDiff { name, comparison } => {
                show_values(&this.workspace, this.window.get(), name, comparison.clone(), cx)
            }
            TestEvt::Failed(why) => this.tell(why.clone(), cx),
            _ => cx.notify(),
        });
        let (san_feed, _, woken) = sanitizers::feed(root.clone(), root);
        let san_panel = cx.new(|cx| SanitizerPanel::new(san_feed.clone(), woken, cx));
        let san_sub = cx.subscribe(&san_panel, |_, _, _: &SanitizerEvent, cx| cx.notify());
        self.tabs.push(RunTab {
            automatic: None,
            xcode_session: None,
            xcresult: None,
            flutter: None,
            device: None,
            view,
            id,
            config,
            serial,
            exit: Some(Some(i32::from(failed))),
            stopping: false,
            stops: 0,
            started: std::time::SystemTime::now(),
            tests: Some((shared, panel, sub)),
            cargo_rerun: None,
            rundir: None,
            doctest_output: None,
            output: Default::default(),
            first_failure: None,
            sanitizers: (san_feed, san_panel, san_sub),
            show_sanitizers: false,
            console: Console::default(),
            unity: None,
        });
        self.active = self.tabs.len() - 1;
        self.trace_at = None;
        let workspace = self.workspace.clone();
        cx.defer(move |cx| {
            workspace.update(cx, |w, cx| w.show_tool(crate::shell::workspace::ToolId::Run, cx)).ok();
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn several_reports_are_grouped_and_unreadable_files_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let reports = dir.path().join("surefire-reports");
        std::fs::create_dir(&reports).unwrap();
        let write = |name: &str, text: &str| {
            std::fs::write(reports.join(name), text).unwrap();
            reports.join(name)
        };
        let suite = |n: &str| format!("<testsuite name='{n}'><testcase classname='{n}' name='x'/></testsuite>");
        let run = |n: &str| format!("<testrun name='{n}'><test name='t' status='passed'/></testrun>");
        let (a, b) = (write("a.xml", &suite("A")), write("b.xml", &suite("B")));
        let names = |paths: &[PathBuf]| {
            let (tabs, failures) = read_reports(paths);
            let passed = |results: &crate::testing::testtree::Results| results.counts().passed;
            let tabs: Vec<_> = tabs.into_iter().map(|(name, tab)| (name, passed(&tab.results))).collect();
            (tabs, failures.iter().map(|(file, _)| file_name(file)).collect::<Vec<_>>())
        };
        assert_eq!(names(&[a.clone(), b]), (vec![("surefire-reports".into(), 2)], vec![]));
        let runs = [write("1.xml", &run("api")), a.clone(), write("3.xml", &run("web"))];
        let tabs = vec![("api".to_owned(), 1), ("web".to_owned(), 1), ("a.xml".to_owned(), 1)];
        assert_eq!(names(&runs), (tabs, vec![]));
        let empty = write("empty.xml", "<testsuite name='Empty' tests='0'/>");
        let others = [a, empty.clone(), reports.join("gone.xml"), write("testng.xml", "<suite/>")];
        assert_eq!(
            names(&others),
            (vec![("surefire-reports".into(), 1)], vec!["gone.xml".into(), "testng.xml".into()])
        );
        assert_eq!(names(&[empty]), (vec![], vec!["empty.xml".to_owned()]));
    }
}
