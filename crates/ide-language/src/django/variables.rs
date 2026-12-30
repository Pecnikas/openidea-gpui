//! The variables a template itself makes: those of `for` and `with`, `forloop`, and `… as name`.

use super::template::{Element, Kind, Word};
use std::ops::Range;

pub(crate) const FORLOOP: [&str; 7] =
    ["counter", "counter0", "first", "last", "parentloop", "revcounter", "revcounter0"];
const AS_TAGS: [&str; 7] = ["url", "trans", "translate", "cycle", "firstof", "regroup", "widthratio"];
/// The tags whose arguments are expressions.
const EXPRESSIONS: [&str; 15] = [
    "if",
    "elif",
    "for",
    "include",
    "with",
    "ifchanged",
    "firstof",
    "cycle",
    "url",
    "trans",
    "translate",
    "blocktrans",
    "blocktranslate",
    "regroup",
    "widthratio",
];
const IF_WORDS: [&str; 8] = ["and", "or", "not", "in", "is", "True", "False", "None"];
const TRANSLATION_WORDS: [&str; 8] = ["with", "count", "context", "trimmed", "noop", "as", "asvar", "plural"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Made {
    For,
    With,
    As,
}

#[derive(Debug, Clone)]
pub(crate) struct Variable<'a> {
    pub name: &'a str,
    pub bytes: Range<usize>,
    pub made: Made,
    from: usize,
}

#[derive(Debug)]
struct Scope<'a> {
    kind: Option<Made>,
    bytes: Range<usize>,
    variables: Vec<Variable<'a>>,
    /// The `{% empty %}` part of a loop, where its variables are not set.
    empty: Option<usize>,
}

pub(crate) struct Scopes<'a>(Vec<Scope<'a>>);

fn is_translation(tag: &str) -> bool {
    matches!(tag, "blocktrans" | "blocktranslate")
}

fn word<'t>(text: &'t str, word: &Word) -> &'t str {
    &text[word.bytes.clone()]
}

/// Where the word `name` is among `words`.
fn at(text: &str, words: &[Word], names: &[&str]) -> Option<usize> {
    words.iter().position(|w| w.kind == Kind::Name && names.contains(&word(text, w)))
}

fn assigned(text: &str, words: &[Word], i: usize) -> bool {
    words[i].kind == Kind::Name && words.get(i + 1).is_some_and(|w| word(text, w) == "=")
}

impl<'a> Scopes<'a> {
    pub fn read(text: &'a str, elements: &[Element<'a>]) -> Self {
        let scope = |kind, from| Scope { kind, bytes: from..text.len() + 1, variables: Vec::new(), empty: None };
        let mut all = vec![scope(None, 0)];
        let mut open: Vec<usize> = Vec::new();
        // The text of `{% blocktrans asvar name %}` is assigned at its end.
        let mut translating: Vec<(&str, usize, usize)> = Vec::new();
        for element in elements {
            let Some(tag) = element.tag else { continue };
            let (words, from) = (element.arguments(), element.bytes.end);
            let made = |w: &Word, made, from| Variable { name: word(text, w), bytes: w.bytes.clone(), made, from };
            let after = |names: &[&str]| {
                let name = words.get(at(text, words, names)? + 1)?;
                (name.kind == Kind::Name).then_some(name)
            };
            let current = open.last().copied().unwrap_or(0);
            match tag {
                "for" | "with" => {
                    let kind = if tag == "for" { Made::For } else { Made::With };
                    let mut new = scope(Some(kind), from);
                    let names: Vec<&Word> = if tag == "for" {
                        let to = at(text, words, &["in"]).unwrap_or(0);
                        words[..to].iter().filter(|w| w.kind == Kind::Name).collect()
                    } else {
                        let own: Vec<_> =
                            (0..words.len()).filter(|&i| assigned(text, words, i)).map(|i| &words[i]).collect();
                        if own.is_empty() { after(&["as"]).into_iter().collect() } else { own }
                    };
                    new.variables = names.into_iter().map(|w| made(w, kind, from)).collect();
                    open.push(all.len());
                    all.push(new);
                }
                "empty" => {
                    let innermost = open.iter().rev().find(|&&i| all[i].kind == Some(Made::For));
                    if let Some(&i) = innermost {
                        all[i].empty.get_or_insert(from);
                    }
                }
                "endfor" | "endwith" => {
                    let kind = if tag == "endfor" { Made::For } else { Made::With };
                    if let Some(from) = open.iter().rposition(|&i| all[i].kind == Some(kind)) {
                        open.drain(from..).for_each(|i| all[i].bytes.end = element.bytes.start);
                    }
                }
                tag if is_translation(tag) => {
                    if let Some(name) = after(&["as", "asvar"]) {
                        translating.push((tag, current, all[current].variables.len()));
                        all[current].variables.push(made(name, Made::As, usize::MAX));
                    }
                }
                "endblocktrans" | "endblocktranslate" => {
                    if let Some(i) = translating.iter().rposition(|(open, ..)| tag[3..] == **open) {
                        let (_, scope, variable) = translating.remove(i);
                        all[scope].variables[variable].from = from;
                    }
                }
                tag => {
                    let last = words.len().checked_sub(2).filter(|&i| at(text, &words[i..=i], &["as"]).is_some());
                    let name = if AS_TAGS.contains(&tag) {
                        after(&["as"])
                    } else {
                        // `static`, `now` and an app's own simple tags end with `as name`.
                        last.filter(|&i| i > 0 && tag != "include").map(|i| &words[i + 1])
                    };
                    let name = name.filter(|w| w.kind == Kind::Name);
                    all[current].variables.extend(name.map(|w| made(w, Made::As, from)));
                }
            }
        }
        Scopes(all)
    }

    /// The scopes `at` is in, innermost first, each with whether `at` is in its `{% empty %}` part.
    fn around(&self, at: usize) -> impl Iterator<Item = (&Scope<'a>, bool)> {
        let mut found: Vec<_> = self.0.iter().filter(|s| s.bytes.contains(&at)).collect();
        found.retain(|s| s.kind.is_none() || at > s.bytes.start);
        found.sort_by_key(|s| std::cmp::Reverse(s.bytes.start));
        found.into_iter().map(move |s| (s, s.empty.is_some_and(|from| at >= from)))
    }

    /// How many loops `at` is in: what `forloop.parentloop` can reach.
    pub fn loops(&self, at: usize) -> usize {
        self.around(at).filter(|(s, empty)| s.kind == Some(Made::For) && !empty).count()
    }

    pub fn visible(&self, at: usize) -> Vec<Variable<'a>> {
        let mut out: Vec<Variable> = Vec::new();
        for (scope, empty) in self.around(at) {
            for v in scope.variables.iter().rev().filter(|v| v.from <= at) {
                let hidden = empty && (v.made == Made::For || scope.empty.is_some_and(|from| v.bytes.start < from));
                if !hidden && out.iter().all(|o| o.name != v.name) {
                    out.push(v.clone());
                }
            }
        }
        out
    }
}

/// An expression at the caret.
#[derive(Debug, PartialEq)]
pub(crate) struct Site {
    /// The name the caret is on or right after.
    pub word: Option<Range<usize>>,
    pub from: usize,
    /// After `forloop.`, `forloop.parentloop.` and so on: how many loops it goes up.
    pub loops: Option<usize>,
}

pub(crate) fn site(text: &str, element: &Element, at: usize) -> Option<Site> {
    let words = element.arguments();
    if let Some(tag) = element.tag
        && (tag.is_empty() || at <= element.words[0].bytes.end || !EXPRESSIONS.contains(&tag))
    {
        return None;
    }
    let touches = |w: &Word| w.bytes.start <= at && at <= w.bytes.end;
    if words.iter().any(|w| match w.kind {
        Kind::Text => w.bytes.start < at && at <= w.bytes.end,
        Kind::Number => touches(w),
        _ => false,
    }) {
        return None;
    }
    let current = words.iter().rposition(|w| w.kind == Kind::Name && touches(w));
    let before = current.unwrap_or_else(|| words.iter().take_while(|w| w.bytes.end <= at).count());
    let previous = before.checked_sub(1).map(|i| word(text, &words[i]));
    let mut loops = None;
    match previous {
        Some("|") => return None,
        Some(".") => {
            let chain = &words[..before];
            let mut names = Vec::new();
            for pair in chain.rchunks(2).take_while(|p| p.len() == 2 && word(text, &p[1]) == ".") {
                names.push(word(text, &pair[0]));
            }
            if names.pop() != Some("forloop") || names.iter().any(|n| *n != "parentloop") {
                return None;
            }
            loops = Some(names.len() + 1);
        }
        _ => {}
    }
    if let Some(tag) = element.tag
        && !takes_expression(text, tag, words, current, before, at)
    {
        return None;
    }
    let word = current.map(|i| words[i].bytes.clone());
    Some(Site { from: word.as_ref().map_or(at, |w| w.start), word, loops })
}

/// Whether the caret is where an expression goes, not a keyword or a name being given.
fn takes_expression(
    text: &str,
    tag: &str,
    words: &[Word],
    current: Option<usize>,
    before: usize,
    caret: usize,
) -> bool {
    let own = current.map(|i| word(text, &words[i])).unwrap_or_default();
    let past = |names: &[&str]| at(text, words, names).is_some_and(|i| caret >= words[i].bytes.start);
    let given = |i: usize| i < words.len() && assigned(text, words, i);
    let next = current.unwrap_or(before);
    match tag {
        "for" => at(text, words, &["in"]).is_some_and(|i| caret > words[i].bytes.end) && own != "reversed",
        "with" => !past(&["as"]) && !given(next),
        tag if is_translation(tag) => {
            let previous = before.checked_sub(1).map(|i| word(text, &words[i]));
            let keyword = TRANSLATION_WORDS.contains(&own);
            !past(&["as", "asvar"])
                && !given(next)
                && !keyword
                && !matches!(previous, Some("with" | "count" | "context"))
        }
        "if" | "elif" => !IF_WORDS.contains(&own),
        "regroup" if own == "by" => false,
        "trans" | "translate" if matches!(own, "noop" | "trimmed" | "context") => false,
        tag if AS_TAGS.contains(&tag) => !past(&["as"]),
        _ => true,
    }
}
