//! Resolve Simple Conflicts: a conflict whose sides changed different words resolves to both changes.

use super::merge::Block;
use similar::{Algorithm, DiffOp, capture_diff_slices};
use std::ops::Range;

/// Words, line breaks, runs of blanks and single other characters; joined they give `text` back.
fn words(text: &str) -> Vec<&str> {
    let kind = |c: char| match c {
        '\r' | '\n' => 0,
        c if c.is_alphanumeric() || c == '_' => 1,
        c if c.is_whitespace() => 2,
        _ => 3,
    };
    let mut out: Vec<&str> = Vec::new();
    let (mut from, mut last) = (0, None);
    for (at, c) in text.char_indices() {
        let now = kind(c);
        if last.is_some_and(|l| l != now || matches!(now, 0 | 3)) {
            out.push(&text[from..at]);
            from = at;
        }
        last = Some(now);
    }
    if from < text.len() {
        out.push(&text[from..]);
    }
    out
}

/// The changes from the base to a side: ranges of words in each.
fn changes(base: &[&str], side: &[&str]) -> Vec<(Range<usize>, Range<usize>)> {
    capture_diff_slices(Algorithm::Myers, base, side)
        .into_iter()
        .filter(|op| !matches!(op, DiffOp::Equal { .. }))
        .map(|op| (op.old_range(), op.new_range()))
        .collect()
}

/// `block` with the changes of both sides; `None` when both changed the same place differently, or without a base.
pub fn merged(block: &Block) -> Option<String> {
    let base = words(block.base.as_deref()?);
    let sides = [words(&block.ours), words(&block.theirs)];
    let changed = sides.each_ref().map(|s| changes(&base, s));
    let (mut next, mut shift) = ([0, 0], [0isize, 0]);
    let (mut out, mut at) = (String::new(), 0);
    loop {
        let first = (0..2).filter_map(|s| changed[s].get(next[s])).map(|c| c.0.start).min();
        let Some(start) = first else { break };
        // The changes of either side that touch each other are one place.
        let (mut end, before) = (start, shift);
        loop {
            let found = (0..2).find(|&s| changed[s].get(next[s]).is_some_and(|c| c.0.start <= end));
            let Some(s) = found else { break };
            let (old, new) = &changed[s][next[s]];
            end = end.max(old.end);
            shift[s] += new.len() as isize - old.len() as isize;
            next[s] += 1;
        }
        let of = |s: usize| {
            let from = (start as isize + before[s]) as usize;
            sides[s][from..(end as isize + shift[s]) as usize].concat()
        };
        let (ours, theirs, old) = (of(0), of(1), base[start..end].concat());
        out.push_str(&base[at..start].concat());
        out.push_str(match () {
            _ if ours == theirs || theirs == old => &ours,
            _ if ours == old => &theirs,
            _ => return None,
        });
        at = end;
    }
    out.push_str(&base[at..].concat());
    Some(out)
}

/// `text` with the simple ones of its conflicts `blocks` resolved; `None` when it has none.
pub fn resolve(text: &str, blocks: &[Block]) -> Option<String> {
    let (mut out, mut at, mut any) = (String::new(), 0, false);
    for block in blocks {
        if let Some(both) = merged(block) {
            out.push_str(&text[at..block.from]);
            out.push_str(&both);
            (at, any) = (block.to, true);
        }
    }
    any.then(|| out + &text[at..])
}

#[cfg(test)]
mod tests {
    use super::super::merge::parse;
    use super::*;

    fn block(base: &str, ours: &str, theirs: &str) -> Block {
        Block { from: 0, to: 0, ours: ours.into(), base: Some(base.into()), theirs: theirs.into() }
    }

    #[test]
    fn words_join_to_the_text() {
        for text in ["", "let a_1 = f(x);\r\n\tй é\n", "\n\n"] {
            assert_eq!(words(text).concat(), text);
        }
        assert_eq!(words("a_1  +=b"), ["a_1", "  ", "+", "=", "b"]);
    }

    #[test]
    fn sides_that_change_different_words_merge() {
        let both = |base, ours, theirs| merged(&block(base, ours, theirs));
        assert_eq!(both("f(a, b)\n", "g(a, b)\n", "f(a, c)\n").as_deref(), Some("g(a, c)\n"));
        assert_eq!(both("a b c\n", "a c\n", "a b c d\n").as_deref(), Some("a c d\n"));
        assert_eq!(both("one\n", "two\n", "two\n").as_deref(), Some("two\n"));
        assert_eq!(both("one\n", "two\n", "three\n"), None, "the same word");
        assert_eq!(both("f(a)\n", "f(a, b)\n", "f(a, c)\n"), None, "two additions at one place");
        assert_eq!(both("a b\n", "a\n", "a x\n"), None, "one side removes what the other changes");
        assert_eq!(merged(&Block { base: None, ..block("", "a\n", "b\n") }), None, "no base to compare with");
    }

    #[test]
    fn real_conflicts_stay() {
        let conflict =
            |ours, base, theirs| format!("<<<<<<< a\n{ours}\n||||||| b\n{base}\n=======\n{theirs}\n>>>>>>> c\n");
        let real = conflict("x", "y", "z");
        let text = format!("top\n{}mid\n{real}", conflict("p q r", "p q s", "o q s"));
        assert_eq!(resolve(&text, &parse(&text)), Some(format!("top\no q r\nmid\n{real}")));
        assert_eq!(resolve(&real, &parse(&real)), None);
    }
}
