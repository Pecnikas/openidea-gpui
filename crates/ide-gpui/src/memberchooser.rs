//! The member chooser of Generate and Override / Implement Methods (`MemberChooserDialog.tsx`): the Java server lists
//! the fields or methods of the class at the caret, a card over the editor picks them (Select All, Space, Enter), the
//! server computes the code and the edit is applied as one change.

use crate::editor::DocView;
use crate::prompt::Level;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_lsp::jdtls::{GenerateInfo, JavaGenerate, MemberKind};

actions!(generate, [OverrideMethods, ImplementMethods]);

/// The kind of a native Generate entry in the code action list.
pub const KIND: &str = "source.generate.openidea";

pub struct Chooser {
    pub info: GenerateInfo,
    pub checked: Vec<bool>,
    /// The row Space toggles.
    pub selected: usize,
    pub error: Option<String>,
    pub busy: bool,
    focus: FocusHandle,
    /// The caret the members were asked at: it names the class.
    at: usize,
}

impl Chooser {
    pub fn new(info: GenerateInfo, at: usize, focus: FocusHandle) -> Self {
        let checked = info.members.iter().map(|m| m.checked).collect();
        Self { info, checked, selected: 0, error: None, busy: false, focus, at }
    }

    pub fn ready(&self) -> bool {
        !self.busy && (self.info.what.allows_none() || self.checked.iter().any(|c| *c))
    }

    pub fn all(&self) -> bool {
        self.checked.iter().all(|c| *c)
    }

    pub fn set_all(&mut self, on: bool) {
        self.checked.iter_mut().for_each(|c| *c = on);
    }

    pub fn toggle(&mut self, i: usize) {
        if let Some(c) = self.checked.get_mut(i) {
            *c = !*c;
        }
    }

    /// The ticked rows, in list order.
    pub fn chosen(&self) -> Vec<usize> {
        (0..self.checked.len()).filter(|i| self.checked[*i]).collect()
    }

    fn step(&mut self, by: isize) {
        let n = self.checked.len();
        if n > 0 {
            self.selected = self.selected.saturating_add_signed(by).min(n - 1);
        }
    }
}

/// The native entries of the Generate list of a Java file, in IntelliJ's order.
pub fn generate_entries() -> Vec<lsp_types::CodeAction> {
    JavaGenerate::ALL
        .iter()
        .map(|w| lsp_types::CodeAction {
            title: w.label().to_owned(),
            kind: Some(lsp_types::CodeActionKind::from(KIND.to_owned())),
            ..Default::default()
        })
        .collect()
}

/// The native entry an action of the list is.
pub fn entry(action: &lsp_types::CodeAction) -> Option<JavaGenerate> {
    (action.kind.as_ref()?.as_str() == KIND)
        .then(|| JavaGenerate::ALL.into_iter().find(|w| w.label() == action.title))?
}

/// jdtls' own Generate actions the native entries replace: they generate for every field without asking.
pub fn replaced(title: &str) -> bool {
    let t = title.to_lowercase();
    ["generate getter", "generate setter", "generate constructor", "generate hashcode", "generate tostring"]
        .iter()
        .any(|p| t.starts_with(p))
        || t.starts_with("override/implement methods")
}

impl DocView {
    /// Lists the members `what` can be generated for and opens the chooser on them.
    pub fn start_generate(&mut self, what: JavaGenerate, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot generate code. The file is read-only".into(), cx);
        }
        let at = self.state.read(cx).cursor();
        self.ask(
            move |host, w, id, doc, pos| async move {
                let project = host.project(&w)?;
                let cancel = host.begin_request(id);
                let info = project.lsp.java_generate_info(doc, pos, what, cancel).await;
                host.end_request(id);
                info
            },
            move |this, info, window, cx| {
                if info.members.is_empty() {
                    if what.allows_none() {
                        return this.generate_now(info, Vec::new(), at, window, cx);
                    }
                    return this.say(Level::Info, what.nothing().into(), cx);
                }
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                this.chooser = Some(Chooser::new(info, at, focus));
                cx.notify();
            },
            window,
            cx,
        );
    }

    fn chooser_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.chooser.as_mut().filter(|c| c.ready()) else { return };
        (c.busy, c.error) = (true, None);
        let (info, chosen, at) = (c.info.clone(), c.chosen(), c.at);
        cx.notify();
        self.generate_now(info, chosen, at, window, cx);
    }

    fn generate_now(
        &mut self,
        info: GenerateInfo,
        chosen: Vec<usize>,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_at(
            Some(at),
            move |host, w, id, doc, pos| async move {
                let project = host.project(&w)?;
                let cancel = host.begin_request(id);
                let edit = project.lsp.java_generate(doc, pos, info, chosen, cancel).await;
                host.end_request(id);
                Ok(match edit {
                    Ok(Some(edit)) => ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit)
                        .await
                        .map(|_| true)
                        .map_err(|e| e.message),
                    Ok(None) => Ok(false),
                    Err(e) => Err(e.message),
                })
            },
            |this, generated, window, cx| match generated {
                Ok(generated) => {
                    this.close_chooser(window, cx);
                    if !generated {
                        this.say(Level::Info, "Nothing to generate".into(), cx);
                    }
                }
                Err(e) => match this.chooser.as_mut() {
                    Some(c) => {
                        (c.busy, c.error) = (false, Some(e));
                        cx.notify();
                    }
                    None => this.say(Level::Error, e, cx),
                },
            },
            window,
            cx,
        );
    }

    pub fn close_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chooser.take().is_some() {
            let handle = self.state.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            cx.notify();
        }
    }

    fn chooser_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.chooser.as_mut() else { return };
        let k = &event.keystroke;
        let all = (k.modifiers.platform || k.modifiers.control) && k.key == "a";
        match k.key.as_str() {
            "escape" => return self.close_chooser(window, cx),
            "enter" => return self.chooser_submit(window, cx),
            "up" => c.step(-1),
            "down" => c.step(1),
            "home" => c.selected = 0,
            "end" => c.step(isize::MAX),
            "space" => c.toggle(c.selected),
            _ if all => {
                let on = !c.all();
                c.set_all(on);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn chooser_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.chooser.as_ref()?;
        let p = *theme::palette(cx);
        let icon = |kind: MemberKind| match kind {
            MemberKind::Field => "symbol-field",
            MemberKind::Method => "symbol-method",
            MemberKind::Constructor => "symbol-constructor",
        };
        let mut rows = Vec::new();
        let mut group = None;
        for (i, m) in c.info.members.iter().enumerate() {
            if m.group.is_some() && m.group != group {
                group = m.group.clone();
                rows.push(
                    div()
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(p.fg_secondary)
                        .child(crate::icons::icon("symbol-class", metrics::ICON, cx))
                        .child(m.group.clone().unwrap_or_default())
                        .into_any_element(),
                );
            }
            let checked = c.checked[i];
            rows.push(
                div()
                    .id(("chooser-member", i))
                    .debug_selector(move || format!("chooser-member-{i}"))
                    .h(px(24.))
                    .px_1()
                    .when(m.group.is_some(), |r| r.pl_5())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .rounded(metrics::control_radius())
                    .when(i == c.selected, |r| r.bg(p.selected))
                    .child(Checkbox::new(("chooser-box", i)).checked(checked))
                    .child(crate::icons::icon(icon(m.kind), metrics::ICON, cx))
                    .child(div().flex_shrink_0().child(m.label.clone()))
                    .when(!m.detail.is_empty(), |r| {
                        r.child(div().min_w_0().truncate().text_color(p.fg_secondary).child(format!(": {}", m.detail)))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(c) = this.chooser.as_mut() {
                                c.selected = i;
                                c.toggle(i);
                            }
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
        }
        let (ready, all) = (c.ready(), c.all());
        let some = !all && c.checked.iter().any(|c| *c);
        let title = if c.info.class_name.is_empty() {
            c.info.what.title().to_owned()
        } else {
            format!("{} \u{2013} {}", c.info.what.title(), c.info.class_name)
        };
        Some(
            div()
                .id("chooser-dialog")
                .debug_selector(|| "chooser-dialog".to_owned())
                .track_focus(&c.focus)
                .key_context("MemberChooser")
                .on_key_down(cx.listener(Self::chooser_key))
                .occlude()
                .absolute()
                .top(metrics::titlebar())
                .left_0()
                .right_0()
                .mx_auto()
                .w(px(520.))
                .max_h(px(480.))
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .bg(p.island)
                .text_size(metrics::fs_ui())
                .shadow_md()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .children((!c.info.replaces.is_empty()).then(|| {
                    div()
                        .text_color(p.fg_secondary)
                        .child(format!("Replaces the existing {}", c.info.replaces.join(" and ")))
                }))
                .child(
                    div()
                        .id("chooser-all")
                        .debug_selector(|| "chooser-all".to_owned())
                        .h(px(24.))
                        .px_1()
                        .flex()
                        .items_center()
                        .border_b_1()
                        .border_color(p.border)
                        .child(Checkbox::new("chooser-all-box").label("Select All").checked(all).indeterminate(some))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                if let Some(c) = this.chooser.as_mut() {
                                    let on = !c.all();
                                    c.set_all(on);
                                }
                                cx.notify();
                            }),
                        ),
                )
                .child(div().id("chooser-members").flex().flex_col().overflow_y_scroll().children(rows))
                .children(c.error.clone().map(|e| div().text_color(p.danger).child(e)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            div().debug_selector(|| "chooser-ok".to_owned()).child(
                                Button::new("chooser-ok")
                                    .small()
                                    .primary()
                                    .label("OK")
                                    .disabled(!ready)
                                    .on_click(cx.listener(|this, _, window, cx| this.chooser_submit(window, cx))),
                            ),
                        )
                        .child(
                            div().debug_selector(|| "chooser-cancel".to_owned()).child(
                                Button::new("chooser-cancel")
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| this.close_chooser(window, cx))),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn native_entries_and_the_ones_they_replace() {
        let entries = generate_entries();
        assert_eq!(entries.len(), JavaGenerate::ALL.len());
        assert_eq!(entry(&entries[4]), Some(JavaGenerate::EqualsHashCode));
        let server = lsp_types::CodeAction { title: "toString()".into(), ..Default::default() };
        assert_eq!(entry(&server), None);
        assert!(replaced("Generate Getters and Setters"));
        assert!(replaced("Generate hashCode() and equals()..."));
        assert!(replaced("Generate toString()..."));
        assert!(replaced("Override/Implement Methods..."));
        assert!(!replaced("Generate Delegate Methods..."));
        assert!(!replaced("Add unimplemented methods"));
    }
}
