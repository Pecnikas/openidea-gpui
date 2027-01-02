//! The SQL inside a file's strings as texts of their own, for completion and the check of its names. What is SQL is
//! decided by [`string_injections`]: a language that names its strings there has the rest for free.

use crate::syntax::langcomment::{Host, Quote, string_injections, takes_language_comments};
use crate::syntax::{LanguageId, Syntax};
use std::ops::Range;

/// Stands in [`EmbeddedSql::text`] for a value known only at run time.
pub const VALUE: char = '\u{FFFC}';

/// One SQL text of a file, put together from its strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedSql {
    pub text: String,
    /// Something is joined before or after it, so it may be a part of a statement.
    pub open: bool,
    /// In order.
    pieces: Vec<Piece>,
}

/// A part of a text that stands in the file as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Piece {
    /// Where it begins in [`EmbeddedSql::text`].
    own: usize,
    /// Its bytes in the file.
    file: Range<usize>,
    /// Of the string it is in: each of several joined ones has its own.
    quote: Option<Quote>,
}

impl EmbeddedSql {
    /// The piece with the byte `at` of the file. Between two that touch, the caret is at the end of the first.
    fn piece(&self, at: usize) -> Option<&Piece> {
        self.pieces.iter().find(|p| p.file.start <= at && at <= p.file.end)
    }

    /// The place in `text` of the byte `at` of the file.
    pub fn offset(&self, at: usize) -> Option<usize> {
        self.piece(at).map(|p| p.own + at - p.file.start)
    }

    /// The bytes of the file from the place `own` of `text` to the byte `at`; none when a quote, an escape or a value is
    /// between them.
    pub fn up_to(&self, own: usize, at: usize) -> Option<Range<usize>> {
        let piece = self.piece(at)?;
        let start = piece.file.start + own.checked_sub(piece.own)?;
        (start <= at).then_some(start..at)
    }

    /// What has to be escaped in the string at the byte `at` of the file.
    pub fn quote(&self, at: usize) -> Option<Quote> {
        self.piece(at)?.quote
    }

    /// The bytes of the file that `range` of `text` is; none when it is not in one piece.
    pub fn in_file(&self, range: Range<usize>) -> Option<Range<usize>> {
        let piece = self.pieces.iter().rfind(|p| p.own <= range.start)?;
        let (start, end) = (piece.file.start + range.start - piece.own, piece.file.start + range.end - piece.own);
        (end <= piece.file.end).then_some(start..end)
    }
}

enum Joint {
    /// Quotes and `+`: the text goes on.
    None,
    /// An escaped line break or tab.
    Space,
    /// An escaped quote.
    Quote,
    Value,
}

/// The last two go on with the string on the next line in Rust.
const SPACES: [&str; 5] = ["\\n", "\\t", "\\r", "\\\n", "\\\r\n"];

/// Kotlin's calls on a raw string that leave its SQL as it is.
const TRIMS: [&str; 2] = [".trimIndent()", ".trimMargin()"];

/// What can stand between the quotes of two strings that are one text, besides `+`: PHP's `.`, and what begins a string
/// in Python and C#.
const PREFIXES: [&str; 12] = [".", "f", "F", "r", "R", "rf", "fr", "u", "$", "@", "$@", "@$"];

fn joint(gap: &str) -> Joint {
    if gap == "\\\"" {
        return Joint::Quote;
    }
    let quote = |c: char| matches!(c, '"' | '\'');
    let between = gap.trim_start_matches(quote).trim_end_matches(quote);
    if between.len() + 2 <= gap.len() && PREFIXES.contains(&between.trim().trim_start_matches('+').trim_start()) {
        return Joint::None;
    }
    // The margin of a line, in a string that `trimMargin()` takes it off.
    if gap.trim_start() == "|" {
        return Joint::Space;
    }
    let gap = &TRIMS.iter().fold(gap.to_owned(), |code, call| code.replace(call, ""));
    let code = SPACES.iter().fold(gap.to_owned(), |code, escape| code.replace(escape, ""));
    if !code.chars().all(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '+' | '(' | ')')) {
        Joint::Value
    } else if code.len() < gap.len() || code.trim().is_empty() {
        Joint::Space
    } else {
        Joint::None
    }
}

/// Whether the file joins something to the string whose text `whole` is.
fn joined(text: &str, whole: &Range<usize>) -> bool {
    let quote = |c: char| matches!(c, '"' | '\'' | '`');
    let (mut before, mut after) = (&text[..whole.start], &text[whole.end..]);
    while let Some(rest) = SPACES.iter().find_map(|e| before.strip_suffix(e)) {
        before = rest.trim_end();
    }
    while let Some(rest) = SPACES.iter().find_map(|e| after.strip_prefix(e)) {
        after = rest.trim_start();
    }
    // A value inside the string itself: `… %s"`.
    if !before.ends_with(quote) || !after.starts_with(quote) {
        return true;
    }
    let before = before.trim_end_matches(quote).trim_end_matches(|c: char| c.is_whitespace() || c == '(');
    let mut after = after.trim_start_matches(quote).trim_start_matches(|c: char| c.is_whitespace() || c == ')');
    while let Some(rest) = TRIMS.iter().find_map(|call| after.strip_prefix(call)) {
        after = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ')');
    }
    // PHP joins with a `.`, which in the other languages calls a method: `"…".format(…)`.
    let php = before.ends_with(" .") || before.ends_with(" .=") || after.starts_with(". ") || after.starts_with(".$");
    before.ends_with('+') || before.ends_with("+=") || after.starts_with('+') || php
}

impl Syntax {
    /// The SQL texts in the strings of a file, in order.
    pub fn embedded_sql(&self, language: &LanguageId, text: &str) -> Vec<EmbeddedSql> {
        if !takes_language_comments(language.as_str()) {
            return Vec::new();
        }
        let read = |p: crate::syntax::ParsedTree<'_>| {
            let (root, host) = (p.tree.root_node(), Host::of(p.grammar));
            let quoted = |range: Range<usize>| {
                let quote = host.and_then(|h| h.quote_at(root, range.start, text));
                (range, quote)
            };
            let sql = string_injections(p.grammar, root, text).into_iter().filter(|(name, _)| name == "sql");
            sql.map(|(_, ranges)| ranges.into_iter().map(quoted).collect()).collect()
        };
        let mut found: Vec<Vec<(Range<usize>, Option<Quote>)>> =
            self.with_parsed(language, text, &|| false, read).unwrap_or_default();
        found.retain(|ranges| !ranges.is_empty());
        found.sort_by_key(|ranges| ranges[0].0.start);

        let mut out: Vec<EmbeddedSql> = Vec::new();
        for ranges in found {
            let begin = ranges[0].0.start;
            // The colours of one string come in parts where only `\n` keeps two words apart.
            let last = out.last_mut().filter(|sql| {
                let end = sql.pieces.last().map_or(0, |p| p.file.end);
                end < begin && text[end..begin].contains('\\') && matches!(joint(&text[end..begin]), Joint::Space)
            });
            let sql = match last {
                Some(sql) => sql,
                None => {
                    out.push(EmbeddedSql { text: String::new(), open: false, pieces: Vec::new() });
                    out.last_mut().expect("just added")
                }
            };
            for (range, quote) in ranges {
                if let Some(before) = sql.pieces.last() {
                    match joint(text.get(before.file.end..range.start).unwrap_or_default()) {
                        Joint::None => {}
                        Joint::Space => sql.text.push(' '),
                        Joint::Quote => sql.text.push('"'),
                        Joint::Value => sql.text.push(VALUE),
                    }
                }
                sql.pieces.push(Piece { own: sql.text.len(), file: range.clone(), quote });
                sql.text.push_str(&text[range]);
            }
        }
        for sql in &mut out {
            let whole = sql.pieces[0].file.start..sql.pieces[sql.pieces.len() - 1].file.end;
            sql.open = joined(text, &whole);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(language: &str, text: &str) -> Vec<EmbeddedSql> {
        Syntax::new().embedded_sql(&LanguageId::new(language), text)
    }

    #[test]
    fn strings_are_one_text_with_places_for_values() {
        for (value, expected, open) in [
            ("`SELECT id FROM book`", "SELECT id FROM book", false),
            ("\"SELECT id \" +\n\t\"FROM book\"", "SELECT id FROM book", false),
            ("`SELECT ` + columns + ` FROM book`", "SELECT \u{FFFC} FROM book", false),
            ("\"SELECT id\\nFROM book\\n\\tWHERE id = 1\"", "SELECT id FROM book WHERE id = 1", false),
            ("fmt.Sprintf(\"SELECT id FROM %s WHERE id = 1\", t)", "SELECT id FROM \u{FFFC} WHERE id = 1", false),
            ("`SELECT id FROM ` + table", "SELECT id FROM ", true),
            ("prefix + `SELECT id FROM book`", "SELECT id FROM book", true),
            ("(`SELECT id FROM book`)", "SELECT id FROM book", false),
            ("\"SELECT id\\n\" +\n\t\"FROM book\\n\"", "SELECT id FROM book", false),
            ("\"SELECT id\" +\n\t\"\\nFROM book\"", "SELECT id FROM book", false),
            ("fmt.Sprintf(`SELECT id FROM book %s`, where)", "SELECT id FROM book ", true),
        ] {
            let text = format!("package a\n\nfunc f() {{\n\tq := {value}\n}}\n");
            let found = read("go", &text);
            assert_eq!(found.len(), 1, "{value}");
            assert_eq!((found[0].text.as_str(), found[0].open), (expected, open), "{value}");
        }
        let found = read("go", "package a\n\nfunc f() {\n\tq += ` WHERE id = 1`\n}\n");
        assert!(found[0].open);
    }

    #[test]
    fn places_go_both_ways() {
        let text = "package a\n\nconst q = \"SELECT é, \" + x + \" FROM book\"\n";
        let sql = &read("go", text)[0];
        let own = sql.text.find("book").unwrap();
        let file = text.find("book").unwrap();
        assert_eq!(sql.in_file(own..own + 4), Some(file..file + 4));
        assert_eq!(sql.offset(file + 2), Some(own + 2));
        assert_eq!(sql.offset(text.find("+ x").unwrap() + 2), None);
        assert_eq!(sql.in_file(0..own + 4), None);
        assert_eq!(sql.up_to(own, file + 4), Some(file..file + 4));
        assert_eq!(sql.up_to(0, file + 4), None);
    }

    /// The quote of each string that the first SQL of `text` is read from, and whether it is escaped there.
    fn quotes(language: &str, text: &str) -> Vec<Option<(char, bool)>> {
        let sql = &read(language, text)[0];
        sql.pieces.iter().map(|p| sql.quote(p.file.start).map(|q| (q.mark, q.escapes))).collect()
    }

    #[test]
    fn each_joined_string_has_its_own_quote() {
        let go = |value: &str| quotes("go", &format!("package a\n\nconst q = {value}\n"));
        let (plain, raw) = (Some(('"', true)), Some(('`', false)));
        assert_eq!(go(r#"`SELECT id ` + "FROM book""#), [raw, plain]);
        assert_eq!(go(r#"`SELECT id ` + "\nFROM book""#), [raw, plain]);
        assert_eq!(go(r#""SELECT id\nFROM " + `book`"#), [plain, plain, raw]);
        let python = "# language=SQL\nq = (r'SELECT id ' + \"FROM book \" + \"\"\"WHERE id = 1\"\"\")\n";
        assert_eq!(quotes("python", python), [Some(('\'', false)), plain, None]);
        let script = "// language=SQL\nconst q = `SELECT id ` + 'FROM book'\n";
        assert_eq!(quotes("javascript", script), [Some(('`', true)), Some(('\'', true))]);
    }

    #[test]
    fn a_caret_before_the_next_string_stays_in_its_own() {
        let text = "package a\n\nconst q = \"SELECT id FROM \" + \"book\"\n";
        let sql = &read("go", text)[0];
        let at = text.find("\" + ").unwrap();
        assert_eq!(sql.up_to(sql.offset(at).unwrap(), at), Some(at..at));
    }

    #[test]
    fn kotlin_calls_take_one_text() {
        for (value, expected, open) in [
            ("\"select id from orders\"", "select id from orders", false),
            ("\"select id from $table\"", "select id from ", true),
            (
                "\"select id from orders where id = ${id + 1} and x\"",
                "select id from orders where id = \u{FFFC} and x",
                false,
            ),
            ("\"select id\\nfrom orders\"", "select id from orders", false),
            ("\"select id \" +\n        \"from orders\"", "select id from orders", false),
            ("\"select id \" + from", "select id ", true),
            ("\"\"\"select id\n  from orders\"\"\".trimIndent()", "select id\n  from orders", false),
            ("\"\"\"select id \"\"\".trimIndent() + \"from orders\"", "select id from orders", false),
            ("\"\"\"select id \"\"\".trimIndent() + from", "select id ", true),
            ("(\"select id \" + \"from orders\").trimIndent() + where", "select id from orders", true),
            ("\"\"\"\n  |select id\n  |from orders\n\"\"\".trimMargin()", "\n select id\n from orders\n", false),
        ] {
            let text = format!("val rows = db.resultQuery({value})\n");
            let found = read("kotlin", &text);
            assert_eq!(found.len(), 1, "{value}");
            assert_eq!((found[0].text.as_str(), found[0].open), (expected, open), "{value}");
        }
    }

    #[test]
    fn other_languages_name_theirs_with_a_comment() {
        let kotlin = "// language=SQL\nval q = \"\"\"SELECT id FROM $table WHERE \"a\" = 1\"\"\"\n";
        let sql = &read("kotlin", kotlin)[0];
        assert_eq!(sql.text, "SELECT id FROM \u{FFFC} WHERE \"a\" = 1");
        assert_eq!(quotes("kotlin", kotlin), [None, None]);
        assert_eq!(quotes("rust", "// language=SQL\nconst Q: &str = r\"SELECT 1\";\n"), [Some(('"', false))]);
        assert_eq!(quotes("rust", "// language=SQL\nconst Q: &str = r#\"SELECT 1\"#;\n"), [None]);
        assert!(read("css", "a {}").is_empty());
        assert!(read("go", "package a\n\nconst a = \"plain\"\n").is_empty());
    }
}
