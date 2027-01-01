//! Text objects (web: `vim/textObjects.ts`): `iw` `aw` `iW` `aW`, brackets `i(` `a(` `ib` `i{` `iB` `i[` `i<`, and
//! quotes `i"` `a"` `i'` `i\``. Each gives the byte range it covers, or `None` where there is no such object.

use super::text::{Class, char_at, class, line_end, line_start, next, prev};
use std::ops::Range;

pub fn object(t: &str, at: usize, inner: bool, kind: char) -> Option<Range<usize>> {
    match kind {
        'w' => Some(word(t, at, inner, false)),
        'W' => Some(word(t, at, inner, true)),
        '(' | ')' | 'b' => brackets(t, at, inner, '(', ')'),
        '{' | '}' | 'B' => brackets(t, at, inner, '{', '}'),
        '[' | ']' => brackets(t, at, inner, '[', ']'),
        '<' | '>' => brackets(t, at, inner, '<', '>'),
        '"' | '\'' | '`' => quotes(t, at, inner, kind),
        _ => None,
    }
}

/// The run of characters of one class around `at` on its line; `aw` adds the blanks after it (or, without any,
/// the ones before it).
fn word(t: &str, at: usize, inner: bool, big: bool) -> Range<usize> {
    let (s, e) = (line_start(t, at), line_end(t, at));
    if s == e {
        return at..at;
    }
    let at = at.min(prev(t, e));
    let k = class(char_at(t, at).unwrap_or(' '), big);
    let same = |i: usize| char_at(t, i).is_some_and(|c| class(c, big) == k);
    let mut a = at;
    while a > s && same(prev(t, a)) {
        a = prev(t, a);
    }
    let mut b = at;
    while b < e && same(b) {
        b = next(t, b);
    }
    if inner {
        return a..b;
    }
    let blank = |i: usize| char_at(t, i).is_some_and(|c| c == ' ' || c == '\t');
    if k == Class::Blank {
        // On blanks `aw` is the blanks and the word after them.
        let k2 = char_at(t, b).map(|c| class(c, big));
        while b < e && char_at(t, b).map(|c| class(c, big)) == k2 {
            b = next(t, b);
        }
        return a..b;
    }
    let mut c = b;
    while c < e && blank(c) {
        c = next(t, c);
    }
    if c > b {
        return a..c;
    }
    let mut d = a;
    while d > s && blank(prev(t, d)) {
        d = prev(t, d);
    }
    d..b
}

/// The innermost `open`…`close` pair around `at` (or starting at it); nested pairs are skipped.
fn brackets(t: &str, at: usize, inner: bool, open: char, close: char) -> Option<Range<usize>> {
    let start = if char_at(t, at) == Some(open) {
        at
    } else {
        let mut depth = 0usize;
        let mut i = if char_at(t, at) == Some(close) { at } else { next(t, at).min(t.len()) };
        let mut found = None;
        while i > 0 {
            i = prev(t, i);
            match char_at(t, i) {
                Some(c) if c == close && i != at => depth += 1,
                Some(c) if c == open => {
                    if depth == 0 {
                        found = Some(i);
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
        found?
    };
    let mut depth = 0usize;
    let mut i = next(t, start);
    while i < t.len() {
        match char_at(t, i) {
            Some(c) if c == open => depth += 1,
            Some(c) if c == close => {
                if depth == 0 {
                    let end = next(t, i);
                    return Some(if inner { next(t, start)..i } else { start..end });
                }
                depth -= 1;
            }
            _ => {}
        }
        i = next(t, i);
    }
    None
}

/// The quoted string on the line around `at`, else the first one after it; `a"` adds the blanks after it.
fn quotes(t: &str, at: usize, inner: bool, q: char) -> Option<Range<usize>> {
    let (s, e) = (line_start(t, at), line_end(t, at));
    let mut marks = Vec::new();
    let mut i = s;
    while i < e {
        let c = char_at(t, i)?;
        if c == '\\' {
            i = next(t, next(t, i));
            continue;
        }
        if c == q {
            marks.push(i);
        }
        i = next(t, i);
    }
    let pair = marks
        .chunks(2)
        .filter(|p| p.len() == 2)
        .map(|p| (p[0], p[1]))
        .find(|&(a, b)| (a..=b).contains(&at) || a > at)?;
    let (a, b) = pair;
    if inner {
        return Some(next(t, a)..b);
    }
    let mut end = next(t, b);
    while end < e && matches!(char_at(t, end), Some(' ' | '\t')) {
        end = next(t, end);
    }
    Some(a..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        let t = "let foo_bar = 1;";
        assert_eq!(&t[object(t, 5, true, 'w').unwrap()], "foo_bar");
        assert_eq!(&t[object(t, 5, false, 'w').unwrap()], "foo_bar ");
        assert_eq!(&t[object(t, 14, false, 'w').unwrap()], " 1");
        let big = "a.b c";
        assert_eq!(&big[object(big, 0, true, 'W').unwrap()], "a.b");
    }

    #[test]
    fn brackets_and_quotes() {
        let t = "f(a, (b), c) + \"x y\" 'z'";
        assert_eq!(&t[object(t, 3, true, '(').unwrap()], "a, (b), c");
        assert_eq!(&t[object(t, 6, true, 'b').unwrap()], "b");
        assert_eq!(&t[object(t, 1, false, ')').unwrap()], "(a, (b), c)");
        assert_eq!(&t[object(t, 17, true, '"').unwrap()], "x y");
        assert_eq!(&t[object(t, 0, false, '"').unwrap()], "\"x y\" ");
        assert_eq!(&t[object(t, 0, true, '\'').unwrap()], "z");
        assert_eq!(object(t, 0, true, '{'), None);
    }
}
