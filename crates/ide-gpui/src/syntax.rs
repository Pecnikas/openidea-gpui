//! Syntax colours for a few lines of text outside the editor (previews, the conflict dialog).

use crate::theme;
use gpui_kit::component::highlighter::SyntaxHighlighter;
use gpui_kit::component::input::Rope;
use gpui_kit::{App, HighlightStyle};
use std::ops::Range;

pub type LineStyles = Vec<(Range<usize>, HighlightStyle)>;

/// The editor grammar of the host language `id`: its definition's `tree-sitter` name, which differs from the id
/// for some languages (`typescriptreact` is `tsx`); the id itself when the definition names none.
pub fn grammar_of(host: &ide_host::Host, id: &str) -> String {
    host.languages
        .get(&ide_core::LanguageId::new(id))
        .and_then(|config| config.tree_sitter.clone())
        .unwrap_or_else(|| id.to_owned())
}

/// The colours of every line, as byte ranges inside that line; `lang` is a language id or a file extension.
pub fn line_styles(lang: &str, lines: &[String], cx: &App) -> Vec<LineStyles> {
    let text = lines.join("\n");
    let mut highlighter = SyntaxHighlighter::new(lang);
    highlighter.update(None, &Rope::from_str(&text), None);
    let styles = highlighter.styles(&(0..text.len()), &*theme::highlight(cx));
    let mut start = 0;
    lines
        .iter()
        .map(|line| {
            let end = start + line.len();
            let own = styles
                .iter()
                .filter(|(r, _)| r.start < end && r.end > start)
                .map(|(r, s)| (r.start.max(start) - start..r.end.min(end) - start, *s))
                .collect();
            start = end + 1;
            own
        })
        .collect()
}
