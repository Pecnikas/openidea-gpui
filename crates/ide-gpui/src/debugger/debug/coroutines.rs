//! The Coroutines tab of a Kotlin session (IDEA's Coroutines view): every coroutine of the stopped JVM with its
//! state, dispatcher and thread; selecting one shows where it is suspended and where it was created, and a frame
//! opens its source. The list is read once a stop, when the tab shows.

use super::{DebugPanel, Debugger};
use crate::ui::icons;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops;
use ide_jvm_inspect::{Coroutine, CoroutineFrame, CoroutineState};

/// What the tab shows for one stop.
#[derive(Default)]
pub(super) struct Coroutines {
    /// The stop it was read in.
    pub(super) stop: u64,
    pub(super) list: Option<Result<Vec<Coroutine>, String>>,
    pub(super) selected: Option<u64>,
}

/// Whether `adapter` debugs Kotlin through the JDWP link, which the Coroutines tab reads through.
pub fn is_kotlin_adapter(adapter: &str) -> bool {
    ide_dap::kotlin::is_kotlin(adapter)
}

fn state_icon(state: CoroutineState) -> &'static str {
    match state {
        CoroutineState::Running => "thread-running",
        CoroutineState::Created => "thread-breakpoint",
        _ => "thread-suspended",
    }
}

/// The row text of a coroutine: `"checkout" #2  suspended  BlockingEventLoop`.
pub fn row_text(c: &Coroutine) -> (String, String) {
    let mut detail = vec![c.state.label().to_owned()];
    detail.extend(c.dispatcher.clone());
    detail.extend(c.thread.as_ref().map(|t| format!("on {t}")));
    (c.title(), detail.join("  "))
}

impl Debugger {
    pub fn is_kotlin(&self) -> bool {
        self.current().is_some_and(|s| is_kotlin_adapter(&s.adapter))
    }

    /// The coroutines of the stop, `None` while they are read.
    pub fn coroutines(&self) -> Option<&Result<Vec<Coroutine>, String>> {
        let s = self.current().filter(|s| !s.running)?;
        (self.coroutines.stop == s.stops).then_some(self.coroutines.list.as_ref()).flatten()
    }

    pub fn selected_coroutine(&self) -> Option<&Coroutine> {
        let id = self.coroutines.selected?;
        self.coroutines()?.as_ref().ok()?.iter().find(|c| c.id == id)
    }

    /// Reads the coroutines once a stop.
    pub fn fetch_coroutines(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let Some(s) = self.current().filter(|s| !s.running && is_kotlin_adapter(&s.adapter)) else { return };
        let stop = s.stops;
        if self.coroutines.stop == stop && self.coroutines.list.is_some() {
            return;
        }
        // The same coroutine stays selected across stops: object ids are not stable, its title is.
        let selected = self.selected_coroutine().map(Coroutine::title);
        self.coroutines = Coroutines { stop, list: None, selected: None };
        let task = self.backend.call_trusted(cx, move |host, window| async move {
            ops::debug::debug_jvm_coroutines(&host, &window, id).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                if this.coroutines.stop != stop || this.current().is_none_or(|s| s.stops != stop || s.running) {
                    return;
                }
                this.coroutines.selected = result.as_ref().ok().and_then(|all| {
                    let same = all.iter().find(|c| selected.as_ref() == Some(&c.title()));
                    same.or_else(|| all.iter().find(|c| c.state == CoroutineState::Running)).map(|c| c.id)
                });
                this.coroutines.list = Some(result);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn select_coroutine(&mut self, coroutine: u64, cx: &mut Context<Self>) {
        self.coroutines.selected = Some(coroutine);
        // A running coroutine's thread shows its frames too.
        let thread = self.selected_coroutine().and_then(|c| c.thread.clone());
        if let Some(thread) = thread
            && let Some(id) = self.current().and_then(|s| s.threads.iter().find(|t| t.name == thread)).map(|t| t.id)
        {
            self.select_thread(id, cx);
        }
        cx.notify();
    }

    /// A Kotlin session stopped at `path:line` whose stop read `list`, for tests without a Kotlin adapter.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stand_in_coroutines_for_test(
        &mut self,
        path: std::path::PathBuf,
        line: u32,
        list: Vec<Coroutine>,
        cx: &mut Context<Self>,
    ) {
        self.stand_at(path, line, cx);
        let Some(s) = self.active.map(|id| self.session_mut(id)) else { return };
        s.adapter = "kotlin-debug-adapter".into();
        s.stops = 1;
        let selected = list.iter().find(|c| c.state == CoroutineState::Running).map(|c| c.id);
        self.coroutines = Coroutines { stop: 1, list: Some(Ok(list)), selected };
        cx.notify();
    }

    /// Opens the source of a coroutine frame.
    pub fn open_coroutine_frame(&mut self, frame: &CoroutineFrame, cx: &mut Context<Self>) {
        self.open_source(frame.class_name.clone(), frame.file.clone(), frame.line, cx);
    }
}

impl DebugPanel {
    /// The list on the left, the selected coroutine's stacks on the right.
    pub(super) fn coroutines_body(&self, cx: &mut Context<Self>) -> AnyElement {
        self.debugger.update(cx, |d, cx| d.fetch_coroutines(cx));
        let theme = cx.theme().clone();
        let d = self.debugger.read(cx);
        let selected = d.coroutines.selected;
        let mut list = div().id("dbg-coroutines").flex_1().overflow_y_scroll();
        let count: String;
        match d.coroutines() {
            None => count = "Reading coroutines\u{2026}".into(),
            Some(Err(e)) => count = e.clone(),
            Some(Ok(all)) if all.is_empty() => count = "No coroutines: kotlinx-coroutines is not loaded".into(),
            Some(Ok(all)) => {
                count = format!("{} coroutines", all.len());
                for (i, c) in all.iter().enumerate() {
                    let (title, detail) = row_text(c);
                    let (debugger, id) = (self.debugger.clone(), c.id);
                    list = list.child(
                        div()
                            .debug_selector(move || format!("dbg-coroutine-{i}"))
                            .id(("dbg-coroutine", i))
                            .px_2()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .cursor_pointer()
                            .when(Some(id) == selected, |d| d.bg(theme.list_active))
                            .hover(|s| s.bg(theme.list_hover))
                            .child(icons::icon(state_icon(c.state), px(16.), cx))
                            .child(div().whitespace_nowrap().child(title))
                            .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(detail))
                            .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.select_coroutine(id, cx))),
                    );
                }
            }
        }
        let left = self
            .pane("Coroutines", cx)
            .child(div().px_2().text_sm().text_color(theme.muted_foreground).child(count))
            .child(list);

        let mut stacks = div().id("dbg-coroutine-stack").flex_1().overflow_y_scroll();
        if let Some(c) = d.selected_coroutine() {
            let heading = |text: String| div().px_2().pt_1().text_sm().text_color(theme.muted_foreground).child(text);
            let waits = match c.state {
                CoroutineState::Running => "Callers across suspension points",
                CoroutineState::Created => "Not started",
                _ => "Suspended at",
            };
            stacks = stacks.child(heading(format!("{} \u{2014} {waits}", c.title())));
            let rows = c.stack.iter().map(|f| ("stack", f)).chain(c.creation_stack.iter().map(|f| ("created", f)));
            let mut created_heading = false;
            for (i, (kind, frame)) in rows.enumerate() {
                if kind == "created" && !created_heading {
                    created_heading = true;
                    stacks = stacks.child(heading("Creation stack trace".into()));
                }
                let (debugger, frame) = (self.debugger.clone(), frame.clone());
                stacks = stacks.child(
                    div()
                        .debug_selector(move || format!("dbg-coroutine-frame-{i}"))
                        .id(("dbg-coroutine-frame", i))
                        .px_2()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .truncate()
                        .child(frame.display())
                        .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.open_coroutine_frame(&frame, cx))),
                );
            }
            if c.stack.is_empty() && c.creation_stack.is_empty() {
                stacks = stacks.child(div().px_2().text_color(theme.muted_foreground).child("No frames"));
            }
        }
        let right = self.pane("Coroutine Stack", cx).child(stacks);
        div().flex_1().min_w_0().flex().flex_row().child(left).child(right).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn rows_name_the_state_dispatcher_and_thread() {
        let c = Coroutine {
            id: 1,
            name: "pricing".into(),
            number: Some(4),
            state: CoroutineState::Running,
            dispatcher: Some("Dispatchers.Default".into()),
            kind: "StandaloneCoroutine".into(),
            thread: Some("DefaultDispatcher-worker-1".into()),
            stack: Vec::new(),
            creation_stack: Vec::new(),
        };
        assert_eq!(
            row_text(&c),
            ("\"pricing\" #4".into(), "running  Dispatchers.Default  on DefaultDispatcher-worker-1".into())
        );
        assert!(is_kotlin_adapter("kotlin-lsp") && is_kotlin_adapter("kotlin-debug-adapter"));
        assert!(!is_kotlin_adapter("java"));
    }
}
