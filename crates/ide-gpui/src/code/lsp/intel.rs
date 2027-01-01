//! What the servers of a project report: problems per file, progress, and the places views ask to open.

use super::*;

/// Usages for the Search window, as in [`IntelEvent::References`].
#[derive(Clone)]
pub struct UsageList {
    pub title: String,
    pub places: Vec<(PathBuf, ide_core::Range)>,
    pub origin: (PathBuf, Pos),
    pub access: Vec<Option<ide_lsp::types::ReferenceAccess>>,
    /// The search broke off before it had found all of them.
    pub cut_short: bool,
}

pub enum IntelEvent {
    /// The project\'s Cucumber steps or step definitions changed.
    Cucumber,
    Open(PathBuf, Option<Pos>),
    /// Autoscroll to Source: shows the place and leaves the keyboard where it is.
    Reveal(PathBuf, Pos),
    /// A text that is not the user's to edit, such as a source the debug adapter supplied.
    OpenReadOnly(PathBuf, Option<Pos>),
    Show(ToolId),
    /// Selects a table or column of a connected data source in the Database tool window.
    ShowInDatabase(crate::database::db::Node),
    /// A short list to choose from: label, file, position.
    Pick(String, Vec<(String, PathBuf, Pos)>),
    /// A choice whose rows are made already.
    PickItems(String, Vec<crate::navigate::quick::Item>),
    /// The producer that just published, or None when only the inspection profile changed.
    Diagnostics(PathBuf, Option<String>),
    /// Where a symbol is used: shown in the Search window.
    /// Title, places, the caret they were asked from, and the access of each place when the server classified them.
    References(
        String,
        Vec<(PathBuf, ide_core::Range)>,
        Option<(PathBuf, Pos)>,
        Vec<Option<ide_lsp::types::ReferenceAccess>>,
    ),
    /// The text of an open file changed at one place: lists of places in it follow.
    Edited(PathBuf, ide_core::TextEdit),
    /// A reload or a refactoring replaced the text of an open file: its path, the old text and the new one.
    Replaced(PathBuf, Rc<(String, String)>),
    /// A longer list of the usages the request is still searching for.
    MoreReferences(RequestId, UsageList),
    /// The search for usages is over: all of them, or `None` when it failed or was cancelled.
    ReferencesDone(RequestId, Option<UsageList>),
    /// Asks the editor of the file to list the usages at the place again.
    Usages(PathBuf, Pos),
    /// Opens the file at the place and lists its code actions, as alt-enter does.
    QuickFixes(PathBuf, Pos),
    Changed,
    /// A language server became ready: answers asked while it started may have been empty.
    Ready,
    /// A server runs but something keeps it from working well; `install_tool` is the tool that fixes it, or empty.
    Warning {
        name: String,
        message: String,
        install_tool: String,
    },
    /// A server could not start: its program is missing, or its configuration cannot launch it.
    Unavailable {
        name: String,
        status: ServerStatus,
        message: Option<String>,
    },
}

impl EventEmitter<IntelEvent> for Intel {}

struct Server {
    name: String,
    status: ServerStatus,
    message: Option<String>,
}

/// What the host reports about code intelligence: diagnostics by file and producer, server state.
#[derive(Default)]
pub struct Intel {
    /// The interpreters of the status bar, for the banner of Python files.
    pub interpreters: Option<WeakEntity<crate::lang::py::python::Interpreters>>,
    diagnostics: BTreeMap<PathBuf, HashMap<String, Vec<ide_core::Diagnostic>>>,
    /// Errors and warnings of each file with each problem once, kept up to date when its diagnostics change.
    tally: BTreeMap<PathBuf, (usize, usize)>,
    servers: BTreeMap<u32, Server>,
    warnings: Vec<String>,
    /// The inspection profile in effect (Settings › Editor › Inspections).
    profile: crate::code::analysis::inspections::Profile,
    /// The Cucumber steps and step definitions of the project.
    pub cucumber: crate::testing::cucumber::Index,
    backend: Option<Backend>,
}

fn tally_of(list: &[ide_core::Diagnostic]) -> (usize, usize) {
    list.iter().fold((0, 0), |(e, w), d| match d.severity {
        Severity::Error => (e + 1, w),
        Severity::Warning => (e, w + 1),
        _ => (e, w),
    })
}

/// A Gradle Kotlin script: kotlin-lsp has no script classpath for it and reports every `plugins`/`java` as unresolved.
pub fn is_gradle_script(path: &Path) -> bool {
    path.to_string_lossy().ends_with(".gradle.kts")
}

impl Intel {
    /// The store of one window, fed by that window's events.
    pub fn new(backend: &Backend, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&backend.events, |this, _, event: &BackendEvent, cx| this.on_backend(event, cx)).detach();
        let mut this = Self { backend: Some(backend.clone()), ..Self::default() };
        this.profile = this.read_profile();
        this
    }

    /// Whether the inspection of `producer` is on.
    pub fn reports_from(&self, producer: &str) -> bool {
        crate::code::analysis::inspections::is_on(&self.profile, producer)
    }

    pub fn backend(&self) -> Option<Backend> {
        self.backend.clone()
    }

    fn read_profile(&self) -> crate::code::analysis::inspections::Profile {
        let Some(backend) = &self.backend else { return Default::default() };
        let settings = match backend.host.project(&backend.window) {
            Ok(project) => project.settings.effective(),
            Err(_) => backend.host.global_settings.effective(),
        };
        crate::code::analysis::inspections::profile_of(&settings)
    }

    /// The settings changed: a new profile shows every file's problems again.
    fn reload_profile(&mut self, cx: &mut Context<Self>) {
        let profile = self.read_profile();
        if profile == self.profile {
            return;
        }
        self.profile = profile;
        let paths: Vec<PathBuf> = self.diagnostics.keys().cloned().collect();
        for path in paths {
            let tally = tally_of(&self.diagnostics_for(&path));
            self.tally.insert(path.clone(), tally);
            cx.emit(IntelEvent::Diagnostics(path, None));
        }
        cx.notify();
    }

    fn on_backend(&mut self, event: &BackendEvent, cx: &mut Context<Self>) {
        let BackendEvent::Ide(event) = event else { return };
        crate::testing::cucumber::files_changed(self, event, cx);
        match event {
            IdeEvent::Diagnostics { path, source, items } => {
                if is_gradle_script(path) {
                    return;
                }
                let mut items = items.clone();
                crate::lang::markup::mdproblems::translate(source, &mut items);
                return self.publish(path.to_path_buf(), source, items, cx);
            }
            IdeEvent::LanguageServer { server, name, label, status, message } => {
                if matches!(status, ServerStatus::Missing | ServerStatus::Misconfigured) {
                    cx.emit(IntelEvent::Unavailable { name: name.clone(), status: *status, message: message.clone() });
                }
                let name = label.clone().unwrap_or_else(|| name.clone());
                let was = self.servers.insert(server.0, Server { name, status: *status, message: message.clone() });
                cx.emit(IntelEvent::Changed);
                if *status == ServerStatus::Ready && was.is_none_or(|s| s.status != ServerStatus::Ready) {
                    cx.emit(IntelEvent::Ready);
                }
            }
            IdeEvent::LanguageServerRemoved { server } => {
                self.servers.remove(&server.0);
                cx.emit(IntelEvent::Changed);
            }
            IdeEvent::LanguageServerWarning { name, message, install_tool } => {
                self.warnings.push(format!("{name}: {message}"));
                let (name, message, install_tool) = (name.clone(), message.clone(), install_tool.clone());
                cx.emit(IntelEvent::Warning { name, message, install_tool });
                cx.emit(IntelEvent::Changed);
            }
            IdeEvent::SettingsChanged { .. } => return self.reload_profile(cx),
            IdeEvent::FsChanged { created, modified, removed, .. } if !removed.is_empty() => {
                // An atomic save removes the file and brings it back.
                let back: Vec<&Path> = created.iter().chain(modified).map(|p| &**p).collect();
                return self.forget_removed(removed, &back, cx);
            }
            _ => return,
        }
        cx.notify();
    }

    /// Drops the problems of deleted files and of the files in deleted folders: a server may never send an empty
    /// list for them.
    fn forget_removed(&mut self, removed: &[ide_core::IpcPath], back: &[&Path], cx: &mut Context<Self>) {
        let gone: Vec<(PathBuf, Vec<String>)> = self
            .diagnostics
            .iter()
            .filter(|(path, _)| removed.iter().any(|r| path.starts_with(&**r)) && !back.contains(&path.as_path()))
            .filter(|(path, _)| !self.backend.as_ref().is_some_and(|b| b.exists(path)))
            .map(|(path, sources)| (path.clone(), sources.keys().cloned().collect()))
            .collect();
        for (path, sources) in gone {
            for source in sources {
                self.publish(path.clone(), &source, Vec::new(), cx);
            }
        }
    }

    /// Replaces what `source` reports for `path`: the host's producers, and checks the app runs itself.
    pub fn publish(&mut self, path: PathBuf, source: &str, items: Vec<ide_core::Diagnostic>, cx: &mut Context<Self>) {
        let by_source = self.diagnostics.entry(path.clone()).or_default();
        if items.is_empty() {
            if by_source.remove(source).is_none() && !by_source.is_empty() {
                return;
            }
        } else {
            by_source.insert(source.to_owned(), items);
        }
        if by_source.is_empty() {
            self.diagnostics.remove(&path);
            self.tally.remove(&path);
        } else {
            let tally = tally_of(&self.diagnostics_for(&path));
            self.tally.insert(path.clone(), tally);
        }
        cx.emit(IntelEvent::Diagnostics(path, Some(source.to_owned())));
        cx.notify();
    }

    /// [`Self::publish`], unless `source` already has exactly these on `path`.
    pub fn publish_changed(
        &mut self,
        path: PathBuf,
        source: &str,
        items: Vec<ide_core::Diagnostic>,
        cx: &mut Context<Self>,
    ) {
        if self.diagnostics.get(&path).and_then(|by| by.get(source)).is_none_or(|known| *known != items) {
            self.publish(path, source, items, cx);
        }
    }

    /// Whether a language server named like `name` is starting or busy (indexing): its answers may miss things yet.
    pub fn is_busy(&self, name: &str) -> bool {
        self.servers
            .values()
            .any(|s| s.name.contains(name) && matches!(s.status, ServerStatus::Busy | ServerStatus::Starting))
    }

    pub fn diagnostics_for(&self, path: &Path) -> Vec<ide_core::Diagnostic> {
        let mut seen = std::collections::HashSet::new();
        self.reports(path).map(|(_, d)| d).filter(|d| seen.insert((d.range, d.severity, d.message.clone()))).collect()
    }

    pub(crate) fn producers(&self, path: &Path) -> impl Iterator<Item = &str> {
        self.diagnostics.get(path).into_iter().flat_map(|by| by.keys().map(String::as_str))
    }

    pub(crate) fn reports(&self, path: &Path) -> impl Iterator<Item = (&str, ide_core::Diagnostic)> {
        self.diagnostics
            .get(path)
            .into_iter()
            .flatten()
            .flat_map(|(source, items)| self.shown(source, items).into_iter().map(move |d| (source.as_str(), d)))
    }

    /// `items` reported under `source` as the inspection profile shows them.
    pub(super) fn shown(&self, source: &str, items: &[ide_core::Diagnostic]) -> Vec<ide_core::Diagnostic> {
        if self.profile.is_empty() && crate::code::analysis::inspections::BUILTINS.iter().all(|b| b.producer != source)
        {
            return items.to_vec();
        }
        let mut out = Vec::with_capacity(items.len());
        let mut start = 0;
        // A source can carry several servers' diagnostics; each server is its own inspection.
        while start < items.len() {
            let producer = items[start].server.as_deref().unwrap_or(source);
            let end = items[start..]
                .iter()
                .position(|d| d.server.as_deref().unwrap_or(source) != producer)
                .map_or(items.len(), |n| start + n);
            out.extend(crate::code::analysis::inspections::apply(&self.profile, producer, &items[start..end]));
            start = end;
        }
        out
    }

    pub fn has_errors(&self, path: &Path) -> bool {
        self.tally.get(path).is_some_and(|t| t.0 > 0)
    }

    /// Every file with problems, in path order.
    pub fn files(&self) -> Vec<(PathBuf, Vec<ide_core::Diagnostic>)> {
        self.diagnostics.keys().map(|p| (p.clone(), self.diagnostics_for(p))).collect()
    }

    /// Errors and warnings over every file, each problem once.
    pub fn counts(&self) -> (usize, usize) {
        self.tally.values().fold((0, 0), |(e, w), t| (e + t.0, w + t.1))
    }

    /// One line per language server: its name and state.
    pub fn server_lines(&self) -> Vec<String> {
        if self.servers.is_empty() {
            return vec!["No language server is running".to_owned()];
        }
        self.servers.values().map(|s| server_text(&s.name, s.status, s.message.as_deref())).collect()
    }

    pub fn status_text(&self) -> String {
        let (errors, warnings) = self.counts();
        let servers: Vec<String> =
            self.servers.values().map(|s| server_text(&s.name, s.status, s.message.as_deref())).collect();
        let servers = if servers.is_empty() { "LSP: none".to_owned() } else { servers.join(", ") };
        let warned = self.warnings.last().map(|w| format!(" ({w})")).unwrap_or_default();
        format!("{errors} errors, {warnings} warnings | {servers}{warned}")
    }

    pub fn open(&mut self, path: PathBuf, pos: Option<Pos>, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::Open(path, pos));
    }

    pub fn reveal(&mut self, path: PathBuf, pos: Pos, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::Reveal(path, pos));
    }

    pub fn open_read_only(&mut self, path: PathBuf, pos: Option<Pos>, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::OpenReadOnly(path, pos));
    }

    pub fn quick_fixes(&mut self, path: PathBuf, at: Pos, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::QuickFixes(path, at));
    }

    pub fn rerun_usages(&mut self, path: PathBuf, at: Pos, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::Usages(path, at));
    }

    pub fn show(&mut self, tool: ToolId, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::Show(tool));
    }

    pub fn references(&mut self, title: String, locations: Vec<(PathBuf, ide_core::Range)>, cx: &mut Context<Self>) {
        self.references_from(title, locations, None, cx)
    }

    /// As `references`, from the caret at `origin`, which the result can be asked for again.
    pub fn references_from(
        &mut self,
        title: String,
        locations: Vec<(PathBuf, ide_core::Range)>,
        origin: Option<(PathBuf, Pos)>,
        cx: &mut Context<Self>,
    ) {
        self.references_classified(title, locations, origin, Vec::new(), cx)
    }

    /// As `references_from`, with the read or write access of each place (empty when there is none).
    pub fn references_classified(
        &mut self,
        title: String,
        locations: Vec<(PathBuf, ide_core::Range)>,
        origin: Option<(PathBuf, Pos)>,
        access: Vec<Option<ide_lsp::types::ReferenceAccess>>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(IntelEvent::References(title, locations, origin, access));
        cx.emit(IntelEvent::Show(ToolId::Search));
    }

    /// The usages found so far by `request`, whose first ones open the Search window.
    pub fn some_references(&mut self, request: RequestId, first: bool, found: UsageList, cx: &mut Context<Self>) {
        if first {
            let UsageList { title, places, origin, access, .. } = found.clone();
            self.references_classified(title, places, Some(origin), access, cx);
        }
        cx.emit(IntelEvent::MoreReferences(request, found));
    }

    pub fn pick_items(&mut self, title: &str, items: Vec<crate::navigate::quick::Item>, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::PickItems(title.to_owned(), items));
    }

    pub fn pick(&mut self, title: &str, items: Vec<(String, PathBuf, Pos)>, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::Pick(title.to_owned(), items));
    }
}

/// A row of a fixed list: the text of the target line, then file and line; the label is kept when the file is unreadable.
pub fn pick_item(label: &str, path: &Path, pos: Pos) -> crate::navigate::quick::Item {
    let line = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| t.lines().nth(pos.line as usize).map(|l| l.trim().to_owned()))
        .filter(|l| !l.is_empty());
    let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    crate::navigate::quick::Item {
        label: line.clone().unwrap_or_else(|| label.to_owned()),
        detail: if line.is_some() { format!("{name}:{}", pos.line + 1) } else { String::new() },
        path: path.to_path_buf(),
        pos: Some(pos),
        find: None,
        run: None,
        pinned: false,
    }
}

pub fn server_text(name: &str, status: ServerStatus, message: Option<&str>) -> String {
    let state = match status {
        ServerStatus::Starting => "starting",
        ServerStatus::Ready => "ready",
        ServerStatus::Busy => "busy",
        ServerStatus::Crashed => "crashed",
        ServerStatus::Stopped => "stopped",
        ServerStatus::Missing => "missing",
        ServerStatus::Misconfigured => "misconfigured",
    };
    match message.filter(|m| !m.is_empty() && !matches!(status, ServerStatus::Ready | ServerStatus::Busy)) {
        Some(message) => format!("{name}: {state} ({message})"),
        None => format!("{name}: {state}"),
    }
}
