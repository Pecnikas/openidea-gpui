//! The Debug tool window: frames, variables, watches, console, memory and disassembly.

use super::*;

// --- the tool window -------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DebugTab {
    Threads,
    Goroutines,
    Coroutines,
    Console,
    Breakpoints,
    Memory,
    Heap,
    Snapshot,
    Streams,
    Dump,
    Disassembly,
}

pub struct DebugPanel {
    workspace: WeakEntity<Workspace>,
    pub(super) debugger: Entity<Debugger>,
    breakpoints: Entity<Breakpoints>,
    eval: Entity<ExprField>,
    console_eval: Entity<ExprField>,
    /// The Memory tab's address field.
    memory_field: Entity<InputState>,
    /// The console line under the pointer and its logger classes that the project has.
    classes: (String, Vec<Link>),
    goroutine_query: Entity<InputState>,
    pub(super) dump_query: Entity<InputState>,
    show_all: bool,
    threads_open: bool,
    editing: Option<(usize, Entity<InputState>)>,
    tab: DebugTab,
    console_scroll: ScrollHandle,
    console_len: usize,
    focus: FocusHandle,
    pub(super) memory_filter: Entity<InputState>,
    pub(super) snapshot_filter: Entity<InputState>,
    pub(super) memory_scroll: UniformListScrollHandle,
    pub(super) memory_focus: FocusHandle,
    pub(super) dump_scroll: ScrollHandle,
    pub(super) dump_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl DebugPanel {
    /// Looks the logger classes of the console line under the pointer up, once while it stays there.
    fn hover_classes(&mut self, text: String, cx: &mut Context<Self>) {
        if self.classes.0 == text {
            return;
        }
        let found = crate::exec::loggerlinks::find(&text, &crate::exec::links::find_links(&text));
        self.classes = (text.clone(), Vec::new());
        if found.is_empty() {
            return;
        }
        let known = crate::exec::loggerlinks::known(found, &self.debugger.read(cx).backend, cx);
        cx.spawn(async move |this, cx| {
            let known = known.await;
            this.update(cx, |this, cx| {
                if this.classes.0 == text && !known.is_empty() {
                    this.classes.1 = known;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn new(
        workspace: WeakEntity<Workspace>,
        debugger: Entity<Debugger>,
        breakpoints: Entity<Breakpoints>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        debugger.update(cx, |d, _| d.attach(workspace.clone()));
        let eval = cx.new(|cx| ExprField::new("Evaluate expression", false, true, debugger.clone(), window, cx));
        let console_eval = cx.new(|cx| {
            ExprField::new("Evaluate an expression, Enter to run", true, false, debugger.clone(), window, cx)
        });
        let memory_field =
            cx.new(|cx| InputState::new(window, cx).placeholder("Address or expression, such as 0x7ffd5a10 or bytes"));
        let goroutine_query = cx.new(|cx| InputState::new(window, cx).placeholder("Filter goroutines"));
        let dump_query =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::app::locale::text("Filter threads")));
        let memory_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter classes"));
        let snapshot_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter snapshot classes"));
        let subscriptions = vec![
            cx.subscribe(&snapshot_filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&memory_filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&dump_query, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.debugger.update(cx, |d, cx| d.set_dump_filter(text, cx));
                }
            }),
            cx.subscribe(&goroutine_query, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.debugger.update(cx, |d, cx| {
                        let user_only = d.goroutine_filter().1;
                        d.set_goroutine_filter(text, user_only, cx)
                    });
                }
            }),
            // The workspace decides which debug actions exist from the debugger's state.
            cx.observe(&debugger, |this, _, cx| {
                let workspace = this.workspace.clone();
                cx.spawn(async move |_, cx| {
                    workspace.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
                cx.notify()
            }),
            cx.observe(&breakpoints, |_, _, cx| cx.notify()),
            cx.subscribe(&eval, |this, _, event: &ExprEvent, cx| match event {
                ExprEvent::Submit(text) => this.debugger.update(cx, |d, cx| d.evaluate_tree(text.clone(), cx)),
                ExprEvent::Watch(text) => this.debugger.update(cx, |d, cx| d.add_watch(text.clone(), cx)),
            }),
            cx.subscribe(&console_eval, |this, _, event: &ExprEvent, cx| {
                if let ExprEvent::Submit(text) = event {
                    this.debugger.update(cx, |d, cx| d.evaluate(text.clone(), cx));
                }
            }),
            cx.subscribe(&memory_field, |this, input, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let text = input.read(cx).value().to_string();
                    this.debugger.update(cx, |d, cx| d.show_memory_at(text, cx));
                }
            }),
        ];
        let focus = cx.focus_handle();
        debugger.update(cx, |d, _| d.panel_focus = Some(focus.clone()));
        Self {
            focus,
            workspace,
            debugger,
            breakpoints,
            eval,
            console_eval,
            memory_field,
            classes: Default::default(),
            goroutine_query,
            dump_query,
            show_all: false,
            threads_open: false,
            editing: None,
            tab: DebugTab::Threads,
            console_scroll: ScrollHandle::new(),
            console_len: 0,
            memory_filter,
            snapshot_filter,
            memory_scroll: UniformListScrollHandle::new(),
            memory_focus: cx.focus_handle(),
            dump_scroll: ScrollHandle::new(),
            dump_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn tool(
        &self,
        id: &'static str,
        icon: &'static str,
        tip: impl Into<SharedString>,
        on: bool,
        pressed: bool,
        tint: Option<Hsla>,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Debugger, &mut Context<Debugger>) + 'static,
    ) -> impl IntoElement {
        let p = *theme::palette(cx);
        let debugger = self.debugger.clone();
        div().debug_selector(move || id.into()).child(
            div()
                .id(id)
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .when(pressed, |d| d.bg(p.selected))
                .when(on, |d| {
                    d.cursor_pointer()
                        .hover(|d| d.bg(p.toolbar_hover))
                        .on_click(cx.listener(move |_, _, _, cx| debugger.update(cx, |d, cx| f(d, cx))))
                })
                .when(!on, |d| d.opacity(0.4))
                .tooltip(theme::tooltip(tip))
                .child(icons::icon_tinted(icon, px(16.), tint, cx)),
        )
    }

    /// The Goroutines tab's list: a filter field, Show user code only, and a row per goroutine (id, status, user
    /// frame, labels); a click shows that goroutine's frames.
    fn goroutines_pane(&self, selected: Option<i64>, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let d = self.debugger.read(cx);
        let rows = d.goroutine_rows();
        let (total, user_only) = (d.goroutines().len(), d.goroutine_filter().1);
        let debugger = self.debugger.clone();
        let user_box = Checkbox::new("dbg-goroutines-user").label("Show user code only").checked(user_only).on_click(
            move |_, _, cx| {
                debugger.update(cx, |d, cx| {
                    let query = d.goroutine_filter().0.to_owned();
                    d.set_goroutine_filter(query, !user_only, cx)
                })
            },
        );
        let icon = |status: &str| match status {
            "running" => "thread-running",
            "waiting" => "thread-suspended",
            s if goroutines::is_wait_reason(s) => "thread-suspended",
            _ => "thread-breakpoint",
        };
        let shown = rows.len();
        let list = rows.into_iter().map(|(g, status)| {
            let (debugger, id) = (self.debugger.clone(), g.id);
            div()
                .debug_selector(move || format!("dbg-goroutine-{id}"))
                .id(("dbg-goroutine", id as usize))
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .when(Some(id) == selected, |d| d.bg(theme.list_active))
                .hover(|s| s.bg(theme.list_hover))
                .child(icons::icon(icon(&status), px(16.), cx))
                .child(div().whitespace_nowrap().child(format!("Goroutine {id}")))
                .child(div().whitespace_nowrap().text_color(theme.muted_foreground).child(status))
                .child(div().flex_1().min_w_0().truncate().child(g.function))
                .when(!g.label.is_empty(), |d| {
                    d.child(div().whitespace_nowrap().text_color(theme.muted_foreground).child(g.label))
                })
                .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.select_thread(id, cx)))
        });
        let count =
            if shown == total { format!("{total} goroutines") } else { format!("{shown} of {total} goroutines") };
        self.pane("Goroutines", cx)
            .child(
                div()
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .debug_selector(|| "dbg-goroutines-filter".into())
                            .child(Input::new(&self.goroutine_query).small()),
                    )
                    .child(div().debug_selector(|| "dbg-goroutines-user".into()).child(user_box)),
            )
            .child(div().px_2().text_sm().text_color(theme.muted_foreground).child(count))
            .child(div().id("dbg-goroutines").flex_1().overflow_y_scroll().children(list))
    }

    pub(super) fn pane(&self, title: &'static str, cx: &Context<Self>) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(div().px_2().text_color(cx.theme().muted_foreground).text_sm().child(title))
    }

    /// The Memory tab: the address field, Previous/Next, and the page as address, hex and text columns.
    fn memory_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let d = self.debugger.read(cx);
        let view = &d.memory;
        let shown = view.address.is_some();
        let (prev, next) = (self.debugger.clone(), self.debugger.clone());
        let place = view.address.as_ref().map(|a| {
            let at = match view.offset {
                0 => a.clone(),
                o => format!("{a} {} {}", if o < 0 { "-" } else { "+" }, o.unsigned_abs()),
            };
            if view.label.is_empty() || view.label == *a { at } else { format!("{} at {at}", view.label) }
        });
        let rows = view.block.as_ref().map(crate::debugger::memview::rows).unwrap_or_default();
        let lines = rows.into_iter().enumerate().map(|(i, (address, hex, text))| {
            div()
                .debug_selector(move || format!("dbg-mem-row-{i}"))
                .px_2()
                .flex()
                .flex_row()
                .gap_4()
                .whitespace_nowrap()
                .child(div().text_color(theme.muted_foreground).child(address))
                .child(div().debug_selector(move || format!("dbg-mem-hex-{i}")).child(hex))
                .child(div().debug_selector(move || format!("dbg-mem-text-{i}")).child(text))
        });
        let hint = (!shown && view.error.is_none()).then(|| {
            div()
                .debug_selector(|| "dbg-mem-hint".into())
                .px_2()
                .text_color(theme.muted_foreground)
                .child("Type an address or an expression, or right-click a variable and choose Show in Memory View")
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .debug_selector(|| "dbg-mem-field".into())
                            .child(Input::new(&self.memory_field).small()),
                    )
                    .child(
                        div().debug_selector(|| "dbg-mem-prev".into()).child(
                            Button::new("dbg-mem-prev")
                                .ghost()
                                .small()
                                .label("Previous")
                                .disabled(!shown)
                                .on_click(move |_, _, cx| prev.update(cx, |d, cx| d.memory_page(-1, cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "dbg-mem-next".into()).child(
                            Button::new("dbg-mem-next")
                                .ghost()
                                .small()
                                .label("Next")
                                .disabled(!shown)
                                .on_click(move |_, _, cx| next.update(cx, |d, cx| d.memory_page(1, cx))),
                        ),
                    ),
            )
            .children(place.map(|p| {
                div().debug_selector(|| "dbg-mem-place".into()).px_2().text_color(theme.muted_foreground).child(p)
            }))
            .children(
                view.error
                    .clone()
                    .map(|e| div().debug_selector(|| "dbg-mem-error".into()).px_2().text_color(theme.danger).child(e)),
            )
            .children(hint)
            .child(
                div()
                    .id("dbg-mem")
                    .flex_1()
                    .overflow_y_scroll()
                    .font_family(theme.mono_font_family.clone())
                    .children(lines),
            )
            .into_any_element()
    }

    /// The Disassembly tab: the instructions around the selected frame's pc, the pc's row marked.
    fn disassembly_body(&self, stepping: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let d = self.debugger.read(cx);
        let stopped = d.is_stopped();
        let view = &d.disassembly;
        let pc_row = view.pc_row();
        let mut symbol: Option<&str> = None;
        let mut lines: Vec<AnyElement> = Vec::new();
        for (i, ins) in view.rows.iter().enumerate() {
            if let Some(s) = ins.symbol.as_deref().filter(|s| Some(*s) != symbol) {
                symbol = Some(s);
                lines.push(
                    div().px_2().pt_1().text_color(theme.muted_foreground).child(format!("{s}:")).into_any_element(),
                );
            }
            let at_pc = pc_row == Some(i);
            lines.push(
                div()
                    .debug_selector(move || format!("dbg-asm-row-{i}"))
                    .px_2()
                    .flex()
                    .flex_row()
                    .gap_4()
                    .whitespace_nowrap()
                    .when(at_pc, |d| d.bg(theme.list_active))
                    .child(
                        div()
                            .w(px(12.))
                            .text_color(theme.primary)
                            .when(at_pc, |d| d.debug_selector(|| "dbg-asm-pc".into()))
                            .child(if at_pc { "\u{25b6}" } else { "" }),
                    )
                    .child(div().text_color(theme.muted_foreground).child(ins.address.clone()))
                    .children(ins.bytes.clone().map(|b| div().text_color(theme.muted_foreground).child(b)))
                    .child(div().child(ins.instruction.clone()))
                    .into_any_element(),
            );
        }
        let (over, into) = (self.debugger.clone(), self.debugger.clone());
        let on = stopped && stepping;
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "dbg-asm-over".into()).child(
                            Button::new("dbg-asm-over")
                                .ghost()
                                .small()
                                .label("Step Over Instruction")
                                .disabled(!on)
                                .on_click(move |_, _, cx| {
                                    over.update(cx, |d, cx| d.step_instruction(StepKind::Over, cx))
                                }),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "dbg-asm-into".into()).child(
                            Button::new("dbg-asm-into")
                                .ghost()
                                .small()
                                .label("Step Into Instruction")
                                .disabled(!on)
                                .on_click(move |_, _, cx| {
                                    into.update(cx, |d, cx| d.step_instruction(StepKind::Into, cx))
                                }),
                        ),
                    ),
            )
            .children(view.error.clone().map(|e| div().px_2().text_color(theme.danger).child(e)))
            .when(!stopped, |d| {
                d.child(
                    div().px_2().text_color(theme.muted_foreground).child("Pause the program to see its instructions"),
                )
            })
            .child(
                div()
                    .id("dbg-asm")
                    .flex_1()
                    .overflow_y_scroll()
                    .font_family(theme.mono_font_family.clone())
                    .children(lines),
            )
            .into_any_element()
    }
}

fn short(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

impl Render for DebugPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (live, stopped, sessions, active, message, missing) = {
            let d = self.debugger.read(cx);
            (
                d.is_live(),
                d.is_stopped(),
                d.session_tabs(),
                d.active(),
                d.message().map(str::to_owned),
                d.missing().cloned(),
            )
        };
        let running = live && !stopped;
        let (can_rerun, can_stop, stopping) = {
            let d = self.debugger.read(cx);
            (d.can_rerun(), d.can_stop(cx), !live && d.stopping_process(cx).is_some())
        };
        let movable = self.debugger.read(cx).can_move();
        let (frames, frame_index, threads, selected_thread, variables, watches, console, finished_name) = {
            let d = self.debugger.read(cx);
            let finished = d.finished().map(|f| format!("{} finished", f.name));
            (
                d.frame_list(),
                d.frame_index(),
                d.thread_states(),
                d.selected_thread(),
                d.current_rows(),
                d.watch_rows(),
                d.console(),
                finished,
            )
        };
        if console.len() != self.console_len {
            self.console_len = console.len();
            self.console_scroll.scroll_to_bottom();
        }
        let status = match (live, stopped) {
            (false, _) if self.debugger.read(cx).is_starting() => {
                crate::app::locale::text("Starting\u{2026}").to_string()
            }
            (false, _) if stopping => crate::app::locale::text("Stopping\u{2026}").to_string(),
            (false, _) => {
                finished_name.unwrap_or_else(|| "No debug session. Press Debug in the title bar (shift-F9).".into())
            }
            (true, true) => self.debugger.read(cx).reason().unwrap_or_default(),
            (true, false) => "Running".into(),
        };
        if let Some(tab) = self.debugger.update(cx, |d, _| d.tab_request.take()) {
            self.tab = tab;
        }
        let (has_heap, has_dump) = {
            let d = self.debugger.read(cx);
            (live && d.has_heap(), d.dump().is_some())
        };
        let has_snapshot = self.debugger.read(cx).snapshots.visible();
        let has_streams = self.debugger.read(cx).streams.visible;
        if (self.tab == DebugTab::Heap && !has_heap)
            || (self.tab == DebugTab::Dump && !has_dump)
            || (self.tab == DebugTab::Snapshot && !has_snapshot)
            || (self.tab == DebugTab::Streams && !has_streams)
        {
            self.tab = DebugTab::Threads;
        }
        let heap_on = self.tab == DebugTab::Heap;
        if self.debugger.read(cx).heap().visible != heap_on {
            self.debugger.update(cx, |d, cx| d.set_heap_visible(heap_on, cx));
        }
        let go = self.debugger.read(cx).is_go();
        if self.tab == DebugTab::Goroutines {
            if go {
                self.debugger.update(cx, |d, cx| d.fetch_waits(cx));
            } else {
                self.tab = DebugTab::Threads;
            }
        }
        let kotlin = self.debugger.read(cx).is_kotlin();
        if self.tab == DebugTab::Coroutines && !kotlin {
            self.tab = DebugTab::Threads;
        }
        let p = *theme::palette(cx);
        let muted = self.breakpoints.read(cx).is_muted();
        let sep = || div().w(px(1.)).h(px(16.)).mx_1().bg(p.border_popup);
        let breakpoints = self.breakpoints.clone();
        let tab = |id: &'static str, label: &'static str, which: DebugTab| {
            div().debug_selector(move || id.into()).child(
                div()
                    .id(id)
                    .px_2()
                    .py_0p5()
                    .cursor_pointer()
                    .rounded(px(4.))
                    .when(self.tab == which, |d| d.bg(p.tab_selected))
                    .when(self.tab != which, |d| d.hover(|d| d.bg(p.tab_hover)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = which;
                        this.debugger.update(cx, |d, cx| d.tab_shown(which, cx));
                        cx.notify();
                    })),
            )
        };
        let caps = self.debugger.read(cx).caps();
        let tabs = [
            Some(tab("dbg-tab-threads", "Threads & Variables", DebugTab::Threads)),
            go.then(|| tab("dbg-tab-goroutines", "Goroutines", DebugTab::Goroutines)),
            kotlin.then(|| tab("dbg-tab-coroutines", "Coroutines", DebugTab::Coroutines)),
            Some(tab("dbg-tab-console", "Console", DebugTab::Console)),
            (caps.read_memory || self.tab == DebugTab::Memory)
                .then(|| tab("dbg-tab-memory", "Memory", DebugTab::Memory)),
            (caps.disassemble || self.tab == DebugTab::Disassembly)
                .then(|| tab("dbg-tab-disassembly", "Disassembly", DebugTab::Disassembly)),
            (self.tab == DebugTab::Breakpoints).then(|| tab("dbg-tab-bps", "Breakpoints", DebugTab::Breakpoints)),
            has_heap.then(|| tab("dbg-tab-heap", "Heap", DebugTab::Heap)),
            has_dump.then(|| tab("dbg-tab-dump", "Thread Dump", DebugTab::Dump)),
            has_snapshot.then(|| tab("dbg-tab-snapshot", "Heap Snapshots", DebugTab::Snapshot)),
            has_streams.then(|| tab("dbg-tab-stream", "Stream Trace", DebugTab::Streams)),
        ];
        let menu = self.debugger.read(cx).menu.clone().map(|(at, which)| {
            let d = self.debugger.read(cx);
            let has_path =
                matches!(which, DbgMenu::Frame(i) if d.frame_list().get(i).is_some_and(|f| f.path.is_some()));
            let mut caps = d.caps();
            if let DbgMenu::Variable(path) = &which {
                caps.set_value &= d.variable_edit(path).is_some();
            }
            let mut rows = menu_rows(&which, stopped, has_path, &caps);
            if let DbgMenu::Variable(path) = &which {
                if d.type_source_of(path).is_some() {
                    rows.extend([Row::Sep, Row::item(TYPE_SOURCE, "Jump to Type Source")]);
                }
                if stopped && d.menu_expression(&which).is_some() {
                    rows.extend([
                        Row::Sep,
                        Row::item(EVALUATE, "Evaluate Expression\u{2026}"),
                        Row::item(ADD_WATCH, "Add to Watches"),
                        Row::item(ADD_INLINE, "Add as Inline Watch").when(d.location().is_some()),
                    ]);
                }
            }
            if let DbgMenu::Watch(at) = &which {
                let last = d.saved.watches.len().saturating_sub(1);
                rows = rows
                    .into_iter()
                    .map(|r| match &r {
                        Row::Item { id, .. } if *id == WATCH_UP => r.when(*at > 0),
                        Row::Item { id, .. } if *id == WATCH_DOWN => r.when(*at < last),
                        _ => r,
                    })
                    .collect();
            }
            if d.table_expression(&which).is_some() {
                rows.splice(0..0, [Row::item(VIEW_TABLE, "View as Table"), Row::Sep]);
            }
            rows.extend(d.mark_rows(&which).into_iter().flatten());
            if let DbgMenu::Variable(path) = &which
                && let Some(pinned) = d.is_pinned(path)
            {
                rows.extend([Row::Sep, Row::item(PIN, if pinned { "Unpin" } else { "Pin to Top" })]);
            }
            if matches!(which, DbgMenu::More | DbgMenu::Frame(_)) && caps.stream_trace {
                rows.push(Row::item(TRACE_CHAIN, "Trace Current Stream Chain…").when(d.can_trace()));
            }
            if matches!(which, DbgMenu::More)
                && d.active.is_some_and(|id| d.backend.host.debugger.supports_jvm_controls(id))
            {
                rows.push(Row::item(PICK_THREAD, "Freeze or Thaw Thread…"));
            }
            if matches!(which, DbgMenu::More)
                && let Some(raw) = d.rust_raw_view(cx)
            {
                rows.extend([Row::Sep, Row::item(RAW_VIEW, "Show Raw Rust Values").active(raw)]);
            }
            let dotnet = matches!(which, DbgMenu::More).then(|| d.dotnet_session()).flatten();
            if dotnet.is_some() {
                rows.extend([
                    Row::Sep,
                    Row::item(DOTNET_COUNTERS, "Show .NET Counters"),
                    Row::item(DOTNET_HEAP, "Capture .NET Heap Snapshot"),
                ]);
            }
            let workspace = d.workspace.clone();
            let (pick, close) = (self.debugger.clone(), self.debugger.clone());
            ctxpop::menu(
                "dbg-menu",
                at,
                &rows,
                move |id| {
                    let (debugger, workspace, dotnet) = (pick.clone(), workspace.clone(), dotnet.clone());
                    Box::new(move |_, window, cx| {
                        if let Some((session, name)) =
                            dotnet.as_ref().filter(|_| matches!(id, DOTNET_COUNTERS | DOTNET_HEAP))
                        {
                            debugger.update(cx, |d, cx| d.close_menu(cx));
                            let target = ide_profiler::dotnet_diag::DotnetTarget::Debug { session: *session };
                            let show = |w: &mut Workspace, cx: &mut Context<Workspace>| match id {
                                DOTNET_COUNTERS => crate::lang::dotnet::dotnetdiag::show_counters(w, target, name, cx),
                                _ => crate::lang::dotnet::dotnetdiag::capture_heap(w, target, name, window, cx),
                            };
                            workspace.as_ref().map(|w| w.update(cx, show));
                        } else if id == EVALUATE {
                            let menu = debugger.update(cx, |d, _| d.menu.take());
                            let seed = menu.and_then(|(_, m)| debugger.read(cx).menu_expression(&m));
                            open_evaluate(debugger.clone(), seed, window, cx);
                        } else if id == EDIT_INLINE {
                            let menu = debugger.update(cx, |d, _| d.menu.take());
                            inline::edit(&debugger, menu.map(|(_, m)| m), window, cx);
                        } else {
                            debugger.update(cx, |d, cx| d.menu_pick(id, cx));
                        }
                    })
                },
                move |_, cx| close.update(cx, |d, cx| d.close_menu(cx)),
                cx,
            )
            .into_any_element()
        });
        let about = {
            let d = self.debugger.read(cx);
            let of = |s: &Session| Some((s.id.0.to_string(), s.config.clone()?, s.exit.is_none()));
            d.current().and_then(of).map(|run| (run, d.backend.clone()))
        };
        let plugin_tools = about.map(|((id, config, live), backend)| {
            crate::plugins::ui::run_toolbar(id, &config, live, true, &backend, cx)
        });
        let plugin_tools = plugin_tools.unwrap_or_default();
        // Wraps in a narrow window: the sessions and their processes have no other place.
        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_0p5()
            .px_2()
            .py_0p5()
            .border_b_1()
            .border_color(theme.border)
            .child(self.tool(
                "dbg-rerun",
                "restart-debug",
                tip("Rerun", &RerunDebug, cx),
                can_rerun,
                false,
                None,
                cx,
                |d, cx| d.rerun(cx),
            ))
            .when(self.debugger.read(cx).current().is_some_and(|s| s.flutter_ready), |d| {
                d.child(self.tool("dbg-flutter-reload", "refresh", "Hot Reload", true, false, None, cx, |d, cx| {
                    d.flutter_restart(false, false, cx)
                }))
                .child(self.tool(
                    "dbg-flutter-restart",
                    "rerun",
                    "Hot Restart",
                    true,
                    false,
                    None,
                    cx,
                    |d, cx| d.flutter_restart(true, false, cx),
                ))
            })
            .child(self.tool(
                "dbg-stop",
                "stop",
                tip(if stopping { "Kill process" } else { "Stop" }, &StopDebug, cx),
                can_stop,
                false,
                Some(p.danger),
                cx,
                |d, cx| d.stop(cx),
            ))
            .child(sep())
            .child(self.tool("dbg-resume", "resume", tip("Resume", &Resume, cx), movable, false, None, cx, |d, cx| {
                d.resume(cx)
            }))
            .child(self.tool("dbg-pause", "pause", "Pause", running, false, None, cx, |d, cx| d.pause(cx)))
            .child(self.tool(
                "dbg-over",
                "step-over",
                tip("Step Over", &StepOver, cx),
                movable,
                false,
                None,
                cx,
                |d, cx| d.step(StepKind::Over, cx),
            ))
            .child(self.tool(
                "dbg-into",
                "step-into",
                tip("Step Into", &StepInto, cx),
                movable,
                false,
                None,
                cx,
                |d, cx| d.step(StepKind::Into, cx),
            ))
            .child(self.tool(
                "dbg-out",
                "step-out",
                tip("Step Out", &StepOut, cx),
                movable,
                false,
                None,
                cx,
                |d, cx| d.step(StepKind::Out, cx),
            ))
            .child(sep())
            .child(self.tool(
                "dbg-view-bps",
                "view-breakpoints",
                tip("View Breakpoints", &ViewBreakpoints, cx),
                true,
                self.tab == DebugTab::Breakpoints,
                None,
                cx,
                |d, cx| d.show_tab(DebugTab::Breakpoints, cx),
            ))
            .child(self.tool(
                "dbg-mute",
                "mute-breakpoint",
                if muted { "Unmute Breakpoints" } else { "Mute Breakpoints" },
                true,
                muted,
                None,
                cx,
                move |_, cx| breakpoints.update(cx, |b, cx| b.set_muted(!b.is_muted(), cx)),
            ))
            .child(self.tool(
                "dbg-to",
                "run-to-cursor",
                tip("Run to Cursor", &RunToCursor, cx),
                stopped,
                false,
                None,
                cx,
                |d, cx| d.run_to_cursor(cx),
            ))
            .child(self.tool(
                "dbg-point",
                "show-execution-point",
                tip("Show Execution Point", &ShowExecutionPoint, cx),
                stopped,
                false,
                None,
                cx,
                |d, cx| d.show_execution_point(cx),
            ))
            .children(plugin_tools)
            .child(
                div().debug_selector(|| "dbg-more".into()).child(
                    div()
                        .id("dbg-more")
                        .size(px(22.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|d| d.bg(p.toolbar_hover))
                        .tooltip(theme::tooltip("More".to_owned()))
                        .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                            let at = e.position() + point(px(0.), px(12.));
                            this.debugger.update(cx, |d, cx| d.open_menu(at, DbgMenu::More, cx));
                        }))
                        .child(icons::icon_tinted("more", px(16.), None, cx)),
                ),
            )
            .child(sep())
            .children(tabs.into_iter().flatten())
            .children(sessions.into_iter().flat_map(|session| {
                let (id, owner, name) = (session.id, session.owner, session.name.clone());
                let child = session.children.iter().find(|c| active == Some(c.0)).map(|c| c.1.clone());
                let shown = active == Some(id) || child.is_some();
                let processes = (shown && !session.children.is_empty()).then(|| {
                    let label = child.unwrap_or_else(|| crate::app::locale::text("Processes").to_string());
                    let debugger = self.debugger.clone();
                    div()
                        .id(("dbg-processes", id.0 as usize))
                        .debug_selector(|| "dbg-processes".into())
                        .flex_none()
                        .h(px(22.))
                        .px(px(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .rounded(theme::metrics::control_radius())
                        .cursor_pointer()
                        .hover(|d| d.bg(p.toolbar_hover))
                        .tooltip(theme::tooltip("Processes".to_owned()))
                        .child(label)
                        .child(icons::icon("chevron-down", px(12.), cx))
                        .on_click(move |e: &ClickEvent, _, cx| {
                            let at = e.position() + point(px(0.), px(12.));
                            debugger.update(cx, |d, cx| d.open_menu(at, DbgMenu::Processes(session.clone()), cx));
                        })
                        .into_any_element()
                });
                let icon = self.debugger.read(cx).session_icon(id);
                let (select, close) = (self.debugger.clone(), self.debugger.clone());
                let tab = div()
                    .id(("dbg-session", id.0 as usize))
                    .debug_selector(move || format!("dbg-session-{}", id.0))
                    .flex_none()
                    .h(px(22.))
                    .px(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .rounded(theme::metrics::TAB_RADIUS)
                    .cursor_pointer()
                    .when(shown, |d| d.bg(p.tab_selected))
                    .when(!shown, |d| d.hover(|d| d.bg(p.tab_hover)))
                    .child(icons::icon(icon, px(14.), cx))
                    .child(name)
                    .child(
                        div()
                            .id(("dbg-session-close", id.0 as usize))
                            .debug_selector(move || format!("dbg-session-close-{}", id.0))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme::metrics::control_radius())
                            .hover(|d| d.bg(p.toolbar_hover))
                            .child(icons::icon("close", px(12.), cx))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                close.update(cx, |d, cx| d.close_session(owner, cx))
                            }),
                    )
                    .on_click(move |_, _, cx| select.update(cx, |d, cx| d.select_session(id, cx)))
                    .into_any_element();
                [Some(tab), processes].into_iter().flatten()
            }))
            .child(div().flex_1().truncate().pl_2().text_sm().text_color(theme.muted_foreground).child(status));
        let notice = message.map(|m| {
            div().id("dbg-message").px_2().max_h(px(64.)).overflow_y_scroll().text_color(theme.danger).child(m)
        });
        let missing_banner = missing.map(|m| {
            let debugger = self.debugger.clone();
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_2()
                .bg(theme.warning.opacity(0.2))
                .child(div().child(format!("{}. {}", m.title, m.note)))
                .when(m.can_install, |d| {
                    d.child(
                        Button::new("dbg-install")
                            .small()
                            .primary()
                            .label(if m.installing {
                                "Installing\u{2026}"
                            } else if m.retry.is_some() {
                                "Install and Debug"
                            } else {
                                "Install"
                            })
                            .disabled(m.installing)
                            .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.install_missing(cx))),
                    )
                })
                .children(m.progress.map(|p| div().text_color(theme.muted_foreground).child(p)))
                .children(m.error.map(|e| div().text_color(theme.danger).child(e)))
        });

        let frozen =
            active.map(|id| self.debugger.read(cx).backend.host.debugger.jvm_frozen_threads(id)).unwrap_or_default();
        let thread_label =
            |id: i64, name: &str| if frozen.contains(&id) { format!("{name} · Frozen") } else { name.to_owned() };
        let thread_name = threads.iter().find(|t| Some(t.0) == selected_thread).map(|t| thread_label(t.0, &t.1));
        let thread_icon = |state: ThreadState| match state {
            ThreadState::Running => "thread-running",
            ThreadState::Suspended => "thread-suspended",
            ThreadState::AtBreakpoint => "thread-breakpoint",
        };
        let thread_rows = self.threads_open.then(|| {
            threads.iter().map(|(id, name, state)| {
                let (debugger, id) = (self.debugger.clone(), *id);
                div()
                    .id(("dbg-thread", id as usize))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .when(Some(id) == selected_thread, |d| d.bg(theme.list_active))
                    .hover(|s| s.bg(theme.list_hover))
                    .child(icons::icon(thread_icon(*state), px(16.), cx))
                    .child(div().truncate().child(thread_label(id, name)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.threads_open = false;
                        debugger.update(cx, |d, cx| d.select_thread(id, cx));
                    }))
            })
        });
        let thread_header = (!threads.is_empty()).then(|| {
            let state = threads.iter().find(|t| Some(t.0) == selected_thread).map(|t| t.2);
            div()
                .id("dbg-thread-select")
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .children(state.map(|s| icons::icon(thread_icon(s), px(16.), cx)))
                .child(div().flex_1().truncate().child(thread_name.unwrap_or_default()))
                .child(icons::icon("chevron-down", px(16.), cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.threads_open = !this.threads_open;
                    cx.notify();
                }))
        });
        let items = dbgdata::group(&frames, frame_index, self.show_all);
        let frame_rows = items.into_iter().enumerate().map(|(n, item)| match item {
            dbgdata::Item::Hidden(count) => div()
                .id(("dbg-hidden", n))
                .px_2()
                .cursor_pointer()
                .text_color(theme.muted_foreground)
                .child(format!("{count} library frames hidden"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_all = true;
                    cx.notify();
                })),
            dbgdata::Item::Frame(i) => {
                let debugger = self.debugger.clone();
                let f = &frames[i];
                let place = f.path.as_deref().map(|p| format!(", {}", short(p))).unwrap_or_default();
                let line = if f.path.is_some() { format!(":{}", f.line + 1) } else { String::new() };
                div()
                    .id(("dbg-frame", i))
                    .px_2()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .cursor_pointer()
                    .when(f.library, |d| d.opacity(0.55))
                    .when(i == frame_index, |d| d.bg(theme.list_active))
                    .hover(|s| s.bg(theme.list_hover))
                    .child(div().flex_none().child(format!("{}{line}", f.name)))
                    .child(div().truncate().text_color(theme.muted_foreground).child(place))
                    .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.select_frame(i, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            let at = e.position;
                            this.debugger.update(cx, |d, cx| d.open_menu(at, DbgMenu::Frame(i), cx));
                        }),
                    )
            }
        });
        let copy_debugger = self.debugger.clone();
        let frames_pane = self
            .pane("Frames", cx)
            .child(
                div().flex().flex_row().items_center().child(div().flex_1().children(thread_header)).child(
                    div().debug_selector(|| "dbg-copy-stack".into()).child(
                        Button::new("dbg-copy-stack")
                            .ghost()
                            .small()
                            .label("Copy Stack")
                            .on_click(move |_, _, cx| copy_debugger.update(cx, |d, cx| d.copy_stack(cx))),
                    ),
                ),
            )
            .children(thread_rows.into_iter().flatten())
            .child(div().id("dbg-frames").flex_1().overflow_y_scroll().children(frame_rows));

        let selected_var = self.debugger.read(cx).selected_var().map(<[usize]>::to_vec);
        let var_rows = variables.into_iter().enumerate().map(|(i, row)| {
            let debugger = self.debugger.clone();
            let VarRow { path, depth, name, value, mark, type_name, expandable, open, pinned, table } = row;
            let selected = selected_var.as_ref() == Some(&path);
            div()
                .id(("dbg-var", i))
                .debug_selector(move || format!("dbg-var-{i}"))
                .when(selected, |d| d.bg(theme.list_active))
                .pl(px(8. + 12. * depth as f32))
                .flex()
                .flex_row()
                .gap_2()
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .child(div().w(px(10.)).child(if !expandable {
                    ""
                } else if open {
                    "\u{25be}"
                } else {
                    "\u{25b8}"
                }))
                .when(pinned, |d| {
                    d.child(div().debug_selector(move || format!("dbg-var-pin-{i}")).flex_none().child(icons::icon(
                        "pin",
                        px(14.),
                        cx,
                    )))
                })
                .child(div().child(name))
                .children(mark.map(|mark| {
                    div()
                        .debug_selector(move || format!("dbg-var-mark-{i}"))
                        .flex_none()
                        .max_w(relative(0.4))
                        .truncate()
                        .text_color(p.accent)
                        .child(format!("[{mark}]"))
                }))
                .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(value))
                .when(table, |d| {
                    let (debugger, path) = (debugger.clone(), path.clone());
                    d.child(
                        div()
                            .id(("dbg-var-table", i))
                            .debug_selector(move || format!("dbg-var-table-{i}"))
                            .flex_none()
                            .text_color(p.accent)
                            .hover(|s| s.underline())
                            .child(crate::app::locale::text("View as Table"))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                debugger.update(cx, |d, cx| d.view_as_table(&DbgMenu::Variable(path.clone()), cx))
                            }),
                    )
                })
                .children(type_name.map(|t| {
                    div()
                        .debug_selector(move || format!("dbg-var-type-{i}"))
                        .flex_none()
                        .max_w(relative(0.4))
                        .pr_2()
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(t)
                }))
                .on_mouse_down(MouseButton::Right, {
                    let (debugger, path) = (debugger.clone(), path.clone());
                    move |e: &MouseDownEvent, _, cx| {
                        let (at, menu) = (e.position, DbgMenu::Variable(path.clone()));
                        debugger.update(cx, |d, cx| d.open_menu(at, menu, cx))
                    }
                })
                .on_click(move |_, _, cx| {
                    debugger.update(cx, |d, cx| {
                        d.select_var(path.clone(), cx);
                        d.toggle_node(path.clone(), cx)
                    })
                })
        });
        let eval_rows = self.debugger.read(cx).eval_rows().into_iter().enumerate().map(
            |(i, (path, depth, name, value, expandable, open))| {
                let debugger = self.debugger.clone();
                div()
                    .id(("dbg-eval", i))
                    .debug_selector(move || format!("dbg-eval-{i}"))
                    .pl(px(8. + 12. * depth as f32))
                    .flex()
                    .flex_row()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .child(div().w(px(10.)).child(if !expandable {
                        ""
                    } else if open {
                        "\u{25be}"
                    } else {
                        "\u{25b8}"
                    }))
                    .child(div().child(name))
                    .child(div().flex_1().min_w_0().text_color(theme.muted_foreground).child(value))
                    .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.toggle_eval(path.clone(), cx)))
            },
        );
        let editing = self.editing.clone();
        let selected_watch = self.debugger.read(cx).selected_watch;
        let watch_rows = watches.into_iter().enumerate().map(|(i, (name, value))| {
            let (debugger, edit_debugger) = (self.debugger.clone(), self.debugger.clone());
            let field = editing.as_ref().filter(|(at, _)| *at == i).map(|(_, input)| input.clone());
            let label = match field {
                Some(input) => div().flex_1().child(Input::new(&input)).into_any_element(),
                None => div()
                    .id(("dbg-watch-name", i))
                    .child(name.clone())
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if event.click_count() < 2 {
                            return;
                        }
                        let text = name.clone();
                        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
                        let edit_debugger = edit_debugger.clone();
                        cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _, cx| {
                            if let InputEvent::PressEnter { .. } = event {
                                let text = input.read(cx).value().to_string();
                                edit_debugger.update(cx, |d, cx| d.edit_watch(i, text, cx));
                                this.editing = None;
                                cx.notify();
                            }
                        })
                        .detach();
                        input.update(cx, |s, cx| s.focus(window, cx));
                        this.editing = Some((i, input));
                        cx.notify();
                    }))
                    .into_any_element(),
            };
            let (menu_debugger, select_debugger) = (self.debugger.clone(), self.debugger.clone());
            div()
                .id(("dbg-watch", i))
                .debug_selector(move || format!("dbg-watch-{i}"))
                .when(selected_watch == Some(i), |d| d.bg(theme.list_active))
                .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, _, cx| {
                    let at = e.position;
                    menu_debugger.update(cx, |d, cx| {
                        d.select_watch(i, cx);
                        d.open_menu(at, DbgMenu::Watch(i), cx)
                    })
                })
                .on_click(move |_, _, cx| select_debugger.update(cx, |d, cx| d.select_watch(i, cx)))
                .px_2()
                .flex()
                .flex_row()
                .gap_2()
                .child(label)
                .child(div().flex_1().min_w_0().text_color(theme.muted_foreground).child(value))
                .child(div().id(("dbg-unwatch", i)).cursor_pointer().child("\u{00d7}").on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    debugger.update(cx, |d, cx| d.remove_watch(i, cx))
                }))
        });
        let inline_rows = self.debugger.read(cx).inline_rows(cx);
        let inline_rows = inline_rows.into_iter().enumerate().map(|(i, (watch, value))| {
            let (menu_debugger, debugger) = (self.debugger.clone(), self.debugger.clone());
            let file = watch.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let (expression, place) = (watch.expression.clone(), format!("{file}:{}", watch.line + 1));
            let menu = DbgMenu::Inline(watch.clone());
            div()
                .id(("dbg-inline", i))
                .debug_selector(move || format!("dbg-inline-{i}"))
                .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, _, cx| {
                    let (at, menu) = (e.position, menu.clone());
                    menu_debugger.update(cx, |d, cx| d.open_menu(at, menu, cx))
                })
                .px_2()
                .flex()
                .flex_row()
                .gap_2()
                .child(expression)
                .child(div().flex_1().min_w_0().text_color(theme.muted_foreground).child(value))
                .child(div().flex_none().text_color(theme.muted_foreground).child(place))
                .child(
                    div()
                        .id(("dbg-remove-inline", i))
                        .debug_selector(move || format!("dbg-remove-inline-{i}"))
                        .cursor_pointer()
                        .tooltip(theme::tooltip("Remove Inline Watch"))
                        .child("\u{00d7}")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            debugger.update(cx, |d, cx| d.remove_inline(&watch, cx))
                        }),
                )
        });
        let vars_pane = self
            .pane("Variables and watches", cx)
            .child(div().debug_selector(|| "dbg-eval-field".into()).child(self.eval.clone()))
            .child(
                div()
                    .id("dbg-vars")
                    .flex_1()
                    .overflow_y_scroll()
                    .children(eval_rows)
                    .children(var_rows)
                    .children(inline_rows)
                    .child(div().px_2().text_color(theme.muted_foreground).text_sm().child("Watches"))
                    .children(watch_rows),
            );

        let body = match self.tab {
            DebugTab::Memory => self.memory_body(cx),
            DebugTab::Disassembly => self.disassembly_body(caps.instruction_stepping, cx),
            DebugTab::Threads => {
                div().flex_1().min_w_0().flex().flex_row().child(frames_pane).child(vars_pane).into_any_element()
            }
            DebugTab::Goroutines => {
                let pane = self.goroutines_pane(selected_thread, cx);
                div().flex_1().min_w_0().flex().flex_row().child(pane).child(frames_pane).into_any_element()
            }
            DebugTab::Coroutines => self.coroutines_body(cx),
            DebugTab::Console => {
                let plugin_rules = crate::plugins::ui::console::rules(&self.debugger.read(cx).backend.window, cx);
                let lines = console.iter().rev().take(MAX_ROWS).rev().enumerate().map(|(i, l)| {
                    let color = match l.kind {
                        Kind::Err => theme.danger,
                        Kind::Info => theme.muted_foreground,
                        Kind::Echo => theme.primary,
                        Kind::Out => theme.foreground,
                    };
                    let intel = self.debugger.read(cx).intel.clone();
                    let root = self.debugger.read(cx).key.as_ref().map(|k| k.0.clone());
                    let workspace = self.workspace.clone();
                    let rules = match l.kind {
                        Kind::Out | Kind::Err => plugin_rules.clone(),
                        _ => Default::default(),
                    };
                    let classes = match l.kind {
                        Kind::Out | Kind::Err if self.classes.0 == l.text => &self.classes.1[..],
                        _ => &[],
                    };
                    let printed = matches!(l.kind, Kind::Out | Kind::Err).then(|| l.text.clone());
                    let color_of = |c| crate::terminal::term::default_color(c as usize, cx);
                    let parts = rules.spans(&l.text, classes).into_iter().enumerate().map(|(n, span)| {
                        let look = span.look;
                        let part = div()
                            .id(("dbg-link", i * 1000 + n))
                            .whitespace_nowrap()
                            .when(span.link.is_some(), |d| d.cursor_pointer().text_color(theme.primary).underline())
                            .when_some(look.fg, |d, c| d.text_color(color_of(c)))
                            .when_some(look.bg, |d, c| d.bg(color_of(c)))
                            .when(look.bold, |d| d.font_weight(FontWeight::BOLD))
                            .when(look.italic, |d| d.italic())
                            .when(look.underline, |d| d.underline())
                            .when(look.strike, |d| d.line_through())
                            .when(look.dim, |d| d.opacity(0.66))
                            .child(l.text[span.range].to_owned());
                        let Some(link) = span.link else { return part };
                        let part = part.debug_selector(move || format!("dbg-link-{i}-{n}"));
                        let (intel, root, workspace) = (intel.clone(), root.clone(), workspace.clone());
                        let backend = self.debugger.read(cx).backend.clone();
                        let tip = if let Link::Plugin { tooltip, .. } = &link { tooltip.clone() } else { None };
                        part.when_some(tip, |d, tip| d.tooltip(theme::tooltip(tip))).on_click(move |_, window, cx| {
                            match &link {
                                Link::Url { url, .. } => crate::plugins::links::open(url, Some(&workspace), cx),
                                Link::Class { name, logged, .. } => {
                                    let window = Some(window.window_handle());
                                    let class = (name.clone(), logged.clone());
                                    crate::exec::loggerlinks::open(class, true, &workspace, window, &backend, cx);
                                }
                                Link::Plugin { run, .. } => {
                                    workspace.update(cx, |w, cx| w.run_plugin(run.clone(), cx)).ok();
                                }
                                Link::File { target, .. } => {
                                    let pos = target.line.map(|l| {
                                        Pos::new(l.saturating_sub(1), target.col.map_or(0, |c| c.saturating_sub(1)))
                                    });
                                    let path = match &root {
                                        Some(root) => ide_core::host_path::join(root, &target.path),
                                        None => PathBuf::from(&target.path),
                                    };
                                    intel.update(cx, |i, cx| i.open(path, pos, cx));
                                }
                            }
                        })
                    });
                    div()
                        .id(("dbg-line", i))
                        .debug_selector(move || format!("dbg-line-{i}"))
                        .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                            if let Some(text) = printed.clone().filter(|_| *over) {
                                this.hover_classes(text, cx);
                            }
                        }))
                        .px_2()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .text_color(color)
                        .children(parts.collect::<Vec<_>>())
                });
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("dbg-console")
                            .flex_1()
                            .overflow_y_scroll()
                            .track_scroll(&self.console_scroll)
                            .children(lines),
                    )
                    .child(div().debug_selector(|| "dbg-console-field".into()).child(self.console_eval.clone()))
                    .into_any_element()
            }
            DebugTab::Breakpoints => {
                let rows: Vec<_> = self.breakpoints.read(cx).all().map(|(p, b)| (p.to_path_buf(), b.clone())).collect();
                let live = self.breakpoints.read(cx).is_live();
                let intel = self.debugger.read(cx).intel.clone();
                let list = rows.into_iter().enumerate().map(|(i, (path, bp))| {
                    let intel = intel.clone();
                    let (goto_path, remove_path, toggle_path) = (path.clone(), path.clone(), path.clone());
                    let (breakpoints, toggle_bps, line) = (self.breakpoints.clone(), self.breakpoints.clone(), bp.line);
                    let (edit_bps, edit_path) = (self.breakpoints.clone(), path.clone());
                    let instance_filter = bp.log_message.is_none().then(|| {
                        let debugger = self.debugger.clone();
                        let count = active
                            .map(|id| {
                                debugger.read(cx).backend.host.debugger.jvm_instance_filter(id, &path, line).len()
                            })
                            .unwrap_or(0);
                        let label = if count == 0 { "Instances…".to_owned() } else { format!("Instances ({count})") };
                        let target = path.clone();
                        Button::new(("dbg-bp-instances", i)).ghost().small().label(label).on_click(
                            move |event, _, cx| {
                                debugger
                                    .update(cx, |d, cx| d.receiver_picker(event.position(), target.clone(), line, cx));
                            },
                        )
                    });
                    let note = match &bp.state {
                        Some(Verified { ok: false, message }) if live => {
                            Some(message.clone().unwrap_or_else(|| "not verified".into()))
                        }
                        _ => bp.condition.clone().map(|c| format!("if {c}")),
                    };
                    div()
                        .id(("dbg-bp", i))
                        .px_2()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .hover(|s| s.bg(theme.list_hover))
                        .child(
                            div()
                                .id(("dbg-bp-on", i))
                                .cursor_pointer()
                                .text_color(if bp.enabled { theme.danger } else { theme.muted_foreground })
                                .child(if bp.enabled { "\u{25cf}" } else { "\u{25cb}" })
                                .on_click(move |_, _, cx| {
                                    toggle_bps.update(cx, |b, cx| {
                                        b.update(&toggle_path, line, |b| b.enabled = !b.enabled, cx)
                                    })
                                }),
                        )
                        .child(
                            div()
                                .id(("dbg-bp-go", i))
                                .flex_1()
                                .truncate()
                                .cursor_pointer()
                                .child(format!("{}:{}", short(&path), line + 1))
                                .on_click(move |_, _, cx| {
                                    let (p, pos) = (goto_path.clone(), Pos::new(line, 0));
                                    intel.update(cx, |i, cx| i.open(p, Some(pos), cx))
                                }),
                        )
                        .children(note.map(|n| div().text_color(theme.warning).truncate().child(n)))
                        .children(instance_filter)
                        .child(div().debug_selector(move || format!("dbg-bp-edit-{i}")).child(
                            Button::new(("dbg-bp-edit", i)).ghost().small().label("Edit").on_click(
                                move |_, window, cx| {
                                    edit_breakpoint(edit_bps.clone(), edit_path.clone(), line, window, cx)
                                },
                            ),
                        ))
                        .child(
                            div().id(("dbg-bp-rm", i)).cursor_pointer().child("\u{00d7}").on_click(move |_, _, cx| {
                                breakpoints.update(cx, |b, cx| b.remove(&remove_path, line, cx))
                            }),
                        )
                });
                let empty = self.breakpoints.read(cx).all().next().is_none();
                div()
                    .id("dbg-bps")
                    .flex_1()
                    .overflow_y_scroll()
                    .when(empty, |d| {
                        d.child(div().px_2().child("No breakpoints. Click a line number gutter or press cmd-F8."))
                    })
                    .children(list)
                    .into_any_element()
            }
            DebugTab::Heap => self.heap_body(stopped, cx),
            DebugTab::Dump => self.dump_body(cx),
            DebugTab::Snapshot => self.snapshot_body(cx),
            DebugTab::Streams => self.stream_body(cx),
        };
        div()
            .when(self.tab == DebugTab::Console, |d| {
                d.on_action(cx.listener(|this, _: &crate::exec::run::ClearConsole, _, cx| {
                    this.debugger.update(cx, |d, cx| d.clear_console(cx))
                }))
            })
            .key_context("DebugPanel")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &MoveWatchUp, _, cx| {
                this.debugger.update(cx, |d, cx| d.move_selected_watch(-1, cx))
            }))
            .on_action(cx.listener(|this, _: &ViewAsTable, _, cx| {
                this.debugger.update(cx, |d, cx| d.view_selected_as_table(cx))
            }))
            .on_action(cx.listener(|this, _: &MarkObject, _, cx| this.debugger.update(cx, |d, cx| d.mark_selected(cx))))
            .on_action(
                cx.listener(|this, _: &PinToTop, _, cx| this.debugger.update(cx, |d, cx| d.toggle_selected_pin(cx))),
            )
            .on_action(cx.listener(|this, _: &MoveWatchDown, _, cx| {
                this.debugger.update(cx, |d, cx| d.move_selected_watch(1, cx))
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .child(toolbar)
            .children(notice)
            .children(missing_banner)
            .child(div().flex_1().min_h_0().flex().flex_row().child(body))
            .children(menu)
    }
}

/// A row of the variables tree with what the panel needs to expand it.
pub struct VarRow {
    pub path: Vec<usize>,
    pub depth: usize,
    pub name: String,
    pub value: String,
    /// The label Mark Object gave the object shown.
    pub mark: Option<String>,
    /// The type column: the adapter's type without paths and default arguments.
    pub type_name: Option<String>,
    pub expandable: bool,
    pub open: bool,
    /// Pin to Top put it first in its object.
    pub pinned: bool,
    /// An array or a data frame: View as Table opens it.
    pub table: bool,
}

impl Debugger {
    /// The variables tree rows with what the panel needs to expand them.
    pub fn current_rows(&self) -> Vec<VarRow> {
        self.current().map_or_else(Vec::new, |s| {
            flatten(&s.scopes, self.pins())
                .into_iter()
                .map(|(path, depth, n)| VarRow {
                    pinned: self.is_pinned(&path) == Some(true),
                    path,
                    depth,
                    name: n.name.clone(),
                    value: n.value.clone(),
                    mark: s.mark(&n.value, n.type_name.as_deref()).map(str::to_owned),
                    type_name: n.shaped_type(),
                    expandable: n.reference > 0,
                    open: n.open,
                    table: n.shape.as_deref().is_some_and(|s| !s.is_empty()),
                })
                .collect()
        })
    }

    pub(super) fn reason(&self) -> Option<String> {
        self.current().map(|s| format!("Paused: {}", s.reason))
    }
}

/// How a watched variable reads in the Breakpoints dialog: the names down the tree joined like a field access (`p.x`),
/// indexes kept as they are (`v[0]`).
pub fn watch_label(names: &[String]) -> String {
    let mut out = String::new();
    for name in names {
        if !out.is_empty() && !name.starts_with('[') {
            out.push('.');
        }
        out.push_str(name);
    }
    out
}

/// The Java adapter appends the state it saw when it listed the threads (`"main"@1 in group "main": RUNNING`); the state
/// shown is ours, from the stop event, so the stale word goes.
pub fn thread_title(name: &str) -> &str {
    match name.rsplit_once(": ") {
        Some((head, "RUNNING" | "SLEEPING" | "WAIT" | "MONITOR" | "ZOMBIE" | "NOT_STARTED")) => head,
        _ => name,
    }
}

/// The frame a stop shows first: the top one with a source. When a Go program `crashed` (a panic, a fatal error, a core
/// dump), past the runtime's frames too: it stopped inside them, below the code that failed.
pub(super) fn first_frame(frames: &[StackFrame], crashed: bool) -> usize {
    let hidden = |f: &StackFrame| goroutines::is_runtime(&f.name) || f.presentation_hint.as_deref() == Some("subtle");
    frames
        .iter()
        .position(|f| f.path.is_some() && !(crashed && hidden(f)))
        .or_else(|| frames.iter().position(|f| f.path.is_some()))
        .unwrap_or(0)
}
