//! Export and import of automations as JSON.

use super::*;

/// Import .automation.md.
pub struct ImportForm {
    pub text: Entity<TextareaState>,
    pub chat_only: bool,
    pub error: Option<String>,
}

impl AgentPanel {
    pub fn automation_export(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(name) = self.automation(id).map(|a| a.name.clone()) else { return };
        let key = id.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_automation_export_markdown(&host, &w, key).await
        });
        self.automation_change(
            id.to_owned(),
            call,
            move |this, markdown: String, _| {
                if let Some(page) = this.automations_page.as_mut() {
                    page.export = Some((name, markdown));
                }
                None
            },
            cx,
        );
    }

    pub fn automation_open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(8, 20).placeholder(
                "---\nversion: 1\nname: \"Morning Triage\"\nschedule:\n  kind: cron\n  expression: \"0 9 * * MON-FRI\"\n  timeZone: \"local\"\n---\n\nCheck open PRs and CI status.",
            )
        });
        if let Some(page) = self.automations_page.as_mut() {
            page.import = Some(ImportForm { text, chat_only: false, error: None });
        }
        cx.notify();
    }

    pub fn automation_import(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.automations_page.as_mut().and_then(|p| p.import.as_mut()) else { return };
        let markdown = form.text.read(cx).value().to_string();
        if markdown.trim().is_empty() {
            form.error = Some("Paste a .automation.md template first.".into());
            cx.notify();
            return;
        }
        let chat_only = form.chat_only;
        let provider = self.provider.clone().unwrap_or_default();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_automation_import_markdown(&host, &w, markdown, chat_only, provider).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(page) = this.automations_page.as_mut() else { return };
                match result {
                    Ok(auto) => {
                        page.import = None;
                        page.tab = AutomationsTab::Schedules;
                        page.notice = Some((format!("Imported {} (paused).", auto.name), false));
                        this.load_automations(cx);
                    }
                    Err(e) => {
                        if let Some(form) = page.import.as_mut() {
                            form.error = Some(e.message);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn automation_import_view(&self, form: &ImportForm, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let panel = cx.entity();
        div()
            .id("agent-automations-import-page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .child(div().text_color(p.fg_strong).child("Import .automation.md"))
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(
                "Paste a portable .automation.md template (YAML front matter and a prompt). Imported schedules start \
                 paused so you can review them before enabling.",
            ))
            .child(div().debug_selector(|| "agent-automations-import-text".into()).child(Textarea::new(&form.text)))
            .child(
                div().debug_selector(|| "agent-automations-import-chat".into()).child(
                    Checkbox::new("agent-automations-import-chat")
                        .checked(form.chat_only)
                        .label("Import as chat-only (no repository checkout)")
                        .on_click(move |_, _, cx| {
                            panel.update(cx, |this, cx| {
                                if let Some(form) = this.automations_page.as_mut().and_then(|p| p.import.as_mut()) {
                                    form.chat_only = !form.chat_only;
                                }
                                cx.notify();
                            })
                        }),
                ),
            )
            .when_some(form.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "agent-automations-import-error".into()).text_color(p.danger).child(e))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        Button::new("agent-automations-import-run")
                            .debug_selector(|| "agent-automations-import-run".into())
                            .small()
                            .primary()
                            .label("Import Disabled")
                            .on_click(cx.listener(|this, _, _, cx| this.automation_import(cx))),
                    )
                    .child(
                        Button::new("agent-automations-import-cancel")
                            .debug_selector(|| "agent-automations-import-cancel".into())
                            .small()
                            .ghost()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(page) = this.automations_page.as_mut() {
                                    page.import = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn automation_export_view(&self, name: &str, markdown: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let text = markdown.to_owned();
        div()
            .id("agent-automations-export-page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .child(div().text_color(p.fg_strong).child(format!("Export {name}")))
            .child(
                div()
                    .debug_selector(|| "agent-automations-export-text".into())
                    .p_2()
                    .rounded(metrics::control_radius())
                    .border_1()
                    .border_color(p.border)
                    .text_size(metrics::fs_small())
                    .text_color(p.fg)
                    .child(markdown.to_owned()),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        Button::new("agent-automations-export-copy")
                            .debug_selector(|| "agent-automations-export-copy".into())
                            .small()
                            .primary()
                            .label("Copy Markdown")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                if let Some(page) = this.automations_page.as_mut() {
                                    page.export = None;
                                    page.notice = Some(("Copied the automation's Markdown.".into(), false));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("agent-automations-export-close")
                            .debug_selector(|| "agent-automations-export-close".into())
                            .small()
                            .ghost()
                            .label("Close")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(page) = this.automations_page.as_mut() {
                                    page.export = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }
}
