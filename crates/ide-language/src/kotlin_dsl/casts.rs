//! Smart casts: a value that Kotlin knows more of than its type, behind `if (x is T)`, `if (x != null)` and the like.
//! IDEA marks the uses that only compile because of that. Here a use is one when it takes a member that the type it was
//! tested for declares anew, or any member of what was tested for `null`.

use super::scan::Kind;
use super::{EXTENSIONS, KotlinRole, Reader, WITH_BLOCK};
use std::collections::HashMap;
use std::ops::Range;

/// Members and extensions that a value which may be `null` has as well.
const OF_NULL: &[&str] =
    &["also", "apply", "equals", "hashCode", "let", "run", "takeIf", "takeUnless", "to", "toString"];

/// What a value was tested for.
#[derive(Clone, Copy)]
struct Test<'t> {
    value: &'t str,
    /// None for `null`.
    ty: Option<&'t str>,
}

/// The conditions of a test that hold where it is true, and where it is false.
#[derive(Default)]
struct Known<'t> {
    yes: Vec<Test<'t>>,
    no: Vec<Test<'t>>,
}

pub(super) fn paint(reader: &mut Reader) {
    let text = reader.text;
    if ![" is ", "!is ", "= null", "null !=", "NotNull("].iter().any(|word| text.contains(word)) {
        return;
    }
    let mut found: Vec<usize> = Vec::new();
    for at in 0..reader.tokens.len() {
        match reader.word(at) {
            "if" | "while" => reader.after_condition(at, &mut found),
            "when" => reader.branches(at, &mut found),
            "require" | "check" | "requireNotNull" | "checkNotNull" => reader.required(at, &mut found),
            _ => {}
        }
    }
    found.sort_unstable();
    found.dedup();
    let known: HashMap<usize, usize> = reader.found.iter().enumerate().map(|(i, (own, _))| (own.start, i)).collect();
    for at in found {
        let range = reader.tokens[at].range.clone();
        match known.get(&range.start).map(|i| &mut reader.found[*i].1) {
            Some(role) if *role == KotlinRole::InstanceProperty => *role = KotlinRole::SmartCastProperty,
            Some(_) => {}
            None => reader.found.push((range, KotlinRole::SmartCast)),
        }
    }
}

impl<'t> Reader<'t> {
    fn after_condition(&self, at: usize, found: &mut Vec<usize>) {
        let Some((open, close)) = self.brackets(at + 1) else { return };
        let known = self.condition(open + 1..close, found);
        if known.yes.is_empty() && known.no.is_empty() {
            return;
        }
        let then = self.statement(close + 1);
        self.uses(&known.yes, then.clone(), found);
        if self.word(at) == "while" {
            return;
        }
        let otherwise = Some(then.end).filter(|end| self.word(*end) == "else");
        if let Some(otherwise) = otherwise {
            self.uses(&known.no, self.statement(otherwise + 1), found);
        } else if self.leaves(&then) {
            self.uses(&known.no, then.end..self.block_end(at), found);
        }
    }

    /// The parentheses that open at `at`.
    fn brackets(&self, at: usize) -> Option<(usize, usize)> {
        let close = self.tokens.get(at).filter(|t| t.kind == Kind::Open(b'('))?.pair?;
        Some((at, close))
    }

    /// Reads the tests joined by `&&` or by `||`; what one tells counts for those after it too.
    fn condition(&self, range: Range<usize>, found: &mut Vec<usize>) -> Known<'t> {
        let mut parts: Vec<Range<usize>> = Vec::new();
        let (mut and, mut or) = (false, false);
        let (mut from, mut at) = (range.start, range.start);
        while at < range.end {
            let (is_and, is_or) = (self.is(at, "&&"), self.is(at, "||"));
            if is_and || is_or {
                parts.push(from..at);
                from = at + 1;
                (and, or) = (and || is_and, or || is_or);
            }
            at = self.tokens[at].pair.filter(|pair| *pair > at).unwrap_or(at) + 1;
        }
        parts.push(from..range.end);
        let mut known = Known::default();
        if and && or {
            return known;
        }
        for part in &parts {
            let Some((test, holds)) = self.test(part) else { continue };
            // `x is A && x.a`, `x !is A || x.a`
            if holds != or || parts.len() == 1 {
                self.uses(&[test], part.end..range.end, found);
            }
            if holds { &mut known.yes } else { &mut known.no }.push(test);
        }
        // Of `a || b` no one is told to hold, of `a && b` none not to.
        if or {
            known.yes.clear();
        }
        if and {
            known.no.clear();
        }
        known
    }

    /// `x is T`, `x != null` and their opposites, and whether the value is that where it is true.
    fn test(&self, part: &Range<usize>) -> Option<(Test<'t>, bool)> {
        let at = part.start;
        let value = self.word(at);
        if value.is_empty() || matches!(value, "this" | "null" | "true" | "false") {
            return None;
        }
        let single = |ty: usize| {
            // `T`, `T<*>`
            let end = if self.is(ty + 1, "<") { self.type_arguments(ty + 1)? } else { ty + 1 };
            (end == part.end && !self.word(ty).is_empty()).then(|| self.word(ty))
        };
        if self.word(at + 1) == "is" {
            return Some((Test { value, ty: Some(single(at + 2)?) }, true));
        }
        if self.is(at + 1, "!is") || self.is(at + 1, "!") && self.word(at + 2) == "is" {
            let ty = if self.is(at + 1, "!is") { at + 2 } else { at + 3 };
            return Some((Test { value, ty: Some(single(ty)?) }, false));
        }
        let null = self.word(part.end.checked_sub(1)?) == "null";
        let operator: String = (at + 1..part.end - 1).map(|n| &self.text[self.tokens[n].range.clone()]).collect();
        match operator.as_str() {
            "!=" | "!==" if null => Some((Test { value, ty: None }, true)),
            "==" | "===" if null => Some((Test { value, ty: None }, false)),
            _ => None,
        }
    }

    /// The statement or block that starts at `at`.
    fn statement(&self, at: usize) -> Range<usize> {
        if self.opens(at, b'{') {
            return at..self.tokens[at].pair.map_or(at, |close| close + 1);
        }
        let mut next = at;
        while let Some(token) = self.tokens.get(next) {
            let goes_on = next == at || ["?.", ".", "?:", "&&", "||"].iter().any(|s| self.is(next, s));
            if matches!(token.kind, Kind::Close(_)) || token.first && !goes_on || self.word(next) == "else" {
                break;
            }
            next = token.pair.filter(|pair| *pair > next).unwrap_or(next) + 1;
        }
        at..next
    }

    /// Whether a statement or the last one of a block leaves what is around it.
    fn leaves(&self, statement: &Range<usize>) -> bool {
        let jumps = |at: usize| matches!(self.word(at), "return" | "throw" | "continue" | "break");
        if !self.opens(statement.start, b'{') {
            return jumps(statement.start);
        }
        let mut last = None;
        let mut at = statement.start + 1;
        while at + 1 < statement.end {
            if self.tokens[at].first || at == statement.start + 1 {
                last = Some(at);
            }
            at = self.tokens[at].pair.filter(|pair| *pair > at).unwrap_or(at) + 1;
        }
        last.is_some_and(jumps)
    }

    /// The end of the block around `at`.
    fn block_end(&self, at: usize) -> usize {
        let mut next = at;
        while let Some(token) = self.tokens.get(next) {
            if matches!(token.kind, Kind::Close(_)) {
                return next;
            }
            next = token.pair.filter(|pair| *pair > next).unwrap_or(next) + 1;
        }
        self.tokens.len()
    }

    /// `when (x) { is T -> … }`
    fn branches(&self, at: usize, found: &mut Vec<usize>) {
        let Some((open, close)) = self.brackets(at + 1) else { return };
        // `when (val x = …)`
        let value = if self.word(open + 1) == "val" && self.is(open + 3, "=") {
            self.word(open + 2)
        } else {
            self.word(open + 1)
        };
        let alone = close == open + 2 || self.word(open + 1) == "val";
        let Some(end) = self.tokens.get(close + 1).filter(|t| t.kind == Kind::Open(b'{') && alone).and_then(|t| t.pair)
        else {
            return;
        };
        let mut next = close + 2;
        while next < end && !value.is_empty() {
            let branch = next;
            while next < end && !self.is(next, "->") {
                next = self.tokens[next].pair.filter(|pair| *pair > next).unwrap_or(next) + 1;
            }
            let body = self.statement(next + 1);
            let ty = if self.is(branch + 2, "<") { self.type_arguments(branch + 2) } else { Some(branch + 2) };
            if self.word(branch) == "is" && ty == Some(next) {
                self.uses(&[Test { value, ty: Some(self.word(branch + 1)) }], body.clone(), found);
            }
            next = body.end.max(next + 1);
        }
    }

    /// `require(x is T)`, `checkNotNull(x)`: known to the end of the block.
    fn required(&self, at: usize, found: &mut Vec<usize>) {
        let own = self.own.contains_key(self.word(at))
            || self.taken.contains(self.word(at))
            || self.is(at.wrapping_sub(1), ".");
        let Some((open, close)) = self.brackets(at + 1).filter(|_| !own && self.tokens[at].first) else { return };
        let known = if self.word(at).ends_with("NotNull") {
            let value = self.word(open + 1);
            let alone = close == open + 2 || self.is(open + 2, ",");
            if alone && !value.is_empty() { vec![Test { value, ty: None }] } else { Vec::new() }
        } else {
            self.condition(open + 1..close, found).yes
        };
        self.uses(&known, close + 1..self.block_end(at), found);
    }

    /// Keeps the places in `range` that use what the `tests` tell of their values, until a value changes.
    fn uses(&self, tests: &[Test<'t>], range: Range<usize>, found: &mut Vec<usize>) {
        for test in tests {
            for at in range.clone() {
                if self.word(at) != test.value || self.is(at.wrapping_sub(1), ".") || self.is(at.wrapping_sub(1), "?.")
                {
                    continue;
                }
                let declared = matches!(self.word(at.wrapping_sub(1)), "val" | "var");
                if declared
                    || self.is(at + 1, "=")
                        && !self.is(at.wrapping_sub(1), ",")
                        && !self.opens(at.wrapping_sub(1), b'(')
                {
                    break;
                }
                if !self.is(at + 1, ".") {
                    continue;
                }
                let member = self.word(at + 2);
                let takes = match test.ty {
                    None => !self.takes_null(member),
                    Some(ty) => self.type_of(ty).is_some_and(|ty| ty.own.contains(member)),
                };
                if takes && !member.is_empty() {
                    found.push(at);
                }
            }
        }
    }

    /// Whether a member or an extension of the name may be taken of what can be `null`.
    fn takes_null(&self, name: &str) -> bool {
        let extension = self.own.get(name).is_some_and(|own| own.is_none_or(|own| own.extension))
            || self.outside.functions.get(name).is_some_and(|f| f.extension)
            || self.names.contains_key(name)
            || self.taken.contains(name);
        // `orEmpty()`, `isNullOrBlank()`: the others of these need a value.
        let of_kotlin =
            name.contains("OrNull") || name.contains("OrEmpty") || name.contains("NullOr") || name == "orEmpty";
        extension || OF_NULL.contains(&name) || of_kotlin && !(EXTENSIONS.contains(&name) && WITH_BLOCK.contains(&name))
    }
}

#[cfg(test)]
#[path = "casts_tests.rs"]
mod tests;
