//! The debugger in the editor's gutter: breakpoints, the line where the program stands, and editing a breakpoint.

use super::*;

impl Debugger {
    pub fn toggle_at_cursor(&mut self, cx: &mut Context<Self>) {
        if let Some((path, line)) = self.cursor_line(cx) {
            self.breakpoints.update(cx, |b, cx| b.toggle(&path, line, cx));
        }
    }

    /// Set or remove a function breakpoint on the Swift declaration at the caret.
    pub fn toggle_method_breakpoint(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.as_ref();
        let Some(view) = workspace.and_then(|w| w.read_with(cx, |w, cx| w.active_editor(cx)).ok().flatten()) else {
            return;
        };
        let method =
            view.read_with(cx, |v, cx| crate::lang::native::swift::method_at(&v.path, &v.text(cx), v.cursor(cx).line));
        if let Some(name) = method {
            self.breakpoints.update(cx, |b, cx| {
                if let Some(i) = b.functions().iter().position(|f| f.name == name) {
                    b.remove_function(i, cx);
                } else {
                    b.add_function(&name, cx);
                }
            });
        }
    }

    /// A watchpoint on the Java or Kotlin field the caret's line declares: it stops where the field is assigned.
    pub fn toggle_field_watchpoint(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.as_ref();
        let Some(view) = workspace.and_then(|w| w.read_with(cx, |w, cx| w.active_editor(cx)).ok().flatten()) else {
            return;
        };
        let (path, text, line) = view.read_with(cx, |v, cx| (v.path.clone(), v.text(cx), v.cursor(cx).line));
        if let Some(field) = crate::lang::jvm::jvmfield::field_at(&path, &text, line) {
            self.breakpoints.update(cx, |b, cx| b.toggle_watchpoint(field.data_id(), field.label(), cx));
        }
    }
}

/// Cmd-Shift-F8: the breakpoints by type and the exception filters of the live sessions.
pub fn open_breakpoints(debugger: Entity<Debugger>, window: &mut Window, cx: &mut App) {
    let (backend, breakpoints, intel) = {
        let d = debugger.read(cx);
        (d.backend.clone(), d.breakpoints.clone(), d.intel.clone())
    };
    let owner = debugger.clone();
    let body = cx.new(|cx| {
        BreakpointsDialog::new(
            owner,
            backend,
            breakpoints.clone(),
            intel,
            move |path, line, window, cx| {
                window.close_dialog(cx);
                let breakpoints = breakpoints.clone();
                window.defer(cx, move |window, cx| edit_breakpoint(breakpoints, path, line, window, cx));
            },
            window,
            cx,
        )
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let field = body.clone();
        // Enter in the function field adds the breakpoint; it does not close the dialog.
        let on_ok = move |_: &ClickEvent, window: &mut Window, cx: &mut App| !field.read(cx).typing(window, cx);
        dialog.title("Breakpoints").w(px(560.)).on_ok(on_ok).child(body.clone())
    });
}

/// Breakpoint dots and the band of the line the session stands at, for one file.
struct Gutter {
    path: PathBuf,
    breakpoints: Entity<Breakpoints>,
    bookmarks: Entity<crate::navigate::bookmarks::Bookmarks>,
    has_bookmarks: std::cell::Cell<bool>,
    debugger: Entity<Debugger>,
    marks: Rc<crate::edit::paint::decor::Marks>,
    /// The execution point has an arrow in the gutter, over a breakpoint there.
    arrow: bool,
}

/// The languages whose gutter shows the next statement's arrow, as CLion, RustRover and Rider do.
pub(super) fn draws_arrow(language: &str) -> bool {
    matches!(language, "c" | "cpp" | "objective-c" | "objective-cpp" | "rust" | "csharp" | "fsharp" | "vb")
}

pub(super) fn execution_point(line: usize, arrow: bool, slot: usize, look: &theme::Palette) -> LineDecoration {
    let point = LineDecoration::new(line).with_background(look.debug_line);
    if !arrow {
        return point;
    }
    point.with_gutter_icon(crate::ui::icons::GUTTER_NEXT_STATEMENT, look.wave_warning).with_slot(slot)
}

impl Gutter {
    /// The icons of the most crowded row: run and inheritance share one area, the breakpoint has its own slot.
    fn area_slots(&self) -> usize {
        self.marks.most_per_row().max(1)
    }
}

impl LineDecorationProvider for Gutter {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let theme = cx.theme();
        let breakpoints = self.breakpoints.read(cx);
        let live = breakpoints.is_live();
        let area = self.area_slots();
        let look = *theme::palette(cx);
        let stopped =
            self.debugger.read(cx).location().filter(|(path, _)| *path == self.path).map(|(_, line)| line as usize);
        let mut out: Vec<LineDecoration> = Vec::new();
        let mut taken: BTreeMap<usize, usize> = BTreeMap::new();
        let mut put = |out: &mut Vec<LineDecoration>, row: usize, icon: SharedString, color: Hsla| {
            let slot = taken.entry(row).or_default();
            out.push(LineDecoration::new(row).with_gutter_icon(icon, color).with_slot(*slot));
            *slot += 1;
        };
        self.marks.for_rows(rows.clone(), |m| {
            if let crate::edit::paint::decor::MarkKind::Plugin(mark) = &m.kind {
                let (icon, color) = mark.look(cx);
                return put(&mut out, m.row as usize, icon, color);
            }
            let (icon, color) = match m.kind {
                crate::edit::paint::decor::MarkKind::Feature { on: true, .. } => {
                    (crate::ui::icons::GUTTER_CHECKBOX_ON, theme::palette(cx).fg_icon)
                }
                crate::edit::paint::decor::MarkKind::Feature { .. } => {
                    (crate::ui::icons::GUTTER_CHECKBOX, theme::palette(cx).fg_icon)
                }
                crate::edit::paint::decor::MarkKind::Color(color, _) => (crate::ui::icons::GUTTER_COLOR, color),
                crate::edit::paint::decor::MarkKind::Run(_) => self.marks.run_look(m.row, cx),
                crate::edit::paint::decor::MarkKind::Implemented(_) => {
                    (crate::ui::icons::GUTTER_IMPLEMENTED, theme::palette(cx).fg_icon)
                }
                crate::edit::paint::decor::MarkKind::Overrides(_) => {
                    (crate::ui::icons::GUTTER_OVERRIDING, theme::palette(cx).fg_icon)
                }
                crate::edit::paint::decor::MarkKind::Endpoint(_) => {
                    (crate::ui::icons::GUTTER_ENDPOINT, theme::palette(cx).accent)
                }
                crate::edit::paint::decor::MarkKind::Koin { defines: true, .. } => {
                    (crate::ui::icons::GUTTER_KOIN_DEFINITION, theme::palette(cx).accent)
                }
                crate::edit::paint::decor::MarkKind::Koin { .. } => {
                    (crate::ui::icons::GUTTER_KOIN_REQUEST, theme::palette(cx).accent)
                }
                crate::edit::paint::decor::MarkKind::Recursive => {
                    (crate::ui::icons::GUTTER_RECURSIVE, theme::palette(cx).fg_icon)
                }
                crate::edit::paint::decor::MarkKind::Suspend => {
                    (crate::ui::icons::GUTTER_SUSPEND, theme::palette(cx).fg_icon)
                }
                crate::edit::paint::decor::MarkKind::Command(_) => {
                    (crate::ui::icons::GUTTER_RUN, theme::palette(cx).success)
                }
                crate::edit::paint::decor::MarkKind::Plugin(_) => return,
                crate::edit::paint::decor::MarkKind::Stub { .. } => {
                    (crate::ui::icons::GUTTER_STUB, theme::palette(cx).fg_icon)
                }
            };
            put(&mut out, m.row as usize, icon.into(), color);
        });
        for bp in breakpoints.in_file(&self.path).iter().filter(|b| rows.contains(&(b.line as usize))) {
            let (icon, color) = match &bp.state {
                _ if !bp.enabled || breakpoints.is_muted() => {
                    (crate::ui::icons::GUTTER_BP_DISABLED, theme.muted_foreground)
                }
                Some(Verified { ok: false, .. }) if live => (crate::ui::icons::GUTTER_BP_INVALID, theme.warning),
                _ => (crate::ui::icons::GUTTER_BREAKPOINT, theme.danger),
            };
            let mut decoration = LineDecoration::new(bp.line as usize).with_gutter_icon(icon, color).with_slot(area);
            if bp.enabled && !breakpoints.is_muted() && stopped != Some(bp.line as usize) {
                decoration = decoration.with_background(look.breakpoint_line);
            }
            out.push(decoration);
        }
        if let Some(line) = breakpoints.drop_in(&self.path).filter(|l| rows.contains(&(*l as usize))) {
            out.push(
                LineDecoration::new(line as usize)
                    .with_gutter_icon(crate::ui::icons::GUTTER_BP_DISABLED, theme.muted_foreground)
                    .with_slot(area),
            );
        }
        let marked = self.bookmarks.read(cx).lines_in(&self.path);
        self.has_bookmarks.set(!marked.is_empty());
        for line in marked.into_iter().filter(|l| rows.contains(&(*l as usize))) {
            out.push(
                LineDecoration::new(line as usize)
                    .with_gutter_icon(crate::ui::icons::GUTTER_BOOKMARK, look.accent)
                    .with_slot(area + 1),
            );
        }
        if let Some(line) = stopped.filter(|line| rows.contains(line)) {
            out.push(execution_point(line, self.arrow, area, &look));
        }
        out
    }

    fn has_gutter_icons(&self) -> bool {
        true
    }

    fn gutter_icon_slots(&self) -> usize {
        self.area_slots() + 1 + usize::from(self.has_bookmarks.get())
    }
}

/// Paints breakpoints and the current-line band in `state`'s gutter.
#[allow(clippy::too_many_arguments)]
pub fn install_gutter(
    state: &mut EditorState,
    path: PathBuf,
    breakpoints: Entity<Breakpoints>,
    bookmarks: Entity<crate::navigate::bookmarks::Bookmarks>,
    debugger: Entity<Debugger>,
    marks: Rc<crate::edit::paint::decor::Marks>,
    language: &str,
    cx: &mut Context<EditorState>,
) {
    let arrow = draws_arrow(language);
    let provider =
        Rc::new(Gutter { path, breakpoints, bookmarks, has_bookmarks: Default::default(), debugger, marks, arrow });
    state.create_line_decorations_collection(provider, cx);
}

/// The popup of a gutter right click: condition, hit count, log message, description, enable and remove.
pub fn edit_breakpoint(breakpoints: Entity<Breakpoints>, path: PathBuf, line: u32, window: &mut Window, cx: &mut App) {
    if !breakpoints.read(cx).in_file(&path).iter().any(|b| b.line == line) {
        breakpoints.update(cx, |b, cx| b.toggle(&path, line, cx));
    }
    let Some(bp) = breakpoints.read(cx).in_file(&path).iter().find(|b| b.line == line).cloned() else { return };
    let field = |value: &Option<String>, placeholder: &'static str, window: &mut Window, cx: &mut App| {
        let value = value.clone().unwrap_or_default();
        cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
    };
    let condition = field(&bp.condition, "Condition, e.g. i == 3", window, cx);
    let hits = field(&bp.hit_condition, "Hit count, e.g. 5", window, cx);
    let log = field(&bp.log_message, "Log message instead of stopping", window, cx);
    let note = field(&bp.description, "Shown in the Breakpoints dialog", window, cx);
    window.open_dialog(cx, move |dialog, _, cx| {
        let (save, toggle, remove) = (
            (breakpoints.clone(), path.clone(), [condition.clone(), hits.clone(), log.clone(), note.clone()]),
            (breakpoints.clone(), path.clone()),
            (breakpoints.clone(), path.clone()),
        );
        let row = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(90.)).text_color(cx.theme().muted_foreground).child(label))
                .child(div().flex_1().child(Input::new(input)))
        };
        dialog
            .title(format!("Breakpoint at line {}", line + 1))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(row("Condition", &condition))
                    .child(row("Hit count", &hits))
                    .child(row("Log message", &log))
                    .child(row("Description", &note)),
            )
            .footer(
                DialogFooter::new()
                    .child(Button::new("bp-remove").label("Remove").on_click(move |_, window, cx| {
                        remove.0.update(cx, |b, cx| b.remove(&remove.1, line, cx));
                        window.close_dialog(cx);
                    }))
                    .child(Button::new("bp-toggle").label(if bp.enabled { "Disable" } else { "Enable" }).on_click(
                        move |_, window, cx| {
                            toggle.0.update(cx, |b, cx| b.update(&toggle.1, line, |bp| bp.enabled = !bp.enabled, cx));
                            window.close_dialog(cx);
                        },
                    ))
                    .child(Button::new("bp-save").primary().label("Save").on_click(move |_, window, cx| {
                        let [c, h, l, d] = save.2.each_ref().map(|s| {
                            Some(s.read(cx).value().to_string()).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
                        });
                        save.0.update(cx, |b, cx| {
                            b.update(
                                &save.1,
                                line,
                                |bp| {
                                    bp.condition = c;
                                    bp.hit_condition = h;
                                    bp.log_message = l;
                                    bp.description = d;
                                },
                                cx,
                            )
                        });
                        window.close_dialog(cx);
                    })),
            )
    });
}
