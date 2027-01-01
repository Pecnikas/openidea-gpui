//! Export to HTML… of the Project view: one page per selected file and per file under the selected folders, in the
//! editor's colours. A folder keeps its name in the output directory, its files their relative paths.

use crate::app::backend::Backend;
use crate::app::locale::{message, messages, text as tr};
use crate::project::exporthtml::{OPTIONS_KEY, Options, Page, page};
use crate::ui::prompt::{Level, Overlay};
use crate::ui::theme;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
use gpui_kit::component::input::{Input, InputEvent, InputState, Rope};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use ide_host::{Host, ops};
use ide_vfs::EntryKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A file of the project and the page written for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Export {
    pub source: PathBuf,
    pub target: PathBuf,
}

fn with_html(path: PathBuf) -> PathBuf {
    let mut name = path.into_os_string();
    name.push(".html");
    name.into()
}

/// The pages of `paths` in `out`. What the project excludes or version control ignores is left out, and so are links:
/// they can loop.
async fn plan(host: &Host, window: &str, paths: Vec<PathBuf>, out: &Path) -> Vec<Export> {
    let mut found = Vec::new();
    for root in paths {
        let Some(name) = root.file_name().map(PathBuf::from) else { continue };
        let Ok(top) = ops::fs::fs_read_dir(host, window, root.clone()).await else {
            found.push(Export { target: with_html(out.join(name)), source: root });
            continue;
        };
        // A subfolder is finished before the next entry, so the pages come in the order of the tree.
        let mut left = top;
        left.reverse();
        while let Some(entry) = left.pop() {
            let path = entry.path.to_path_buf();
            // Pages of an earlier export into this folder are not source files.
            if entry.ignored || entry.excluded || path.starts_with(out) {
                continue;
            }
            match entry.kind {
                EntryKind::File => {
                    let under = path.strip_prefix(&root).unwrap_or(&path);
                    found.push(Export { target: with_html(out.join(&name).join(under)), source: path });
                }
                EntryKind::Dir if entry.name != ".git" => {
                    if let Ok(mut inside) = ops::fs::fs_read_dir(host, window, path).await {
                        inside.reverse();
                        left.append(&mut inside);
                    }
                }
                _ => {}
            }
        }
    }
    found
}

/// The editor's colours, taken while the theme is at hand.
#[derive(Clone)]
struct Look {
    code: Arc<HighlightTheme>,
    font: String,
    color: Hsla,
    background: Hsla,
}

/// Writes the page of one file; `false` for a binary one, which has no text to show.
async fn write(host: &Host, window: &str, file: Export, look: &Look, line_numbers: bool) -> IdeResult<bool> {
    // A binary file would read as an empty text.
    let source = file.source.clone();
    if host.blocking(move || Ok(ide_vfs::probe(&source)?.binary)).await? {
        return Ok(false);
    }
    let text = ops::fs::fs_read_text(host, window, file.source.clone()).await?;
    let language = host.languages.detect(&file.source, text.lines().next()).0.clone();
    let settings = crate::app::backend::effective_settings(host, window);
    let known = crate::edit::indent::convention(host, &language);
    let indent = crate::edit::indent::effective(&settings, &language, known, None, None);
    crate::edit::paint::syntax::register_grammars();
    let mut highlighter = SyntaxHighlighter::new(&language);
    highlighter.update(None, &Rope::from_str(&text), None);
    let styles = highlighter.styles(&(0..text.len()), look.code.as_ref());
    let title = file.source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let around = Page {
        title: &title,
        tab_size: indent.tab_size,
        line_numbers,
        font: &look.font,
        color: look.color,
        background: look.background,
    };
    let html = page(&text, 0..text.len(), &styles, &around);
    std::fs::create_dir_all(file.target.parent().unwrap_or(&file.target))?;
    std::fs::write(&file.target, html)?;
    Ok(true)
}

pub struct ExportPagesDialog {
    backend: Backend,
    overlay: Entity<Overlay>,
    paths: Vec<PathBuf>,
    base: PathBuf,
    pub directory: Entity<InputState>,
    pub options: Options,
    /// How many of the pages are there already, once asked: the button says Overwrite.
    existing: usize,
    /// The number and the name of the file whose page is being written, and how many there are.
    progress: Option<(usize, String, usize)>,
    written: usize,
    task: Option<Task<()>>,
    _subscription: Subscription,
}

impl ExportPagesDialog {
    fn new(
        backend: Backend,
        overlay: Entity<Overlay>,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let root = backend.host.project_root(&backend.window).map(|r| r.to_path_buf()).unwrap_or_default();
        let base = if root.is_dir() { root } else { std::env::temp_dir() };
        let folder = base.join("exportToHTML").display().to_string();
        let directory = cx.new(|cx| InputState::new(window, cx).default_value(folder));
        let subscription = cx.subscribe_in(&directory, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                this.existing = 0;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.export(window, cx),
            _ => {}
        });
        let options = crate::app::session::ui_load(&backend.dirs.data, OPTIONS_KEY).unwrap_or_default();
        Self {
            backend,
            overlay,
            paths,
            base,
            directory,
            options,
            existing: 0,
            progress: None,
            written: 0,
            task: None,
            _subscription: subscription,
        }
    }

    pub fn folder(&self, cx: &App) -> Option<PathBuf> {
        let typed = self.directory.read(cx).value().trim().to_owned();
        (!typed.is_empty()).then(|| self.base.join(typed))
    }

    /// How many pages the next export replaces, once it was asked for.
    pub fn existing(&self) -> usize {
        self.existing
    }

    fn done(&mut self, level: Level, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.task = None;
        self.progress = None;
        self.overlay.update(cx, |o, cx| o.notify(level, text, cx));
        window.close_dialog(cx);
    }

    /// Closes the dialog; what is not written yet stays unwritten.
    fn stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.progress.take() {
            Some((_, _, total)) => {
                let counts = [("written", self.written.to_string()), ("total", total.to_string())];
                let counts: Vec<(&str, &str)> = counts.iter().map(|(n, v)| (*n, v.as_str())).collect();
                let text = messages("Export to HTML cancelled: {written} of {total} files written", &counts);
                self.done(Level::Info, text, window, cx)
            }
            None => {
                self.task = None;
                window.close_dialog(cx)
            }
        }
    }

    pub fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.folder(cx).filter(|_| self.task.is_none()) else { return };
        let agreed = std::mem::take(&mut self.existing) > 0;
        self.written = 0;
        let theme = cx.theme();
        let scheme = &theme.highlight_theme.style;
        let look = Look {
            code: theme.highlight_theme.clone(),
            font: theme::code_font().0.to_string(),
            color: scheme.editor_foreground.unwrap_or(theme.foreground),
            background: scheme.editor_background.unwrap_or(theme.background),
        };
        let (backend, paths, line_numbers) = (self.backend.clone(), self.paths.clone(), self.options.line_numbers);
        let out = folder.clone();
        let plan = backend.call(cx, move |host, w| async move {
            let files = plan(&host, &w, paths, &out).await;
            let existing = files.iter().filter(|f| f.target.exists()).count();
            Ok((files, existing))
        });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let (files, existing) = plan.await.unwrap_or_default();
            let total = files.len();
            if existing > 0 && !agreed {
                let asked = this.update(cx, |this, cx| {
                    (this.existing, this.task) = (existing, None);
                    cx.notify();
                });
                return asked.unwrap_or_default();
            }
            let mut failed = 0;
            for (i, file) in files.into_iter().enumerate() {
                let name = file.source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let look = look.clone();
                let page = this.update(cx, |this, cx| {
                    this.progress = Some((i + 1, name, total));
                    cx.notify();
                    this.backend
                        .call(cx, move |host, w| async move { write(&host, &w, file, &look, line_numbers).await })
                });
                let Ok(page) = page else { return };
                let result = page.await;
                failed += usize::from(result.is_err());
                this.update(cx, |this, _| this.written += usize::from(matches!(result, Ok(true)))).ok();
            }
            this.update_in(cx, |this, window, cx| {
                let folder = folder.display().to_string();
                let text = match (this.written, failed) {
                    // Only binary files, or none at all.
                    (0, 0) => tr("The selected items contain no files to export to HTML.").to_string(),
                    (_, 0) => message("Exported to HTML: {path}", "path", &folder),
                    _ => messages(
                        "Exported to HTML: {path} ({failed} failed)",
                        &[("path", &folder), ("failed", &failed.to_string())],
                    ),
                };
                this.done(if failed > 0 { Level::Warning } else { Level::Info }, text, window, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("Choose").to_string().into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| {
                this.existing = 0;
                this.directory.update(cx, |d, cx| d.set_value(folder.display().to_string(), window, cx));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for ExportPagesDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let options = self.options;
        let browse = gpui_kit::component::button::Button::new("export-pages-browse")
            .label(tr("Browse\u{2026}"))
            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx)));
        let what = "Exports the files and folders selected in the Project view, one HTML page per file.";
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(500.))
            .child(tr(what))
            .child(div().text_color(p.fg_muted).child(tr("Output directory")))
            .child(
                div().flex().flex_row().gap_1().child(div().flex_1().child(Input::new(&self.directory))).child(browse),
            )
            .child(
                Checkbox::new("export-pages-numbers")
                    .label(tr("Show line numbers"))
                    .checked(options.line_numbers)
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        this.options = Options { line_numbers: *on, ..options };
                        crate::app::session::ui_store(&this.backend.dirs.data, OPTIONS_KEY, &this.options);
                        cx.notify();
                    })),
            )
            .when(self.existing > 0, |d| {
                let count = self.existing.to_string();
                let text = "Files that the output directory already has: {count}. Overwrite them?";
                d.child(div().text_color(p.warning).child(message(text, "count", &count)))
            })
            .when_some(self.progress.clone(), |d, (n, name, total)| {
                d.child(div().truncate().text_color(p.fg_muted).child(format!("{name} ({n}/{total})")))
            })
    }
}

/// Opens the dialog on `paths`, files and folders.
pub fn open(
    backend: &Backend,
    overlay: Entity<Overlay>,
    paths: Vec<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ExportPagesDialog> {
    use gpui_kit::component::Disableable as _;
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    use gpui_kit::component::dialog::DialogFooter;
    let backend = backend.clone();
    let dialog = cx.new(|cx| ExportPagesDialog::new(backend, overlay, paths, window, cx));
    let (shown, field) = (dialog.clone(), dialog.read(cx).directory.clone());
    window.open_dialog(cx, move |d, _, cx| {
        let (run, stop, now) = (shown.clone(), shown.clone(), shown.read(cx));
        let ready = now.task.is_none() && now.folder(cx).is_some();
        let label = if now.existing > 0 { "Overwrite" } else { "Export" };
        let leave = if now.progress.is_some() { "Stop" } else { "Cancel" };
        let closed = shown.clone();
        d.title(tr("Export to HTML"))
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, _, cx| {
                closed.update(cx, |d, _| d.task = None);
                true
            })
            .child(shown.clone())
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("export-pages-cancel")
                            .label(tr(leave))
                            .on_click(move |_, window, cx| stop.update(cx, |d, cx| d.stop(window, cx))),
                    )
                    .child(
                        Button::new("export-pages-export")
                            .primary()
                            .disabled(!ready)
                            .label(tr(label))
                            .on_click(move |_, window, cx| run.update(cx, |d, cx| d.export(window, cx))),
                    ),
            )
    });
    // After open_dialog has noted where the focus was, so that it returns there when the dialog closes.
    window.defer(cx, move |window, cx| field.update(cx, |f, cx| f.focus(window, cx)));
    dialog
}
