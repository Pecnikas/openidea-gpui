//! Find in the conversation: the search bar, its matches and the steps between them.

use crate::ai::agent::*;

/// Find in the conversation: the query, the entries it matches, and the one shown.
pub struct Find {
    pub input: Entity<InputState>,
    pub matches: Vec<usize>,
    pub at: usize,
    _subscription: Subscription,
}

impl AgentPanel {
    /// Opens the find bar of the conversation, or moves focus back into it.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_none() {
            return;
        }
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in conversation"));
            let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => this.search(cx),
                InputEvent::PressEnter { shift, .. } => this.step_find(!*shift, cx),
                _ => {}
            });
            self.find = Some(Find { input, matches: Vec::new(), at: 0, _subscription: subscription });
        }
        if let Some(find) = &self.find {
            find.input.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }

    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    /// Finds the query in the shown conversation and shows the first match.
    pub fn search(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let query = find.input.read(cx).value().to_string();
        let entries = self.selected.as_ref().and_then(|id| self.entries.get(id));
        find.matches = entries.map(|e| timeline::find_matches(e, &query)).unwrap_or_default();
        find.at = 0;
        self.show_match(cx);
    }

    /// Searches again after the shown conversation changed, staying on the entry shown when it still matches; Enter
    /// then never steps to an entry that is gone.
    pub(in crate::ai::agent) fn refind(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let query = find.input.read(cx).value().to_string();
        let entries = self.selected.as_ref().and_then(|id| self.entries.get(id));
        let matches = entries.map(|e| timeline::find_matches(e, &query)).unwrap_or_default();
        if matches == find.matches {
            return;
        }
        let shown = find.matches.get(find.at).copied();
        find.at = shown.and_then(|i| matches.iter().position(|m| *m == i)).unwrap_or(0);
        find.matches = matches;
        cx.notify();
    }

    /// Shows the next (or previous) match, wrapping around.
    pub fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let n = find.matches.len();
        if n == 0 {
            return;
        }
        find.at = if forward { (find.at + 1) % n } else { (find.at + n - 1) % n };
        self.show_match(cx);
    }

    fn show_match(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.find.as_ref().and_then(|f| f.matches.get(f.at).copied()) else {
            cx.notify();
            return;
        };
        self.sync_rows(cx);
        self.scroller.update(cx, |s, cx| {
            s.scroll_to_item(at, cx);
        });
        cx.notify();
    }

    pub(in crate::ai::agent) fn find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let p = *theme::palette(cx);
        let count = match (find.matches.len(), find.input.read(cx).value().trim().is_empty()) {
            (_, true) => String::new(),
            (0, false) => "No matches".to_owned(),
            (n, false) => format!("{}/{n}", find.at + 1),
        };
        Some(
            div()
                .key_context("FindBar")
                .on_action(
                    cx.listener(|this, _: &crate::navigate::quick::QuickClose, window, cx| this.close_find(window, cx)),
                )
                .debug_selector(|| "agent-find".into())
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(p.border)
                .child(div().flex_1().child(Input::new(&find.input)))
                .child(
                    div()
                        .debug_selector(|| "agent-find-count".into())
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(count),
                )
                .child(
                    icon_button("agent-find-prev", "arrow-up", "Previous Occurrence (Shift+Enter)", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
                )
                .child(
                    icon_button("agent-find-next", "arrow-down", "Next Occurrence (Enter)", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
                )
                .child(
                    icon_button("agent-find-close", "close", "Close (Escape)", cx)
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                )
                .into_any_element(),
        )
    }
}
