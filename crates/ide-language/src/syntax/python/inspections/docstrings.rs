//! Docstrings that do not name the parameters of their function, and docstrings in other quotes than `"""`.

use super::{Found, PythonFix, Source};
use crate::syntax::python::intentions::documents;
use crate::syntax::rewrites::{Edit, all_children, children, operands};
use regex::Regex;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::Node;

struct Literal<'a> {
    prefix: &'a str,
    quote: &'a str,
    body: &'a str,
}

fn literal(text: &str) -> Option<Literal<'_>> {
    let start = text.find(['"', '\''])?;
    let (prefix, rest) = text.split_at(start);
    let quote = if rest.starts_with("\"\"\"") || rest.starts_with("'''") { &rest[..3] } else { &rest[..1] };
    let body = rest[quote.len()..].strip_suffix(quote)?;
    Some(Literal { prefix, quote, body })
}

/// `body` between `"""`; `None` where that would change the value.
fn triple_quoted(body: &str, raw: bool) -> Option<String> {
    let backslashes = body.len() - body.trim_end_matches('\\').len();
    if backslashes % 2 == 1 || raw && (body.contains("\"\"\"") || body.ends_with('"')) {
        return None;
    }
    if raw {
        return Some(body.to_owned());
    }
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    let mut open_quote = false;
    while let Some(c) = rest.chars().next() {
        let quotes = rest.len() - rest.trim_start_matches('"').len();
        open_quote = (1..3).contains(&quotes);
        let taken = if quotes > 0 {
            out.push_str(&if quotes >= 3 { "\\\"".repeat(quotes) } else { "\"".repeat(quotes) });
            quotes
        } else if c == '\\' {
            let taken = 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
            out.push_str(&rest[..taken]);
            taken
        } else {
            out.push(c);
            c.len_utf8()
        };
        rest = &rest[taken..];
    }
    if open_quote {
        // It would merge with the closing quotes.
        out.pop();
        out.push_str("\\\"");
    }
    Some(out)
}

pub(super) fn quotes(source: &Source, out: &mut Vec<Found>) {
    source.each(|node| {
        let joined = node.kind() == "concatenated_string";
        if !joined && node.kind() != "string"
            || node.parent().is_some_and(|p| p.kind() == "concatenated_string")
            || node.has_error()
            || !documents(node, source.text, true)
        {
            return;
        }
        let nodes = if joined { all_children(node) } else { vec![node] };
        let parts: Option<Vec<Literal>> = nodes.iter().map(|n| literal(source.of(*n))).collect();
        let Some(parts) = parts.filter(|_| nodes.iter().all(|n| n.kind() == "string")) else { return };
        let Literal { prefix, quote, .. } = parts[0];
        let body: String = parts.iter().map(|p| p.body).collect();
        if quote == "\"\"\"" || body.is_empty() || parts.iter().any(|p| p.prefix != prefix || p.quote != quote) {
            return;
        }
        let fixed = triple_quoted(&body, prefix.contains(['r', 'R']));
        let open = node.start_byte() + prefix.len();
        for span in [open..open + quote.len(), node.end_byte() - quote.len()..node.end_byte()] {
            let found = Found::new(span, "Triple double-quoted strings should be used for docstrings.");
            out.push(match &fixed {
                Some(body) => found.fix(
                    "Convert docstring to the triple double-quoted string form",
                    vec![(node.byte_range(), format!("{prefix}\"\"\"{body}\"\"\""))],
                ),
                None => found,
            });
        }
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Rest,
    Epytext,
    Google,
    Numpy,
}

/// The entry of one parameter in a docstring.
struct Entry {
    format: Format,
    name: Range<usize>,
    /// Its lines with their breaks, continuation lines included.
    lines: Range<usize>,
    /// The end of its last line, before the break.
    end: usize,
    indent: String,
    /// Documents a keyword argument, which `**kwargs` may take without naming it.
    keyword: bool,
}

/// A line of the docstring: its text without the break, where it starts and where the next one does.
struct Line<'a> {
    text: &'a str,
    start: usize,
    next: usize,
}

impl Line<'_> {
    fn end(&self) -> usize {
        self.start + self.text.len()
    }

    fn indent(&self) -> usize {
        self.text.len() - self.text.trim_start_matches([' ', '\t']).len()
    }

    fn entry(&self, format: Format, name: Range<usize>, keyword: bool) -> Entry {
        Entry {
            format,
            name: self.start + name.start..self.start + name.end,
            lines: self.start..self.next,
            end: self.end(),
            indent: self.text[..self.indent()].to_owned(),
            keyword,
        }
    }
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn tagged(lines: &[Line], out: &mut Vec<Entry>) {
    static REST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^[ \t]*:(param|parameter|arg|argument|key|keyword)[ \t]+(?:[^:]*[^:\w])?([A-Za-z_][A-Za-z0-9_]*)[ \t]*:",
        )
        .expect("a valid pattern")
    });
    static EPYTEXT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[ \t]*@(param)[ \t]+([A-Za-z_][A-Za-z0-9_]*)[ \t]*:").expect("a valid pattern"));
    for (format, pattern) in [(Format::Rest, &REST), (Format::Epytext, &EPYTEXT)] {
        for line in lines {
            if let Some(found) = pattern.captures(line.text) {
                out.push(line.entry(
                    format,
                    found.get(2).expect("both patterns have two groups").range(),
                    found[1].starts_with("key"),
                ));
            }
        }
    }
}

const GOOGLE_KEYWORDS: &[&str] = &["keyword args", "keyword arguments"];
const GOOGLE_PARAMETERS: &[&str] = &["args", "arguments", "parameters", "params", "other parameters"];
const GOOGLE_SECTIONS: &[&str] = &[
    "returns",
    "yields",
    "receives",
    "raises",
    "exceptions",
    "warns",
    "warnings",
    "examples",
    "example",
    "notes",
    "note",
    "see also",
];
const NUMPY_PARAMETERS: &[&str] = &["parameters", "other parameters"];
const NUMPY_SECTIONS: &[&str] =
    &["attributes", "returns", "yields", "receives", "raises", "warns", "notes", "see also", "examples", "warnings"];

fn is_title(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c.is_whitespace())
}

/// The name an entry line of a section starts with. NumPy's may be a bare name.
fn entry_name(line: &str, format: Format) -> Option<&str> {
    let line = line.trim_start_matches([' ', '\t']);
    let Some((head, rest)) = line.split_once(':') else {
        return Some(line.trim_end()).filter(|n| format == Format::Numpy && is_name(n));
    };
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let head = if format == Format::Google { head.split('(').next().unwrap_or(head) } else { head };
    Some(head.trim()).filter(|n| is_name(n))
}

struct Section {
    indent: usize,
    entries: Option<usize>,
    /// The entry continuation lines belong to.
    last: Option<usize>,
    keyword: bool,
}

/// The entries of the parameter sections, and whether a line in the place of one could not be read.
fn sections(lines: &[Line], format: Format, out: &mut Vec<Entry>) -> bool {
    let mut unread = false;
    let mut section: Option<Section> = None;
    let mut i = 0;
    while i < lines.len() {
        let line = &lines[i];
        i += 1;
        let (text, indent) = (line.text.trim(), line.indent());
        let title = match format {
            Format::Google => text.strip_suffix(':').filter(|t| is_title(t) && !t.ends_with(char::is_whitespace)),
            _ => Some(text).filter(|t| is_title(t)),
        };
        if let Some(title) = title.map(str::to_lowercase) {
            let title = title.as_str();
            let (parameters, known) = match format {
                Format::Google => {
                    let parameters = GOOGLE_PARAMETERS.contains(&title) || GOOGLE_KEYWORDS.contains(&title);
                    let filled = lines[i..].iter().find(|l| !l.text.trim().is_empty());
                    let filled = filled.is_some_and(|l| l.indent() > indent);
                    (parameters, filled && (parameters || GOOGLE_SECTIONS.contains(&title)))
                }
                _ => {
                    let parameters = NUMPY_PARAMETERS.contains(&title);
                    let underline = lines.get(i).map_or("", |l| l.text.trim_matches([' ', '\t']));
                    let underlined = underline.len() >= 3 && underline.chars().all(|c| c == '-');
                    (parameters, underlined && (parameters || NUMPY_SECTIONS.contains(&title)))
                }
            };
            if known {
                let keyword = GOOGLE_KEYWORDS.contains(&title);
                section = parameters.then_some(Section { indent, entries: None, last: None, keyword });
                i += (format == Format::Numpy) as usize;
                continue;
            }
        }
        let Some(open) = section.as_mut().filter(|_| !text.is_empty()) else { continue };
        if indent < open.indent || format == Format::Google && indent == open.indent {
            section = None;
            continue;
        }
        let at = *open.entries.get_or_insert(indent);
        if indent == at {
            open.last = match entry_name(line.text, format) {
                Some(name) => {
                    out.push(line.entry(format, indent..indent + name.len(), open.keyword));
                    Some(out.len() - 1)
                }
                None => {
                    // Entries of `*args` and `**kwargs` are not checked.
                    unread |= !text.starts_with('*') && !text.starts_with("\\*");
                    None
                }
            };
        } else if indent > at
            && let Some(last) = open.last
        {
            (out[last].lines.end, out[last].end) = (line.next, line.end());
        }
    }
    unread
}

/// The name of a parameter and the stars before it.
fn parameter(node: Node) -> Option<(Node, usize)> {
    match node.kind() {
        "identifier" => Some((node, 0)),
        "typed_parameter" | "list_splat_pattern" | "dictionary_splat_pattern" => {
            let (name, stars) = parameter(node.named_child(0)?)?;
            let own = match node.kind() {
                "list_splat_pattern" => 1,
                "dictionary_splat_pattern" => 2,
                _ => 0,
            };
            Some((name, stars + own))
        }
        "default_parameter" | "typed_default_parameter" => Some((node.child_by_field_name("name")?, 0)),
        _ => None,
    }
}

/// The docstring of `function`, a single literal.
fn docstring<'a>(source: &Source<'a>, function: Node<'a>) -> Option<(Node<'a>, Literal<'a>)> {
    let body = function.child_by_field_name("body")?;
    let statement = children(body).into_iter().next().filter(|s| !s.has_error())?;
    let string = operands(statement).into_iter().next().filter(|n| n.kind() == "string")?;
    if !documents(string, source.text, true) {
        return None;
    }
    Some((string, literal(source.of(string))?))
}

pub(super) fn parameters(source: &Source, out: &mut Vec<Found>) {
    source.each(|function| {
        if function.kind() != "function_definition"
            || all_children(function).into_iter().any(|c| c.kind() != "block" && c.has_error())
        {
            return;
        }
        let Some((string, Literal { prefix, quote, body })) = docstring(source, function) else { return };
        let Some(list) = function.child_by_field_name("parameters") else { return };
        let mut at = string.start_byte() + prefix.len() + quote.len();
        let lines: Vec<Line> = body
            .split('\n')
            .map(|raw| {
                let start = at;
                at += raw.len() + 1;
                Line {
                    text: raw.strip_suffix('\r').unwrap_or(raw),
                    start,
                    next: at.min(string.end_byte() - quote.len()),
                }
            })
            .collect();
        let mut entries = Vec::new();
        tagged(&lines, &mut entries);
        let unread = sections(&lines, Format::Google, &mut entries) | sections(&lines, Format::Numpy, &mut entries);
        if entries.is_empty() {
            return;
        }
        entries.sort_by_key(|e| e.name.start);
        let name_of = |e: &Entry| &source.text[e.name.clone()];
        let declared: Vec<(&str, Node, usize)> = operands(list)
            .into_iter()
            .filter_map(parameter)
            .map(|(name, stars)| (source.of(name), name, stars))
            .collect();
        let takes_keywords = declared.iter().any(|(.., stars)| *stars == 2);
        let documented: HashSet<&str> = entries.iter().map(name_of).collect();
        let formats = [Format::Rest, Format::Epytext, Format::Google, Format::Numpy];
        let format = formats.into_iter().find(|f| entries.iter().any(|e| e.format == *f));
        let last = entries.iter().rfind(|e| Some(e.format) == format);
        let line_of = |entry: &Entry, name: &str| {
            let tag = match entry.format {
                Format::Rest => format!(":param {name}:"),
                Format::Epytext => format!("@param {name}:"),
                Format::Google => format!("{name}:"),
                Format::Numpy => name.to_owned(),
            };
            format!("{}{tag}", entry.indent)
        };
        let from = out.len();
        let (mut missing, mut removed): (Vec<&str>, Vec<&Entry>) = (Vec::new(), Vec::new());
        for (i, (name, node, stars)) in declared.iter().enumerate() {
            let receiver = i == 0 && matches!(*name, "self" | "cls");
            if *stars > 0 || receiver || unread || documented.contains(name) {
                continue;
            }
            let found = Found::new(node.byte_range(), format!("Missing parameter '{name}' in docstring"));
            // A new line does not go into a string in single quotes.
            out.push(match last.filter(|_| quote.len() == 3) {
                Some(last) => {
                    missing.push(name);
                    let line = format!("{}{}", source.line_break(), line_of(last, name));
                    found.fix(format!("Add docstring parameter '{name}'"), vec![(last.end..last.end, line)])
                }
                None => found,
            });
        }
        for entry in &entries {
            let name = name_of(entry);
            if declared.iter().any(|(own, ..)| *own == name) || entry.keyword && takes_keywords {
                continue;
            }
            let found = Found::new(entry.name.clone(), format!("Unexpected parameter '{name}' in docstring"));
            // One of several entries with this name would be a guess.
            out.push(if entries.iter().filter(|e| name_of(e) == name).count() == 1 {
                removed.push(entry);
                let gone = vec![(entry.lines.clone(), String::new())];
                found.fix(format!("Remove docstring parameter '{name}'"), gone)
            } else {
                found
            });
        }
        if missing.len() + removed.len() < 2 {
            return;
        }
        let is_removed = |entry: &Entry| removed.iter().any(|r| r.name == entry.name);
        let mut edits: Vec<Edit> = removed.iter().map(|e| (e.lines.clone(), String::new())).collect();
        if let Some(last) = last.filter(|_| !missing.is_empty()) {
            let br = source.line_break();
            let kept = entries.iter().rfind(|e| e.format == last.format && !is_removed(e));
            let lines = |entry: &Entry| missing.iter().map(|name| line_of(entry, name)).collect::<Vec<_>>().join(br);
            match (kept, edits.iter_mut().find(|(range, _)| *range == last.lines)) {
                (Some(kept), _) => edits.push((kept.end..kept.end, format!("{br}{}", lines(kept)))),
                // None is left to follow: the new ones take the place of the last.
                (None, Some((range, insert))) => {
                    *insert = format!("{}{}", lines(last), if range.end > last.end { br } else { "" });
                }
                (None, None) => {}
            }
        }
        edits.sort_by_key(|(range, _)| (range.start, range.end));
        // Entries read in two formats overlap.
        let mut end = 0;
        edits.retain(|(range, _)| {
            let apart = range.start >= end;
            end = end.max(range.end);
            apart
        });
        for found in out[from..].iter_mut().filter(|f| f.fix.is_some()) {
            found.all = Some(PythonFix { title: "Fix docstring".into(), edits: edits.clone() });
        }
    });
}
