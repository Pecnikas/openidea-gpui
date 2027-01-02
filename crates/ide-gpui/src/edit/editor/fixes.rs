//! Quick fixes and intentions: the list at the caret, and the edits a chosen one makes.

use super::*;

impl DocView {
    /// Completion asked for while its list is open or on its way, or after it found nothing: the list of a Python file
    /// then has the project's names too.
    pub(super) fn complete_again(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(provider) = self.provider.clone().filter(|_| self.language.as_str() == "python") else { return false };
        let state = self.state.read(cx);
        let word = crate::code::lsp::word_start(state.text(), state.cursor());
        let open = state.completion_menu_state().open || provider.completing_at(state.cursor());
        if !open && !provider.completed_nothing(state.text(), state.cursor()) {
            provider.project_names.set(None);
            return false;
        }
        if provider.project_names.get() == Some(word) {
            return false;
        }
        provider.project_names.set(Some(word));
        // The providers read this view.
        let state = self.state.clone();
        window.defer(cx, move |window, cx| {
            state.update(cx, |s, cx| {
                s.dismiss_completion_overlay(cx);
                s.show_completions(window, cx);
            });
        });
        true
    }

    /// The code action list of alt-enter with the actions of `only` alone (Generate, Refactor items of the text menu).
    pub(super) fn actions_only(&mut self, only: Only, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.state.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.list_actions(Some(only), window, cx);
    }

    fn all_actions(&self) {
        if let Some(provider) = &self.provider {
            provider.only.set(None);
        }
    }

    /// The list alt-enter shows, without going through the focus: the kit's handler is crate-private.
    pub(crate) fn show_quick_fixes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list_actions(None, window, cx);
    }

    fn list_actions(&mut self, only: Option<Only>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(provider) = &self.provider {
            provider.only.set(only);
        }
        let state = self.state.clone();
        state.update(cx, reveal_caret);
        state.update(cx, |s, cx| s.clear_hover_state(cx));
        let this = cx.weak_entity();
        // The providers read this tab, which is free once its update is over.
        window.defer(cx, move |window, cx| {
            let found = Self::ask_for_actions(&state, window, cx);
            cx.spawn(async move |cx| {
                let (mut items, failed) = found.await;
                // Generate keeps the order of its own entries.
                if only.is_none() {
                    order_code_actions(&mut items);
                }
                // Alt+Enter with nothing to show stays quiet; what the user asked for by name does not.
                if let Some(only) = only.filter(|_| items.is_empty()) {
                    this.update(cx, |this, cx| this.no_actions(only, failed, cx)).ok();
                }
                state.update(cx, |s, cx| s.present_code_actions(items, cx));
            })
            .detach();
        });
    }

    /// The actions every provider has for the caret, one provider after the other, and why the first that failed did.
    fn ask_for_actions(
        state: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<(Vec<CodeActionItem>, Option<ide_core::IdeError>)> {
        let range = state.read(cx).selected_range();
        let providers = state.read(cx).lsp().code_action_providers.clone();
        let tasks: Vec<_> =
            providers.iter().map(|p| (p.id(), p.code_actions(state.clone(), range.clone(), window, cx))).collect();
        cx.spawn(async move |_| {
            let (mut items, mut failed) = (Vec::new(), None);
            for (provider_id, task) in tasks {
                let actions = task.await.unwrap_or_else(|e| {
                    failed.get_or_insert(hints::failure(e.as_ref()));
                    Vec::new()
                });
                let item = |action| CodeActionItem { provider_id: provider_id.clone(), action };
                items.extend(actions.into_iter().map(item));
            }
            (items, failed)
        })
    }

    fn no_actions(&self, only: Only, failed: Option<ide_core::IdeError>, cx: &mut Context<Self>) {
        match failed {
            Some(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
            Some(e) => self.say(Level::Warning, e.message, cx),
            None => {
                let refusal = self.provider.as_ref().and_then(|p| p.refusal.take());
                let reason = refusal.unwrap_or_else(|| only.missing());
                let text = match only {
                    Only::Generate => reason,
                    _ => crate::app::locale::messages("Cannot perform refactoring. {reason}", &[("reason", &reason)]),
                };
                self.say(Level::Info, text, cx)
            }
        }
    }

    /// alt-shift-enter: the first quick fix of the list alt-enter shows, without the list. An intention or a
    /// refactoring of that list is none: it would change code that has no problem.
    pub(super) fn apply_quick_fix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.clone();
        state.update(cx, |s, cx| s.clear_hover_state(cx));
        self.all_actions();
        let this = cx.weak_entity();
        // As in `list_actions`.
        window.defer(cx, move |window, cx| {
            let found = Self::ask_for_actions(&state, window, cx);
            window
                .spawn(cx, async move |cx| {
                    let (mut items, failed) = found.await;
                    order_code_actions(&mut items);
                    this.update_in(cx, |this, window, cx| match (items.iter().find(|i| is_quick_fix(i)), failed) {
                        (Some(item), _) => this.state.update(cx, |s, cx| s.perform_code_action(item, window, cx)),
                        (None, Some(e)) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                        (None, Some(e)) => this.say(Level::Warning, e.message, cx),
                        (None, None) => this.say(Level::Info, "No quick fixes available".into(), cx),
                    })
                    .ok();
                })
                .detach();
        });
    }

    /// A completion accepted before its resolve answered (vtsls sends auto-imports only there): its edits are asked
    /// for now and added above the inserted text (`before..end`) when they come, unless the text up to its end changed
    /// since: an edit above it, or the accept undone.
    pub(super) fn late_edits(
        &mut self,
        index: usize,
        before: usize,
        end: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(provider) = self.provider.clone() else { return };
        let Some(task) = provider.resolve_accepted(index, cx) else { return };
        let asked = self.state.read(cx).text().to_string();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(edits) = task.await else { return };
            this.update_in(cx, |this, window, cx| {
                let text = this.state.read(cx).text().clone();
                // The ranges end before the insertion: typing after it leaves them where they were.
                if edits.is_empty() || !same_prefix(&text.to_string(), &asked, end) {
                    return;
                }
                let inside = this.call_inside;
                this.add_edits(edits, before, Vec::new(), &text, window, cx);
                this.call_inside = inside;
            })
            .ok();
        })
        .detach();
    }

    /// The imports a completion brings along: edits above the inserted text, applied as ordinary typing.
    /// shortcut: an edit at or after the insertion is dropped; servers put imports above it.
    pub(super) fn add_edits(
        &mut self,
        mut edits: Vec<ide_core::TextEdit>,
        before: usize,
        behind: Vec<(std::ops::Range<usize>, String)>,
        after: &gpui_kit::component::input::Rope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        edits.sort_by_key(|e| std::cmp::Reverse((e.range.start.line, e.range.start.col)));
        let mut replaces: Vec<Replace> =
            behind.into_iter().map(|(r, text)| Replace { start: r.start, end: r.end, text }).collect();
        replaces.sort_by_key(|r| std::cmp::Reverse(r.start));
        let ahead = edits
            .into_iter()
            .map(|e| Replace {
                start: lsp::offset_of(after, e.range.start),
                end: lsp::offset_of(after, e.range.end),
                text: e.new_text,
            })
            .filter(|r| r.end <= before);
        replaces.extend(ahead);
        self.show(replaces, window, cx);
    }
}
