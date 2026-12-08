//! In-place rename after Extract Variable / Constant / Method (`serverIntroduce.ts`): the server's edit introduces a
//! name it picked (`var_name`, `x`, `newMethod`…); the name is found by comparing the text before and after the edit
//! (a server may apply it through a command, so the edit itself is not always known) and renamed in place at once.

use crate::editor::DocView;
use gpui_kit::*;
use std::ops::Range;
use std::sync::LazyLock;

static TOKEN: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"[\p{L}_$][\p{L}\p{N}_$]*|\S").expect("a valid pattern"));

/// Names servers give new declarations before the user names them.
static SERVER_DEFAULT: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"^(new[A-Z_]\w*|NewType(?:_\d+)?|newLocal\w*|var_name\d*|fun_name\d*|extracted\w*|new_\w+|value\d*)$",
    )
    .expect("a valid pattern")
});

const KEYWORDS: &str = "abstract and as assert async await begin bool boolean break byte case catch char class const \
    continue def default defer del delete do double elif else elsif end ensure enum except export extends extern false \
    final finally float fn for from func function global go goto if impl import in instanceof int interface is lambda \
    let local long loop match mod module mut native new nil none not null of or package pass private protected public \
    raise rescue return self short static struct super switch synchronized then this throw throws trait true try typeof \
    undefined unless until use val var void volatile when where while with yield";

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn keyword(name: &str) -> bool {
    let lower = name.to_lowercase();
    KEYWORDS.split_whitespace().any(|k| k == lower)
}

struct Token<'a> {
    text: &'a str,
    from: usize,
}

fn tokens(text: &str, offset: usize) -> Vec<Token<'_>> {
    TOKEN.find_iter(text).map(|m| Token { text: m.as_str(), from: offset + m.start() }).collect()
}

/// Tokens of `after` outside the longest common token subsequence with `before`.
fn inserted<'a>(before: &[Token<'_>], after: &'a [Token<'a>]) -> Vec<&'a Token<'a>> {
    let (n, m) = (before.len(), after.len());
    if n * m > 4_000_000 {
        return after.iter().collect();
    }
    let at = |i: usize, j: usize| i * (m + 1) + j;
    let mut lcs = vec![0u32; (n + 1) * (m + 1)];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[at(i, j)] = if before[i].text == after[j].text {
                lcs[at(i + 1, j + 1)] + 1
            } else {
                lcs[at(i + 1, j)].max(lcs[at(i, j + 1)])
            };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while j < m {
        if i < n && before[i].text == after[j].text {
            (i, j) = (i + 1, j + 1);
        } else if i < n && lcs[at(i + 1, j)] >= lcs[at(i, j + 1)] {
            i += 1;
        } else {
            out.push(&after[j]);
            j += 1;
        }
    }
    out
}

/// The name the edit from `before` to `after` introduced and every span of `after` that spells it: the new
/// identifier written at least twice (declaration and use), a server's default name first.
pub fn introduced_name(before: &str, after: &str) -> Option<(String, Vec<Range<usize>>)> {
    // The equal prefix has the same bytes in both texts.
    let mut start = before
        .char_indices()
        .zip(after.chars())
        .find(|((_, a), b)| a != b)
        .map_or(before.len().min(after.len()), |((i, _), _)| i);
    let mut end = 0;
    for (a, b) in before[start..].chars().rev().zip(after[start..].chars().rev()) {
        if a != b {
            break;
        }
        end += a.len_utf8();
    }
    while let Some(c) = after[..start].chars().next_back().filter(|c| word(*c)) {
        start -= c.len_utf8();
    }
    let (mut after_to, mut before_to) = (after.len() - end, before.len() - end);
    while let Some(c) = after[after_to..].chars().next().filter(|c| word(*c)) {
        after_to += c.len_utf8();
        before_to += c.len_utf8();
    }
    let old = tokens(before.get(start..before_to)?, start);
    let new = tokens(&after[start..after_to], start);
    let mut by_name: Vec<(&str, Vec<usize>)> = Vec::new();
    for t in inserted(&old, &new) {
        if !identifier(t.text) || keyword(t.text) {
            continue;
        }
        match by_name.iter_mut().find(|(n, _)| *n == t.text) {
            Some((_, at)) => at.push(t.from),
            None => by_name.push((t.text, vec![t.from])),
        }
    }
    let score = |(name, at): &(&str, Vec<usize>)| (SERVER_DEFAULT.is_match(name) as usize) * 1000 + at.len();
    let (name, found) = by_name.iter().filter(|(_, at)| at.len() >= 2).max_by_key(|e| score(e))?.clone();
    // The server picked a name free in scope: every plain (non-member) use in the changed region is the new one.
    let spans = new
        .iter()
        .filter(|t| t.text == name)
        .filter(|t| {
            let lead = after[..t.from].trim_end();
            !(lead.ends_with('.') || lead.ends_with("->") || lead.ends_with("::")) || found.contains(&t.from)
        })
        .map(|t| t.from..t.from + name.len())
        .collect();
    Some((name.to_owned(), spans))
}

/// Starts the in-place rename of the name the edit from `before` introduced, at the occurrence around the caret or
/// the first one; false when no such name is found.
pub fn rename_introduced(view: &mut DocView, before: &str, cx: &mut Context<DocView>) -> bool {
    let after = view.state.read(cx).text().to_string();
    let Some((_, spans)) = introduced_name(before, &after) else { return false };
    let caret = view.state.read(cx).cursor();
    let at = spans.iter().position(|s| s.start <= caret && caret <= s.end).unwrap_or(0);
    let mut others = spans;
    let primary = others.remove(at);
    crate::rename::begin_spans(view, primary, others, cx);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn name(before: &str, after: &str) -> (String, Vec<&'static str>) {
        let (name, spans) = introduced_name(before, after).unwrap();
        let shown = spans.iter().map(|s| &*after[s.clone()].to_owned().leak()).collect();
        (name, shown)
    }

    #[test]
    fn finds_the_server_name_and_its_uses() {
        let before = "fn main() {\n    let total = 2 * 21 + 1;\n}\n";
        let after = "fn main() {\n    let var_name = 2 * 21;\n    let total = var_name + 1;\n}\n";
        let (n, spans) = name(before, after);
        assert_eq!((n.as_str(), spans.len()), ("var_name", 2));
        let (_, found) = introduced_name(before, after).unwrap();
        assert_eq!(found[0].start, after.find("var_name").unwrap());

        let go_before = "func f() int {\n\treturn len(\"ab\") * 2\n}\n";
        let go_after = "func f() int {\n\tx := len(\"ab\")\n\treturn x * 2\n}\n";
        assert_eq!(name(go_before, go_after).0, "x");

        // A member with the same spelling is not the new local.
        let kt_before = "fun f(p: P) = p.size * 2\n";
        let kt_after = "fun f(p: P): Int {\n    val size = p.size\n    return size * 2\n}\n";
        let (_, found) = introduced_name(kt_before, kt_after).unwrap();
        assert!(found.iter().all(|s| !kt_after[..s.start].ends_with('.')));

        assert!(introduced_name("a + b", "a - b").is_none());
    }
}
