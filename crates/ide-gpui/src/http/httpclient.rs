//! HTTP Client (`features/http-client`): a play icon on each request of an `.http` file sends it; the response
//! opens in an editor tab with its status, headers and body. The environment (`http-client.env.json`) chosen in
//! the tab or with Select HTTP Environment fills the `{{variables}}`; the history keeps every exchange that ran no
//! script. The play icon of a `run` line sends the requests it names, one after the other. What the tab shows can
//! be copied, an HTML response opened in the browser, and the cookies kept between requests listed and deleted.

use crate::backend::Backend;
use crate::edit::paint::syntax::LineStyles;
use crate::shell::workspace::Workspace;
use crate::ui::prompt::Level;
use crate::ui::theme::{self, metrics};
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedSender;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::{IdeResult, IpcPath, RequestId};
use ide_host::ops;
use ide_http::{HistoryEntry, HttpEnvironmentSource, HttpExchange, HttpResponse, HttpStreamEvent};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

actions!(http_client, [RunHttpRequest, SelectHttpEnvironment, ShowHttpHistory, ShowHttpCookies, ConvertToCurl]);

pub const TAB_KEY: &str = "http-response";

/// The request a response tab shows, so Run Again can send it again.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    pub text: String,
    pub index: u32,
}

/// Larger bodies are shown without colours.
const MAX_COLOURED: usize = 200_000;

/// Shortest time between two updates of a response that is arriving; what comes in between is joined.
const UPDATE_EVERY: Duration = Duration::from_millis(50);

/// What the window keeps for the HTTP client.
#[derive(Default)]
pub struct State {
    /// The environment of the requests (`None`: no environment).
    env: Option<String>,
    /// The folder whose environment files a request file uses, where it is not the closest one.
    env_dirs: HashMap<PathBuf, PathBuf>,
    /// The response tab whose events this window follows.
    subscribed: Option<EntityId>,
    /// Run Again / Environment asked for by the response tab, handled on the next render with a window.
    pub(crate) pending: Option<Source>,
    choose_pending: bool,
    open_pending: Option<PathBuf>,
    cookies_pending: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Body,
    Headers,
}

pub enum ResponseEvent {
    ClearGlobals,
    /// Send the shown request again.
    Rerun,
    /// Pick the environment.
    ChooseEnvironment,
    /// Stop the request on its way.
    Stop(RequestId),
    /// List the cookies kept between requests.
    ShowCookies,
    /// Copy what the pane shows; whether the body was cut short.
    Copy(String, bool),
    /// Write the shown response to a file the user picks.
    Save,
    /// Open the file a `>>` line saved the response to.
    OpenSaved(PathBuf),
    /// Show the HTML page in the browser.
    OpenInBrowser(String),
}

impl EventEmitter<ResponseEvent> for ResponseView {}

/// `200 OK`, the status of a gRPC call (`NOT_FOUND: no such user`), or the transport error.
pub fn status_line(exchange: &HttpExchange) -> String {
    match (&exchange.response, &exchange.entry.error) {
        (Some(HttpResponse { grpc: Some(grpc), .. }), _) if grpc.message.is_empty() => grpc.name.clone(),
        (Some(HttpResponse { grpc: Some(grpc), .. }), _) => format!("{}: {}", grpc.name, grpc.message),
        (Some(r), _) => format!("{} {} {}", r.version, r.status, r.status_text).trim().to_owned(),
        (None, Some(e)) => e.clone(),
        (None, None) => "No response".into(),
    }
}

/// Whether the server answered that it did what was asked.
pub fn succeeded(exchange: &HttpExchange) -> bool {
    exchange.response.as_ref().is_some_and(|r| match &r.grpc {
        Some(grpc) => grpc.is_ok(),
        None => r.status < 400,
    })
}

/// `1.2 KB, 35 ms`.
pub fn summary(exchange: &HttpExchange) -> String {
    let Some(r) = &exchange.response else { return String::new() };
    let size = if r.size_at_least {
        let mb = (r.size / (1024.0 * 1024.0)) as u64;
        crate::app::locale::message("more than {size} MB", "size", &mb.to_string())
    } else if r.size >= 1024.0 {
        format!("{:.1} KB", r.size / 1024.0)
    } else {
        format!("{} B", r.size as u64)
    };
    format!("{size}, {} ms{}", r.total_ms.round() as u64, if r.truncated { ", truncated" } else { "" })
}

/// The body as shown: JSON pretty printed, anything else as it came.
pub fn body_text(exchange: &HttpExchange) -> String {
    let Some(body) = exchange.response.as_ref().and_then(|r| r.body.clone()) else {
        return if exchange.response.is_some() { "(binary body)".into() } else { String::new() };
    };
    let json = exchange.response.as_ref().and_then(|r| r.content_type.as_deref()).is_some_and(|t| t.contains("json"));
    if json && let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
        return serde_json::to_string_pretty(&v).unwrap_or(body);
    }
    body
}

/// The headers as they came: a `Name: value` on each line.
pub fn headers_text(exchange: &HttpExchange) -> String {
    let headers = exchange.response.iter().flat_map(|r| &r.headers);
    headers.map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("\n")
}

/// The page of an HTML response.
pub fn html_page(exchange: &HttpExchange) -> Option<&str> {
    let response = exchange.response.as_ref()?;
    let html = response.content_type.as_deref().and_then(body_language) == Some("html");
    response.body.as_deref().filter(|body| html && !body.is_empty())
}

/// Where the bytes of a response are taken from to save them.
#[derive(Debug, PartialEq)]
enum Bytes {
    /// The history keeps them next to the exchange of this id.
    History(String),
    /// The file a `>>` line saved them to.
    File(PathBuf),
    /// The body shown is all of them.
    Text(String),
}

/// The bytes of the response, when they are still at hand. Those kept on a `remote` machine are not.
fn bytes(exchange: &HttpExchange, remote: bool) -> Option<Bytes> {
    let response = exchange.response.as_ref()?;
    if response.raw_body_saved && !remote {
        return Some(Bytes::History(exchange.entry.id.clone()));
    }
    if let Some(path) = response.saved_to.as_ref().filter(|_| !remote) {
        return Some(Bytes::File(path.clone().into_path_buf()));
    }
    response.body.clone().filter(|_| !response.truncated).map(Bytes::Text)
}

/// How a response that did not come whole ended.
fn ending(exchange: &HttpExchange) -> Option<&'static str> {
    let response = exchange.response.as_ref()?;
    if response.stopped {
        return Some("Stopped");
    }
    exchange.entry.error.as_ref().map(|_| "Incomplete")
}

/// The grammar a body of `content_type` is coloured with.
pub fn body_language(content_type: &str) -> Option<&'static str> {
    let media = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    match media.as_str() {
        "text/html" | "application/xhtml+xml" => Some("html"),
        m if m.ends_with("/json") || m.ends_with("+json") => Some("json"),
        m if m.ends_with("/xml") || m.ends_with("+xml") => Some("xml"),
        _ => None,
    }
}

/// What the scripts of the request printed: pre-request logs, then the tests, logs and error of the handlers.
/// `true` marks a failure.
pub fn script_lines(exchange: &HttpExchange) -> Vec<(bool, String)> {
    let mut lines: Vec<(bool, String)> =
        exchange.pre_script.iter().flat_map(|s| &s.logs).map(|l| (false, l.clone())).collect();
    if let Some(script) = &exchange.script {
        lines.extend(script.tests.iter().map(|t| match (&t.message, t.passed) {
            (_, true) => (false, format!("PASS  {}", t.name)),
            (Some(m), false) => (true, format!("FAIL  {} \u{b7} {m}", t.name)),
            (None, false) => (true, format!("FAIL  {}", t.name)),
        }));
        lines.extend(script.logs.iter().map(|l| (false, l.clone())));
        lines.extend(script.error.iter().map(|e| (true, format!("Error \u{b7} {e}"))));
    }
    lines
}

/// The body of an exchange as lines with their colours, kept until another one is shown.
struct Body {
    exchange: String,
    lines: Vec<String>,
    styles: Vec<LineStyles>,
}

pub struct ResponseView {
    pub source: Option<Source>,
    /// The exchange shown.
    pub exchange: Option<HttpExchange>,
    /// Every exchange of a `run`, in the order sent; empty for a single request.
    pub steps: Vec<HttpExchange>,
    /// The request on its way, for Stop.
    pub request: Option<RequestId>,
    body: Option<Body>,
    pub error: Option<String>,
    pub running: bool,
    /// The exchange shown is still arriving: its body is shown as it comes.
    pub live: bool,
    pub env: Option<String>,
    pub pane: Pane,
    pub sends: u64,
    /// The requests are sent by another machine.
    remote: bool,
    /// The lines of the body.
    list: ListState,
}

impl ResponseView {
    pub fn new() -> Self {
        Self {
            source: None,
            exchange: None,
            steps: Vec::new(),
            request: None,
            body: None,
            error: None,
            running: false,
            live: false,
            env: None,
            pane: Pane::Body,
            sends: 0,
            remote: false,
            list: ListState::new(0, ListAlignment::Top, px(200.)),
        }
    }

    /// Shows what came back: the last exchange, and the list of them when a `run` sent several.
    fn show(&mut self, result: IdeResult<Sent>, cx: &App) {
        let live = std::mem::take(&mut self.live);
        let (following, top) = (self.list.is_following_tail(), self.list.logical_scroll_top());
        (self.running, self.request) = (false, None);
        (self.exchange, self.error, self.steps) = match result {
            Ok(mut sent) => {
                let steps = if sent.exchanges.len() > 1 { sent.exchanges.clone() } else { Vec::new() };
                (sent.exchanges.pop(), sent.error, steps)
            }
            Err(e) if e.kind == ErrorKind::Cancelled => (None, Some("The request was stopped".into()), Vec::new()),
            Err(e) => (None, Some(e.message), Vec::new()),
        };
        // The reader of an event stream stays where they were; any other body starts at its top.
        let events = self.exchange.as_ref().and_then(|e| e.response.as_ref()).is_some_and(|r| {
            r.stopped || r.content_type.as_deref().is_some_and(|t| t.starts_with("text/event-stream"))
        });
        if live && events {
            self.body(cx);
            match following {
                true => self.list.scroll_to_end(),
                false => self.list.scroll_to(top),
            }
        }
    }

    /// Shows what arrived of the response on its way.
    fn receive(&mut self, request: RequestId, events: Vec<HttpStreamEvent>) {
        for event in events {
            match event {
                HttpStreamEvent::Head {
                    request: sent,
                    status,
                    status_text,
                    version,
                    headers,
                    content_type,
                    redirects,
                    ttfb_ms,
                    binary,
                } => {
                    let entry = HistoryEntry {
                        id: format!("live-{}", request.0),
                        time_ms: 0.0,
                        name: sent.name.clone(),
                        method: sent.method.clone(),
                        url: sent.url.clone(),
                        status: Some(status),
                        total_ms: Some(ttfb_ms),
                        grpc_status: None,
                        file: None,
                        error: None,
                    };
                    let response = HttpResponse {
                        status,
                        status_text,
                        version,
                        headers,
                        content_type,
                        redirects,
                        body: (!binary).then(String::new),
                        size: 0.0,
                        size_at_least: false,
                        truncated: false,
                        saved_to: None,
                        raw_body_saved: false,
                        stopped: false,
                        ttfb_ms,
                        total_ms: ttfb_ms,
                        grpc: None,
                    };
                    self.body = Some(Body { exchange: entry.id.clone(), lines: Vec::new(), styles: Vec::new() });
                    self.exchange = Some(HttpExchange {
                        entry,
                        request: *sent,
                        response: Some(response),
                        script: None,
                        pre_script: None,
                    });
                    self.live = true;
                    self.list.reset(0);
                    self.list.set_follow_mode(FollowMode::Tail);
                }
                HttpStreamEvent::Chunk { text, size, truncated, elapsed_ms } => {
                    let Some(response) = self.exchange.as_mut().filter(|_| self.live).and_then(|e| e.response.as_mut())
                    else {
                        continue;
                    };
                    (response.size, response.truncated, response.total_ms) = (size, truncated, elapsed_ms);
                    match text {
                        Some(text) => {
                            response.body.get_or_insert_default().push_str(&text);
                            let body = self.body.as_mut().expect("made with the head");
                            let old = body.lines.len();
                            append(&mut body.lines, &text);
                            let kept = old.saturating_sub(1);
                            self.list.splice(kept..old, body.lines.len() - kept);
                        }
                        // Bytes that turned out to be no text.
                        None if !truncated && size > 0.0 && response.body.as_deref() == Some("") => {
                            response.body = None;
                        }
                        None => {}
                    }
                }
            }
        }
    }

    /// The lines of the shown body and their colours.
    pub fn body(&mut self, cx: &App) -> (&[String], &[LineStyles]) {
        let id = self.exchange.as_ref().map(|e| e.entry.id.clone()).unwrap_or_default();
        if self.body.as_ref().is_none_or(|b| b.exchange != id) {
            let text = self.exchange.as_ref().map(body_text).unwrap_or_default();
            let lines: Vec<String> = text.lines().map(str::to_owned).collect();
            let language = self
                .exchange
                .as_ref()
                .and_then(|e| e.response.as_ref()?.content_type.as_deref())
                .and_then(body_language)
                .filter(|_| text.len() <= MAX_COLOURED);
            let styles = language.map(|l| crate::edit::paint::syntax::line_styles(l, &lines, cx)).unwrap_or_default();
            self.list.set_follow_mode(FollowMode::Normal);
            self.list.reset(lines.len());
            self.body = Some(Body { exchange: id, lines, styles });
        }
        let body = self.body.as_ref().expect("made above");
        (&body.lines, &body.styles)
    }

    /// Copy in the toolbar: what the pane shows; none when there is nothing to copy.
    pub fn shown_text(&self) -> Option<String> {
        let exchange = self.exchange.as_ref()?;
        let response = exchange.response.as_ref()?;
        let text = match self.pane {
            Pane::Body if self.live => response.body.clone()?,
            Pane::Body => response.body.as_ref().map(|_| body_text(exchange))?,
            Pane::Headers => headers_text(exchange),
        };
        Some(text).filter(|text| !text.is_empty())
    }

    /// Whether the pane shows something to copy.
    fn copyable(&self) -> bool {
        self.exchange.as_ref().and_then(|e| e.response.as_ref()).is_some_and(|r| match self.pane {
            Pane::Body => r.body.as_ref().is_some_and(|b| !b.is_empty()),
            Pane::Headers => !r.headers.is_empty(),
        })
    }

    /// Whether [`bytes`] has something for `exchange`, asked on every frame.
    fn savable(&self, exchange: &HttpExchange) -> bool {
        exchange.response.as_ref().is_some_and(|r| {
            (!self.remote && (r.raw_body_saved || r.saved_to.is_some())) || (r.body.is_some() && !r.truncated)
        })
    }

    pub fn title(&self) -> String {
        match &self.exchange {
            Some(e) => format!("Response: {}", e.entry.name.clone().unwrap_or_else(|| e.entry.method.clone())),
            None => "Response".into(),
        }
    }
}

/// Puts `text` after what `lines` hold; the last line is the one still being written.
fn append(lines: &mut Vec<String>, text: &str) {
    for (i, part) in text.split('\n').enumerate() {
        if i > 0 {
            if let Some(ended) = lines.last_mut().filter(|l| l.ends_with('\r')) {
                ended.pop();
            }
            lines.push(part.to_owned());
        } else if let Some(last) = lines.last_mut() {
            last.push_str(part);
        } else {
            lines.push(part.to_owned());
        }
    }
}

impl Default for ResponseView {
    fn default() -> Self {
        Self::new()
    }
}

/// An icon button of the response's toolbar.
fn tool(id: &'static str, icon: &'static str, tip: &'static str, cx: &App) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .small()
        .ghost()
        .child(crate::ui::icons::icon(icon, metrics::ICON, cx))
        .tooltip(crate::app::locale::text(tip))
}

impl Render for ResponseView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let env = self.env.clone().unwrap_or_else(|| "No Environment".into());
        let run = match self.request.filter(|_| self.running) {
            Some(request) => Button::new("http-stop")
                .debug_selector(|| "http-stop".into())
                .small()
                .label(crate::app::locale::text("Stop"))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(ResponseEvent::Stop(request)))),
            None => Button::new("http-rerun")
                .debug_selector(|| "http-rerun".into())
                .small()
                .label(crate::app::locale::text("Run Again"))
                .disabled(self.source.is_none())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ResponseEvent::Rerun))),
        };
        let page = !self.live && self.exchange.as_ref().is_some_and(|e| html_page(e).is_some());
        let truncated = self.pane == Pane::Body
            && self.exchange.as_ref().and_then(|e| e.response.as_ref()).is_some_and(|r| r.truncated);
        let copy = if self.pane == Pane::Body { "Copy Response Body" } else { "Copy Response Headers" };
        let view = div()
            .ml_auto()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .when(page, |d| {
                d.child(tool("http-open-page", "toolwindow-remote-host", "Open in Browser", cx).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(page) = this.exchange.as_ref().and_then(html_page).map(str::to_owned) {
                            cx.emit(ResponseEvent::OpenInBrowser(page));
                        }
                    },
                )))
            })
            .child(tool("http-copy", "copy", copy, cx).disabled(!self.copyable()).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(text) = this.shown_text() {
                        cx.emit(ResponseEvent::Copy(text, truncated));
                    }
                },
            )))
            .child(
                tool("http-save", "download", "Save Response\u{2026}", cx)
                    .disabled(self.live || self.exchange.as_ref().is_none_or(|e| !self.savable(e)))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ResponseEvent::Save))),
            )
            .children([Pane::Body, Pane::Headers].map(|pane| {
                let label = if pane == Pane::Body { "Body" } else { "Headers" };
                Button::new(label)
                    .small()
                    .when(self.pane == pane, |b| b.primary())
                    .when(self.pane != pane, |b| b.ghost())
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pane = pane;
                        cx.notify();
                    }))
            }));
        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .child(run)
            .child(
                Button::new("http-env")
                    .debug_selector(|| "http-env".into())
                    .small()
                    .ghost()
                    .label(format!("Environment: {env}"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ResponseEvent::ChooseEnvironment))),
            )
            .child(
                Button::new("http-clear-globals")
                    .small()
                    .ghost()
                    .label("Clear globals")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ResponseEvent::ClearGlobals))),
            )
            .child(
                Button::new("http-cookies")
                    .debug_selector(|| "http-cookies".into())
                    .small()
                    .ghost()
                    .label(crate::app::locale::text("Cookies"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ResponseEvent::ShowCookies))),
            )
            .child(view);
        let shown = self.exchange.as_ref().map(|e| e.entry.id.clone());
        let steps: Vec<AnyElement> =
            self.steps
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let failed = !succeeded(e) || script_lines(e).iter().any(|l| l.0);
                    div()
                        .id(("http-step", i))
                        .debug_selector(move || format!("http-step-{i}"))
                        .h(px(24.))
                        .px_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .rounded(metrics::control_radius())
                        .when(shown.as_ref() == Some(&e.entry.id), |d| d.bg(p.selected))
                        .hover(|d| d.bg(p.hover))
                        .child(div().flex_1().min_w_0().truncate().child(
                            e.entry.name.clone().unwrap_or_else(|| format!("{} {}", e.entry.method, e.entry.url)),
                        ))
                        .child(div().text_color(if failed { p.danger } else { p.success }).child(status_line(e)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.exchange = this.steps.get(i).cloned();
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect();
        let error = self.error.clone();
        let pane = self.pane;
        if pane == Pane::Body && self.exchange.is_some() {
            self.body(cx);
        }
        let content: AnyElement = match (&self.exchange, &self.error) {
            (None, Some(_)) => div().into_any_element(),
            (None, None) => div()
                .p_3()
                .text_color(p.fg_muted)
                .child(if self.running { "Sending the request\u{2026}" } else { "No response yet" })
                .into_any_element(),
            (Some(exchange), _) => {
                let ok = succeeded(exchange);
                let ending = if self.live { Some("Streaming") } else { ending(exchange) };
                let head = div()
                    .flex_none()
                    .px_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_family(theme::CODE_FONT)
                            .text_color(p.fg_secondary)
                            .child(format!("{} {}", exchange.request.method, exchange.request.url)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_3()
                            .child(
                                div()
                                    .debug_selector(|| "http-status".into())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if ok { p.success } else { p.danger })
                                    .child(status_line(exchange)),
                            )
                            .child(div().text_color(p.fg_muted).child(summary(exchange)))
                            .children(ending.map(|ending| {
                                div()
                                    .debug_selector(|| "http-ending".into())
                                    .text_color(if ending == "Incomplete" { p.danger } else { p.fg_muted })
                                    .child(crate::app::locale::text(ending))
                            })),
                    )
                    .children(
                        exchange
                            .entry
                            .error
                            .clone()
                            .filter(|_| exchange.response.is_some())
                            .map(|e| div().text_color(p.danger).child(e)),
                    )
                    .children(exchange.response.as_ref().and_then(|r| r.saved_to.clone()).map(|path| {
                        let path = path.into_path_buf();
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_1()
                            .text_color(p.fg_secondary)
                            .child(crate::app::locale::text("Saved to"))
                            .child(
                                div()
                                    .id("http-saved-to")
                                    .debug_selector(|| "http-saved-to".into())
                                    .text_color(p.link)
                                    .cursor_pointer()
                                    .hover(|d| d.underline())
                                    .child(path.display().to_string())
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(ResponseEvent::OpenSaved(path.clone()));
                                    })),
                            )
                    }));
                let pane: AnyElement = match pane {
                    Pane::Body if self.live && exchange.response.as_ref().is_some_and(|r| r.body.is_none()) => div()
                        .debug_selector(|| "http-body".into())
                        .px_3()
                        .text_color(p.fg_muted)
                        .child(crate::app::locale::text("Receiving binary response"))
                        .into_any_element(),
                    Pane::Body => {
                        let this = cx.entity();
                        let row = move |i: usize, _: &mut Window, cx: &mut App| {
                            let Some(body) = &this.read(cx).body else { return div().into_any_element() };
                            let line = body.lines.get(i).cloned().unwrap_or_default();
                            let text = match body.styles.get(i) {
                                Some(own) => StyledText::new(line).with_highlights(own.clone()).into_any_element(),
                                None => line.into_any_element(),
                            };
                            div().px_3().whitespace_normal().child(text).into_any_element()
                        };
                        div()
                            .debug_selector(|| "http-body".into())
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .font_family(theme::CODE_FONT)
                            .text_size(metrics::fs_ui())
                            .child(list(self.list.clone(), row).flex_1().min_h_0())
                            .into_any_element()
                    }
                    Pane::Headers => div()
                        .id("http-headers")
                        .debug_selector(|| "http-headers".into())
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_3()
                        .flex()
                        .flex_col()
                        .font_family(theme::CODE_FONT)
                        .text_size(metrics::fs_ui())
                        .children(exchange.response.iter().flat_map(|r| r.headers.iter()).map(|(k, v)| {
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .child(div().text_color(p.fg_strong).child(format!("{k}:")))
                                .child(div().text_color(p.fg).child(v.clone()))
                        }))
                        .into_any_element(),
                };
                div()
                    .size_full()
                    .py_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(head)
                    .when(exchange.script.is_some() || exchange.pre_script.is_some(), |d| {
                        d.child(
                            div()
                                .id("http-handler-results")
                                .debug_selector(|| "http-handler-results".into())
                                .flex_none()
                                .max_h(px(168.))
                                .overflow_y_scroll()
                                .px_3()
                                .text_color(p.fg_muted)
                                .child(crate::app::locale::text("Session only \u{b7} excluded from history"))
                                .children(script_lines(exchange).into_iter().map(|(failed, s)| {
                                    div().text_color(if failed { p.danger } else { p.fg }).child(s)
                                })),
                        )
                    })
                    .child(pane)
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_color(p.fg)
            .child(toolbar)
            .when(!steps.is_empty(), |d| {
                d.child(
                    div()
                        .id("http-steps")
                        .debug_selector(|| "http-steps".into())
                        .max_h(px(168.))
                        .flex_none()
                        .overflow_y_scroll()
                        .p_1()
                        .border_b_1()
                        .border_color(p.border)
                        .children(steps),
                )
            })
            .when_some(error, |d, e| {
                d.child(div().debug_selector(|| "http-error".into()).p_3().text_color(p.danger).child(e))
            })
            .child(div().flex_1().min_h_0().child(content))
    }
}

/// What a send brought back: one exchange, or those of a `run` up to the one that could not be sent.
pub struct Sent {
    pub exchanges: Vec<HttpExchange>,
    pub error: Option<String>,
}

/// One request, whose response is told to `events` while it arrives.
#[allow(clippy::too_many_arguments)]
async fn execute(
    host: &ide_host::Host,
    w: &str,
    request: RequestId,
    path: Option<IpcPath>,
    text: String,
    index: u32,
    env: Option<String>,
    env_path: Option<IpcPath>,
    overrides: Vec<(String, String)>,
    env_dir: Option<IpcPath>,
    events: &UnboundedSender<HttpStreamEvent>,
) -> IdeResult<HttpExchange> {
    let events = events.clone();
    let on_event = ops::Channel::new(move |event| {
        events.unbounded_send(event).ok();
    });
    let sent = ops::http::http_execute_stream(
        host,
        w,
        request,
        path.clone(),
        text.clone(),
        index,
        env.clone(),
        env_path.clone(),
        overrides.clone(),
        env_dir.clone(),
        on_event,
    );
    match sent.await {
        // An older remote server says so before it sends anything; after any other error the request may have been
        // sent, and is not sent again.
        Err(e) if e.message.starts_with("command http_execute_stream is not available") => {
            ops::http::http_execute(host, w, request, path, text, index, env, env_path, overrides, env_dir).await
        }
        sent => sent,
    }
}

/// Sends request `index` of `text` with `env`, or the requests its `run` line names; `request` cancels it.
pub fn send(
    backend: &Backend,
    source: Source,
    request: RequestId,
    env: Option<String>,
    env_dir: Option<PathBuf>,
    events: UnboundedSender<HttpStreamEvent>,
    cx: &App,
) -> Task<IdeResult<Sent>> {
    backend.call_trusted(cx, move |host, w| async move {
        let env_dir = env_dir.map(Into::into);
        let path = Some(source.path.clone().into());
        let run = ide_http::parse::requests(&source.text)?.get(source.index as usize).is_some_and(|r| r.kind == "run");
        if !run {
            let (text, index) = (source.text, source.index);
            let sent = execute(&host, &w, request, path, text, index, env, None, Vec::new(), env_dir, &events);
            return Ok(Sent { exchanges: vec![sent.await?], error: None });
        }
        let steps = ops::http::http_run_steps(&host, &w, request, path.clone(), source.text, source.index).await?;
        let mut exchanges = Vec::new();
        for step in steps {
            let sent = execute(
                &host,
                &w,
                request,
                Some(step.file),
                step.text,
                step.index,
                env.clone(),
                path.clone(),
                step.overrides,
                env_dir.clone(),
                &events,
            );
            match sent.await {
                Ok(exchange) => exchanges.push(exchange),
                Err(e) if exchanges.is_empty() => return Err(e),
                Err(e) if e.kind == ErrorKind::Cancelled => {
                    return Ok(Sent { exchanges, error: Some("The run was stopped".into()) });
                }
                Err(e) => return Ok(Sent { exchanges, error: Some(e.message) }),
            }
        }
        Ok(Sent { exchanges, error: None })
    })
}

/// An environment to pick: its name, the file it comes from, and the folder to remember when that is not the closest.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvChoice {
    pub env: String,
    pub file: String,
    pub dir: Option<PathBuf>,
}

pub fn env_choices(sources: &[HttpEnvironmentSource]) -> Vec<EnvChoice> {
    let choice = |n: usize, s: &HttpEnvironmentSource, env: &String| EnvChoice {
        env: env.clone(),
        file: s.label.clone(),
        dir: (n > 0).then(|| s.dir.clone().into_path_buf()),
    };
    sources.iter().enumerate().flat_map(|(n, s)| s.environments.iter().map(move |env| choice(n, s, env))).collect()
}

/// The request on `line` of `text`.
fn request_at(text: &str, line: u32) -> IdeResult<Option<u32>> {
    let found = ide_http::parse::requests(text)?
        .into_iter()
        .find(|r| r.kind != "run" && (r.start_line..=r.end_line).contains(&line));
    Ok(found.map(|r| r.index))
}

/// The request whose block holds `line` of `text`, or the last one above it.
fn request_above(text: &str, line: u32) -> IdeResult<Option<u32>> {
    let found = ide_http::parse::requests(text)?.into_iter().filter(|r| r.kind != "run" && r.start_line <= line);
    Ok(found.max_by_key(|r| r.start_line).map(|r| r.index))
}

impl Workspace {
    /// Does what the response tab or a play icon asked for since the last frame.
    pub(crate) fn http_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity();
        if let Some(source) = self.http.pending.take() {
            let me = me.clone();
            window.defer(cx, move |window, cx| me.update(cx, |this, cx| this.http_send(source, window, cx)));
        }
        if std::mem::take(&mut self.http.cookies_pending) {
            let backend = self.backend().clone();
            window.defer(cx, move |window, cx| {
                crate::http::httpcookies::open(backend, window, cx);
            });
        }
        if let Some(path) = self.http.open_pending.take() {
            let me = me.clone();
            window.defer(cx, move |window, cx| me.update(cx, |this, cx| this.open_file(path, None, window, cx)));
        }
        if std::mem::take(&mut self.http.choose_pending) {
            window.defer(cx, move |window, cx| me.update(cx, |this, cx| this.http_choose_environment(window, cx)));
        }
    }

    /// The response tab of the HTTP client, opened (and brought to the front) on first use.
    fn http_view(&mut self, cx: &mut Context<Self>) -> Entity<ResponseView> {
        let (env, remote) = (self.http.env.clone(), self.backend().is_remote());
        let make = |cx: &mut Context<crate::edit::editor::EditorArea>| {
            cx.new(|_| {
                let mut v = ResponseView::new();
                (v.env, v.remote) = (env, remote);
                v
            })
            .into()
        };
        let view = self.editors().clone().update(cx, |a, cx| a.open_extra(TAB_KEY, "Response", "file-http", make, cx));
        let view: Entity<ResponseView> = view.downcast().expect("the response view");
        if self.http.subscribed.as_ref() != Some(&view.entity_id()) {
            self.http.subscribed = Some(view.entity_id());
            cx.subscribe(&view, |this, view, event: &ResponseEvent, cx| match event {
                ResponseEvent::ClearGlobals => {
                    let task = this.backend().call_trusted(cx, |host, w| async move {
                        host.project(&w)?.http_globals.lock().clear();
                        Ok(())
                    });
                    this.backend().report("Cannot clear the global variables: {error}", task, cx);
                }
                ResponseEvent::Rerun => {
                    if let Some(source) = view.read(cx).source.clone() {
                        this.http.pending = Some(source);
                        cx.notify();
                    }
                }
                ResponseEvent::ChooseEnvironment => {
                    this.http.choose_pending = true;
                    cx.notify();
                }
                ResponseEvent::Stop(request) => this.backend().host.cancel_request(*request),
                ResponseEvent::ShowCookies => {
                    this.http.cookies_pending = true;
                    cx.notify();
                }
                ResponseEvent::Copy(text, truncated) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    if *truncated {
                        this.notify(Level::Info, crate::app::locale::text("Copied the response body (truncated)"), cx);
                    }
                }
                ResponseEvent::Save => this.http_save(&view, cx),
                ResponseEvent::OpenSaved(path) => {
                    this.http.open_pending = Some(path.clone());
                    cx.notify();
                }
                ResponseEvent::OpenInBrowser(page) => this.http_open_page(page.clone(), cx),
            })
            .detach();
        }
        view
    }

    /// Save Response: writes the bytes of the shown response to a file the user picks.
    fn http_save(&mut self, view: &Entity<ResponseView>, cx: &mut Context<Self>) {
        let view = view.read(cx);
        let Some(exchange) = &view.exchange else { return };
        let (Some(bytes), Some(response)) = (bytes(exchange, view.remote), &exchange.response) else { return };
        let name =
            ide_http::filename::suggested(&exchange.request.url, &response.headers, response.content_type.as_deref());
        let dir = self.backend().host.project(&self.backend().window).map(|p| p.root.to_path_buf());
        let dir = dir.ok().filter(|_| !view.remote).unwrap_or_else(std::env::temp_dir);
        let asked = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = asked.await else { return };
            let target = path.clone();
            let write = this.update(cx, |this, cx| {
                this.backend().call_trusted(cx, move |host, w| async move {
                    match bytes {
                        Bytes::History(id) => {
                            ops::http::http_save_response(&host, &w, id, target.into()).await.map(drop)
                        }
                        Bytes::File(from) => {
                            // Copying a file onto itself would empty it.
                            let copy = move || match from == target {
                                true => Ok(()),
                                false => std::fs::copy(from, target).map(drop).map_err(Into::into),
                            };
                            host.blocking(copy).await
                        }
                        Bytes::Text(text) => {
                            host.blocking(move || std::fs::write(target, text).map_err(Into::into)).await
                        }
                    }
                })
            });
            let Ok(write) = write else { return };
            let written = write.await;
            this.update(cx, |this, cx| match written {
                Ok(()) => {
                    let text = crate::app::locale::message(
                        "The response is saved to {path}",
                        "path",
                        &path.display().to_string(),
                    );
                    this.notify(Level::Info, text, cx);
                }
                Err(e) => {
                    let text = crate::app::locale::message("Cannot save the response: {error}", "error", &e.message);
                    this.notify(Level::Error, text, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Serves an HTML response from the built-in web server of this machine and opens it in the browser.
    fn http_open_page(&mut self, page: String, cx: &mut Context<Self>) {
        let url = self.backend().call(cx, |host, _| async move { host.web.html_url(page).await });
        cx.spawn(async move |this, cx| {
            let url = url.await;
            this.update(cx, |this, cx| match url {
                Ok(url) => cx.open_url(&url),
                Err(e) => this.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Sends a request of an `.http` file with the chosen environment and shows the response.
    pub fn http_send(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.http_view(cx);
        let env = self.http.env.clone();
        let env_dir = self.http.env_dirs.get(&source.path).cloned();
        let request = RequestId::next();
        let previous = view.update(cx, |v, cx| {
            (v.source, v.running, v.error, v.env) = (Some(source.clone()), true, None, env.clone());
            v.live = false;
            v.steps.clear();
            v.sends += 1;
            cx.notify();
            v.request.replace(request)
        });
        // Its answer would be ignored: a newer request replaces it.
        if let Some(previous) = previous {
            self.backend().host.cancel_request(previous);
        }
        let sent = view.read(cx).sends;
        let (events, mut arriving) = futures::channel::mpsc::unbounded();
        let task = send(self.backend(), source, request, env, env_dir, events, cx);
        let view = view.downgrade();
        let (live, host) = (view.clone(), self.backend().host.clone());
        cx.spawn(async move |_, cx| {
            while let Some(first) = arriving.next().await {
                // An answer that is complete by then is shown at once, as it ends up.
                cx.background_executor().timer(UPDATE_EVERY).await;
                let mut events = vec![first];
                while let Ok(event) = arriving.try_recv() {
                    events.push(event);
                }
                let shown = live.update(cx, |v, cx| {
                    if v.sends == sent && v.running {
                        v.receive(request, events);
                        cx.notify();
                    }
                    v.sends == sent
                });
                // Closed, or showing something else: a stream without an end would go on unseen.
                if !shown.unwrap_or(false) {
                    host.cancel_request(request);
                    return;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let title = view.update(cx, |v, cx| {
                if v.sends != sent {
                    return None;
                }
                v.show(result, cx);
                cx.notify();
                Some(v.title())
            });
            let Ok(Some(title)) = title else { return };
            this.update(cx, |this, cx| {
                this.editors().clone().update(cx, |a, cx| a.set_extra_title(TAB_KEY, title, cx))
            })
            .ok();
        })
        .detach();
    }

    /// The request file the HTTP client's actions are about: the one in front, else the one of the response tab.
    fn http_file(&self, cx: &App) -> Option<PathBuf> {
        let editors = self.editors().read(cx);
        editors
            .active()
            .map(|v| v.read(cx).path.clone())
            .filter(|p| p.extension().is_some_and(|e| e == "http" || e == "rest"))
            .or_else(|| {
                let view = editors.extra(TAB_KEY)?.downcast::<ResponseView>().ok()?;
                view.read(cx).source.as_ref().map(|s| s.path.clone())
            })
    }

    /// Select HTTP Environment: the environments of the request file in front (or of the project), those of the
    /// closest environment file first. Picking one of another file uses that file for this request file.
    pub fn http_choose_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.http_file(cx);
        let ask = path.clone();
        let task = self.backend().call_trusted(cx, move |host, w| async move {
            ops::http::http_environment_sources(&host, &w, ask.map(Into::into)).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let sources = match task.await {
                Ok(sources) => sources,
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.notify(Level::Error, format!("HTTP environments: {}", e.message), cx)
                    })
                    .ok();
                    return;
                }
            };
            this.update_in(cx, |this, window, cx| {
                for (s, e) in sources.iter().filter_map(|s| Some((s, s.error.as_ref()?))) {
                    this.notify(Level::Warning, format!("{}: {e}", s.label), cx);
                }
                let choices = env_choices(&sources);
                let mut items = vec![crate::ui::chooser::Item::new("No Environment")];
                items.extend(
                    choices.iter().map(|c| crate::ui::chooser::Item::new(c.env.clone()).detail(c.file.clone())),
                );
                let me = cx.weak_entity();
                this.chooser().clone().update(cx, |c, cx| {
                    c.show(
                        "HTTP Environment",
                        "Environment",
                        items,
                        false,
                        move |picked, _, cx| {
                            let crate::ui::chooser::Picked::Item(i) = picked else { return };
                            let choice = i.checked_sub(1).and_then(|i| choices.get(i).cloned());
                            me.update(cx, |this, cx| {
                                if let Some(path) = &path {
                                    match choice.as_ref().and_then(|c| c.dir.clone()) {
                                        Some(dir) => this.http.env_dirs.insert(path.clone(), dir),
                                        None => this.http.env_dirs.remove(path),
                                    };
                                }
                                this.set_http_env(choice.map(|c| c.env), cx)
                            })
                            .ok();
                        },
                        window,
                        cx,
                    )
                });
            })
            .ok();
        })
        .detach();
    }

    pub fn set_http_env(&mut self, env: Option<String>, cx: &mut Context<Self>) {
        if self.http.env == env {
            return;
        }
        self.http.env = env.clone();
        if let Some(plugins) = self.backend().plugins() {
            plugins.set_http_environment(&self.backend().window, env.as_deref());
        }
        let path = self.http_file(cx).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let change = ide_plugin::HttpEnvironmentChangedEvent { path, environment: env.clone() };
        self.post_plugin_event(ide_plugin::WorkbenchEvent::HttpEnvironmentChanged(change), cx);
        if let Some(view) = self.editors().read(cx).extra(TAB_KEY)
            && let Ok(view) = view.downcast::<ResponseView>()
        {
            view.update(cx, |v, cx| {
                v.env = env;
                cx.notify();
            });
        }
        cx.notify();
    }

    pub fn http_env(&self) -> Option<&str> {
        self.http.env.as_deref()
    }

    /// Convert to cURL and Copy: the request at the caret, with its variables filled in.
    /// Run HTTP Request at Caret: the request the caret is in, else the nearest one above it.
    pub fn http_run_at_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.editors().read(cx).active().filter(|v| v.read(cx).language == "http").cloned();
        let Some(view) = view else { return };
        let (path, text, line) = {
            let v = view.read(cx);
            (v.path.clone(), v.text(cx), v.cursor(cx).line)
        };
        match request_above(&text, line) {
            Ok(Some(index)) => self.http_send(Source { path, text, index }, window, cx),
            Ok(None) => self.notify(Level::Info, crate::app::locale::text("No HTTP request at the caret"), cx),
            Err(e) => self.notify(Level::Error, e.message, cx),
        }
    }

    pub fn http_copy_curl(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.editors().read(cx).active() else { return };
        let (path, text, line) = {
            let v = view.read(cx);
            (v.path.clone(), v.text(cx), v.cursor(cx).line)
        };
        let index = match request_at(&text, line) {
            Ok(Some(index)) => index,
            Ok(None) => return self.notify(Level::Info, crate::app::locale::text("No HTTP request at the caret"), cx),
            Err(e) => return self.notify(Level::Error, e.message, cx),
        };
        let env = self.http.env.clone();
        let env_dir = self.http.env_dirs.get(&path).cloned().map(Into::into);
        let task = self.backend().call_trusted(cx, move |host, w| async move {
            ops::http::http_curl(&host, &w, Some(path.into()), text, index, env, env_dir).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(command) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(command));
                    this.notify(Level::Info, crate::app::locale::text("The cURL command is in the clipboard"), cx);
                }
                Err(e) => this.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Show HTTP Requests History: a past exchange opens in the response tab.
    pub fn http_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.backend().call_trusted(cx, |host, w| async move { ops::http::http_history(&host, &w).await });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(entries) = task.await else { return };
            this.update_in(cx, |this, window, cx| {
                let items = entries
                    .iter()
                    .map(|e| {
                        let status = e.grpc_status.clone().or_else(|| e.status.map(|s| s.to_string()));
                        let status = status.or_else(|| e.error.clone()).unwrap_or_default();
                        crate::ui::chooser::Item::new(format!("{} {}", e.method, e.url)).detail(status)
                    })
                    .collect();
                let ids: Vec<String> = entries.iter().map(|e| e.id.clone()).collect();
                let me = cx.weak_entity();
                this.chooser().clone().update(cx, |c, cx| {
                    c.show(
                        "HTTP Requests History",
                        "Request",
                        items,
                        false,
                        move |picked, window, cx| {
                            if let crate::ui::chooser::Picked::Item(i) = picked {
                                let id = ids[i].clone();
                                me.update(cx, |this, cx| this.http_show_history(id, window, cx)).ok();
                            }
                        },
                        window,
                        cx,
                    )
                });
            })
            .ok();
        })
        .detach();
    }

    fn http_show_history(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.http_view(cx);
        let (fetch, live) = view.update(cx, |v, _| {
            v.sends += 1;
            (v.sends, v.request.filter(|_| std::mem::take(&mut v.live)))
        });
        // Nothing shows it any more; what arrived is kept in the history.
        if let Some(live) = live {
            self.backend().host.cancel_request(live);
        }
        let task = self
            .backend()
            .call_trusted(cx, move |host, w| async move { ops::http::http_history_get(&host, &w, id).await });
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            view.update(cx, |v, cx| {
                if v.sends != fetch {
                    return;
                }
                match result {
                    Ok(exchange) => (v.exchange, v.source, v.error) = (Some(exchange), None, None),
                    Err(e) => v.error = Some(e.message),
                }
                v.steps.clear();
                (v.running, v.request) = (false, None);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_http::{HistoryEntry, HttpResponse, PreparedRequest};

    fn exchange(body: &str, content_type: &str) -> HttpExchange {
        HttpExchange {
            entry: HistoryEntry {
                id: "1".into(),
                time_ms: 0.0,
                name: None,
                method: "GET".into(),
                url: "http://x".into(),
                status: Some(200),
                total_ms: Some(12.4),
                grpc_status: None,
                file: None,
                error: None,
            },
            request: PreparedRequest {
                name: None,
                method: "GET".into(),
                url: "http://x".into(),
                headers: Vec::new(),
                body: None,
            },
            response: Some(HttpResponse {
                status: 200,
                status_text: "OK".into(),
                version: "HTTP/1.1".into(),
                headers: vec![("content-type".into(), content_type.into())],
                content_type: Some(content_type.into()),
                redirects: Vec::new(),
                body: Some(body.into()),
                size: 2048.0,
                size_at_least: false,
                truncated: false,
                saved_to: None,
                raw_body_saved: false,
                stopped: false,
                ttfb_ms: 5.0,
                total_ms: 12.4,
                grpc: None,
            }),
            script: None,
            pre_script: None,
        }
    }

    #[test]
    fn script_results_list_logs_then_tests_and_mark_failures() {
        let mut e = exchange("", "text/plain");
        e.pre_script = Some(ide_http::HttpPreScriptResult { logs: vec!["signed".into()] });
        let test = |name: &str, passed, message: Option<&str>| ide_http::HttpScriptTest {
            name: name.into(),
            passed,
            message: message.map(Into::into),
        };
        e.script = Some(ide_http::HttpScriptResult {
            tests: vec![test("ok", true, None), test("bad", false, Some("oops"))],
            logs: vec!["done".into()],
            error: None,
        });
        let lines = script_lines(&e);
        assert_eq!(
            lines,
            [
                (false, "signed".to_owned()),
                (false, "PASS  ok".into()),
                (true, "FAIL  bad \u{b7} oops".into()),
                (false, "done".into())
            ]
        );
    }

    #[test]
    fn copy_takes_what_the_pane_shows() {
        let mut view = ResponseView::new();
        assert_eq!(view.shown_text(), None);
        view.exchange = Some(exchange("{\"a\":1}", "application/json"));
        assert_eq!(view.shown_text().as_deref(), Some("{\n  \"a\": 1\n}"));
        view.pane = Pane::Headers;
        view.exchange.as_mut().unwrap().response.as_mut().unwrap().headers.push(("X-A".into(), "b: c".into()));
        assert_eq!(view.shown_text().as_deref(), Some("content-type: application/json\nX-A: b: c"));
        view.pane = Pane::Body;
        view.exchange = Some(exchange("", "text/plain"));
        assert_eq!(view.shown_text(), None);
        // "(binary body)" is no body.
        view.exchange.as_mut().unwrap().response.as_mut().unwrap().body = None;
        assert_eq!(view.shown_text(), None);
    }

    #[test]
    fn a_cut_response_is_saved_only_from_its_whole_bytes() {
        let mut e = exchange("text", "text/plain");
        assert_eq!(bytes(&e, true), Some(Bytes::Text("text".into())));
        e.response.as_mut().unwrap().truncated = true;
        assert_eq!(bytes(&e, false), None);
        e.response.as_mut().unwrap().raw_body_saved = true;
        assert_eq!(bytes(&e, false), Some(Bytes::History("1".into())));
        assert_eq!(bytes(&e, true), None, "they are on the other machine");
    }

    #[test]
    fn lines_grow_with_the_text_that_arrives() {
        let mut lines = Vec::new();
        for part in ["da", "ta: 1\r", "\n\nda", "ta: 2\n"] {
            append(&mut lines, part);
        }
        assert_eq!(lines, ["data: 1", "", "data: 2", ""]);
    }

    #[test]
    fn only_html_responses_are_pages() {
        assert_eq!(html_page(&exchange("<p>1</p>", "text/html; charset=utf-8")), Some("<p>1</p>"));
        assert_eq!(html_page(&exchange("{}", "application/json")), None);
        assert_eq!(html_page(&exchange("", "text/html")), None);
    }

    #[test]
    fn json_xml_and_html_bodies_are_coloured() {
        assert_eq!(body_language("application/problem+json; charset=utf-8"), Some("json"));
        assert_eq!(body_language("text/html;charset=utf-8"), Some("html"));
        assert_eq!(body_language("application/soap+xml"), Some("xml"));
        assert_eq!(body_language("text/plain"), None);
    }

    #[test]
    fn a_grpc_call_shows_its_own_status() {
        let mut e = exchange("{}", "application/json");
        assert!(succeeded(&e));
        let grpc = |code, name: &str, message: &str| ide_http::grpc::GrpcStatus {
            code,
            name: name.into(),
            message: message.into(),
        };
        e.response.as_mut().unwrap().grpc = Some(grpc(5, "NOT_FOUND", "no such user"));
        assert_eq!((status_line(&e).as_str(), succeeded(&e)), ("NOT_FOUND: no such user", false));
        e.response.as_mut().unwrap().grpc = Some(grpc(0, "OK", ""));
        assert_eq!((status_line(&e).as_str(), succeeded(&e)), ("OK", true));
    }

    #[test]
    fn only_an_environment_of_a_farther_file_remembers_its_folder() {
        let source = |dir: &str, envs: &[&str]| HttpEnvironmentSource {
            dir: PathBuf::from(dir).into(),
            label: format!("{dir}/http-client.env.json"),
            environments: envs.iter().map(|e| (*e).to_owned()).collect(),
            error: None,
        };
        let found = env_choices(&[source("a/b", &["dev", "prod"]), source("a", &["dev"])]);
        let got: Vec<_> = found.iter().map(|c| (c.env.as_str(), c.dir.is_some())).collect();
        assert_eq!(got, [("dev", false), ("prod", false), ("dev", true)]);
    }

    #[test]
    fn the_caret_picks_the_request_around_it() {
        let text = "### a\nGET http://x/a\nAccept: */*\n\n### b\nPOST http://x/b\n\n{}\n";
        assert_eq!(request_at(text, 2).unwrap(), Some(0));
        assert_eq!(request_at(text, 7).unwrap(), Some(1));
    }

    #[test]
    fn json_bodies_are_pretty_and_the_summary_has_size_and_time() {
        let e = exchange("{\"a\":1}", "application/json");
        assert_eq!(body_text(&e), "{\n  \"a\": 1\n}");
        assert_eq!(status_line(&e), "HTTP/1.1 200 OK");
        assert_eq!(summary(&e), "2.0 KB, 12 ms");
        let mut endless = e.clone();
        let response = endless.response.as_mut().unwrap();
        (response.size, response.size_at_least) = (268_500_000.0, true);
        assert_eq!(summary(&endless), "more than 256 MB, 12 ms");
        assert_eq!(body_text(&exchange("plain", "text/plain")), "plain");
    }
}
