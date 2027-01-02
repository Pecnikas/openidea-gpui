//! What a reviewer does with a merge request from its details: approve or revoke the approval,
//! merge it (squash, delete the source branch, or when the pipeline succeeds), cancel an
//! auto-merge, and mark it as draft or ready.

use super::mr::MrPanel;
use crate::ui::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use ide_gitlab::MergeOptions;

/// The options of Merge…, open under the actions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeForm {
    pub open: bool,
    pub squash: bool,
    pub remove_source_branch: bool,
    pub when_pipeline_succeeds: bool,
}

impl MrPanel {
    fn run_action(&mut self, label: &str, task: Task<IdeResult<String>>, cx: &mut Context<Self>) {
        self.busy = true;
        self.status = Some((true, format!("{label}\u{2026}")));
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(done) => {
                        this.status = Some((true, done));
                        this.merge_form.open = false;
                        this.reload(cx);
                        this.load_details(cx);
                    }
                    Err(e) => this.status = Some((false, e.message)),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn approve(&mut self, approve: bool, cx: &mut Context<Self>) {
        let Some(d) = &self.details else { return };
        let (iid, sha, key) = (d.mr.iid, d.mr.sha.clone(), d.key.clone());
        let task = self.gitlab.read(cx).with_project_as(cx, key, move |client, link| async move {
            if approve {
                client.approve(&link.project, iid, sha.as_deref()).await?;
                Ok("Approved".to_owned())
            } else {
                client.unapprove(&link.project, iid).await?;
                Ok("Approval revoked".to_owned())
            }
        });
        self.run_action(if approve { "Approving" } else { "Revoking the approval" }, task, cx);
    }

    pub fn toggle_merge_form(&mut self, cx: &mut Context<Self>) {
        self.merge_form.open = !self.merge_form.open;
        if self.merge_form.open
            && let Some(d) = &self.details
        {
            let running = d.mr.head_pipeline.as_ref().is_some_and(|p| ide_gitlab::is_active_status(&p.status));
            self.merge_form.when_pipeline_succeeds = running;
            // What the merge request says, until it is changed here.
            self.merge_form.squash = d.mr.squash || d.mr.squash_on_merge;
            self.merge_form.remove_source_branch =
                d.mr.should_remove_source_branch.or(d.mr.force_remove_source_branch).unwrap_or(false);
        }
        cx.notify();
    }

    pub fn merge_form(&self) -> &MergeForm {
        &self.merge_form
    }

    pub fn set_merge_form(&mut self, form: MergeForm, cx: &mut Context<Self>) {
        self.merge_form = form;
        cx.notify();
    }

    /// Merges now, or sets it to merge when the pipeline succeeds.
    pub fn merge(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &self.details else { return };
        let iid = d.mr.iid;
        let form = self.merge_form.clone();
        let options = MergeOptions {
            squash: form.squash,
            remove_source_branch: form.remove_source_branch,
            when_pipeline_succeeds: form.when_pipeline_succeeds,
            sha: d.mr.sha.clone(),
            squash_commit_message: None,
        };
        let task = self.gitlab.read(cx).with_project_as(cx, d.key.clone(), move |client, link| async move {
            let merged = client.merge(&link.project, iid, &options).await?;
            Ok(if merged.state == "merged" {
                format!("Merged into {}", merged.target_branch)
            } else {
                "Set to merge when the pipeline succeeds".to_owned()
            })
        });
        self.run_action("Merging", task, cx);
    }

    pub fn cancel_auto_merge(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &self.details else { return };
        let iid = d.mr.iid;
        let task = self.gitlab.read(cx).with_project_as(cx, d.key.clone(), move |client, link| async move {
            client.cancel_auto_merge(&link.project, iid).await?;
            Ok("Auto-merge canceled".to_owned())
        });
        self.run_action("Canceling the auto-merge", task, cx);
    }

    /// Marks the merge request as draft, or ready (the title's `Draft:` prefix on the server).
    pub fn set_draft(&mut self, draft: bool, cx: &mut Context<Self>) {
        let Some(d) = &self.details else { return };
        let (iid, title) = (d.mr.iid, d.mr.title.clone());
        let task = self.gitlab.read(cx).with_project_as(cx, d.key.clone(), move |client, link| async move {
            client.set_draft(&link.project, iid, &title, draft).await?;
            Ok(if draft { "Marked as draft".to_owned() } else { "Marked as ready".to_owned() })
        });
        self.run_action(if draft { "Marking as draft" } else { "Marking as ready" }, task, cx);
    }

    /// Approve, Merge…, Draft and the merge options under them.
    pub(super) fn review_actions(&self, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let Some(d) = &self.details else { return div() };
        let mr = &d.mr;
        let busy = self.busy;
        let opened = mr.state == "opened";
        let approved = d.approvals.as_ref().is_some_and(|a| a.user_has_approved);
        let can_approve = d.approvals.as_ref().is_some_and(|a| a.user_can_approve || a.user_has_approved);
        let form = self.merge_form.clone();
        let check =
            |id: &'static str, label: &'static str, on: bool, set: fn(&mut MergeForm, bool), cx: &mut Context<Self>| {
                Checkbox::new(id).label(label).checked(on).on_click(cx.listener(move |this, on: &bool, _, cx| {
                    set(&mut this.merge_form, *on);
                    cx.notify();
                }))
            };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .when(opened, |col| {
                col.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(6.))
                        .when(can_approve, |row| {
                            row.child(
                                Button::new("gitlab-mr-approve")
                                    .small()
                                    .when(!approved, |b| b.primary())
                                    .label(if approved { "Revoke Approval" } else { "Approve" })
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| this.approve(!approved, cx))),
                            )
                        })
                        .child(if mr.merge_when_pipeline_succeeds {
                            Button::new("gitlab-mr-cancel-auto")
                                .small()
                                .label("Cancel Auto-Merge")
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_auto_merge(cx)))
                        } else {
                            Button::new("gitlab-mr-merge")
                                .small()
                                .label("Merge\u{2026}")
                                .selected(form.open)
                                .disabled(busy || mr.draft)
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_merge_form(cx)))
                        })
                        .child(
                            Button::new("gitlab-mr-draft")
                                .small()
                                .ghost()
                                .label(if mr.draft { "Mark as Ready" } else { "Mark as Draft" })
                                .disabled(busy)
                                .on_click({
                                    let draft = mr.draft;
                                    cx.listener(move |this, _, _, cx| this.set_draft(!draft, cx))
                                }),
                        ),
                )
                .when(mr.merge_when_pipeline_succeeds, |col| {
                    col.child(
                        div()
                            .text_size(metrics::fs_small())
                            .text_color(p.info)
                            .child("Set to merge when the pipeline succeeds"),
                    )
                })
            })
            .when(form.open && opened, |col| {
                col.child(
                    div()
                        .debug_selector(|| "gitlab-mr-merge-form".to_owned())
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .p(px(8.))
                        .rounded(metrics::control_radius())
                        .border_1()
                        .border_color(p.border_popup)
                        .child(check("gitlab-merge-squash", "Squash commits", form.squash, |f, v| f.squash = v, cx))
                        .child(check(
                            "gitlab-merge-remove",
                            "Delete source branch",
                            form.remove_source_branch,
                            |f, v| f.remove_source_branch = v,
                            cx,
                        ))
                        .child(check(
                            "gitlab-merge-auto",
                            "Merge when the pipeline succeeds",
                            form.when_pipeline_succeeds,
                            |f, v| f.when_pipeline_succeeds = v,
                            cx,
                        ))
                        .child(
                            div().flex().flex_row().gap(px(6.)).child(
                                Button::new("gitlab-merge-run")
                                    .small()
                                    .primary()
                                    .label(if form.when_pipeline_succeeds { "Set to Auto-Merge" } else { "Merge" })
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.merge(cx))),
                            ),
                        ),
                )
            })
    }
}
