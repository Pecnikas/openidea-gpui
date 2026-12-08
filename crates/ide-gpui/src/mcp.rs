//! The IDE's MCP server in the native window (`features/mcp`): a tool call that changes the project asks here first
//! (Allow / Deny); the server follows the `mcpServer.enabled` setting, switched in Tools and shown in the status bar.

use crate::backend::Backend;
use crate::dialog;
use crate::theme::{self, metrics};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use ide_core::event::McpUiRequest;
use ide_host::Host;
use ide_host::mcp::service as mcp;
use ide_workspace::SettingsScope;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

actions!(mcp, [ToggleMcpServer]);

static ON: AtomicBool = AtomicBool::new(false);

/// Whether the server was last turned on (the check mark of Tools › MCP Server).
pub fn is_on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Whether the IDE settings turn the server on.
pub fn enabled(backend: &Backend) -> bool {
    backend.host.global_settings.effective().mcp_server.enabled
}

/// At start: the server follows the settings.
pub fn startup(host: &Arc<Host>) {
    ON.store(host.global_settings.effective().mcp_server.enabled, Ordering::Relaxed);
    host.mcp.apply(host);
}

/// Turns the server on or off (`mcpServer.enabled`); turning it off closes the clients' connections.
pub fn set_enabled(backend: &Backend, on: bool, cx: &App) -> Task<IdeResult<()>> {
    backend.call(cx, move |host, w| async move {
        ide_host::ops::project::settings_set(
            &host,
            &w,
            SettingsScope::Global,
            "mcpServer.enabled".into(),
            on.to_string(),
        )
        .map(|_| ON.store(on, Ordering::Relaxed))
    })
}

/// The server's state for the status bar: listening port, or why it is off.
pub fn status(backend: &Backend, cx: &App) -> Task<IdeResult<mcp::McpServerStatus>> {
    backend.call(cx, |host, w| async move { mcp::mcp_server_status(&host, &w) })
}

/// Tells the host this window shows the requests of its project (or no longer does).
pub fn set_ready(backend: &Backend, ready: bool, cx: &App) -> Task<IdeResult<()>> {
    backend.call(cx, move |host, w| async move { mcp::mcp_ui_ready(&host, &w, ready) })
}

/// The answer to request `id`; `error` goes back to the client in place of the result.
pub fn respond(backend: &Backend, id: u32, allow: bool, error: Option<String>, cx: &App) -> Task<IdeResult<()>> {
    backend.call(cx, move |host, w| async move { mcp::mcp_respond(&host, &w, id, allow, error) })
}

/// What a request the window cannot carry out yet is answered with.
pub fn unsupported(request: &McpUiRequest) -> String {
    let what = match request {
        McpUiRequest::AgentRun { .. } => "running agent commands",
        McpUiRequest::RunConfiguration { .. } => "starting run configurations",
        McpUiRequest::DebugConfiguration { .. } => "starting debug sessions",
        McpUiRequest::SetBreakpoint { .. } | McpUiRequest::RemoveBreakpoints { .. } => "changing breakpoints",
        _ => "this request",
    };
    format!("The IDE window does not support {what} over MCP yet")
}

pub enum ConfirmEvent {
    Answer(u32, bool),
}

/// The Allow / Deny dialog of one tool call.
pub struct Confirm {
    pub id: u32,
    pub client: String,
    pub tool: String,
    pub subject: String,
    pub project: String,
    pub detail: Option<String>,
    focus: FocusHandle,
}

impl EventEmitter<ConfirmEvent> for Confirm {}

impl Confirm {
    /// `None` for a request that is not a confirmation.
    pub fn new(id: u32, request: &McpUiRequest, cx: &mut Context<Self>) -> Option<Self> {
        let McpUiRequest::Confirm { client, tool, subject, project, detail, .. } = request else { return None };
        Some(Self {
            id,
            client: client.clone(),
            tool: tool.clone(),
            subject: subject.clone(),
            project: project.clone(),
            detail: detail.clone(),
            focus: cx.focus_handle(),
        })
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Confirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let client = if self.client.is_empty() { "An MCP client".to_owned() } else { self.client.clone() };
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().child(format!("{client} wants to run the tool \u{201c}{}\u{201d}.", self.tool)))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.fg_strong).child(self.subject.clone()))
            .when_some(self.detail.clone(), |d, detail| {
                d.child(
                    div()
                        .debug_selector(|| "mcp-confirm-detail".into())
                        .p_2()
                        .rounded(metrics::control_radius())
                        .bg(p.island)
                        .font_family(theme::CODE_FONT)
                        .text_size(metrics::fs_small())
                        .children(detail.lines().map(|l| div().child(l.to_owned())).collect::<Vec<_>>()),
                )
            })
            .child(
                div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!("Project: {}", self.project)),
            );
        let id = self.id;
        let deny = Button::new("mcp-deny")
            .debug_selector(|| "mcp-deny".into())
            .small()
            .label("Deny")
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfirmEvent::Answer(id, false))))
            .into_any_element();
        let allow = Button::new("mcp-allow")
            .debug_selector(|| "mcp-allow".into())
            .small()
            .primary()
            .label("Allow")
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfirmEvent::Answer(id, true))))
            .into_any_element();
        let me = cx.weak_entity();
        dialog::modal(
            "mcp-confirm",
            "Allow the MCP Tool Call?",
            px(460.),
            &self.focus,
            body,
            vec![deny, allow],
            move |_, cx| {
                me.update(cx, |_, cx| cx.emit(ConfirmEvent::Answer(id, false))).ok();
            },
            cx,
        )
        .on_key_down(cx.listener(move |_, e: &KeyDownEvent, _, cx| {
            if e.keystroke.key == "enter" {
                cx.stop_propagation();
                cx.emit(ConfirmEvent::Answer(id, true));
            }
        }))
    }
}
