//! The Changes tab of a merge request: its diff with the discussion threads under their lines.
//! A thread can be answered, resolved or reopened; the + beside a line starts a new comment there;
//! a ```suggestion block applies to the file in the working tree.

use super::GitLab;
use super::mr::{Details, file_mark};
use crate::ui::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::{Diff, DiffAnnotation, DiffFile, DiffLinePosition, DiffLineRange, DiffSide, DiffState};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_gitlab::{Discussion, FileDiff, MergeRequest, Note, Suggestion};
use std::collections::HashMap;

/// Sent after a write the server accepted: the details are read again.
pub struct Changed;

impl EventEmitter<Changed> for Review {}

/// Where a new comment goes: the file and the line on one side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub path: String,
    pub new_side: bool,
    /// The first line it is about; `line` is the last.
    pub start: u32,
    pub line: u32,
}

pub struct Review {
    gitlab: Entity<GitLab>,
    key: ide_host::gitlab::ProjectKey,
    mr: MergeRequest,
    files: Vec<FileDiff>,
    discussions: Vec<Discussion>,
    state: Entity<DiffState>,
    replies: HashMap<String, Entity<InputState>>,
    draft: Option<(Draft, Entity<TextareaState>)>,
    /// The file the list on the left points the diff at.
    error: Option<String>,
    message: Option<String>,
    busy: bool,
    tasks: Vec<Task<()>>,
}

/// The path the diff view knows a file by: the new path, the old one for a deleted file.
fn view_path(f: &FileDiff) -> &str {
    if f.deleted_file { &f.old_path } else { &f.new_path }
}

impl Review {
    pub fn new(gitlab: Entity<GitLab>, details: &Details, cx: &mut Context<Self>) -> Self {
        let files: Vec<DiffFile> =
            details.files.iter().filter_map(|f| DiffFile::parse(&ide_gitlab::file_patch(f)).ok()).flatten().collect();
        let state = cx.new(|cx| DiffState::new(files, cx));
        Self {
            gitlab,
            key: details.key.clone(),
            mr: details.mr.clone(),
            files: details.files.clone(),
            discussions: details.discussions.clone(),
            state,
            replies: HashMap::new(),
            draft: None,
            error: None,
            message: None,
            busy: false,
            tasks: Vec::new(),
        }
    }

    /// New details of the same merge request: the threads change, the diff stays when its head did.
    pub fn update(&mut self, details: &Details, cx: &mut Context<Self>) {
        let moved = details.mr.diff_refs != self.mr.diff_refs || details.files != self.files;
        self.mr = details.mr.clone();
        self.discussions = details.discussions.clone();
        if moved {
            *self = Self { replies: std::mem::take(&mut self.replies), ..Self::new(self.gitlab.clone(), details, cx) };
        }
        cx.notify();
    }

    pub fn iid(&self) -> u64 {
        self.mr.iid
    }

    pub fn key(&self) -> &ide_host::gitlab::ProjectKey {
        &self.key
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn draft(&self) -> Option<&(Draft, Entity<TextareaState>)> {
        self.draft.as_ref()
    }

    pub fn reply_input(&mut self, discussion: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        self.replies
            .entry(discussion.to_owned())
            .or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder("Reply\u{2026}")))
            .clone()
    }

    /// Inline threads (with a position in one of the files).
    pub fn threads(&self) -> impl Iterator<Item = &Discussion> {
        self.discussions.iter().filter(|d| !d.is_system() && d.position().is_some())
    }

    /// Threads not on a line: the merge request's general discussion.
    pub fn general(&self) -> impl Iterator<Item = &Discussion> {
        self.discussions.iter().filter(|d| !d.is_system() && d.position().is_none())
    }

    fn anchor(&self, d: &Discussion) -> Option<DiffLinePosition> {
        let pos = d.position()?;
        let file = self.files.iter().find(|f| {
            Some(f.new_path.as_str()) == pos.new_path.as_deref() || Some(f.old_path.as_str()) == pos.old_path.as_deref()
        })?;
        let path = view_path(file).to_owned();
        match (pos.new_line, pos.old_line) {
            (Some(line), _) => Some(DiffLinePosition::new(path, DiffSide::Modified, line as usize)),
            (None, Some(line)) => Some(DiffLinePosition::new(path, DiffSide::Original, line as usize)),
            _ => None,
        }
    }

    /// Opens the comment box under the last line of `range`.
    pub fn start_comment(&mut self, range: &DiffLineRange, window: &mut Window, cx: &mut Context<Self>) {
        let draft = Draft {
            path: range.path().to_string(),
            new_side: range.end_side() == DiffSide::Modified,
            start: if range.side() == range.end_side() { range.start().min(range.end()) } else { range.end() } as u32,
            line: range.end() as u32,
        };
        self.comment_on(draft, window, cx);
    }

    /// Opens a new comment on a line of the diff, the way a click in its gutter does.
    pub fn comment_on(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder("Comment"));
        input.update(cx, |i, cx| i.focus(window, cx));
        self.draft = Some((draft, input));
        cx.notify();
    }

    pub fn cancel_comment(&mut self, cx: &mut Context<Self>) {
        self.draft = None;
        cx.notify();
    }

    /// Sends the draft comment as a new thread on its line.
    pub fn send_comment(&mut self, cx: &mut Context<Self>) {
        let Some((draft, input)) = self.draft.clone() else { return };
        let body = input.read(cx).value().to_string();
        let Some(file) = self.files.iter().find(|f| view_path(f) == draft.path).cloned() else { return };
        let Some(refs) = self.mr.diff_refs.clone() else {
            self.error = Some("The merge request has no diff yet".into());
            cx.notify();
            return;
        };
        let position = ide_gitlab::position_for(&file, &refs, draft.new_side, draft.start, draft.line);
        let iid = self.mr.iid;
        let task = self.gitlab.read(cx).with_project_as(cx, self.key.clone(), move |client, link| async move {
            client.create_discussion(&link.project, iid, &body, Some(&position)).await.map(drop)
        });
        self.write(task, "Comment added", |this| this.draft = None, cx);
    }

    pub fn send_reply(&mut self, discussion: String, cx: &mut Context<Self>) {
        let Some(input) = self.replies.get(&discussion).cloned() else { return };
        let body = input.read(cx).value().to_string();
        let iid = self.mr.iid;
        let id = discussion.clone();
        let task = self.gitlab.read(cx).with_project_as(cx, self.key.clone(), move |client, link| async move {
            client.reply(&link.project, iid, &id, &body).await.map(drop)
        });
        self.write(
            task,
            "Reply added",
            move |this| {
                this.replies.remove(&discussion);
            },
            cx,
        );
    }

    pub fn set_resolved(&mut self, discussion: String, resolved: bool, cx: &mut Context<Self>) {
        let iid = self.mr.iid;
        let task = self.gitlab.read(cx).with_project_as(cx, self.key.clone(), move |client, link| async move {
            client.resolve(&link.project, iid, &discussion, resolved).await.map(drop)
        });
        self.write(task, if resolved { "Thread resolved" } else { "Thread reopened" }, |_| {}, cx);
    }

    /// Replaces the commented lines of the file in the working tree with the suggestion, after
    /// saving the open tabs. The merge request's head has to be checked out.
    pub fn apply_suggestion(&mut self, note: &Note, suggestion: Suggestion, cx: &mut Context<Self>) {
        let Some(pos) = note.position.clone() else { return };
        let (Some(path), Some(line)) = (pos.new_path.clone(), pos.new_line) else {
            self.error = Some("A suggestion on a removed line cannot be applied".into());
            cx.notify();
            return;
        };
        let Some(head_sha) = self.mr.diff_refs.as_ref().map(|r| r.head_sha.clone()) else {
            self.error = Some("The merge request has no diff yet".into());
            cx.notify();
            return;
        };
        let note_sha = pos.head_sha.clone();
        let editors = self.gitlab.read(cx).editors.clone();
        if editors.read(cx).to_save(cx).is_empty() {
            return self.apply_saved(head_sha, note_sha, path, line, suggestion, cx);
        }
        let review = cx.entity();
        editors.update(cx, |a, cx| {
            a.save_all_then(
                move |_, cx| {
                    review.update(cx, |this, cx| this.apply_saved(head_sha, note_sha, path, line, suggestion, cx));
                },
                cx,
            )
        });
    }

    fn apply_saved(
        &mut self,
        head_sha: String,
        note_sha: String,
        path: String,
        line: u32,
        suggestion: Suggestion,
        cx: &mut Context<Self>,
    ) {
        let task = self.gitlab.read(cx).backend.call_trusted(cx, move |host, w| async move {
            ide_host::gitlab::apply_suggestion(&host, &w, head_sha, note_sha, path, line, suggestion).await
        });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.error = None;
                        this.message = Some("Suggestion applied to the working tree".into());
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn write(
        &mut self,
        task: Task<ide_core::IdeResult<()>>,
        done: &'static str,
        then: impl FnOnce(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        then(this);
                        this.message = Some(done.into());
                        cx.emit(Changed);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn render_thread(&mut self, d: &Discussion, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let id = d.id.clone();
        let resolved = d.resolved();
        let reply = self.reply_input(&id, window, cx);
        let me = cx.entity();
        let busy = self.busy;
        let notes: Vec<AnyElement> = d.notes.iter().filter(|n| !n.system).map(|n| self.render_note(n, cx)).collect();
        div()
            .debug_selector({
                let id = id.clone();
                move || format!("gitlab-thread-{id}")
            })
            .m(px(6.))
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.border_popup)
            .bg(p.dialog)
            .when(resolved, |d| d.opacity(0.75))
            .children(notes)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .items_center()
                    .child(div().flex_1().child(Input::new(&reply).small()))
                    .child(
                        Button::new(SharedString::from(format!("gitlab-reply-{id}")))
                            .small()
                            .label("Reply")
                            .disabled(busy)
                            .on_click({
                                let (me, id) = (me.clone(), id.clone());
                                move |_, _, cx| me.update(cx, |r, cx| r.send_reply(id.clone(), cx))
                            }),
                    )
                    .when(d.resolvable(), |row| {
                        row.child(
                            Button::new(SharedString::from(format!("gitlab-resolve-{id}")))
                                .small()
                                .ghost()
                                .label(if resolved { "Unresolve" } else { "Resolve" })
                                .disabled(busy)
                                .on_click({
                                    let (me, id) = (me.clone(), id.clone());
                                    move |_, _, cx| me.update(cx, |r, cx| r.set_resolved(id.clone(), !resolved, cx))
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_note(&self, n: &Note, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let me = cx.entity();
        let who = n.author.as_ref().map(|a| a.name.clone()).unwrap_or_default();
        let when = super::ago(n.created_at.as_deref());
        let suggestions = ide_gitlab::parse_suggestions(&n.body);
        let note = n.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .child(div().text_color(p.fg_strong).font_weight(FontWeight::SEMIBOLD).child(who))
                    .child(div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(when)),
            )
            .child(div().whitespace_normal().child(n.body.clone()))
            .children(suggestions.into_iter().enumerate().map(|(k, s)| {
                let (me, note) = (me.clone(), note.clone());
                div().child(
                    Button::new(SharedString::from(format!("gitlab-apply-{}-{k}", n.id)))
                        .small()
                        .label("Apply Suggestion")
                        .on_click(move |_, _, cx| me.update(cx, |r, cx| r.apply_suggestion(&note, s.clone(), cx))),
                )
            }))
            .into_any_element()
    }

    fn render_draft(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let Some((_, input)) = &self.draft else { return div().into_any_element() };
        let me = cx.entity();
        div()
            .debug_selector(|| "gitlab-draft".to_owned())
            .m(px(6.))
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.accent)
            .bg(p.dialog)
            .child(Textarea::new(input).h(px(64.)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(6.))
                    .child(Button::new("gitlab-draft-cancel").small().label("Cancel").on_click({
                        let me = me.clone();
                        move |_, _, cx| me.update(cx, |r, cx| r.cancel_comment(cx))
                    }))
                    .child(
                        Button::new("gitlab-draft-send")
                            .small()
                            .primary()
                            .label("Comment")
                            .disabled(self.busy)
                            .on_click(move |_, _, cx| me.update(cx, |r, cx| r.send_comment(cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let mut annotations: Vec<DiffAnnotation> = Vec::new();
        let threads: Vec<Discussion> = self.threads().cloned().collect();
        let mut placed: Vec<(ElementId, Discussion)> = Vec::new();
        for (i, d) in threads.iter().enumerate() {
            let Some(at) = self.anchor(d) else { continue };
            let id: ElementId = ("gitlab-thread", i).into();
            annotations.push(DiffAnnotation::line(id.clone(), at));
            placed.push((id, d.clone()));
        }
        let draft_id: ElementId = "gitlab-draft".into();
        if let Some((draft, _)) = &self.draft {
            let side = if draft.new_side { DiffSide::Modified } else { DiffSide::Original };
            let at = DiffLinePosition::new(draft.path.clone(), side, draft.line as usize);
            annotations.push(DiffAnnotation::line(draft_id.clone(), at));
        }
        let general: Vec<Discussion> = self.general().cloned().collect();
        let general: Vec<AnyElement> = general.iter().map(|d| self.render_thread(d, window, cx)).collect();
        let annotate = {
            let me = cx.entity();
            move |a: &DiffAnnotation, window: &mut Window, cx: &mut App| -> AnyElement {
                if a.id() == &draft_id {
                    return me.update(cx, |r, cx| r.render_draft(cx));
                }
                match placed.iter().find(|(id, _)| id == a.id()) {
                    Some((_, d)) => me.update(cx, |r, cx| r.render_thread(d, window, cx)),
                    None => div().into_any_element(),
                }
            }
        };
        let me = cx.entity();
        let unplaced = self.threads().filter(|d| self.anchor(d).is_none()).count();
        let files: Vec<(String, &'static str, Hsla)> = self
            .files
            .iter()
            .map(|f| {
                let (mark, color) = file_mark(f, &p);
                (view_path(f).to_owned(), mark, color)
            })
            .collect();
        div()
            .debug_selector(|| "gitlab-review".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .children(self.error.clone().map(|e| {
                div().debug_selector(|| "gitlab-review-error".to_owned()).px(px(8.)).text_color(p.danger).child(e)
            }))
            .children(self.message.clone().filter(|_| self.error.is_none()).map(|m| {
                div()
                    .debug_selector(|| "gitlab-review-message".to_owned())
                    .px(px(8.))
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(m)
            }))
            .when(unplaced > 0, |d| {
                d.child(
                    div()
                        .px(px(8.))
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(format!("{unplaced} threads are on lines of an older version of the diff")),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(
                        div()
                            .id("gitlab-review-files")
                            .w(px(220.))
                            .h_full()
                            .overflow_y_scroll()
                            .border_r_1()
                            .border_color(p.border_popup)
                            .p(px(4.))
                            .children(files.into_iter().map(|(path, mark, color)| {
                                let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(6.))
                                    .px(px(4.))
                                    .child(div().w(px(12.)).text_color(color).child(mark))
                                    .child(div().truncate().child(name))
                            }))
                            .children((!general.is_empty()).then(|| {
                                div()
                                    .mt(px(8.))
                                    .px(px(4.))
                                    .text_color(p.fg_muted)
                                    .text_size(metrics::fs_small())
                                    .child("General discussion")
                            }))
                            .children(general),
                    )
                    .child(
                        div().flex_1().min_w_0().h_full().child(
                            Diff::new(&self.state)
                                .size_full()
                                .sticky_header(true)
                                .annotations(annotations)
                                .render_annotation(annotate)
                                .on_add_annotation(move |range, window, cx| {
                                    me.update(cx, |r, cx| r.start_comment(range, window, cx))
                                }),
                        ),
                    ),
            )
    }
}
