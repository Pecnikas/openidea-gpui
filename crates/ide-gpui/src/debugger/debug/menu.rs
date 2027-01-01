//! The context menus of the debugger and what their entries do.

use super::*;

#[derive(Clone)]
pub enum DbgMenu {
    More,
    Frame(usize),
    /// A row of Variables, by its path in the tree.
    Variable(Vec<usize>),
    /// A watch, by its place in the list.
    Watch(usize),
    Inline(InlineWatch),
    Targets(Vec<StepInTarget>),
    Workers(DebugSessionId, Vec<(i64, String, bool)>),
    /// The sessions of the child processes of a tab.
    Processes(SessionTab),
    Receivers {
        session: DebugSessionId,
        path: PathBuf,
        line: u32,
        objects: Vec<(ide_dap::JvmObjectRef, String)>,
        selected: Vec<u64>,
    },
}

const FORCE_OVER: usize = 1;
const FORCE_INTO: usize = 2;
const SMART_INTO: usize = 3;
const RUN_TO: usize = 4;
const FORCE_RUN_TO: usize = 5;
const EXEC_POINT: usize = 6;
pub const EVALUATE: usize = 7;
const RESET_FRAME: usize = 8;
const THREAD_DUMP: usize = 9;
const JUMP_SOURCE: usize = 10;
pub(super) const RAW_VIEW: usize = 11;
const WATCH_WRITE: usize = 12;
const WATCH_READ: usize = 13;
const STEP_OVER_INSTRUCTION: usize = 14;
const STEP_INTO_INSTRUCTION: usize = 15;
const SHOW_MEMORY: usize = 16;
const SET_VALUE: usize = 17;
pub(super) const PICK_THREAD: usize = 18;
pub(super) const SHOW_INSTANCES: usize = 19;
pub(super) const CLEAR_FILTER: usize = 20;
const OPEN_HEAP: usize = 21;
const CAPTURE_HEAP: usize = 22;
pub(super) const TRACE_CHAIN: usize = 23;
pub(super) const TYPE_SOURCE: usize = 24;
pub(super) const ADD_WATCH: usize = 25;
pub(super) const WATCH_UP: usize = 26;
pub(super) const WATCH_DOWN: usize = 27;
const REMOVE_WATCH: usize = 28;
pub(super) const DOTNET_COUNTERS: usize = 29;
pub(super) const DOTNET_HEAP: usize = 30;
pub(super) const MARK_OBJECT: usize = 31;
pub(super) const ADD_INLINE: usize = 32;
pub(super) const EDIT_INLINE: usize = 33;
const REMOVE_INLINE: usize = 34;
const SET_NEXT: usize = 35;
pub(super) const PIN: usize = 36;
pub(super) const VIEW_TABLE: usize = 37;
pub(super) const TARGET: usize = 100;

/// The rows of the More menu (web `MORE_ITEMS`) and of the frame menu; what the adapter cannot do is disabled.
pub fn menu_rows(menu: &DbgMenu, paused: bool, has_path: bool, caps: &DebugCapabilities) -> Vec<Row> {
    let on = |id, label| Row::item(id, label).when(paused);
    // A core dump has no program to move.
    let movable = paused && !caps.core_dump;
    let step = |id, label| Row::item(id, label).when(movable);
    match menu {
        DbgMenu::More => vec![
            step(FORCE_OVER, "Force Step Over"),
            step(FORCE_INTO, "Force Step Into"),
            step(SMART_INTO, "Smart Step Into"),
            on(STEP_OVER_INSTRUCTION, "Step Over Instruction").when(movable && caps.instruction_stepping),
            on(STEP_INTO_INSTRUCTION, "Step Into Instruction").when(movable && caps.instruction_stepping),
            Row::Sep,
            step(RUN_TO, "Run to Cursor"),
            step(FORCE_RUN_TO, "Force Run to Cursor"),
            on(SET_NEXT, "Set Next Statement").when(movable && caps.goto_targets),
            Row::Sep,
            on(EXEC_POINT, "Show Execution Point"),
            Row::Sep,
            on(EVALUATE, "Evaluate Expression\u{2026}"),
            on(RESET_FRAME, "Reset Frame").when(paused && caps.restart_frame),
            Row::Sep,
            Row::item(THREAD_DUMP, "Dump Threads").when(caps.jvm_memory),
            Row::item(OPEN_HEAP, "Open Heap Snapshot…"),
            Row::item(CAPTURE_HEAP, "Capture Heap Snapshot").when(caps.jvm_memory),
        ],
        DbgMenu::Frame(_) => vec![
            Row::item(JUMP_SOURCE, "Jump to Source").when(has_path),
            on(RESET_FRAME, "Reset Frame").when(paused && caps.restart_frame),
        ],
        DbgMenu::Variable(path) => {
            let mut rows = vec![];
            if paused && caps.set_value && path.len() > 1 {
                rows.push(on(SET_VALUE, "Set Value…"));
                rows.push(Row::Sep);
            }
            rows.extend([
                on(WATCH_WRITE, "Break When Value Changes").when(paused && caps.data_breakpoints),
                on(WATCH_READ, "Break When Value Is Read").when(paused && caps.data_breakpoints),
                Row::Sep,
                on(SHOW_MEMORY, "Show in Memory View").when(paused && caps.read_memory),
            ]);
            rows
        }
        DbgMenu::Watch(_) => vec![
            on(EVALUATE, "Evaluate Expression\u{2026}"),
            Row::Sep,
            Row::item(WATCH_UP, "Move Watch Up"),
            Row::item(WATCH_DOWN, "Move Watch Down"),
            Row::Sep,
            Row::item(REMOVE_WATCH, "Remove Watch"),
        ],
        DbgMenu::Inline(_) => vec![
            on(EVALUATE, "Evaluate Expression\u{2026}"),
            Row::Sep,
            Row::item(EDIT_INLINE, "Edit Inline Watch\u{2026}"),
            Row::item(REMOVE_INLINE, "Remove Inline Watch"),
        ],
        DbgMenu::Workers(_, threads) => threads
            .iter()
            .enumerate()
            .map(|(i, (id, name, frozen))| {
                let action = if *frozen { "Thaw" } else { "Freeze" };
                Row::item(TARGET + i, format!("{action} {name} · {id}"))
            })
            .collect(),
        DbgMenu::Processes(tab) => {
            let row = |(i, (_, name, depth)): (usize, &(_, String, usize))| {
                Row::data(i, format!("{}{name}", "\u{2003}".repeat(depth - 1)))
            };
            tab.children.iter().enumerate().map(row).collect()
        }
        DbgMenu::Receivers { objects, selected, .. } => {
            let mut rows = vec![Row::item(SHOW_INSTANCES, "Show Live Instances…")];
            if !selected.is_empty() {
                let ids = selected.iter().map(|id| format!("@{id:x}")).collect::<Vec<_>>().join(", ");
                rows.push(Row::item(CLEAR_FILTER, format!("Clear Instance Filter ({ids})")));
            }
            if !objects.is_empty() {
                rows.push(Row::Sep);
                rows.extend(objects.iter().enumerate().map(|(i, (object, label))| {
                    Row::data(TARGET + i, label.clone())
                        .hint(&format!("@{:x}", object.id))
                        .active(selected.contains(&object.id))
                }));
            }
            rows
        }
        DbgMenu::Targets(list) => {
            list.iter().enumerate().map(|(i, t)| Row::data(TARGET + i, t.label.clone())).collect()
        }
    }
}

impl Debugger {
    pub fn open_menu(&mut self, at: Point<Pixels>, menu: DbgMenu, cx: &mut Context<Self>) {
        if let DbgMenu::Frame(i) = menu {
            self.select_frame(i, cx);
        }
        if matches!(&menu, DbgMenu::More | DbgMenu::Frame(_)) {
            self.find_streams(cx);
        }
        self.menu = Some((at, menu));
        cx.notify();
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    /// Runs a row of the More, frame or targets menu. Evaluate needs a window and is run by the panel.
    pub fn menu_pick(&mut self, id: usize, cx: &mut Context<Self>) {
        let menu = self.menu.take();
        let expression = menu.as_ref().and_then(|(_, m)| self.menu_expression(m));
        if let Some((_, receivers @ DbgMenu::Receivers { .. })) = menu {
            return self.receiver_pick(receivers, id, cx);
        }
        if let Some((_, DbgMenu::Processes(tab))) = menu {
            if let Some(child) = tab.children.get(id) {
                self.select_session(child.0, cx);
            }
            return cx.notify();
        }
        match id {
            PICK_THREAD => {
                if let Some((at, _)) = menu {
                    self.thread_picker(at, cx);
                }
            }
            FORCE_OVER => {
                if let Some((s, thread)) = self.stopped() {
                    let task = self.backend.call_trusted(cx, move |host, _| async move {
                        ops::debug::debug_force_step_over(&host, s, thread).await
                    });
                    self.report(task, cx);
                }
            }
            FORCE_INTO => self.step(StepKind::Into, cx),
            SMART_INTO => self.smart_step_into(cx),
            RUN_TO => self.run_to(false, cx),
            FORCE_RUN_TO => self.run_to(true, cx),
            SET_NEXT => self.set_next_statement(cx),
            EXEC_POINT => self.show_execution_point(cx),
            RESET_FRAME => self.reset_frame(cx),
            THREAD_DUMP => self.thread_dump(cx),
            OPEN_HEAP => self.open_heap_snapshot(cx),
            CAPTURE_HEAP => self.load_snapshot(None, cx),
            TRACE_CHAIN => self.choose_stream(cx),
            RAW_VIEW => self.toggle_rust_raw_view(cx),
            SET_VALUE => {
                if let Some((_, DbgMenu::Variable(path))) = menu {
                    self.edit_variable(path, cx);
                }
            }
            WATCH_WRITE | WATCH_READ => {
                if let Some((_, DbgMenu::Variable(path))) = menu {
                    self.add_watchpoint(path, if id == WATCH_READ { "read" } else { "write" }, cx);
                }
            }
            TYPE_SOURCE => {
                if let Some((_, DbgMenu::Variable(path))) = menu
                    && let Some(text) = self.type_source_of(&path)
                {
                    self.jump_to_type_source(text, cx);
                }
            }
            MARK_OBJECT => {
                if let Some((_, menu)) = &menu {
                    self.mark_object(menu, cx);
                }
            }
            ADD_WATCH => self.add_watch(expression.unwrap_or_default(), cx),
            ADD_INLINE => self.add_inline_at_stop(&expression.unwrap_or_default(), cx),
            REMOVE_INLINE => {
                if let Some((_, DbgMenu::Inline(watch))) = menu {
                    self.remove_inline(&watch, cx);
                }
            }
            WATCH_UP | WATCH_DOWN | REMOVE_WATCH => {
                if let Some((_, DbgMenu::Watch(i))) = menu {
                    match id {
                        WATCH_UP => self.move_watch(i, -1, cx),
                        WATCH_DOWN => self.move_watch(i, 1, cx),
                        _ => self.remove_watch(i, cx),
                    }
                }
            }
            JUMP_SOURCE => self.show_execution_point(cx),
            VIEW_TABLE => {
                if let Some((_, menu)) = &menu {
                    self.view_as_table(menu, cx);
                }
            }
            PIN => {
                if let Some((_, DbgMenu::Variable(path))) = menu {
                    self.toggle_pin(&path, cx);
                }
            }
            STEP_OVER_INSTRUCTION => self.step_instruction(StepKind::Over, cx),
            STEP_INTO_INSTRUCTION => self.step_instruction(StepKind::Into, cx),
            SHOW_MEMORY => {
                if let Some((_, DbgMenu::Variable(path))) = menu {
                    self.show_in_memory_view(path, cx);
                }
            }
            n if n >= TARGET => {
                if let Some((_, DbgMenu::Workers(session, threads))) = &menu
                    && let Some((thread, _, frozen)) = threads.get(n - TARGET)
                {
                    self.freeze_thread(*session, *thread, !frozen, cx);
                } else if let (Some((_, DbgMenu::Targets(list))), Some((id, thread))) = (menu, self.stopped())
                    && let Some(t) = list.get(n - TARGET)
                {
                    self.step_in_target(id, thread, t.id, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }
}
