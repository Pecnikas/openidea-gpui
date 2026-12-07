//! The project's Python interpreter as the status bar shows it (`PythonStatus.tsx` of the web version):
//! the effective interpreter, the detected ones to choose from, and the choice written to
//! `languages.python.interpreter`. The host restarts the Python language servers on that change and
//! applies the interpreter to runs and terminals.

use crate::backend::{Backend, BackendEvent};
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_host::ops;
use ide_sdk::{Sdk, SdkKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Files that make a project a Python project even before a `.py` file is indexed.
const MARKERS: [&str; 12] = [
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "requirements.txt",
    "Pipfile",
    "pyrightconfig.json",
    "ty.toml",
    "uv.lock",
    "poetry.lock",
    "SConstruct",
    "SConscript",
    ".python-version",
];

const SETTING: &str = "languages.python.interpreter";

/// Whether `path` is a Python source or a file that marks a Python project.
pub fn is_python_path(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    matches!(path.extension().and_then(|e| e.to_str()), Some("py" | "pyi" | "pyw"))
        || MARKERS.contains(&name)
        || (name.starts_with("requirements") && name.ends_with(".txt"))
}

/// A row of the popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub path: PathBuf,
    pub name: String,
    pub source: String,
    /// Shown next to the name when another choice has the same name.
    pub detail: Option<String>,
}

/// What the item last resolved for the project.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub root: PathBuf,
    /// `languages.python.interpreter` as written (empty: detected).
    pub configured: String,
    /// The project has Python files.
    pub visible: bool,
    /// The interpreter runs and the language servers use; `None` when there is none.
    pub python: Option<PathBuf>,
    /// The configured interpreter's executable is gone (runs fall back to the detected one).
    pub missing: bool,
    pub sdks: Vec<Sdk>,
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || a.canonicalize().ok().is_some_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

fn home_relative(path: &Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

impl Status {
    /// Shown when the project has Python files or names an interpreter.
    pub fn shown(&self) -> bool {
        self.visible || !self.configured.trim().is_empty()
    }

    /// A Docker or Compose run target chosen as the interpreter (`target:<id>`).
    pub fn target(&self) -> Option<&str> {
        let c = self.configured.trim();
        c.strip_prefix("target:").map(str::trim)
    }

    /// A configured interpreter the host cannot resolve (its executable is gone).
    pub fn invalid(&self) -> bool {
        self.target().is_none() && !self.configured.trim().is_empty() && (self.missing || self.python.is_none())
    }

    /// The detected interpreters, each once and without the hidden ones, plus the current one when detection missed it.
    pub fn choices(&self, hidden: &[String]) -> Vec<Choice> {
        let mut out: Vec<Choice> = Vec::new();
        for sdk in &self.sdks {
            let path = sdk.path.to_path_buf();
            if out.iter().any(|c| same(&c.path, &path)) || hidden.iter().any(|h| same(Path::new(h), &path)) {
                continue;
            }
            out.push(Choice { path, name: sdk.name.clone(), source: sdk.source.clone(), detail: None });
        }
        if let Some(current) = &self.python
            && !out.iter().any(|c| same(&c.path, current))
        {
            out.push(Choice {
                path: current.clone(),
                name: current.display().to_string(),
                source: String::new(),
                detail: None,
            });
        }
        // Several system interpreters share a name ("Python 3.12"); their paths tell them apart.
        let names: Vec<String> = out.iter().map(|c| c.name.clone()).collect();
        for c in &mut out {
            if names.iter().filter(|n| **n == c.name).count() > 1 {
                c.detail = Some(home_relative(&c.path));
            }
        }
        out
    }

    /// The choice that is in use.
    pub fn is_current(&self, choice: &Choice) -> bool {
        self.target().is_none() && self.python.as_deref().is_some_and(|p| same(p, &choice.path))
    }

    pub fn label(&self, hidden: &[String]) -> String {
        if let Some(target) = self.target() {
            return format!("Python ({target})");
        }
        if self.invalid() {
            return "Invalid interpreter".into();
        }
        self.choices(hidden)
            .into_iter()
            .find(|c| self.is_current(c))
            .map_or_else(|| "No interpreter".into(), |c| c.name)
    }

    pub fn tooltip(&self) -> String {
        if let Some(target) = self.target() {
            return format!("The Python of run target {target}");
        }
        if self.invalid() {
            let fallback = self.python.as_ref().map(|p| format!("; runs use {}", p.display())).unwrap_or_default();
            return format!("The configured interpreter does not exist: {}{fallback}", self.configured.trim());
        }
        self.python.as_ref().map_or_else(|| "No interpreter".into(), |p| p.display().to_string())
    }

    /// Whether the label carries a warning icon.
    pub fn warns(&self) -> bool {
        self.target().is_none() && (self.python.is_none() || self.invalid())
    }
}

/// The value written to the setting: a path inside the project is stored relative to it, so the
/// project settings stay valid in another checkout (the host resolves it against the root).
pub fn setting_value(root: &Path, python: &Path) -> String {
    match python.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('\\', "/"),
        _ => python.to_string_lossy().into_owned(),
    }
}

pub enum InterpretersEvent {
    /// The interpreter was chosen; the text tells the user.
    Selected(String),
    Failed(String),
}

impl EventEmitter<InterpretersEvent> for Interpreters {}

pub struct Interpreters {
    backend: Backend,
    status: Option<Status>,
    /// The project and trust the status was asked for; a change refreshes.
    key: Option<(PathBuf, bool)>,
    /// Detection is slow (it runs every interpreter): kept until something may have changed.
    detected: Option<Vec<Sdk>>,
    refresh: Option<Task<()>>,
    _subscription: Subscription,
}

impl Interpreters {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| {
            let BackendEvent::Ide(event) = event else { return };
            match event {
                IdeEvent::SettingsChanged { .. } => {
                    this.detected = None;
                    this.schedule(cx);
                }
                IdeEvent::IndexState { indexing: false, .. } => this.schedule(cx),
                IdeEvent::FsChanged { created, modified, removed, .. } => {
                    if !created.is_empty() || !removed.is_empty() {
                        this.detected = None;
                    }
                    let marker = |p: &ide_core::IpcPath| {
                        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| MARKERS.contains(&n))
                    };
                    if !created.is_empty() || !removed.is_empty() || modified.iter().any(marker) {
                        this.schedule(cx);
                    }
                }
                _ => {}
            }
        });
        Self { backend, status: None, key: None, detected: None, refresh: None, _subscription: subscription }
    }

    pub fn status(&self) -> Option<&Status> {
        self.status.as_ref().filter(|s| s.shown() && self.key.as_ref().is_some_and(|(root, _)| *root == s.root))
    }

    /// Interpreters removed in Settings › Python › All Interpreters.
    pub fn hidden(&self) -> Vec<String> {
        ops::project::settings_get(&self.backend.host, &self.backend.window).languages.python.hidden_interpreters
    }

    /// Follows the window's project; called with every render of the status bar.
    pub fn sync(&mut self, root: Option<&Path>, trusted: bool, cx: &mut Context<Self>) {
        let key = root.map(|r| (r.to_path_buf(), trusted));
        if key == self.key {
            return;
        }
        self.key = key;
        self.status = None;
        self.detected = None;
        self.refresh = None;
        if self.key.as_ref().is_some_and(|(_, trusted)| *trusted) {
            self.start(Duration::ZERO, cx);
        }
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        if self.key.as_ref().is_some_and(|(_, trusted)| *trusted) {
            self.start(Duration::from_millis(300), cx);
        }
    }

    /// Asks the host again now (tests, and after a choice).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.detected = None;
        self.schedule_now(cx);
    }

    fn schedule_now(&mut self, cx: &mut Context<Self>) {
        if self.key.as_ref().is_some_and(|(_, trusted)| *trusted) {
            self.start(Duration::ZERO, cx);
        }
    }

    fn start(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some((root, _)) = self.key.clone() else { return };
        let detected = self.detected.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let configured = ops::project::settings_get(&host, &w).languages.python.interpreter;
            let visible = has_python_files(&host, &w, &root).await;
            if !visible && configured.trim().is_empty() {
                return Ok(Status { root, configured, visible, ..Default::default() });
            }
            let python = ops::sdk::sdk_python_effective(&host, &w, None).await?.map(|p| p.to_path_buf());
            let missing = !configured.trim().starts_with("target:")
                && ide_sdk::apply::setting_path(&root, &configured).is_some_and(|p| !p.is_file());
            let sdks = match detected {
                Some(sdks) => sdks,
                None => ops::sdk::sdk_detect(&host, &w, SdkKind::Python).await?,
            };
            Ok(Status { root, configured, visible, python, missing, sdks })
        });
        self.refresh = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(status) if this.key.as_ref().is_some_and(|(root, _)| *root == status.root) => {
                        if status.shown() {
                            this.detected = Some(status.sdks.clone());
                        }
                        this.status = Some(status);
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("cannot refresh the Python interpreter: {}", e.message),
                }
                this.refresh = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Whether a refresh is on its way.
    pub fn busy(&self) -> bool {
        self.refresh.is_some()
    }

    /// Makes `python` the project interpreter.
    pub fn select(&mut self, python: PathBuf, cx: &mut Context<Self>) {
        let Some((root, _)) = self.key.clone() else { return };
        let value = setting_value(&root, &python);
        let name = self
            .status
            .as_ref()
            .and_then(|s| s.sdks.iter().find(|sdk| same(&sdk.path, &python)).map(|sdk| sdk.name.clone()))
            .unwrap_or_else(|| python.display().to_string());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let json = serde_json::to_string(&value).unwrap_or_default();
            ops::project::settings_set(&host, &w, ide_workspace::SettingsScope::Project, SETTING.into(), json)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => {
                    cx.emit(InterpretersEvent::Selected(format!("Python interpreter: {name}")));
                    this.refresh(cx);
                }
                Err(e) => {
                    cx.emit(InterpretersEvent::Failed(format!("Cannot select the Python interpreter: {}", e.message)))
                }
            })
            .ok();
        })
        .detach();
    }

    /// Adds an interpreter the user picked: a Python executable or a virtualenv folder.
    pub fn add(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::sdk::sdk_python_interpreter(&host, &w, path.clone()).await.map(|sdk| (path, sdk))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok((_, Some(sdk))) => {
                    if let Some(status) = &mut this.status
                        && !status.sdks.iter().any(|s| same(&s.path, &sdk.path))
                    {
                        status.sdks.push(sdk.clone());
                    }
                    this.select(sdk.path.to_path_buf(), cx);
                }
                Ok((path, None)) => cx.emit(InterpretersEvent::Failed(format!(
                    "{} is not a Python interpreter that can run.",
                    path.display()
                ))),
                Err(e) => cx.emit(InterpretersEvent::Failed(format!("Cannot add the interpreter: {}", e.message))),
            })
            .ok();
        })
        .detach();
    }
}

/// Whether the project has Python files, by the file index (as the web version asks it).
async fn has_python_files(host: &ide_host::Host, window: &str, root: &Path) -> bool {
    if MARKERS.iter().any(|m| root.join(m).is_file()) {
        return true;
    }
    for query in [".py", "requirements"] {
        if let Ok(found) = ops::nav::find_files(host, window, query.into(), 200).await
            && found.iter().any(|f| is_python_path(&f.path))
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn sdk(path: &str, name: &str, source: &str) -> Sdk {
        Sdk {
            path: PathBuf::from(path).into(),
            name: name.into(),
            version: None,
            source: source.into(),
            home: None,
            extra: None,
        }
    }

    #[test]
    fn python_paths_and_markers() {
        for p in ["a/b.py", "x.pyi", "w.pyw", "pyproject.toml", "requirements-dev.txt", "sub/uv.lock"] {
            assert!(is_python_path(Path::new(p)), "{p}");
        }
        for p in ["a.rs", "requirements.md", "notes.txt", "pyproject.toml.bak"] {
            assert!(!is_python_path(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn the_label_names_the_effective_interpreter_or_says_why_there_is_none() {
        let mut s = Status {
            root: "/p".into(),
            visible: true,
            python: Some("/p/.venv/bin/python".into()),
            sdks: vec![
                sdk("/p/.venv/bin/python", "Python 3.12 (.venv)", "venv"),
                sdk("/usr/bin/python3", "Python 3.12", "system"),
            ],
            ..Default::default()
        };
        assert_eq!(s.label(&[]), "Python 3.12 (.venv)");
        assert!(!s.warns());
        s.python = None;
        assert_eq!(s.label(&[]), "No interpreter");
        assert!(s.warns());
        s.configured = "/gone/bin/python".into();
        s.missing = true;
        assert!(s.invalid());
        assert_eq!(s.label(&[]), "Invalid interpreter");
        s.configured = "target:web".into();
        assert!(!s.invalid() && !s.warns());
        assert_eq!(s.label(&[]), "Python (web)");
        assert!(!Status { visible: false, ..Default::default() }.shown());
        assert!(Status { configured: "x".into(), ..Default::default() }.shown());
    }

    #[test]
    fn choices_are_unique_without_hidden_ones_and_keep_an_undetected_current_one() {
        let s = Status {
            root: "/p".into(),
            visible: true,
            python: Some("/opt/py/bin/python".into()),
            sdks: vec![
                sdk("/usr/bin/python3", "Python 3.12", "system"),
                sdk("/usr/bin/python3", "Python 3.12", "system"),
                sdk("/usr/local/bin/python3", "Python 3.12", "system"),
                sdk("/usr/bin/python3.11", "Python 3.11", "system"),
            ],
            ..Default::default()
        };
        let choices = s.choices(&["/usr/bin/python3.11".into()]);
        let paths: Vec<_> = choices.iter().map(|c| c.path.to_string_lossy().into_owned()).collect();
        assert_eq!(paths, ["/usr/bin/python3", "/usr/local/bin/python3", "/opt/py/bin/python"]);
        assert!(choices[0].detail.is_some() && choices[1].detail.is_some(), "equal names show their paths");
        assert!(choices[2].detail.is_none());
        assert!(s.is_current(&choices[2]));
        assert_eq!(s.label(&[]), "/opt/py/bin/python");
    }

    #[test]
    fn a_project_interpreter_is_stored_relative_to_the_project() {
        assert_eq!(setting_value(Path::new("/p"), Path::new("/p/.venv/bin/python")), ".venv/bin/python");
        assert_eq!(setting_value(Path::new("/p"), Path::new("/usr/bin/python3")), "/usr/bin/python3");
    }
}
