//! Review comments on the lines of a task's changes: written in the diff, kept per task until they are added
//! together to the message being written. Nothing is sent by itself.

use crate::ai::agent::prompt::sendto::mention;
use crate::ai::agent::{AgentPanel, AgentPanelEvent};
use crate::ui::theme;
use crate::vcs::difftab::DiffTab;
use crate::vcs::difftab::review::{ReviewComment, ReviewPost, ReviewThread};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::DiffSide;
use gpui_kit::*;
use ide_agent::{AgentChange, AgentChangesView};
use ide_core::{IdeError, IdeResult};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct DiffComment {
    pub id: u64,
    pub task: String,
    pub path: PathBuf,
    rel: String,
    side: DiffSide,
    /// What the left side showed, for a comment on it: another base has other lines.
    base: Option<AgentChangesView>,
    /// One-based, both included.
    pub start: usize,
    pub end: usize,
    /// The text of the lines, which finds them again after the file changed.
    code: Option<String>,
    pub body: String,
}

/// The task and what its diff compares, for the comments of the tab that shows it.
#[derive(Clone, Debug)]
pub struct DiffOf {
    pub task: String,
    pub rel: String,
    pub view: AgentChangesView,
}

fn code_at(lines: &[&str], start: usize, end: usize) -> Option<String> {
    lines.get(start.checked_sub(1)?..end).map(|l| l.join("\n"))
}

/// The lines nearest to `start`..=`end` that read `code`, else the same numbers.
fn find_lines(text: &str, start: usize, end: usize, code: &str) -> (usize, usize) {
    let lines: Vec<&str> = text.lines().collect();
    let wanted: Vec<&str> = code.split('\n').collect();
    let length = end - start;
    (1..=lines.len().saturating_sub(length))
        .filter(|at| lines[at - 1..at + length] == wanted[..])
        .min_by_key(|at| at.abs_diff(start))
        .map_or((start, end), |at| (at, at + length))
}

/// The comments as the message has them: `@src/a.rs:3-5 (before) text`, by file and line.
pub fn message_of(comments: &[DiffComment]) -> String {
    let mut sorted: Vec<_> = comments.iter().collect();
    sorted.sort_by(|a, b| (&a.rel, a.start, a.end, a.id).cmp(&(&b.rel, b.start, b.end, b.id)));
    let blocks = sorted.into_iter().map(|c| {
        let before = if c.side == DiffSide::Original { " (before)" } else { "" };
        let gap = if c.body.contains('\n') { '\n' } else { ' ' };
        format!("{}{before}{gap}{}", mention(&c.rel, Some((c.start, c.end))), c.body)
    });
    blocks.collect::<Vec<_>>().join("\n\n")
}

impl AgentPanel {
    /// The comments of `task` not yet in a message.
    pub fn diff_comments(&self, task: &str) -> Vec<DiffComment> {
        self.diff_comments.iter().filter(|c| c.task == task).cloned().collect()
    }

    pub fn has_diff_comments(&self) -> bool {
        !self.diff_comments.is_empty()
    }

    /// Finds the lines of the comments on this diff again, in case the file changed since.
    pub(super) fn find_diff_comments(&mut self, of: &DiffOf, sides: &(String, String)) {
        for c in self.diff_comments.iter_mut().filter(|c| c.task == of.task && c.rel == of.rel) {
            let text = match c.base {
                None => &sides.1,
                Some(view) if view == of.view => &sides.0,
                Some(_) => continue,
            };
            if let Some(code) = &c.code {
                (c.start, c.end) = find_lines(text, c.start, c.end, code);
            }
        }
    }

    /// The comments of the diff `of`, as threads on the file the tab calls `name`.
    pub fn diff_threads(&self, of: &DiffOf, name: &str) -> Vec<ReviewThread> {
        let shown =
            |c: &&DiffComment| c.task == of.task && c.rel == of.rel && c.base.is_none_or(|view| view == of.view);
        let thread = |c: &DiffComment| ReviewThread {
            id: c.id,
            path: name.to_owned(),
            line: Some(c.end as u32),
            original_line: Some(c.end as u32),
            side: c.side,
            start: Some(c.start as u32),
            comments: vec![ReviewComment {
                id: c.id,
                author: crate::app::locale::text("You").to_string(),
                body: c.body.clone(),
                created_at: String::new(),
            }],
            whole_file: false,
            can_reply: false,
            can_resolve: false,
            can_edit: true,
            resolved: false,
        };
        self.diff_comments.iter().filter(shown).map(thread).collect()
    }

    /// Takes what was written in the diff `of`; its texts are what the lines are remembered by.
    pub fn take_diff_comment(
        &mut self,
        of: &DiffOf,
        path: &Path,
        sides: &(String, String),
        post: ReviewPost,
        cx: &mut Context<Self>,
    ) -> IdeResult<()> {
        match post {
            ReviewPost::New { start, line, side, body, .. } => {
                let before = side == DiffSide::Original;
                let text = if before { &sides.0 } else { &sides.1 };
                let (start, end) = (start.min(line) as usize, start.max(line) as usize);
                self.next_diff_comment += 1;
                self.diff_comments.push(DiffComment {
                    id: self.next_diff_comment,
                    task: of.task.clone(),
                    path: path.to_owned(),
                    rel: of.rel.clone(),
                    side,
                    base: before.then_some(of.view),
                    start,
                    end,
                    code: code_at(&text.lines().collect::<Vec<_>>(), start, end),
                    body,
                });
            }
            ReviewPost::Edit { comment, body } => {
                // Sent meanwhile: the text stays in the field.
                let found = self.diff_comments.iter_mut().find(|c| c.id == comment);
                found.ok_or_else(|| IdeError::unavailable("The comment is no longer there"))?.body = body;
            }
            ReviewPost::Remove { comment } => self.diff_comments.retain(|c| c.id != comment),
            ReviewPost::Reply { .. } | ReviewPost::Resolve { .. } => {
                return Err(IdeError::invalid("a comment on a change takes no replies"));
            }
        }
        cx.emit(AgentPanelEvent::DiffComments);
        cx.notify();
        Ok(())
    }

    /// Adds the shown task's comments to the message being written; the user sends it.
    pub fn send_diff_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let comments = self.diff_comments(&task);
        if comments.is_empty() {
            return;
        }
        for c in &comments {
            if !self.files.contains(&c.path) {
                self.files.push(c.path.clone());
            }
        }
        let held = self.composer.read(cx).value();
        let gap = if held.trim().is_empty() { "" } else { "\n\n" };
        self.append(&format!("{gap}{}", message_of(&comments)), window, cx);
        self.discard_diff_comments(&task, cx);
    }

    pub fn discard_diff_comments(&mut self, task: &str, cx: &mut Context<Self>) {
        let count = self.diff_comments.len();
        self.diff_comments.retain(|c| c.task != task);
        if self.diff_comments.len() != count {
            cx.emit(AgentPanelEvent::DiffComments);
            cx.notify();
        }
    }

    /// Above the message: how many comments wait, and the buttons that take them.
    pub(in crate::ai::agent) fn diff_comments_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.diff_comments(self.selected.as_deref()?).len();
        let p = *theme::palette(cx);
        let label = if count == 1 { "{count} review comment" } else { "{count} review comments" };
        (count > 0).then(|| {
            div()
                .debug_selector(|| "agent-diff-comments".into())
                .px_3()
                .py_1()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(div().flex_1().text_color(p.fg_secondary).child(crate::app::locale::message(
                    label,
                    "count",
                    &count.to_string(),
                )))
                .child(
                    Button::new("agent-diff-comments-discard")
                        .small()
                        .ghost()
                        .label(crate::app::locale::text("Discard"))
                        .on_click(cx.listener(|this, _, window, cx| this.ask_discard_diff_comments(window, cx))),
                )
                .child(
                    div().debug_selector(|| "agent-diff-comments-add".into()).child(
                        Button::new("agent-diff-comments-add")
                            .small()
                            .label(crate::app::locale::text("Add to Message"))
                            .on_click(cx.listener(|this, _, window, cx| this.send_diff_comments(window, cx))),
                    ),
                )
                .into_any_element()
        })
    }

    fn ask_discard_diff_comments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::ui::prompt::{Choice, Prompt};
        let Some(task) = self.selected.clone() else { return };
        let me = cx.entity();
        let prompt = Prompt {
            title: crate::app::locale::text("Discard the review comments?").into(),
            body: "They were not added to a message.".into(),
            input: None,
            choices: vec![
                Choice::new("Discard", move |_, _, cx| me.update(cx, |a, cx| a.discard_diff_comments(&task, cx)))
                    .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }
}

impl DiffOf {
    pub fn new(task: String, file: &AgentChange, view: AgentChangesView) -> Self {
        Self { task, rel: file.rel_path.clone(), view }
    }
}

/// Lets `tab`, which shows `of`, take comments and shows those there are.
pub fn attach(
    tab: &Entity<DiffTab>,
    panel: &Entity<AgentPanel>,
    of: DiffOf,
    path: PathBuf,
    sides: (String, String),
    cx: &mut App,
) {
    panel.update(cx, |a, _| a.find_diff_comments(&of, &sides));
    let name = tab.read(cx).name().to_owned();
    let threads = panel.read(cx).diff_threads(&of, &name);
    let (owner, diff) = (panel.downgrade(), of.clone());
    let post = std::rc::Rc::new(move |post: ReviewPost, cx: &mut App| {
        let taken = owner.update(cx, |a, cx| a.take_diff_comment(&diff, &path, &sides, post, cx));
        Task::ready(taken.unwrap_or_else(|_| Err(IdeError::unavailable("The Agent window is closed"))))
    });
    tab.update(cx, |t, cx| {
        t.set_review(threads, post, cx);
        t.agent_diff = Some(of);
    });
    // Editing, removing and adding to the message show in every diff of the file.
    let shown = tab.downgrade();
    cx.subscribe(panel, move |panel, event, cx| {
        if matches!(event, AgentPanelEvent::DiffComments) {
            shown
                .update(cx, |t, cx| {
                    let Some(of) = t.agent_diff.clone() else { return };
                    let threads = panel.read(cx).diff_threads(&of, &name);
                    t.set_review_threads(threads, cx);
                })
                .ok();
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn comment(id: u64, rel: &str, side: DiffSide, lines: (usize, usize), body: &str) -> DiffComment {
        let (start, end) = lines;
        let (task, path, body) = ("t".into(), rel.into(), body.into());
        DiffComment { id, task, path, rel: rel.into(), side, base: None, start, end, code: None, body }
    }

    #[test]
    fn comments_go_into_one_message_by_file_and_line() {
        let all = [
            comment(1, "b.rs", DiffSide::Modified, (3, 5), "why?"),
            comment(2, "a.rs", DiffSide::Original, (9, 9), "keep\nthis"),
            comment(3, "a.rs", DiffSide::Modified, (2, 2), "rename"),
        ];
        assert_eq!(message_of(&all), "@a.rs:2 rename\n\n@a.rs:9 (before)\nkeep\nthis\n\n@b.rs:3-5 why?");
    }

    #[test]
    fn lines_are_found_again_after_the_file_changed() {
        assert_eq!(find_lines("new\na\nb\nc\n", 1, 2, "a\nb"), (2, 3));
        // The nearest of several.
        assert_eq!(find_lines("a\nx\nx\na\nx\na\n", 5, 5, "a"), (4, 4));
        // Rewritten lines keep their numbers, also past the end.
        assert_eq!(find_lines("a\n", 4, 5, "b\nc"), (4, 5));
        assert_eq!(code_at(&["a", "b"], 1, 2).as_deref(), Some("a\nb"));
        assert_eq!(code_at(&["a", "b"], 2, 3), None);
    }
}
