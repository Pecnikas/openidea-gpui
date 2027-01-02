//! How the text of a file looks in an editor. A document and a read-only side of a diff (an older version, the index)
//! are set up here both, so that a file has the same colours, folds and indent in either.

use crate::edit::paint::decor;
use crate::ui::theme;
use gpui_kit::component::input::{EditorState, InputHighlighterFactory, TabSize};
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;

/// What a file is to its editor.
pub(crate) struct Kind<'a> {
    pub path: &'a Path,
    pub language: &'a str,
    /// Too large for a grammar and folds.
    pub plain: bool,
    /// Ctrl+F opens the find panel of the editor itself; a document has a find bar of its own.
    pub searchable: bool,
}

/// The highlighter that files of this kind have on top of their grammar: Kotlin names, manifests and templates.
pub(crate) fn highlighter(language: &str, path: &Path) -> Option<InputHighlighterFactory> {
    crate::edit::paint::paintedhl::factory(language, path)
        .or_else(|| crate::edit::paint::manifesthl::factory(language, path))
        .or_else(|| crate::edit::paint::templatehl::factory_of(language, path))
}

/// An editor of `text` with the grammar, the highlighter, the line numbers and the folds of its kind of file.
pub(crate) fn editor(
    host: &ide_host::Host,
    kind: Kind,
    text: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<EditorState> {
    let grammar = crate::edit::paint::syntax::grammar_of(host, kind.language);
    crate::edit::indent::install_editing(host, kind.language, &grammar, cx);
    let text = text.into();
    cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .line_number(true)
            .gutter_order(theme::GUTTER_ORDER)
            .folding(!kind.plain)
            .searchable(kind.searchable)
            .default_value(text);
        if !kind.plain {
            state = state.language(grammar);
            if let Some(factory) = highlighter(kind.language, kind.path) {
                state.set_highlighter_factory(factory, cx);
            }
        }
        state
    })
}

/// The width of a tab and of an indent level.
pub(crate) fn set_indent(state: &Entity<EditorState>, indent: crate::edit::indent::Indent, cx: &mut App) {
    state.update(cx, |state, cx| {
        state.set_tab_size(TabSize { tab_size: indent.width(), hard_tabs: !indent.insert_spaces }, cx);
    });
}

/// Lines whose fold has no chip: a diff viewer says in a row of its own what it folded there.
pub(crate) type Chipless = Rc<RefCell<HashSet<usize>>>;

/// The `\u{2026}` chip of a folded block, in the colour of the current theme.
pub(crate) fn fold_chip(state: &Entity<EditorState>, tints: &decor::FoldTints, chipless: &Chipless, cx: &mut App) {
    let (chip, tints, chipless) = (theme::palette(cx).fold_placeholder, tints.clone(), chipless.clone());
    state.update(cx, |state, cx| {
        state.set_fold_placeholder_renderer(
            Some(Rc::new(move |line| {
                if chipless.borrow().contains(&line) {
                    return Empty.into_any_element();
                }
                let chip = tints.borrow().get(&line).copied().unwrap_or(chip);
                div().mx(px(4.)).px(px(4.)).rounded(px(4.)).bg(chip).child("\u{2026}").into_any_element()
            })),
            cx,
        );
    });
}
