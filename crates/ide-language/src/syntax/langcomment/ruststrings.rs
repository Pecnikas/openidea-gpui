//! What stands out in Rust strings and comments besides SQL: the placeholders of a format, the escapes of strings in
//! macro calls, and the code of a documentation example. Rust's own grammar sees a call of a macro as loose tokens and
//! a comment as one piece.

use super::super::highlight::SyntaxHighlightKind as K;
use super::super::java_embedded::Tokens;
use super::children;
use std::ops::Range;
use tree_sitter::Node;

/// The documentation examples read in one file.
const MAX_EXAMPLES: usize = 500;

/// The argument that is the format of the macro `name`; `None` for a macro without one, `Some(None)` for those of
/// tracing, where fields go before the message.
fn format_argument(name: &str) -> Option<Option<usize>> {
    Some(match name {
        "format" | "format_args" | "print" | "println" | "eprint" | "eprintln" | "panic" | "todo" | "unimplemented"
        | "unreachable" | "bail" | "anyhow" | "eyre" => Some(0),
        "write" | "writeln" | "assert" | "debug_assert" | "ensure" => Some(1),
        "assert_eq" | "assert_ne" | "assert_matches" | "debug_assert_eq" | "debug_assert_ne" => Some(2),
        "trace" | "debug" | "info" | "warn" | "error" | "log" | "event" => None,
        _ => return None,
    })
}

/// The placeholders and escapes of the strings in macro calls.
pub(super) fn find(root: Node, text: &str) -> Tokens {
    let mut found = Vec::new();
    let mut open = vec![(root, false)];
    while let Some((node, in_macro)) = open.pop() {
        let (mut name, mut bang) = ("", false);
        for child in children(node) {
            match child.kind() {
                "identifier" => (name, bang) = (&text[child.byte_range()], false),
                "scoped_identifier" => {
                    let path = &text[child.byte_range()];
                    (name, bang) = (path.rsplit("::").next().unwrap_or(path), false);
                }
                "!" => bang = true,
                "token_tree" => {
                    if let Some(argument) = bang.then(|| format_argument(name)).flatten() {
                        found.extend(format_of(child, argument).map_or_else(Vec::new, |f| placeholders(f, text)));
                    }
                    (name, bang) = ("", false);
                }
                "string_literal" if in_macro => {
                    let escapes = children(child).filter(|c| c.kind() == "escape_sequence");
                    found.extend(escapes.map(|e| (e.byte_range(), K::Escape)));
                }
                // `'\n'` is one token to the grammar.
                "char_literal" => {
                    let (from, own) = (child.start_byte(), &text[child.byte_range()]);
                    if let Some(at) = own.find('\\').filter(|_| own.len() > 3) {
                        found.push((from + at..child.end_byte() - 1, K::Escape));
                    }
                }
                "line_comment" | "block_comment" => continue,
                _ => (name, bang) = ("", false),
            }
            if child.child_count() > 0 {
                open.push((child, in_macro || child.kind() == "token_tree"));
            }
        }
    }
    found
}

/// The string that is the argument `at` of a macro call, or the first one that is an argument.
fn format_of(call: Node<'_>, at: Option<usize>) -> Option<Node<'_>> {
    let (mut argument, mut starts) = (0, true);
    for child in children(call).skip(1) {
        match child.kind() {
            "line_comment" | "block_comment" => continue,
            "," => (argument, starts) = (argument + 1, true),
            "string_literal" | "raw_string_literal" if starts && at.is_none_or(|at| at == argument) => {
                return Some(child);
            }
            _ => starts = false,
        }
    }
    None
}

/// The `{…}`, `{{` and `}}` of a format; the names and numbers of arguments in them keep their own colours.
fn placeholders(format: Node, text: &str) -> Tokens {
    let mut found = Vec::new();
    for content in children(format).filter(|c| c.kind() == "string_content") {
        let (base, own) = (content.start_byte(), &text[content.byte_range()]);
        let mut at = 0;
        while let Some(brace) = own[at..].find(['{', '}']).map(|i| at + i) {
            let twice = own.as_bytes().get(brace + 1) == Some(&own.as_bytes()[brace]);
            if twice {
                found.push((base + brace..base + brace + 2, K::Escape));
                at = brace + 2;
                continue;
            }
            at = brace + 1;
            if own.as_bytes()[brace] == b'}' {
                continue;
            }
            let Some(len) = own[at..].find(['{', '}', '\n']).filter(|i| own.as_bytes()[at + i] == b'}') else {
                continue;
            };
            placeholder(&own[brace..=at + len], base + brace, &mut found);
            at += len + 1;
        }
    }
    found
}

/// One `{name:>width$}` at `base`.
fn placeholder(own: &str, base: usize, found: &mut Tokens) {
    let end = own.len() - 1;
    let colon = own.find(':').unwrap_or(end);
    let mut plain = Vec::new();
    let name = own[1..colon].trim();
    if !name.is_empty() {
        let from = own.len() - own[1..].trim_start().len();
        let kind = if name.bytes().all(|b| b.is_ascii_digit()) { K::Number } else { K::Variable };
        plain.push((from..from + name.len(), kind));
    }
    // `width$` and `precision$` name arguments too.
    for (dollar, _) in own.match_indices('$').filter(|(i, _)| *i > colon) {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let from = own[..dollar].rfind(|c| !word(c)).map_or(0, |i| i + 1);
        if from > colon && from < dollar {
            let digits = own[from..dollar].bytes().all(|b| b.is_ascii_digit());
            plain.push((from..dollar, if digits { K::Number } else { K::Variable }));
        }
    }
    let mut at = 0;
    for (range, kind) in plain {
        if range.start > at {
            found.push((base + at..base + range.start, K::Escape));
        }
        at = range.end;
        found.push((base + range.start..base + range.end, kind));
    }
    found.push((base + at..base + own.len(), K::Escape));
}

/// The code of the examples in `///` and `//!` comments, each as its lines without the marks of the comment and the
/// `#` that hides a line.
pub fn rust_doc_code(root: Node, text: &str) -> Vec<Vec<Range<usize>>> {
    if text.len() > super::MAX_TEXT || !text.contains("```") {
        return Vec::new();
    }
    let mut found: Vec<Vec<Range<usize>>> = Vec::new();
    // The mark of the comment the fence is in, and whether its code is Rust.
    let mut fence: Option<(&str, bool)> = None;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let (from, end) = (start, start + line.len());
        start = end;
        let own = line.trim_start();
        let Some(mark) = ["///", "//!"].into_iter().find(|m| own.starts_with(m)).filter(|_| !own.starts_with("////"))
        else {
            fence = None;
            continue;
        };
        let code = &own[mark.len()..];
        let body = code.strip_prefix(' ').unwrap_or(code);
        let open = fence.filter(|(m, _)| *m == mark);
        if let Some(info) = body.trim().strip_prefix("```") {
            fence = None;
            let comment = || {
                let at = from + line.len() - own.len();
                root.descendant_for_byte_range(at, at + 2)
                    .is_some_and(|n| n.kind().contains("comment") || n.kind() == "//")
            };
            if open.is_none() && found.len() < MAX_EXAMPLES && comment() {
                let rust = is_rust(info);
                fence = Some((mark, rust));
                if rust {
                    found.push(Vec::new());
                }
            }
            continue;
        }
        let Some((_, true)) = open else { continue };
        let hidden = body.trim_start();
        let body = match hidden.strip_prefix('#') {
            Some(rest) if rest.trim().is_empty() => "\n",
            Some(rest) if rest.starts_with(' ') => rest,
            _ => body,
        };
        if let Some(example) = found.last_mut().filter(|_| !body.trim().is_empty()) {
            example.push(end - body.len()..end);
        }
    }
    found.retain(|lines| !lines.is_empty());
    found
}

/// Whether rustdoc takes a fence with this info string for a Rust example.
fn is_rust(info: &str) -> bool {
    info.split([',', ' ', '\t']).map(str::trim).filter(|w| !w.is_empty()).all(|word| {
        matches!(word, "rust" | "no_run" | "should_panic" | "compile_fail" | "test_harness" | "standalone_crate")
            || word.starts_with("ignore")
            || word.starts_with("edition")
            || (word.len() == 5 && word.starts_with('E') && word[1..].bytes().all(|b| b.is_ascii_digit()))
    })
}
