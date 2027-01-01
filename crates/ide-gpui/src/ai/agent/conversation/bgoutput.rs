//! The output of a background command, below its row: followed while the command runs, readable until it is closed.

use super::view;
use crate::ai::agent::AgentPanel;
use crate::ui::theme::{self, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use ide_agent::{AgentBackgroundOutput, AgentBackgroundTask};
use ide_host::ops;
use std::time::Duration;

const POLL: Duration = Duration::from_secs(1);
/// What is kept while the output grows, about what the backend returns at first.
const MAX: usize = 128 * 1024;
const ROW: Pixels = px(18.);
const ROWS: usize = 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
    Loading,
    Done,
    Unavailable,
}

/// The one output on screen.
pub struct Opened {
    pub task: String,
    /// As last listed: it stays on screen when the command ends.
    pub background: AgentBackgroundTask,
    text: String,
    read: Read,
    scroll: UniformListScrollHandle,
    _poll: Task<()>,
}

impl Opened {
    pub fn text(&self) -> &str {
        &self.text
    }

    fn take(&mut self, next: AgentBackgroundOutput) {
        let base = self.scroll.0.borrow().base_handle.clone();
        let at_end = self.text.is_empty() || base.max_offset().y + base.offset().y < px(8.);
        if next.reset {
            self.text = next.text;
        } else {
            self.text.push_str(&next.text);
        }
        if self.text.len() > MAX {
            let cut = self.text.len() - MAX;
            let line =
                self.text.as_bytes()[cut..].iter().position(|b| *b == b'\n').map_or(self.text.len(), |n| cut + n + 1);
            self.text.drain(..line);
        }
        self.read = Read::Done;
        if at_end {
            self.scroll.scroll_to_item(self.text.lines().count().saturating_sub(1), ScrollStrategy::Bottom);
        }
    }
}

impl AgentPanel {
    fn runs(&self, task: &str, background: &str) -> bool {
        self.task(task).is_some_and(|t| t.background.iter().any(|b| b.id == background))
    }

    /// Opens the output of `background` of the shown task, or closes it.
    pub fn toggle_output(&mut self, background: &AgentBackgroundTask, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        cx.notify();
        if self.output.as_ref().is_some_and(|o| o.task == task && o.background.id == background.id) {
            self.output = None;
            return;
        }
        // Another command that starts would otherwise fold the list over the output.
        self.background_open = true;
        let (of, id) = (task.clone(), background.id.clone());
        let poll = cx.spawn(async move |this, cx| {
            let mut from = None;
            loop {
                let (of, id) = (of.clone(), id.clone());
                // Asked before the read, so what a command prints last is not missed.
                let Ok((runs, call)) = this.update(cx, |this, cx| {
                    let (of, id) = (of.clone(), id.clone());
                    let runs = this.runs(&of, &id);
                    let call = this.backend.call(cx, move |host, w| async move {
                        ops::agent::agent_background_output(&host, &w, of, id, from).await
                    });
                    (runs, call)
                }) else {
                    return;
                };
                let answer = call.await;
                let open = this.update(cx, |this, cx| {
                    let Some(o) = this.output.as_mut().filter(|o| o.task == of && o.background.id == id) else {
                        return false;
                    };
                    match answer {
                        Ok(next) => {
                            from = Some(next.end);
                            o.take(next);
                        }
                        // The agent can name the file, and create it, a moment after it reports the command.
                        Err(_) => o.read = Read::Unavailable,
                    }
                    cx.notify();
                    true
                });
                if !runs || !open.unwrap_or(false) {
                    return;
                }
                cx.background_executor().timer(POLL).await;
            }
        });
        self.output = Some(Opened {
            task,
            background: background.clone(),
            text: String::new(),
            read: Read::Loading,
            scroll: UniformListScrollHandle::new(),
            _poll: poll,
        });
    }

    /// The open output of task `task`.
    pub(super) fn output_of(&self, task: &str) -> Option<&Opened> {
        self.output.as_ref().filter(|o| o.task == task)
    }

    pub(super) fn output_view(&self, opened: &Opened, cx: &App) -> AnyElement {
        let p = *theme::palette(cx);
        let note =
            |text: &str| div().px_4().text_color(p.fg_muted).child(crate::app::locale::text(text)).into_any_element();
        if opened.text.is_empty() {
            return note(match (opened.read, self.runs(&opened.task, &opened.background.id)) {
                (Read::Loading, _) => "Loading\u{2026}",
                (Read::Unavailable, _) => "The output isn't available",
                (Read::Done, true) => "No output yet",
                (Read::Done, false) => "No output",
            });
        }
        let lines: Vec<SharedString> = opened
            .text
            .lines()
            // A progress line rewritten in place shows its last state.
            .map(|l| l.trim_end_matches('\r').rsplit('\r').next().unwrap_or_default().replace('\t', "    ").into())
            .collect();
        let rows = lines.len();
        let list = uniform_list("agent-background-lines", rows, move |range, _, cx| {
            range
                .map(|i| {
                    let (text, runs) = view::colored(&lines[i], |n| crate::terminal::term::default_color(n, cx));
                    div().h(ROW).whitespace_nowrap().child(StyledText::new(text).with_highlights(runs))
                })
                .collect::<Vec<_>>()
        });
        div()
            .debug_selector(|| "agent-background-output".into())
            .px_2()
            .py_1()
            .rounded(metrics::control_radius())
            .bg(p.elev)
            .font_family(cx.theme().mono_font_family.clone())
            .text_color(p.fg)
            .child(list.h(ROW * rows.min(ROWS) as f32).track_scroll(&opened.scroll))
            .into_any_element()
    }
}
