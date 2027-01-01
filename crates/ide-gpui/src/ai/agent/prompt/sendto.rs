//! Send to Agent: the editor's selection, or files, as `@` references in the message being written, and the button
//! for it after the end of a selection.

use crate::ai::agent::{AgentPanel, SendToAgent};
use crate::edit::editor::DocView;
use crate::shell::workspace::{ToolId, Workspace};
use crate::ui::theme::{self, metrics};
use gpui_kit::component::input::{Rope, RopeExt as _};
use gpui_kit::*;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The selection must rest this long, so the button does not flicker while it is being extended.
const SETTLE: Duration = Duration::from_millis(300);
const SIDE: Pixels = px(20.);
const GAP: Pixels = px(8.);
/// The scroll bar with its marks.
const EDGE: Pixels = px(18.);

/// Lines `from` to `to`, counted from 1.
type Lines = (usize, usize);

/// `@rel` with the lines after it, as the agents read it: `@src/a.rs:10-20`.
pub fn mention(rel: &str, lines: Option<Lines>) -> String {
    match lines {
        None => format!("@{rel}"),
        Some((from, to)) if from == to => format!("@{rel}:{from}"),
        Some((from, to)) => format!("@{rel}:{from}-{to}"),
    }
}

/// The first and last selected line; a selection ending at a line start does not include that line.
fn lines_of(text: &Rope, selected: &Range<usize>) -> Option<Lines> {
    let last = anchor(text, selected.clone(), false)?;
    Some((text.offset_to_point(selected.start).row + 1, text.offset_to_point(last).row + 1))
}

/// The place whose line the button follows: the selection's moving end, on a line that is part of the selection.
fn anchor(text: &Rope, selected: Range<usize>, reversed: bool) -> Option<usize> {
    if selected.is_empty() {
        return None;
    }
    if reversed {
        return Some(selected.start);
    }
    let at_start = text.offset_to_point(selected.end).column == 0;
    Some(if at_start { selected.end - 1 } else { selected.end })
}

impl AgentPanel {
    /// Adds `text` after what the message holds and gives the message the keyboard; nothing is sent.
    pub(in crate::ai::agent) fn append(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| {
            let held = c.value();
            let gap = if held.is_empty() || held.ends_with(char::is_whitespace) { "" } else { " " };
            c.set_selected_range(held.len()..held.len(), cx);
            c.replace(format!("{gap}{text} "), window, cx);
            c.focus(window, cx);
        });
        cx.notify();
    }

    fn refer(
        &mut self,
        targets: Vec<(PathBuf, Option<Lines>)>,
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let held = self.composer.read(cx).value();
        let mut added = Vec::new();
        for (path, lines) in targets {
            let Ok(rel) = path.strip_prefix(root) else {
                self.attach_paths(vec![path], cx);
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let rel = if rel.is_empty() { "." } else { &rel };
            let text = mention(rel, lines);
            if !held.split_whitespace().any(|w| w == text) && !added.contains(&text) {
                added.push(text);
            }
            if !self.files.contains(&path) {
                self.files.push(path);
            }
        }
        self.append(&added.join(" "), window, cx);
    }
}

impl Workspace {
    /// Adds the editor's selection (its file without one), or `paths`, to the message of the Agent window.
    pub fn send_to_agent(&mut self, paths: Option<Vec<PathBuf>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.editors().read(cx).root().map(Path::to_path_buf) else { return };
        let mut quoted = None;
        let targets = match paths {
            Some(paths) => paths.into_iter().map(|p| (p, None)).collect(),
            None => {
                let Some(view) = self.active_editor(cx) else { return };
                let v = view.read(cx);
                let state = v.state.read(cx);
                let selected = state.selected_range();
                let lines = lines_of(state.text(), &selected);
                match lines {
                    // Outside the project no agent finds the lines by a reference: the code itself goes along.
                    Some((from, to)) if !v.path.starts_with(&root) => {
                        let code = state.text().slice(selected).to_string();
                        let fence = "`".repeat(longest_ticks(&code).max(2) + 1);
                        let at = if from == to { from.to_string() } else { format!("{from}-{to}") };
                        quoted = Some(format!("\n{}:{at}\n{fence}\n{}\n{fence}\n", v.path.display(), code.trim_end()));
                        Vec::new()
                    }
                    lines => vec![(v.path.clone(), lines)],
                }
            }
        };
        self.show_tool(ToolId::Agent, cx);
        self.agent_panel().update(cx, |a, cx| match quoted {
            Some(text) => a.append(text.trim_start(), window, cx),
            None => a.refer(targets, &root, window, cx),
        });
    }
}

fn longest_ticks(code: &str) -> usize {
    code.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// The button of one editor.
#[derive(Default)]
pub struct Button {
    /// `editor.appearance.agentSelectionButton`.
    pub on: bool,
    selected: Range<usize>,
    edits: u64,
    pub shown: bool,
    wait: Option<Task<()>>,
}

impl Button {
    pub fn new(on: bool) -> Self {
        Self { on, ..Default::default() }
    }
}

/// Called from render: the button goes when the selection changes and comes back once it rests.
pub fn tick(view: &mut DocView, window: &Window, cx: &mut Context<DocView>) {
    let state = view.state.read(cx);
    let selected = state.selected_range();
    let wanted =
        view.send.on && view.root.is_some() && !selected.is_empty() && state.focus_handle(cx).is_focused(window);
    if !wanted {
        view.send.shown = false;
        view.send.wait = None;
        view.send.selected = 0..0;
        return;
    }
    if (view.send.selected == selected) && view.send.edits == view.edits {
        return;
    }
    view.send.selected = selected;
    view.send.edits = view.edits;
    view.send.shown = false;
    view.send.wait = Some(cx.spawn(async move |this, cx| {
        cx.background_executor().timer(SETTLE).await;
        this.update(cx, |v, cx| {
            v.send.shown = true;
            cx.notify();
        })
        .ok();
    }));
}

/// The room the button takes after line `row`, for what else stands behind its text.
pub fn room(view: &DocView, cx: &App) -> Option<(usize, Pixels)> {
    let state = view.state.read(cx);
    let at = anchor(state.text(), state.selected_range(), state.is_selection_reversed()).filter(|_| view.send.shown)?;
    Some((state.text().offset_to_point(at).row, SIDE + GAP))
}

/// The button after the text of the line where the selection ends, or over it at the editor's edge.
pub fn draw(view: &DocView, cx: &mut Context<DocView>) -> Option<impl IntoElement + use<>> {
    let (row, _) = room(view, cx)?;
    let state = view.state.clone();
    let p = *theme::palette(cx);
    let tip = crate::shell::ctxmenu::tip("Send to Agent", &SendToAgent, cx);
    let icon = |cx: &App| crate::ui::icons::icon("toolwindow-agents", px(16.), cx);
    let layout = canvas(
        move |_, window, cx| {
            let s = state.read(cx);
            let end = s.text().line_end_offset(row);
            let text = s.range_to_bounds(&(end..end))?;
            let area = s.input_bounds();
            let left = (text.right() + GAP).min(area.right() - EDGE - SIDE).max(area.left());
            let at = point(left, text.top() + (text.size.height - SIDE) / 2.);
            if at.y < area.top() || at.y + SIDE > area.bottom() {
                return None;
            }
            let over = left < text.right();
            let mut button = div()
                .id("agent-send-selection")
                .debug_selector(|| "agent-send-selection".into())
                .occlude()
                .size(SIDE)
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .bg(if over { p.island } else { transparent_black() })
                .hover(|d| d.bg(p.toolbar_hover))
                .tooltip(theme::tooltip(tip))
                .child(icon(cx))
                // The editor keeps the keyboard and its selection.
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(|_, window, cx| window.dispatch_action(Box::new(SendToAgent), cx))
                .into_any_element();
            button.prepaint_as_root(at, size(SIDE.into(), SIDE.into()), window, cx);
            Some(button)
        },
        |_, button, window, cx| {
            if let Some(mut button) = button {
                button.paint(window, cx);
            }
        },
    );
    Some(layout.absolute().size_full())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn references_name_the_selected_lines() {
        assert_eq!(mention("src/a.rs", None), "@src/a.rs");
        assert_eq!(mention("src/a.rs", Some((3, 3))), "@src/a.rs:3");
        assert_eq!(mention("src/a.rs", Some((3, 8))), "@src/a.rs:3-8");
        let text = Rope::from("one\ntwo\nthree\n");
        assert_eq!(lines_of(&text, &(0..0)), None);
        assert_eq!(lines_of(&text, &(1..6)), Some((1, 2)));
        // Two whole lines: the caret stands at the start of the third.
        assert_eq!(lines_of(&text, &(0..8)), Some((1, 2)));
        assert_eq!(anchor(&text, 0..8, true), Some(0));
        assert_eq!(longest_ticks("a ```b``` `c`"), 3);
    }
}
