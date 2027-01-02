//! The Terminal tool window: its tabs, and the groups they are split into.

use super::*;

struct Tab_ {
    view: Entity<TermView>,
    id: Rc<StdCell<Option<TerminalId>>>,
    sink: Sink,
    serial: usize,
    title: String,
    custom: Option<String>,
    exit: Option<Option<i32>>,
    group: u32,
    /// The key, the operation and the host of a terminal a plugin opened.
    plugin: Option<(String, String, Arc<ide_host::plugins::PluginHost>)>,
}

/// The tab groups the tool window is split into: a group, or groups side by side (`horizontal`) or stacked.
#[derive(Clone, Debug, PartialEq)]
enum Layout {
    Group(u32),
    Split { horizontal: bool, children: Vec<Layout> },
}

impl Layout {
    fn groups(&self, out: &mut Vec<u32>) {
        match self {
            Layout::Group(g) => out.push(*g),
            Layout::Split { children, .. } => children.iter().for_each(|c| c.groups(out)),
        }
    }

    /// Puts `new` beside `anchor`, joining the split it is in when that runs the same way.
    pub(super) fn split(&mut self, anchor: u32, new: u32, horizontal: bool, before: bool) -> bool {
        match self {
            Layout::Group(g) => {
                if *g != anchor {
                    return false;
                }
                let children = if before {
                    vec![Layout::Group(new), Layout::Group(anchor)]
                } else {
                    vec![Layout::Group(anchor), Layout::Group(new)]
                };
                *self = Layout::Split { horizontal, children };
                true
            }
            Layout::Split { horizontal: h, children } => {
                if *h == horizontal
                    && let Some(i) = children.iter().position(|c| *c == Layout::Group(anchor))
                {
                    children.insert(if before { i } else { i + 1 }, Layout::Group(new));
                    return true;
                }
                children.iter_mut().any(|c| c.split(anchor, new, horizontal, before))
            }
        }
    }

    fn remove(&mut self, group: u32) {
        if let Layout::Split { children, .. } = self {
            children.retain(|c| *c != Layout::Group(group));
            children.iter_mut().for_each(|c| c.remove(group));
            if let Layout::Split { horizontal, children } = self {
                *children = std::mem::take(children)
                    .into_iter()
                    .flat_map(|c| match c {
                        Layout::Split { horizontal: h, children: inner } if h == *horizontal => inner,
                        c => vec![c],
                    })
                    .collect();
            }
        }
        if let Layout::Split { children, .. } = self
            && children.len() == 1
            && let Some(only) = children.pop()
        {
            *self = only;
        }
    }
}

#[derive(Clone, Copy)]
enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    fn horizontal(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }

    pub(super) fn before(self) -> bool {
        matches!(self, Edge::Left | Edge::Top)
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Edge::Left => "left",
            Edge::Right => "right",
            Edge::Top => "top",
            Edge::Bottom => "bottom",
        }
    }
}

#[derive(Clone)]
struct DraggedTerm(usize, String);

/// The index of the tab being dragged, set when the drag starts.
struct DragFrom(usize);

impl Global for DragFrom {}

impl Render for DraggedTerm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div().px(px(8.)).py(px(3.)).rounded(metrics::TAB_RADIUS).bg(p.tab_selected).child(self.1.clone())
    }
}

/// The options of a new tab from Settings › Tools › Terminal: an explicit `shell` or `dir` of the tab
/// wins over the configured shell and start directory (relative to the project `root`).
pub fn tab_options(
    settings: &ide_core::workflow_settings::TerminalSettings,
    root: &Path,
    shell: Option<String>,
    dir: Option<PathBuf>,
    cols: u16,
    rows: u16,
) -> TerminalOptions {
    let configured = settings.shell_path.trim();
    let start = settings.start_directory.trim();
    let cwd = dir.unwrap_or_else(|| if start.is_empty() { root.to_path_buf() } else { root.join(start) });
    TerminalOptions {
        cwd: cwd.into(),
        shell: shell.or_else(|| (!configured.is_empty()).then(|| configured.to_owned())),
        args: Vec::new(),
        env: settings.env.clone(),
        cols,
        rows,
        shell_integration: settings.shell_integration,
    }
}

/// "zsh", or "bash (/opt/homebrew/bin/bash)" when several shells share a name.
pub fn shell_labels(paths: &[String]) -> Vec<String> {
    let name = |p: &str| {
        let n = p.rsplit(['/', '\\']).next().unwrap_or(p);
        n.strip_suffix(".exe").or_else(|| n.strip_suffix(".EXE")).unwrap_or(n).to_owned()
    };
    paths
        .iter()
        .map(|p| {
            if paths.iter().filter(|q| name(q) == name(p)).count() > 1 { format!("{} ({p})", name(p)) } else { name(p) }
        })
        .collect()
}

/// Asks the project's machine what continues the word at the prompt of `terminal`.
fn complete(
    backend: &Backend,
    terminal: Option<TerminalId>,
    lookup: completion::Lookup,
    cx: &mut App,
) -> Task<completion::Found> {
    let asked = backend.call(cx, move |host, w| async move {
        let completion::Lookup { word, line, cwd, path, fish, history } = lookup;
        let past = match history {
            Some(source) => ops::term::term_history(&host, source, line.clone()).await?,
            None => Vec::new(),
        };
        let Some(word) = word else { return Ok((Vec::new(), past)) };
        let request = ide_terminal::TerminalCompletionRequest {
            cwd,
            path,
            word: word.value,
            command: word.command,
            directories_only: word.directories_only,
            fish: terminal.filter(|_| fish).map(|terminal| ide_terminal::FishLine { terminal, line }),
        };
        Ok((ops::term::term_completions(&host, &w, request).await?, past))
    });
    cx.spawn(async move |_| {
        asked.await.unwrap_or_else(|error| {
            tracing::warn!(%error, "terminal completion failed");
            Default::default()
        })
    })
}

pub struct TermPanel {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    tabs: Vec<Tab_>,
    active: usize,
    layout: Layout,
    /// The serial of the selected tab of each group.
    selected: HashMap<u32, usize>,
    group_seq: u32,
    /// The group the next new tab opens in, set by a split.
    next_group: Option<u32>,
    /// What the next tab types into its shell once it runs.
    next_input: Option<String>,
    root: Option<PathBuf>,
    count: usize,
    early: Vec<(TerminalId, Option<i32>)>,
    window: Rc<StdCell<Option<AnyWindowHandle>>>,
    rename: Option<(usize, Entity<input::InputState>, Subscription, Point<Pixels>)>,
    shells: Vec<String>,
    shell_menu: Option<(Point<Pixels>, u32)>,
    tab_menu: Option<(usize, Point<Pixels>)>,
    find: Option<(Entity<FindBar>, Subscription)>,
    _events: Subscription,
}

impl TermPanel {
    pub fn new(workspace: WeakEntity<Workspace>, backend: Backend, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::TerminalExited { terminal, code }) => this.exited(*terminal, *code, cx),
            BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) => {
                let prefs = this.prefs();
                for tab in &this.tabs {
                    tab.view.update(cx, |v, cx| v.set_prefs(prefs.clone(), cx));
                }
            }
            _ => {}
        });
        Self {
            workspace,
            backend,
            tabs: Vec::new(),
            active: 0,
            layout: Layout::Group(0),
            selected: HashMap::new(),
            group_seq: 0,
            next_group: None,
            next_input: None,
            root: None,
            count: 0,
            early: Vec::new(),
            window: Rc::new(StdCell::new(None)),
            rename: None,
            shells: Vec::new(),
            shell_menu: None,
            tab_menu: None,
            find: None,
            _events: events,
        }
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_view(&self) -> Option<&Entity<TermView>> {
        self.tabs.get(self.active).map(|t| &t.view)
    }

    pub fn find_bar(&self) -> Option<&Entity<FindBar>> {
        self.find.as_ref().map(|(bar, _)| bar)
    }

    /// Opens the find bar over the active terminal, or puts the cursor back in it.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_view().cloned() else { return };
        if let Some((bar, _)) = self.find.as_ref().filter(|(bar, _)| bar.read(cx).view_id() == view.entity_id()) {
            bar.update(cx, |b, cx| b.focus(window, cx));
        } else {
            if let Some((old, _)) = self.find.take() {
                old.update(cx, |b, cx| b.release(cx));
            }
            let bar = cx.new(|cx| FindBar::new(view, window, cx));
            let sub = cx.subscribe(&bar, |this, _, _: &Closed, cx| {
                this.find = None;
                cx.notify();
            });
            self.find = Some((bar, sub));
        }
        cx.notify();
    }

    pub fn tab_title(&self, tab: usize) -> Option<&str> {
        self.tabs.get(tab).map(|t| t.custom.as_deref().unwrap_or(&t.title))
    }

    pub fn active_tab(&self) -> usize {
        self.active
    }

    pub fn shells(&self) -> &[String] {
        &self.shells
    }

    /// An empty name returns the tab to its own title.
    pub fn rename_tab(&mut self, tab: usize, name: &str, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get_mut(tab) {
            let name = name.trim();
            t.custom = (!name.is_empty()).then(|| name.to_owned());
            cx.notify();
        }
    }

    fn begin_rename(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.tab_title(tab).map(str::to_owned) else { return };
        let state = cx.new(|cx| input::InputState::new(window, cx).default_value(current));
        let sub = cx.subscribe_in(&state, window, move |this, _, event: &input::InputEvent, window, cx| match event {
            input::InputEvent::PressEnter { .. } => this.end_rename(true, window, cx),
            input::InputEvent::Blur => this.end_rename(false, window, cx),
            _ => {}
        });
        state.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx)
        });
        self.rename = Some((tab, state, sub, window.mouse_position()));
        cx.notify();
    }

    fn end_rename(&mut self, apply: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((tab, state, ..)) = self.rename.take() else { return };
        if apply {
            let name = state.read(cx).value().to_string();
            self.rename_tab(tab, &name, cx);
        }
        if let Some(view) = self.active_view() {
            window.focus(&view.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn groups(&self) -> Vec<u32> {
        let mut out = Vec::new();
        self.layout.groups(&mut out);
        out
    }

    pub fn group_count(&self) -> usize {
        self.groups().len()
    }

    pub fn tab_group(&self, tab: usize) -> Option<u32> {
        self.tabs.get(tab).map(|t| t.group)
    }

    /// The indices of the tabs of `group`, in strip order.
    pub fn group_tabs(&self, group: u32) -> Vec<usize> {
        (0..self.tabs.len()).filter(|i| self.tabs[*i].group == group).collect()
    }

    fn select(&mut self, index: usize) {
        if let Some(t) = self.tabs.get(index) {
            self.selected.insert(t.group, t.serial);
            self.active = index;
        }
    }

    /// Selects and focuses the tab of the active split `step` places after the shown one, wrapping; `false` with
    /// fewer than two tabs there.
    pub fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let tabs = self.group_tabs(self.active_group());
        let Some(at) = tabs.iter().position(|i| *i == self.active).filter(|_| tabs.len() > 1) else { return false };
        self.select(tabs[(at as isize + step).rem_euclid(tabs.len() as isize) as usize]);
        if let Some(view) = self.active_view() {
            window.focus(&view.focus_handle(cx), cx);
        }
        cx.notify();
        true
    }

    fn active_group(&self) -> u32 {
        self.tabs.get(self.active).map(|t| t.group).unwrap_or_else(|| self.groups()[0])
    }

    /// `group` lost the tab `serial` that was at strip position `pos`: it selects a neighbour or, left empty, leaves the split.
    fn left_group(&mut self, group: u32, serial: usize, pos: usize) {
        let rest = self.group_tabs(group);
        if rest.is_empty() {
            self.selected.remove(&group);
            if self.groups().len() > 1 {
                self.layout.remove(group);
            }
        } else if self.selected.get(&group) == Some(&serial) {
            self.selected.insert(group, self.tabs[rest[pos.min(rest.len() - 1)]].serial);
        }
    }

    /// Makes the selected tab of `group` the active one, so the next new tab opens there.
    fn activate_group(&mut self, group: u32) {
        if let Some(i) = self.selected.get(&group).and_then(|s| self.tabs.iter().position(|t| t.serial == *s)) {
            self.active = i;
        }
    }

    /// Makes the selected tab of the group beside `group` (or of `group`) the active one.
    fn activate_near(&mut self, group: u32, before: &[u32]) {
        let at = before.iter().position(|g| *g == group).unwrap_or(0);
        let order = std::iter::once(group)
            .chain(before[..at].iter().rev().copied())
            .chain(before[(at + 1).min(before.len())..].iter().copied());
        for g in order {
            if let Some(i) = self.selected.get(&g).and_then(|s| self.tabs.iter().position(|t| t.serial == *s)) {
                self.active = i;
                return;
            }
        }
        self.active = 0;
    }

    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        if self.tabs[from].group != self.tabs[to].group {
            return self.move_to_group(from, self.tabs[to].group, Some(to), cx);
        }
        let active_serial = self.tabs.get(self.active).map(|t| t.serial);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = self.tabs.iter().position(|t| Some(t.serial) == active_serial).unwrap_or(0);
        cx.notify();
    }

    /// Moves tab `from` to `group`, before the tab `before` or at the end of the strip; its shell keeps running.
    pub fn move_to_group(&mut self, from: usize, group: u32, before: Option<usize>, cx: &mut Context<Self>) {
        if from >= self.tabs.len() || !self.groups().contains(&group) {
            return;
        }
        let pos = self.group_tabs(self.tabs[from].group).iter().position(|i| *i == from).unwrap_or(0);
        let mut tab = self.tabs.remove(from);
        let (src, serial) = (tab.group, tab.serial);
        tab.group = group;
        let at = match before {
            Some(b) => (if from < b { b - 1 } else { b }).min(self.tabs.len()),
            None => self.tabs.iter().rposition(|t| t.group == group).map_or(self.tabs.len(), |i| i + 1),
        };
        self.tabs.insert(at, tab);
        self.select(at);
        if src != group {
            self.left_group(src, serial, pos);
        }
        cx.notify();
    }

    /// Moves tab `from` into a new group beside `anchor`; its shell keeps running.
    pub fn move_to_new_group(
        &mut self,
        from: usize,
        anchor: u32,
        horizontal: bool,
        before: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(from) else { return };
        if !self.groups().contains(&anchor) || (tab.group == anchor && self.group_tabs(anchor).len() < 2) {
            return;
        }
        let pos = self.group_tabs(tab.group).iter().position(|i| *i == from).unwrap_or(0);
        self.group_seq += 1;
        let group = self.group_seq;
        if !self.layout.split(anchor, group, horizontal, before) {
            return;
        }
        let mut tab = self.tabs.remove(from);
        let (src, serial) = (tab.group, tab.serial);
        tab.group = group;
        self.tabs.push(tab);
        self.select(self.tabs.len() - 1);
        self.left_group(src, serial, pos);
        cx.notify();
    }

    /// Split Right / Split Down: a new tab in a new group beside the group of `tab`; `carry` moves `tab` there instead.
    pub fn split_tab(
        &mut self,
        tab: usize,
        horizontal: bool,
        carry: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(anchor) = self.tab_group(tab) else { return };
        if carry {
            return self.move_to_new_group(tab, anchor, horizontal, false, cx);
        }
        self.group_seq += 1;
        let group = self.group_seq;
        if !self.layout.split(anchor, group, horizontal, false) {
            return;
        }
        self.next_group = Some(group);
        self.new_tab(None, window, cx);
        self.next_group = None;
        if self.group_tabs(group).is_empty() {
            self.layout.remove(group);
        }
    }

    /// Opens the menu of installed shells at `at`; the list is read once.
    pub fn open_tab_menu(&mut self, tab: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.tab_menu = Some((tab, at));
        cx.notify();
    }

    fn run_tab_menu(&mut self, tab: usize, command: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_menu = None;
        match command {
            0 => self.begin_rename(tab, window, cx),
            1 => self.close_tab(tab, cx),
            2 => (0..self.tabs.len()).rev().for_each(|i| self.close_tab(i, cx)),
            3 => (0..self.tabs.len()).rev().filter(|i| *i != tab).for_each(|i| self.close_tab(i, cx)),
            4 | 5 => self.split_tab(tab, command == 4, false, window, cx),
            8 => self.copy_working_directory(tab, cx),
            _ => self.split_tab(tab, command == 6, true, window, cx),
        }
        cx.notify();
    }

    /// Copies the directory the shell of `tab` last reported; without shell integration, the one it started in.
    fn copy_working_directory(&mut self, tab: usize, cx: &mut Context<Self>) {
        let Some(id) = self.terminal_id(tab) else { return };
        let asked = self.backend.call(cx, |host, w| async move { Ok(ops::term::term_list(&host, &w).await) });
        cx.spawn(async move |_, cx| {
            let Ok(sessions) = asked.await else { return };
            if let Some(session) = sessions.into_iter().find(|s| s.id == id && !s.cwd.is_empty()) {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(session.cwd)));
            }
        })
        .detach();
    }

    pub fn open_shell_menu(&mut self, at: Point<Pixels>, group: u32, cx: &mut Context<Self>) {
        self.shell_menu = Some((at, group));
        if self.shells.is_empty() {
            let found = self.backend.call(cx, |host, _| async move { ops::term::term_available_shells(&host).await });
            cx.spawn(async move |this, cx| {
                let shells = found.await.unwrap_or_default();
                this.update(cx, |this, cx| {
                    this.shells = shells;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    pub fn exit_code(&self, tab: usize) -> Option<Option<i32>> {
        self.tabs.get(tab).and_then(|t| t.exit)
    }

    pub fn terminal_id(&self, tab: usize) -> Option<TerminalId> {
        self.tabs.get(tab).and_then(|t| t.id.get())
    }

    /// The view options of the effective terminal settings.
    pub(super) fn prefs(&self) -> Prefs {
        Prefs::of(&self.backend.effective().terminal)
    }

    /// The options the views of the tabs run with.
    pub fn view_prefs(&self, cx: &App) -> Vec<Prefs> {
        self.tabs.iter().map(|t| t.view.read(cx).prefs.clone()).collect()
    }

    /// The connection to the project's machine is back: the shells that still run there continue in their tabs.
    /// None runs on a restarted server, where their ids may name others.
    pub fn reconnected(&mut self, restarted: bool, cx: &mut Context<Self>) {
        if restarted {
            let open: Vec<_> = self.tabs.iter().filter(|t| t.exit.is_none()).filter_map(|t| t.id.get()).collect();
            return open.into_iter().for_each(|id| self.exited(id, None, cx));
        }
        for tab in self.tabs.iter().filter(|t| t.exit.is_none()) {
            let Some(id) = tab.id.get() else { continue };
            let (cols, rows) = tab.view.read(cx).size();
            let (sink, view) = (tab.sink.clone(), tab.view.clone());
            let (held, ready) = std::sync::mpsc::channel::<String>();
            // What the shell writes before its earlier output is shown waits for it.
            let live = std::sync::Arc::new(parking_lot::Mutex::new(Some(held)));
            let gate = live.clone();
            let task = self.backend.call(cx, move |host, w| async move {
                let output = Channel::new(move |chunk: String| match &*gate.lock() {
                    Some(held) => held.send(chunk).unwrap_or_default(),
                    None => sink.send(chunk),
                });
                ops::term::term_attach(&host, &w, id, cols, rows, output).await
            });
            let sink = tab.sink.clone();
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| match result {
                    Ok(attached) => {
                        view.update(cx, |v, cx| v.reset(cx));
                        sink.try_send(without_queries(&attached.buffered).into_owned());
                        let mut gate = live.lock();
                        ready.try_iter().for_each(|chunk| sink.try_send(chunk));
                        *gate = None;
                    }
                    Err(_) => this.exited(id, None, cx),
                })
                .ok();
            })
            .detach();
        }
    }

    fn exited(&mut self, id: TerminalId, code: Option<i32>, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id.get() == Some(id)) else {
            self.early.push((id, code));
            return;
        };
        tab.exit = Some(code);
        let text = match code {
            Some(code) => format!("\r\n[Process exited with code {code}]\r\n"),
            None => "\r\n[Process exited]\r\n".into(),
        };
        tab.sink.try_send(text);
        cx.notify();
    }

    /// A tab with a shell in the project root; `shell` is honoured only in a trusted project.
    pub fn new_tab(&mut self, shell: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.new_tab_in(shell, None, window, cx);
    }

    /// A tab whose shell starts in `dir` (the project root when `None`).
    pub fn new_tab_in(
        &mut self,
        shell: Option<String>,
        dir: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten() else {
            return;
        };
        let backend = self.backend.clone();
        let spawn: Spawn = Box::new(move |cols, rows, sink, cx| {
            backend.call(cx, move |host, w| async move {
                // The host drops the shell and the project environment of an untrusted project.
                let settings = crate::backend::effective_settings(&host, &w).terminal;
                let options = tab_options(&settings, &root, shell, dir, cols, rows);
                let channel = Channel::new(move |chunk: String| sink.send(chunk));
                ops::term::term_spawn(&host, &w, options, channel).await
            })
        });
        self.open_tab(None, spawn, window, cx);
    }

    /// A tab whose shell starts in `dir` and gets `lines` typed, each with Return.
    pub fn run_lines(&mut self, lines: &[String], dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_project(cx);
        self.next_input = Some(lines.iter().map(|l| format!("{l}\r")).collect());
        self.new_tab_in(None, Some(dir), window, cx);
        self.next_input = None;
    }

    /// A tab running `program` with `args` instead of a shell, titled `title`.
    pub fn command_tab(
        &mut self,
        title: String,
        program: String,
        args: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow_project(cx);
        let Some(root) = self.root.clone() else { return };
        let backend = self.backend.clone();
        let spawn: Spawn = Box::new(move |cols, rows, sink, cx| {
            backend.call_trusted(cx, move |host, w| async move {
                let settings = crate::backend::effective_settings(&host, &w).terminal;
                let mut options = tab_options(&settings, &root, Some(program), Some(root.clone()), cols, rows);
                (options.args, options.shell_integration) = (args, false);
                let channel = Channel::new(move |chunk: String| sink.send(chunk));
                ops::term::term_spawn(&host, &w, options, channel).await
            })
        });
        self.open_tab(Some(title), spawn, window, cx);
    }

    /// A tab with the login shell of SSH configuration `id`, in the remote folder `dir` or its start directory.
    pub fn ssh_tab(
        &mut self,
        id: String,
        title: String,
        dir: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow_project(cx);
        let backend = self.backend.clone();
        let spawn: Spawn = Box::new(move |cols, rows, sink, cx| {
            backend.call_trusted(cx, move |host, w| async move {
                let output = std::sync::Arc::new(move |chunk: String| sink.send(chunk));
                ops::term::spawn_ssh(&host, &w, &id, dir.as_deref(), cols, rows, output).await
            })
        });
        self.open_tab(Some(title), spawn, window, cx);
    }

    /// A tab running agent `id`'s sign-in (`agent_login_spawn`), titled after its `name`.
    pub fn sign_in_tab(
        &mut self,
        id: String,
        name: &str,
        enterprise_host: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The panel catches up with the project when it first draws, closing its tabs: catch up first, so this one stays.
        self.sync_project(window, cx);
        let backend = self.backend.clone();
        let spawn: Spawn = Box::new(move |cols, rows, sink, cx| {
            backend.call(cx, move |host, w| async move {
                // Its exit comes as the usual `TerminalExited`.
                let channel = Channel::new(move |event: ide_agent::AgentLoginEvent| {
                    if let ide_agent::AgentLoginEvent::Output { data } = event {
                        sink.send(data);
                    }
                });
                ops::agent::agent_login_spawn(&host, &w, id, cols, rows, enterprise_host, channel).await
            })
        });
        self.open_tab(Some(format!("Sign In: {name}")), spawn, window, cx);
    }

    /// A tab whose process `spawn` starts, at the view's size, with its output going to the view; `title` names it for
    /// good, otherwise it is "Terminal n" until the process names it.
    fn open_tab(&mut self, title: Option<String>, spawn: Spawn, window: &mut Window, cx: &mut Context<Self>) {
        let group = self.next_group.take().unwrap_or_else(|| self.active_group());
        let typed = self.next_input.take();
        self.count += 1;
        let default_title = format!("Terminal {}", self.count);
        let prefs = self.prefs();
        let id = Rc::new(StdCell::new(None::<TerminalId>));
        let (sink, feed) = pipe();
        let backend = self.backend.clone();
        let (workspace, link_backend, handle, cwd) =
            (self.workspace.clone(), self.backend.clone(), self.window.clone(), None::<PathBuf>);
        let root = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        let (files_backend, files_base) = (self.backend.clone(), root.unwrap_or_default());
        let view = cx.new(|cx| {
            let (send_id, resize_id) = (id.clone(), id.clone());
            // Apart from the input, which a program may not read: the last size has to arrive last.
            let sizes =
                Serial::latest(backend.clone(), cx, |host, _, (id, cols, rows): (TerminalId, u16, u16)| async move {
                    ops::term::term_resize(&host, id, cols, rows)
                });
            let (complete_backend, complete_id) = (backend.clone(), id.clone());
            let input = Serial::new(backend.clone(), cx, |host, _, (id, text): (TerminalId, String)| async move {
                ops::term::term_write(&host, id, text)
            });
            let mut view = TermView::new(
                Box::new(move |text, _| {
                    if let Some(id) = send_id.get() {
                        input.push((id, text));
                    }
                }),
                Box::new(move |cols, rows, _| {
                    if let Some(id) = resize_id.get() {
                        sizes.push((id, cols, rows));
                    }
                }),
                false,
                cx,
            );
            view.apply_prefs(prefs);
            view.attach(feed, cx);
            view.check_files(Rc::new(move |path| files_backend.is_file(&links::join_path(&files_base, path))));
            view.completes_with(Rc::new(move |lookup, cx| complete(&complete_backend, complete_id.get(), lookup, cx)));
            view.on_link(Rc::new(move |link, cx| {
                crate::exec::run::open_link(link, &workspace, handle.get(), &link_backend, cwd.clone(), cx)
            }));
            view
        });
        window.focus(&view.focus_handle(cx), cx);
        let (cols, rows) = view.read(cx).size();
        let spawned = spawn(cols, rows, sink.clone(), cx);
        let serial = self.count;
        self.tabs.push(Tab_ {
            view: view.clone(),
            id: id.clone(),
            sink: sink.clone(),
            serial: self.count,
            title: default_title,
            custom: title,
            exit: None,
            group,
            plugin: None,
        });
        self.select(self.tabs.len() - 1);
        cx.spawn(async move |this, cx| {
            let result = spawned.await;
            this.update(cx, |this, cx| match result {
                Ok(info) => {
                    id.set(Some(info.id));
                    if let Some(text) = typed {
                        view.update(cx, |v, cx| v.write(text, cx));
                    }
                    if let Some(i) = this.early.iter().position(|(t, _)| *t == info.id) {
                        let (terminal, code) = this.early.remove(i);
                        this.exited(terminal, code, cx);
                    }
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id.get() == Some(info.id)) {
                        tab.title = if info.title.is_empty() { tab.title.clone() } else { info.title };
                    }
                    view.update(cx, |v, cx| v.tell_size(cx));
                    cx.notify();
                }
                Err(e) => {
                    sink.try_send(format!("Cannot start the terminal: {}\r\n", e.message));
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.serial == serial) {
                        tab.exit = Some(None);
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The tab of a plugin's terminal `key`, running what `operation` was approved for; it is brought to the front
    /// while its process runs.
    pub(crate) fn plugin_tab(
        &mut self,
        plugins: Arc<ide_host::plugins::PluginHost>,
        operation: String,
        key: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_project(window, cx);
        let same = |t: &Tab_| t.plugin.as_ref().is_some_and(|(k, _, _)| *k == key);
        if let Some(i) = self.tabs.iter().position(|t| same(t) && t.exit.is_none()) {
            self.select(i);
            return cx.notify();
        }
        if let Some(i) = self.tabs.iter().position(same) {
            self.close_tab(i, cx);
        }
        let backend = self.backend.clone();
        let (host, op) = (plugins.clone(), operation.clone());
        let spawn: Spawn = Box::new(move |cols, rows, sink, cx| {
            backend.call_trusted(cx, move |ide, w| async move {
                let channel = Channel::new(move |text: String| sink.send(text));
                ide_host::plugins::commands::plugin_terminal_session_spawn(&ide, &host, &w, op, cols, rows, channel)
                    .await
            })
        });
        self.open_tab(Some(title), spawn, window, cx);
        if let Some(tab) = self.tabs.last_mut() {
            tab.plugin = Some((key, operation, plugins));
        }
    }

    pub fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let pos = self.group_tabs(self.tabs[index].group).iter().position(|i| *i == index).unwrap_or(0);
        let active_serial = self.tabs.get(self.active).map(|t| t.serial);
        let groups_before = self.groups();
        let tab = self.tabs.remove(index);
        if let Some((_, operation, plugins)) = tab.plugin {
            let window = self.backend.window.clone();
            cx.background_spawn(async move { plugins.close_terminal_session(&window, &operation).ok() }).detach();
        }
        if let Some(id) = tab.id.get() {
            self.backend.call(cx, move |host, _| async move { ops::term::term_kill(&host, id) }).detach();
        }
        self.left_group(tab.group, tab.serial, pos);
        if active_serial == Some(tab.serial) {
            self.activate_near(tab.group, &groups_before);
        } else {
            self.active = self.tabs.iter().position(|t| Some(t.serial) == active_serial).unwrap_or(0);
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        cx.notify();
    }

    /// Restarts the tabs when the window has another project, with a first shell in it.
    fn sync_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.follow_project(cx) && self.root.is_some() {
            self.new_tab(None, window, cx);
        }
    }

    /// Closes the tabs of another project; whether the project changed.
    fn follow_project(&mut self, cx: &mut Context<Self>) -> bool {
        let root = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        if root == self.root {
            return false;
        }
        self.root = root;
        while !self.tabs.is_empty() {
            self.close_tab(0, cx);
        }
        true
    }
}

impl TermPanel {
    fn layout_view(&self, layout: &Layout, cx: &mut Context<Self>) -> AnyElement {
        match layout {
            Layout::Group(g) => self.group_view(*g, cx),
            Layout::Split { horizontal, children } => {
                let theme = cx.theme();
                let border = theme.border;
                div()
                    .size_full()
                    .flex()
                    .when(*horizontal, |d| d.flex_row())
                    .when(!*horizontal, |d| d.flex_col())
                    .children(children.iter().enumerate().map(|(i, c)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .when(i > 0 && *horizontal, |d| d.border_l_1().border_color(border))
                            .when(i > 0 && !*horizontal, |d| d.border_t_1().border_color(border))
                            .child(self.layout_view(c, cx))
                    }))
                    .into_any_element()
            }
        }
    }

    fn group_view(&self, g: u32, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let theme = cx.theme();
        let first = self.groups().first() == Some(&g);
        let tabs = self.tabs.iter().enumerate().filter(|(_, t)| t.group == g).map(|(i, tab)| {
            let dead = tab.exit.is_some();
            let selected = self.selected.get(&g) == Some(&tab.serial);
            let name = tab.custom.clone().unwrap_or_else(|| tab.title.clone());
            let ghost = DraggedTerm(i, name.clone());
            div()
                .id(("term-tab", i))
                .debug_selector(move || format!("term-tab-{i}"))
                .flex_none()
                .h(px(22.))
                .px(px(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .rounded(metrics::TAB_RADIUS)
                .cursor_pointer()
                .when(selected, |d| d.bg(p.tab_selected))
                .when(!selected, |d| d.hover(|d| d.bg(p.tab_hover)))
                .when(dead, |d| d.font_family(theme::UI_ITALIC_FONT).italic().text_color(p.fg_muted))
                .on_drag(ghost, |d, _, _, cx| {
                    cx.set_global(DragFrom(d.0));
                    cx.new(|_| d.clone())
                })
                .on_drop(cx.listener(move |this, d: &DraggedTerm, _, cx| this.move_tab(d.0, i, cx)))
                .child(icons::icon("toolwindow-terminal", px(14.), cx))
                .child(name)
                .child(
                    div()
                        .id(("term-close", i))
                        .debug_selector(move || format!("term-close-{i}"))
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(metrics::control_radius())
                        .hover(|d| d.bg(p.toolbar_hover))
                        .child(icons::icon("close", px(12.), cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.close_tab(i, cx)
                        })),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| this.open_tab_menu(i, e.position, cx)),
                )
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    if e.click_count() >= 2 {
                        this.begin_rename(i, window, cx);
                        return;
                    }
                    this.select(i);
                    if let Some(view) = this.active_view() {
                        window.focus(&view.focus_handle(cx), cx);
                    }
                    cx.notify();
                }))
        });
        let view =
            self.selected.get(&g).and_then(|s| self.tabs.iter().find(|t| t.serial == *s)).map(|t| t.view.clone());
        let find = self
            .find
            .as_ref()
            .map(|(bar, _)| bar.clone())
            .filter(|bar| view.as_ref().is_some_and(|v| bar.read(cx).view_id() == v.entity_id()));
        let own_single = cx.try_global::<DragFrom>().is_some_and(|f| self.tab_group(f.0) == Some(g))
            && self.group_tabs(g).len() == 1;
        let dragging = cx.has_active_drag() && !own_single;
        let edge = |e: Edge, cx: &mut Context<Self>| {
            let (horizontal, before) = (e.horizontal(), e.before());
            let name = e.name();
            div()
                .id(format!("term-edge-{g}-{name}"))
                .debug_selector(move || format!("term-edge-{g}-{name}"))
                .absolute()
                .when(matches!(e, Edge::Left | Edge::Right), |d| d.top_0().bottom_0().w(relative(0.25)))
                .when(matches!(e, Edge::Top | Edge::Bottom), |d| {
                    d.left(relative(0.25)).right(relative(0.25)).h(relative(0.25))
                })
                .when(matches!(e, Edge::Left), |d| d.left_0())
                .when(matches!(e, Edge::Right), |d| d.right_0())
                .when(matches!(e, Edge::Top), |d| d.top_0())
                .when(matches!(e, Edge::Bottom), |d| d.bottom_0())
                .drag_over::<DraggedTerm>(|d, _, _, cx| d.bg(theme::palette(cx).hover))
                .on_drop(cx.listener(move |this, d: &DraggedTerm, _, cx| {
                    this.move_to_new_group(d.0, g, horizontal, before, cx)
                }))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(("term-strip", g as usize))
                    .debug_selector(move || format!("term-strip-{g}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .on_drop(cx.listener(move |this, d: &DraggedTerm, _, cx| this.move_to_group(d.0, g, None, cx)))
                    .children(tabs)
                    .child(
                        div()
                            .id(("term-new", g as usize))
                            .debug_selector(move || if first { "term-new".into() } else { format!("term-new-{g}") })
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::control_radius())
                            .cursor_pointer()
                            .hover(|d| d.bg(p.toolbar_hover))
                            .child(icons::icon("plus", metrics::ICON, cx))
                            .tooltip(theme::tooltip("New Tab".to_owned()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.activate_group(g);
                                this.new_tab(None, window, cx)
                            })),
                    )
                    .child(
                        div()
                            .id(("term-shells", g as usize))
                            .debug_selector(
                                move || if first { "term-shells".into() } else { format!("term-shells-{g}") },
                            )
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::control_radius())
                            .cursor_pointer()
                            .hover(|d| d.bg(p.toolbar_hover))
                            .child(icons::icon("chevron-down", metrics::ICON, cx))
                            .tooltip(theme::tooltip("New Predefined Session".to_owned()))
                            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                                let at = e.position();
                                this.open_shell_menu(point(at.x, at.y + px(12.)), g, cx)
                            })),
                    ),
            )
            .children(find)
            .child(
                div()
                    .id(("term-body", g as usize))
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .p_1()
                    .debug_selector(move || format!("term-body-{g}"))
                    .on_drop(cx.listener(move |this, d: &DraggedTerm, _, cx| {
                        if this.tab_group(d.0) != Some(g) {
                            this.move_to_group(d.0, g, None, cx)
                        }
                    }))
                    .when_some(view, |d, view| d.child(view))
                    .when(dragging, |d| {
                        d.child(edge(Edge::Top, cx))
                            .child(edge(Edge::Bottom, cx))
                            .child(edge(Edge::Left, cx))
                            .child(edge(Edge::Right, cx))
                    }),
            )
            .into_any_element()
    }
}

impl Render for TermPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Links always target the project editor, including while the PTY is detached.
        self.window.set(Workspace::window_of(&self.workspace, cx).or(Some(window.window_handle())));
        self.sync_project(window, cx);
        let rename = self.rename.as_ref().map(|(_, state, _, at)| {
            deferred(anchored().position(*at).snap_to_window_with_margin(px(8.)).child(
                div().w(px(220.)).child(ctxpop::frame(vec![input::Input::new(state).small().into_any_element()], cx)),
            ))
            .with_priority(2)
        });
        let shell_menu = self.shell_menu.map(|(at, group)| {
            let mut rows: Vec<ctxpop::Row> =
                shell_labels(&self.shells).into_iter().enumerate().map(|(i, l)| ctxpop::Row::data(i, l)).collect();
            if rows.is_empty() {
                rows.push(ctxpop::Row::item(usize::MAX, "No shells found").when(false));
            }
            let (pick, close) = (cx.entity().downgrade(), cx.entity().downgrade());
            ctxpop::menu(
                "term-shell",
                at,
                &rows,
                move |id| {
                    let this = pick.clone();
                    Box::new(move |_, window, cx| {
                        this.update(cx, |this, cx| {
                            this.shell_menu = None;
                            if let Some(shell) = this.shells.get(id).cloned() {
                                this.activate_group(group);
                                this.new_tab(Some(shell), window, cx);
                            }
                            cx.notify();
                        })
                        .ok();
                    })
                },
                move |_, cx| {
                    close
                        .update(cx, |this, cx| {
                            this.shell_menu = None;
                            cx.notify();
                        })
                        .ok();
                },
                cx,
            )
            .into_any_element()
        });
        let tab_menu = self.tab_menu.map(|(tab, at)| {
            let carry = self.tabs.get(tab).is_some_and(|t| self.group_tabs(t.group).len() > 1);
            let rows = vec![
                ctxpop::Row::item(0, "Rename Session\u{2026}"),
                ctxpop::Row::item(8, "Copy Working Directory")
                    .when(self.terminal_id(tab).is_some() && self.exit_code(tab).is_none()),
                ctxpop::Row::Sep,
                ctxpop::Row::item(1, "Close Tab"),
                ctxpop::Row::item(2, "Close All Tabs"),
                ctxpop::Row::item(3, "Close Other Tabs").when(self.tabs.len() > 1),
                ctxpop::Row::Sep,
                ctxpop::Row::item(4, "Split Right"),
                ctxpop::Row::item(6, "Split and Move Right").when(carry),
                ctxpop::Row::item(5, "Split Down"),
                ctxpop::Row::item(7, "Split and Move Down").when(carry),
            ];
            let (pick, close) = (cx.entity().downgrade(), cx.entity().downgrade());
            ctxpop::menu(
                "term-tab-menu",
                at,
                &rows,
                move |id| {
                    let this = pick.clone();
                    Box::new(move |_, window, cx| {
                        this.update(cx, |this, cx| this.run_tab_menu(tab, id, window, cx)).ok();
                    })
                },
                move |_, cx| {
                    close
                        .update(cx, |this, cx| {
                            this.tab_menu = None;
                            cx.notify();
                        })
                        .ok();
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .size_full()
            .relative()
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| this.new_tab(None, window, cx)))
            .child(self.layout_view(&self.layout, cx))
            .children(rename)
            .children(shell_menu)
            .children(tab_menu)
    }
}

#[cfg(test)]
mod layout_tests {
    use super::Layout;

    #[test]
    fn splits_join_a_split_that_runs_the_same_way_and_collapse_when_emptied() {
        let mut l = Layout::Group(0);
        assert!(l.split(0, 1, true, false));
        assert!(l.split(1, 2, true, false));
        assert!(l.split(0, 3, false, true));
        let mut all = Vec::new();
        l.groups(&mut all);
        assert_eq!(all, [3, 0, 1, 2]);
        l.remove(3);
        assert_eq!(
            l,
            Layout::Split { horizontal: true, children: vec![Layout::Group(0), Layout::Group(1), Layout::Group(2)] }
        );
        l.remove(1);
        l.remove(2);
        assert_eq!(l, Layout::Group(0));
    }
}

#[cfg(test)]
mod layout_merge_tests {
    use super::Layout;

    #[test]
    fn a_branch_that_collapses_joins_a_parent_running_the_same_way() {
        let mut l = Layout::Group(0);
        l.split(0, 1, true, false);
        l.split(1, 2, false, false);
        l.split(2, 3, true, false);
        l.remove(1);
        l.remove(2);
        assert_eq!(l, Layout::Split { horizontal: true, children: vec![Layout::Group(0), Layout::Group(3)] });
    }
}
