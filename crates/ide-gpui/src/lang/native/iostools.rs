//! The iOS Tools window: fastlane's lanes, the pods of CocoaPods and the Swift packages of the project, with the
//! commands of each tool. The project's files are read and never run for it; a command runs in the Run window, and only
//! in a trusted project.

pub mod tree;

use crate::backend::{Backend, BackendEvent};
use crate::shell::workspace::{ToolId, Workspace};
use crate::ui::icons;
use crate::ui::prompt::{Choice, Level, Prompt};
use crate::ui::theme::{self, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, Pos, RequestId};
use ide_host::ops;
use ide_host::ops::ios_tools::PackageKind;
use ide_language::apple::fastlane::Lane;
use ide_run::RunConfig;
use ide_run::ios::{
    IosTools, PackageCommand, PodCommand, is_source, lane_arguments, lane_config, package_config, pod_config,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tree::{Node, Row, Updates};

actions!(ios, [ShowIosTools]);

const EMPTY: &str = "No Fastfile, Podfile or Swift packages found in the project.";
const LOADING: &str = "Reading the project\u{2026}";

/// The sections of the window: what Install, Update and Check for Updates act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Section {
    Pods(usize),
    Packages(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Run,
    RunWithOptions,
    EditConfiguration,
    CopyCommand,
    Source,
    Install,
    Update,
    UpdateOne,
    Outdated,
    RepoUpdate,
    Deintegrate,
    Reset,
    Website,
    CopyVersion,
}

impl Command {
    const ALL: [Command; 14] = [
        Command::Run,
        Command::RunWithOptions,
        Command::EditConfiguration,
        Command::CopyCommand,
        Command::Source,
        Command::Install,
        Command::Update,
        Command::UpdateOne,
        Command::Outdated,
        Command::RepoUpdate,
        Command::Deintegrate,
        Command::Reset,
        Command::Website,
        Command::CopyVersion,
    ];
}

pub struct IosToolsPanel {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    root: Option<PathBuf>,
    tools: Option<IosTools>,
    error: Option<String>,
    updates: Updates,
    /// The checks for newer versions that run, by section.
    checking: HashMap<Section, RequestId>,
    toggled: HashSet<String>,
    selected: Option<String>,
    menu: Option<(String, Point<Pixels>)>,
    /// The project was not read yet: it is when the window shows.
    unread: bool,
    /// Counts the reads asked for: only the latest one's result is shown.
    generation: u64,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _events: Subscription,
}

impl IosToolsPanel {
    pub fn new(workspace: WeakEntity<Workspace>, backend: Backend, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. }) => this.reload_if_read(cx),
            BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. })
                if created.iter().chain(modified).chain(removed).any(|p| is_source(p)) =>
            {
                this.reload_if_read(cx)
            }
            _ => {}
        });
        Self {
            workspace,
            backend,
            root: None,
            tools: None,
            error: None,
            updates: HashMap::new(),
            checking: HashMap::new(),
            toggled: HashSet::new(),
            selected: None,
            menu: None,
            unread: false,
            generation: 0,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _events: events,
        }
    }

    /// Another project is open in the window: it is read when the tool window shows.
    pub fn project_opened(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        for request in std::mem::take(&mut self.checking).into_values() {
            self.backend.host.cancel_request(request);
        }
        self.generation += 1;
        self.root = Some(root);
        self.unread = true;
        self.tools = None;
        self.error = None;
        self.updates.clear();
        self.toggled.clear();
        self.selected = None;
        self.menu = None;
        cx.notify();
    }

    fn reload_if_read(&mut self, cx: &mut Context<Self>) {
        if self.tools.is_some() || self.error.is_some() {
            self.reload(cx);
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.root.is_none() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        let task = self.backend.call(cx, |host, w| async move { ops::ios_tools::ios_tools(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(tools) => {
                        this.error = None;
                        this.tools = Some(tools);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                let rows = this.rows();
                this.selected = this.selected.take().filter(|k| rows.iter().any(|r| r.key == *k));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn rows(&self) -> Vec<Row> {
        let (Some(tools), Some(root)) = (&self.tools, &self.root) else { return Vec::new() };
        tree::rows(tools, &self.updates, root, &self.toggled)
    }

    /// The rows on screen as text, indented by two spaces a level.
    pub fn visible_rows(&self) -> Vec<String> {
        let line = |r: Row| {
            let update = r.update.map(|u| format!("-> {u}"));
            let parts = [Some(r.label), Some(r.detail), update, r.warning.map(|w| format!("[{w}]"))];
            let parts: Vec<String> = parts.into_iter().flatten().filter(|p| !p.is_empty()).collect();
            format!("{}{}", "  ".repeat(r.depth), parts.join(" | "))
        };
        self.rows().into_iter().map(line).collect()
    }

    fn row(&self, key: &str) -> Option<Row> {
        self.rows().into_iter().find(|r| r.key == key)
    }

    fn section_of(&self, node: &Node) -> Option<Section> {
        match node {
            Node::Pods(i) | Node::Pod(i, _) => Some(Section::Pods(*i)),
            Node::Packages(i) | Node::Package(i, _) => Some(Section::Packages(*i)),
            _ => None,
        }
    }

    /// The section a button of the toolbar acts on: that of the selected row, else the only one there is.
    fn section(&self) -> Option<Section> {
        let rows = self.rows();
        let at = self.selected.as_ref().and_then(|k| rows.iter().position(|r| r.key == *k));
        if let Some(at) = at {
            // A folder belongs to the row above it that is a section.
            return rows[..=at].iter().rev().find(|r| r.depth == 0).and_then(|r| self.section_of(&r.node));
        }
        let tools = self.tools.as_ref()?;
        match (tools.pods.len(), tools.packages.len()) {
            (1, 0) => Some(Section::Pods(0)),
            (0, 1) => Some(Section::Packages(0)),
            _ => None,
        }
    }

    fn lane(&self, node: &Node) -> Option<(&ide_run::ios::FastlaneProject, &PathBuf, &Lane)> {
        let Node::Lane(at, index) = node else { return None };
        let project = self.tools.as_ref()?.fastlane.get(*at)?;
        let (file, lane) = project.lanes.get(*index)?;
        Some((project, file, lane))
    }

    fn config_of(&self, node: &Node, options: &[String]) -> Option<RunConfig> {
        let (project, _, lane) = self.lane(node).filter(|(.., lane)| !lane.private)?;
        Some(lane_config(&project.dir, project.bundler, lane, options))
    }

    /// The configuration `command` runs for a section; `one`: the pod or package it is about.
    fn section_config(&self, section: Section, command: Command, one: Option<&str>) -> Option<RunConfig> {
        let tools = self.tools.as_ref()?;
        match section {
            Section::Pods(i) => {
                let project = tools.pods.get(i)?;
                let command = match command {
                    Command::Install => PodCommand::Install,
                    Command::Update => PodCommand::Update,
                    Command::UpdateOne => PodCommand::UpdateOne(one?.to_owned()),
                    Command::RepoUpdate => PodCommand::RepoUpdate,
                    Command::Deintegrate => PodCommand::Deintegrate,
                    _ => return None,
                };
                Some(pod_config(&project.dir, project.bundler, &command))
            }
            Section::Packages(i) => {
                let project = tools.packages.get(i)?;
                let command = match command {
                    Command::Install => PackageCommand::Resolve,
                    Command::Update => PackageCommand::Update,
                    Command::UpdateOne => PackageCommand::UpdateOne(one?.to_owned()),
                    Command::Reset => PackageCommand::Reset,
                    _ => return None,
                };
                package_config(project, &command).filter(|c| c.command != "xcodebuild" || cfg!(target_os = "macos"))
            }
        }
    }

    /// Whether the newer versions of a section can be asked for.
    fn can_check(&self, section: Section) -> bool {
        let Some(tools) = &self.tools else { return false };
        match section {
            Section::Pods(i) => tools.pods.get(i).is_some_and(|p| p.lock.is_some()),
            Section::Packages(i) => {
                tools.packages.get(i).is_some_and(|p| p.container.is_none() && !p.requests.is_empty())
            }
        }
    }

    /// Runs `config` in the Run window; what it changed is read again when it ends.
    fn start(&mut self, config: RunConfig, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.upgrade() else { return };
        let this = cx.weak_entity();
        // The click may come while the workspace is being updated.
        cx.defer(move |cx| {
            let run = ws.read(cx).run_bar().read(cx).run().clone();
            ws.update(cx, |w, cx| w.show_tool(ToolId::Run, cx));
            let ended =
                move |run: &mut crate::exec::run::Run, _: Option<_>, cx: &mut Context<crate::exec::run::Run>| {
                    run.reload(cx);
                    let this = this.clone();
                    cx.defer(move |cx| _ = this.update(cx, |this, cx| this.changed(cx)));
                };
            run.update(cx, |r, cx| r.start_then(config, ended, cx));
        });
    }

    /// A command ended: the versions may be others now.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.updates.clear();
        self.reload_if_read(cx);
    }

    fn check_updates(&mut self, section: Section, cx: &mut Context<Self>) {
        if let Some(request) = self.checking.remove(&section) {
            self.backend.host.cancel_request(request);
            return cx.notify();
        }
        let Some(tools) = self.tools.as_ref().filter(|_| self.can_check(section)) else { return };
        let (dir, kind) = match section {
            Section::Pods(i) => (tools.pods[i].dir.clone(), PackageKind::Pods),
            Section::Packages(i) => (tools.packages[i].dir.clone(), PackageKind::Swift),
        };
        let request = RequestId::next();
        self.checking.insert(section, request);
        self.error = None;
        cx.notify();
        let asked = dir.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::ios_tools::ios_outdated(&host, &w, asked, kind, request).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.checking.get(&section) != Some(&request) {
                    return;
                }
                this.checking.remove(&section);
                match result {
                    Ok(found) => {
                        let text = match found.len() {
                            0 => crate::app::locale::text("Everything is up to date.").to_string(),
                            n => crate::app::locale::message("Newer versions found: {count}.", "count", &n.to_string()),
                        };
                        this.updates.insert(dir, found);
                        this.tell(Level::Info, text, cx);
                    }
                    Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn tell(&self, level: Level, text: String, cx: &mut Context<Self>) {
        let ws = self.workspace.clone();
        cx.defer(move |cx| _ = ws.update(cx, |w, cx| w.notify(level, text, cx)));
    }

    /// Opens the file that `node` is declared in, at its line.
    fn jump(&mut self, node: &Node, cx: &mut Context<Self>) {
        let Some(tools) = &self.tools else { return };
        let (path, row) = match node {
            Node::Fastlane(i) => (tools.fastlane[*i].fastfile.clone(), 0),
            Node::Lane(..) => {
                let Some((_, file, lane)) = self.lane(node) else { return };
                (file.clone(), lane.row)
            }
            Node::Pods(i) => (tools.pods[*i].dir.join("Podfile"), 0),
            Node::Pod(i, name) => {
                let project = &tools.pods[*i];
                match project.podfile.pods.iter().find(|p| p.name == *name) {
                    Some(pod) => (project.dir.join("Podfile"), pod.row),
                    None => (project.dir.join("Podfile.lock"), 0),
                }
            }
            Node::Packages(i) | Node::Package(i, _) => {
                let project = &tools.packages[*i];
                let asked = match node {
                    Node::Package(_, name) => project.requests.iter().find(|r| r.identity == *name),
                    _ => None,
                };
                match (&project.container, node, asked) {
                    (None, Node::Packages(_), _) => (project.manifest.clone(), 0),
                    (None, _, Some(request)) => (project.manifest.clone(), request.row),
                    // Xcode's own list of packages is no file to edit.
                    _ => (project.resolved.clone(), 0),
                }
            }
            Node::Folder => return,
        };
        let ws = self.workspace.clone();
        cx.defer(move |cx| {
            _ = ws.update(cx, |w, cx| w.intel().clone().update(cx, |i, cx| i.open(path, Some(Pos::new(row, 0)), cx)))
        });
    }

    fn ask_options(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(ws), Some((_, _, lane))) = (self.workspace.upgrade(), self.lane(node)) else { return };
        let given = |o: &ide_language::apple::fastlane::LaneOption| {
            // A default that is plain text is shown; an expression is Ruby's to work out.
            let default = o.default.as_deref().map(|d| d.trim_matches(['"', '\''])).unwrap_or_default();
            let plain = default.chars().all(|c| c.is_alphanumeric() || "._-".contains(c));
            format!("{}:{}", o.name, if plain { default } else { "" })
        };
        let options: Vec<String> = lane.options.iter().map(given).collect();
        let (this, node, title) = (cx.entity(), node.clone(), format!("fastlane {}", lane.path()));
        let prompt = Prompt {
            title,
            body: "Options as name:value, separated by spaces. One without a value is left out.".into(),
            input: Some(options.join(" ")),
            choices: vec![
                Choice::new("Run", move |line, _, cx| {
                    this.update(cx, |this, cx| {
                        let mut options = lane_arguments(&line.unwrap_or_default());
                        options.retain(|o| !o.ends_with(':'));
                        if let Some(config) = this.config_of(&node, &options) {
                            this.start(config, cx);
                        }
                    })
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        ws.read(cx).overlay().clone().update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn confirm(
        &mut self,
        (title, body, label): (&str, &str, &'static str),
        config: RunConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = self.workspace.upgrade() else { return };
        let this = cx.entity();
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.start(config, cx));
        };
        let choices = vec![Choice::new(label, run).danger(), Choice::cancel()];
        let prompt = Prompt { title: title.into(), body: body.into(), input: None, choices };
        ws.read(cx).overlay().clone().update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn invoke(&mut self, command: Command, key: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
        let node = key.and_then(|k| self.row(k)).map(|r| r.node);
        let section = node.as_ref().and_then(|n| self.section_of(n)).or_else(|| self.section());
        let one = match &node {
            Some(Node::Pod(_, name) | Node::Package(_, name)) => Some(name.clone()),
            _ => None,
        };
        match (command, &node) {
            (Command::Run, Some(node)) => {
                if let Some(config) = self.config_of(node, &[]) {
                    self.start(config, cx);
                }
            }
            (Command::RunWithOptions, Some(node)) => self.ask_options(node, window, cx),
            (Command::EditConfiguration, Some(node)) => {
                let (Some(mut config), Some(ws)) = (self.config_of(node, &[]), self.workspace.upgrade()) else {
                    return;
                };
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
                config.id = format!("user:{:x}", now.map_or(0, |d| d.as_nanos()));
                let bar = ws.read(cx).run_bar().clone();
                bar.update(cx, |b, cx| b.edit_with(config, window, cx));
            }
            (Command::CopyCommand, Some(node)) => {
                if let Some(config) = self.config_of(node, &[]) {
                    let line = std::iter::once(&config.command).chain(&config.args).cloned().collect::<Vec<_>>();
                    cx.write_to_clipboard(ClipboardItem::new_string(line.join(" ")));
                }
            }
            (Command::Source, Some(node)) => self.jump(&node.clone(), cx),
            (Command::Website, Some(Node::Package(i, name))) => {
                if let Some(url) = self.website(*i, name) {
                    cx.open_url(&url);
                }
            }
            (Command::CopyVersion, Some(Node::Pod(i, name))) => {
                let lock = self.tools.as_ref().and_then(|t| t.pods.get(*i)?.lock.as_ref());
                let version = lock.and_then(|l| l.version(name)).unwrap_or_default();
                cx.write_to_clipboard(ClipboardItem::new_string(format!("{name} {version}").trim().to_owned()));
            }
            (Command::CopyVersion, Some(Node::Package(i, name))) => {
                let pin = self.tools.as_ref().and_then(|t| t.packages.get(*i)?.pin(name));
                let text = pin.map(|p| {
                    let revision = p.revision.as_ref().map(|r| format!(" ({r})")).unwrap_or_default();
                    format!("{name} {}{revision}", p.label())
                });
                cx.write_to_clipboard(ClipboardItem::new_string(text.unwrap_or_else(|| name.clone())));
            }
            (Command::Outdated, _) => {
                if let Some(section) = section {
                    self.check_updates(section, cx);
                }
            }
            (Command::Deintegrate | Command::Reset, _) => {
                let Some(config) = section.and_then(|s| self.section_config(s, command, None)) else { return };
                let question = if command == Command::Reset {
                    (
                        "Reset Swift packages?",
                        "This deletes the .build folder: the fetched packages and everything that was built. Package.resolved stays.",
                        "Reset",
                    )
                } else {
                    (
                        "Remove CocoaPods from the project?",
                        "This takes all traces of CocoaPods out of the Xcode project. The Podfile stays, and Pod Install puts them back.",
                        "Deintegrate",
                    )
                };
                self.confirm(question, config, window, cx);
            }
            _ => {
                if let Some(config) = section.and_then(|s| self.section_config(s, command, one.as_deref())) {
                    self.start(config, cx);
                }
            }
        }
    }

    /// The page of a package whose address is one of the web.
    fn website(&self, at: usize, identity: &str) -> Option<String> {
        let project = self.tools.as_ref()?.packages.get(at)?;
        let pinned = project.pin(identity).map(|p| &p.location);
        let url = pinned.or_else(|| project.requests.iter().find(|r| r.identity == identity).map(|r| &r.location))?;
        url.starts_with("https://").then(|| url.trim_end_matches(".git").to_owned())
    }

    /// Enter or a double click: runs a lane, opens where a pod or package is declared, folds the rest.
    fn activate(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.row(key) else { return };
        match &row.node {
            Node::Lane(..) if self.config_of(&row.node, &[]).is_some() => {
                self.invoke(Command::Run, Some(key), window, cx)
            }
            Node::Lane(..) | Node::Pod(..) | Node::Package(..) => self.jump(&row.node, cx),
            _ => self.toggle(key, cx),
        }
    }

    fn toggle(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.toggled.remove(key) {
            self.toggled.insert(key.to_owned());
        }
        cx.notify();
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows();
        let at = self.selected.as_ref().and_then(|k| rows.iter().position(|r| &r.key == k));
        let row = at.and_then(|i| rows.get(i));
        let mut select = |i: usize| {
            self.selected = rows.get(i).map(|r| r.key.clone());
            self.scroll.scroll_to_item(i);
        };
        match (e.keystroke.key.as_str(), row) {
            ("down", _) => select(at.map_or(0, |i| (i + 1).min(rows.len().saturating_sub(1)))),
            ("up", _) => select(at.map_or(0, |i| i.saturating_sub(1))),
            ("right", Some(r)) if r.open == Some(false) => self.toggle(&r.key, cx),
            ("left", Some(r)) if r.open == Some(true) => self.toggle(&r.key, cx),
            ("left", Some(r)) => {
                if let Some(parent) = rows[..at.unwrap_or(0)].iter().rposition(|p| p.depth < r.depth) {
                    select(parent);
                }
            }
            ("enter", Some(r)) => self.activate(&r.key, window, cx),
            ("f4", Some(r)) => self.jump(&r.node, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn menu_rows(&self, key: &str) -> Vec<crate::ui::ctxpop::Row> {
        use crate::ui::ctxpop::Row as R;
        let Some(row) = self.row(key) else { return Vec::new() };
        let item = |command: Command, label: &str| {
            R::item(Command::ALL.iter().position(|c| *c == command).unwrap_or_default(), label)
                .key(format!("ios-menu-{command:?}"))
        };
        let source = || item(Command::Source, "Jump to Source").hint("f4");
        let checking = self.section_of(&row.node).is_some_and(|s| self.checking.contains_key(&s));
        let check = || match checking {
            true => item(Command::Outdated, "Cancel Check for Updates"),
            false => item(Command::Outdated, "Check for Updates"),
        };
        match &row.node {
            Node::Lane(..) if self.config_of(&row.node, &[]).is_some() => vec![
                item(Command::Run, "Run"),
                item(Command::RunWithOptions, "Run with Options\u{2026}"),
                item(Command::EditConfiguration, "Edit Run Configuration\u{2026}"),
                R::Sep,
                source(),
                item(Command::CopyCommand, "Copy Command"),
            ],
            Node::Lane(..) | Node::Fastlane(_) => vec![source()],
            Node::Pods(i) => vec![
                item(Command::Install, "Pod Install"),
                item(Command::Update, "Pod Update"),
                check().when(self.can_check(Section::Pods(*i))),
                R::Sep,
                item(Command::RepoUpdate, "Update Spec Repositories"),
                item(Command::Deintegrate, "Deintegrate CocoaPods\u{2026}"),
                R::Sep,
                source(),
            ],
            Node::Pod(..) => vec![
                item(Command::UpdateOne, "Update This Pod"),
                source(),
                item(Command::CopyVersion, "Copy Name and Version"),
            ],
            Node::Packages(i) => {
                let section = Section::Packages(*i);
                let can = |command| self.section_config(section, command, None).is_some();
                vec![
                    item(Command::Install, "Resolve Swift Packages").when(can(Command::Install)),
                    item(Command::Update, "Update Swift Packages").when(can(Command::Update)),
                    check().when(self.can_check(section)),
                    R::Sep,
                    item(Command::Reset, "Reset Swift Packages\u{2026}").when(can(Command::Reset)),
                    R::Sep,
                    source(),
                ]
            }
            Node::Package(i, name) => vec![
                item(Command::UpdateOne, "Update This Package")
                    .when(self.section_config(Section::Packages(*i), Command::UpdateOne, Some(name)).is_some()),
                source(),
                item(Command::Website, "Open Repository in Browser").when(self.website(*i, name).is_some()),
                item(Command::CopyVersion, "Copy Name and Version"),
            ],
            Node::Folder => Vec::new(),
        }
    }

    fn row_element(&self, i: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let key = row.key.clone();
        let selected = self.selected.as_deref() == Some(key.as_str());
        let label = if row.own_word { crate::app::locale::text(&row.label) } else { row.label.clone().into() };
        let (fold, click, menu, name) = (key.clone(), key.clone(), key, format!("ios-row-{}", row.label));
        let note = |text: SharedString, color: Hsla| {
            div().flex_none().text_color(color).text_size(metrics::fs_small()).child(text)
        };
        div()
            .id(("ios-row", i))
            .debug_selector(move || name.clone())
            .w_full()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * row.depth as f32))
            .pr(px(8.))
            .overflow_hidden()
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().id(("ios-fold", i)).size(px(14.)).flex_none().when_some(row.open, |d, open| {
                let icon = if open { "chevron-down" } else { "chevron-right" };
                d.child(icons::icon_tinted(icon, px(12.), Some(p.fg_muted), cx)).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.toggle(&fold, cx);
                        cx.stop_propagation();
                    },
                ))
            }))
            .child(icons::icon(row.icon, metrics::ICON, cx))
            .child(div().flex_none().child(label))
            .when(!row.detail.is_empty(), |d| {
                let detail = note(row.detail.clone().into(), p.fg_muted).flex_initial().min_w_0().truncate();
                d.child(detail).tooltip(theme::tooltip(format!("{}: {}", row.label, row.detail)))
            })
            .children(row.update.as_ref().map(|u| note(format!("\u{2192} {u}").into(), p.warning)))
            .children(row.warning.map(|w| note(crate::app::locale::text(w), p.warning)))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.selected = Some(click.clone());
                window.focus(&this.focus, cx);
                if e.click_count() >= 2 {
                    this.activate(&click, window, cx);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.selected = Some(menu.clone());
                    this.menu = (!this.menu_rows(&menu).is_empty()).then(|| (menu.clone(), e.position));
                    window.focus(&this.focus, cx);
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let button = |id: &'static str, icon: &'static str, tip: &'static str, enabled: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
                .when(!enabled, |d| d.opacity(0.4))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip.to_owned()))
        };
        let sep = || div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(cx.theme().border);
        let node = self.selected.as_ref().and_then(|k| self.row(k)).map(|r| r.node);
        let lane = node.as_ref().is_some_and(|n| self.config_of(n, &[]).is_some());
        let section = self.section();
        let can = |command| section.is_some_and(|s| self.section_config(s, command, None).is_some());
        let swift = matches!(section, Some(Section::Packages(_)));
        let checking = section.is_some_and(|s| self.checking.contains_key(&s));
        let act = |command: Command| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, window, cx| {
                let key = this.selected.clone();
                // The buttons of a section are about all of it, also when one package of it is selected.
                this.invoke(command, key.as_deref(), window, cx)
            })
        };
        div()
            .flex_none()
            .h(px(28.))
            .px_1()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                button("ios-refresh", "refresh", "Reload", true)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            )
            .child(sep())
            .child(button("ios-run", "run", "Run Lane", lane).when(lane, |d| d.on_click(act(Command::Run))))
            .child(
                button("ios-run-options", "run-anything", "Run Lane with Options\u{2026}", lane)
                    .when(lane, |d| d.on_click(act(Command::RunWithOptions))),
            )
            .child(sep())
            .child(
                button(
                    "ios-install",
                    "download",
                    if swift { "Resolve Swift Packages" } else { "Pod Install" },
                    can(Command::Install),
                )
                .when(can(Command::Install), |d| d.on_click(act(Command::Install))),
            )
            .child(
                button(
                    "ios-update",
                    "arrow-up",
                    if swift { "Update Swift Packages" } else { "Pod Update" },
                    can(Command::Update),
                )
                .when(can(Command::Update), |d| d.on_click(act(Command::Update))),
            )
            .child({
                let enabled = checking || section.is_some_and(|s| self.can_check(s));
                let (icon, tip) = match checking {
                    true => ("stop", "Cancel Check for Updates"),
                    false => ("search", "Check for Updates"),
                };
                button("ios-outdated", icon, tip, enabled).when(enabled, |d| d.on_click(act(Command::Outdated)))
            })
    }
}

impl Focusable for IosToolsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for IosToolsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.unread) {
            self.reload(cx);
        }
        let p = *theme::palette(cx);
        let banner = self.error.clone().map(|text| (text, p.danger)).or_else(|| {
            let text = crate::app::locale::text("Checking for updates\u{2026}").to_string();
            (!self.checking.is_empty()).then_some((text, p.fg_muted))
        });
        let banner = banner.map(|(text, color)| {
            div()
                .id("ios-banner")
                .debug_selector(|| "ios-banner".into())
                .flex_none()
                .px_2()
                .py_1()
                .max_h(px(80.))
                .overflow_y_scroll()
                .text_size(metrics::fs_small())
                .text_color(color)
                .child(text)
        });
        let rows = self.rows();
        let body = if rows.is_empty() {
            let text = if self.tools.is_some() { EMPTY } else { LOADING };
            div()
                .id("ios-empty")
                .debug_selector(|| "ios-empty".into())
                .p(px(12.))
                .text_color(p.fg_muted)
                .child(crate::app::locale::text(text))
                .into_any_element()
        } else {
            let rows: Vec<AnyElement> = rows.iter().enumerate().map(|(i, r)| self.row_element(i, r, cx)).collect();
            div()
                .id("ios-rows")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .p(px(4.))
                .flex()
                .flex_col()
                .children(rows)
                .into_any_element()
        };
        let menu = self.menu.clone().map(|(key, at)| {
            let rows = self.menu_rows(&key);
            let (panel, close) = (cx.entity(), cx.entity());
            crate::ui::ctxpop::menu(
                "ios-menu",
                at,
                &rows,
                move |id| {
                    let (panel, key) = (panel.clone(), key.clone());
                    Box::new(move |_, window, cx| {
                        let Some(command) = Command::ALL.get(id).copied() else { return };
                        panel.update(cx, |this, cx| this.invoke(command, Some(&key), window, cx))
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .id("ios-tools")
            .key_context("IosTools")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(self.toolbar(cx))
            .children(banner)
            .child(body)
            .children(menu)
    }
}

/// Whether the project at `root` shows the window's button from the start.
pub fn is_ios_project(root: &Path, is_file: impl Fn(&Path) -> bool) -> bool {
    ["Podfile", "fastlane/Fastfile", "Package.swift"].iter().any(|name| is_file(&root.join(name)))
}
