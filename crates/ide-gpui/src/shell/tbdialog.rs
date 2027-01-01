//! The Customize Main Toolbar dialog (web: `workbench/MainToolbarDialog.tsx`): the entries of the left, center and
//! right groups of the title bar, reordered by dragging them or with Move Up / Move Down, removed, added back, and
//! Restore Defaults. OK saves `appearance.mainToolbar`.

use crate::shell::toolbar;
use crate::shell::workspace::Workspace;
use crate::ui::icons;
use crate::ui::theme::{self, metrics};
use gpui_kit::base::actions::{Cancel, Confirm};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::settings::MainToolbarSettings;

actions!(view, [CustomizeMainToolbar]);

/// An entry lifted by the mouse: its group and index.
#[derive(Clone)]
pub struct DraggedEntry {
    pub from: (usize, usize),
    label: &'static str,
}

impl Render for DraggedEntry {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div()
            .px(px(8.))
            .py(px(3.))
            .rounded(metrics::TAB_RADIUS)
            .bg(p.popup)
            .border_1()
            .border_color(p.border_popup)
            .child(self.label)
    }
}

pub struct ToolbarDialog {
    layout: MainToolbarSettings,
    selected: (usize, usize),
    adding: bool,
    pick: usize,
    focus: FocusHandle,
}

impl ToolbarDialog {
    pub fn new(saved: Option<&MainToolbarSettings>, cx: &mut Context<Self>) -> Self {
        Self { layout: toolbar::layout(saved), selected: (0, 0), adding: false, pick: 0, focus: cx.focus_handle() }
    }

    fn confirm(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.adding {
            return false;
        }
        match toolbar::addable(&self.layout).get(self.pick) {
            Some(id) => self.add(id, cx),
            None => self.adding = false,
        }
        cx.notify();
        true
    }

    /// Arrows select entries and groups, Alt+Up/Down move the entry, Delete removes it, Insert or Cmd+N opens the list to add from (Enter adds, Escape closes it).
    pub fn key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        let (z, i) = self.selected;
        let alt = e.keystroke.modifiers.alt;
        if self.adding {
            let addable = toolbar::addable(&self.layout);
            match e.keystroke.key.as_str() {
                "up" => self.pick = self.pick.saturating_sub(1),
                "down" => self.pick = (self.pick + 1).min(addable.len().saturating_sub(1)),
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        match e.keystroke.key.as_str() {
            "up" if alt => self.move_by(-1, cx),
            "down" if alt => self.move_by(1, cx),
            "up" => self.selected.1 = i.saturating_sub(1),
            "down" => self.selected.1 = (i + 1).min(toolbar::zone(&self.layout, z).len().saturating_sub(1)),
            "left" | "right" => {
                let z = if e.keystroke.key == "left" { z.saturating_sub(1) } else { (z + 1).min(2) };
                self.selected = (z, i.min(toolbar::zone(&self.layout, z).len().saturating_sub(1)));
            }
            "delete" | "backspace" => self.remove(cx),
            "insert" | "n" if e.keystroke.key == "insert" || e.keystroke.modifiers.platform => {
                self.adding = true;
                self.pick = 0;
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub fn layout(&self) -> &MainToolbarSettings {
        &self.layout
    }

    fn has_selection(&self) -> bool {
        self.selected.1 < toolbar::zone(&self.layout, self.selected.0).len()
    }

    pub fn select(&mut self, at: (usize, usize), cx: &mut Context<Self>) {
        self.selected = at;
        cx.notify();
    }

    /// Drops entry `from` before entry `to` (index past the end: at the end of that group).
    pub fn drop_entry(&mut self, from: (usize, usize), to: (usize, usize), cx: &mut Context<Self>) {
        self.layout = toolbar::move_entry(&self.layout, from, to);
        let len = toolbar::zone(&self.layout, to.0).len();
        let at = if from.0 == to.0 && from.1 < to.1 { to.1 - 1 } else { to.1 };
        self.selected = (to.0, at.min(len.saturating_sub(1)));
        cx.notify();
    }

    pub fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        let (z, i) = self.selected;
        let Some(j) = i.checked_add_signed(delta).filter(|j| *j < toolbar::zone(&self.layout, z).len()) else { return };
        if !self.has_selection() {
            return;
        }
        self.layout = toolbar::move_entry(&self.layout, (z, i), (z, if delta > 0 { j + 1 } else { j }));
        self.selected = (z, j);
        cx.notify();
    }

    pub fn remove(&mut self, cx: &mut Context<Self>) {
        if !self.has_selection() {
            return;
        }
        self.layout = toolbar::remove_entry(&self.layout, self.selected);
        self.selected.1 = self.selected.1.saturating_sub(1);
        cx.notify();
    }

    pub fn add(&mut self, id: &str, cx: &mut Context<Self>) {
        let (z, i) = self.selected;
        let after = self.has_selection().then_some(i);
        self.layout = toolbar::add_entry(&self.layout, id, z, after);
        self.selected = (z, toolbar::zone(&self.layout, z).iter().position(|x| x == id).unwrap_or(0));
        self.adding = false;
        cx.notify();
    }

    /// Puts a line after the selected entry.
    pub fn add_separator(&mut self, cx: &mut Context<Self>) {
        let (z, i) = self.selected;
        let after = self.has_selection().then_some(i);
        self.layout = toolbar::add_separator(&self.layout, z, after);
        self.selected = (z, after.map_or(toolbar::zone(&self.layout, z).len() - 1, |i| i + 1));
        self.adding = false;
        cx.notify();
    }

    pub fn restore_defaults(&mut self, cx: &mut Context<Self>) {
        self.layout = toolbar::layout(None);
        self.selected = (0, 0);
        cx.notify();
    }

    fn tool(
        &self,
        id: &'static str,
        icon: &'static str,
        tip: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let p = *theme::palette(cx);
        div()
            .id(id)
            .debug_selector(move || id.into())
            .size(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::toolbar_button_radius())
            .when(enabled, |d| d.cursor_pointer().hover(move |d| d.bg(p.toolbar_hover)))
            .when(!enabled, |d| d.opacity(0.4))
            .child(icons::icon(icon, metrics::ICON, cx))
            .tooltip(theme::tooltip(tip.to_owned()))
            .when(enabled, |d| d.on_click(cx.listener(move |this, _, _, cx| run(this, cx))))
    }

    fn group(&self, z: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let entries = toolbar::zone(&self.layout, z).clone();
        let count = entries.len();
        let rows = entries.into_iter().enumerate().map(|(i, id)| {
            let label = toolbar::label(&id);
            let selected = self.selected == (z, i);
            let selector = format!("toolbar-entry-{z}-{i}");
            div()
                .id(("toolbar-entry", z * 100 + i))
                .debug_selector(move || selector.clone())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .h(px(24.))
                .px(px(8.))
                .rounded(px(4.))
                .cursor_pointer()
                .when(selected, |d| d.bg(p.selected))
                .when(!selected, |d| d.hover(move |d| d.bg(p.hover)))
                .border_t_2()
                .border_color(transparent_black())
                .drag_over::<DraggedEntry>(move |d, _, _, _| d.border_color(p.accent))
                .child(icons::icon("main-menu", metrics::ICON, cx))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.select((z, i), cx)))
                .on_drag(DraggedEntry { from: (z, i), label }, |d, _, _, cx| cx.new(|_| d.clone()))
                .on_drop(cx.listener(move |this, d: &DraggedEntry, _, cx| this.drop_entry(d.from, (z, i), cx)))
        });
        let tail = format!("toolbar-group-end-{z}");
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().text_color(p.fg_secondary).child(toolbar::ZONES[z]))
            .child(
                div()
                    .id(("toolbar-group", z))
                    .debug_selector(move || format!("toolbar-group-{z}"))
                    .h(px(220.))
                    .flex()
                    .flex_col()
                    .p(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.island)
                    .children(rows)
                    .when(count == 0, |d| d.child(div().px(px(8.)).text_color(p.fg_secondary).child("Empty")))
                    .child(
                        div()
                            .id(("toolbar-group-end", z))
                            .debug_selector(move || tail.clone())
                            .flex_1()
                            .min_h(px(16.))
                            .border_t_2()
                            .border_color(transparent_black())
                            .drag_over::<DraggedEntry>(move |d, _, _, _| d.border_color(p.accent))
                            .on_drop(cx.listener(move |this, d: &DraggedEntry, _, cx| {
                                this.drop_entry(d.from, (z, usize::MAX), cx)
                            })),
                    ),
            )
    }
}

impl Render for ToolbarDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let any = self.has_selection();
        let (z, i) = self.selected;
        let len = toolbar::zone(&self.layout, z).len();
        let addable = toolbar::addable(&self.layout);
        let groups: Vec<_> = (0..3).map(|z| self.group(z, cx).into_any_element()).collect();
        let picker = self.adding.then(|| {
            div()
                .flex()
                .flex_col()
                .p(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(p.border_popup)
                .bg(p.popup)
                .when(addable.is_empty(), |d| {
                    d.child(div().px(px(8.)).text_color(p.fg_secondary).child("Nothing to add"))
                })
                .children(addable.iter().enumerate().map(|(n, id)| {
                    let id = *id;
                    div()
                        .id(("toolbar-add", n))
                        .debug_selector(move || format!("toolbar-add-{n}"))
                        .h(px(24.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(n == self.pick, |d| d.bg(p.selected))
                        .hover(move |d| d.bg(p.hover))
                        .child(toolbar::label(id))
                        .on_click(cx.listener(move |this, _, _, cx| this.add(id, cx)))
                }))
        });
        div()
            .debug_selector(|| "customize-toolbar".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e, _, cx| this.key(e, cx)))
            .on_action(cx.listener(|this, _: &Cancel, _, cx| {
                if this.adding {
                    this.adding = false;
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| {
                if !this.confirm(cx) {
                    cx.propagate();
                }
            }))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(2.))
                    .child(self.tool("toolbar-add", "plus", "Add\u{2026}", true, cx, |this, cx| {
                        this.adding = !this.adding;
                        this.pick = 0;
                        cx.notify();
                    }))
                    .child(self.tool("toolbar-separator", "split", "Add Separator", true, cx, |this, cx| {
                        this.add_separator(cx)
                    }))
                    .child(self.tool("toolbar-remove", "minus", "Remove", any, cx, |this, cx| this.remove(cx)))
                    .child(
                        self.tool("toolbar-up", "arrow-up", "Move Up", any && i > 0, cx, |this, cx| {
                            this.move_by(-1, cx)
                        }),
                    )
                    .child(self.tool("toolbar-down", "arrow-down", "Move Down", any && i + 1 < len, cx, |this, cx| {
                        this.move_by(1, cx)
                    }))
                    .child(self.tool("toolbar-restore", "undo", "Restore Defaults", true, cx, |this, cx| {
                        this.restore_defaults(cx)
                    })),
            )
            .children(picker)
            .child(div().flex().flex_row().gap(px(12.)).children(groups))
    }
}

impl Workspace {
    /// View › Appearance › Customize Main Toolbar…
    pub fn customize_main_toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.gear = None;
        self.toolbar_menu = None;
        let saved = cx.global::<theme::Setting>().main_toolbar.clone();
        let dialog = cx.new(|cx| ToolbarDialog::new(saved.as_ref(), cx));
        let focus = dialog.read(cx).focus.clone();
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
        self.toolbar_dialog = Some(dialog.downgrade());
        let ws = cx.entity().downgrade();
        window.open_dialog(cx, move |d, _, _| {
            let (state, ws) = (dialog.clone(), ws.clone());
            d.title("Customize Main Toolbar").width(px(640.)).child(dialog.clone()).footer(
                DialogFooter::new()
                    .child(div().debug_selector(|| "toolbar-cancel".into()).child(
                        Button::new("toolbar-cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)),
                    ))
                    .child(div().debug_selector(|| "toolbar-ok".into()).child(
                        Button::new("toolbar-ok").primary().label("OK").on_click(move |_, window, cx| {
                            let layout = state.read(cx).layout().clone();
                            ws.update(cx, |w, cx| w.set_main_toolbar(Some(layout), window, cx)).ok();
                            window.close_dialog(cx);
                        }),
                    )),
            )
        });
        cx.notify();
    }

    /// The open Customize Main Toolbar dialog, for tests.
    pub fn toolbar_dialog(&self) -> Option<Entity<ToolbarDialog>> {
        self.toolbar_dialog.as_ref()?.upgrade()
    }
}
