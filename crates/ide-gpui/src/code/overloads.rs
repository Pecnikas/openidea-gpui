//! Next / Previous Method Overload in Parameter Info. Servers choose the active signature on every request; the one the
//! user picked replaces it until the call changes.

use ide_lsp::types::SignatureHelp;
use regex::Regex;
use std::sync::LazyLock;

/// The overload the user picked, and the call it was picked for: its `(` and the name before that.
#[derive(Clone, Debug, PartialEq)]
pub struct Picked {
    label: String,
    index: usize,
    count: usize,
    open: usize,
    callee: String,
    /// The pick in a call around this one.
    outer: Option<Box<Picked>>,
}

impl Picked {
    pub fn edited(&mut self, start: usize, old_end: usize, new_end: usize) {
        if self.open >= old_end {
            self.open = self.open - old_end + new_end;
        } else if self.open > start {
            self.open = start;
        }
        if let Some(outer) = &mut self.outer {
            outer.edited(start, old_end, new_end);
        }
    }
}

/// The text before the caret, in the language that decides whether `//` starts a comment.
#[derive(Clone, Copy)]
pub struct Before<'t> {
    pub text: &'t str,
    pub language: &'t str,
}

impl Before<'_> {
    /// The `(` still open at the caret from `from` on, outermost first.
    fn open_parens(&self, from: usize) -> Vec<usize> {
        let bytes = self.text.as_bytes();
        let mut stack = Vec::new();
        let mut i = from;
        while i < bytes.len() {
            match bytes[i] {
                quote @ (b'"' | b'\'' | b'`')
                    if quote != b'\'' || i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') =>
                {
                    i += 1;
                    while i < bytes.len() && bytes[i] != quote && (quote == b'`' || bytes[i] != b'\n') {
                        i += if bytes[i] == b'\\' { 2 } else { 1 };
                    }
                }
                // `//` divides in Python.
                b'/' if bytes.get(i + 1) == Some(&b'/') && self.language != "python" => {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                }
                b'(' | b'[' | b'{' => stack.push(i),
                b')' | b']' | b'}' => drop(stack.pop()),
                _ => {}
            }
            i += 1;
        }
        stack.retain(|i| bytes[*i] == b'(');
        stack
    }

    /// The name before the `(` at `open`; empty when there is none.
    fn callee(&self, open: usize) -> &str {
        let before = self.text[..open].trim_end();
        let name = before.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$'));
        &before[name.len()..]
    }

    /// Whether the `(` at `open` follows what it calls, unlike one that only groups (`f(a, (b + c))`, `await (x)`).
    fn opens_call(&self, open: usize) -> bool {
        static CALLED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?:[\p{L}\p{N}_$\])]|[\p{L}\p{N}_][!?]|\?\.|[^\s=-]>)$").expect("a valid pattern")
        });
        let from = self.text[..open].char_indices().rev().nth(1).map_or(0, |(i, _)| i);
        CALLED.is_match(&self.text[from..open])
    }

    /// The `(` of the innermost call around the caret; one that seems to group when there is no other.
    fn call_paren(&self) -> Option<usize> {
        /// How far back a call is looked for.
        const WINDOW: usize = 100_000;
        let from = (self.text.len().saturating_sub(WINDOW)..).find(|i| self.text.is_char_boundary(*i))?;
        let parens = self.open_parens(from);
        parens.iter().rfind(|open| self.opens_call(**open)).or(parens.last()).copied()
    }
}

fn active(help: &SignatureHelp) -> usize {
    Some(help.active_signature as usize).filter(|i| *i < help.signatures.len()).unwrap_or(0)
}

/// Puts the user's pick in place of the signature the server chose, in the call it was made for. In a call nested there
/// it is kept aside, and past the call's `)` it is dropped.
pub fn keep(picked: Option<Picked>, help: &mut SignatureHelp, before: Before<'_>) -> Option<Picked> {
    let mut picked = picked;
    let mut parens = Vec::new();
    while let Some(p) = picked {
        let there = before.text.get(p.open..).is_some_and(|t| t.starts_with('('));
        parens = if there { before.open_parens(p.open) } else { Vec::new() };
        if parens.first() == Some(&p.open) && before.callee(p.open) == p.callee {
            picked = Some(p);
            break;
        }
        picked = p.outer.map(|outer| *outer);
    }
    let own = picked.as_ref()?;
    let inner = &parens[1..];
    if inner.iter().any(|at| before.opens_call(*at)) {
        return picked;
    }
    let same = |i: &usize| help.signatures.get(*i).is_some_and(|s| s.label == own.label);
    // TypeScript writes the inferred types into a generic signature, so its label changes with the arguments.
    // `g (x)` may be a call of another function: there only the label tells.
    let by_place = help.signatures.len() == own.count && inner.iter().all(|at| before.callee(*at).is_empty());
    let index = Some(own.index)
        .filter(same)
        .or_else(|| (0..help.signatures.len()).find(same))
        .or_else(|| by_place.then_some(own.index));
    if let Some(index) = index {
        help.active_signature = index as u32;
    }
    picked
}

/// Makes the next or the previous signature the active one, wrapping around; false when there is no other one.
pub fn switch(picked: &mut Option<Picked>, help: &mut SignatureHelp, before: Before<'_>, forward: bool) -> bool {
    let count = help.signatures.len();
    if count < 2 {
        return false;
    }
    let index = (active(help) + if forward { 1 } else { count - 1 }) % count;
    help.active_signature = index as u32;
    let previous = picked.take();
    let Some(open) = before.call_paren() else { return true };
    let outer = match previous {
        Some(p) if p.open == open => p.outer,
        other => other.map(Box::new),
    };
    let label = help.signatures[index].label.clone();
    *picked = Some(Picked { label, index, count, open, callee: before.callee(open).to_owned(), outer });
    true
}

/// The signatures to show and which of them is active: a few around the active one when there are many.
pub fn shown(help: &SignatureHelp) -> (std::ops::Range<usize>, usize) {
    const ROWS: usize = 8;
    let (count, active) = (help.signatures.len(), active(help));
    let from = active.saturating_sub(ROWS / 2).min(count.saturating_sub(ROWS));
    (from..count.min(from + ROWS), active)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const LABELS: [&str; 3] = ["f(): void", "f(a: number): void", "f(a: number, b: string): void"];

    fn help(active: u32, labels: &[&str]) -> SignatureHelp {
        let signatures: Vec<_> =
            labels.iter().map(|l| serde_json::json!({ "label": l, "parameters": [], "documentation": null })).collect();
        serde_json::from_value(
            serde_json::json!({ "signatures": signatures, "activeSignature": active, "activeParameter": 0 }),
        )
        .unwrap()
    }

    fn at(text: &str) -> Before<'_> {
        Before { text, language: "typescript" }
    }

    /// The signature shown at the end of `text` for an answer whose own choice is `active`, with the pick of `f(`.
    fn after(text: &str, active: u32, labels: &[&str]) -> (u32, Option<Picked>) {
        let (mut picked, mut first) = (None, help(1, &LABELS));
        assert!(switch(&mut picked, &mut first, at("f("), true));
        assert_eq!(first.active_signature, 2);
        let mut answer = help(active, labels);
        let picked = keep(picked, &mut answer, at(text));
        (answer.active_signature, picked)
    }

    #[test]
    fn switching_wraps_around_and_needs_another_overload() {
        let (mut picked, mut h) = (None, help(0, &LABELS));
        assert!(switch(&mut picked, &mut h, at("f("), false));
        assert_eq!(h.active_signature, 2);
        assert!(switch(&mut picked, &mut h, at("f("), true));
        assert_eq!(h.active_signature, 0);
        assert!(!switch(&mut picked, &mut help(0, &LABELS[..1]), at("f("), true));
    }

    #[test]
    fn the_pick_stays_until_the_call_changes() {
        assert_eq!(after("f(1, ", 1, &LABELS).0, 2);
        assert_eq!(after("f((1 + ", 1, &LABELS).0, 2);
        // Found by its label in another order, by its place when the types in it changed.
        assert_eq!(after("f(1", 0, &[LABELS[2], LABELS[0]]).0, 0);
        assert_eq!(after("f(1", 1, &[LABELS[0], LABELS[1], "f(a: 1, b: string): void"]).0, 2);
        assert_eq!(after("f(1", 1, &LABELS[..2]).0, 1);
        // Another call: a nested one keeps the pick for later, one after it does not.
        let nested = after("f(g(", 0, &["g(x: number)", "g()"]);
        assert!(nested.0 == 0 && nested.1.is_some());
        assert_eq!(after("f(1); f(", 1, &LABELS), (1, None));
        assert_eq!(after("h(", 1, &LABELS), (1, None));
        assert_eq!(after("f(')', \"(\", // )\n", 1, &LABELS).0, 2);
    }

    #[test]
    fn a_pick_in_a_nested_call_gives_way_to_the_one_around_it() {
        let (mut picked, mut h) = (None, help(1, &LABELS));
        switch(&mut picked, &mut h, at("f("), true);
        let mut inner = help(0, &["g()", "g(x)"]);
        picked = keep(picked, &mut inner, at("f(g("));
        assert!(switch(&mut picked, &mut inner, at("f(g("), true));
        let mut again = help(0, &["g()", "g(x)"]);
        picked = keep(picked, &mut again, at("f(g(1"));
        assert_eq!(again.active_signature, 1);
        let mut outer = help(0, &LABELS);
        picked = keep(picked, &mut outer, at("f(g(1), "));
        assert_eq!(outer.active_signature, 2);
        // It moves with the text before it.
        let mut moved = picked.unwrap();
        moved.edited(0, 0, 4);
        assert_eq!(moved.open, 5);
    }

    #[test]
    fn many_signatures_show_a_few_around_the_active_one() {
        let labels: Vec<String> = (0..20).map(|i| format!("f{i}()")).collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        for (active, rows) in [(0, 0..8), (10, 6..14), (19, 12..20)] {
            assert_eq!(shown(&help(active, &labels)), (rows, active as usize));
        }
    }
}
