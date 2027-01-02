//! Positions in the text as Vim moves over it: byte offsets on char boundaries, lines without their `\n`.

/// The kind of a character for word motions: blank, keyword (`[A-Za-z0-9_]` and other alphanumerics), punctuation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    Blank,
    Word,
    Punct,
}

pub fn class(c: char, big: bool) -> Class {
    if c.is_whitespace() {
        Class::Blank
    } else if big || c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

pub fn char_at(t: &str, i: usize) -> Option<char> {
    t.get(i..)?.chars().next()
}

pub fn next(t: &str, i: usize) -> usize {
    char_at(t, i).map_or(t.len(), |c| i + c.len_utf8())
}

pub fn prev(t: &str, i: usize) -> usize {
    t[..i.min(t.len())].char_indices().next_back().map_or(0, |(p, _)| p)
}

pub fn line_start(t: &str, i: usize) -> usize {
    t[..i.min(t.len())].rfind('\n').map_or(0, |p| p + 1)
}

pub fn line_end(t: &str, i: usize) -> usize {
    let i = i.min(t.len());
    t[i..].find('\n').map_or(t.len(), |p| i + p)
}

pub fn line_of(t: &str, i: usize) -> usize {
    t[..i.min(t.len())].matches('\n').count()
}

pub fn line_count(t: &str) -> usize {
    t.matches('\n').count() + 1
}

/// The offset where line `n` (0-based, clamped) starts.
pub fn start_of_line(t: &str, n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    t.match_indices('\n').nth(n - 1).map_or_else(|| line_start(t, t.len()), |(p, _)| p + 1)
}

pub fn first_non_blank(t: &str, i: usize) -> usize {
    let s = line_start(t, i);
    let e = line_end(t, i);
    t[s..e].find(|c: char| c != ' ' && c != '\t').map_or(e, |p| s + p)
}

/// Where the Normal mode caret may be: on a character, never on the line break unless the line is empty.
pub fn clamp_normal(t: &str, i: usize) -> usize {
    let i = i.min(t.len());
    let (s, e) = (line_start(t, i), line_end(t, i));
    if i >= e && e > s { prev(t, e) } else { i }
}

/// The column of `i` in characters.
pub fn column(t: &str, i: usize) -> usize {
    t[line_start(t, i)..i].chars().count()
}

/// The offset `col` characters into the line that starts at `s`, at most its last character (or its end with `past`).
pub fn at_column(t: &str, s: usize, col: usize, past: bool) -> usize {
    let e = line_end(t, s);
    let mut at = s;
    for _ in 0..col {
        if at >= e {
            break;
        }
        at = next(t, at);
    }
    if !past && at >= e && e > s { prev(t, e) } else { at.min(e) }
}

pub fn indent_of(t: &str, i: usize) -> &str {
    let s = line_start(t, i);
    let e = line_end(t, i);
    let n = t[s..e].find(|c: char| c != ' ' && c != '\t').unwrap_or(e - s);
    &t[s..s + n]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_columns() {
        let t = "ab\n\ncd";
        assert_eq!((line_start(t, 5), line_end(t, 0), line_of(t, 5)), (4, 2, 2));
        assert_eq!(start_of_line(t, 1), 3);
        assert_eq!(start_of_line(t, 9), 4);
        assert_eq!(clamp_normal(t, 2), 1);
        assert_eq!(clamp_normal(t, 3), 3);
        assert_eq!(at_column(t, 4, 5, false), 5);
        assert_eq!(first_non_blank("  x", 0), 2);
    }
}
