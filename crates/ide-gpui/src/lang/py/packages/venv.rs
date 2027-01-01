//! Create Virtual Environment (the "Generate new" side of `AddInterpreterDialog.tsx` of the web version): a
//! tool among the installed ones (venv, uv, Poetry, Pipenv, conda), the base interpreter, the location and
//! whether the base's packages are inherited. The host creates the environment through
//! `sdk_python_create_venv` as a background task after the dialog has closed, and the new interpreter becomes the
//! project interpreter.

use crate::app::backend::Backend;
use crate::lang::py::python::{Interpreters, InterpretersEvent};
use crate::ui::theme;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::{IdeEvent, RequestId, TaskId};
use ide_host::ops::{self, Channel};
use ide_sdk::SdkKind;
use ide_sdk::python::VenvTool;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

actions!(python, [CreateVirtualEnvironment]);

/// The tools in the web version's order, with the command each needs on PATH.
const TOOLS: [(VenvTool, &str, &str); 5] = [
    (VenvTool::Venv, "Virtualenv", ""),
    (VenvTool::Uv, "uv", "uv"),
    (VenvTool::Poetry, "Poetry", "poetry"),
    (VenvTool::Pipenv, "Pipenv", "pipenv"),
    (VenvTool::Conda, "Conda", "conda"),
];

/// How many output lines a failure shows.
const LOG_LINES: usize = 12;

pub fn tool_label(tool: VenvTool) -> &'static str {
    TOOLS.iter().find(|(t, ..)| *t == tool).map_or("", |(_, label, _)| label)
}

/// Poetry and Pipenv keep the environment where they choose: the location is not asked for.
pub fn asks_location(tool: VenvTool) -> bool {
    !matches!(tool, VenvTool::Poetry | VenvTool::Pipenv)
}

/// Only venv and uv can give the environment the base interpreter's packages.
pub fn can_inherit(tool: VenvTool) -> bool {
    matches!(tool, VenvTool::Venv | VenvTool::Uv)
}

/// The tool a project's lock file asks for, when it is installed; else venv.
pub fn suggested_tool(root: &Path, installed: &[VenvTool]) -> VenvTool {
    let wanted = if root.join("uv.lock").is_file() {
        VenvTool::Uv
    } else if root.join("poetry.lock").is_file() {
        VenvTool::Poetry
    } else if root.join("Pipfile").is_file() {
        VenvTool::Pipenv
    } else {
        VenvTool::Venv
    };
    if installed.contains(&wanted) { wanted } else { VenvTool::Venv }
}

/// What the dialog offers, read on the host: the installed tools and the interpreters an environment can
/// build on (not environments themselves), as (path, label).
pub(crate) struct Offer {
    pub tools: Vec<VenvTool>,
    pub bases: Vec<(PathBuf, String)>,
}

pub(crate) async fn offer(host: &Arc<ide_host::Host>, window: &str) -> ide_core::IdeResult<Offer> {
    let search = ide_core::tool_path::search_path();
    let tools = TOOLS
        .iter()
        .filter(|(_, _, command)| command.is_empty() || ide_core::process::find_executable(command, &search).is_some())
        .map(|(tool, ..)| *tool)
        .collect();
    let sdks = ops::sdk::sdk_detect(host, window, SdkKind::Python).await?;
    let mut bases: Vec<(PathBuf, String)> = Vec::new();
    for sdk in sdks {
        let path = sdk.path.to_path_buf();
        if matches!(sdk.source.as_str(), "venv" | "pipenv" | "hatch" | "poetry")
            || bases.iter().any(|(p, _)| *p == path)
        {
            continue;
        }
        let label = if sdk.name.is_empty() { path.display().to_string() } else { sdk.name.clone() };
        bases.push((path, label));
    }
    Ok(Offer { tools, bases })
}

pub enum VenvEvent {
    /// The environment is being created in the background.
    Started,
}

pub struct VenvDialog {
    backend: Backend,
    root: PathBuf,
    interpreters: Entity<Interpreters>,
    pub tools: Vec<VenvTool>,
    pub tool: VenvTool,
    pub bases: Vec<(PathBuf, String)>,
    pub base: Option<PathBuf>,
    pub location: Entity<InputState>,
    pub inherit: bool,
    pub error: Option<String>,
    loading: Option<Task<()>>,
}

impl EventEmitter<VenvEvent> for VenvDialog {}

impl VenvDialog {
    pub fn new(
        backend: Backend,
        root: PathBuf,
        interpreters: Entity<Interpreters>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let default = root.join(".venv").display().to_string();
        let location = cx.new(|cx| InputState::new(window, cx).placeholder("Location").default_value(default));
        let task = backend.call_trusted(cx, move |host, w| async move { offer(&host, &w).await });
        let suggest_root = root.clone();
        let loading = cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(offer) => {
                        this.tool = suggested_tool(&suggest_root, &offer.tools);
                        this.tools = offer.tools;
                        this.base = offer.bases.first().map(|(p, _)| p.clone());
                        this.bases = offer.bases;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                this.loading = None;
                cx.notify();
            })
            .ok();
        });
        Self {
            backend,
            root,
            interpreters,
            tools: vec![VenvTool::Venv],
            tool: VenvTool::Venv,
            bases: Vec::new(),
            base: None,
            location,
            inherit: false,
            error: None,
            loading: Some(loading),
        }
    }

    pub fn loading(&self) -> bool {
        self.loading.is_some()
    }

    pub fn set_tool(&mut self, tool: VenvTool, cx: &mut Context<Self>) {
        self.tool = tool;
        cx.notify();
    }

    pub fn set_base(&mut self, base: PathBuf, cx: &mut Context<Self>) {
        self.base = Some(base);
        cx.notify();
    }

    pub fn set_inherit(&mut self, on: bool, cx: &mut Context<Self>) {
        self.inherit = on;
        cx.notify();
    }

    /// Where the environment goes: the location field, relative to the project.
    fn location(&self, cx: &App) -> PathBuf {
        let text = self.location.read(cx).value().trim().to_owned();
        let text = if text.is_empty() { ".venv".to_owned() } else { text };
        match text.strip_prefix("~/").and_then(|rest| dirs::home_dir().map(|h| h.join(rest))) {
            Some(home) => home,
            None => self.root.join(text),
        }
    }

    /// Starts creating the environment and emits [`VenvEvent::Started`]; the rest is up to [`create`].
    pub fn create(&mut self, cx: &mut Context<Self>) {
        let Some(base) = self.base.clone() else {
            self.error = Some("Choose the base interpreter.".into());
            cx.notify();
            return;
        };
        let new = NewVenv {
            tool: self.tool,
            base,
            location: if asks_location(self.tool) { self.location(cx) } else { self.root.clone() },
            inherit: self.inherit && can_inherit(self.tool),
        };
        create(&self.backend, self.root.clone(), new, &self.interpreters, cx);
        cx.emit(VenvEvent::Started);
    }
}

struct NewVenv {
    tool: VenvTool,
    base: PathBuf,
    location: PathBuf,
    inherit: bool,
}

/// Creates the environment as a background task that can be cancelled. Its interpreter becomes that of the project at
/// `root`, if that is still the open one; a failure is told with the last lines the tool printed.
fn create(backend: &Backend, root: PathBuf, new: NewVenv, interpreters: &Entity<Interpreters>, cx: &mut App) {
    let NewVenv { tool, base, location, inherit } = new;
    let request = RequestId::next();
    let title = format!("Creating {} environment", tool_label(tool));
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let printed = log.clone();
    let task = backend.call_trusted(cx, move |host, w| async move {
        let sink = host.window_sink(&w);
        let id = TaskId::next();
        let cancel_host = host.clone();
        let _cancel = ide_core::task::on_cancel(id, move || cancel_host.cancel_request(request));
        let progress = move |message: Option<String>, done: bool| IdeEvent::Task {
            id,
            title: title.clone(),
            message,
            fraction: None,
            done,
            cancellable: !done,
        };
        sink.emit(progress(None, false));
        let (task_sink, line_progress) = (sink.clone(), progress.clone());
        let channel = Channel::new(move |line: String| {
            task_sink.emit(line_progress(Some(line.clone()), false));
            if let Ok(mut log) = printed.lock() {
                log.push(line);
                let over = log.len().saturating_sub(LOG_LINES);
                log.drain(..over);
            }
        });
        let result =
            ops::sdk::sdk_python_create_venv(&host, &w, tool, base, location, false, inherit, request, channel).await;
        sink.emit(progress(None, true));
        result
    });
    let interpreters = interpreters.downgrade();
    cx.spawn(async move |cx| {
        let result = task.await;
        interpreters
            .update(cx, |p, cx| match result {
                Ok(sdk) if p.status().is_some_and(|s| s.root == root) => p.select(sdk.path.to_path_buf(), cx),
                Ok(_) => {}
                Err(e) if e.kind == ErrorKind::Cancelled => {}
                Err(e) => {
                    let lines = log.lock().map(|l| l.clone()).unwrap_or_default();
                    cx.emit(InterpretersEvent::Failed(failure(&e.message, &lines)));
                }
            })
            .ok();
    })
    .detach();
}

/// The error and the output it does not already quote.
fn failure(error: &str, output: &[String]) -> String {
    let rest = output.iter().filter(|line| !line.trim().is_empty() && !error.contains(line.trim()));
    let lines = std::iter::once(format!("Cannot create the environment: {error}")).chain(rest.cloned());
    lines.collect::<Vec<_>>().join("\n")
}

pub(crate) fn chip(id: String, label: String, on: bool, cx: &App) -> Stateful<Div> {
    let p = *theme::palette(cx);
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .px(px(8.))
        .py(px(2.))
        .rounded(theme::metrics::control_radius())
        .cursor_pointer()
        .when(on, |d| d.bg(p.tab_selected))
        .when(!on, |d| d.hover(|d| d.bg(p.toolbar_hover)))
        .child(label)
}

impl Render for VenvDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let label = |text: &'static str| div().w(px(130.)).flex_none().text_color(p.fg_muted).child(text);
        let row = || div().flex().flex_row().flex_wrap().items_center().gap_1();
        let tools = self.tools.iter().map(|&tool| {
            chip(
                format!("venv-tool-{}", tool_label(tool).to_lowercase()),
                tool_label(tool).into(),
                tool == self.tool,
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.set_tool(tool, cx)))
        });
        let bases = self.bases.iter().enumerate().map(|(i, (path, name))| {
            let path = path.clone();
            chip(format!("venv-base-{i}"), name.clone(), self.base.as_ref() == Some(&path), cx)
                .tooltip(theme::tooltip(path.display().to_string()))
                .on_click(cx.listener(move |this, _, _, cx| this.set_base(path.clone(), cx)))
        });
        let inherit = self.inherit;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(560.))
            .child(row().child(label("Environment")).children(tools))
            .child(
                row()
                    .child(label("Base interpreter"))
                    .children(bases)
                    .when(self.bases.is_empty() && !self.loading(), |d| {
                        d.child(div().text_color(p.fg_muted).child("No Python found"))
                    }),
            )
            .when(asks_location(self.tool), |d| {
                d.child(
                    row()
                        .flex_nowrap()
                        .child(label("Location"))
                        .child(div().flex_1().child(Input::new(&self.location))),
                )
            })
            .when(can_inherit(self.tool), |d| {
                d.child(
                    div()
                        .debug_selector(|| "venv-inherit".into())
                        .child(
                            Checkbox::new("venv-inherit")
                                .label("Inherit packages from base interpreter")
                                .checked(inherit),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| this.set_inherit(!inherit, cx)),
                        ),
                )
            })
            .when_some(self.error.clone(), |d, error| {
                d.child(div().debug_selector(|| "venv-error".into()).text_color(p.danger).child(error))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_failure_quotes_the_output_once() {
        let output = ["Collecting".to_owned(), "No module named venv".to_owned()];
        assert_eq!(
            failure("exit code 1\nNo module named venv", &output),
            "Cannot create the environment: exit code 1\nNo module named venv\nCollecting"
        );
    }

    #[test]
    fn a_lock_file_suggests_its_tool_when_it_is_installed() {
        let dir = tempfile::tempdir().unwrap();
        let all = [VenvTool::Venv, VenvTool::Uv, VenvTool::Poetry, VenvTool::Pipenv];
        assert_eq!(suggested_tool(dir.path(), &all), VenvTool::Venv);
        std::fs::write(dir.path().join("poetry.lock"), "").unwrap();
        assert_eq!(suggested_tool(dir.path(), &all), VenvTool::Poetry);
        assert_eq!(suggested_tool(dir.path(), &[VenvTool::Venv]), VenvTool::Venv, "not installed");
        std::fs::write(dir.path().join("uv.lock"), "").unwrap();
        assert_eq!(suggested_tool(dir.path(), &all), VenvTool::Uv);
        assert!(!asks_location(VenvTool::Poetry) && asks_location(VenvTool::Uv));
        assert!(can_inherit(VenvTool::Venv) && !can_inherit(VenvTool::Conda));
    }
}
