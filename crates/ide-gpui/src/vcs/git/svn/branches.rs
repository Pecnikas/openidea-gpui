//! Configure Branches of a Subversion working copy: where its repository keeps trunk, branches and tags, for one that
//! does not have the usual layout.

use crate::app::locale;
use crate::ui::theme::{self, metrics};
use crate::vcs::git::Git;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::*;
use ide_core::RequestId;
use ide_core::workflow_settings::SvnBranchConfig;
use ide_host::ops::svn;
use std::path::PathBuf;

pub struct BranchesDialog {
    git: Entity<Git>,
    root: PathBuf,
    trunk: Entity<InputState>,
    /// The folders that hold branches or tags, one in a line.
    locations: Entity<TextareaState>,
    loading: bool,
    error: Option<String>,
    task: Option<Task<()>>,
}

pub fn open_branches(git: Entity<Git>, root: PathBuf, window: &mut Window, cx: &mut App) -> Entity<BranchesDialog> {
    let name = root.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let title = locale::message("Subversion Branches of {name}", "name", &name);
    let dialog = cx.new(|cx| {
        let mut dialog = BranchesDialog {
            git,
            root,
            trunk: cx.new(|cx| InputState::new(window, cx).placeholder("https://svn.example.com/repos/project/trunk")),
            locations: cx.new(|cx| TextareaState::new(window, cx)),
            loading: true,
            error: None,
            task: None,
        };
        dialog.load(window, cx);
        dialog
    });
    let body = dialog.clone();
    window.open_dialog(cx, move |d, _, _| {
        let save = body.clone();
        d.title(title.clone())
            .w(px(560.))
            .on_ok(move |_, window, cx| {
                save.update(cx, |d, cx| d.save(window, cx));
                false
            })
            .child(body.clone())
    });
    let focus = dialog.read(cx).trunk.focus_handle(cx);
    window.defer(cx, move |window, cx| window.focus(&focus, cx));
    dialog
}

fn url(text: &str) -> String {
    text.trim().trim_end_matches('/').to_owned()
}

impl BranchesDialog {
    pub fn is_busy(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The layout in use: what was saved here, else the one of the repository.
    pub fn layout(&self, cx: &App) -> SvnBranchConfig {
        let mut branch_locations: Vec<String> = Vec::new();
        for line in self.locations.read(cx).value().lines().map(url) {
            if !line.is_empty() && !branch_locations.contains(&line) {
                branch_locations.push(line);
            }
        }
        SvnBranchConfig { trunk_url: url(&self.trunk.read(cx).value()), branch_locations }
    }

    pub fn set_layout(&mut self, layout: &SvnBranchConfig, window: &mut Window, cx: &mut Context<Self>) {
        self.trunk.update(cx, |s, cx| s.set_value(layout.trunk_url.clone(), window, cx));
        self.locations.update(cx, |s, cx| s.set_value(layout.branch_locations.join("\n"), window, cx));
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let task = self.git.read(cx).backend().call_trusted(cx, move |host, w| async move {
            svn::svn_branch_layout(&host, &w, RequestId::next(), Some(root)).await
        });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.loading = false;
                match result {
                    Ok(found) => {
                        let layout = SvnBranchConfig {
                            trunk_url: found.trunk_url.unwrap_or_default(),
                            branch_locations: found.branch_locations,
                        };
                        this.set_layout(&layout, window, cx);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Saves the layout in the settings of the project; an empty one brings the usual layout back.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let (layout, root) = (self.layout(cx), self.root.clone());
        self.loading = true;
        let task = self.git.read(cx).backend().call_trusted(cx, move |host, w| async move {
            const KEY: &str = "vcs.svn.branchConfigurations";
            let mut all: std::collections::BTreeMap<String, SvnBranchConfig> =
                crate::backend::project_setting(&host, &w, KEY).await?;
            let key = root.to_string_lossy().replace('\\', "/");
            if layout == SvnBranchConfig::default() {
                all.remove(&key);
            } else {
                all.insert(key, layout);
            }
            let value = serde_json::to_string(&all).map_err(|e| ide_core::IdeError::internal(e.to_string()))?;
            let scope = ide_workspace::SettingsScope::Project;
            ide_host::ops::project::settings_set(&host, &w, scope, KEY.into(), value)
        });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.loading = false;
                match result {
                    Ok(_) => {
                        window.close_dialog(cx);
                        this.git.update(cx, |g, cx| g.refresh(cx));
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

impl Render for BranchesDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div()
            .debug_selector(|| "svn-branches".to_owned())
            .flex()
            .flex_col()
            .gap_2()
            .text_size(metrics::fs_ui())
            .child(locale::text("Trunk URL:"))
            .child(Input::new(&self.trunk).small().disabled(self.loading))
            .child(locale::text("Folders with branches and tags, one URL per line:"))
            .child(Textarea::new(&self.locations).h(px(90.)))
            .children(self.error.clone().map(|e| div().text_color(p.danger).child(e)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("svn-branches-cancel")
                            .small()
                            .label(locale::text("Cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        div().debug_selector(|| "svn-branches-save".to_owned()).child(
                            Button::new("svn-branches-save")
                                .small()
                                .primary()
                                .label(locale::text("Save"))
                                .disabled(self.loading)
                                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                        ),
                    ),
            )
    }
}
