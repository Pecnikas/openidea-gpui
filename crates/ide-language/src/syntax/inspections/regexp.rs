//! IntelliJ's Duplicate branch in alternation for the regular expression literals of JavaScript and TypeScript.

use super::{Finding, fixed};
use crate::syntax::intentions::Ask;
use crate::syntax::intentions::javascript::{children, each_script};
use std::collections::HashSet;
use std::ops::Range;

#[derive(Default)]
struct Alternation<'a> {
    /// The branches so far.
    seen: HashSet<&'a str>,
    /// Where the current branch starts.
    from: usize,
    /// Whether a capturing group is in the current branch, and in any.
    branch_captures: bool,
    captures: bool,
}

impl<'a> Alternation<'a> {
    fn at(from: usize) -> Self {
        Self { from, ..Self::default() }
    }

    fn end_branch(&mut self, source: &'a str, to: usize, out: &mut Vec<Range<usize>>) {
        let text = &source[self.from..to];
        // Without the group in it, those after it would have other numbers.
        let repeated = !self.seen.insert(text) && !self.branch_captures;
        // An empty branch makes the alternation optional.
        if repeated && !text.is_empty() {
            out.push(self.from..to);
        }
    }
}

/// The end of the class that opens at `open`; `nested`: classes have others in them.
fn class_end(source: &[u8], open: usize, nested: bool) -> Option<usize> {
    let (mut at, mut depth) = (open, 0);
    while at < source.len() {
        match source[at] {
            b'\\' => at += 1,
            b'[' if nested || at == open => depth += 1,
            b']' => depth -= 1,
            _ => {}
        }
        at += 1;
        if depth == 0 {
            return Some(at);
        }
    }
    None
}

/// Whether the group with `rest` behind its `(` captures, and how long what stands in front of its first branch is.
fn group(rest: &str) -> Option<(bool, usize)> {
    let Some(kind) = rest.strip_prefix('?') else { return Some((true, 0)) };
    if let Some(look) = ["=", "!", "<=", "<!"].iter().find(|look| kind.starts_with(**look)) {
        return Some((false, 1 + look.len()));
    }
    if kind.starts_with('<') {
        return kind.find('>').map(|end| (true, end + 2));
    }
    let flags = kind.find(':').filter(|end| kind[..*end].bytes().all(|b| matches!(b, b'i' | b'm' | b's' | b'-')))?;
    Some((false, flags + 2))
}

/// The branches of the pattern `source` that repeat an earlier one of their alternation. Never the first: without it
/// another branch could win (`a|ab|a`).
fn duplicates(source: &str, flags: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    scan(source, flags.contains('v'), &mut out).map_or(Vec::new(), |()| out)
}

/// `None` for a pattern that is not complete.
fn scan(source: &str, nested: bool, out: &mut Vec<Range<usize>>) -> Option<()> {
    let bytes = source.as_bytes();
    let mut outer: Vec<Alternation> = Vec::new();
    let mut current = Alternation::at(0);
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 1 + source[at + 1..].chars().next()?.len_utf8(),
            b'[' => at = class_end(bytes, at, nested)?,
            b'(' => {
                let (captures, prefix) = group(&source[at + 1..])?;
                current.branch_captures |= captures;
                current.captures |= captures;
                at += 1 + prefix;
                outer.push(std::mem::replace(&mut current, Alternation::at(at)));
            }
            b')' => {
                current.end_branch(source, at, out);
                let captures = current.captures;
                current = outer.pop()?;
                current.branch_captures |= captures;
                current.captures |= captures;
                at += 1;
            }
            b'|' => {
                current.end_branch(source, at, out);
                at += 1;
                (current.from, current.branch_captures) = (at, false);
            }
            _ => at += 1,
        }
    }
    current.end_branch(source, at, out);
    outer.is_empty().then_some(())
}

/// The second `alpha` of `/alpha|bravo|alpha/`.
pub(super) fn duplicate_branch(ask: &Ask, out: &mut Vec<Finding>) {
    each_script(ask, &mut |root, text, base| {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            stack.extend(children(node));
            let field = |name| node.child_by_field_name(name).filter(|_| node.kind() == "regex");
            let Some(pattern) = field("pattern") else { continue };
            let flags = field("flags").map_or("", |f| &text[f.byte_range()]);
            for branch in duplicates(&text[pattern.byte_range()], flags) {
                let start = base + pattern.start_byte();
                let range = start + branch.start..start + branch.end;
                // With the `|` in front of it.
                let gone = range.start - 1..range.end;
                let caret = gone.start;
                out.push(Finding {
                    producer: "regexp-duplicate-alternation-branch",
                    reach: range.clone(),
                    range,
                    message: "Duplicate branch in alternation".into(),
                    values: Vec::new(),
                    fixes: fixed("Remove duplicate branch", vec![(gone, String::new())], caret),
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::testing::check;
    use super::duplicates;

    /// `source` with its repeated branches in `«»`.
    fn marked(source: &str, flags: &str) -> String {
        let mut found = duplicates(source, flags);
        found.sort_by_key(|r| (r.start, r.end));
        let mut out = source.to_owned();
        for range in found.into_iter().rev() {
            out.insert(range.end, '»');
            out.insert(range.start, '«');
        }
        out
    }

    #[test]
    fn a_repeated_branch_is_found_in_its_alternation() {
        for expected in [
            "alpha|bravo|charlie|«alpha»",
            "a|«a»|«a»",
            "a|ab|«a»",
            "(a|b|«a»)",
            "(?:x|«x»)|y",
            "(?=x|«x»)(?!x|«x»)(?<=x|«x»)(?<!x|«x»)",
            "(?<year>x|«x»)",
            "(?i:x|«x»)(?i-m:x|«x»)(?-s:x|«x»)",
            "(?:a|b)c|«(?:a|b)c»",
            r"\\|«\\»",
            "é|«é»",
            "(a)|b|«b»",
            "(?:(a)|(b))|c|«c»",
        ] {
            assert_eq!(marked(&expected.replace(['«', '»'], ""), ""), expected);
        }
        for kept in [
            "a|b|A",
            "a|a ",
            "(?:a|b)|a",
            "(a)|b|a",
            r"a\|a",
            "[a|a]",
            r"[\]|a|a]",
            "[]|a|b",
            r"a\\|a",
            r"\é|a",
            "(?:a||)",
            "||",
            "[ab]|[ba]",
            "(a)|(a)",
            "(?:(a))|(?:(a))",
            "(?:(a)|b)|(?:(a)|b)",
            "(?<n>a)|(?<n>a)",
            "(a|a",
            "a|a)",
            "a|a|[b",
            "a|a|(?",
            "a|a|(?<n",
            r"a|a|\",
        ] {
            assert_eq!(marked(kept, ""), kept);
        }
        // Classes nest with the `v` flag only.
        assert_eq!(marked("[[a]|a|a]", "v"), "[[a]|a|a]");
        assert_eq!(marked("[[a]|b]|b]", ""), "[[a]|b]|«b]»");
    }

    #[test]
    fn a_repeated_branch_goes_with_the_pipe_in_front_of_it() {
        for (language, before, on, after) in [
            ("typescript", "x(/alpha|bravo|alpha/gi)", "alpha", "x(/alpha|bravo|/gi)"),
            ("javascript", "x(/(a|b|a)+$/)", "a", "x(/(a|b|)+$/)"),
            ("typescriptreact", "x(/(?:a|b)|(?:a|b)/)", "(?:a|b)", "x(/(?:a|b)|/)"),
            (
                "vue",
                "<template/>\n<script>const re = /bc|bc/;</script>\n",
                "bc",
                "<template/>\n<script>const re = /bc|/;</script>\n",
            ),
            (
                "svelte",
                "<script>const re = /bc|bc/;</script>\n<p>a|a</p>\n",
                "bc",
                "<script>const re = /bc|/;</script>\n<p>a|a</p>\n",
            ),
        ] {
            let found = check(language, "regexp-duplicate-alternation-branch", before);
            let message = "Duplicate branch in alternation".to_owned();
            // `|` is the caret, where the pipe was.
            assert_eq!(found, [(message, on.to_owned(), Some(after.to_owned()))], "{before}");
        }
        assert!(check("typescript", "regexp-duplicate-alternation-branch", "const s = 'a|a'; // /a|a/\n").is_empty());
    }
}
