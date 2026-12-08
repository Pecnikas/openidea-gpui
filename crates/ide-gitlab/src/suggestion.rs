//! Review suggestions: a ```` ```suggestion:-1+2 ```` block in a diff note replaces the commented
//! line, one line above and two below, with the block's content.

use ide_core::{IdeError, IdeResult};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    /// Lines above the commented one that are replaced too.
    pub above: u32,
    /// Lines below it.
    pub below: u32,
    /// The replacement lines (empty: the lines are deleted).
    pub lines: Vec<String>,
}

/// The suggestion blocks of a note body.
pub fn parse_suggestions(body: &str) -> Vec<Suggestion> {
    let mut out = Vec::new();
    let mut lines = body.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        let ticks = trimmed.bytes().take_while(|b| *b == b'`').count();
        if ticks < 3 {
            continue;
        }
        let info = trimmed[ticks..].trim();
        let Some(range) = info.strip_prefix("suggestion") else { continue };
        let (above, below) = parse_range(range.trim_start_matches(':'));
        let mut content = Vec::new();
        let mut closed = false;
        for inner in lines.by_ref() {
            let t = inner.trim();
            if t.len() >= ticks && t.bytes().all(|b| b == b'`') {
                closed = true;
                break;
            }
            content.push(inner.to_owned());
        }
        if closed {
            out.push(Suggestion { above, below, lines: content });
        }
    }
    out
}

/// `-1+2` → (1, 2); anything else → (0, 0).
fn parse_range(s: &str) -> (u32, u32) {
    let s = s.trim();
    let Some(rest) = s.strip_prefix('-') else { return (0, 0) };
    let (above, below) = rest.split_once('+').unwrap_or((rest, "0"));
    (above.parse().unwrap_or(0), below.parse().unwrap_or(0))
}

/// `content` with `suggestion` applied at 1-based `line` of the new file; line endings and the
/// final newline are kept.
pub fn apply_suggestion(content: &str, line: u32, suggestion: &Suggestion) -> IdeResult<String> {
    apply_reviewed_suggestion(content, None, line, suggestion)
}

/// As [`apply_suggestion`], refusing when the replaced lines of `content` differ from those of
/// the `reviewed` text the suggestion was written against.
pub fn apply_reviewed_suggestion(
    content: &str,
    reviewed: Option<&str>,
    line: u32,
    suggestion: &Suggestion,
) -> IdeResult<String> {
    let eol = if content.contains("\r\n") { "\r\n" } else { "\n" };
    let trailing = content.ends_with('\n');
    let mut lines = split_lines(content);
    if trailing {
        lines.pop();
    }
    let line = line as usize;
    let first = line.checked_sub(1 + suggestion.above as usize);
    let last = line + suggestion.below as usize;
    let (Some(first), true) = (first, line >= 1 && last <= lines.len()) else {
        return Err(IdeError::invalid("the suggestion no longer fits the file; it may have changed"));
    };
    if let Some(reviewed) = reviewed {
        let mut then = split_lines(reviewed);
        if reviewed.ends_with('\n') {
            then.pop();
        }
        if then.get(first..last) != Some(&lines[first..last]) {
            return Err(IdeError::invalid("the commented lines changed since the review; save or revert them first"));
        }
    }
    let replacement: Vec<&str> = suggestion.lines.iter().map(String::as_str).collect();
    lines.splice(first..last, replacement);
    let mut out = lines.join(eol);
    if trailing && !lines.is_empty() {
        out.push_str(eol);
    }
    Ok(out)
}

fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_with_and_without_ranges_are_found() {
        let body =
            "Try this:\n```suggestion:-1+1\nlet a = 1;\nlet b = 2;\n```\nand\n````suggestion\n````\n```rust\nx\n```";
        let s = parse_suggestions(body);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0], Suggestion { above: 1, below: 1, lines: vec!["let a = 1;".into(), "let b = 2;".into()] });
        assert_eq!(s[1], Suggestion { above: 0, below: 0, lines: vec![] });
        assert!(parse_suggestions("```suggestion\nunclosed").is_empty());
    }

    #[test]
    fn applying_replaces_the_range_and_keeps_line_endings() {
        let file = "one\r\ntwo\r\nthree\r\nfour\r\n";
        let s = Suggestion { above: 1, below: 0, lines: vec!["TWO-THREE".into()] };
        assert_eq!(apply_suggestion(file, 3, &s).unwrap(), "one\r\nTWO-THREE\r\nfour\r\n");
        let delete = Suggestion { above: 0, below: 0, lines: vec![] };
        assert_eq!(apply_suggestion("a\nb\nc", 2, &delete).unwrap(), "a\nc");
        assert!(apply_suggestion("a\n", 3, &delete).is_err());
        assert!(apply_suggestion("a\nb\n", 1, &Suggestion { above: 1, below: 0, lines: vec![] }).is_err());
    }

    #[test]
    fn a_reviewed_suggestion_refuses_lines_that_changed() {
        let s = Suggestion { above: 0, below: 0, lines: vec!["TWO".into()] };
        assert_eq!(apply_reviewed_suggestion("a\nb\nc\n", Some("a\nb\nc\n"), 2, &s).unwrap(), "a\nTWO\nc\n");
        assert!(apply_reviewed_suggestion("a\nNEW\nb\nc\n", Some("a\nb\nc\n"), 2, &s).is_err());
    }
}
