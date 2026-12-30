//! PyCharm's Python intentions that rewrite a statement or a literal, after the web version's
//! `semantic/python/{negateComparison,yieldFrom,comprehension,tripleQuoted,typeComment,relativeImport,templateString,
//! copyString}.ts`.

use super::intentions::{Ask, Intention};
use super::python_annotations::type_comment;
use super::python_intentions::{PythonIntention, documents, each, indent_at, line_end, line_start, slice};
use super::python_rewrites::{comparison_at, has_comment, is_keyword, operand_text, starts_its_line};
use super::rewrites::{
    all_children, ancestors, child_of_kind, children, ends_in_word, is_blank, is_word, operands, rewrite, sides,
    starts_with_word,
};
use std::ops::Range;
use tree_sitter::{Node, Tree};

/// What the conversions have to know about a Python file besides its text.
#[derive(Clone, Debug, Default)]
pub struct PythonFile {
    /// The dotted name the file is imported by; `None` when it has none.
    pub module: Option<String>,
    /// It is an `__init__.py`, which stands for its package.
    pub is_package: bool,
    /// It is a stub, whose annotations are never evaluated.
    pub is_stub: bool,
    /// The lowest Python 3 minor version of the project; 0 when it is unknown.
    pub minor: u32,
    /// Template strings (Python 3.14) can be used.
    pub templates: bool,
}

pub(super) fn find(ask: &Ask, out: &mut Vec<Intention>) {
    let (Some(at), Some(tree), text) = (ask.caret(), ask.tree, ask.text) else { return };
    let (sides, file) = (sides(tree, at), &ask.style.python);
    let found = [
        negate_comparison(&sides, text, at),
        yield_from(tree, &sides, text, at),
        comprehension_to_loop(&sides, text, at, &ask.style.unit),
        single_quoted(&sides, text, at),
        type_comment(ask, tree, at),
        import_style(&sides, text, at, file),
        template_string(&sides, text, at, file),
    ];
    out.extend(found.into_iter().flatten().map(Into::into));
    if let Some(copied) = sides.iter().find_map(|side| copied_string(*side, text, at)) {
        out.push(Intention {
            title: "Copy string literal content to clipboard".into(),
            values: Vec::new(),
            edits: Vec::new(),
            select: at..at,
            also: None,
            copy: Some(copied),
        });
    }
}

// Negate comparison.

fn negated(operator: &str) -> Option<&'static str> {
    Some(match operator {
        "==" => "!=",
        "!=" | "<>" => "==",
        "<" => ">=",
        ">" => "<=",
        "<=" => ">",
        ">=" => "<",
        _ => return None,
    })
}

fn negate_comparison(sides: &[Node], text: &str, at: usize) -> Option<PythonIntention> {
    let node = comparison_at(sides)?;
    let sign = children(node)[1];
    let to = negated(sign.kind())?;
    let title = format!("Negate '{}' to '{to}'", sign.kind());
    let change = (sign.byte_range(), to.to_owned());
    let operand = ancestors(node).take_while(|n| *n == node || n.kind() == "parenthesized_expression").last()?;
    let before = &text[..node.start_byte()];
    let Some(not) = operand.parent().filter(|p| p.kind() == "not_operator") else {
        // `if(a)<b`
        let space = if ends_in_word(before) { " " } else { "" };
        return Some(rewrite(title, vec![(node.start_byte()..node.start_byte(), format!("{space}not ")), change], at));
    };
    if not.has_error() || not.parent().is_some_and(|p| p.is_error()) {
        return None;
    }
    // A line break would end the statement without the parentheses.
    let kept = if slice(text, operand).contains('\n') { operand } else { node };
    let keyword = not.start_byte() + "not".len();
    let gap = text[keyword..operand.start_byte()].len()
        - text[keyword..operand.start_byte()].trim_start_matches([' ', '\t']).len();
    // `{{` in an f-string is a brace.
    let braces = text[..not.start_byte()].ends_with('{') && slice(text, kept).starts_with('{');
    let removed = |to: usize| (not.start_byte()..to, if braces { " " } else { "" }.to_owned());
    if kept == operand {
        return Some(rewrite(title, vec![removed(keyword + gap), change], at));
    }
    // `not (a < b)if c else d`
    let joined = ends_in_word(slice(text, node)) && starts_with_word(&text[operand.end_byte()..]);
    let close = (node.end_byte()..operand.end_byte(), if joined { " " } else { "" }.to_owned());
    Some(rewrite(title, vec![removed(node.start_byte()), change, close], at))
}

// Transform explicit iterations with 'yield' into 'yield from' expressions.

fn yield_from(tree: &Tree, sides: &[Node], text: &str, at: usize) -> Option<PythonIntention> {
    let line = line_start(text, at);
    let first = line + indent_at(text, at).len();
    let on_line = tree.root_node().descendant_for_byte_range(first, (first + 1).min(text.len()));
    let mut loops: Vec<Node> = Vec::new();
    for node in sides.iter().copied().chain(on_line).flat_map(ancestors) {
        let around = node.kind() == "for_statement"
            && at <= node.end_byte()
            && (node.start_byte() <= at || is_blank(&text[at..node.start_byte()]));
        if around && !loops.contains(&node) {
            loops.push(node);
        }
    }
    loops.sort_by_key(|n| n.byte_range().len());
    let (node, source) = loops.into_iter().find_map(|n| Some((n, yielded_source(n, text)?)))?;
    let title = "Transform explicit iterations with 'yield' into 'yield from' expressions";
    Some(rewrite(title, vec![(node.byte_range(), format!("yield from {source}"))], at))
}

/// What the loop `node` iterates over, when all it does is to yield each item.
fn yielded_source(node: Node, text: &str) -> Option<String> {
    let function = ancestors(node).find(|n| n.kind() == "function_definition");
    if node.has_error()
        || ancestors(node).any(|n| n.is_error())
        || child_of_kind(node, "async").is_some()
        || function.is_some_and(|f| child_of_kind(f, "async").is_some())
        || node.child_by_field_name("alternative").is_some()
        || has_comment(node.parent()?, node.start_byte()..line_end(text, node.end_byte()))
    {
        return None;
    }
    let (left, right) = (node.child_by_field_name("left")?, node.child_by_field_name("right")?);
    let [statement] = operands(node.child_by_field_name("body")?)[..] else { return None };
    // `yield x; pass` keeps its semicolon outside of the statement.
    if !text[statement.end_byte()..line_end(text, statement.end_byte())].trim().is_empty() {
        return None;
    }
    let [expression] = operands(statement)[..] else { return None };
    let [item] = operands(expression)[..] else { return None };
    let simple = left.kind() == "identifier"
        && statement.kind() == "expression_statement"
        && expression.kind() == "yield"
        && child_of_kind(expression, "from").is_none()
        && item.kind() == "identifier"
        && slice(text, item) == slice(text, left);
    let source = slice(text, right);
    simple.then(|| if right.kind() == "expression_list" { format!("({source})") } else { source.to_owned() })
}

// Convert list comprehension to for loop.

fn comprehension_to_loop(sides: &[Node], text: &str, at: usize, unit: &str) -> Option<PythonIntention> {
    let is_list = |n: &Node| n.kind() == "list_comprehension" && n.start_byte() <= at && at <= n.end_byte();
    let list = sides
        .iter()
        .filter_map(|side| ancestors(*side).filter(is_list).last())
        .min_by_key(|n| (n.start_byte(), std::cmp::Reverse(n.end_byte())))?;
    let statement = list.parent().filter(|p| p.kind() == "assignment")?;
    let target = statement.child_by_field_name("left")?;
    if statement.child_by_field_name("right")? != list
        || statement.child_by_field_name("type").is_some()
        || statement.parent().is_none_or(|p| p.kind() != "expression_statement")
        || !matches!(target.kind(), "identifier" | "attribute" | "subscript")
        || statement.has_error()
        || has_comment(statement, statement.byte_range())
        // `items = [x for x in items]` reads the old list, which `items = []` would drop first.
        || reads(list, target, text)
        || !starts_its_line(text, statement)
    {
        return None;
    }
    let end = line_end(text, statement.end_byte());
    let trailing = text[statement.end_byte()..end].trim();
    if !trailing.is_empty() && !trailing.starts_with('#') {
        return None;
    }
    let operand = |from: Node, to: Node| operand_text(text, list, from.start_byte()..to.end_byte());
    let target = slice(text, target);
    let mut level = indent_at(text, statement.start_byte()).to_owned();
    let mut lines = vec![format!("{target} = []{}{trailing}", if trailing.is_empty() { "" } else { "  " })];
    let parts = operands(list);
    let (element, clauses) = parts.split_first()?;
    if element.kind() == "list_splat" {
        return None;
    }
    for clause in clauses {
        let header = match clause.kind() {
            "for_in_clause" if child_of_kind(*clause, "async").is_none() => {
                let sources: Vec<Node> = {
                    let mut cursor = clause.walk();
                    clause.children_by_field_name("right", &mut cursor).collect()
                };
                let left = clause.child_by_field_name("left")?;
                format!("for {} in {}:", operand(left, left), operand(*sources.first()?, *sources.last()?))
            }
            "if_clause" => {
                let condition = *operands(*clause).first()?;
                format!("if {}:", operand(condition, condition))
            }
            _ => return None,
        };
        lines.push(format!("{level}{header}"));
        level.push_str(unit);
    }
    lines.push(format!("{level}{target}.append({})", operand(*element, *element)));
    let start = statement.start_byte();
    let mut done = rewrite("Convert list comprehension to for loop", vec![(start..end, lines.join("\n"))], start);
    done.select = start..start;
    Some(done)
}

/// Whether the code in `node` reads `target`; the name of an attribute or argument is something else.
fn reads(node: Node, target: Node, text: &str) -> bool {
    let own = slice(text, target);
    let mut found = false;
    each(node, &mut |n| {
        let field = |name: &str| n.parent().and_then(|p| p.child_by_field_name(name)) == Some(n);
        let parent = n.parent().map(|p| p.kind());
        let named = (parent == Some("attribute") && field("attribute"))
            || (parent == Some("keyword_argument") && field("name"));
        found |= n.kind() == target.kind() && slice(text, n) == own && !named;
        !found
    });
    found
}

// Strings.

/// The prefix, quotes and content of a complete string literal.
struct Literal<'t> {
    node: Node<'t>,
    prefix: Range<usize>,
    /// One or three of the same quote.
    quotes: Range<usize>,
    content: Range<usize>,
}

impl<'t> Literal<'t> {
    fn read(node: Node<'t>, text: &str) -> Option<Self> {
        let parts = all_children(node);
        let (open, close) = (parts.first()?, parts.last()?);
        if node.kind() != "string"
            || node.has_error()
            || node.parent().is_some_and(|p| p.is_error())
            || open.kind() != "string_start"
            || close.kind() != "string_end"
            || close.is_missing()
        {
            return None;
        }
        let quote = open.start_byte() + slice(text, *open).find(['"', '\''])?;
        Some(Self {
            node,
            prefix: open.start_byte()..quote,
            quotes: quote..open.end_byte(),
            content: open.end_byte()..close.start_byte(),
        })
    }

    fn has(&self, text: &str, letter: char) -> bool {
        text[self.prefix.clone()].chars().any(|c| c.eq_ignore_ascii_case(&letter))
    }

    fn quote(&self, text: &str) -> char {
        if text[self.quotes.clone()].starts_with('"') { '"' } else { '\'' }
    }

    fn fields(&self) -> Vec<Node<'t>> {
        all_children(self.node).into_iter().filter(|n| n.kind() == "interpolation").collect()
    }

    /// The content between the replacement fields.
    fn literals(&self) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut from = self.content.start;
        for field in self.fields() {
            out.push(from..field.start_byte());
            from = field.end_byte();
        }
        out.push(from..self.content.end);
        out
    }
}

/// `text` of an f-string with `{{` and `}}` as the braces they stand for; `None` with one that stands alone.
fn single_braces(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if matches!(c, '{' | '}') && chars.next() != Some(c) {
            return None;
        }
        out.push(c);
    }
    Some(out)
}

/// The value of the string literals at the caret, with `?` for each replacement field.
fn copied_string(side: Node, text: &str, at: usize) -> Option<String> {
    let string = ancestors(side).find(|n| matches!(n.kind(), "string" | "concatenated_string"))?;
    let whole = string.parent().filter(|p| p.kind() == "concatenated_string").unwrap_or(string);
    if !(whole.start_byte() < at && at < whole.end_byte()) {
        return None;
    }
    if whole.kind() == "string" {
        return string_value(whole, text);
    }
    operands(whole).into_iter().map(|part| string_value(part, text)).collect()
}

fn string_value(node: Node, text: &str) -> Option<String> {
    let literal = Literal::read(node, text)?;
    if literal.has(text, 't') {
        return None;
    }
    let (raw, bytes, format) = (literal.has(text, 'r'), literal.has(text, 'b'), literal.has(text, 'f'));
    let values: Option<Vec<String>> = literal
        .literals()
        .into_iter()
        .map(|range| {
            let own = if format { single_braces(&text[range])? } else { text[range].to_owned() };
            Some(if raw { own } else { unescaped(&own, bytes) })
        })
        .collect();
    Some(values?.join("?"))
}

/// `text` with its escapes decoded; one Python does not know stays as it is.
fn unescaped(text: &str, bytes: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let Some(c) = rest.chars().next() else {
            out.push('\\');
            break;
        };
        let digits = |max: usize, radix: u32| {
            let code: String = rest[1..].chars().take(max).take_while(|c| c.is_digit(radix)).collect();
            (code.len() == max).then(|| u32::from_str_radix(&code, radix).ok()).flatten().and_then(char::from_u32)
        };
        let (value, taken) = match c {
            '\n' => (None, 1),
            '\\' | '\'' | '"' => (Some(c), 1),
            'a' => (Some('\x07'), 1),
            'b' => (Some('\x08'), 1),
            'f' => (Some('\x0c'), 1),
            'n' => (Some('\n'), 1),
            'r' => (Some('\r'), 1),
            't' => (Some('\t'), 1),
            'v' => (Some('\x0b'), 1),
            '0'..='7' => {
                let code: String = rest.chars().take(3).take_while(|c| c.is_digit(8)).collect();
                (u32::from_str_radix(&code, 8).ok().and_then(char::from_u32), code.len())
            }
            'x' | 'u' | 'U' => {
                let length = match c {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                match digits(length, 16).filter(|_| c == 'x' || !bytes) {
                    Some(value) => (Some(value), 1 + length),
                    None => {
                        out.push('\\');
                        (Some(c), 1)
                    }
                }
            }
            _ => {
                out.push('\\');
                (Some(c), c.len_utf8())
            }
        };
        out.extend(value);
        rest = &rest[taken..];
    }
    out + rest
}

// Convert triple-quoted string to single-quoted string.

/// The outermost string around `side`; one inside a replacement field stands for the f-string.
fn outermost_string(side: Node) -> Option<Node> {
    ancestors(side).filter(|n| n.kind() == "string").last()
}

fn single_quoted(sides: &[Node], text: &str, at: usize) -> Option<PythonIntention> {
    let (element, insert) = sides.iter().find_map(|side| {
        let string = outermost_string(*side)?;
        let element = string.parent().filter(|p| p.kind() == "concatenated_string").unwrap_or(string);
        Some((element, without_triple_quotes(element, text, at)?))
    })?;
    let title = "Convert triple-quoted string to single-quoted string";
    Some(rewrite(title, vec![(element.byte_range(), insert)], at))
}

fn without_triple_quotes(element: Node, text: &str, at: usize) -> Option<String> {
    let nodes = if element.kind() == "string" { vec![element] } else { all_children(element) };
    // Replacing them all would drop a comment between the parts.
    let nodes = nodes.into_iter().filter(|n| n.kind() != "line_continuation");
    let parts = nodes.map(|n| Literal::read(n, text)).collect::<Option<Vec<_>>>()?;
    let triple = |p: &Literal| p.quotes.len() == 3;
    let touched = |p: &Literal| triple(p) && p.node.start_byte() <= at && at <= p.node.end_byte();
    if documents(element, text, true) || parts.iter().any(|p| p.has(text, 't')) || !parts.iter().any(touched) {
        return None;
    }
    let mut lines = Vec::new();
    for part in &parts {
        lines.extend(if part.has(text, 'r') { raw_lines(part, text)? } else { plain_lines(part, text)? });
    }
    let whole = lines.join("\n");
    Some(if lines.len() > 1 && !in_brackets(element) { format!("({whole})") } else { whole })
}

/// Whether the brackets around `literal` let it go on over several lines, and are clearly its own.
fn in_brackets(literal: Node) -> bool {
    let Some(parent) = literal.parent() else { return false };
    match parent.kind() {
        "parenthesized_expression" | "tuple" => true,
        "argument_list" => operands(parent).first() == Some(&literal),
        _ => false,
    }
}

/// Whether `text` ends with a backslash that escapes what follows.
fn ends_escaping(text: &str) -> bool {
    (text.len() - text.trim_end_matches('\\').len()) % 2 == 1
}

/// `text` with a backslash before each `quote` that has none.
fn escape_quote(text: &str, quote: char) -> String {
    let mut out = String::with_capacity(text.len());
    let mut escaped = false;
    for c in text.chars() {
        if c == quote && !escaped {
            out.push('\\');
        }
        escaped = c == '\\' && !escaped;
        out.push(c);
    }
    out
}

/// The lines of `content`, and whether each of them had a line break after it.
fn content_lines(content: Range<usize>, text: &str) -> Vec<(Range<usize>, bool)> {
    let mut out = Vec::new();
    let mut from = content.start;
    while let Some(end) = text[from..content.end].find('\n') {
        out.push((from..from + end, true));
        from += end + 1;
    }
    if from < content.end || out.is_empty() {
        out.push((from..content.end, false));
    }
    out
}

fn plain_lines(part: &Literal, text: &str) -> Option<Vec<String>> {
    let (prefix, quote, fields) = (&text[part.prefix.clone()], part.quote(text), part.fields());
    // Fields stay as they are: a line break or this quote in one would end the new string.
    if fields.iter().any(|f| slice(text, *f).contains(['\n', quote])) {
        return None;
    }
    let own = |range: Range<usize>| {
        let own = &text[range];
        if part.quotes.len() == 3 { escape_quote(own, quote) } else { own.to_owned() }
    };
    let line = |(range, broken): (Range<usize>, bool)| {
        let inside: Vec<&Node> = fields.iter().filter(|f| range.contains(&f.start_byte())).collect();
        let last = inside.last().map_or(range.start, |f| f.end_byte());
        // A backslash joins this line and the next one.
        let continued = broken && ends_escaping(&text[last..range.end]);
        let mut body = String::new();
        let mut from = range.start;
        for field in inside {
            body += &own(from..field.start_byte());
            body += slice(text, *field);
            from = field.end_byte();
        }
        body += &own(from..range.end - usize::from(continued));
        let end = if broken && !continued { "\\n" } else { "" };
        format!("{prefix}{quote}{body}{end}{quote}")
    };
    Some(content_lines(part.content.clone(), text).into_iter().map(line).collect())
}

fn raw_lines(part: &Literal, text: &str) -> Option<Vec<String>> {
    if !part.fields().is_empty() {
        return None;
    }
    let (prefix, quote) = (&text[part.prefix.clone()], part.quote(text));
    let plain = prefix.replace(['r', 'R'], "");
    let lines = content_lines(part.content.clone(), text).into_iter().map(|(range, broken)| {
        let chunks = raw_chunks(&text[range], quote)?;
        let chunks = chunks.iter().map(|(chunk, quote)| format!("{prefix}{quote}{chunk}{quote}"));
        let line = chunks.collect::<Vec<_>>().join(" ");
        Some(if broken { format!("{line} {plain}{quote}\\n{quote}") } else { line })
    });
    lines.collect()
}

/// `line` split so that no part has the quote it is written with, which a raw string cannot escape.
fn raw_chunks(line: &str, quote: char) -> Option<Vec<(&str, char)>> {
    // A backslash would escape the closing quote.
    if ends_escaping(line) {
        return None;
    }
    let mut chunks = Vec::new();
    let (mut start, mut held, mut escaped) = (0, None, false);
    for (i, c) in line.char_indices() {
        if matches!(c, '\'' | '"') && !escaped {
            // The other kind of quote starts a new part, written with this one's opposite.
            if held.is_some_and(|h| h != c) {
                chunks.push((&line[start..i], c));
                start = i;
            }
            held = Some(c);
        }
        escaped = c == '\\' && !escaped;
    }
    let last = match held {
        Some('"') => '\'',
        Some(_) => '"',
        None => quote,
    };
    chunks.push((&line[start..], last));
    (!chunks.iter().any(|(chunk, _)| ends_escaping(chunk))).then_some(chunks)
}

// Convert f-string to t-string, and back.

fn template_string(sides: &[Node], text: &str, at: usize, file: &PythonFile) -> Option<PythonIntention> {
    if !file.templates || sides.iter().any(|side| side.kind() == "comment" && at <= side.end_byte()) {
        return None;
    }
    let string = sides.iter().find_map(|side| outermost_string(*side))?;
    let literal = Literal::read(string, text)?;
    let prefix = &text[literal.prefix.clone()];
    let before = &text[..string.start_byte()];
    if !(string.start_byte() <= at && at <= string.end_byte())
        || ends_in_word(before)
        || before.ends_with('.')
        || string.parent().is_some_and(|p| p.kind() == "concatenated_string")
        || documents(string, text, false)
        || literal.literals().into_iter().any(|own| single_braces(&text[own]).is_none())
    {
        return None;
    }
    let (from, to, title) = match prefix.to_ascii_lowercase().as_str() {
        "f" | "fr" | "rf" => ('f', 't', "Convert f-string to t-string"),
        "t" | "tr" | "rt" => ('t', 'f', "Convert t-string to f-string"),
        _ => return None,
    };
    // An f-string in a field of a template would lose what sets it apart from the outer one.
    let mut nested = false;
    if from == 't' {
        each(string, &mut |n| {
            nested |= n != string && Literal::read(n, text).is_some_and(|l| l.has(text, 'f'));
            !nested
        });
    }
    if nested {
        return None;
    }
    let flipped: String = prefix
        .chars()
        .map(|c| match c {
            c if c == from => to,
            c if c == from.to_ascii_uppercase() => to.to_ascii_uppercase(),
            c => c,
        })
        .collect();
    let mut done = rewrite(title, vec![(literal.prefix.clone(), flipped)], at);
    done.select = at..at;
    Some(done)
}

// Convert relative import to absolute, and back.

fn import_style(sides: &[Node], text: &str, at: usize, file: &PythonFile) -> Option<PythonIntention> {
    if sides.iter().any(|side| side.kind() == "comment" && at <= side.end_byte()) {
        return None;
    }
    let is_import = |n: &Node| n.kind() == "import_from_statement";
    let statement = sides.iter().find_map(|side| ancestors(*side).find(is_import))?;
    let path = statement.child_by_field_name("module_name").filter(|_| !statement.has_error())?;
    let name = |part: &str| {
        !part.is_empty()
            && part.chars().all(is_word)
            && !part.starts_with(|c: char| c.is_ascii_digit())
            && !is_keyword(part)
    };
    let own: Vec<&str> = file.module.as_deref()?.split('.').collect();
    let written = slice(text, path);
    let after = written.trim_start_matches('.');
    let dots = written.len() - after.len();
    let parts: Vec<&str> = if after.is_empty() { Vec::new() } else { after.split('.').collect() };
    if !own.iter().chain(&parts).all(|part| name(part)) {
        return None;
    }
    let (title, insert) = if dots > 0 {
        // The last part of a module's name is its own; a package's `__init__.py` is the package.
        let base = own.len() - usize::from(!file.is_package);
        let keep = (base + 1).checked_sub(dots).filter(|keep| *keep > 0)?;
        ("Convert relative import to absolute", [&own[..keep], &parts[..]].concat().join("."))
    } else {
        let common = own.iter().zip(&parts).take_while(|(a, b)| a == b).count();
        let up = own.len() - common + usize::from(file.is_package);
        if common == 0 || up == 0 {
            return None;
        }
        ("Convert absolute import to relative", ".".repeat(up) + &parts[common..].join("."))
    };
    Some(rewrite(title, vec![(path.byte_range(), insert)], at))
}
