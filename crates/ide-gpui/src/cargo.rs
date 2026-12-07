//! The Cargo tool window: the workspace's members with their targets and features (`cargo metadata`), the dev /
//! release profile, and a cargo command line with history. Double-click (or Enter) on a target runs it; the features
//! checked here and the profile go to rust-analyzer and to the IDE's own cargo runs (`targets::with_cargo_options`).

use crate::backend::Backend;
use crate::icons;
use crate::theme::{self, metrics};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops;
use ide_run::RunConfig;
use ide_sdk::cargo::{CargoPackage, CargoTarget, CargoWorkspace};
use std::collections::HashSet;

/// The id prefix of the configurations the window makes for targets.
pub const TARGET_ID: &str = "cargo-window:";
const HISTORY: usize = 20;

pub enum CargoEvent {
    Run(Box<RunConfig>),
    Debug(Box<RunConfig>),
}

impl EventEmitter<CargoEvent> for CargoPanel {}

enum Load {
    Idle,
    Loading,
    Loaded(CargoWorkspace),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Package(usize),
    Targets(usize),
    Target(usize, usize),
    Features(usize),
    Feature(usize, usize),
}

/// Targets by kind as RustRover lists them: library, binaries, examples, tests, benches, then build scripts.
fn kind_order(kind: &str) -> usize {
    ["lib", "proc-macro", "bin", "example", "test", "bench"].iter().position(|k| *k == kind).unwrap_or(6)
}

fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "lib" | "proc-macro" => "folder-library",
        "bin" => "run",
        "example" => "file-rust",
        "test" => "folder-test",
        "bench" => "profile",
        _ => "toolwindow-build",
    }
}

/// The configuration a target runs as: a binary or example runs, a test or bench target runs its tests, a library
/// and the rest build. Required features are named; the chosen ones and the profile are added when it starts.
pub fn target_config(root: &std::path::Path, package: &CargoPackage, target: &CargoTarget) -> RunConfig {
    let p = ["-p".to_owned(), package.name.clone()];
    let (sub, select): (&str, Vec<String>) = match target.kind.as_str() {
        "bin" => ("run", vec!["--bin".into(), target.name.clone()]),
        "example" => ("run", vec!["--example".into(), target.name.clone()]),
        "test" => ("test", vec!["--test".into(), target.name.clone()]),
        "bench" => ("bench", vec!["--bench".into(), target.name.clone()]),
        "lib" | "proc-macro" => ("build", vec!["--lib".into()]),
        _ => ("build", Vec::new()),
    };
    let mut args: Vec<String> = std::iter::once(sub.to_owned()).chain(p).chain(select).collect();
    if !target.required_features.is_empty() {
        let required = target.required_features.iter().map(|f| format!("{}/{f}", package.name));
        args.extend(["--features".to_owned(), required.collect::<Vec<_>>().join(",")]);
    }
    RunConfig {
        id: format!("{TARGET_ID}{}:{}:{}", package.name, target.kind, target.name),
        name: target.name.clone(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args,
        cwd: Some(root.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: matches!(sub, "test" | "bench"),
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// The configuration of a typed cargo command line (`build --release`), run as typed.
pub fn command_config(root: &std::path::Path, line: &str) -> Option<RunConfig> {
    let line = line.trim();
    let line = line.strip_prefix("cargo ").unwrap_or(line).trim();
    let args = ide_run::import::split_args(line);
    let sub = args.iter().find(|a| !a.starts_with('+'))?.clone();
    Some(RunConfig {
        id: "cargo-command".into(),
        name: format!("cargo {line}"),
        kind: "cargo".into(),
        command: "cargo".into(),
        is_test: matches!(sub.as_str(), "test" | "nextest" | "bench" | "t"),
        args,
        cwd: Some(root.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    })
}

/// `history` with `line` as its newest entry, once.
fn remember(history: &mut Vec<String>, line: &str) {
    history.retain(|h| h != line);
    history.push(line.to_owned());
    if history.len() > HISTORY {
        history.remove(0);
    }
}

pub struct CargoPanel {
    backend: Backend,
    focus: FocusHandle,
    load: Load,
    /// The project's chosen `package/feature`s and profile (Rust settings), as last read or set here.
    features: Vec<String>,
    profile: String,
    collapsed: HashSet<String>,
    selected: Option<Row>,
    command: Entity<InputState>,
    history: Vec<String>,
    /// Where Up/Down stand in the history; `None` while typing a new line.
    recalled: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl CargoPanel {
    pub fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let command = cx.new(|cx| InputState::new(window, cx).placeholder("Cargo command, e.g. build --release"));
        let subscription = cx.subscribe_in(&command, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.run_command(window, cx);
            }
        });
        Self {
            backend,
            focus: cx.focus_handle(),
            load: Load::Idle,
            features: Vec::new(),
            profile: "dev".into(),
            collapsed: HashSet::new(),
            selected: None,
            command,
            history: Vec::new(),
            recalled: None,
            _subscriptions: vec![subscription],
        }
    }

    /// Reload Project: reads `cargo metadata` and the Rust settings again.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let rust = ops::project::settings_get(&self.backend.host, &self.backend.window).languages.rust;
        (self.features, self.profile) = (rust.features, rust.profile);
        self.load = Load::Loading;
        cx.notify();
        let call = self.backend.call(cx, |host, w| async move { ops::build::cargo_workspace(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.load = match result {
                    Ok(w) => Load::Loaded(w),
                    Err(e) => Load::Failed(e.message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn workspace(&self) -> Option<&CargoWorkspace> {
        match &self.load {
            Load::Loaded(w) => Some(w),
            _ => None,
        }
    }

    fn rows(&self) -> Vec<Row> {
        let Some(w) = self.workspace() else { return Vec::new() };
        let mut rows = Vec::new();
        for (pi, p) in w.packages.iter().enumerate() {
            rows.push(Row::Package(pi));
            if self.collapsed.contains(&p.name) {
                continue;
            }
            rows.push(Row::Targets(pi));
            if !self.collapsed.contains(&format!("{}/targets", p.name)) {
                let mut targets: Vec<usize> = (0..p.targets.len()).collect();
                targets.sort_by_key(|&t| (kind_order(&p.targets[t].kind), p.targets[t].name.clone()));
                rows.extend(targets.into_iter().map(|t| Row::Target(pi, t)));
            }
            if !p.features.is_empty() {
                rows.push(Row::Features(pi));
                if !self.collapsed.contains(&format!("{}/features", p.name)) {
                    rows.extend((0..p.features.len()).map(|f| Row::Feature(pi, f)));
                }
            }
        }
        rows
    }

    fn fold_key(&self, row: Row) -> Option<String> {
        let w = self.workspace()?;
        match row {
            Row::Package(p) => Some(w.packages[p].name.clone()),
            Row::Targets(p) => Some(format!("{}/targets", w.packages[p].name)),
            Row::Features(p) => Some(format!("{}/features", w.packages[p].name)),
            _ => None,
        }
    }

    fn selected_target(&self) -> Option<(&CargoPackage, &CargoTarget)> {
        let w = self.workspace()?;
        match self.selected? {
            Row::Target(p, t) => Some((&w.packages[p], &w.packages[p].targets[t])),
            _ => None,
        }
    }

    fn run_selected(&mut self, debug: bool, cx: &mut Context<Self>) {
        let Some(w) = self.workspace() else { return };
        let Some((package, target)) = self.selected_target() else { return };
        if debug && !matches!(target.kind.as_str(), "bin" | "example" | "test" | "bench") {
            return;
        }
        let config = Box::new(target_config(&w.root, package, target));
        cx.emit(if debug { CargoEvent::Debug(config) } else { CargoEvent::Run(config) });
    }

    /// Enter or double-click: a target runs, a group folds, a feature toggles.
    fn activate(&mut self, row: Row, cx: &mut Context<Self>) {
        match row {
            Row::Target(..) => self.run_selected(false, cx),
            Row::Feature(p, f) => self.toggle_feature(p, f, cx),
            _ => self.fold(row, None, cx),
        }
    }

    fn fold(&mut self, row: Row, open: Option<bool>, cx: &mut Context<Self>) {
        let Some(key) = self.fold_key(row) else { return };
        let is_open = !self.collapsed.contains(&key);
        if open.unwrap_or(!is_open) {
            self.collapsed.remove(&key);
        } else {
            self.collapsed.insert(key);
        }
        cx.notify();
    }

    fn store(&self, key: &'static str, value: String, cx: &mut Context<Self>) {
        self.backend
            .call(cx, move |host, w| async move {
                use ide_workspace::SettingsScope::Project;
                ops::project::settings_set(&host, &w, Project, key.into(), value).map(drop)
            })
            .detach();
    }

    fn toggle_feature(&mut self, p: usize, f: usize, cx: &mut Context<Self>) {
        let Some(w) = self.workspace() else { return };
        let package = &w.packages[p];
        let name = format!("{}/{}", package.name, package.features[f].name);
        if !self.features.contains(&name) {
            self.features.push(name);
        } else {
            self.features.retain(|n| *n != name);
        }
        let value = serde_json::to_string(&self.features).unwrap_or_else(|_| "[]".into());
        self.store("languages.rust.features", value, cx);
        cx.notify();
    }

    fn toggle_profile(&mut self, cx: &mut Context<Self>) {
        self.profile = if self.profile == "release" { "dev".into() } else { "release".into() };
        self.store("languages.rust.profile", serde_json::Value::from(self.profile.clone()).to_string(), cx);
        cx.notify();
    }

    fn run_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let line = self.command.read(cx).value().trim().to_owned();
        let root = self
            .workspace()
            .map(|w| w.root.clone())
            .or_else(|| self.backend.host.project(&self.backend.window).ok().map(|p| p.root.clone()));
        let Some(config) = root.as_deref().and_then(|r| command_config(r, &line)) else { return };
        remember(&mut self.history, &line);
        self.recalled = None;
        self.command.update(cx, |c, cx| c.set_value("", window, cx));
        cx.emit(CargoEvent::Run(Box::new(config)));
    }

    /// Up / Down in the command line: the older or newer lines run from here.
    fn recall(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.history.is_empty() {
            return;
        }
        let at = match (self.recalled, older) {
            (None, true) => Some(self.history.len() - 1),
            (None, false) => None,
            (Some(0), true) => Some(0),
            (Some(i), true) => Some(i - 1),
            (Some(i), false) => (i + 1 < self.history.len()).then_some(i + 1),
        };
        self.recalled = at;
        let text = at.map(|i| self.history[i].clone()).unwrap_or_default();
        self.command.update(cx, |c, cx| c.set_value(text, window, cx));
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.command.read(cx).focus_handle(cx).is_focused(window) {
            match event.keystroke.key.as_str() {
                "up" => self.recall(true, window, cx),
                "down" => self.recall(false, window, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        let rows = self.rows();
        let at = self.selected.and_then(|s| rows.iter().position(|r| *r == s));
        let row = at.map(|i| rows[i]);
        match event.keystroke.key.as_str() {
            "up" => self.selected = rows.get(at.map_or(0, |i| i.saturating_sub(1))).copied(),
            "down" => self.selected = rows.get(at.map_or(0, |i| (i + 1).min(rows.len().saturating_sub(1)))).copied(),
            "enter" => {
                if let Some(row) = row {
                    self.activate(row, cx);
                }
            }
            "space" => {
                if let Some(Row::Feature(p, f)) = row {
                    self.toggle_feature(p, f, cx);
                }
            }
            "left" | "right" => {
                if let Some(row) = row {
                    self.fold(row, Some(event.keystroke.key == "right"), cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn row(&self, i: usize, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let w = self.workspace().expect("rows come from a workspace");
        let selected = self.selected == Some(row);
        let (depth, fold, icon, label, note): (usize, Option<bool>, Option<&str>, String, Option<String>) = match row {
            Row::Package(pi) => {
                let pk = &w.packages[pi];
                let open = !self.collapsed.contains(&pk.name);
                (0, Some(open), Some("module"), pk.name.clone(), Some(pk.version.clone()))
            }
            Row::Targets(pi) => {
                let open = !self.collapsed.contains(&format!("{}/targets", w.packages[pi].name));
                (1, Some(open), Some("folder"), "Targets".into(), None)
            }
            Row::Features(pi) => {
                let open = !self.collapsed.contains(&format!("{}/features", w.packages[pi].name));
                (1, Some(open), Some("folder"), "Features".into(), None)
            }
            Row::Target(pi, ti) => {
                let t = &w.packages[pi].targets[ti];
                (2, None, Some(kind_icon(&t.kind)), t.name.clone(), Some(t.kind.clone()))
            }
            Row::Feature(pi, fi) => {
                let pk = &w.packages[pi];
                let f = &pk.features[fi];
                let note = pk.default_features.contains(&f.name).then(|| "default".to_owned());
                (2, None, None, f.name.clone(), note)
            }
        };
        let checked = match row {
            Row::Feature(pi, fi) => {
                let pk = &w.packages[pi];
                Some(self.features.contains(&format!("{}/{}", pk.name, pk.features[fi].name)))
            }
            _ => None,
        };
        let selector = match row {
            Row::Package(pi) => format!("cargo-package-{}", w.packages[pi].name),
            Row::Targets(pi) => format!("cargo-targets-{}", w.packages[pi].name),
            Row::Features(pi) => format!("cargo-features-{}", w.packages[pi].name),
            Row::Target(pi, ti) => {
                let t = &w.packages[pi].targets[ti];
                format!("cargo-target-{}-{}-{}", w.packages[pi].name, t.kind, t.name)
            }
            Row::Feature(pi, _) => format!("cargo-feature-{}-{label}", w.packages[pi].name),
        };
        div()
            .id(("cargo-row", i))
            .debug_selector(move || selector.clone())
            .w_full()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * depth as f32))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().id(("cargo-fold", i)).size(px(14.)).flex_none().when_some(fold, |d, open| {
                d.child(icons::icon_tinted(
                    if open { "chevron-down" } else { "chevron-right" },
                    px(12.),
                    Some(p.fg_muted),
                    cx,
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.fold(row, None, cx);
                    cx.stop_propagation();
                }))
            }))
            .when_some(checked, |d, on| d.child(Checkbox::new(("cargo-feature", i)).checked(on)))
            .when_some(icon, |d, icon| d.child(icons::icon(icon, metrics::ICON, cx)))
            .child(div().flex_none().child(label))
            .children(note.map(|t| div().flex_none().text_color(p.fg_muted).text_size(metrics::FS_SMALL).child(t)))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.selected = Some(row);
                window.focus(&this.focus, cx);
                match row {
                    // The whole row is the checkbox's label.
                    Row::Feature(pi, fi) if e.click_count() == 1 => this.toggle_feature(pi, fi, cx),
                    Row::Feature(..) => {}
                    _ if e.click_count() >= 2 => this.activate(row, cx),
                    _ => {}
                }
                cx.notify();
            }))
            .into_any_element()
    }
}

impl Focusable for CargoPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CargoPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.load, Load::Idle) {
            self.reload(cx);
        }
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
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                .when(!enabled, |d| d.opacity(0.4))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip.to_owned()))
        };
        let target = self.selected_target().map(|(_, t)| t.kind.clone());
        let runnable = target.is_some();
        let debuggable = target.as_deref().is_some_and(|k| matches!(k, "bin" | "example" | "test" | "bench"));
        let release = self.profile == "release";
        let toolbar = div()
            .h(px(28.))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .px(px(8.))
            .child(
                button("cargo-reload", "refresh", "Reload Cargo Project", true)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            )
            .child(
                button("cargo-run", "run", "Run Target", runnable)
                    .on_click(cx.listener(|this, _, _, cx| this.run_selected(false, cx))),
            )
            .child(
                button("cargo-debug", "debug", "Debug Target", debuggable)
                    .on_click(cx.listener(|this, _, _, cx| this.run_selected(true, cx))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("cargo-profile")
                    .debug_selector(|| "cargo-profile".to_owned())
                    .px(px(6.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .text_color(if release { p.fg } else { p.fg_muted })
                    .child(if release { "release" } else { "dev" })
                    .tooltip(theme::tooltip("Profile of the IDE's cargo runs: click to switch dev / release"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_profile(cx))),
            );
        let body: AnyElement = match &self.load {
            Load::Idle | Load::Loading => {
                div().p(px(12.)).text_color(p.fg_muted).child("Reading the Cargo project\u{2026}").into_any_element()
            }
            Load::Failed(message) => div()
                .id("cargo-error")
                .p(px(12.))
                .text_color(p.fg_muted)
                .child(format!("Cannot read the Cargo project: {message}"))
                .into_any_element(),
            Load::Loaded(_) => {
                let rows: Vec<AnyElement> =
                    self.rows().into_iter().enumerate().map(|(i, row)| self.row(i, row, cx)).collect();
                div().id("cargo-list").size_full().overflow_y_scroll().px(px(4.)).children(rows).into_any_element()
            }
        };
        div()
            .key_context("CargoPanel")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::FS_UI)
            .child(toolbar)
            .child(div().flex_1().min_h_0().child(body))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .p(px(6.))
                    .border_t_1()
                    .border_color(p.border)
                    .child(div().flex_none().text_color(p.fg_muted).child("cargo"))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.command))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_sdk::cargo::{CargoFeature, CargoTarget};
    use std::path::Path;

    fn package() -> CargoPackage {
        let target = |name: &str, kind: &str, required: &[&str]| CargoTarget {
            name: name.into(),
            kind: kind.into(),
            src: Default::default(),
            required_features: required.iter().map(|f| f.to_string()).collect(),
        };
        CargoPackage {
            name: "app".into(),
            version: "0.1.0".into(),
            manifest: "/w/Cargo.toml".into(),
            targets: vec![target("tool", "bin", &["tls"]), target("app", "lib", &[]), target("it", "test", &[])],
            features: vec![CargoFeature { name: "tls".into(), enables: vec![] }],
            default_features: vec![],
        }
    }

    #[test]
    fn targets_run_build_or_test_by_kind() {
        let p = package();
        let config = |t: usize| target_config(Path::new("/w"), &p, &p.targets[t]);
        assert_eq!(config(0).args, ["run", "-p", "app", "--bin", "tool", "--features", "app/tls"]);
        assert_eq!(config(1).args, ["build", "-p", "app", "--lib"]);
        assert!(config(2).is_test && config(2).args == ["test", "-p", "app", "--test", "it"]);
        assert!(crate::targets::takes_cargo_options(&config(0)));
    }

    #[test]
    fn the_command_line_runs_as_typed_and_keeps_a_history() {
        let c = command_config(Path::new("/w"), "cargo +nightly test --doc -- \"a b\"").unwrap();
        assert_eq!(c.args, ["+nightly", "test", "--doc", "--", "a b"]);
        assert!(c.is_test && !crate::targets::takes_cargo_options(&c));
        assert!(command_config(Path::new("/w"), "  ").is_none());
        let mut history = vec!["build".to_owned(), "test".into()];
        remember(&mut history, "build");
        assert_eq!(history, ["test", "build"]);
    }
}
