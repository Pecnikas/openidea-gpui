//! Hover: the card of the server, a plugin, a package or a catalog entry, with the problems under the pointer.

use super::*;

impl HoverProvider for Provider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::Hover>>> {
        let marked = self.view.upgrade().map(|v| v.read(cx)).filter(|v| !v.plugin_marks.is_empty());
        if let Some(this) = marked.and_then(DocView::provider) {
            let text = text.clone();
            // The editor asks from inside its own update: what is drawn at the pointer is read after it.
            return window.spawn(cx, async move |cx| {
                if let Some(card) = cx.update(|window, cx| this.plugin_card(&text, offset, window, cx))? {
                    return Ok(Some(card));
                }
                cx.update(|_, cx| this.hover_in(&this.hover, &text, offset, cx))?.await
            });
        }
        self.hover_in(&self.hover, text, offset, cx)
    }
}

/// The description, latest version and license of the package at the UTF-16 offset `at` of a manifest.
async fn package_hover(host: &ide_host::Host, w: &str, doc: DocId, at: u32) -> Option<ide_lsp::types::Hover> {
    const WAIT: Duration = Duration::from_secs(2);
    let about = ide_host::ops::dependencies::package_about(host, w, doc, at, RequestId::next());
    let about = tokio::time::timeout(WAIT, about).await.ok()?.ok()??;
    let contents = ide_lsp::types::Markup { kind: "markdown".into(), value: about.markdown };
    Some(ide_lsp::types::Hover { contents, range: None })
}

impl Provider {
    /// The card a plugin put at the pointer.
    fn plugin_card(&self, text: &Rope, offset: usize, window: &Window, cx: &App) -> Option<lsp_types::Hover> {
        let view = self.view.upgrade()?.read(cx);
        // The kit resolves a point beside the text to the end of the line; a message is drawn there.
        let end = text.line_end_offset(text.offset_to_point(offset).row);
        let bounds = view.state.read(cx).range_to_bounds(&(end..end))?;
        let mouse = window.mouse_position();
        let past_end = offset == end && mouse.x <= bounds.right();
        view.plugin_marks.hover(offset, past_end, text)
    }

    pub fn hover_in(
        &self,
        slot: &Slot,
        text: &Rope,
        offset: usize,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::Hover>>> {
        if let Some(hover) = self.catalog_hover(text, offset, cx) {
            return Task::ready(Ok(Some(hover)));
        }
        let (text, pos) = (text.clone(), pos_at(text, offset));
        // Only the pointer's documentation grows after it opened; what a key asked for is complete.
        let pointer = std::ptr::eq(slot, &self.hover) && self.view.read_with(cx, |v, _| !v.key_hover).unwrap_or(false);
        // A package of a manifest: what its registry says, unless it does not answer soon.
        let about = self
            .view
            .read_with(cx, |v, _| {
                crate::project::depupdates::applies(&v.path)
                    || crate::lang::rust::packages::manifest::is_manifest(&v.path)
            })
            .unwrap_or(false)
            .then(|| text.slice(..offset.min(text.len())).chars().map(|c| c.len_utf16() as u32).sum::<u32>());
        let ask = self.ask(slot, text.len(), cx, move |host, w, id, doc| async move {
            if let Some(at) = about.filter(|_| !host.background_requests_blocked())
                && let Some(hover) = package_hover(&host, &w, doc, at).await
            {
                return Ok((Some(hover), None));
            }
            match pointer {
                true => ide_host::ops::lsp::lsp_mouse_hover(&host, &w, id, doc, pos).await,
                false => Ok((ide_host::ops::lsp::lsp_hover(&host, &w, id, doc, pos).await?, None)),
            }
        });
        let this = self.view.upgrade().and_then(|v| v.read(cx).provider());
        let python = self.language(cx).is_some_and(|l| l.0 == "python");
        let backend = self.backend.clone();
        // A stopped debug session answers first with the value of the word; any failure falls back to the server.
        let word = text.word_range(offset).filter(|r| !r.is_empty());
        // The pointer over a squiggle already opens the kit's diagnostic popover: do not show the message twice.
        let diags = self
            .view
            .update(cx, |v, _| if std::mem::take(&mut v.key_hover) { v.diagnostics_at(offset) } else { Vec::new() })
            .unwrap_or_default();
        let value = word.clone().and_then(|r| {
            let name = text.slice(r.clone()).to_string();
            self.debugger.update(cx, |d, cx| d.hover_value(name.clone(), cx)).map(|t| (name, r, t))
        });
        cx.spawn(async move |cx| {
            if let Some((name, range, task)) = value
                && let Some(value) = task.await
            {
                let range =
                    lsp_types::Range::new(text.offset_to_position(range.start), text.offset_to_position(range.end));
                return Ok(Some(lsp_types::Hover {
                    contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                        kind: lsp_types::MarkupKind::PlainText,
                        value: format!("{name} = {value}"),
                    }),
                    range: Some(range),
                }));
            }
            let (mut answer, source) = match ask.await {
                Ok(answer) => answer,
                Err(e) if diags.is_empty() => return Err(e),
                Err(_) => (None, None),
            };
            if let Some(hover) = answer.as_mut().filter(|h| python && h.contents.kind == "markdown") {
                hover.contents.value =
                    cx.update(|cx| crate::lang::py::pydoc::docstring(&hover.contents.value, &backend, cx));
            }
            let shown = with_diagnostics(answer.map(|h| lsp_hover(h, &text)), &diags);
            if let (Some(this), Some(source), Some(shown)) = (this, source, shown.clone()) {
                cx.update(|cx| this.append_hover(source, shown, cx));
            }
            Ok(shown)
        })
    }
}

/// `hover` with the sections of `more` (Markdown) under it.
pub(super) fn appended(mut hover: lsp_types::Hover, more: &[String]) -> lsp_types::Hover {
    if let lsp_types::HoverContents::Markup(m) = &mut hover.contents {
        if m.kind == lsp_types::MarkupKind::PlainText {
            m.value = format!("````text\n{}\n````", m.value);
            m.kind = lsp_types::MarkupKind::Markdown;
        }
        for section in more {
            m.value.push_str("\n\n---\n\n");
            m.value.push_str(section);
        }
    }
    hover
}

/// The diagnostics under the pointer joined to the server's hover, as the web tooltip shows them.
pub fn with_diagnostics(hover: Option<lsp_types::Hover>, diags: &[String]) -> Option<lsp_types::Hover> {
    if diags.is_empty() {
        return hover;
    }
    let list = diags.join("\n\n");
    let Some(mut hover) = hover else {
        return Some(lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::PlainText,
                value: list,
            }),
            range: None,
        });
    };
    if let lsp_types::HoverContents::Markup(m) = &mut hover.contents {
        let sep = if m.kind == lsp_types::MarkupKind::Markdown { "\n\n---\n\n" } else { "\n\n" };
        m.value = format!("{list}{sep}{}", m.value);
    }
    Some(hover)
}

pub(super) fn lsp_hover(hover: Hover, text: &Rope) -> lsp_types::Hover {
    let kind = if hover.contents.kind == "markdown" {
        lsp_types::MarkupKind::Markdown
    } else {
        lsp_types::MarkupKind::PlainText
    };
    lsp_types::Hover {
        contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent { kind, value: hover.contents.value }),
        range: hover.range.map(|r| char_range(text, r)),
    }
}

impl Provider {
    /// The coordinates and versions a version catalog accessor stands for.
    fn catalog_hover(&self, text: &Rope, offset: usize, cx: &App) -> Option<lsp_types::Hover> {
        let (catalog, entry, range) = self.catalog_entry(text, offset, cx)?;
        let lines = crate::lang::jvm::build::catalog::resolved(&std::fs::read_to_string(&catalog.path).ok()?, &entry)?;
        let value = format!("```text\n{}\n```\n\n{}", lines.join("\n"), catalog.path.file_name()?.to_string_lossy());
        Some(lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value,
            }),
            range: Some(range),
        })
    }
}
