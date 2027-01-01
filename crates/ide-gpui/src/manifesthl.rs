//! Highlighting of dependency and build files: the grammar of the file (JSON, TOML, Kotlin) with the packages, versions
//! and commands in it coloured on their own. What those parts are is `ide_formats::manifests`'.

use crate::paintedhl::painted_factory;
use gpui_kit::component::highlighter::input_highlighter_factory;
use gpui_kit::component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, InputHighlighterFactory, Rope,
    SyntaxNode,
};
use gpui_kit::{Context, HighlightStyle, SharedString, Window};
use ide_formats::manifests::{Manifest, Paints, Role};
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

/// The editor's highlighter for the file at `path` when it is one of these. Another `language` was chosen by the user.
pub fn factory(language: &str, path: &Path) -> Option<InputHighlighterFactory> {
    let manifest = Manifest::of(path)?;
    let own: &[&str] = match manifest {
        Manifest::PackageJson => &["json", "jsonc"],
        Manifest::Cargo | Manifest::Pyproject | Manifest::Catalog => &["toml"],
        Manifest::GradleKotlin => &["kotlin"],
        Manifest::GradleGroovy => &["groovy"],
        Manifest::GoMod => &["go.mod", "go.work"],
        Manifest::GoSum => &["go.sum"],
    };
    if !own.contains(&language) {
        return None;
    }
    Some(Rc::new(move |language| {
        // A build script has the lexemes of Kotlin where its grammar gives up.
        let base = match language {
            "kotlin" => painted_factory("kotlin", Arc::new(|_| Vec::new()))(language),
            _ => input_highlighter_factory()(language),
        };
        let language = SharedString::from(language.to_owned());
        Some(Box::new(ManifestHighlighter { manifest, language, base, paints: Vec::new() }) as Box<dyn InputHighlighter>)
    }))
}

/// The syntax colour of a role: those of IntelliJ IDEA where it has one. A command looks as it does in a shell script.
fn name_of(role: Role) -> &'static str {
    match role {
        // The colour of a property, also in TOML, whose keys have their own.
        Role::Package | Role::Flag => "constant",
        Role::Variable | Role::Field => "property",
        Role::Marker | Role::Extra => "variable",
        Role::Text | Role::Source | Role::Release => "string",
        Role::Version => "number",
        Role::Range => "operator",
        // Quieter than the name that follows it, and no string.
        Role::Group | Role::Muted => "hint",
        Role::Joint => "comment.inactive",
        Role::Keyword | Role::Distribution => "keyword",
        Role::Separator => "punctuation.delimiter",
        Role::Comment => "comment",
        Role::Annotation => "attribute",
        Role::Program => "function",
        Role::Marked => "dsl.style4",
        Role::Extension => "function.extension",
        Role::Property => "property.package",
        Role::Mutable => "property.package.mutable",
        Role::Static => "function.static",
        Role::Argument => "argument.named",
    }
}

/// What paints a script that a language server answers for too: its tokens leave these words alone (`hints.rs`).
pub fn painter(language: &str, path: &Path) -> Option<crate::paintedhl::Painter> {
    let script = language == "kotlin" && Manifest::of(path) == Some(Manifest::GradleKotlin);
    script.then(|| std::sync::Arc::new(gradle_kotlin) as crate::paintedhl::Painter)
}

/// The painted words of the manifest at `path`.
#[cfg(test)]
pub(crate) fn paints_of(path: &Path, text: &str) -> crate::paintedhl::Paints {
    let found = Manifest::of(path).expect("a manifest").paints(text).into_iter();
    found.map(|(span, role)| (span, name_of(role))).collect()
}

fn gradle_kotlin(text: &str) -> crate::paintedhl::Paints {
    let found = Manifest::GradleKotlin.paints(text).into_iter();
    found.map(|(span, role)| (span, name_of(role))).collect()
}

struct ManifestHighlighter {
    manifest: Manifest,
    language: SharedString,
    /// `None` for a language without a grammar.
    base: Option<Box<dyn InputHighlighter>>,
    /// In order and apart from each other.
    paints: Paints,
}

impl InputHighlighter for ManifestHighlighter {
    fn language(&self) -> SharedString {
        self.language.clone()
    }

    fn is_string_or_comment(&self, offset: usize) -> bool {
        self.base.as_ref().is_some_and(|base| base.is_string_or_comment(offset))
    }

    fn is_angle_delimiter(&self, offset: usize) -> bool {
        self.base.as_ref().is_some_and(|base| base.is_angle_delimiter(offset))
    }

    fn syntax_nodes(&self, ranges: &[Range<usize>], limit: usize) -> Option<Vec<SyntaxNode>> {
        self.base.as_ref().map_or_else(|| Some(Vec::new()), |base| base.syntax_nodes(ranges, limit))
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        self.paints = self.manifest.paints(&text.to_string());
        if let Some(base) = &mut self.base {
            base.update(edit, text, folding, window, cx);
        }
    }

    fn update_batch(
        &mut self,
        edits: &[(InputEdit, Rope)],
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        let Some((_, text)) = edits.last() else { return };
        self.paints = self.manifest.paints(&text.to_string());
        if let Some(base) = &mut self.base {
            base.update_batch(edits, folding, window, cx);
        }
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let base = match &self.base {
            Some(base) => base.styles(range, resolver),
            None => vec![(range.clone(), HighlightStyle::default())],
        };
        let style = |role| resolver.style_in(&self.language, name_of(role)).unwrap_or_default();
        over(base, &self.paints, range, style)
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        self.base.as_ref().map(|base| base.fold_ranges(text)).unwrap_or_default()
    }

    fn fold_ranges_for_edit(&self, range: Range<usize>, text: &Rope) -> Vec<FoldRange> {
        self.base.as_ref().map(|base| base.fold_ranges_for_edit(range, text)).unwrap_or_default()
    }
}

/// `base`, ordered runs that cover `range`, with `paints` in their places.
fn over<S: Clone>(
    base: Vec<(Range<usize>, S)>,
    paints: &[(Range<usize>, Role)],
    range: &Range<usize>,
    style: impl Fn(Role) -> S,
) -> Vec<(Range<usize>, S)> {
    let first = paints.partition_point(|(span, _)| span.end <= range.start);
    let mut shown = paints[first..].iter().take_while(|(span, _)| span.start < range.end).peekable();
    if shown.peek().is_none() {
        return base;
    }
    let mut out = Vec::with_capacity(base.len() * 2);
    // Up to where the text is covered.
    let mut at = range.start;
    for (run, plain) in base {
        at = at.max(run.start);
        while at < run.end {
            match shown.peek() {
                Some((span, role)) if span.start <= at => {
                    let end = span.end.min(range.end);
                    if at < end {
                        out.push((at..end, style(*role)));
                    }
                    at = at.max(end);
                    shown.next();
                }
                next => {
                    let end = next.map_or(run.end, |(span, _)| span.start.min(run.end));
                    out.push((at..end, plain.clone()));
                    at = end;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn paints_replace_what_is_under_them_and_keep_the_rest() {
        let base = vec![(0..4, "a"), (4..10, "b"), (10..12, "c")];
        let paints = [(2..6, Role::Version), (6..7, Role::Range), (9..11, Role::Source)];
        let all = over(base.clone(), &paints, &(0..12), name_of);
        let expected =
            [(0..2, "a"), (2..6, "number"), (6..7, "operator"), (7..9, "b"), (9..11, "string"), (11..12, "c")];
        assert_eq!(all, expected);
        // A part of the text, whose ends cut two of them.
        assert_eq!(
            over(vec![(3..10, "b")], &paints, &(3..10), name_of)[..],
            [(3..6, "number"), (6..7, "operator"), (7..9, "b"), (9..10, "string"),]
        );
        assert_eq!(over(base.clone(), &[], &(0..12), name_of), base);
    }

    /// A requirement has the same colours in `pyproject.toml` and in `requirements.txt`.
    #[test]
    fn python_requirements_look_alike() {
        let line = "uvicorn[standard,x]>=0.30,!=0.31; python_version < '3.12' and extra == 'a'";
        let of_pip = ide_language::conf::lines::requirements(line);
        let text = format!("[project]\ndependencies = [\"{line}\"]");
        let from = text.find("uvicorn").unwrap();
        let paints = Manifest::Pyproject.paints(&text);
        for (at, c) in line.char_indices().filter(|(_, c)| !c.is_whitespace()) {
            let pip = of_pip.iter().find(|(span, _)| span.contains(&at)).map(|(_, name)| *name);
            let own = paints.iter().find(|(span, _)| span.contains(&(from + at))).map(|(_, role)| name_of(*role));
            // Brackets and commas are as plain as each other.
            let plain =
                |name: Option<&'static str>| name.map(|n| if n.starts_with("punctuation") { "plain" } else { n });
            assert_eq!(plain(own), plain(pip), "{c} at {at}");
        }
    }

    #[test]
    fn a_language_chosen_by_the_user_wins() {
        assert!(factory("json", Path::new("package.json")).is_some());
        assert!(factory("plaintext", Path::new("package.json")).is_none());
        assert!(factory("json", Path::new("a.json")).is_none());
    }

    /// The colours of IntelliJ IDEA's Islands schemes.
    #[test]
    fn gradle_scripts_have_the_colours_of_idea() {
        for (id, marked, extension, property, argument) in
            [("dark", 0xb3ae60, 0x57aaf7, 0xc77dbb, 0x56c1d6), ("light", 0x800000, 0x00627a, 0x871094, 0x4a86e8)]
        {
            let theme = crate::theme::config_of(id, false).highlight.expect("highlight").syntax;
            for (role, colour, italic) in [
                (Role::Marked, marked, false),
                (Role::Extension, extension, true),
                (Role::Property, property, true),
                (Role::Mutable, property, true),
                (Role::Field, property, false),
                (Role::Argument, argument, false),
            ] {
                let style = theme.style_in("kotlin", name_of(role)).expect("a style");
                assert_eq!(style.color, Some(gpui_kit::rgb(colour).into()), "{role:?} in {id}");
                assert_eq!(style.font_style == Some(gpui_kit::FontStyle::Italic), italic, "{role:?} in {id}");
            }
            let key = theme.style_in("toml", "property").and_then(|s| s.color);
            assert_eq!(key, theme.style("keyword").and_then(|s| s.color), "keys of TOML in {id}");
        }
    }

    /// Every word of the table `tests/idea_colours/gradle.tsv`, in both themes, with its font and its line.
    #[test]
    fn gradle_scripts_match_the_table_of_idea() {
        /// Kotlin calls the extension `ProjectExtensionsKt.repositories` for a lambda: the method of `Project` takes a
        /// Groovy closure, as that of `dependencies` does, which the table has right.
        const WRONG_THERE: &str = "repositories";
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let table = std::fs::read_to_string(crate_dir.join("tests/idea_colours/gradle.tsv")).unwrap();
        crate::syntax::register_grammars();
        let hex = |c: gpui_kit::Hsla| {
            let c = gpui_kit::Rgba::from(c);
            let part = |v: f32| (v * 255.).round() as u8;
            format!("#{:02x}{:02x}{:02x}", part(c.r), part(c.g), part(c.b))
        };
        // The default text, which the schemes write in several ways.
        let plain = |c: &str| matches!(c, "text" | "#bcbec4" | "#080808" | "#000000");
        let (mut wrong, mut read) = (Vec::new(), 0);
        for row in table.lines().filter(|row| !row.starts_with('#')) {
            let cells: Vec<&str> = row.split('\t').collect();
            let [file, line, word, _, dark, light, ..] = cells[..] else { panic!("{row}") };
            let path = crate_dir.join("../../fixtures").join(file);
            let text = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
            let manifest = Manifest::of(&path).unwrap();
            let kotlin = manifest == Manifest::GradleKotlin;
            let at = text.find(line).unwrap_or_else(|| panic!("{line} in {file}")) + line.find(word).unwrap();
            // The parts of a coordinate are told apart on purpose.
            if word.contains(':') || word == WRONG_THERE && kotlin {
                continue;
            }
            read += 1;
            let language = if kotlin { "kotlin" } else { "groovy" };
            let paint = manifest.paints(&text).into_iter().find(|(span, _)| span.contains(&at));
            let name = match paint {
                Some((_, role)) => Some(name_of(role).to_owned()),
                None if kotlin => {
                    let mut base = gpui_kit::component::highlighter::SyntaxHighlighter::new(language);
                    let names = base.capture_names(&Rope::from_str(&text));
                    names.iter().rev().find(|(span, _)| span.contains(&at)).map(|(_, name)| name.to_string())
                }
                None => None,
            };
            for (id, want) in [("dark", dark), ("light", light)] {
                let theme = crate::theme::config_of(id, false).highlight.expect("highlight").syntax;
                let style = name.as_deref().and_then(|name| theme.style_in(language, name)).unwrap_or_default();
                let fonts: Vec<&str> = want.split(' ').collect();
                let shown = style.color.map_or("text".to_owned(), hex);
                let same = shown == fonts[0] || plain(&shown) && plain(fonts[0]);
                let italic = style.font_style == Some(gpui_kit::FontStyle::Italic);
                let under = style.underline.is_some();
                if !same || italic != fonts.contains(&"italic") || under != fonts.contains(&"underline") {
                    wrong.push(format!("{file} {line}: {word} in {id}: {shown} {italic} {under}, not {want}"));
                }
            }
        }
        assert!(read > 50, "{read} rows");
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// The group is no string, no name and no version, and can be read on the editor of Islands.
    #[test]
    fn a_group_is_told_from_what_is_beside_it() {
        for (id, background) in [("dark", 0x191a1c), ("light", 0xffffff)] {
            let theme = crate::theme::config_of(id, false).highlight.expect("highlight").syntax;
            let colour = |role| theme.style(name_of(role)).and_then(|s| s.color).expect("a colour");
            let group = colour(Role::Group);
            for other in [Role::Package, Role::Text, Role::Version, Role::Field, Role::Extension] {
                assert_ne!(group, colour(other), "{other:?} in {id}");
            }
            let light = |c: gpui_kit::Rgba| {
                let part = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
                0.2126 * part(c.r) + 0.7152 * part(c.g) + 0.0722 * part(c.b) + 0.05
            };
            let (a, b) = (light(group.into()), light(gpui_kit::rgb(background)));
            assert!(a.max(b) / a.min(b) >= 4.5, "{} in {id}", a.max(b) / a.min(b));
        }
    }

    #[test]
    fn scripts_keep_their_colours_when_a_server_answers() {
        let painter = painter("kotlin", Path::new("a/build.gradle.kts")).unwrap();
        assert_eq!(painter("plugins { application }"), [(0..7, "dsl.style4"), (10..21, "property.package")]);
        assert!(super::painter("kotlin", Path::new("A.kt")).is_none());
        assert!(super::painter("groovy", Path::new("build.gradle")).is_none(), "no server colours it");
    }

    #[test]
    fn every_role_has_a_colour_in_every_scheme() {
        use Role::*;
        let roles = [
            Package,
            Group,
            Joint,
            Text,
            Version,
            Range,
            Extra,
            Source,
            Distribution,
            Release,
            Annotation,
            Muted,
            Keyword,
            Separator,
            Comment,
            Variable,
            Marker,
            Program,
            Flag,
            Marked,
            Extension,
            Mutable,
            Static,
            Property,
            Field,
            Argument,
        ];
        for id in ["light", "dark", "dark-hc", "solarized-light", "solarized-dark"] {
            let theme = crate::theme::config_of(id, false).highlight.expect("highlight").syntax;
            for role in roles {
                assert!(theme.style(name_of(role)).is_some_and(|s| s.color.is_some()), "{role:?} in {id}");
            }
        }
    }
}
