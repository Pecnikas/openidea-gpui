//! Git › GitLab › Create Snippet: the editor's selection (or its whole file when nothing is
//! selected) as a snippet of the project's GitLab project, or a personal one when no account
//! serves a remote. The snippet's URL is copied to the clipboard.

use super::GitLab;
use crate::ui::prompt::{Level, Overlay};
use crate::ui::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectItem, SelectState};
use gpui_kit::*;
use ide_gitlab::SnippetFile;

#[derive(Clone)]
pub struct VisibilityItem(&'static str, SharedString);

impl SelectItem for VisibilityItem {
    type Value = &'static str;

    fn title(&self) -> SharedString {
        self.1.clone()
    }

    fn value(&self) -> &&'static str {
        &self.0
    }
}

/// What a snippet is made of: one file's name and the text taken from it.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub file_name: String,
    pub content: String,
    /// The lines (1-based, inclusive) the selection covered; none for the whole file.
    pub lines: Option<(u32, u32)>,
}

impl Source {
    /// The selection of `text` (byte range `selected`), widened to whole lines; the whole text
    /// when the selection is empty.
    pub fn new(file_name: String, text: &str, selected: std::ops::Range<usize>) -> Self {
        if selected.is_empty() || selected.end > text.len() {
            return Self { file_name, content: text.to_owned(), lines: None };
        }
        let start = text[..selected.start].rfind('\n').map_or(0, |i| i + 1);
        // A selection that ends at the start of a line does not take that line.
        let last = if text[..selected.end].ends_with('\n') { selected.end - 1 } else { selected.end };
        let end = text[last..].find('\n').map_or(text.len(), |i| last + i);
        let first_line = text[..start].matches('\n').count() as u32 + 1;
        let last_line = first_line + text[start..end].matches('\n').count() as u32;
        Self { file_name, content: text[start..end].to_owned(), lines: Some((first_line, last_line)) }
    }

    fn describe(&self) -> String {
        match self.lines {
            Some((a, b)) if a == b => format!("{}, line {a}", self.file_name),
            Some((a, b)) => format!("{}, lines {a}\u{2013}{b}", self.file_name),
            None => self.file_name.clone(),
        }
    }
}

pub struct SnippetDialog {
    gitlab: Entity<GitLab>,
    overlay: Entity<Overlay>,
    open: bool,
    source: Option<Source>,
    title: Entity<InputState>,
    visibility: Entity<SelectState<Vec<VisibilityItem>>>,
    error: Option<String>,
    busy: bool,
    focus: FocusHandle,
    task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SnippetDialog {
    pub fn new(gitlab: Entity<GitLab>, overlay: Entity<Overlay>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let items = vec![
            VisibilityItem("private", "Private".into()),
            VisibilityItem("internal", "Internal".into()),
            VisibilityItem("public", "Public".into()),
        ];
        let visibility = cx.new(|cx| SelectState::new(items, Some(IndexPath::new(0)), window, cx));
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
        let subscriptions = vec![cx.subscribe(&title, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.create(cx);
            }
        })];
        Self {
            gitlab,
            overlay,
            open: false,
            source: None,
            title,
            visibility,
            error: None,
            busy: false,
            focus: cx.focus_handle(),
            task: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn source(&self) -> Option<&Source> {
        self.source.as_ref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn title_input(&self) -> &Entity<InputState> {
        &self.title
    }

    pub fn set_visibility(&mut self, visibility: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.visibility.update(cx, |s, cx| s.set_selected_value(&visibility, window, cx));
    }

    pub fn open(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        let title = source.file_name.clone();
        self.source = Some(source);
        self.open = true;
        self.error = None;
        self.title.update(cx, |i, cx| {
            i.set_value(title, window, cx);
            i.focus(window, cx);
        });
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.task = None;
        self.busy = false;
        cx.notify();
    }

    pub fn create(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source.clone() else { return };
        if self.busy {
            return;
        }
        let title = self.title.read(cx).value().trim().to_owned();
        let visibility = self.visibility.read(cx).selected_value().copied().unwrap_or("private").to_owned();
        let files = vec![SnippetFile { file_path: source.file_name.clone(), content: source.content.clone() }];
        let gitlab = self.gitlab.read(cx);
        let task = match (&gitlab.link, gitlab.list.default_account.clone()) {
            // The destination the dialog shows, or nothing: never one the remote names now.
            (Some(shown), _) => gitlab.with_project_as(cx, shown.key(), move |client, link| async move {
                client.create_snippet(Some(&link.project), &title, &visibility, &files).await
            }),
            (None, Some(id)) => gitlab.with_account(cx, id, move |client, _| async move {
                client.create_snippet(None, &title, &visibility, &files).await
            }),
            (None, None) => {
                self.error = Some("Add a GitLab account first: Git \u{203a} GitLab \u{203a} Accounts\u{2026}".into());
                cx.notify();
                return;
            }
        };
        self.busy = true;
        self.error = None;
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(snippet) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(snippet.web_url.clone()));
                        this.overlay.update(cx, |o, cx| {
                            o.notify(
                                Level::Info,
                                format!("Snippet created; its URL is on the clipboard: {}", snippet.web_url),
                                cx,
                            )
                        });
                        this.open = false;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

impl Focusable for SnippetDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SnippetDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let p = *theme::palette(cx);
        let row = |label: &'static str, field: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(80.)).text_color(p.fg_secondary).child(label))
                .child(div().flex_1().child(field))
        };
        let target = match &self.gitlab.read(cx).link {
            Some(link) => format!("A snippet of {}", link.project),
            None => "A personal snippet".to_owned(),
        };
        let what = self.source.as_ref().map(Source::describe).unwrap_or_default();
        let this = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| this.update(cx, |this, cx| this.close(cx));
        crate::ui::dialog::shield(div().id("gitlab-snippet-scrim"), close)
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(p.scrim)
            .track_focus(&self.focus)
            .occlude()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                }
            }))
            .child(
                div()
                    .debug_selector(|| "gitlab-snippet".to_owned())
                    .w(px(440.))
                    .max_w(relative(0.95))
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .rounded(metrics::DIALOG_RADIUS)
                    .border_1()
                    .border_color(p.border_popup)
                    .bg(p.dialog)
                    .text_color(p.fg)
                    .shadow_lg()
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.fg_strong).child("Create Snippet"))
                    .child(
                        div()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_muted)
                            .child(format!("{target} from {what}")),
                    )
                    .child(row("Title", Input::new(&self.title).into_any_element()))
                    .child(row("Visibility", Select::new(&self.visibility).into_any_element()))
                    .children(self.error.clone().map(|e| {
                        div().debug_selector(|| "gitlab-snippet-error".to_owned()).text_color(p.danger).child(e)
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("gitlab-snippet-cancel")
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            )
                            .child(
                                Button::new("gitlab-snippet-create")
                                    .primary()
                                    .label("Create")
                                    .loading(self.busy)
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                            ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::Source;

    #[test]
    fn a_selection_takes_its_whole_lines_only() {
        let text = "one\ntwo\nthree\nfour\n";
        let s = Source::new("a.rs".into(), text, 5..10);
        assert_eq!(s.content, "two\nthree");
        assert_eq!(s.lines, Some((2, 3)));
        // Ending at the start of a line leaves that line out.
        let s = Source::new("a.rs".into(), text, 4..8);
        assert_eq!(s.content, "two");
        assert_eq!(s.lines, Some((2, 2)));
    }

    #[test]
    fn no_selection_takes_the_file() {
        let s = Source::new("a.rs".into(), "x\ny", 1..1);
        assert_eq!(s.content, "x\ny");
        assert_eq!(s.lines, None);
    }
}
