//! Settings › Files, applied as a file is written: "Strip trailing spaces on save" and "Ensure every saved file ends
//! with a line break". `.editorconfig` (`trim_trailing_whitespace`, `insert_final_newline`) wins over both.

use ide_core::settings::Settings;
use ide_workspace::editorconfig::EditorConfigProps;
use std::ops::Range;
use std::time::{Duration, Instant};
use tree_sitter::Node;

const BLANK: [char; 2] = [' ', '\t'];

/// What a save may take from the text or add to it; [`plan`] settles it once the carets are known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cleaning {
    /// Trailing spaces to remove, by byte, in order.
    pub spaces: Vec<Range<usize>>,
    /// The last line is to end with a line break.
    pub newline: bool,
    /// The spaces on the lines the carets are on stay, also when the user asked for the save.
    pub keep_caret_line: bool,
}

/// The settings with the file's `.editorconfig` over them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    pub trim: bool,
    /// Only on the lines that are not in the text the file was read with.
    pub modified_only: bool,
    pub newline: bool,
    pub keep_caret_line: bool,
}

impl Rules {
    /// `insert_final_newline = false` adds none; one that is there stays.
    pub fn new(settings: &Settings, editorconfig: Option<&EditorConfigProps>) -> Self {
        let general = &settings.editor.general;
        Self {
            trim: editorconfig
                .and_then(|e| e.trim_trailing_whitespace)
                .unwrap_or(settings.files.trim_trailing_whitespace),
            modified_only: general.strip_trailing_scope != "all",
            newline: editorconfig.and_then(|e| e.insert_final_newline).unwrap_or(settings.files.ensure_final_newline),
            keep_caret_line: general.keep_trailing_on_caret_line,
        }
    }
}

/// Whether there is anything a save could clean: a quick look before the rules are read.
pub fn may_clean(text: &str) -> bool {
    !text.is_empty() && (!text.ends_with('\n') || trailing(text).next().is_some())
}

/// The spaces and tabs at the end of the lines of `text`, with the start of their line.
fn trailing(text: &str) -> impl Iterator<Item = (usize, Range<usize>)> + '_ {
    let mut at = 0;
    text.split_inclusive('\n').filter_map(move |line| {
        let start = at;
        at += line.len();
        let body = line.strip_suffix('\n').unwrap_or(line);
        let kept = body.trim_end_matches(BLANK).len();
        (kept < body.len()).then(|| (start, start + kept..start + body.len()))
    })
}

/// What saving `text` cleans. `base`: the text the file was read with.
pub fn cleaning(base: &str, text: &str, language: &str, extension: &str, rules: Rules) -> Cleaning {
    // A binary file opened as text is written as it is.
    if text.is_empty() || text.contains('\0') {
        return Cleaning::default();
    }
    let newline = rules.newline && !text.ends_with('\n');
    let mut found: Vec<_> = match rules.trim && !spaces_are_data(language, extension) {
        true => trailing(text).filter(|(start, spaces)| !line_keeps(language, &text[*start..spaces.end])).collect(),
        false => Vec::new(),
    };
    if !found.is_empty() && rules.modified_only {
        let old = unchanged(base, text);
        found.retain(|(start, _)| old.binary_search(start).is_err());
    }
    if !found.is_empty() {
        let content = Content::of(language, text);
        found.retain(|(_, spaces)| !content.holds(text, spaces.start));
    }
    Cleaning {
        spaces: found.into_iter().map(|(_, spaces)| spaces).collect(),
        newline,
        keep_caret_line: rules.keep_caret_line,
    }
}

/// Files whose trailing spaces mean something on any line: an empty line of context in a patch is a space, an empty
/// last column of a table is a tab.
fn spaces_are_data(language: &str, extension: &str) -> bool {
    language == "diff" || matches!(extension.to_ascii_lowercase().as_str(), "csv" | "tsv" | "tab" | "psv")
}

/// Whether the spaces at the end of this one line mean something.
fn line_keeps(language: &str, line: &str) -> bool {
    let body = line.trim_end_matches(BLANK);
    // `\ ` is an escaped space; without the space it would continue the line.
    if !(body.len() - body.trim_end_matches('\\').len()).is_multiple_of(2) {
        return true;
    }
    match language {
        // Two spaces are a hard line break.
        "markdown" | "mdx" => !body.is_empty() && line.ends_with("  "),
        // The value goes on to the end of the line.
        "properties" => !body.is_empty() && !body.trim_start().starts_with(['#', '!']),
        _ => false,
    }
}

/// The starts of the lines of `text` that `base` has too, in order.
fn unchanged(base: &str, text: &str) -> Vec<usize> {
    let lines = |s: &'_ str| s.split('\n').map(str::to_owned).collect::<Vec<_>>();
    let (old, new) = (lines(base), lines(text));
    let mut starts = Vec::with_capacity(new.len());
    let mut at = 0;
    for line in &new {
        starts.push(at);
        at += line.len() + 1;
    }
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (old_mid, new_mid) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let mut same: Vec<usize> = (0..head).chain(new.len() - tail..new.len()).collect();
    let deadline = Instant::now() + Duration::from_millis(500);
    let ops = similar::capture_diff_slices_deadline(similar::Algorithm::Myers, old_mid, new_mid, Some(deadline));
    if Instant::now() < deadline {
        let equal = ops.iter().filter(|op| op.tag() == similar::DiffTag::Equal);
        same.extend(equal.flat_map(|op| op.new_range()).map(|i| head + i));
    } else {
        // Cut short, the comparison calls lines changed that are not: any line the old text has counts as its own.
        let had: std::collections::HashSet<&String> = old_mid.iter().collect();
        same.extend(new_mid.iter().enumerate().filter(|(_, line)| had.contains(line)).map(|(i, _)| head + i));
    }
    same.sort_unstable();
    same.into_iter().map(|i| starts[i]).collect()
}

/// The strings that run over several lines: their trailing spaces are part of the value.
enum Content {
    /// Text without strings.
    Plain,
    Strings(Vec<Range<usize>>),
    /// Without a syntax tree to trust, a line after an opened and not closed quote counts as inside a string.
    Quotes {
        strings: Vec<Range<usize>>,
        single: bool,
    },
    /// Too large to be read: nothing is known about any line.
    Unknown,
}

impl Content {
    fn of(language: &str, text: &str) -> Self {
        if matches!(
            language,
            "plaintext"
                | "markdown"
                | "mdx"
                | "log"
                | "ignore"
                | "gitattributes"
                | "asciidoc"
                | "restructuredtext"
                | "latex"
                | "typst"
                | "ini"
                | "dotenv"
                | "properties"
                | "xcconfig"
                | "gomod"
                | "gowork"
        ) {
            return Self::Plain;
        }
        let read = |language: &str, text: &str| {
            crate::edit::literals::SYNTAX.with_parsed(&ide_core::LanguageId::new(language), text, &|| false, |p| {
                let mut found = Vec::new();
                strings(p.tree.root_node(), text, &mut found);
                (found, p.tree.root_node().has_error())
            })
        };
        match read(language, text) {
            Ok((mut found, broken)) => {
                for script in scripts(language, text) {
                    let at = script.start;
                    if let Ok((inner, _)) = read("typescript", &text[script]) {
                        found.extend(inner.into_iter().map(|r| r.start + at..r.end + at));
                    }
                }
                match broken {
                    true => Self::Quotes { strings: found, single: false },
                    false => Self::Strings(found),
                }
            }
            Err(ide_language::TreeError::Unsupported) => Self::Quotes { strings: Vec::new(), single: true },
            Err(_) => Self::Unknown,
        }
    }

    /// Whether the character at `at` is inside a string.
    fn holds(&self, text: &str, at: usize) -> bool {
        let inside = |strings: &[Range<usize>]| strings.iter().any(|r| r.contains(&at));
        match self {
            Self::Plain => false,
            Self::Strings(strings) => inside(strings),
            Self::Quotes { strings, single } => inside(strings) || open_quote(&text[..at], *single),
            Self::Unknown => true,
        }
    }
}

/// Whether `before` leaves `"""`, `'''` or a backtick open; with `single`, also a plain quote.
fn open_quote(before: &str, single: bool) -> bool {
    let mut rest = before.to_owned();
    for triple in ["\"\"\"", "'''"] {
        if rest.matches(triple).count() & 1 == 1 {
            return true;
        }
        rest = rest.replace(triple, "");
    }
    let odd = |quote: char| rest.matches(quote).count() & 1 == 1;
    odd('`') || single && (odd('"') || odd('\''))
}

/// The scripts inside a page, whose own tree has them as raw text.
fn scripts(language: &str, text: &str) -> Vec<Range<usize>> {
    if !matches!(
        language,
        "html" | "vue" | "svelte" | "astro" | "php" | "razor" | "blade" | "jsp" | "erb" | "django-html"
    ) {
        return Vec::new();
    }
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(tag) = lower[at..].find("<script").map(|i| at + i) {
        let Some(start) = lower[tag..].find('>').map(|i| tag + i + 1) else { break };
        let end = lower[start..].find("</script").map_or(text.len(), |i| start + i);
        found.push(start..end);
        at = end;
    }
    found
}

/// The parts of `node` that are the value of a string, the code inside it left out.
fn strings(node: Node<'_>, text: &str, found: &mut Vec<Range<usize>>) {
    let kind = node.kind();
    let code = kind.starts_with("interpolat") && !kind.contains("string")
        || matches!(
            kind,
            "string_interpolation" | "template_substitution" | "command_substitution" | "template_interpolation"
        );
    let value = !code
        && node.is_named()
        && ([
            "string",
            "heredoc",
            "nowdoc",
            "text_block",
            "block_scalar",
            "sigil",
            "quoted_",
            "char_literal",
            "cdsect",
        ]
        .iter()
        .any(|k| kind.to_ascii_lowercase().contains(k)));
    if value && kind != "block_scalar" && node.start_position().row == node.end_position().row {
        return;
    }
    let mut cursor = node.walk();
    if !value {
        for child in node.children(&mut cursor) {
            strings(child, text, found);
        }
        return;
    }
    // Between the pieces of code.
    let mut at = node.start_byte();
    let mut inner = Vec::new();
    code_in(node, &mut inner);
    for part in inner {
        found.push(at..part.start_byte());
        strings(part, text, found);
        at = part.end_byte();
    }
    let mut end = node.end_byte();
    // YAML's tree leaves out the spaces of the last line of a block, which are part of its value.
    if kind == "block_scalar" && !text[..end].ends_with('\n') {
        end += text[end..].find('\n').unwrap_or(text.len() - end);
    }
    found.push(at..end);
}

/// The interpolated code of the string `node`, in order.
fn code_in<'t>(node: Node<'t>, found: &mut Vec<Node<'t>>) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let kind = child.kind();
        if kind.starts_with("interpolat") && !kind.contains("string")
            || matches!(
                kind,
                "string_interpolation" | "template_substitution" | "command_substitution" | "template_interpolation"
            )
        {
            found.push(child);
        } else {
            code_in(child, found);
        }
    }
}

/// The edits of `cleaning`, and whether spaces stayed because a caret is on their line. `carets`: the ends of every
/// selection. `automatic`: nobody asked for this save, so whoever types on must not notice it.
pub fn plan(cleaning: &Cleaning, text: &str, carets: &[usize], automatic: bool) -> (Vec<(Range<usize>, String)>, bool) {
    let keep = automatic || cleaning.keep_caret_line;
    let on_line = |spaces: &Range<usize>| {
        let start = text[..spaces.start].rfind('\n').map_or(0, |i| i + 1);
        carets.iter().any(|at| (start..=spaces.end).contains(at))
    };
    let mut edits: Vec<_> =
        cleaning.spaces.iter().filter(|s| !(keep && on_line(s))).map(|s| (s.clone(), String::new())).collect();
    let kept = edits.len() < cleaning.spaces.len();
    if cleaning.newline {
        let last = text.rfind('\n').map_or(0, |i| i + 1);
        let blank = text[last..].trim_matches(BLANK).is_empty();
        // The indent of a line somebody is about to type on, or a line that goes away with its spaces.
        let goes = edits.last().is_some_and(|(r, _)| *r == (last..text.len()));
        if !(blank && (goes || on_line(&(last..text.len())))) {
            edits.push((text.len()..text.len(), "\n".into()));
        }
    }
    (edits, kept)
}

/// Where a caret at `at` is after `edits`: a line break added at the end of the file does not take it along.
pub fn caret_after(edits: &[(Range<usize>, String)], at: usize) -> usize {
    let removed: usize =
        edits.iter().filter(|(_, new)| new.is_empty()).map(|(r, _)| r.end.min(at) - r.start.min(at)).sum();
    at - removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const RULES: Rules = Rules { trim: true, modified_only: true, newline: true, keep_caret_line: true };

    fn saved_as(base: &str, text: &str, language: &str, rules: Rules, carets: &[usize]) -> String {
        let (edits, _) = plan(&cleaning(base, text, language, "", rules), text, carets, false);
        let mut out = text.to_owned();
        for (range, new) in edits.into_iter().rev() {
            out.replace_range(range, &new);
        }
        out
    }

    fn saved(base: &str, text: &str, language: &str) -> String {
        saved_as(base, text, language, RULES, &[])
    }

    #[test]
    fn only_the_lines_the_user_changed_lose_their_spaces() {
        let base = "old  \n\t\nkeep \nlast  \n";
        let text = "old  \nnew \t \n\t\nkeep \nchanged  \n    \n";
        assert_eq!(saved(base, text, "plaintext"), "old  \nnew\n\t\nkeep \nchanged\n\n");
        assert_eq!(
            saved_as(base, text, "plaintext", Rules { modified_only: false, ..RULES }, &[]),
            "old\nnew\n\nkeep\nchanged\n\n"
        );
        assert_eq!(saved_as(base, text, "plaintext", Rules { trim: false, ..RULES }, &[]), text);
        assert_eq!(saved(base, base, "plaintext"), base);
        // Other blanks are characters of the text.
        assert_eq!(saved("", "a\u{a0}\nb\u{c}\n", "plaintext"), "a\u{a0}\nb\u{c}\n");
    }

    #[test]
    fn a_long_rewrite_never_takes_an_old_line_for_a_new_one() {
        let base: String = (0..30_000).map(|i| format!("{i}  \n")).collect();
        let text: String = (0..30_000).map(|i| format!("{}{i}  \n", if i % 2 == 0 { "x" } else { "" })).collect();
        let kept: String =
            (0..30_000).map(|i| if i % 2 == 0 { format!("x{i}\n") } else { format!("{i}  \n") }).collect();
        assert!(saved(&base, &text, "plaintext") == kept);
    }

    #[test]
    fn a_file_ends_with_one_line_break_and_an_empty_one_stays_empty() {
        assert_eq!(saved("", "", "plaintext"), "");
        assert_eq!(saved("a", "b", "plaintext"), "b\n");
        assert_eq!(saved("a", "b\n", "plaintext"), "b\n");
        assert_eq!(saved("a\n", "a\n   ", "plaintext"), "a\n", "a last line of spaces goes away");
        assert_eq!(saved("a\n  ", "b\n  ", "plaintext"), "b\n  \n", "one that was there stays");
        assert_eq!(saved("", "  ", "plaintext"), "");
        assert_eq!(saved_as("a", "b", "plaintext", Rules { newline: false, ..RULES }, &[]), "b");
    }

    #[test]
    fn the_line_of_a_caret_keeps_its_spaces() {
        let text = "one  \ntwo  \n    ";
        assert_eq!(saved_as("", text, "plaintext", RULES, &[4]), "one  \ntwo\n");
        assert_eq!(
            saved_as("", text, "plaintext", RULES, &[text.len()]),
            "one\ntwo\n    ",
            "nor a line break after it"
        );
        let strict = Rules { keep_caret_line: false, ..RULES };
        assert_eq!(saved_as("", "one  \n", "plaintext", strict, &[4]), "one\n");
        let found = cleaning("", "one  \n", "plaintext", "", strict);
        assert_eq!(plan(&found, "one  \n", &[4], true), (Vec::new(), true), "an automatic save keeps them always");
    }

    #[test]
    fn a_caret_keeps_its_place_in_the_text() {
        let text = "one  \ntwo";
        let (edits, _) = plan(&cleaning("", text, "plaintext", "", RULES), text, &[9], true);
        assert_eq!(edits, [(3..5, String::new()), (9..9, "\n".into())]);
        assert_eq!([0, 3, 4, 5, 6, 9].map(|at| caret_after(&edits, at)), [0, 3, 3, 3, 4, 7]);
    }

    #[test]
    fn spaces_that_mean_something_stay() {
        assert_eq!(saved("", "a  \nb \n   \nc   \n", "markdown"), "a  \nb\n\nc   \n");
        assert_eq!(saved("", "k=v  \n# c  \n  \n", "properties"), "k=v  \n# c\n\n");
        assert_eq!(saved("", "a \\ \nb \\\\ \n", "shellscript"), "a \\ \nb \\\\\n", "an escaped space");
        assert_eq!(saved("", " \n+a  \n", "diff"), " \n+a  \n");
        assert_eq!(
            cleaning("", "a\t\t\n", "plaintext", "TSV", RULES),
            Cleaning { keep_caret_line: true, ..Default::default() }
        );
        assert_eq!(cleaning("", "a\0  \nb", "plaintext", "", RULES), Cleaning::default(), "a binary file");
    }

    #[test]
    fn strings_over_several_lines_keep_their_spaces() {
        for (language, text, expected) in [
            ("python", "a = \"\"\"x  \n  \ny\"\"\"  \nb = 1  \n", "a = \"\"\"x  \n  \ny\"\"\"\nb = 1\n"),
            ("typescript", "a = `x  \n${b(  \n)}  \n`;  \n", "a = `x  \n${b(\n)}  \n`;\n"),
            ("javascriptreact", "a = `x  \n`;  \n", "a = `x  \n`;\n"),
            (
                "java",
                "class A { String s = \"\"\"\n  x  \n  \"\"\"; }  \n",
                "class A { String s = \"\"\"\n  x  \n  \"\"\"; }\n",
            ),
            ("kotlin", "val a = \"\"\"x  \ny\"\"\"  \n", "val a = \"\"\"x  \ny\"\"\"\n"),
            ("rust", "const A: &str = \"x  \ny\";  \n", "const A: &str = \"x  \ny\";\n"),
            ("rust", "const A: &str = r#\"x  \ny\"#;  \n", "const A: &str = r#\"x  \ny\"#;\n"),
            ("go", "package a  \n\nvar b = `x  \n`  \n", "package a\n\nvar b = `x  \n`\n"),
            ("csharp", "var a = @\"x  \ny\";  \n", "var a = @\"x  \ny\";\n"),
            ("cpp", "auto a = R\"(x  \ny)\";  \n", "auto a = R\"(x  \ny)\";\n"),
            ("swift", "let a = \"\"\"\n  x  \n  \"\"\"  \n", "let a = \"\"\"\n  x  \n  \"\"\"\n"),
            ("ruby", "a = <<~T  \n  x  \nT\nb = 1  \n", "a = <<~T\n  x  \nT\nb = 1\n"),
            ("php", "<?php\n$a = <<<T\n  x  \n  T;\n$b = 1;  \n", "<?php\n$a = <<<T\n  x  \n  T;\n$b = 1;\n"),
            ("shellscript", "cat <<T\nx  \nT\nls  \n", "cat <<T\nx  \nT\nls\n"),
            ("yaml", "a: |\n  x  \n  y  \nb: 1  \n", "a: |\n  x  \n  y  \nb: 1\n"),
            ("toml", "a = \"\"\"\nx  \n\"\"\"  \n", "a = \"\"\"\nx  \n\"\"\"\n"),
            ("lua", "a = [[x  \n]]  \n", "a = [[x  \n]]\n"),
            ("nix", "''  \n  x  \n''  \n", "''  \n  x  \n''\n"),
            ("html", "<script>a = `x  \n`;  \n</script>  \n", "<script>a = `x  \n`;\n</script>\n"),
            ("vue", "<script>\na = `x  \n`;  \n</script>  \n", "<script>\na = `x  \n`;\n</script>\n"),
            ("groovy", "a = '''x  \n'''  \nb = 1  \n", "a = '''x  \n'''\nb = 1\n"),
            ("sql", "select 'x  \ny'  \n", "select 'x  \ny'\n"),
        ] {
            assert_eq!(saved("", text, language), expected, "{language}");
        }
    }

    #[test]
    fn a_string_that_is_not_closed_yet_keeps_its_spaces() {
        assert_eq!(saved("", "b = 1  \na = \"\"\"x  \n  y  \n", "python"), "b = 1\na = \"\"\"x  \n  y  \n");
    }

    #[test]
    fn editorconfig_wins_over_the_settings() {
        let mut settings = Settings::default();
        assert_eq!(Rules::new(&settings, None), RULES);
        let file = |trim, newline| EditorConfigProps {
            trim_trailing_whitespace: trim,
            insert_final_newline: newline,
            ..Default::default()
        };
        let read = |s: &Settings, e: EditorConfigProps| {
            let r = Rules::new(s, Some(&e));
            (r.trim, r.newline)
        };
        assert_eq!(read(&settings, file(Some(false), Some(false))), (false, false));
        assert_eq!(read(&settings, file(None, Some(false))), (true, false));
        (settings.files.trim_trailing_whitespace, settings.files.ensure_final_newline) = (false, false);
        assert_eq!(read(&settings, file(Some(true), Some(true))), (true, true));
        assert_eq!(read(&settings, file(None, None)), (false, false));
        settings.editor.general.strip_trailing_scope = "all".into();
        assert!(!Rules::new(&settings, None).modified_only);
    }
}
