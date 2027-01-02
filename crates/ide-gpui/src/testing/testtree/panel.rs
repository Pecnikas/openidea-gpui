//! The test results part of the Run tool window.

use super::*;

/// Whether a click on a test also opens its source, kept for the user.
const NAVIGATE_ON_CLICK: &str = "tests-navigate-on-click";

/// How the tests selected in the tree are launched from its menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Launch {
    Run,
    Debug,
    Coverage,
    Profile,
}

pub enum TestEvt {
    /// Opens a test's source; `focus` moves the keyboard focus into the editor.
    /// A JVM test no output located (a passed one): its class, and its method when it is not a class.
    JumpJvm {
        class: String,
        test: Option<String>,
        focus: bool,
    },
    Jump {
        target: FileTarget,
        focus: bool,
    },
    /// Launches the run's configuration narrowed to the tests at these paths.
    Launch(Launch, Vec<Vec<String>>),
    /// Opens a failed assertion's values side by side; the name is the test's path.
    ShowDiff {
        name: String,
        comparison: Comparison,
    },
    RerunFailed,
    UpdateSnapshots,
    Selected,
    /// What the user asked for did not work, and why.
    Failed(String),
}

impl EventEmitter<TestEvt> for TestPanel {}

/// The start all of the packages of a Go test run share, up to a `/`: `example.com/shop/`. Their rows leave it out.
pub(super) fn shared_package_path(packages: &[&str]) -> usize {
    let Some((first, rest)) = packages.split_first() else { return 0 };
    if rest.is_empty() {
        return first.rfind('/').map_or(0, |i| i + 1);
    }
    let common =
        rest.iter().fold(first.len(), |n, p| first.bytes().zip(p.bytes()).take(n).take_while(|(a, b)| a == b).count());
    // A module's own package is named whole: `example.com/shop` beside `example.com/shop/cart`.
    first.as_bytes()[..common].iter().rposition(|b| *b == b'/').map_or(0, |i| i + 1)
}

pub struct TestPanel {
    feed: Feed,
    show_passed: bool,
    show_ignored: bool,
    collapsed: HashSet<usize>,
    selected: Option<usize>,
    focus: FocusHandle,
    export_menu: Option<Point<Pixels>>,
    options_menu: Option<Point<Pixels>>,
    row_menu: Option<(usize, Point<Pixels>)>,
    config: RunConfig,
    data: std::path::PathBuf,
    _task: Task<()>,
}

impl TestPanel {
    /// `config` is the configuration the shown run came from; `data` the folder of the user's own state.
    pub fn new(
        feed: Feed,
        mut wake: futures::channel::mpsc::UnboundedReceiver<()>,
        config: RunConfig,
        data: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let task = cx.spawn(async move |this, cx| {
            while wake.next().await.is_some() {
                while wake.try_recv().is_ok() {}
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            feed,
            show_passed: false,
            show_ignored: true,
            collapsed: HashSet::new(),
            selected: None,
            focus: cx.focus_handle(),
            export_menu: None,
            options_menu: None,
            row_menu: None,
            config,
            data,
            _task: task,
        }
    }

    pub fn counts(&self) -> Counts {
        self.feed.lock().results.counts()
    }

    pub fn state_of(&self, path: &[String]) -> Option<Status> {
        self.feed.lock().results.state_of(path)
    }

    pub fn state_where(&self, covers: impl Fn(&[String]) -> bool) -> Option<Status> {
        self.feed.lock().results.state_where(covers)
    }

    pub fn minitest_state(&self, names: &Regex, file: &Path) -> Option<Status> {
        self.feed.lock().results.minitest_state(names, file)
    }

    pub fn failed(&self) -> Vec<Vec<String>> {
        let r = &self.feed.lock().results;
        r.failed_paths().into_iter().map(|p| r.rerun_path(p)).collect()
    }

    pub(crate) fn snapshot_runs(&self, config: &RunConfig) -> Result<std::collections::VecDeque<RunConfig>, String> {
        self.feed.lock().results.snapshot_runs(config)
    }

    /// The classes the run's reports show to be Kotest specs.
    pub fn kotest(&self) -> std::collections::BTreeSet<String> {
        self.feed.lock().results.kotest.clone()
    }

    pub fn row_names(&self) -> Vec<(String, usize)> {
        let r = &self.feed.lock().results;
        r.rows(self.show_passed, self.show_ignored, &self.collapsed)
            .into_iter()
            .map(|(i, d)| (r.get(i).map(|n| n.name.clone()).unwrap_or_default(), d))
            .collect()
    }

    /// The duration of the test or group at `path`, in milliseconds.
    pub fn duration_of(&self, path: &[String]) -> Option<f64> {
        let r = &self.feed.lock().results;
        r.duration(*r.index.get(path)?)
    }

    /// The captured output of the selected test (or group).
    pub fn selected_output(&self) -> Option<Vec<String>> {
        let r = &self.feed.lock().results;
        let out = r.output(self.selected?);
        (!out.is_empty()).then_some(out)
    }

    /// The failed assertions with values to compare in the selected row: the test's own (no name), or those of the
    /// tests under it.
    pub fn selected_diffs(&self) -> Vec<(usize, Option<String>)> {
        const SHOWN: usize = 20;
        let r = &self.feed.lock().results;
        let Some(selected) = self.selected else { return Vec::new() };
        let mut found = Vec::new();
        let mut left = vec![selected];
        while let Some(i) = left.pop().filter(|_| found.len() < SHOWN) {
            let Some(node) = r.get(i) else { continue };
            if node.own == Some(Status::Failed) && testcompare::of(node).is_some() {
                found.push((i, (i != selected).then(|| node.name.clone())));
            }
            left.extend(node.children.iter().rev());
        }
        found
    }

    pub fn select_name(&mut self, name: &str, cx: &mut Context<Self>) {
        let found = {
            let r = &self.feed.lock().results;
            r.rows(true, true, &HashSet::new()).into_iter().find(|&(i, _)| r.get(i).is_some_and(|n| n.name == name))
        };
        self.selected = found.map(|(i, _)| i);
        cx.emit(TestEvt::Selected);
        cx.notify();
    }

    pub fn show_all_output(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        cx.emit(TestEvt::Selected);
        cx.notify();
    }

    pub fn set_filters(&mut self, passed: bool, ignored: bool, cx: &mut Context<Self>) {
        (self.show_passed, self.show_ignored) = (passed, ignored);
        cx.notify();
    }

    fn set_collapsed(&mut self, all: bool, cx: &mut Context<Self>) {
        self.collapsed = if all { self.feed.lock().results.groups().collect() } else { HashSet::new() };
        cx.notify();
    }

    /// Asks where to save, then writes the report.
    fn export(&mut self, format: crate::testing::testexport::Format, cx: &mut Context<Self>) {
        self.export_menu = None;
        let (name, cwd) = {
            let f = self.feed.lock();
            (f.name.clone(), f.cwd.clone())
        };
        let dir = if cwd.is_empty() { std::env::temp_dir() } else { cwd.clone().into() };
        let file = format!("{}.{}", name.replace(['/', '\\', ':'], "_"), format.ext());
        let asked = cx.prompt_for_new_path(&dir, Some(&file));
        let feed = self.feed.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = asked.await else { return };
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let info = crate::testing::testexport::Info {
                name: &name,
                cwd: &cwd,
                date: crate::testing::testexport::date(secs),
            };
            let body = crate::testing::testexport::render(format, &feed.lock().results, &info);
            if let Err(e) = ide_vfs::replace_file_bytes(&path, body.as_bytes()) {
                let why = crate::app::locale::message("Cannot export the test results: {error}", "error", &e.message);
                this.update(cx, |_, cx| cx.emit(TestEvt::Failed(why))).ok();
            }
        })
        .detach();
    }

    /// The tests of the row `i`: itself, or every test below a group.
    fn tests_of(&self, i: usize) -> Vec<Vec<String>> {
        let r = &self.feed.lock().results;
        let (mut out, mut todo) = (Vec::new(), vec![i]);
        while let Some(n) = todo.pop().and_then(|i| r.get(i)) {
            if n.children.is_empty() {
                out.push(r.rerun_path(n.path.clone()));
            }
            todo.extend(n.children.iter().rev());
        }
        out
    }

    pub fn navigates_on_click(&self) -> bool {
        crate::app::session::ui_load(&self.data, NAVIGATE_ON_CLICK).unwrap_or(false)
    }

    fn toggle_navigate_on_click(&mut self, cx: &mut Context<Self>) {
        crate::app::session::ui_store(&self.data, NAVIGATE_ON_CLICK, &!self.navigates_on_click());
        cx.notify();
    }

    fn options_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.options_menu?;
        let (pick, close) = (cx.entity(), cx.entity());
        let rows = [crate::ui::ctxpop::Row::item(0, "Navigate with Single Click").active(self.navigates_on_click())];
        let menu = crate::ui::ctxpop::menu(
            "tests-options-menu",
            at,
            &rows,
            move |_| {
                let panel = pick.clone();
                Box::new(move |_, _, cx| {
                    panel.update(cx, |p, cx| {
                        p.options_menu = None;
                        p.toggle_navigate_on_click(cx)
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |p, cx| {
                    p.options_menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }

    /// The right-click menu of a row: the executors the run's configuration has, for this row's tests only.
    fn row_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::ui::ctxpop::Row;
        const JUMP: usize = 4;
        const DIFF: usize = 5;
        const LAUNCHES: [Launch; 4] = [Launch::Run, Launch::Debug, Launch::Coverage, Launch::Profile];
        let (i, at) = self.row_menu?;
        let (name, running) = {
            let r = &self.feed.lock().results;
            (r.get(i)?.name.clone(), !r.finished)
        };
        let tests = self.tests_of(i);
        let runs = if running { 0 } else { rerun_failed_runs(&self.config, &tests, &self.kotest()).len() };
        // Only Run can start one run after the other: a selection that needs several is not for the other executors.
        let (on, single) = (runs > 0, runs == 1);
        let mut rows =
            vec![Row::item(0, format!("Run '{name}'")).when(on), Row::item(1, format!("Debug '{name}'")).when(single)];
        if crate::exec::coverage::supports(&self.config) {
            rows.push(Row::item(2, format!("Run '{name}' with Coverage")).when(single));
        }
        if crate::exec::profiler::supports(&self.config) {
            rows.push(Row::item(3, format!("Profile '{name}'")).when(single));
        }
        rows.push(Row::Sep);
        if self.comparison_of(i).is_some() {
            rows.push(Row::item(DIFF, "Show Diff"));
        }
        rows.extend([
            Row::item(JUMP, "Jump to Source").when(self.source_of(i).is_some() || self.jvm_test_of(i).is_some())
        ]);
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = crate::ui::ctxpop::menu(
            "tests-row-menu",
            at,
            &rows,
            move |id| {
                let (panel, tests) = (pick.clone(), tests.clone());
                Box::new(move |_, _, cx| {
                    panel.update(cx, |p, cx| {
                        p.row_menu = None;
                        cx.notify();
                        match LAUNCHES.get(id) {
                            Some(how) => cx.emit(TestEvt::Launch(*how, tests.clone())),
                            None if id == DIFF => p.show_diff(i, cx),
                            None => p.jump(i, true, cx),
                        }
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |p, cx| {
                    p.row_menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }

    /// The values of the failed assertion at the row `i`, and the test's path.
    fn comparison_of(&self, i: usize) -> Option<(String, Comparison)> {
        let r = &self.feed.lock().results;
        let node = r.get(i).filter(|n| n.own == Some(Status::Failed))?;
        Some((node.path.join("/"), testcompare::of(node)?))
    }

    pub fn show_diff(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some((name, comparison)) = self.comparison_of(i) {
            cx.emit(TestEvt::ShowDiff { name, comparison });
        }
    }

    fn source_of(&self, i: usize) -> Option<FileTarget> {
        let feed = self.feed.lock();
        let node = feed.results.get(i)?;
        // A pytest test that did not fail has no line in the output: its `def`.
        node.location.clone().or_else(|| crate::lang::py::python::pytest_declaration(&node.path, &feed.cwd))
    }

    fn jvm_test_of(&self, i: usize) -> Option<(String, Option<String>)> {
        jvm_test(&self.feed.lock().results.get(i)?.path)
    }

    fn jump(&mut self, i: usize, focus: bool, cx: &mut Context<Self>) {
        if let Some(target) = self.source_of(i) {
            cx.emit(TestEvt::Jump { target, focus });
        } else if let Some((class, test)) = self.jvm_test_of(i) {
            cx.emit(TestEvt::JumpJvm { class, test, focus });
        }
    }

    pub(crate) fn status_icon(status: Option<Status>) -> &'static str {
        match status {
            Some(Status::Passed) => "test-passed",
            Some(Status::Failed) => "test-failed",
            Some(Status::Skipped) => "test-ignored",
            Some(Status::Running) | None => "test-pending",
        }
    }
}

impl Render for TestPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (counts, total, rows, failed_any, snapshots, running) = {
            let r = &self.feed.lock().results;
            let rows = r.rows(self.show_passed, self.show_ignored, &self.collapsed);
            (r.counts(), r.total_ms(), rows, !r.failed_paths().is_empty(), !r.snapshot_failures.is_empty(), !r.finished)
        };
        let failed_any = failed_any && !imported(&self.config);
        let outcome = if counts.failed > 0 {
            Some(Status::Failed)
        } else if counts.passed > 0 {
            Some(Status::Passed)
        } else if counts.skipped > 0 {
            Some(Status::Skipped)
        } else {
            None
        };
        let count =
            |n: u32, text: &str, color: Hsla| (n > 0).then(|| div().text_color(color).child(format!("{n} {text}")));
        let status_bar = div()
            .flex_none()
            .h(px(26.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(icons::icon(if running { "test-pending" } else { Self::status_icon(outcome) }, px(14.), cx))
            .children(count(counts.failed, "failing", p.danger))
            .children(count(counts.passed, "passed", p.fg))
            .children(count(counts.skipped, "ignored", p.fg_muted))
            .when(outcome.is_none(), |d| {
                d.child(div().text_color(p.fg_muted).child(if running { "Running\u{2026}" } else { "No tests" }))
            })
            .children(total.map(|ms| div().text_color(p.fg_muted).child(format_duration(ms))));
        let button = |id: &'static str, icon: &str, tip: &str, pressed: bool, enabled: bool, cx: &App| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .when(pressed, |d| d.bg(p.tab_selected))
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
                .when(!enabled, |d| d.opacity(0.4))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip.to_owned()))
        };
        let toolbar = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(1.))
            .px_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                button("tests-rerun-failed", "rerun", "Rerun Failed Tests", false, failed_any && !running, cx)
                    .when(failed_any && !running, |d| {
                        d.on_click(cx.listener(|_, _, _, cx| cx.emit(TestEvt::RerunFailed)))
                    }),
            )
            .when(snapshots && !running, |d| {
                d.child(
                    button("tests-update-snapshots", "refresh", "Update Snapshots", false, true, cx)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(TestEvt::UpdateSnapshots))),
                )
            })
            .child(button("tests-show-passed", "show-passed", "Show Passed", self.show_passed, true, cx).on_click(
                cx.listener(|this, _, _, cx| {
                    this.show_passed = !this.show_passed;
                    cx.notify();
                }),
            ))
            .child(button("tests-show-ignored", "show-ignored", "Show Ignored", self.show_ignored, true, cx).on_click(
                cx.listener(|this, _, _, cx| {
                    this.show_ignored = !this.show_ignored;
                    cx.notify();
                }),
            ))
            .child(
                button(
                    "tests-expand",
                    "expand-all",
                    &crate::shell::ctxmenu::tip("Expand All", &ExpandAll, cx),
                    false,
                    true,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_collapsed(false, cx))),
            )
            .child(
                button(
                    "tests-collapse",
                    "collapse-all",
                    &crate::shell::ctxmenu::tip("Collapse All", &CollapseAll, cx),
                    false,
                    true,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_collapsed(true, cx))),
            )
            .child(button("tests-export", "export", "Export Test Results", false, true, cx).on_click(cx.listener(
                |this, e: &ClickEvent, _, cx| {
                    this.export_menu = Some(e.position() + point(px(0.), px(12.)));
                    cx.notify();
                },
            )))
            .child(
                button("tests-options", "more", "Test Runner Options", self.options_menu.is_some(), true, cx).on_click(
                    cx.listener(|this, e: &ClickEvent, _, cx| {
                        this.options_menu = Some(e.position() + point(px(0.), px(12.)));
                        cx.notify();
                    }),
                ),
            );
        let export_menu = self.export_menu.map(|at| {
            use crate::testing::testexport::Format;
            let (pick, close) = (cx.entity(), cx.entity());
            let rows = [crate::ui::ctxpop::Row::item(0, "HTML"), crate::ui::ctxpop::Row::item(1, "XML")];
            crate::ui::ctxpop::menu(
                "tests-export-menu",
                at,
                &rows,
                move |id| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |p, cx| p.export(if id == 0 { Format::Html } else { Format::Xml }, cx))
                    })
                },
                move |_, cx| {
                    close.update(cx, |p, cx| {
                        p.export_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let (options_menu, row_menu) = (self.options_view(cx), self.row_view(cx));
        let shown = rows.len();
        let list = uniform_list(
            "test-rows",
            rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let p = *theme::palette(cx);
                let go = framework_of(&this.config) == Some(Framework::Go);
                let r = &this.feed.lock().results;
                let roots: Vec<&str> = r.roots.iter().filter(|_| go).map(|&i| r.nodes[i].name.as_str()).collect();
                let shared = shared_package_path(&roots);
                range
                    .filter_map(|k| rows.get(k).map(|&(i, depth)| (k, i, depth)))
                    .filter_map(|(k, i, depth)| {
                        let n = r.get(i)?;
                        let group = !n.children.is_empty();
                        let (status, ms) = (r.status(i), r.duration(i));
                        let name = n.name.clone();
                        let label = if n.path.len() == 1 { &n.name[shared..] } else { &n.name };
                        // The end of an import path tells packages apart: that end stays when it is cut.
                        let package = go && n.path.len() == 1;
                        Some(
                            div()
                                .id(("test-row", k))
                                .w_full()
                                .debug_selector(move || format!("test-row-{name}"))
                                .h(metrics::row())
                                .pl(px(6. + 14. * depth as f32))
                                .pr_2()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.))
                                .cursor_pointer()
                                .when(this.selected == Some(i), |d| d.bg(p.selected))
                                .when(this.selected != Some(i), |d| d.hover(|d| d.bg(p.hover)))
                                .child(div().w(px(12.)).flex_none().when(group, |d| {
                                    d.child(icons::icon(
                                        if this.collapsed.contains(&i) { "chevron-right" } else { "chevron-down" },
                                        px(12.),
                                        cx,
                                    ))
                                }))
                                .child(icons::icon(Self::status_icon(status), px(14.), cx))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .map(|d| if package { d.text_ellipsis_start() } else { d.text_ellipsis() })
                                        .child(label.to_owned()),
                                )
                                .children(
                                    ms.map(|ms| div().flex_none().text_color(p.fg_muted).child(format_duration(ms))),
                                )
                                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                    window.focus(&this.focus, cx);
                                    if e.click_count() >= 2 {
                                        this.jump(i, true, cx);
                                        return;
                                    }
                                    if group && e.position().x < px(20. + 14.) && !this.collapsed.remove(&i) {
                                        this.collapsed.insert(i);
                                    }
                                    this.selected = Some(i);
                                    cx.emit(TestEvt::Selected);
                                    if this.navigates_on_click() {
                                        this.jump(i, false, cx);
                                    }
                                    cx.notify();
                                }))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                        window.focus(&this.focus, cx);
                                        this.selected = Some(i);
                                        this.row_menu = Some((i, e.position));
                                        cx.emit(TestEvt::Selected);
                                        cx.notify();
                                    }),
                                ),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full();
        let empty = (shown == 0).then(|| {
            let text = if running {
                "Waiting for test results\u{2026}"
            } else if outcome.is_none() {
                "No test results"
            } else {
                "Passed tests are hidden"
            };
            div().id("tests-empty").debug_selector(|| "tests-empty".into()).p_2().text_color(p.fg_muted).child(text)
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .key_context("TestTree")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &ExpandAll, _, cx| this.set_collapsed(false, cx)))
            .on_action(cx.listener(|this, _: &CollapseAll, _, cx| this.set_collapsed(true, cx)))
            .on_action(cx.listener(|this, _: &ToggleNavigateWithSingleClick, _, cx| this.toggle_navigate_on_click(cx)))
            .on_action(cx.listener(|_, _: &UpdateSnapshots, _, cx| cx.emit(TestEvt::UpdateSnapshots)))
            .child(status_bar)
            .child(toolbar)
            .child(div().flex_1().min_h_0().children(empty.is_none().then_some(list)).children(empty))
            .children(export_menu)
            .children(options_menu)
            .children(row_menu)
    }
}
