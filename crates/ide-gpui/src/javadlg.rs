//! Change Signature and Extract Interface for Java (`ChangeSignatureDialog.tsx`, `ExtractInterfaceDialog.tsx`): the Java server
//! reads the method or class at the caret, a card over the editor edits what the web dialog edits, the server checks the
//! change and computes the edit, problems are confirmed first (`confirmation` token) and the edit is applied as one change.

use crate::editor::DocView;
use crate::prompt::{Choice, Level, Prompt};
use crate::pullup::{conflicts, fatal};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_lsp::types::{ExtractInterfaceInfo, MethodSignature, ServerRefactored, SignatureParameter};

pub struct ParamRow {
    pub kind: Entity<InputState>,
    pub name: Entity<InputState>,
    pub default: Entity<InputState>,
    pub original: i32,
}

pub struct SignatureCard {
    pub info: MethodSignature,
    pub name: Entity<InputState>,
    pub returns: Entity<InputState>,
    pub params: Vec<ParamRow>,
    pub delegate: bool,
    pub error: Option<String>,
    pub busy: bool,
    at: usize,
}

pub struct InterfaceCard {
    pub info: ExtractInterfaceInfo,
    pub name: Entity<InputState>,
    pub package: usize,
    pub checked: Vec<bool>,
    pub error: Option<String>,
    pub busy: bool,
    at: usize,
}

fn input(text: &str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).default_value(text.to_owned()))
}

fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

impl SignatureCard {
    pub fn new(info: MethodSignature, at: usize, window: &mut Window, cx: &mut App) -> Self {
        let params = info
            .parameters
            .iter()
            .map(|p| ParamRow {
                kind: input(&p.type_name, window, cx),
                name: input(&p.name, window, cx),
                default: input(&p.default_value, window, cx),
                original: p.original_index,
            })
            .collect();
        Self {
            name: input(&info.method_name, window, cx),
            returns: input(&info.return_type, window, cx),
            params,
            info,
            delegate: false,
            error: None,
            busy: false,
            at,
        }
    }

    /// The signature as edited, or why it cannot be sent.
    pub fn signature(&self, cx: &App) -> Result<MethodSignature, String> {
        let text = |e: &Entity<InputState>| e.read(cx).value().trim().to_owned();
        let (name, returns) = (text(&self.name), text(&self.returns));
        if !is_name(&name) {
            return Err("Method name is not a valid identifier".into());
        }
        if returns.is_empty() {
            return Err("Return type is not specified".into());
        }
        let mut seen = std::collections::HashSet::new();
        let mut parameters = Vec::new();
        for p in &self.params {
            let (kind, pname, default) = (text(&p.kind), text(&p.name), text(&p.default));
            if kind.is_empty() {
                return Err("Parameter type is not specified".into());
            }
            if !is_name(&pname) {
                return Err("Parameter name is not a valid identifier".into());
            }
            if !seen.insert(pname.clone()) {
                return Err("Duplicate parameter name".into());
            }
            if p.original < 0 && default.is_empty() {
                return Err("Default value is not specified for a new parameter".into());
            }
            parameters.push(SignatureParameter {
                type_name: kind,
                name: pname,
                default_value: default,
                original_index: p.original,
            });
        }
        Ok(MethodSignature { method_name: name, return_type: returns, parameters, ..self.info.clone() })
    }
}

impl InterfaceCard {
    pub fn new(info: ExtractInterfaceInfo, at: usize, window: &mut Window, cx: &mut App) -> Self {
        Self {
            name: input(&format!("I{}", info.class_name), window, cx),
            checked: vec![false; info.members.len()],
            package: 0,
            info,
            error: None,
            busy: false,
            at,
        }
    }
}

enum Next {
    Fail(String),
    Confirm(Vec<String>, String),
    Apply(ide_core::WorkspaceEdit),
}

fn next(refactored: ServerRefactored) -> Next {
    if let Some(text) = fatal(&refactored.problems) {
        return Next::Fail(text.to_owned());
    }
    let Some(edit) = refactored.edit.filter(|e| !e.files.is_empty()) else {
        return Next::Fail("Nothing to change".into());
    };
    let found = conflicts(&refactored.problems);
    match refactored.confirmation {
        Some(token) if !found.is_empty() => Next::Confirm(found, token),
        _ => Next::Apply(edit),
    }
}

impl DocView {
    pub(crate) fn start_signature(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        let at = self.state.read(cx).cursor();
        self.ask(
            |host, w, id, doc, pos| async move { ide_host::ops::lsp::lsp_signature_info(&host, &w, id, doc, pos).await },
            move |this, info, window, cx| {
                this.sig = Some(SignatureCard::new(info, at, window, cx));
                cx.notify();
            },
            window,
            cx,
        );
    }

    pub(crate) fn start_interface(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        let at = self.state.read(cx).cursor();
        self.ask(
            |host, w, id, doc, pos| async move {
                ide_host::ops::lsp::lsp_extract_interface_info(&host, &w, id, doc, pos).await
            },
            move |this, info, window, cx| {
                this.iface = Some(InterfaceCard::new(info, at, window, cx));
                cx.notify();
            },
            window,
            cx,
        );
    }

    fn card_failed(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(c) = self.sig.as_mut() {
            (c.busy, c.error) = (false, Some(text.clone()));
        }
        if let Some(c) = self.iface.as_mut() {
            (c.busy, c.error) = (false, Some(text));
        }
        cx.notify();
    }

    fn signature_submit(&mut self, token: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.sig.as_mut().filter(|c| !c.busy) else { return };
        let signature = match card.signature(cx) {
            Ok(s) => s,
            Err(e) => return self.card_failed(e, cx),
        };
        let Some(card) = self.sig.as_mut() else { return };
        (card.busy, card.error) = (true, None);
        let (at, delegate) = (card.at, card.delegate);
        self.ask_at(
            Some(at),
            move |host, w, id, doc, pos| async move {
                Ok(ide_host::ops::lsp::lsp_change_signature(&host, &w, id, doc, pos, signature, delegate, token).await)
            },
            |this, refactored, window, cx| this.card_next(refactored, true, window, cx),
            window,
            cx,
        );
    }

    fn interface_submit(&mut self, token: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.iface.as_mut().filter(|c| !c.busy) else { return };
        let name = card.name.read(cx).value().trim().to_owned();
        let members: Vec<String> = card
            .info
            .members
            .iter()
            .zip(&card.checked)
            .filter(|(_, on)| **on)
            .map(|(m, _)| m.handle_identifier.clone())
            .collect();
        if !is_name(&name) || members.is_empty() {
            return self.card_failed("Choose an interface name and at least one member".into(), cx);
        }
        let Some(destination) = card.info.packages.get(card.package).cloned() else {
            return self.card_failed("No package to put the interface in".into(), cx);
        };
        (card.busy, card.error) = (true, None);
        let at = card.at;
        self.ask_at(
            Some(at),
            move |host, w, id, doc, pos| async move {
                Ok(ide_host::ops::lsp::lsp_extract_interface(
                    &host,
                    &w,
                    id,
                    doc,
                    pos,
                    members,
                    name,
                    destination,
                    token,
                )
                .await)
            },
            |this, refactored, window, cx| this.card_next(refactored, false, window, cx),
            window,
            cx,
        );
    }

    fn card_next(
        &mut self,
        refactored: ide_core::IdeResult<ServerRefactored>,
        signature: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sig.is_none() && self.iface.is_none() {
            return;
        }
        let refactored = match refactored {
            Ok(r) => r,
            Err(e) => return self.card_failed(e.message, cx),
        };
        match next(refactored) {
            Next::Fail(text) => self.card_failed(text, cx),
            Next::Apply(edit) => self.card_apply(edit, window, cx),
            Next::Confirm(found, token) => {
                let (view, back) = (cx.entity(), cx.entity());
                let prompt = Prompt {
                    title: "Problems Detected".into(),
                    body: found.join("\n"),
                    input: None,
                    choices: vec![
                        Choice::new("Continue", move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                for card in this.sig.iter_mut() {
                                    card.busy = false;
                                }
                                for card in this.iface.iter_mut() {
                                    card.busy = false;
                                }
                                if signature {
                                    this.signature_submit(Some(token), window, cx)
                                } else {
                                    this.interface_submit(Some(token), window, cx)
                                }
                            })
                        })
                        .primary(),
                        Choice::new("Cancel", move |_, _, cx| {
                            back.update(cx, |this, cx| this.card_failed("Cancelled".into(), cx))
                        }),
                    ],
                };
                self.ask_prompt(prompt, window, cx);
            }
        }
    }

    fn card_apply(&mut self, edit: ide_core::WorkspaceEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(
            move |host, w, _, _, _| async move { Ok(ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await) },
            |this, applied, _, cx| match applied {
                Ok(()) => {
                    (this.sig, this.iface) = (None, None);
                    cx.notify();
                }
                Err(e) => this.card_failed(e.message, cx),
            },
            window,
            cx,
        );
    }

    pub(crate) fn java_card_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let shell = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .occlude()
                .absolute()
                .top(metrics::titlebar())
                .left_0()
                .right_0()
                .mx_auto()
                .w(px(560.))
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
        };
        let buttons = |ok: &'static str, cancel: &'static str, ready: bool, cx: &mut Context<Self>| {
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(div().debug_selector(move || ok.to_owned()).child(
                    Button::new(ok).small().primary().label("Refactor").disabled(!ready).on_click(cx.listener(
                        move |this, _, window, cx| {
                            if ok == "sig-ok" {
                                this.signature_submit(None, window, cx)
                            } else {
                                this.interface_submit(None, window, cx)
                            }
                        },
                    )),
                ))
                .child(div().debug_selector(move || cancel.to_owned()).child(
                    Button::new(cancel).small().label("Cancel").on_click(cx.listener(|this, _, _, cx| {
                        (this.sig, this.iface) = (None, None);
                        cx.notify();
                    })),
                ))
        };
        if let Some(c) = self.sig.as_ref() {
            let rows = c.params.iter().enumerate().map(|(i, r)| {
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(div().w(px(130.)).child(Input::new(&r.kind)))
                    .child(div().w(px(130.)).child(Input::new(&r.name)))
                    .child(div().w(px(110.)).child(Input::new(&r.default)))
                    .child(div().debug_selector(move || format!("sig-remove-{i}")).child(
                        Button::new(("sig-remove", i)).small().label("\u{d7}").on_click(cx.listener(
                            move |this, _, _, cx| {
                                if let Some(c) = this.sig.as_mut().filter(|c| i < c.params.len()) {
                                    c.params.remove(i);
                                }
                                cx.notify();
                            },
                        )),
                    ))
            });
            let ready = !c.busy;
            return Some(
                shell("sig-card")
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Change Signature of '{}'", c.info.method_name)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(div().w(px(150.)).child(Input::new(&c.returns)))
                            .child(div().flex_1().child(Input::new(&c.name))),
                    )
                    .child(
                        div().text_color(p.fg_secondary).child("Parameters: type, name, default value for a new one"),
                    )
                    .child(div().id("sig-params").flex().flex_col().gap_1().overflow_y_scroll().children(rows))
                    .child(div().debug_selector(|| "sig-add".to_owned()).child(
                        Button::new("sig-add").small().label("Add parameter").on_click(cx.listener(
                            |this, _, window, cx| {
                                if let Some(c) = this.sig.as_mut() {
                                    c.params.push(ParamRow {
                                        kind: input("", window, cx),
                                        name: input("", window, cx),
                                        default: input("", window, cx),
                                        original: -1,
                                    });
                                }
                                cx.notify();
                            },
                        )),
                    ))
                    .child(
                        div()
                            .debug_selector(|| "sig-delegate".to_owned())
                            .child(
                                Checkbox::new("sig-delegate-box")
                                    .label("Delegate via overloading method")
                                    .checked(c.delegate),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(c) = this.sig.as_mut() {
                                        c.delegate = !c.delegate;
                                    }
                                    cx.notify();
                                }),
                            ),
                    )
                    .children(c.error.clone().map(|e| div().text_color(p.danger).child(e)))
                    .child(buttons("sig-ok", "sig-cancel", ready, cx))
                    .into_any_element(),
            );
        }
        let c = self.iface.as_ref()?;
        let members = c.info.members.iter().enumerate().map(|(i, m)| {
            let label = match &m.parameters {
                Some(ps) => format!("{} {}({})", m.type_name, m.name, ps.join(", ")),
                None => format!("{} {}", m.type_name, m.name),
            };
            div()
                .id(("iface-member", i))
                .debug_selector(move || format!("iface-member-{i}"))
                .h(px(24.))
                .child(Checkbox::new(("iface-member-box", i)).label(label).checked(c.checked[i]))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(c) = this.iface.as_mut() {
                            c.checked[i] = !c.checked[i];
                        }
                        cx.notify();
                    }),
                )
        });
        let packages = c.info.packages.iter().enumerate().map(|(i, pkg)| {
            let name = serde_json::from_str::<serde_json::Value>(pkg)
                .ok()
                .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_owned))
                .unwrap_or_else(|| pkg.clone());
            div()
                .id(("iface-package", i))
                .debug_selector(move || format!("iface-package-{i}"))
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .cursor_pointer()
                .when(c.package == i, |r| r.bg(p.selected))
                .child(name)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(c) = this.iface.as_mut() {
                            c.package = i;
                        }
                        cx.notify();
                    }),
                )
        });
        let ready = !c.busy && c.checked.iter().any(|b| *b);
        Some(
            shell("iface-card")
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Extract Interface from '{}'", c.info.class_name)),
                )
                .child(Input::new(&c.name))
                .child(div().text_color(p.fg_secondary).child("Package:"))
                .child(div().flex().flex_col().max_h(px(90.)).overflow_hidden().children(packages))
                .child(div().text_color(p.fg_secondary).child("Members to declare in the interface:"))
                .child(div().id("iface-members").flex().flex_col().overflow_y_scroll().children(members))
                .children(c.error.clone().map(|e| div().text_color(p.danger).child(e)))
                .child(buttons("iface-ok", "iface-cancel", ready, cx))
                .into_any_element(),
        )
    }
}
