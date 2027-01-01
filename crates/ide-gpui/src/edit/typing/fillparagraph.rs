//! Fill Paragraph: re-wraps the paragraph at the caret to the hard wrap column. A paragraph is a run of line comments
//! with the same marker, of ` * ` lines of a block comment, or of non-blank lines of a plain text file. A blank line, a
//! comment opener or closer, a line with code or a `@tag` line ends it. Elsewhere in code, and in the code samples and
//! tables of a comment, nothing happens.

use crate::edit::actions::{Out, Sel, comment_tokens};
use crate::edit::literals::{Kind, literal_at};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::Node;
use unicode_segmentation::UnicodeSegmentation;

macro_rules! re {
    ($pattern:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).expect("a valid pattern"));
        &*RE
    }};
}

/// Only no-break spaces (`10\u{a0}km`) don't separate words.
fn is_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn solid(text: &str) -> usize {
    text.chars().filter(|c| !is_space(*c)).count()
}

fn words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut gap) = (0, None::<(usize, bool)>);
    for (i, c) in text.char_indices() {
        if is_space(c) {
            let breaks = !matches!(c, '\u{a0}' | '\u{2007}' | '\u{202f}' | '\u{feff}');
            gap = Some(gap.map_or((i, breaks), |(from, b)| (from, b || breaks)));
        } else if let Some((from, breaks)) = gap.take()
            && breaks
        {
            out.push(&text[start..from]);
            start = i;
        }
    }
    out.push(&text[start..]);
    out
}

fn column(text: &str, tab: usize) -> usize {
    text.graphemes(true).fold(0, |at, g| if g == "\t" { at + tab - at % tab } else { at + 1 })
}

/// The marker of a line comment: `token`, its last symbol repeated, `!` and `:` (`///`, `//!`, `#:`), and other symbols
/// up to a space (`#'`, `//----`). `None` when symbols run into a word, as in the directives `//#region`, `//@ts-ignore`.
fn line_marker<'a>(token: &str, text: &'a str) -> Option<&'a str> {
    // A word, an emoji, or one opening quote or bracket (`[` opens a tag) and a word.
    static TEXT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^(?:$|\s|[["`\p{Ps}\p{Pi}]--\[]?[\p{L}\p{N}_]|\p{Emoji_Presentation}|\p{Emoji}\x{FE0F})"#)
            .expect("a valid pattern")
    });
    let last = token.chars().next_back().filter(|c| !c.is_alphanumeric());
    let rest = text.strip_prefix(token)?;
    let rest = rest.trim_start_matches(|c| matches!(c, '!' | ':') || Some(c) == last);
    if TEXT.is_match(rest) {
        return Some(&text[..text.len() - rest.len()]);
    }
    let after = rest.trim_start_matches(|c: char| !is_space(c) && !c.is_alphanumeric() && c != '_');
    (after.is_empty() || after.starts_with(is_space)).then(|| &text[..text.len() - after.len()])
}

struct Page<'t> {
    text: &'t str,
    lines: Vec<Range<usize>>,
    language: &'t str,
    root: Option<Node<'t>>,
}

impl<'t> Page<'t> {
    /// Without a grammar the text alone tells.
    fn in_comment(&self, at: usize) -> bool {
        self.root.is_none_or(|r| literal_at(r, at).is_some_and(|(_, kind)| kind == Kind::Comment))
    }

    /// What a paragraph's line starts with: its indentation and `//`, `#` or `*`.
    fn marker(&self, n: usize) -> Option<&'t str> {
        let line = &self.text[self.lines[n].clone()];
        let rest = line.trim_start_matches([' ', '\t']);
        let indent = line.len() - rest.len();
        if matches!(self.language, "" | "plaintext" | "text") {
            return Some(&line[..indent]);
        }
        let (token, block) = comment_tokens(self.language);
        // A shebang, and a block comment that starts like a line comment, are no line comments.
        if n == 0 && rest.starts_with("#!") || block.is_some_and(|(open, _)| rest.starts_with(open)) {
            return None;
        }
        let at = self.lines[n].start + indent;
        let marker = token.and_then(|t| line_marker(t, rest)).map(str::len);
        let marker = marker.or((rest.starts_with('*') && !rest.starts_with("*/")).then_some(1));
        marker.filter(|_| self.in_comment(at)).map(|len| &line[..indent + len])
    }

    fn content(&self, n: usize, marker: &str, code: &HashSet<usize>) -> Option<&'t str> {
        if n >= self.lines.len() || code.contains(&n) || self.marker(n)? != marker {
            return None;
        }
        let text = self.text[self.lines[n].clone()][marker.len()..].trim_matches(is_space);
        let row = !marker.trim().is_empty() && is_table_row(text);
        (!text.is_empty() && !row && !text.contains("*/")).then_some(text)
    }

    /// The text of line `n` when it is a line of the comment of `marker`.
    fn comment_line(&self, n: usize, marker: &str) -> Option<&'t str> {
        let range = self.lines.get(n)?.clone();
        // Only a block comment ends at `*/`: a line comment may hold one in a sample.
        let block = marker.trim() == "*";
        let text = self.text[range.clone()].strip_prefix(marker)?;
        (!(block && text.contains("*/")) && self.in_comment(range.start + marker.len() - 1)).then_some(text)
    }

    /// The comment around line `n`.
    fn scan(&self, n: usize, marker: &str) -> Comment {
        let mut found = Comment::default();
        if marker.trim().is_empty() || self.comment_line(n, marker).is_none() {
            return found;
        }
        let mut first = n;
        while first > 0 && self.comment_line(first - 1, marker).is_some() {
            first -= 1;
        }
        let mut texts: Vec<&str> = (first..).map_while(|n| self.comment_line(n, marker)).collect();
        if marker.trim() == "*" {
            // A sample may open on the line of `/**` and end on the line of `*/`.
            let line = |n: usize| self.lines.get(n).map(|r| &self.text[r.clone()]);
            if let Some((text, _)) = line(first + texts.len()).and_then(|l| l.split_once("*/")) {
                texts.push(text.strip_prefix(marker).unwrap_or(text));
            }
            let above = first.checked_sub(1).and_then(line).map(str::trim_start);
            if let Some(text) = above.and_then(|l| l.strip_prefix("/*")).filter(|l| !l.contains("*/")) {
                texts.insert(0, text.trim_start_matches('*'));
                first -= 1;
            }
        }
        let mut indented = Indented::new(self.language);
        // The column of the text of the last numbered item.
        let (mut example, mut numbered, mut i) = (false, 0, 0);
        while i < texts.len() {
            let text = texts[i];
            if let Some(tag) = re!(r"^\s*@(\w+)").captures(text) {
                example = &tag[1] == "example";
            }
            let end = sample_end(&texts, i);
            if end > i {
                found.code.extend(first + i..=first + end);
                i = end + 1;
                continue;
            }
            let opens = i == 0
                || found.code.contains(&(first + i - 1))
                || texts[i - 1].trim().is_empty()
                || is_table_row(texts[i - 1].trim());
            let mut item = LIST_ITEM.find(text.trim()).map_or("", |m| m.as_str());
            let digits = item.len() - item.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            // Right after text only `1.` starts a list, as in Markdown; other numbers continue one.
            if digits > 0 && &item[..digits] != "1" && !opens && indent_of(text) >= numbered {
                item = "";
            }
            if indented.is_code(text, item, opens) || example {
                found.code.insert(first + i);
                i += 1;
                continue;
            }
            if !item.is_empty() {
                found.items.insert(first + i, item.to_owned());
            }
            if item.starts_with(|c: char| c.is_ascii_digit()) {
                numbered = indent_of(text) + item.len();
            } else if opens && !text.trim().is_empty() && indent_of(text) < numbered {
                numbered = 0;
            }
            i += 1;
        }
        found
    }
}

/// What of a comment is no running text.
#[derive(Default)]
struct Comment {
    /// The lines of a closed Markdown fence or `<pre>`, those from `@example` to the next tag, and the indented blocks
    /// of Go and Rust documentation.
    code: HashSet<usize>,
    /// The list markers, with the space after them, by line.
    items: HashMap<usize, String>,
}

/// A Markdown list item in a comment, up to its text.
static LIST_ITEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[-*+•]|[0-9]{1,9}[.)])\s+").expect("a valid pattern"));

fn is_table_row(text: &str) -> bool {
    text.len() > 1 && text.starts_with('|') && text.ends_with('|')
}

/// The columns of indentation of a comment line's text, a tab being four.
fn indent_of(text: &str) -> usize {
    let blank = &text[..text.len() - text.trim_start().len()];
    let columns: usize = blank.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
    columns + usize::from(blank.starts_with('\t'))
}

/// The indented blocks that are code in the documentation of a language; to call on each line outside a fence in turn.
enum Indented {
    /// Go takes a run of indented lines for a list if the first one is an item. The lines right below an item that
    /// isn't indented are its text.
    Go(Option<Run>),
    /// Markdown: four columns past the text, which in a list is the text of the item.
    Rust(usize),
    None,
}

#[derive(Clone, Copy, PartialEq)]
enum Run {
    Item,
    List,
    Code,
}

impl Indented {
    fn new(language: &str) -> Self {
        match language {
            "go" => Self::Go(None),
            "rust" => Self::Rust(1),
            _ => Self::None,
        }
    }

    /// `opens`: the line doesn't continue the text above it.
    fn is_code(&mut self, text: &str, item: &str, opens: bool) -> bool {
        let blank = text.trim().is_empty();
        match self {
            Self::Go(run) => {
                if blank {
                    *run = run.filter(|r| *r != Run::Item);
                } else if !re!(r"^(?: [ \t]|\t)").is_match(text) {
                    *run = (!item.is_empty()).then_some(Run::Item);
                } else if run.is_none() {
                    *run = Some(if LIST_ITEM.is_match(text.trim()) { Run::List } else { Run::Code });
                }
                *run == Some(Run::Code) && !blank
            }
            Self::Rust(base) => {
                let indent = indent_of(text);
                if blank {
                    return false;
                }
                if opens && indent >= *base + 4 {
                    return true;
                }
                if !item.is_empty() {
                    *base = indent + item.chars().count();
                } else if opens {
                    *base = if *base > 1 { indent.min(*base).max(1) } else { 1 };
                }
                false
            }
            Self::None => false,
        }
    }
}

/// Whether a `<pre>` opened in `text` goes on below it; one in inline code is only mentioned.
fn opens_pre(text: &str) -> bool {
    let text = re!(r"`[^`]*`|\{@(?:code|literal)\b[^{}]*\}").replace_all(text, "");
    let last = re!(r"(?i)<pre\b").find_iter(&text).last();
    last.is_some_and(|m| !text[m.end()..].to_ascii_lowercase().contains("</pre>"))
}

/// The index of the line that ends the code sample opened by line `i`, or `i` if it opens none.
fn sample_end(texts: &[&str], i: usize) -> usize {
    let fence = re!(r"^\s*(?:(?:[-*+•]|[0-9]{1,9}[.)]|@\w+)\s+)?(?:(`{3,})[^`]*|(~{3,}).*)$").captures(texts[i]);
    let mark = fence.as_ref().and_then(|f| f.get(1).or(f.get(2))).map(|m| m.as_str());
    if mark.is_none() && !opens_pre(texts[i]) {
        return i;
    }
    for (k, text) in texts.iter().enumerate().skip(i + 1) {
        let ends = match mark {
            Some(mark) => text.trim().len() >= mark.len() && text.trim().chars().all(|c| mark.starts_with(c)),
            None => text.to_ascii_lowercase().contains("</pre>"),
        };
        if ends {
            return k;
        }
        if mark.is_none() && opens_pre(text) {
            break;
        }
    }
    i
}

pub fn fill(text: &str, sels: &[Sel], language: &str, width: usize, tab: usize, root: Option<Node>) -> Option<Out> {
    let head = sels.first()?.head;
    let mut at = 0;
    let lines = text.split('\n').map(|l| (at..at + l.len(), at += l.len() + 1).0).collect();
    let page = Page { text, lines, language, root };
    let caret = page.lines.partition_point(|l| l.end < head);
    let marker = page.marker(caret)?;
    let Comment { code, items } = page.scan(caret, marker);
    let content = |n: usize| page.content(n, marker, &code);
    content(caret)?;
    let comment = !marker.trim().is_empty();
    // In a comment a `@tag`, `<p>` or list item starts a paragraph of its own.
    let starts = |n: usize| {
        let tag = re!(r"^(?i:@|</?(?:p|pre|ul|ol|li)(?:\W|$))");
        comment && (items.contains_key(&n) || content(n).is_some_and(|t| tag.is_match(t)))
    };
    let (mut first, mut last) = (caret, caret);
    while !starts(first) && first > 0 && content(first - 1).is_some() {
        first -= 1;
    }
    while !starts(last + 1) && content(last + 1).is_some() {
        last += 1;
    }
    let start = &text[page.lines[first].clone()][marker.len()..];
    let blank = start.len() - start.trim_start_matches([' ', '\t']).len();
    let item = items.get(&first).map_or("", String::as_str);
    let head_prefix = format!("{marker}{}{item}", &start[..blank]);
    // The other lines of a list item line up with its text.
    let under: String = item.chars().map(|c| if c == '\t' { c } else { ' ' }).collect();
    let next_prefix = format!("{marker}{}{under}", &start[..blank]);
    let prefix_of = |line: usize| if line == 0 { &head_prefix } else { &next_prefix };

    let (mut out, mut current, mut before, mut all) = (Vec::new(), String::new(), 0, Vec::new());
    for n in first..=last {
        let text_of = content(n)?;
        if n < caret {
            before += solid(text_of);
        } else if n == caret {
            before += text.get(page.lines[caret].start + marker.len()..head).map_or(0, solid);
        }
        all.extend(words(if n == first { &text_of[item.len().min(text_of.len())..] } else { text_of }));
    }
    let mut all = all.into_iter().peekable();
    while let Some(word) = all.next() {
        let mut word = word.to_owned();
        // A dash or a number at the start of a line would make a list item of the text.
        while let Some(marker) = all.next_if(|w| comment && re!(r"^(?:[-*+•]|[0-9]{1,9}[.)])$").is_match(w)) {
            word = format!("{word} {marker}");
        }
        if current.is_empty() {
            current = word;
        } else if column(&format!("{}{current} {word}", prefix_of(out.len())), tab) > width {
            out.push(std::mem::replace(&mut current, word));
        } else {
            current = format!("{current} {word}");
        }
    }
    out.push(current);

    let range = page.lines[first].start..page.lines[last].end;
    let insert = out.iter().enumerate().map(|(i, l)| format!("{}{l}", prefix_of(i))).collect::<Vec<_>>().join("\n");
    if insert == text[range.clone()] {
        return None;
    }
    // The caret stays after the same character of the paragraph; the list marker stays where it is.
    let own = before.checked_sub(solid(item));
    let (mut caret, mut pos, mut left) =
        (own.map_or(head, |_| range.start + insert.len()), range.start, own.unwrap_or(0));
    for (i, line) in out.iter().enumerate().filter(|_| own.is_some()) {
        let prefix = prefix_of(i);
        let count = solid(line);
        if left <= count {
            let mut ends = line.char_indices().filter(|(_, c)| !is_space(*c)).map(|(i, c)| i + c.len_utf8());
            caret = pos + prefix.len() + if left == 0 { 0 } else { ends.nth(left - 1).unwrap_or(line.len()) };
            break;
        }
        left -= count;
        pos += prefix.len() + line.len() + 1;
    }
    let map = |p: usize| match p {
        p if p <= range.start => p,
        p if p >= range.end => p - range.len() + insert.len(),
        _ => range.start,
    };
    let mut to = vec![Sel::caret(caret)];
    to.extend(sels[1..].iter().map(|s| Sel { anchor: map(s.anchor), head: map(s.head) }));
    Some(Out { edits: vec![(range, insert)], sels: to })
}

#[cfg(test)]
mod tests {
    use super::{Sel, fill};

    fn filled(language: &str, marked: &str, width: usize) -> String {
        // In a table the caret is the last one.
        let at = if marked.ends_with("||") { marked.len() - 1 } else { marked.find('|').unwrap() };
        let mut text = marked.to_owned();
        text.remove(at);
        let sels = [Sel::caret(at)];
        let out = crate::edit::typing::smartkeys::parsed(language, &text, |r| {
            Some(fill(&text, &sels, language, width, 4, Some(r)))
        })
        .unwrap_or_else(|| fill(&text, &sels, language, width, 4, None));
        let Some(out) = out else { return marked.to_owned() };
        out.edits.iter().rev().for_each(|(r, new)| text.replace_range(r.clone(), new));
        text.insert(out.sels[0].head, '|');
        text
    }

    #[test]
    fn a_paragraph_of_a_comment_is_wrapped_at_the_column() {
        for (width, from, to) in [
            (
                40,
                "class A {\n  // one two three\n  // four| five six\n  // seven\n  int a;\n}",
                "class A {\n  // one two three four| five six seven\n  int a;\n}",
            ),
            (
                10,
                "// aaa bbb ccc ddd| eee\n// supercalifragilistic x",
                "// aaa bbb\n// ccc ddd|\n// eee\n// supercalifragilistic\n// x",
            ),
            (80, "int a; // trailing\n// a\n// b|\n//\n// c\nint b;", "int a; // trailing\n// a b|\n//\n// c\nint b;"),
            (
                80,
                "/**\n * Returns the\n * sum| of a\n * and b.\n *\n * @param a first\n */\nint f;",
                "/**\n * Returns the sum| of a and b.\n *\n * @param a first\n */\nint f;",
            ),
            (
                80,
                "/**\n * @param a the| first\n *   operand\n * @param b second\n */",
                "/**\n * @param a the| first operand\n * @param b second\n */",
            ),
            (
                80,
                "/**\n * one\n * two|\n * <p>three\n * <pre>\n *   x();\n * </pre>\n */",
                "/**\n * one two|\n * <p>three\n * <pre>\n *   x();\n * </pre>\n */",
            ),
            (80, "/// doc a\n// b|\n// c", "/// doc a\n// b| c"),
            (80, "//a\n//b|", "//a b|"),
            (13, "//привет| мир и труд", "//привет| мир\n//и труд"),
            (12, "//⚠️ slow| path here", "//⚠️ slow|\n//path here"),
            (11, "//✅ done| and more", "//✅ done|\n//and more"),
            (14, "//\"quoted\"| text here", "//\"quoted\"|\n//text here"),
            (80, "//「参数」 说明|\n//返回 值", "//「参数」 说明| 返回 值"),
            (80, "//(see| above)\n//and below", "//(see| above) and below"),
            (13, "// size| is 10\u{a0}km now", "// size| is\n// 10\u{a0}km now"),
            (80, "// 1\u{2007}000|  2\t3", "// 1\u{2007}000| 2 3"),
            (80, "// a| \u{a0} b\u{a0}\n// c", "// a| b c"),
        ] {
            assert_eq!(filled("java", from, width), to);
        }
    }

    #[test]
    fn the_markers_of_other_languages_and_plain_text() {
        for (language, from, to) in [
            ("python", "def f():\n    # one\n    # two|\n    return 1\n", "def f():\n    # one two|\n    return 1\n"),
            ("python", "#!/usr/bin/env python\n# a\n# b|\n", "#!/usr/bin/env python\n# a b|\n"),
            ("rust", "//! crate\n//! doc|\n// plain\n//tight\n", "//! crate doc|\n// plain\n//tight\n"),
            ("r", "#' Adds| two\n#' numbers\n# plain", "#' Adds| two numbers\n# plain"),
            ("plaintext", "hello\n@world|\nfoo", "hello @world| foo"),
            ("plaintext", "Title\n\nalpha\ngamma| delta\n\nnext", "Title\n\nalpha gamma| delta\n\nnext"),
        ] {
            assert_eq!(filled(language, from, 80), to, "{language}");
        }
    }

    #[test]
    fn code_directives_and_comment_openers_are_left_alone() {
        for (language, text) in [
            ("java", "int| a = 1;\nint b = 2;"),
            ("java", "String s = \"// not| a comment\";\nint b;"),
            ("java", "// a\n|\n// b"),
            ("java", "|//#region a b c\n// a\n// b"),
            ("java", "|//[START a b]\n// a"),
            ("java", "|//@ts-ignore a b\n// a"),
            ("lua", "-- note|\n--[==[\nfree text\n]==]"),
            ("r", "#'@param| x the x\n#'@param y the y"),
            ("python", "#!/usr/bin/env| python\n# hello\n"),
        ] {
            assert_eq!(filled(language, text, 10), text);
        }
        for line in ["//════", "//★★★ Section", "//----", "//{{{ Section", "//{", "//[=["] {
            let text = format!("{line}\n//a\n//b|\n{line}");
            assert_eq!(filled("java", &text, 80), format!("{line}\n//a b|\n{line}"));
        }
    }

    #[test]
    fn the_other_carets_stay() {
        let out = fill("// a\n// b\nint x;", &[Sel::caret(9), Sel::caret(16)], "java", 80, 4, None).unwrap();
        assert_eq!(out.sels, [Sel::caret(6), Sel::caret(13)]);
    }

    #[test]
    fn code_samples_and_tables_of_a_comment_stay() {
        for (language, text) in [
            ("rust", "/// Adds.\n///\n/// ```\n/// let a = 1;|\n/// let b = 2;\n/// ```\nfn f() {}"),
            ("rust", "/// ```\n/// let a = 1;\n///\n/// let b = 2;|\n/// let c = 3;\n/// ```\nfn f() {}"),
            ("rust", "/// ~~~~text\n/// ```\n/// a|\n/// b\n/// ~~~~\nfn f() {}"),
            ("rust", "/// ```\n/// struct A {/* b */}\n/// let a = 1;|\n/// let b = 2;\n/// ```\nfn f() {}"),
            ("rust", "/// Adds.\n///\n///     let a = 1;|\n///     let b = 2;\nfn f() {}"),
            ("rust", "/// - Foo\n///\n///       a();|\n///       b();\nfn f() {}"),
            ("rust", "/// - Foo\n///\n/// Text.\n///\n///     a();|\n///     b();\nfn f() {}"),
            ("java", "/**\n * <pre>\n * a();|\n *\n * b();\n * c();\n * </pre>\n */"),
            ("java", "/**\n * @example\n * a();\n * b();|\n * @returns c\n */"),
            ("java", "/**\n * <pre>\n * a();|\n * b();\n * </pre> */"),
            ("java", "/** <pre>\n * a();|\n * b();\n * </pre>\n */"),
            ("java", "// a b\n// | x | y |\n// |---|---|\n// | 1 | 2 ||"),
            ("go", "// Use it:\n//\n//\ta := 1|\n//\tb := 2\npackage a"),
            ("go", "// Use it:\n//\n//   a := 1|\n//   b := 2\npackage a"),
            ("go", "// Text:\n//\ta:\n//\t- one|\n//\t- two\npackage a"),
        ] {
            assert_eq!(filled(language, text, 80), text, "{language}");
        }
        for (language, text, expected) in [
            (
                "java",
                "/**\n * a\n * b|\n * ```\n * c\n * ```\n * d\n * e\n */",
                "/**\n * a b|\n * ```\n * c\n * ```\n * d\n * e\n */",
            ),
            // A fence without an end, or a tag only mentioned, is no code.
            ("java", "// ```\n//\n// a\n// b|", "// ```\n//\n// a b|"),
            ("java", "// ```x``` y\n//\n// a\n// b|", "// ```x``` y\n//\n// a b|"),
            (
                "java",
                "/**\n * Formats `<pre>` blocks|\n * in text.\n *\n * <pre>\n * x\n * </pre>\n */",
                "/**\n * Formats `<pre>` blocks| in text.\n *\n * <pre>\n * x\n * </pre>\n */",
            ),
            ("java", "// ```\nint a;\n// b\n// c|\nint d;\n// ```", "// ```\nint a;\n// b c|\nint d;\n// ```"),
            ("java", "// a string|\n// | number\n// || null", "// a string| | number || null"),
        ] {
            assert_eq!(filled(language, text, 80), expected, "{language}");
        }
    }

    #[test]
    fn a_list_item_is_a_paragraph_of_its_own() {
        for (language, text, width, expected) in [
            (
                "java",
                "// Steps:\n// - one two\n//   three| four\n// - five\n// 1. six",
                13,
                "// Steps:\n// - one two\n//   three|\n//   four\n// - five\n// 1. six",
            ),
            ("java", "// - https://example.com/long|", 12, "// - https://example.com/long|"),
            ("java", "// -   one two three four|", 15, "// -   one two\n//     three\n//     four|"),
            ("java", "// 1|. one\n//    two", 80, "// 1|. one two"),
            (
                "java",
                "// It came in|\n// 2024. It replaced\n// the old one.",
                80,
                "// It came in| 2024. It replaced the old one.",
            ),
            ("java", "// 1. one\n// 2. two|\n//    three\n// 3. four", 80, "// 1. one\n// 2. two| three\n// 3. four"),
            ("java", "//  8. eight\n//  9. nine|\n// 10. ten", 80, "//  8. eight\n//  9. nine|\n// 10. ten"),
            ("java", "// aaa bbb - ccc| 10. ddd", 11, "// aaa\n// bbb -\n// ccc| 10.\n// ddd"),
            (
                "rust",
                "/// - Foo\n///\n///     - one|\n///       two\nfn f() {}",
                80,
                "/// - Foo\n///\n///     - one| two\nfn f() {}",
            ),
            ("go", "// Text:\n//\t- one|\n//\t  two\npackage a", 80, "// Text:\n//\t- one| two\npackage a"),
            ("go", "// - one|\n//   two\npackage a", 80, "// - one| two\npackage a"),
        ] {
            assert_eq!(filled(language, text, width), expected, "{language}: {text}");
        }
    }
}
