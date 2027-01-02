//! Create Merge Request: from the current branch into a target branch of the project, with a
//! title, description, assignees, reviewers and labels, optionally as a draft. Opened from the
//! branch widget and from the notice after a push.

use super::GitLab;
use crate::ui::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::select::{Select, SelectItem, SelectState};
use gpui_kit::*;
use ide_core::{IdeError, IdeResult};
use ide_gitlab::{Client, CreateMergeRequest};

#[derive(Clone)]
pub struct BranchItem(String);

impl SelectItem for BranchItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.0.clone().into()
    }

    fn value(&self) -> &String {
        &self.0
    }
}

/// Sent with the new merge request's iid.
pub struct Created(pub u64);

impl EventEmitter<Created> for CreateMrDialog {}

pub struct CreateMrDialog {
    gitlab: Entity<GitLab>,
    open: bool,
    source: String,
    target: Entity<SelectState<Vec<BranchItem>>>,
    title: Entity<InputState>,
    description: Entity<TextareaState>,
    assignees: Entity<InputState>,
    reviewers: Entity<InputState>,
    labels: Entity<InputState>,
    draft: bool,
    remove_source_branch: bool,
    error: Option<String>,
    busy: bool,
    focus: FocusHandle,
    tasks: Vec<Task<()>>,
    /// The project the branches were read from: the merge request is created there or not at all.
    key: Option<ide_host::gitlab::ProjectKey>,
}

/// Users by user name (`@` optional), as the server knows them in the project.
async fn user_ids(client: &Client, project: &str, names: &str) -> IdeResult<Vec<u64>> {
    let mut ids = Vec::new();
    for name in names.split([',', ' ']).map(|n| n.trim().trim_start_matches('@')).filter(|n| !n.is_empty()) {
        let found = client.project_users(project, name).await?;
        let user = found
            .iter()
            .find(|u| u.username.eq_ignore_ascii_case(name))
            .ok_or_else(|| IdeError::invalid(format!("no member {name} in the project")))?;
        ids.push(user.id);
    }
    Ok(ids)
}

/// `feature/add-login` → `Add login`.
pub fn title_from_branch(branch: &str) -> String {
    let last = branch.rsplit('/').next().unwrap_or(branch);
    let words = last.replace(['-', '_'], " ");
    let mut chars = words.trim().chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl CreateMrDialog {
    pub fn new(gitlab: Entity<GitLab>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        Self {
            target: cx.new(|cx| SelectState::new(Vec::<BranchItem>::new(), None, window, cx)),
            title: input("Title", window, cx),
            description: cx.new(|cx| TextareaState::new(window, cx).placeholder("Description")),
            assignees: input("User names, comma separated", window, cx),
            reviewers: input("User names, comma separated", window, cx),
            labels: input("Labels, comma separated", window, cx),
            gitlab,
            open: false,
            source: String::new(),
            draft: false,
            remove_source_branch: true,
            error: None,
            busy: false,
            focus: cx.focus_handle(),
            tasks: Vec::new(),
            key: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn title_input(&self) -> &Entity<InputState> {
        &self.title
    }

    pub fn reviewers_input(&self) -> &Entity<InputState> {
        &self.reviewers
    }

    pub fn labels_input(&self) -> &Entity<InputState> {
        &self.labels
    }

    pub fn set_draft(&mut self, draft: bool, cx: &mut Context<Self>) {
        self.draft = draft;
        cx.notify();
    }

    pub fn target(&self, cx: &App) -> Option<String> {
        self.target.read(cx).selected_value().cloned()
    }

    /// Opens the form for merging `source` (the current branch).
    pub fn open(&mut self, source: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_for(source, None, window, cx);
    }

    /// [`Self::open`] for a branch pushed to the project `expected`: refused when the remote names another
    /// project by now.
    pub fn open_for(
        &mut self,
        source: String,
        expected: Option<ide_host::gitlab::ProjectKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = true;
        self.error = None;
        self.busy = false;
        self.title.update(cx, |i, cx| i.set_value(title_from_branch(&source), window, cx));
        self.source = source;
        self.title.update(cx, |i, cx| i.focus(window, cx));
        self.key = None;
        let read = |client: ide_gitlab::Client, link: ide_host::gitlab::ProjectLink| async move {
            let (project, branches) = futures::join!(client.project(&link.project), client.branches(&link.project));
            Ok((link.key(), project?.default_branch, branches?))
        };
        let gitlab = self.gitlab.read(cx);
        let task = match expected {
            Some(key) => gitlab.with_project_as(cx, key, read),
            None => gitlab.with_project(cx, read),
        };
        self.tasks.push(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok((key, default, branches)) => {
                        this.key = Some(key);
                        let items: Vec<BranchItem> = branches
                            .iter()
                            .filter(|b| b.name != this.source)
                            .map(|b| BranchItem(b.name.clone()))
                            .collect();
                        let chosen = default
                            .or_else(|| branches.iter().find(|b| b.default).map(|b| b.name.clone()))
                            .or_else(|| items.first().map(|b| b.0.clone()));
                        this.target.update(cx, |s, cx| {
                            s.set_items(items, window, cx);
                            if let Some(b) = &chosen {
                                s.set_selected_value(b, window, cx);
                            }
                        });
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    pub fn create(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(target) = self.target(cx) else {
            self.error = Some("Choose the target branch".into());
            cx.notify();
            return;
        };
        let Some(key) = self.key.clone() else {
            self.error = Some("The project's branches are still loading".into());
            cx.notify();
            return;
        };
        let text = |i: &Entity<InputState>| i.read(cx).value().trim().to_owned();
        let (assignees, reviewers) = (text(&self.assignees), text(&self.reviewers));
        let req = CreateMergeRequest {
            source_branch: self.source.clone(),
            target_branch: target,
            title: text(&self.title),
            description: self.description.read(cx).value().trim().to_owned(),
            assignee_ids: Vec::new(),
            reviewer_ids: Vec::new(),
            labels: text(&self.labels).split(',').map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect(),
            draft: self.draft,
            remove_source_branch: self.remove_source_branch,
        };
        self.busy = true;
        self.error = None;
        let task = self.gitlab.read(cx).with_project_as(cx, key, move |client, link| async move {
            let p = link.project.as_str();
            let req = CreateMergeRequest {
                assignee_ids: user_ids(&client, p, &assignees).await?,
                reviewer_ids: user_ids(&client, p, &reviewers).await?,
                ..req
            };
            client.create_merge_request(p, &req).await
        });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(mr) => {
                        this.open = false;
                        cx.emit(Created(mr.iid));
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

impl Focusable for CreateMrDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CreateMrDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let p = *theme::palette(cx);
        let row = |label: &'static str, field: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(100.)).text_color(p.fg_secondary).child(label))
                .child(div().flex_1().min_w_0().child(field))
        };
        let this = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| this.update(cx, |this, cx| this.close(cx));
        crate::ui::dialog::shield(div().id("gitlab-create-mr-scrim"), close)
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(p.scrim)
            .track_focus(&self.focus)
            .occlude()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                }
            }))
            .child(
                div()
                    .debug_selector(|| "gitlab-create-mr".to_owned())
                    .w(px(560.))
                    .max_w(relative(0.95))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .rounded(metrics::DIALOG_RADIUS)
                    .border_1()
                    .border_color(p.border_popup)
                    .bg(p.dialog)
                    .text_color(p.fg)
                    .shadow_lg()
                    .child(
                        div().font_weight(FontWeight::SEMIBOLD).text_color(p.fg_strong).child("Create Merge Request"),
                    )
                    .child(row("From", div().truncate().child(self.source.clone()).into_any_element()))
                    .child(row("Into", Select::new(&self.target).placeholder("Target branch").into_any_element()))
                    .child(row("Title", Input::new(&self.title).into_any_element()))
                    .child(row("Description", Textarea::new(&self.description).h(px(80.)).into_any_element()))
                    .child(row("Assignees", Input::new(&self.assignees).into_any_element()))
                    .child(row("Reviewers", Input::new(&self.reviewers).into_any_element()))
                    .child(row("Labels", Input::new(&self.labels).into_any_element()))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(16.))
                            .child(
                                Checkbox::new("gitlab-create-draft")
                                    .label("Draft")
                                    .checked(self.draft)
                                    .on_click(cx.listener(|this, on: &bool, _, cx| this.set_draft(*on, cx))),
                            )
                            .child(
                                Checkbox::new("gitlab-create-remove")
                                    .label("Delete source branch when merged")
                                    .checked(self.remove_source_branch)
                                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                                        this.remove_source_branch = *on;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .children(self.error.clone().map(|e| {
                        div().debug_selector(|| "gitlab-create-mr-error".to_owned()).text_color(p.danger).child(e)
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("gitlab-create-cancel")
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            )
                            .child(if super::without_account(&self.gitlab, cx) {
                                let me = cx.entity();
                                super::accounts_button(move |cx| me.update(cx, |this, cx| this.close(cx)))
                            } else {
                                Button::new("gitlab-create-run")
                                    .primary()
                                    .label("Create")
                                    .loading(self.busy)
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.create(cx)))
                                    .into_any_element()
                            }),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::title_from_branch;

    #[test]
    fn titles_come_from_the_branch_name() {
        assert_eq!(title_from_branch("feature/add-login_form"), "Add login form");
        assert_eq!(title_from_branch("fix"), "Fix");
    }
}
