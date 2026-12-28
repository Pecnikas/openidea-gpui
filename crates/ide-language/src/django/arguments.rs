//! The arguments of `{% url %}` tags against what the URL patterns take.

use super::project::{DjangoProject, UrlArguments};
use super::template::{Element, Kind, Word, is_closed};
use regex::Regex;
use std::ops::Range;

struct Given<'t> {
    name: Option<&'t str>,
    /// The value, written out in the template.
    value: Option<&'t str>,
    bytes: Range<usize>,
}

/// The arguments after the name of the URL; `None` when they are not complete.
fn given<'t>(text: &'t str, element: &Element) -> Option<Vec<Given<'t>>> {
    let words = element.arguments().get(1..)?;
    let is = |word: &Word, sign: &str| word.kind != Kind::Text && &text[word.bytes.clone()] == sign;
    // `|filter` after the name: another one.
    if words.first().is_some_and(|w| is(w, "|")) {
        return None;
    }
    let end = match words {
        [.., keyword, _] if is(keyword, "as") => words.len() - 2,
        _ => words.len(),
    };
    let words = &words[..end];
    let mut out: Vec<Given> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let from = i;
        i += 1;
        // What has no space around it is one argument: `a.b|add:"1"`.
        while i < words.len() && words[i].bytes.start == words[i - 1].bytes.end {
            i += 1;
        }
        let whole = &words[from..i];
        let bytes = whole[0].bytes.start..whole[whole.len() - 1].bytes.end;
        let named = whole.get(1).is_some_and(|w| is(w, "=")) && whole[0].kind == Kind::Name;
        let value = if named { &whole[2..] } else { whole };
        let literal = match value {
            [] => return None,
            [word] if word.kind == Kind::Text => {
                if !is_closed(text, word) {
                    return None;
                }
                Some(&text[word.bytes.start + 1..word.bytes.end - 1])
            }
            [word] if word.kind == Kind::Number => Some(&text[word.bytes.clone()]),
            _ => None,
        };
        let name = named.then(|| &text[whole[0].bytes.clone()]);
        out.push(Given { name, value: literal, bytes });
    }
    Some(out)
}

/// What the URL `name` takes; `None` unless all patterns of that name are known and take the same.
fn taken<'p>(name: &str, project: &'p DjangoProject) -> Option<&'p UrlArguments> {
    let mut all = project.urls.iter().filter(|u| u.name == name).map(|u| u.arguments.as_ref());
    let first = all.next()??;
    (project.url_is_closed(name) && all.all(|other| other == Some(first))).then_some(first)
}

/// Whether the value fits, as far as that can be told.
fn fits(pattern: Option<&str>, value: &str) -> bool {
    let printable = |s: &str| s.chars().all(|c| c.is_ascii_graphic() || c == ' ');
    let Some(pattern) = pattern.filter(|p| printable(p) && printable(value)) else { return true };
    Regex::new(&format!("^(?:{pattern})$")).map_or(true, |regex| regex.is_match(value))
}

pub(super) fn problems(
    text: &str,
    element: &Element,
    name: &str,
    project: &DjangoProject,
) -> Vec<(Range<usize>, String)> {
    let Some((expected, given)) = taken(name, project).zip(given(text, element)) else { return Vec::new() };
    let mut out = Vec::new();
    let placed = given.iter().filter(|g| g.name.is_none()).count();
    let label = |i: usize| expected.taken[i].name.clone().unwrap_or_else(|| format!("#{}", i + 1));
    let missing = (placed..expected.taken.len()).filter(|&i| {
        let argument = &expected.taken[i];
        !argument.optional && !given.iter().any(|g| g.name.is_some() && g.name == argument.name.as_deref())
    });
    let missing: Vec<String> = missing.map(|i| format!("'{}'", label(i))).collect();
    if !missing.is_empty() {
        out.push((element.bytes.clone(), format!("The following arguments are missing: {}", missing.join(", "))));
    }
    let mut place = 0;
    for argument in given {
        let at = match argument.name {
            Some(name) => {
                let at = expected.taken.iter().position(|a| a.name.as_deref() == Some(name));
                if at.is_none() && !expected.defaults.contains(name) {
                    out.push((argument.bytes.clone(), format!("Unknown argument '{name}'")));
                }
                at
            }
            None => {
                place += 1;
                if place > expected.taken.len() {
                    let value = argument.value.unwrap_or(&text[argument.bytes.clone()]);
                    out.push((argument.bytes.clone(), format!("Unexpected argument '{value}'")));
                }
                Some(place - 1).filter(|&i| i < expected.taken.len())
            }
        };
        if let Some((at, value)) = at.zip(argument.value)
            && !fits(expected.taken[at].pattern.as_deref(), value)
        {
            out.push((argument.bytes, format!("Argument '{}' does not match the URL pattern", label(at))));
        }
    }
    out
}

/// The names of arguments that may still be given in the tag, at the word that starts at `word`.
pub(super) fn names<'p>(text: &str, element: &Element, word: usize, project: &'p DjangoProject) -> Vec<&'p str> {
    let Some((name, bytes)) = element.literal(text) else { return Vec::new() };
    if word <= bytes.end || !text[..word].ends_with(char::is_whitespace) {
        return Vec::new();
    }
    let mut urls = project.urls.iter().filter(|u| u.name == name);
    let Some(expected) = urls.next().and_then(|u| u.arguments.as_ref()) else { return Vec::new() };
    let rest = &element.arguments()[1..];
    let mut before = rest.iter().filter(|w| w.bytes.end <= word);
    let is = |w: &Word, sign| &text[w.bytes.clone()] == sign;
    if before.next_back().is_some_and(|w| is(w, "as")) || rest.iter().any(|w| is(w, "as") && w.bytes.end <= word) {
        return Vec::new();
    }
    let given: Vec<&str> = rest.windows(2).filter(|w| is(&w[1], "=")).map(|w| &text[w[0].bytes.clone()]).collect();
    let names = expected.taken.iter().filter_map(|a| a.name.as_deref());
    names.chain(expected.defaults.iter().map(String::as_str)).filter(|n| !given.contains(n)).collect()
}
