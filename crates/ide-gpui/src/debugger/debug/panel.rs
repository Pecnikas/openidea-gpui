//! The Debug tool window: frames, variables, watches, console, memory and disassembly.

mod parts;

use super::*;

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
        let (live, stopped, message) = {
            let d = self.debugger.read(cx);
            (d.is_live(), d.is_stopped(), d.message().map(str::to_owned))
        };
        let (stopping, selected_thread, lines, finished_name) = {
            let d = self.debugger.read(cx);
            let finished = d.finished().map(|f| format!("{} finished", f.name));
            (!live && d.stopping_process(cx).is_some(), d.selected_thread(), d.console().len(), finished)
        };
        if lines != self.console_len {
            self.console_len = lines;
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
        if matches!(self.tab, DebugTab::Heap | DebugTab::Dump | DebugTab::Snapshot | DebugTab::Streams)
            && !self.has_tab(self.tab, cx)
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
        let caps = self.debugger.read(cx).caps();
        let notice = message.map(|m| {
            div().id("dbg-message").px_2().max_h(px(64.)).overflow_y_scroll().text_color(theme.danger).child(m)
        });
        let body = match self.tab {
            DebugTab::Memory => self.memory_body(cx),
            DebugTab::Disassembly => self.disassembly_body(caps.instruction_stepping, cx),
            DebugTab::Threads => div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .child(self.frames_pane(cx))
                .child(self.vars_pane(cx))
                .into_any_element(),
            DebugTab::Goroutines => {
                let pane = self.goroutines_pane(selected_thread, cx);
                div().flex_1().min_w_0().flex().flex_row().child(pane).child(self.frames_pane(cx)).into_any_element()
            }
            DebugTab::Coroutines => self.coroutines_body(cx),
            DebugTab::Console => self.console_body(cx),
            DebugTab::Breakpoints => self.breakpoints_body(cx),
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
            .child(self.toolbar(status, cx))
            .children(notice)
            .children(self.missing_banner(cx))
            .child(div().flex_1().min_h_0().flex().flex_row().child(body))
            .children(self.context_menu(cx))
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
