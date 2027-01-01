//! Colours laid over those of a grammar: the words of a DSL, which only the imports and the blocks around them tell
//! from ordinary names. They are there from the first frame on, and the tokens of a language server don't replace
//! them (`hints.rs`), so nothing changes its colour when the server answers.
//!
//! A kind of file takes part with a line in [`painter`]: a function from the text to its painted words.

use gpui_kit::component::highlighter::input_highlighter_factory;
use gpui_kit::component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, InputHighlighterFactory, Rope,
    RopeExt as _, SyntaxNode,
};
use gpui_kit::{Context, HighlightStyle, SharedString, Window};
use ide_language::DslRole;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

/// Byte ranges, in order and apart from each other, and the names of their highlights.
pub type Paints = Vec<(Range<usize>, &'static str)>;
/// Finds the painted words of a text. It runs on every edit, on the UI thread: it has to take linear time and little
/// of it.
pub type Painter = fn(&str) -> Paints;

/// Texts larger than this have the colours of their grammar only.
const MAX_BYTES: usize = 2 * 1024 * 1024;

/// What paints the files of `language` at `path`.
pub fn painter(language: &str, path: &Path) -> Option<Painter> {
    // Build scripts have colours of their own.
    let script = path.file_name().is_some_and(|name| name.to_string_lossy().ends_with(".gradle.kts"));
    (language == "kotlin" && !script).then_some(kotlin_dsl as Painter)
}

/// The editor's highlighter for such a file.
pub fn factory(language: &str, path: &Path) -> Option<InputHighlighterFactory> {
    painter(language, path).map(|painter| painted_factory(language, painter))
}

/// A highlighter that lays what `painter` finds over the grammar `own`; another one the editor switches to has its own
/// colours only.
pub fn painted_factory(own: &str, painter: Painter) -> InputHighlighterFactory {
    let own = own.to_owned();
    Rc::new(move |language| {
        let base = input_highlighter_factory()(language)?;
        if language != own {
            return Some(base);
        }
        let language = SharedString::from(language.to_owned());
        Some(Box::new(PaintedHighlighter { language, base, painter, paints: Vec::new() }) as Box<dyn InputHighlighter>)
    })
}

/// The highlight of a word of a DSL.
pub fn name_of(role: DslRole) -> &'static str {
    match role {
        DslRole::Structure => "dsl.structure",
        DslRole::Entry => "dsl.entry",
        DslRole::Call => "dsl.call",
        DslRole::Name => "dsl.name",
        DslRole::Parameter => "dsl.parameter",
        DslRole::Property => "property",
        DslRole::Annotation => "attribute",
    }
}

fn kotlin_dsl(text: &str) -> Paints {
    ide_language::kotlin_dsl(text).into_iter().map(|(range, role)| (range, name_of(role))).collect()
}

/// The highlight of the painted word at the byte `offset`.
pub fn at(painter: Painter, text: &Rope, offset: usize) -> Option<&'static str> {
    paints(painter, text).into_iter().find(|(range, _)| range.contains(&offset)).map(|(_, name)| name)
}

/// What `painter` finds in a text of the editor.
pub fn paints(painter: Painter, text: &Rope) -> Paints {
    if text.len() > MAX_BYTES { Vec::new() } else { painter(&text.to_string()) }
}

/// The places of `paints` in the editor's coordinates: line, first column and length in characters, in order. A paint
/// is on one line.
pub fn places(paints: &Paints, text: &Rope) -> Vec<[u32; 3]> {
    let place = |(range, _): &(Range<usize>, &str)| {
        let start = text.offset_to_position(range.start);
        [start.line, start.character, text.slice(range.clone()).chars().count() as u32]
    };
    paints.iter().map(place).collect()
}

struct PaintedHighlighter {
    language: SharedString,
    base: Box<dyn InputHighlighter>,
    painter: Painter,
    paints: Paints,
}

impl InputHighlighter for PaintedHighlighter {
    fn language(&self) -> SharedString {
        self.language.clone()
    }

    fn is_string_or_comment(&self, offset: usize) -> bool {
        self.base.is_string_or_comment(offset)
    }

    fn is_angle_delimiter(&self, offset: usize) -> bool {
        self.base.is_angle_delimiter(offset)
    }

    fn syntax_nodes(&self, ranges: &[Range<usize>], limit: usize) -> Option<Vec<SyntaxNode>> {
        self.base.syntax_nodes(ranges, limit)
    }

    fn tag_names_at(&self, at: Range<usize>) -> Option<(Range<usize>, Range<usize>)> {
        self.base.tag_names_at(at)
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        self.paints = paints(self.painter, text);
        self.base.update(edit, text, folding, window, cx);
    }

    fn update_batch(
        &mut self,
        edits: &[(InputEdit, Rope)],
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let Some((_, text)) = edits.last() else { return };
        self.paints = paints(self.painter, text);
        self.base.update_batch(edits, folding, window, cx);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let style = |name: &str| resolver.style_in(&self.language, name).unwrap_or_default();
        over(self.base.styles(range, resolver), &self.paints, range, style)
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        self.base.fold_ranges(text)
    }

    fn fold_ranges_for_edit(&self, range: Range<usize>, text: &Rope) -> Vec<FoldRange> {
        self.base.fold_ranges_for_edit(range, text)
    }
}

/// `base`, ordered runs that cover `range`, with `paints` in their places.
fn over<S: Clone>(
    base: Vec<(Range<usize>, S)>,
    paints: &[(Range<usize>, &'static str)],
    range: &Range<usize>,
    style: impl Fn(&str) -> S,
) -> Vec<(Range<usize>, S)> {
    let first = paints.partition_point(|(span, _)| span.end <= range.start);
    let shown: Vec<_> = paints[first..].iter().take_while(|(span, _)| span.start < range.end).collect();
    if shown.is_empty() {
        return base;
    }
    let mut out = Vec::with_capacity(base.len() + 2 * shown.len());
    let mut next = 0;
    for (run, plain) in base {
        let mut at = run.start;
        // A paint may reach over several runs: each takes its part of it.
        while let Some((span, _)) = shown.get(next).filter(|(span, _)| span.start < run.end) {
            if at < span.start {
                out.push((at..span.start, plain.clone()));
            }
            at = at.max(span.end);
            if span.end > run.end {
                break;
            }
            next += 1;
        }
        if at < run.end {
            out.push((at..run.end, plain));
        }
    }
    out.extend(
        shown.into_iter().map(|(span, name)| (span.start.max(range.start)..span.end.min(range.end), style(name))),
    );
    out.sort_by_key(|(run, _)| run.start);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn paints_replace_what_is_under_them_and_keep_the_rest() {
        let name = |name: &str| if name == "x" { "X" } else { "Y" };
        let base = vec![(0..4, "a"), (4..10, "b"), (10..12, "c")];
        let paints = [(2..6, "x"), (6..7, "y"), (9..11, "x")];
        let all = over(base.clone(), &paints, &(0..12), name);
        assert_eq!(all, [(0..2, "a"), (2..6, "X"), (6..7, "Y"), (7..9, "b"), (9..11, "X"), (11..12, "c")]);
        let part = over(vec![(3..10, "b")], &paints, &(3..10), name);
        assert_eq!(part, [(3..6, "X"), (6..7, "Y"), (7..9, "b"), (9..10, "X")]);
        let wide = over(vec![(0..3, "a"), (3..5, "b"), (5..9, "c")], &[(1..8, "x")], &(0..9), name);
        assert_eq!(wide, [(0..1, "a"), (1..8, "X"), (8..9, "c")]);
        assert_eq!(over(base.clone(), &[], &(0..12), name), base);
    }

    #[test]
    fn kotlin_sources_are_painted_and_build_scripts_are_not() {
        assert!(painter("kotlin", Path::new("a/Routes.kt")).is_some());
        assert!(painter("kotlin", Path::new("a/run.main.kts")).is_some());
        assert!(painter("kotlin", Path::new("a/build.gradle.kts")).is_none());
        assert!(painter("java", Path::new("a/Routes.java")).is_none());
    }

    #[test]
    fn every_role_has_a_readable_colour_in_every_scheme() {
        use DslRole::*;
        for (id, min) in
            [("light", 4.5), ("dark", 4.5), ("dark-hc", 7.), ("solarized-light", 2.5), ("solarized-dark", 2.5)]
        {
            for red_green in [false, true] {
                let theme = crate::theme::config_of(id, red_green).highlight.expect("highlight").syntax;
                let island = crate::theme::Palette::named(id, red_green).island;
                let color = |name: &str| theme.style(name).and_then(|s| s.color).expect("a colour");
                let roles = [Structure, Entry, Call, Name].map(|role| color(name_of(role)));
                for (i, role) in [Structure, Entry, Call, Name, Parameter].into_iter().enumerate() {
                    let found = crate::theme::contrast(color(name_of(role)), island);
                    assert!(found >= min, "{role:?} in {id}: {found:.2}");
                    assert!(roles.iter().skip(i + 1).all(|other| *other != color(name_of(role))), "{role:?} in {id}");
                }
                assert_ne!(color("dsl.parameter"), color("string"), "{id}");
                assert_ne!(color("dsl.structure"), color("keyword"), "{id}");
            }
        }
    }
}
