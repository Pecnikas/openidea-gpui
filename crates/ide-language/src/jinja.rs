//! Jinja2 templates: the variables in scope, the macros imported from other templates, and the templates named.

use crate::django::{
    Completion, Completions, DjangoProject, OptionKind, Place, TemplateProblem, endpoint_at, line_col,
};
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;

const LOOP: [&str; 13] = [
    "index",
    "index0",
    "revindex",
    "revindex0",
    "first",
    "last",
    "length",
    "depth",
    "depth0",
    "previtem",
    "nextitem",
    "cycle",
    "changed",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Name,
    Text,
    /// Anything else, one character or a comparison.
    Sign,
}

#[derive(Debug, Clone)]
struct Word<'a> {
    kind: Kind,
    /// Without the quotes of a [`Kind::Text`].
    text: &'a str,
    bytes: Range<usize>,
}

impl Word<'_> {
    fn is(&self, sign: &str) -> bool {
        self.kind != Kind::Text && self.text == sign
    }
}

/// `{% … %}` or `{{ … }}`; `words` leave out the whitespace control signs.
#[derive(Debug)]
struct Element<'a> {
    tag: bool,
    bytes: Range<usize>,
    content: Range<usize>,
    words: Vec<Word<'a>>,
}

impl<'a> Element<'a> {
    fn name(&self) -> &'a str {
        self.words.first().filter(|w| self.tag && w.kind == Kind::Name).map_or("", |w| w.text)
    }

    fn arguments(&self) -> &[Word<'a>] {
        self.words.get(1..).unwrap_or_default()
    }
}

/// The words from `from` up to `close` or the end of the text, and where they end.
fn words<'a>(text: &'a str, from: usize, close: &str) -> (Vec<Word<'a>>, Option<usize>) {
    let mut out = Vec::new();
    let mut at = from;
    while let Some(c) = text[at..].chars().next() {
        if text[at..].starts_with(close) {
            return (out, Some(at));
        }
        let start = at;
        at += c.len_utf8();
        if c == '"' || c == '\'' {
            let mut escaped = false;
            let end = text[at..].find(|d| {
                let ends = d == c && !escaped;
                escaped = d == '\\' && !escaped;
                ends
            });
            let end = end.map_or(text.len(), |end| at + end);
            out.push(Word { kind: Kind::Text, text: &text[at..end], bytes: start..(end + 1).min(text.len()) });
            at = (end + 1).min(text.len());
        } else if c.is_alphanumeric() || c == '_' {
            at += text[at..].find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(text.len() - at);
            let kind = if c.is_ascii_digit() { Kind::Sign } else { Kind::Name };
            out.push(Word { kind, text: &text[start..at], bytes: start..at });
        } else if !c.is_whitespace() {
            if "=!<>".contains(c) && text[at..].starts_with('=') {
                at += 1;
            }
            out.push(Word { kind: Kind::Sign, text: &text[start..at], bytes: start..at });
        }
    }
    (out, None)
}

fn end_of_block(text: &str, from: usize, name: &str) -> Option<usize> {
    let mut at = from;
    while let Some(open) = text[at..].find("{%").map(|i| at + i + 2) {
        let inside = text[open..].trim_start_matches(['-', '+']).trim_start();
        let rest = inside.strip_prefix("end").and_then(|r| r.strip_prefix(name));
        if let Some(rest) = rest.and_then(|r| r.trim_start().trim_start_matches(['-', '+']).strip_prefix("%}")) {
            return Some(text.len() - rest.len());
        }
        at = open;
    }
    None
}

fn elements(text: &str) -> Vec<Element<'_>> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(open) = text[at..].find('{').map(|i| at + i) {
        let rest = &text[open + 1..];
        let close = match rest.chars().next() {
            Some('#') => {
                let Some(end) = rest.find("#}") else { break };
                at = open + 1 + end + 2;
                continue;
            }
            Some('%') => "%}",
            Some('{') => "}}",
            _ => {
                at = open + 1;
                continue;
            }
        };
        let start = open + 2;
        let (mut words, end) = words(text, start, close);
        if words.first().is_some_and(|w| (w.is("-") || w.is("+")) && w.bytes.start == start) {
            words.remove(0);
        }
        if end.is_some() && words.last().is_some_and(|w| (w.is("-") || w.is("+")) && Some(w.bytes.end) == end) {
            words.pop();
        }
        let content = start..end.unwrap_or(text.len());
        at = end.map_or(text.len(), |end| end + 2);
        let element = Element { tag: close == "%}", bytes: open..at, content, words };
        if let name @ ("raw" | "verbatim" | "comment") = element.name() {
            let Some(end) = end_of_block(text, at, name) else { break };
            at = end;
            continue;
        }
        out.push(element);
    }
    out
}

/// The parts of `words` between the commas outside brackets.
fn parts<'w, 'a>(words: &'w [Word<'a>]) -> Vec<&'w [Word<'a>]> {
    let mut depth = 0usize;
    let split = words.split(move |w| {
        if w.is("(") || w.is("[") || w.is("{") {
            depth += 1;
        } else if w.is(")") || w.is("]") || w.is("}") {
            depth = depth.saturating_sub(1);
        }
        depth == 0 && w.is(",")
    });
    split.collect()
}

/// Where the first word `sign` outside brackets is.
fn outside(words: &[Word], sign: &str) -> Option<usize> {
    let mut depth = 0usize;
    words.iter().position(|w| {
        if w.is("(") || w.is("[") || w.is("{") {
            depth += 1;
        } else if w.is(")") || w.is("]") || w.is("}") {
            depth = depth.saturating_sub(1);
        }
        depth == 0 && w.is(sign)
    })
}

/// The names in the list of targets `words`, in parentheses or not.
fn targets<'a>(words: &[Word<'a>]) -> Vec<&'a str> {
    let words = match words {
        [open, inner @ .., close] if open.is("(") && close.is(")") => inner,
        _ => words,
    };
    let single = |part: &&[Word<'a>]| part.len() == 1 && part[0].kind == Kind::Name;
    parts(words).into_iter().filter(single).map(|part| part[0].text).collect()
}

/// The names that `parts` give values to: `a=1, b=2`.
fn assigned<'a>(parts: &[&[Word<'a>]]) -> Vec<&'a str> {
    parts.iter().flat_map(|part| outside(part, "=").map(|eq| targets(&part[..eq])).unwrap_or_default()).collect()
}

/// A block that is open; `if` ones have no scope of their own.
#[derive(Default)]
struct Block<'a> {
    kind: &'a str,
    names: Vec<&'a str>,
    in_loop: bool,
}

/// The blocks open at `at`.
fn open_blocks<'a>(elements: &[Element<'a>], at: usize) -> Vec<Block<'a>> {
    let mut stack = vec![Block::default()];
    for tag in elements.iter().filter(|e| e.tag).take_while(|e| e.bytes.end <= at) {
        let words = tag.arguments();
        let mut open = |names, in_loop| stack.push(Block { kind: tag.name(), names, in_loop });
        match tag.name() {
            "if" => open(Vec::new(), false),
            "for" => open(targets(&words[..outside(words, "in").unwrap_or(words.len())]), true),
            "with" => open(assigned(&parts(words)), false),
            "macro" => {
                let mut names: Vec<&str> =
                    words.iter().take(1).filter(|w| w.kind == Kind::Name).map(|w| w.text).collect();
                let end = words.iter().rposition(|w| w.is(")")).unwrap_or(words.len());
                for part in parts(words.get(2..end).unwrap_or_default()) {
                    names.extend(targets(&part[..outside(part, "=").unwrap_or(part.len())]));
                }
                open(names, false);
            }
            "set" => {
                let eq = outside(words, "=");
                let names = targets(&words[..eq.unwrap_or(words.len())]);
                if let Some(scope) = stack.iter_mut().rev().find(|b| b.kind != "if") {
                    scope.names.extend(names);
                }
                if eq.is_none() {
                    stack.push(Block { kind: "set", ..Block::default() });
                }
            }
            "else" => {
                if let Some(top) = stack.last_mut().filter(|b| b.in_loop) {
                    // What was set in the loop is gone with its targets.
                    *top = Block { kind: "for", ..Block::default() };
                }
            }
            name => {
                let kind = name.strip_prefix("end").unwrap_or_default();
                if let Some(at) = stack.iter().rposition(|b| !kind.is_empty() && b.kind == kind) {
                    stack.truncate(at);
                }
            }
        }
    }
    stack
}

/// The first word of the expression around `at` in a tag, and the names given a value before it there.
fn expression<'a>(tag: &Element<'a>, at: usize) -> Option<(usize, Vec<&'a str>)> {
    let words = tag.arguments();
    let name = tag.words.first().filter(|w| w.bytes.end < at)?;
    let after = |sign: &str| {
        let eq = outside(words, sign).filter(|&i| words[i].bytes.end <= at)?;
        Some((eq + 2, Vec::new()))
    };
    match name.text {
        "if" | "elif" | "include" | "extends" => Some((1, Vec::new())),
        "for" => after("in"),
        "set" => after("="),
        "with" => {
            let parts = parts(words);
            let last = |part: &[Word]| part.last().is_none_or(|w| at <= w.bytes.end);
            let here = parts.iter().position(|part| last(part)).unwrap_or(parts.len() - 1);
            let before: usize = parts[..here].iter().map(|p| p.len() + 1).sum();
            let eq = outside(parts[here], "=").filter(|&i| parts[here][i].bytes.end <= at)?;
            Some((1 + before + eq + 1, assigned(&parts[..here])))
        }
        "call" if words.first().is_some_and(|w| w.is("(")) => {
            let close = words.iter().position(|w| w.is(")")).filter(|&i| words[i].bytes.end <= at)?;
            Some((close + 2, Vec::new()))
        }
        "call" => Some((1, Vec::new())),
        _ => None,
    }
}

/// What a template takes from others: `alias` for a whole one, or one of its macros.
struct Import<'a> {
    local: &'a str,
    template: &'a str,
    /// `None`: `local` is the template.
    name: Option<&'a str>,
    start: usize,
}

fn imports<'a>(elements: &[Element<'a>]) -> Vec<Import<'a>> {
    let mut out = Vec::new();
    for tag in elements {
        let [template, words @ ..] = tag.arguments() else { continue };
        let Some(keyword) = words.first().filter(|_| template.kind == Kind::Text) else { continue };
        let start = tag.bytes.start;
        match tag.name() {
            "import" if keyword.is("as") => {
                let alias = words.get(1).filter(|w| w.kind == Kind::Name);
                out.extend(alias.map(|a| Import { local: a.text, template: template.text, name: None, start }));
            }
            "from" if keyword.is("import") => {
                for part in parts(&words[1..]) {
                    let Some(name) = part.first().filter(|w| w.kind == Kind::Name) else { continue };
                    let alias = part.get(2).filter(|w| part[1].is("as") && w.kind == Kind::Name).unwrap_or(name);
                    out.push(Import { local: alias.text, template: template.text, name: Some(name.text), start });
                }
            }
            _ => {}
        }
    }
    out
}

/// What `local` is at `at`: the last import above, or the last one of all.
fn bound<'i, 'a>(imports: &'i [Import<'a>], local: &str, at: usize) -> Option<&'i Import<'a>> {
    let mut all = imports.iter().filter(|i| i.local == local);
    let above = imports.iter().rfind(|i| i.local == local && i.start <= at);
    above.or_else(|| all.next_back())
}

/// The macros of a template and the bytes of their names.
fn macros(text: &str) -> Vec<(&str, usize)> {
    let named = |e: &Element| e.name() == "macro" && e.arguments().get(1).is_some_and(|w| w.is("("));
    let all = elements(text);
    all.iter().filter(|e| named(e)).map(|e| &e.arguments()[0]).map(|w| (text_at(text, w), w.bytes.start)).collect()
}

fn text_at<'t>(text: &'t str, word: &Word) -> &'t str {
    &text[word.bytes.clone()]
}

fn macro_names(
    template: &str,
    path: &Path,
    project: &DjangoProject,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Vec<Completion> {
    let texts = project.template(template, path).into_iter().filter_map(|t| read(&t.place.path.0));
    let names: BTreeSet<String> =
        texts.flat_map(|t| macros(&t).iter().map(|m| m.0.to_owned()).collect::<Vec<_>>()).collect();
    let option = |label| Completion { label, kind: OptionKind::Filter, detail: template.to_owned() };
    names.into_iter().map(option).collect()
}

/// What completes at byte `at` of the template `text`.
pub fn complete(
    text: &str,
    path: &Path,
    at: usize,
    project: &DjangoProject,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Option<Completions> {
    let elements = elements(text);
    let i = elements.iter().position(|e| e.content.start <= at && at <= e.content.end)?;
    let element = &elements[i];
    let own = element.words.iter().position(|w| w.bytes.start < at && at <= w.bytes.end);
    if let Some(word) = own.map(|i| &element.words[i]).filter(|w| w.kind == Kind::Text) {
        // The name of a template.
        let from = word.bytes.start + 1;
        let first = element.words.get(1).is_some_and(|w| w.bytes == word.bytes);
        let tag = element.name();
        let named = matches!(tag, "extends" | "include") || first && matches!(tag, "import" | "from");
        if !named && let Some(name) = endpoint_at(text, at) {
            let names: BTreeSet<&str> = project.endpoints.iter().map(|e| e.name.as_str()).collect();
            let option = |name: &str| Completion { label: name.into(), kind: OptionKind::Name, detail: String::new() };
            return Some(Completions { from: name.start, options: names.into_iter().map(option).collect() });
        }
        if !named || at > from + word.text.len() {
            return None;
        }
        let names: BTreeSet<&str> = project.templates.iter().map(|t| t.name.as_str()).collect();
        let option = |name: &str| Completion { label: name.into(), kind: OptionKind::File, detail: String::new() };
        return Some(Completions { from, options: names.into_iter().map(option).collect() });
    }
    let typed = own.filter(|&i| element.words[i].kind == Kind::Name);
    let from = typed.map_or(at, |i| element.words[i].bytes.start);
    let before = &element.words[..element.words.iter().take_while(|w| w.bytes.end <= from).count()];
    let options = |options: Vec<Completion>| (!options.is_empty()).then_some(Completions { from, options });
    if element.name() == "from"
        && let [_, template, import, list @ ..] = before
        && template.kind == Kind::Text
        && import.is("import")
    {
        let free = list.last().is_none_or(|w| w.is(","));
        return options(if free { macro_names(template.text, path, project, read) } else { Vec::new() });
    }
    let plain = |kind| move |label: &str| Completion { label: label.to_owned(), kind, detail: String::new() };
    let statement = matches!(element.name(), "import" | "from");
    if let [rest @ .., object, dot] = before
        && dot.is(".")
    {
        if object.kind != Kind::Name || rest.last().is_some_and(|w| w.is(".")) || statement {
            return None;
        }
        if let Some(Import { template, name: None, .. }) = bound(&imports(&elements), object.text, at) {
            return options(macro_names(template, path, project, read));
        }
        let in_loop = object.text == "loop" && open_blocks(&elements, element.bytes.start).iter().any(|b| b.in_loop);
        return options(LOOP.iter().copied().filter(|_| in_loop).map(plain(OptionKind::Property)).collect());
    }
    if before.last().is_some_and(|w| w.is("|")) {
        return None;
    }
    let (first, mut names) = if element.tag { expression(element, at)? } else { (0, Vec::new()) };
    if before.len() < first {
        return None;
    }
    let blocks = open_blocks(&elements, element.bytes.start);
    names.extend(blocks.iter().flat_map(|b| b.names.iter().copied().chain(b.in_loop.then_some("loop"))));
    let imports = imports(&elements);
    names.extend(imports.iter().filter(|i| i.start < at).map(|i| i.local));
    let names: BTreeSet<&str> = names.into_iter().collect();
    options(names.into_iter().map(plain(OptionKind::Variable)).collect())
}

/// Where the macro or the template at byte `at` is, and the bytes of its name.
pub fn declaration(
    text: &str,
    path: &Path,
    at: usize,
    project: &DjangoProject,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Option<(Range<usize>, Vec<Place>)> {
    if let Some((name, bytes)) = references(text).into_iter().find(|(_, b)| b.start <= at && at <= b.end) {
        let found: Vec<Place> = project.template(name, path).into_iter().map(|t| t.place.clone()).collect();
        return (!found.is_empty()).then_some((bytes, found));
    }
    let elements = elements(text);
    let element = elements.iter().find(|e| e.content.start <= at && at <= e.content.end)?;
    let words = &element.words;
    let in_text = |w: &Word| w.kind == Kind::Text && w.bytes.start < at && at < w.bytes.end;
    if words.iter().any(in_text)
        && let Some(name) = endpoint_at(text, at)
    {
        let found = project.endpoints.iter().filter(|e| e.name == text[name.clone()]);
        let found: Vec<Place> = found.map(|e| e.place.clone()).collect();
        return (!found.is_empty()).then_some((name, found));
    }
    let i = words.iter().position(|w| w.kind == Kind::Name && w.bytes.start <= at && at <= w.bytes.end)?;
    let imports = imports(&elements);
    let sign = |i: Option<usize>| i.and_then(|i| words.get(i)).is_some_and(|w| w.is("."));
    let (word, template, name) = if element.name() == "from" {
        // A macro in the import itself.
        let template = words.get(1).filter(|w| i > 2 && w.kind == Kind::Text)?;
        (i, template.text, words[i].text)
    } else if element.name() == "import" {
        return None;
    } else {
        // On the template's alias too, the macro after it is meant.
        let macro_at = if sign(Some(i + 1)) && !sign(i.checked_sub(1)) { i + 2 } else { i };
        let name = words.get(macro_at).filter(|w| w.kind == Kind::Name)?;
        if sign(macro_at.checked_sub(1)) {
            let object = words.get(macro_at.checked_sub(2)?).filter(|_| !sign(macro_at.checked_sub(3)))?;
            let import = bound(&imports, object.text, at).filter(|import| import.name.is_none())?;
            (macro_at, import.template, name.text)
        } else {
            let import = bound(&imports, name.text, at)?;
            (macro_at, import.template, import.name?)
        }
    };
    let places = project.template(template, path).into_iter().flat_map(|t| {
        let text = read(&t.place.path.0).unwrap_or_default();
        let found = macros(&text).into_iter().filter(|(own, _)| *own == name);
        let place = |(_, at)| {
            let (line, col) = line_col(&text, at);
            Place { path: t.place.path.clone(), line, col }
        };
        found.map(place).collect::<Vec<_>>()
    });
    let places: Vec<Place> = places.collect();
    (!places.is_empty()).then_some((words[word].bytes.clone(), places))
}

fn is_template_name(name: &str) -> bool {
    !(name.is_empty() || name.starts_with(['/', '.']) || name.contains(['\\', '\0', ':', '\n']))
        && name.split('/').all(|part| !part.is_empty() && part != "..")
}

/// The template names written out in `extends`, `include`, `import` and `from` tags that have to be there.
fn references(text: &str) -> Vec<(&str, Range<usize>)> {
    let mut out = Vec::new();
    for tag in elements(text) {
        let words = tag.arguments();
        let known = matches!(tag.name(), "extends" | "include" | "import" | "from");
        if !known || words.windows(2).any(|w| w[0].is("ignore") && w[1].is("missing")) {
            continue;
        }
        let last = if tag.name() == "from" { 1 } else { words.len() };
        for (i, word) in words.iter().enumerate().take(last).filter(|(_, w)| w.kind == Kind::Text) {
            let before = i.checked_sub(1).map(|i| &words[i]);
            let starts = before.is_none_or(|w| ["[", "(", ",", "else"].iter().any(|s| w.is(s)));
            let ends = ["]", ")", ",", "if", "else", "ignore", "with", "without", "as", "import", "only", "recursive"];
            let closed = text[word.bytes.clone()].len() > word.text.len() + 1;
            if starts
                && closed
                && words.get(i + 1).is_none_or(|w| ends.iter().any(|s| w.is(s)))
                && is_template_name(word.text)
            {
                out.push((word.text, word.bytes.start + 1..word.bytes.end - 1));
            }
        }
    }
    out
}

/// The names of templates that are nowhere in the project or its packages.
pub fn problems(text: &str, path: &Path, project: &DjangoProject) -> Vec<TemplateProblem> {
    if project.templates.is_empty() || !project.packages_known {
        return Vec::new();
    }
    let missing = |name: &str| project.template(name, path).is_empty() && !project.other_templates.contains(name);
    references(text)
        .into_iter()
        .filter(|(name, _)| missing(name))
        .map(|(name, bytes)| TemplateProblem {
            producer: "jinja-missing-template",
            bytes,
            message: format!("Template '{name}' not found"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::django::Named;
    use std::path::PathBuf;

    const PAGE: &str = "/p/app/templates/shop/list.html";

    fn project(files: &[&str]) -> DjangoProject {
        let named = |path: &&str| Named {
            name: path.split_once("/templates/").unwrap().1.into(),
            place: Place { path: PathBuf::from(path).into(), line: 0, col: 0 },
        };
        let root = PathBuf::from("/p").into();
        DjangoProject { root, templates: files.iter().map(named).collect(), packages_known: true, ..Default::default() }
    }

    fn read(path: &Path) -> Option<String> {
        let text = match path.file_name()?.to_str()? {
            "macros.html" => "{# x #}\n{% macro badge(t) %}{% endmacro %}\n{%- macro card() %}{% endmacro %}",
            "forms.html" => {
                "{% macro textarea() %}{% endmacro %}{% raw %}{% macro no() %}{% endraw %}{% macro field(n) %}{% endmacro %}"
            }
            _ => return None,
        };
        Some(text.into())
    }

    fn labels(marked: &str) -> Vec<String> {
        let at = marked.find('¦').unwrap();
        let text = marked.replacen('¦', "", 1);
        let project = project(&["/p/templates/macros.html", "/p/templates/forms.html"]);
        let found = complete(&text, PAGE.as_ref(), at, &project, &read);
        found.map(|c| c.options.into_iter().map(|o| o.label).collect()).unwrap_or_default()
    }

    #[test]
    fn variables_complete_where_they_are_in_scope() {
        for (marked, expected) in [
            ("{% for item in items %}{{ ¦ }}{% endfor %}", "item loop"),
            ("{% for k, v in d.items() %}{{ ¦ }}{% endfor %}", "k loop v"),
            ("{% for (k, v) in d %}{{ ¦ }}{% endfor %}", "k loop v"),
            ("{% for x in xs %}{% else %}{% set z = 1 %}{{ ¦ }}{% endfor %}", "z"),
            ("{% set a, b = 1, 2 %}{{ ¦ }}", "a b"),
            ("{% set x = 1 %}{% set y = ¦ %}", "x"),
            ("{% set title %}{% set inner = 1 %}{% endset %}{{ ¦ }}", "title"),
            ("{% with a=1, b=2 %}{{ ¦ }}{% endwith %}", "a b"),
            ("{% with a=1, b=a¦ %}{% endwith %}", "a"),
            ("{% macro box(a, b=[1, 2]) %}{{ ¦ }}{% endmacro %}", "a b box"),
            ("{% set outer = 1 %}{% macro m() %}{% set local = 1 %}{% endmacro %}{{ ¦ }}", "outer"),
            ("{% if ok %}{% set y = 1 %}{% endif %}{{ y¦ }}", "y"),
            ("{% for a in xs %}{% if a %}{% elif a¦ %}{% endif %}{% endfor %}", "a loop"),
            ("{% set xs = 1 %}{% for item in xs¦ %}", "xs"),
            ("{% set x = 1 %}{% call(item) m(x¦) %}{% endcall %}", "x"),
            ("{% set x = 1 %}{% include x¦ %}", "x"),
            ("{%- for x in xs -%}{{ x¦ }}{%- endfor -%}", "loop x"),
            ("{%- set x = 1 -%}{{ -x¦ }}", "x"),
            ("{% for x in xs %}{% raw %}{{ x }}{% endraw %}{{ ¦ }}{% endfor %}", "loop x"),
            ("{% set x = 1 %}{{ x == ¦ }}", "x"),
            ("{% set x = 1 %}{{ a|join(x¦) }}", "x"),
            ("{% set x = 1 %}{{ a|x¦ }}", ""),
            ("{% set x = 1 %}{{ a.x¦ }}", ""),
            ("{% set x = 1 %}{{ 'x¦' }}", ""),
            ("{% set x = 1 %}{% s¦ %}", ""),
            ("{% set x = 1 %}{# x¦ #}", ""),
            ("{% set x = 1 %}{% raw %}{{ x¦ }}{% endraw %}", ""),
            ("{% set x = 1 %}{% set x¦ = 2 %}", ""),
            ("{% set x = 1 %}<p>x¦", ""),
            ("{{ loop.¦ }}", ""),
            ("{% include 'a¦' %}", "forms.html macros.html"),
            ("{% from 'forms.html' import 'a¦' %}", ""),
        ] {
            assert_eq!(labels(marked).join(" "), expected, "{marked}");
        }
        assert_eq!(labels("{% for x in xs %}{{ loop.fi¦ }}{% endfor %}").len(), 13);
    }

    #[test]
    fn imported_macros_complete_and_lead_to_their_definitions() {
        for (marked, expected) in [
            ("{% from \"forms.html\" import ¦ %}", "field textarea"),
            ("{% from \"forms.html\" import field as f, te¦ %}", "field textarea"),
            ("{% from \"forms.html\" import field ¦ %}", ""),
            ("{% import 'macros.html' as ui %}{{ ui.¦ }}", "badge card"),
            ("{% import 'macros.html' as ui %}{% set x = ui.ca¦ %}", "badge card"),
            ("{% import 'macros.html' as ui %}{{ other.¦ }}", ""),
            ("{% import 'none.html' as ui %}{{ ui.¦ }}", ""),
            ("{% import 'macros.html' as ui %}{{ '¦' }}", ""),
        ] {
            assert_eq!(labels(marked).join(" "), expected, "{marked}");
        }
        let project = project(&["/p/templates/macros.html", "/p/templates/forms.html"]);
        let goes = |marked: &str| {
            let at = marked.find('¦').unwrap();
            let text = marked.replacen('¦', "", 1);
            let (bytes, places) = declaration(&text, PAGE.as_ref(), at, &project, &read)?;
            let file = places[0].path.0.file_name()?.to_str()?.to_owned();
            Some((text[bytes].to_owned(), file, places[0].line, places[0].col))
        };
        let badge = Some(("badge".to_owned(), "macros.html".to_owned(), 1, 9));
        assert_eq!(goes("{% import 'macros.html' as ui %}{{ ui.ba¦dge() }}"), badge);
        assert_eq!(goes("{% import 'macros.html' as ui %}{% call u¦i.badge() %}"), badge);
        assert_eq!(goes("{% from 'macros.html' import badge as b %}{{ b¦() }}").map(|g| g.2), Some(1));
        assert_eq!(goes("{% from 'macros.html' import ba¦dge %}"), badge);
        assert_eq!(goes("{% include 'mac¦ros.html' %}").map(|g| (g.0, g.2)), Some(("macros.html".into(), 0)));
        assert_eq!(goes("{% import 'macros.html' as ui %}{{ ui.no¦ne() }}"), None);
        assert_eq!(goes("{% import 'macros.html' as ui %}{{ a.ui.ba¦dge() }}"), None);
        assert_eq!(goes("{% import 'macros.html' as ui %}{{ 'ui.ba¦dge' }}"), None);
    }

    #[test]
    fn the_endpoints_of_url_for_complete_and_lead_to_their_views() {
        let place = Place { path: std::path::PathBuf::from("/p/app.py").into(), line: 3, col: 4 };
        let endpoint = |name: &str| crate::django::Named { name: name.into(), place: place.clone() };
        let project =
            DjangoProject { endpoints: vec![endpoint("index"), endpoint("admin.edit")], ..Default::default() };
        let at = |marked: &str| (marked.replacen('¦', "", 1), marked.find('¦').unwrap());
        for marked in ["<a href=\"{{ url_for('ad¦min') }}\">", "{% set x = url_for(\"¦\") %}"] {
            let (text, at) = at(marked);
            let found = complete(&text, PAGE.as_ref(), at, &project, &read).unwrap();
            let labels: Vec<_> = found.options.iter().map(|o| o.label.as_str()).collect();
            assert_eq!(labels, ["admin.edit", "index"], "{marked}");
        }
        let (text, caret) = at("{{ url_for('admin.ed¦it', id=1) }}");
        let (name, places) = declaration(&text, PAGE.as_ref(), caret, &project, &read).unwrap();
        assert_eq!((&text[name], places), ("admin.edit", vec![place.clone()]));
        for marked in ["{{ other('in¦dex') }}", "{{ url_for('none¦') }}", "url_for('ind¦ex')"] {
            let (text, at) = at(marked);
            assert!(declaration(&text, PAGE.as_ref(), at, &project, &read).is_none(), "{marked}");
        }
    }

    #[test]
    fn templates_that_are_nowhere_are_reported() {
        let names = |text: &str| references(text).into_iter().map(|(name, _)| name.to_owned()).collect::<Vec<_>>();
        assert_eq!(
            names(
                "{% extends \"shop/base.html\" %}\n{%- include 'shop/item.html' -%}\n{% include [\"a.html\", 'b.html'] %}\n\
                 {% include narrow if small else \"c.html\" %}\n{% import \"macros.html\" as forms %}\n\
                 {% from 'forms.html' import field %}\n{% include \"d.html\" if kind == \"condition.html\" %}"
            ),
            ["shop/base.html", "shop/item.html", "a.html", "b.html", "c.html", "macros.html", "forms.html", "d.html"]
        );
        assert_eq!(
            names(
                "{% include template_var %}{% include \"dynamic/\" ~ name %}{% include prefix + \"end.html\" %}\
                 {% include [\"list.html\", \"also-\" + dynamic] %}{% include \"no.html\" ignore missing %}\
                 {% include [\"a.html\", \"b.html\"] ignore missing with context %}{# {% include \"comment.html\" %} #}\
                 {% raw %}{% include \"raw.html\" %}{% endraw %}{% include \"../secret.html\" %}{% include \"/abs.html\" %}\
                 {% include \"C:/secret.html\" %}{% include \"shop\\item.html\" %}{% include \"\" %}{{ \"extends.html\" }}\
                 {{ \"{% include 'expression.html' %}\" }}{% set page = \"set.html\" %}\
                 {% from \"base.html\" import \"from-import.html\" %}"
            ),
            ["list.html", "base.html"]
        );
        let page = "{% extends \"shop/base.html\" %}\n{% include \"shop/item.html\" %}";
        let found = |files: &[&str]| {
            let found = problems(page, PAGE.as_ref(), &project(files));
            found.into_iter().map(|p| page[p.bytes].to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(found(&["/p/app/templates/shop/base.html"]), ["shop/item.html"]);
        assert!(found(&["/p/app/templates/shop/base.html", "/p/templates/shop/item.html"]).is_empty());
        assert!(found(&[]).is_empty());
    }
}
