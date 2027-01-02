//! Breakpoints in the gutter: clicks and drags.

use super::*;

impl DocView {
    /// The kit has no gutter click event, so a capturing handler over the editor asks the editor
    /// what the pointer is over: a click on the line numbers or the icon column toggles a
    /// breakpoint, a right click opens its popup. Everything else reaches the editor untouched.
    pub(super) fn gutter_click(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A mouse click that moves the caret to another line is a navigation: the history keeps the line it left.
        self.jumped |= event.button == MouseButton::Left;
        if deco_ui::over_sticky(self, event.position, cx) {
            return;
        }
        if event.button == MouseButton::Left && self.hints.on_bulb(event.position) {
            cx.stop_propagation();
            let handle = self.state.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            window.dispatch_action(ToggleCodeActions.boxed_clone(), cx);
            return;
        }
        if event.button == MouseButton::Left && crate::edit::paint::lane::click(self, event.position, window, cx) {
            cx.stop_propagation();
            return;
        }
        if event.button == MouseButton::Left
            && crate::ai::agent::changes::review::click(self, event.position, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if event.button == MouseButton::Left && lens::click(self, event.position, window, cx) {
            cx.stop_propagation();
            return;
        }
        let Some(hit) = self.state.read(cx).hit_test(event.position) else { return };
        if let (MouseButton::Right, InputHitArea::Text { offset, .. }) = (event.button, hit.area) {
            cx.stop_propagation();
            self.state.update(cx, |state, cx| {
                if !state.selected_range().contains(&offset) && state.selected_range().end != offset {
                    state.set_selected_range(offset..offset, cx);
                }
                state.focus_handle(cx).focus(window, cx);
                state.clear_hover_state(cx);
            });
            self.menu = Some(crate::shell::ctxmenu::Menu::Text(event.position));
            cx.notify();
            return;
        }
        if let (MouseButton::Left, InputHitArea::Text { offset, .. }) = (event.button, hit.area)
            && event.modifiers.secondary(cx)
            && !event.modifiers.alt
            && !event.modifiers.shift
        {
            cx.stop_propagation();
            let on_word = {
                let state = self.state.read(cx);
                let text = state.text();
                // Anywhere on the path of an `#include` line, quotes and `.h` included.
                let row = text.offset_to_point(offset).row;
                let line_start = text.line_start_offset(row);
                let line = text.slice(line_start..text.line_end_offset(row)).to_string();
                let include = crate::code::lsp::is_c_family(&self.path)
                    .then(|| crate::code::lsp::include_span(&line))
                    .flatten()
                    .map(|s| line_start + s.start..line_start + s.end);
                // Between the words of an address or a path too.
                let link = || {
                    let span = crate::code::doclinks::span(&line, offset - line_start)?;
                    Some(line_start + span.start..line_start + span.end)
                };
                include
                    .or_else(link)
                    .or_else(|| text.word_range(offset))
                    .and_then(|word| state.range_to_bounds(&word))
                    .is_some_and(|b| b.contains(&event.position))
            };
            let focus = self.state.update(cx, |state, cx| {
                state.set_selected_range(offset..offset, cx);
                state.focus_handle(cx)
            });
            window.focus(&focus, cx);
            if on_word {
                window.dispatch_action(GoToDefinition.boxed_clone(), cx);
            }
            return;
        }
        let (InputHitArea::Gutter { column, .. }, Some(row)) = (hit.area, hit.row) else { return };
        if !matches!(event.button, MouseButton::Left | MouseButton::Right)
            || (column == Some(GutterColumn::FoldIcons) && event.button == MouseButton::Left)
        {
            return;
        }
        let path = self.path.clone();
        if event.button == MouseButton::Left && event.modifiers.platform {
            cx.stop_propagation();
            let text = self.state.read(cx).text().to_string().lines().nth(row).unwrap_or_default().to_owned();
            self.bookmarks.update(cx, |b, cx| b.toggle(&path, row as u32, &text, None, cx));
            return;
        }
        let on_breakpoint = column == Some(GutterColumn::Icons)
            && self.breakpoints.read(cx).in_file(&path).iter().any(|b| b.line as usize == row);
        if event.button == MouseButton::Right && !on_breakpoint {
            cx.stop_propagation();
            self.state.update(cx, |state, cx| state.clear_hover_state(cx));
            self.menu = Some(crate::shell::ctxmenu::Menu::Gutter(event.position, row));
            cx.notify();
            return;
        }
        if event.button == MouseButton::Left {
            let handled = match column {
                Some(GutterColumn::Decorations) => {
                    decor::hunk_at_row(self, row, cx).inspect(|i| decor::show_popup(self, Some(*i), cx)).is_some()
                }
                Some(GutterColumn::Icons) => {
                    let slot = self.state.read(cx).gutter_icon_slot_at(event.position).unwrap_or(0);
                    slot < self.decor.marks.most_per_row().max(1) && decor::icon_click(self, row, slot, cx)
                }
                _ => false,
            };
            if handled {
                cx.stop_propagation();
                let focus = self.state.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                return;
            }
        }
        cx.stop_propagation();
        let line = row as u32;
        if event.button == MouseButton::Left {
            if self.breakpoints.read(cx).in_file(&path).iter().any(|b| b.line == line) {
                self.pressed_breakpoint = Some(line);
                let focus = self.state.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                return;
            }
            self.breakpoints.update(cx, |b, cx| b.toggle(&path, line, cx));
        } else {
            debug::edit_breakpoint(self.breakpoints.clone(), path, line, window, cx);
        }
    }

    /// The line of the gutter at `position` that can take the pressed breakpoint: any without one, as a click there.
    fn drop_line(&self, position: Point<Pixels>, cx: &App) -> Option<u32> {
        let state = self.state.read(cx);
        let hit = state.hit_test(position)?;
        let (InputHitArea::Gutter { .. }, Some(row)) = (hit.area, hit.row) else { return None };
        let taken = self.breakpoints.read(cx).in_file(&self.path).iter().any(|b| b.line as usize == row);
        (!taken).then_some(row as u32)
    }

    pub(super) fn drag_breakpoint(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.pressed_breakpoint.is_none() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            return self.cancel_breakpoint_drag(cx);
        }
        cx.stop_propagation();
        let line = self.drop_line(event.position, cx);
        self.breakpoints.update(cx, |b, cx| b.show_drop(&self.path, line, cx));
    }

    pub(super) fn drop_breakpoint(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.pressed_breakpoint.filter(|_| event.button == MouseButton::Left) else { return };
        self.cancel_breakpoint_drag(cx);
        let row = self.state.read(cx).hit_test(event.position).and_then(|hit| match hit.area {
            InputHitArea::Gutter { .. } => hit.row,
            _ => None,
        });
        let to = self.drop_line(event.position, cx);
        let copy = if cfg!(target_os = "macos") { event.modifiers.alt } else { event.modifiers.control };
        self.breakpoints.update(cx, |b, cx| match to {
            Some(to) => b.move_to(&self.path, from, to, copy, cx),
            None if row == Some(from as usize) => b.toggle(&self.path, from, cx),
            None => {}
        });
    }

    pub(super) fn cancel_breakpoint_drag(&mut self, cx: &mut Context<Self>) {
        self.pressed_breakpoint = None;
        self.breakpoints.update(cx, |b, cx| b.show_drop(&self.path, None, cx));
    }
}
