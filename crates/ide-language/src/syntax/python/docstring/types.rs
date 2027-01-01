//! Add type hints from the docstring: the parameter and return types a reStructuredText, Epytext, Google or NumPy
//! docstring declares become annotations of the signature.

use crate::syntax::python::intentions::{PythonIntention, around, documents, first_statement, slice};
use crate::syntax::rewrites::{Edit, all_children, child_of_kind, operands, rewrite};
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;
use tree_sitter::{Node, Tree};

#[derive(Default)]
struct Types {
    parameters: HashMap<String, String>,
    returns: Option<String>,
}

impl Types {
    fn parameter(&mut self, name: &str, text: &str) {
        if let Some(found) = type_expression(text).filter(|_| !self.parameters.contains_key(name)) {
            self.parameters.insert(name.to_owned(), found);
        }
    }

    fn result(&mut self, text: &str) {
        if self.returns.is_none() {
            self.returns = type_expression(text);
        }
    }
}

/// `text` when it reads as a type: `int | None`, `list[str]`, `(A, B) -> C` and `'A'` do, `the width of it` does not.
fn type_expression(text: &str) -> Option<String> {
    static OPTIONAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i),\s*optional\s*$").expect("a valid pattern"));
    let found = OPTIONAL.replace(text.trim(), "").trim().to_owned();
    if found.is_empty() || found.chars().count() > 200 {
        return None;
    }
    let mut open = Vec::new();
    // Two words in a row are prose.
    let mut word = false;
    let mut rest = found.as_str();
    while let Some(c) = rest.chars().next() {
        let mut taken = c.len_utf8();
        match c {
            _ if c.is_whitespace() => {}
            '\'' | '"' => {
                taken = rest[1..].find(c).filter(|len| *len > 0 && !word)? + 2;
                word = true;
            }
            _ if c.is_alphanumeric() || c == '_' => {
                if word {
                    return None;
                }
                taken = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
                word = true;
            }
            '(' | '[' => {
                open.push(if c == '(' { ')' } else { ']' });
                word = false;
            }
            ')' | ']' => {
                if open.pop() != Some(c) {
                    return None;
                }
                word = true;
            }
            '-' if rest.starts_with("->") => (taken, word) = (2, false),
            // Outside brackets these would split the signature or unpack.
            ',' | '*' if open.is_empty() => return None,
            ',' | '|' | '*' | '.' => word = false,
            _ => return None,
        }
        rest = &rest[taken..];
    }
    let loose = found.starts_with(['|', ',', '.'])
        || found.ends_with(['|', ',', '.'])
        || found.starts_with("->")
        || found.ends_with("->");
    (open.is_empty() && !loose).then_some(found)
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `:type name: T`, `:param T name:`, `:rtype: T` and the same with Epytext's `@`.
fn tagged(lines: &[&str], types: &mut Types) {
    static TYPE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[ \t]*[:@]type[ \t]+(\w+)[ \t]*:[ \t]*(.*)$").expect("a valid pattern"));
    static PARAMETER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[ \t]*(?::(?:parameter|param|argument|arg|keyword|key)|@param)[ \t]+([^:]+?)[ \t]*:")
            .expect("a valid pattern")
    });
    static RETURN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[ \t]*[:@]rtype[ \t]*:[ \t]*(.*)$").expect("a valid pattern"));
    for line in lines {
        if let Some(found) = TYPE.captures(line).filter(|f| is_name(&f[1])) {
            types.parameter(&found[1], &found[2]);
        } else if let Some(found) = PARAMETER.captures(line) {
            if let Some((kind, name)) = found[1].trim().rsplit_once(char::is_whitespace).filter(|(_, n)| is_name(n)) {
                types.parameter(name, kind);
            }
        } else if let Some(found) = RETURN.captures(line) {
            types.result(&found[1]);
        }
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// The name and type of `name (T): …`.
fn google_entry(text: &str) -> Option<(&str, &str)> {
    let open = text.find('(')?;
    let name = text[..open].trim_end_matches([' ', '\t']);
    let mut depth = 0;
    let close = text[open..].char_indices().find_map(|(i, c)| {
        depth += (c == '(') as i32 - (c == ')') as i32;
        (depth == 0).then_some(open + i)
    })?;
    let ends = text[close + 1..].trim_start_matches([' ', '\t']).starts_with(':');
    (is_name(name) && ends).then(|| (name, text[open + 1..close].trim()))
}

struct Section {
    returns: bool,
    indent: usize,
    entries: Option<usize>,
}

fn is_title(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || "_ \t".contains(c))
}

fn google(lines: &[&str], types: &mut Types) {
    const PARAMETERS: &[&str] =
        &["args", "arguments", "parameters", "params", "other parameters", "keyword args", "keyword arguments"];
    let mut section: Option<Section> = None;
    for (i, line) in lines.iter().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let at = indent(line);
        if let Some(title) = line.trim().strip_suffix(':').filter(|t| is_title(t)) {
            let title = title.trim().to_lowercase();
            let returns = matches!(title.as_str(), "returns" | "return");
            let filled = lines[i + 1..].iter().find(|l| !l.trim().is_empty()).is_some_and(|l| indent(l) > at);
            if filled && (returns || PARAMETERS.contains(&title.as_str())) {
                section = Some(Section { returns, indent: at, entries: None });
                continue;
            }
        }
        let Some(open) = &mut section else { continue };
        if at <= open.indent {
            section = None;
            continue;
        }
        if at != *open.entries.get_or_insert(at) {
            continue;
        }
        let entry = &line[at..];
        match (google_entry(entry), open.returns) {
            (Some((name, kind)), false) => types.parameter(name, kind),
            (None, false) => {}
            (Some((_, kind)), true) => types.result(kind),
            (None, true) => {
                if let Some(colon) = entry.find(':') {
                    types.result(&entry[..colon]);
                }
            }
        }
    }
}

fn numpy(lines: &[&str], types: &mut Types) {
    let mut section: Option<Section> = None;
    let mut underline = false;
    for (i, line) in lines.iter().enumerate() {
        if std::mem::take(&mut underline) || line.trim().is_empty() {
            continue;
        }
        let at = indent(line);
        let rule = lines.get(i + 1).map_or("", |l| l.trim_matches([' ', '\t']));
        if is_title(line.trim()) && rule.len() >= 3 && rule.chars().all(|c| c == '-') {
            // Not `Yields`: a generator returns an iterator of that type.
            section = match line.trim().to_lowercase().as_str() {
                "parameters" | "other parameters" => Some(Section { returns: false, indent: at, entries: None }),
                "returns" => Some(Section { returns: true, indent: at, entries: None }),
                _ => None,
            };
            underline = true;
            continue;
        }
        let Some(open) = &mut section else { continue };
        if at < open.indent {
            section = None;
            continue;
        }
        if at != *open.entries.get_or_insert(at) {
            continue;
        }
        let entry = line.trim_start();
        let named = entry.split_once(':').filter(|(name, _)| is_name(name.trim()));
        match (named, open.returns) {
            (Some((name, kind)), false) => types.parameter(name.trim(), kind),
            (None, false) => {}
            (named, true) => types.result(named.map_or(entry, |(_, kind)| kind)),
        }
    }
}

/// The text between the quotes of a string literal.
fn content(literal: &str) -> Option<&str> {
    let rest = literal.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let quote = ["\"\"\"", "'''", "\"", "'"].into_iter().find(|q| rest.starts_with(q))?;
    rest.strip_prefix(quote)?.strip_suffix(quote)
}

/// The edits that annotate `parameter`, unless it has a type.
fn annotate(parameter: Node, text: &str, types: &Types, edits: &mut Vec<Edit>) {
    let name = match parameter.kind() {
        "identifier" => parameter,
        "default_parameter" => match parameter.child_by_field_name("name") {
            Some(name) => name,
            None => return,
        },
        _ => return,
    };
    let Some(kind) = types.parameters.get(slice(text, name)) else { return };
    let end = name.end_byte();
    let (Some(sign), Some(value)) = (child_of_kind(parameter, "="), parameter.child_by_field_name("value")) else {
        edits.push((end..end, format!(": {kind}")));
        return;
    };
    // `x=1` becomes `x: int = 1`.
    let gap = if sign.start_byte() == end { " " } else { "" };
    edits.push((end..end, format!(": {kind}{gap}")));
    if sign.end_byte() == value.start_byte() {
        edits.push((value.start_byte()..value.start_byte(), " ".into()));
    }
}

pub(crate) fn from_docstring(tree: &Tree, text: &str, at: usize) -> Option<PythonIntention> {
    let function = around(tree, at, "function_definition")?;
    let name = function.child_by_field_name("name")?;
    if !(name.start_byte() <= at && at <= name.end_byte())
        || all_children(function).into_iter().any(|c| c.kind() != "block" && c.has_error())
    {
        return None;
    }
    let statement = first_statement(function.child_by_field_name("body")?).filter(|s| !s.has_error())?;
    let [string] = operands(statement)[..] else { return None };
    if string.kind() != "string" || !documents(string, text, true) {
        return None;
    }
    let lines: Vec<&str> = content(slice(text, string))?.lines().collect();
    let mut types = Types::default();
    tagged(&lines, &mut types);
    google(&lines, &mut types);
    numpy(&lines, &mut types);
    let parameters = function.child_by_field_name("parameters")?;
    let mut edits = Vec::new();
    for (i, parameter) in operands(parameters).into_iter().enumerate() {
        let receiver = parameter.child_by_field_name("name").unwrap_or(parameter);
        if i > 0 || !matches!(slice(text, receiver), "self" | "cls") {
            annotate(parameter, text, &types, &mut edits);
        }
    }
    if let Some(returns) = types.returns.filter(|_| function.child_by_field_name("return_type").is_none()) {
        edits.push((parameters.end_byte()..parameters.end_byte(), format!(" -> {returns}")));
    }
    (!edits.is_empty()).then(|| rewrite("Add type hints from the docstring", edits, at))
}
