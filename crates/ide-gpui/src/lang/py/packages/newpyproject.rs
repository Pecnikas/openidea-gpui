//! File › New Python Project (PyCharm's New Project › Pure Python; the `python` generator of the web version's
//! New Project wizard): the name and location, the environment (uv, Virtualenv, Poetry or none) with uv's project
//! type and Python version or the base interpreter, and a Git repository. The host creates the project with
//! `scaffold_create` (the environment inside the project, as `.venv`), its tools' output shows in the dialog, and
//! the workspace then opens the project, whose interpreter is that environment.

use crate::app::backend::Backend;
use crate::lang::py::packages::venv::chip;
use crate::ui::theme;
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::RequestId;
use ide_host::ops::{self, Channel};
use ide_scaffold::{CreateRequest, ScaffoldEvent, Values};
use ide_sdk::python::VenvTool;
use std::path::PathBuf;

actions!(python, [NewPythonProject]);

/// Where the project's interpreter comes from: the generator's `environment` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Environment {
    Uv,
    Venv,
    Poetry,
    None,
}

impl Environment {
    pub const ALL: [Environment; 4] = [Self::Uv, Self::Venv, Self::Poetry, Self::None];

    pub fn value(self) -> &'static str {
        match self {
            Self::Uv => "uv",
            Self::Venv => "venv",
            Self::Poetry => "poetry",
            Self::None => "none",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Uv => "uv",
            Self::Venv => "Virtualenv",
            Self::Poetry => "Poetry",
            Self::None => "No environment",
        }
    }

    /// The tool that must be installed; venv and no environment need only Python.
    fn tool(self) -> Option<VenvTool> {
        match self {
            Self::Uv => Some(VenvTool::Uv),
            Self::Poetry => Some(VenvTool::Poetry),
            Self::Venv | Self::None => None,
        }
    }

    /// uv picks (or downloads) the Python itself; the others are made from a base interpreter.
    pub fn needs_base(self) -> bool {
        self != Self::Uv
    }
}

/// uv's project types.
pub const KINDS: [(&str, &str); 3] =
    [("--app", "Application"), ("--package", "Packaged application"), ("--lib", "Library")];

/// How many output lines the dialog keeps.
const LOG_LINES: usize = 12;

pub enum NewPythonProjectEvent {
    /// The project exists; the workspace opens it.
    Created(PathBuf),
}

pub struct NewPythonProjectDialog {
    backend: Backend,
    pub name: Entity<InputState>,
    pub location: Entity<InputState>,
    pub version: Entity<InputState>,
    pub environments: Vec<Environment>,
    pub environment: Environment,
    pub kind: &'static str,
    pub bases: Vec<(PathBuf, String)>,
    pub base: Option<PathBuf>,
    pub git: bool,
    pub log: Vec<String>,
    pub error: Option<String>,
    request: Option<RequestId>,
    loading: Option<Task<()>>,
    _events: Option<Task<()>>,
}

impl EventEmitter<NewPythonProjectEvent> for NewPythonProjectDialog {}

impl NewPythonProjectDialog {
    /// `location` is the folder the project goes in (the open project's parent, else the home folder).
    pub fn new(backend: Backend, location: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name").default_value("untitled"));
        let location_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Location").default_value(location.display().to_string())
        });
        let version = cx.new(|cx| InputState::new(window, cx).placeholder("Latest installed"));
        let shown = location.display().to_string();
        let task = backend.call(cx, move |host, w| async move {
            let offer = crate::lang::py::packages::venv::offer(&host, &w).await?;
            let free = ops::scaffold::scaffold_free_name(location, "untitled".into()).await?;
            Ok((offer, free))
        });
        let loading = cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok((offer, free)) => {
                        this.environments = Environment::ALL
                            .into_iter()
                            .filter(|e| e.tool().is_none_or(|t| offer.tools.contains(&t)))
                            .collect();
                        this.environment = if this.environments.contains(&Environment::Uv) {
                            Environment::Uv
                        } else {
                            Environment::Venv
                        };
                        this.base = offer.bases.first().map(|(p, _)| p.clone());
                        this.bases = offer.bases;
                        // A name or location the user typed meanwhile stays.
                        let untouched = this.name.read(cx).value() == "untitled"
                            && this.location.read(cx).value() == shown.as_str();
                        if untouched {
                            this.name.update(cx, |s, cx| s.set_value(free, window, cx));
                        }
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
            name,
            location: location_input,
            version,
            environments: vec![Environment::Venv, Environment::None],
            environment: Environment::Venv,
            kind: KINDS[0].0,
            bases: Vec::new(),
            base: None,
            git: true,
            log: Vec::new(),
            error: None,
            request: None,
            loading: Some(loading),
            _events: None,
        }
    }

    pub fn loading(&self) -> bool {
        self.loading.is_some()
    }

    pub fn busy(&self) -> bool {
        self.request.is_some()
    }

    pub fn set_environment(&mut self, environment: Environment, cx: &mut Context<Self>) {
        self.environment = environment;
        cx.notify();
    }

    pub fn set_kind(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        self.kind = kind;
        cx.notify();
    }

    pub fn set_base(&mut self, base: PathBuf, cx: &mut Context<Self>) {
        self.base = Some(base);
        cx.notify();
    }

    pub fn set_git(&mut self, on: bool, cx: &mut Context<Self>) {
        self.git = on;
        cx.notify();
    }

    fn location_path(&self, cx: &App) -> PathBuf {
        let text = self.location.read(cx).value().trim().to_owned();
        match text.strip_prefix("~/").and_then(|rest| dirs::home_dir().map(|h| h.join(rest))) {
            Some(home) => home,
            None => PathBuf::from(text),
        }
    }

    /// The project folder the dialog would create.
    pub fn target(&self, cx: &App) -> PathBuf {
        self.location_path(cx).join(self.name.read(cx).value().trim())
    }

    /// The generator's values for the current choices.
    pub fn values(&self, cx: &App) -> Values {
        let mut values = Values::new();
        values.insert("environment".into(), self.environment.value().into());
        if self.environment.needs_base() {
            if let Some(base) = &self.base {
                values.insert("interpreter".into(), base.display().to_string());
            }
        } else {
            values.insert("kind".into(), self.kind.into());
            values.insert("python".into(), self.version.read(cx).value().trim().to_owned());
        }
        values
    }

    /// Creates the project; on success [`NewPythonProjectEvent::Created`] is emitted, on failure the error and the tools'
    /// output stay in the dialog (and nothing is left on disk).
    pub fn create(&mut self, cx: &mut Context<Self>) {
        if self.busy() || self.loading() {
            return;
        }
        let location = self.location_path(cx);
        let name = self.name.read(cx).value().trim().to_owned();
        if let Some(e) = ide_scaffold::name_error(&name) {
            self.error = Some(e.into());
            cx.notify();
            return;
        }
        if !location.is_absolute() {
            self.error = Some("Enter the folder the project goes in.".into());
            cx.notify();
            return;
        }
        if self.environment.needs_base() && self.base.is_none() {
            self.error = Some("Choose the base interpreter.".into());
            cx.notify();
            return;
        }
        let req = CreateRequest {
            generator: "python".into(),
            location: location.into(),
            name,
            git: self.git,
            values: self.values(cx),
            tool_dirs: Vec::new(),
        };
        let request = RequestId::next();
        self.request = Some(request);
        self.error = None;
        self.log.clear();
        let (tx, mut rx) = unbounded::<String>();
        let task = self.backend.call(cx, move |host, _| async move {
            let channel = Channel::new(move |event: ScaffoldEvent| {
                let (ScaffoldEvent::Step { text } | ScaffoldEvent::Line { text }) = event;
                tx.unbounded_send(text).ok();
            });
            ops::scaffold::scaffold_create(&host, req, request, channel).await
        });
        self._events = Some(cx.spawn(async move |this, cx| {
            while let Some(line) = rx.next().await {
                let kept = this.update(cx, |this, cx| {
                    this.log.push(line);
                    let over = this.log.len().saturating_sub(LOG_LINES);
                    this.log.drain(..over);
                    cx.notify();
                });
                if kept.is_err() {
                    return;
                }
            }
        }));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.request = None;
                match result {
                    Ok(dir) => cx.emit(NewPythonProjectEvent::Created(dir.to_path_buf())),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Stops a creation in progress; the host removes what it made.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.request {
            self.backend.host.cancel_request(request);
        }
        cx.notify();
    }
}

impl Render for NewPythonProjectDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let label = |text: &'static str| div().w(px(130.)).flex_none().text_color(p.fg_muted).child(text);
        let row = || div().flex().flex_row().flex_wrap().items_center().gap_1();
        let environments = self.environments.iter().map(|&environment| {
            chip(
                format!("newproject-environment-{}", environment.value()),
                environment.label().into(),
                environment == self.environment,
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.set_environment(environment, cx)))
        });
        let kinds = KINDS.iter().map(|&(kind, text)| {
            chip(format!("newproject-kind{kind}"), text.into(), kind == self.kind, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.set_kind(kind, cx)))
        });
        let bases = self.bases.iter().enumerate().map(|(i, (path, name))| {
            let path = path.clone();
            chip(format!("newproject-base-{i}"), name.clone(), self.base.as_ref() == Some(&path), cx)
                .tooltip(theme::tooltip(path.display().to_string()))
                .on_click(cx.listener(move |this, _, _, cx| this.set_base(path.clone(), cx)))
        });
        let git = self.git;
        let target = self.target(cx);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(580.))
            .child(row().flex_nowrap().child(label("Name")).child(div().flex_1().child(Input::new(&self.name))))
            .child(row().flex_nowrap().child(label("Location")).child(div().flex_1().child(Input::new(&self.location))))
            .child(
                div()
                    .debug_selector(|| "newproject-target".into())
                    .pl(px(134.))
                    .text_size(theme::metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(format!("Project folder: {}", target.display())),
            )
            .child(row().child(label("Environment")).children(environments))
            .when(!self.environment.needs_base(), |d| {
                d.child(row().child(label("Type")).children(kinds)).child(
                    row()
                        .flex_nowrap()
                        .child(label("Python version"))
                        .child(div().flex_1().child(Input::new(&self.version))),
                )
            })
            .when(self.environment.needs_base(), |d| {
                d.child(
                    row()
                        .child(label("Base interpreter"))
                        .children(bases)
                        .when(self.bases.is_empty() && !self.loading(), |d| {
                            d.child(div().text_color(p.fg_muted).child("No Python found"))
                        }),
                )
            })
            .child(
                div()
                    .debug_selector(|| "newproject-git".into())
                    .child(Checkbox::new("newproject-git").label("Create Git repository").checked(git))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| this.set_git(!git, cx))),
            )
            .when(!self.log.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .text_size(theme::metrics::fs_small())
                        .text_color(p.fg_muted)
                        .children(self.log.iter().map(|line| div().child(line.clone()))),
                )
            })
            .when_some(self.error.clone(), |d, error| {
                d.child(div().debug_selector(|| "newproject-error".into()).text_color(p.danger).child(error))
            })
    }
}
