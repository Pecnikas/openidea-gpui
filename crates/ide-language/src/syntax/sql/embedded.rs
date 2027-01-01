//! The SQL inside a file's strings as texts of their own, for completion and the check of its names. What is SQL is
//! decided by [`string_injections`]: a language that names its strings there has the rest for free.

use crate::syntax::langcomment::{string_injections, takes_language_comments};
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
    /// The quote that cannot stand in the string as it is, and whether `\` escapes it.
    pub quote: Option<(char, bool)>,
    /// Where each piece of `text` is in the file, by bytes, in order.
    pieces: Vec<(usize, Range<usize>)>,
}

impl EmbeddedSql {
    /// The place in `text` of the byte `at` of the file.
    pub fn offset(&self, at: usize) -> Option<usize> {
        // Between two pieces that touch, the caret is at the end of the first.
        self.pieces.iter().find(|(_, r)| r.start <= at && at <= r.end).map(|(own, r)| own + at - r.start)
    }

    /// The bytes of the file that `range` of `text` is; none when it is not in one piece.
    pub fn in_file(&self, range: Range<usize>) -> Option<Range<usize>> {
        let (own, piece) = self.pieces.iter().rfind(|(own, _)| *own <= range.start)?;
        let (start, end) = (piece.start + range.start - own, piece.start + range.end - own);
        (end <= piece.end).then_some(start..end)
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

fn joint(gap: &str) -> Joint {
    if gap == "\\\"" {
        return Joint::Quote;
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
    before.ends_with('+') || before.ends_with("+=") || after.starts_with('+')
}

fn quote(text: &str, start: usize) -> Option<(char, bool)> {
    let before = &text[..start];
    let quote = before.chars().next_back().filter(|c| matches!(c, '"' | '\'' | '`'))?;
    let rest = &before[..before.len() - 1];
    let raw = quote == '`' || rest.ends_with(['#', 'r', 'R', '@']);
    // Three quotes let one stand.
    (!rest.ends_with([quote; 2])).then_some((quote, !raw))
}

impl Syntax {
    /// The SQL texts in the strings of a file, in order.
    pub fn embedded_sql(&self, language: &LanguageId, text: &str) -> Vec<EmbeddedSql> {
        if !takes_language_comments(language.as_str()) {
            return Vec::new();
        }
        let read = |p: crate::syntax::ParsedTree<'_>| string_injections(p.grammar, p.tree.root_node(), text);
        let mut found = self.with_parsed(language, text, &|| false, read).unwrap_or_default();
        found.retain(|(name, ranges)| name == "sql" && !ranges.is_empty());
        found.sort_by_key(|(_, ranges)| ranges[0].start);

        let mut out: Vec<EmbeddedSql> = Vec::new();
        for (_, ranges) in found {
            let begin = ranges[0].start;
            // The colours of one string come in parts where only `\n` keeps two words apart.
            let last = out.last_mut().filter(|sql| {
                let end = sql.pieces.last().map_or(0, |(_, r)| r.end);
                end < begin && text[end..begin].contains('\\') && matches!(joint(&text[end..begin]), Joint::Space)
            });
            let sql = match last {
                Some(sql) => sql,
                None => {
                    let quote = quote(text, begin);
                    out.push(EmbeddedSql { text: String::new(), open: false, quote, pieces: Vec::new() });
                    out.last_mut().expect("just added")
                }
            };
            for range in ranges {
                if let Some((_, before)) = sql.pieces.last() {
                    match joint(text.get(before.end..range.start).unwrap_or_default()) {
                        Joint::None => {}
                        Joint::Space => sql.text.push(' '),
                        Joint::Quote => sql.text.push('"'),
                        Joint::Value => sql.text.push(VALUE),
                    }
                }
                sql.pieces.push((sql.text.len(), range.clone()));
                sql.text.push_str(&text[range]);
            }
        }
        for sql in &mut out {
            let whole = sql.pieces[0].1.start..sql.pieces[sql.pieces.len() - 1].1.end;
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
        assert_eq!(sql.quote, Some(('"', true)));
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
        assert_eq!((sql.text.as_str(), sql.quote), ("SELECT id FROM \u{FFFC} WHERE \"a\" = 1", None));
        let rust = "// language=SQL\nconst Q: &str = r\"SELECT 1\";\n";
        assert_eq!(read("rust", rust)[0].quote, Some(('"', false)));
        assert!(read("css", "a {}").is_empty());
        assert!(read("go", "package a\n\nconst a = \"plain\"\n").is_empty());
    }
}
