//! The editor's colours against those of IntelliJ IDEA, word by word: the tables of `tests/idea_colours`.

use crate::code::hints::{FileKind, TOKEN_TYPES, Token, token_name};
use crate::ui::theme;
use gpui_kit::component::highlighter::{HighlightTheme, HighlightThemeStyle, SyntaxHighlighter};
use gpui_kit::component::input::Rope;
use gpui_kit::{FontStyle, FontWeight, HighlightStyle, Hsla, Rgba};
use std::path::Path;

/// `#rrggbb`, rounded: the integer of a colour drops what the way over HSL took off.
pub(crate) fn hex(color: Hsla) -> String {
    let (c, byte) = (Rgba::from(color), |v: f32| (v * 255.).round() as u8);
    format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
}

fn shown(style: Option<HighlightStyle>, plain: &str) -> String {
    let style = style.unwrap_or_default();
    let mut out = vec![style.color.map_or(plain.to_owned(), hex)];
    if style.font_weight.is_some_and(|w| w > FontWeight::MEDIUM) {
        out.push("bold".into());
    }
    if style.font_style == Some(FontStyle::Italic) {
        out.push("italic".into());
    }
    out.extend(style.background_color.map(|c| format!("bg {}", hex(c))));
    if style.underline.is_some() {
        out.push("underline".into());
    }
    out.join(" ")
}

/// The cell of a table, without the colour of an underline: the editor's has the colour of its word.
fn wanted(cell: &str, plain: &str) -> String {
    let cell = cell.split(" underline").next().unwrap_or_default().to_owned()
        + if cell.contains(" underline") { " underline" } else { "" };
    match cell.strip_prefix("text") {
        Some(rest) => format!("{plain}{rest}"),
        None => cell,
    }
}

fn styles(language: &str, text: &str, theme: &HighlightThemeStyle) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let mut own = (*HighlightTheme::default_dark()).clone();
    own.style = theme.clone();
    if language == "properties" {
        let tokens = crate::edit::paint::linehl::properties(text).2;
        return crate::edit::paint::helm::token_styles(language, &tokens, &(0..text.len()), &own);
    }
    let mut highlighter = SyntaxHighlighter::new(language);
    highlighter.update(None, &Rope::from_str(text), None);
    highlighter.styles(&(0..text.len()), &own)
}

/// The style of a token a server sends: `method+static`.
fn of_token(language: &str, word: &str, token: &str, theme: &HighlightThemeStyle) -> Option<HighlightStyle> {
    let mut parts = token.split('+');
    let kind = parts.next()?;
    let modifiers: Vec<&str> = parts.collect();
    let file = FileKind { grammar: language.to_owned(), ..Default::default() };
    let token = Token { kind, modifiers: &|m| modifiers.contains(&m), word, at: (0, 0) };
    theme.syntax.style_in(language, TOKEN_TYPES[token_name(&token, &file)?])
}

fn differences(language: &str, table: &str) -> Vec<String> {
    crate::edit::paint::syntax::register_grammars();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let mut out = Vec::new();
    for row in table.lines().filter(|l| !l.starts_with('#')) {
        let cells: Vec<&str> = row.split('\t').collect();
        let [file, line, word, key, dark, light, note] = cells[..] else { panic!("{row}") };
        if note.starts_with("not ours:") {
            continue;
        }
        // What the editor has instead of IDEA's colours, by decision of the project's owner.
        let (note, own) = note.split_once(" => ").map_or((note, None), |(note, own)| (note, own.split_once(" / ")));
        let (dark, light) = own.unwrap_or((dark, light));
        let text = std::fs::read_to_string(fixtures.join(file)).unwrap().replace("\r\n", "\n");
        let at = text.find(line).unwrap_or_else(|| panic!("{file}: {line}")) + line.find(word).unwrap();
        for (is_dark, want) in [(true, dark), (false, light)] {
            // The open sources don't say.
            if want == "?" {
                continue;
            }
            let theme = theme::config(is_dark).highlight.unwrap();
            let plain = shown(theme.syntax.style("variable"), "none");
            let style = match note.split_once(": ") {
                Some(("server", token)) => of_token(language, word, token, &theme),
                // What another part of the editor paints.
                Some(("role", name)) => theme.syntax.style_in(language, name),
                _ => {
                    let found = styles(language, &text, &theme).into_iter().find(|(r, _)| r.contains(&at));
                    found.map(|(_, style)| style)
                }
            };
            // Comments are as faint as IDEA has them.
            if let Some(color) = own.and_then(|_| style?.color).filter(|_| !key.ends_with("COMMENT")) {
                let island = theme::Palette::of(is_dark).island;
                assert!(theme::contrast(color, island) >= 4.5, "{file}: {word}");
            }
            let (have, want) = (shown(style, &plain), wanted(want, &plain));
            if have != want {
                let name = if is_dark { "dark" } else { "light" };
                out.push(format!("{language} {name}: `{word}` of `{line}` ({key}) is {have}, in IDEA {want}"));
            }
        }
    }
    out
}

/// The colour of `word` in a text of `language` in Islands Dark.
fn dark(language: &str, text: &str, word: &str) -> String {
    crate::edit::paint::syntax::register_grammars();
    let theme = theme::config(true).highlight.unwrap();
    let at = text.find(word).unwrap();
    let found = styles(language, text, &theme).into_iter().find(|(r, _)| r.contains(&at));
    shown(found.map(|(_, style)| style), "#bcbec4")
}

#[test]
fn a_script_in_html_has_the_colours_of_its_language() {
    let text = "<p></p><script>document.getElementById(\"app\"); list.hidden = false;</script>\n";
    for (word, color) in [
        ("<p", "#d5b778"),
        ("(\"app", "#bcbec4"),
        ("; list", "#bcbec4"),
        (".hidden", "#bcbec4"),
        ("hidden", "#c77dbb"),
        ("false", "#cf8e6d"),
        ("getElementById", "#56a8f5"),
        ("document", "#c77dba italic"),
    ] {
        assert_eq!(dark("html", text, word), color, "{word}");
    }
}

#[test]
fn names_have_one_colour_where_they_are_declared_and_used() {
    let java = "class Cart<T extends Line> { static final int MAX_LINES = 1; T first; int f() { return MAX_LINES; } }";
    for (word, color) in [
        ("T extends", "#16baac"),
        ("T first", "#16baac"),
        ("MAX_LINES =", "#c77dbb italic"),
        ("MAX_LINES;", "#c77dbb italic"),
    ] {
        assert_eq!(dark("java", java, word), color, "{word}");
    }
    let go = "package a\n\nconst maxOrders = 1\n\nfunc f() int { return maxOrders }\n";
    for word in ["maxOrders =", "maxOrders }"] {
        assert_eq!(dark("go", go, word), "#c77dbb italic", "{word}");
    }
}

macro_rules! tables {
    ($($name:ident $grammar:literal $file:literal;)*) => {$(
        #[test]
        fn $name() {
            let found = differences($grammar, include_str!(concat!("../../../tests/idea_colours/", $file, ".tsv")));
            assert!(found.is_empty(), "{}", found.join("\n"));
        }
    )*};
}

tables! {
    css_has_the_colours_of_idea "css" "css";
    go_has_the_colours_of_idea "go" "go";
    html_has_the_colours_of_idea "html" "html";
    java_has_the_colours_of_idea "java" "java";
    javascript_has_the_colours_of_idea "javascript" "javascript";
    json_has_the_colours_of_idea "json" "json";
    markdown_has_the_colours_of_idea "markdown" "markdown";
    properties_have_the_colours_of_idea "properties" "properties";
    python_has_the_colours_of_idea "python" "python";
    shell_has_the_colours_of_idea "bash" "shellscript";
    sql_has_the_colours_of_idea "sql" "sql";
    toml_has_the_colours_of_idea "toml" "toml";
    typescript_has_the_colours_of_idea "typescript" "typescript";
    xml_has_the_colours_of_idea "xml" "xml";
    yaml_has_the_colours_of_idea "yaml" "yaml";
}
