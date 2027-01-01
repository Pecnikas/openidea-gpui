//! Colours laid over those of a grammar: names in Kotlin, which only the imports and the blocks around them tell apart,
//! coloured as IntelliJ IDEA does. They are there from the first frame on, and the tokens of a language server don't replace
//! them (`hints.rs`), so nothing changes its colour when the server answers.
//!
//! A kind of file takes part with a line in [`painter`]: a function from the text to its painted words.

use gpui_kit::component::highlighter::input_highlighter_factory;
use gpui_kit::component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, InputHighlighterFactory, Rope,
    RopeExt as _, SyntaxNode,
};
use gpui_kit::{Context, HighlightStyle, SharedString, Window};
use ide_language::{KotlinRole, KtorVersion};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Byte ranges, in order and apart from each other, and the names of their highlights.
pub type Paints = Vec<(Range<usize>, &'static str)>;
/// Finds the painted words of a text. It runs on every edit, on the UI thread: it has to take linear time and little
/// of it.
pub type Painter = Arc<dyn Fn(&str) -> Paints + Send + Sync>;

/// Texts larger than this have the colours of their grammar only.
const MAX_BYTES: usize = 2 * 1024 * 1024;

/// What paints the files of `language` at `path`.
pub fn painter(language: &str, path: &Path) -> Option<Painter> {
    // Build scripts have colours of their own.
    let script = path.file_name().is_some_and(|name| name.to_string_lossy().ends_with(".gradle.kts"));
    if language != "kotlin" || script {
        return None;
    }
    let ktor = ktor_of(path);
    Some(Arc::new(move |text: &str| {
        let found = ide_language::kotlin_paints(text, ktor);
        found.into_iter().map(|(range, role)| (range, name_of(role))).collect()
    }))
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
        let (language, painter) = (SharedString::from(language.to_owned()), painter.clone());
        Some(Box::new(PaintedHighlighter { language, base, painter, paints: Vec::new() }) as Box<dyn InputHighlighter>)
    })
}

/// The highlight of a word of Kotlin.
pub fn name_of(role: KotlinRole) -> &'static str {
    match role {
        KotlinRole::Dsl(1) => "dsl.style1",
        KotlinRole::Dsl(2) => "dsl.style2",
        KotlinRole::Dsl(3) => "dsl.style3",
        KotlinRole::Dsl(_) => "dsl.style4",
        KotlinRole::ExtensionCall => "function.extension",
        KotlinRole::PackageCall => "function.package",
        KotlinRole::InstanceProperty => "property",
        KotlinRole::PackageProperty => "property.package",
        KotlinRole::MutableProperty => "property.mutable",
        KotlinRole::MutablePackageProperty => "property.package.mutable",
        KotlinRole::MutableVariable => "variable.mutable",
        KotlinRole::NamedArgument => "argument.named",
        KotlinRole::Label => "label",
        KotlinRole::Annotation => "attribute",
        KotlinRole::LambdaBrace => "punctuation.lambda",
        KotlinRole::Template => "string.escape",
        KotlinRole::PathParameter => "dsl.parameter",
    }
}

/// How long the version of Ktor read for a folder counts.
const KEPT: Duration = Duration::from_secs(60);

/// The version of Ktor that the build files around `path` name: which of its functions are marked as a DSL, and with
/// what, differs between versions. The newest one when none of them says.
fn ktor_of(path: &Path) -> KtorVersion {
    type Known = HashMap<PathBuf, (Instant, KtorVersion)>;
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Default::default);
    let Some(dir) = path.parent() else { return KtorVersion::default() };
    let Ok(mut known) = KNOWN.lock() else { return KtorVersion::default() };
    if let Some((at, version)) = known.get(dir).filter(|(at, _)| at.elapsed() < KEPT) {
        let _ = at;
        return *version;
    }
    let files = ["gradle/libs.versions.toml", "build.gradle.kts", "build.gradle", "gradle.properties", "pom.xml"];
    // A source is some folders below its module, a module below the project.
    let read = dir.ancestors().take(24).flat_map(|dir| files.map(|file| dir.join(file))).filter_map(|file| {
        std::fs::metadata(&file).ok().filter(|m| m.len() < 1 << 20)?;
        ktor_in(&std::fs::read_to_string(file).ok()?)
    });
    let version = read.into_iter().next().unwrap_or_default();
    known.insert(dir.to_path_buf(), (Instant::now(), version));
    version
}

/// The version that a build file gives Ktor: `ktor = "3.3.1"`, `io.ktor:ktor-bom:3.3.1`, `<ktor.version>3.3.1<`.
fn ktor_in(text: &str) -> Option<KtorVersion> {
    static VERSION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i)\bktor[\w.\-]*(?:"\))?[\s"':=>]*(?:version)?[\s"':=(]*(\d+)\.(\d+)(?:\.(\d+))?"#)
            .expect("a valid pattern")
    });
    let found = VERSION.captures(text)?;
    let part = |n| found.get(n).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
    Some(KtorVersion(part(1), part(2), part(3)))
}

/// The highlight of the painted word at the byte `offset`.
pub fn at(painter: &Painter, text: &Rope, offset: usize) -> Option<&'static str> {
    paints(painter, text).into_iter().find(|(range, _)| range.contains(&offset)).map(|(_, name)| name)
}

/// What `painter` finds in a text of the editor.
pub fn paints(painter: &Painter, text: &Rope) -> Paints {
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
        self.paints = paints(&self.painter, text);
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
        self.paints = paints(&self.painter, text);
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
    fn the_version_of_ktor_is_the_one_the_build_names() {
        for (text, version) in [
            ("[versions]\nktor = \"3.3.1\"\n", Some(KtorVersion(3, 3, 1))),
            ("ktor-version = '2.3.13'", Some(KtorVersion(2, 3, 13))),
            ("implementation(platform(\"io.ktor:ktor-bom:3.6.0\"))", Some(KtorVersion(3, 6, 0))),
            (
                "implementation(\"io.ktor:ktor-server-core:$ktor_version\")\nval ktor_version = \"3.1\"",
                Some(KtorVersion(3, 1, 0)),
            ),
            ("plugins { id(\"io.ktor.plugin\") version \"3.4.2\" }", Some(KtorVersion(3, 4, 2))),
            ("<ktor.version>2.3.4</ktor.version>", Some(KtorVersion(2, 3, 4))),
            ("implementation(\"com.example:http:1.2.3\")", None),
        ] {
            assert_eq!(ktor_in(text), version, "{text}");
        }
    }

    /// The colour and font of a word in a file as the editor paints it, as the tables of `tests/idea_colours` write them.
    fn shown(language: &str, text: &str, paints: &Paints, at: usize, dark: bool) -> String {
        use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
        crate::syntax::register_grammars();
        let config = crate::theme::config(dark).highlight.expect("highlight");
        let theme = HighlightTheme { style: config, ..(*HighlightTheme::default_dark()).clone() };
        let mut base = SyntaxHighlighter::new(language);
        base.update(None, &Rope::from_str(text), None);
        let style = |name: &str| theme.style.syntax.style_in(language, name).unwrap_or_default();
        let whole = 0..text.len();
        let runs = over(base.styles(&whole, &theme), paints, &whole, style);
        let found = runs.into_iter().find(|(run, _)| run.contains(&at)).map(|(_, style)| style).unwrap_or_default();
        let plain = theme.style.syntax.style("variable").and_then(|s| s.color);
        let color = found.color.or(plain).expect("the colour of text");
        let mut out = format!("#{:06x}", u32::from(gpui_kit::Rgba::from(color)) >> 8);
        if found.font_style == Some(gpui_kit::FontStyle::Italic) {
            out += " italic";
        }
        if found.underline.is_some() {
            out += " underline";
        }
        out
    }

    /// The rows of a table that the editor shows in another way, as `file: word is …, in IDEA …`.
    fn differences(table: &str, paint: impl Fn(&str, &str) -> (&'static str, Paints)) -> Vec<String> {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
        let mut out = Vec::new();
        for row in table.lines().filter(|l| !l.starts_with('#')) {
            let cells: Vec<&str> = row.split('\t').collect();
            let [file, line, word, _, dark, light, ..] = cells[..] else { panic!("{row}") };
            let text = std::fs::read_to_string(fixtures.join(file)).unwrap().replace("\r\n", "\n");
            let start = text.find(line).unwrap_or_else(|| panic!("{file}: {line}"));
            let at = start + line.find(word).unwrap() + (word.len() - word.trim_start().len());
            let (language, paints) = paint(file, &text);
            for (is_dark, cell) in [(true, dark), (false, light)] {
                // The tables have the colour of an underline; the editor's has that of its word.
                let (cell, underline) = match cell.split_once(" underline") {
                    Some((cell, _)) => (cell, " underline"),
                    None => (cell, ""),
                };
                let want = cell.replace("text", "#080808") + underline;
                let have = shown(language, &text, &paints, at, is_dark);
                if have != want {
                    let name = Path::new(file).file_name().unwrap().to_string_lossy().into_owned();
                    out.push(format!("{name}: {} is {have}, in IDEA {want}", word.trim()));
                }
            }
        }
        out.dedup();
        out
    }

    /// Word by word as IntelliJ IDEA has it, but for what takes more than the file to know, and for the functions of
    /// routes, which Ktor does not mark as the table assumes.
    #[test]
    fn kotlin_has_the_colours_of_idea_word_by_word() {
        let table = include_str!("../tests/idea_colours/kotlin.tsv");
        let with = |version: KtorVersion| {
            let paint = |_: &str, text: &str| {
                let found = ide_language::kotlin_paints(text, version).into_iter();
                ("kotlin", found.map(|(range, role)| (range, name_of(role))).collect::<Paints>())
            };
            let found = differences(table, paint);
            let mut words: Vec<String> = found.iter().map(|d| d.split(" is ").next().unwrap().to_owned()).collect();
            words.dedup();
            (words, found)
        };
        // Declared in another file, or known by the type of a value: a language server tells.
        let of_others = [
            "Application.kt: header",
            "Application.kt: configureSiteRouting",
            "OrderRoutes.kt: order",
            "Library.kt: libraryModule",
            "Orders.kt: LAZY",
        ];
        // `Route` has no `@KtorDsl` in any Ktor 3, and so neither have functions on it that are not marked themselves.
        let unmarked = ["OrderRoutes.kt: orderById", "OrderRoutes.kt: authenticate"];
        // Marked up to 3.3.1: https://github.com/ktorio/ktor/blob/3.3.2/ktor-server/ktor-server-core/common/src/io/ktor/server/routing/RoutingNode.kt
        let until_3_3_1 = ["OrderRoutes.kt: route", "OrderRoutes.kt: get", "OrderRoutes.kt: delete"];
        for (version, known) in [
            (KtorVersion(3, 3, 1), [&of_others[..], &unmarked].concat()),
            (KtorVersion(3, 6, 0), [&of_others[..], &unmarked, &until_3_3_1].concat()),
        ] {
            let (mut words, found) = with(version);
            let mut known: Vec<String> = known.into_iter().map(str::to_owned).collect();
            words.sort();
            known.sort();
            assert_eq!(words, known, "{version:?}: {}", found.join("\n"));
        }
    }

    #[test]
    fn gradle_has_the_colours_of_idea_word_by_word() {
        let table = include_str!("../tests/idea_colours/gradle.tsv");
        let found = differences(table, |file, text| {
            let language = if file.ends_with(".kts") { "kotlin" } else { "groovy" };
            (language, crate::manifesthl::paints_of(Path::new(file), text))
        });
        assert!(found.is_empty(), "{}", found.join("\n"));
    }

    #[test]
    fn every_role_has_a_colour_in_every_scheme() {
        use KotlinRole::*;
        let roles = [Dsl(1), Dsl(2), Dsl(3), Dsl(4), ExtensionCall, PackageCall, PackageProperty, MutableProperty]
            .into_iter()
            .chain([MutablePackageProperty, MutableVariable, NamedArgument, Label, Annotation, LambdaBrace])
            .chain([Template, PathParameter, InstanceProperty]);
        for role in roles {
            for (id, min) in
                [("light", 3.4), ("dark", 4.5), ("dark-hc", 7.), ("solarized-light", 2.5), ("solarized-dark", 2.5)]
            {
                for red_green in [false, true] {
                    let theme = crate::theme::config_of(id, red_green).highlight.expect("highlight").syntax;
                    let island = crate::theme::Palette::named(id, red_green).island;
                    let color = theme.style_in("kotlin", name_of(role)).and_then(|s| s.color).expect("a colour");
                    let found = crate::theme::contrast(color, island);
                    assert!(found >= min, "{role:?} in {id}: {found:.2}");
                }
            }
        }
    }
}
