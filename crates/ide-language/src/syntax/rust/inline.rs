//! The brackets rust-analyzer leaves out when it inlines a function: it puts `x + 1` for `next(x)` into `next(x) * 3`
//! as `x + 1 * 3`, which compiles and means something else. Its edit for all callers is a diff of the whole file whose
//! pieces do not follow the calls, so the calls are found in the old text and what replaced them in the new one.

use crate::syntax::lines::{LineIndex, byte_at};
use crate::syntax::rewrites::{all_children, ancestors};
use crate::{LanguageId, Syntax};
use ide_core::{Pos, TextEdit};
use std::collections::HashSet;
use std::ops::Range;
use tree_sitter::{Node, Tree};

/// Calls of one name in a file, with nested ones, beyond which the file is not compared.
const MAX_CALLS: usize = 2000;
/// How many steps finding what replaced each call may take.
const MAX_STEPS: usize = 50_000;
/// Macros in macros whose arguments are read as expressions.
const MACRO_DEPTH: usize = 4;

/// The function whose calls are inlined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RustInlined {
    pub name: String,
    /// The body when it is a single expression.
    body: Option<Vec<Piece>>,
}

/// A token of the body, or a parameter in it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Parameter(usize),
}

impl RustInlined {
    /// A function known by its name only.
    pub fn named(name: &str) -> Self {
        Self { name: name.to_owned(), body: None }
    }
}

/// What the edit for all callers replaces, in the old text.
struct Site {
    range: Range<usize>,
    kind: Kind,
}

enum Kind {
    /// The receiver first, for a method call; `None` in a macro whose arguments are no expressions.
    Call { arguments: Vec<String>, place: Option<Place> },
    /// The function itself or an import of it, which may go.
    Declaration,
}

/// What the code around a call asks of an expression in its place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Place {
    around: Around,
    /// The expression starts the operator's expression: a block there may end a statement.
    first: bool,
    /// Right after an operator it could run into (`a &` and `&b`).
    touches: bool,
    /// In the head of an `if`, `while`, `match` or `for`, where `Name {` starts the body.
    head: bool,
    /// Before the `else` of a `let`.
    before_else: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Around {
    /// An argument, a statement, a value: anything fits.
    #[default]
    Free,
    /// `.name`, `?`, `.await`
    Postfix,
    /// The function of a call, where `a.b` would be a method.
    Callee,
    /// An operator that binds its operand at least this tightly.
    Operand(u8),
}

const RANGE: u8 = 2;
const AND: u8 = 4;
const COMPARISON: u8 = 5;
const CAST: u8 = 12;
const PREFIX: u8 = 13;
const PRIMARY: u8 = 14;

fn operator(text: &str) -> Option<u8> {
    Some(match text {
        "||" => 3,
        "&&" => AND,
        "==" | "!=" | "<" | ">" | "<=" | ">=" => COMPARISON,
        "|" => 6,
        "^" => 7,
        "&" => 8,
        "<<" | ">>" => 9,
        "+" | "-" => 10,
        "*" | "/" | "%" => 11,
        _ => return None,
    })
}

fn binds(node: Node, text: &str) -> u8 {
    match node.kind() {
        "binary_expression" => {
            node.child_by_field_name("operator").and_then(|o| operator(&text[o.byte_range()])).unwrap_or(0)
        }
        "range_expression" => RANGE,
        "type_cast_expression" => CAST,
        "unary_expression" | "reference_expression" => PREFIX,
        "assignment_expression" | "compound_assignment_expr" => 1,
        "closure_expression"
        | "return_expression"
        | "break_expression"
        | "continue_expression"
        | "yield_expression" => 0,
        _ => PRIMARY,
    }
}

/// An expression that ends with its block, which ends a statement too.
fn block_like(node: Node) -> bool {
    matches!(
        node.kind(),
        "block"
            | "if_expression"
            | "match_expression"
            | "loop_expression"
            | "while_expression"
            | "for_expression"
            | "unsafe_block"
            | "async_block"
            | "const_block"
            | "gen_block"
            | "try_block"
    )
}

/// Ends with a part that takes in what follows: `x as T` before `<`, a closure, `return`.
fn open_ended(node: Node) -> bool {
    matches!(
        node.kind(),
        "type_cast_expression"
            | "closure_expression"
            | "return_expression"
            | "break_expression"
            | "yield_expression"
            | "range_expression"
    ) || matches!(
        node.kind(),
        "binary_expression"
            | "unary_expression"
            | "reference_expression"
            | "assignment_expression"
            | "compound_assignment_expr"
    ) && parts(node).last().is_some_and(|last| open_ended(*last))
}

/// `Name { … }` outside brackets of its own.
fn bare_struct(node: Node) -> bool {
    match node.kind() {
        "struct_expression" => true,
        "parenthesized_expression" | "tuple_expression" | "array_expression" | "arguments" | "token_tree" => false,
        _ if block_like(node) => false,
        _ => parts(node).into_iter().any(bare_struct),
    }
}

fn place(call: Node, text: &str) -> Place {
    let mut place = Place::default();
    let Some(parent) = call.parent() else { return place };
    place.first = parent.start_byte() == call.start_byte();
    let operand = Around::Operand;
    place.around = match parent.kind() {
        "field_expression" | "try_expression" | "await_expression" => Around::Postfix,
        "call_expression" => Around::Callee,
        "unary_expression" | "reference_expression" => operand(PRIMARY),
        "type_cast_expression" => operand(CAST),
        "range_expression" => operand(RANGE + 1),
        "let_chain" | "let_condition" => operand(AND + 1),
        "index_expression" if place.first => operand(PRIMARY),
        "binary_expression" => {
            match parent.child_by_field_name("operator").and_then(|o| operator(&text[o.byte_range()])) {
                Some(level) if place.first && level != COMPARISON => operand(level),
                Some(level) => operand(level + 1),
                None => operand(PRIMARY),
            }
        }
        "assignment_expression" | "compound_assignment_expr" if place.first => operand(PRIMARY),
        "assignment_expression"
        | "compound_assignment_expr"
        | "index_expression"
        | "arguments"
        | "parenthesized_expression"
        | "tuple_expression"
        | "array_expression"
        | "block"
        | "expression_statement"
        | "return_expression"
        | "break_expression"
        | "yield_expression"
        | "closure_expression"
        | "match_arm"
        | "match_pattern"
        | "field_initializer"
        | "let_declaration"
        | "const_item"
        | "static_item"
        | "else_clause"
        | "if_expression"
        | "while_expression"
        | "match_expression"
        | "for_expression" => Around::Free,
        _ => operand(PRIMARY),
    };
    place.touches = text[..call.start_byte()].ends_with(|c: char| "&|*/-<=.".contains(c));
    place.before_else = parent.kind() == "let_declaration" && parent.child_by_field_name("alternative").is_some();
    let mut inner = call;
    while let Some(outer) = inner.parent() {
        let head = match outer.kind() {
            "if_expression" | "while_expression" => outer.child_by_field_name("condition") == Some(inner),
            "match_expression" | "for_expression" => outer.child_by_field_name("value") == Some(inner),
            "arguments"
            | "parenthesized_expression"
            | "tuple_expression"
            | "array_expression"
            | "block"
            | "match_arm"
            | "field_initializer" => break,
            "index_expression" if outer.start_byte() != inner.start_byte() => break,
            _ => false,
        };
        if head {
            place.head = true;
            break;
        }
        inner = outer;
    }
    place
}

fn children_where<'t>(node: Node<'t>, wanted: &dyn Fn(Node) -> bool, out: &mut Vec<Node<'t>>) {
    if wanted(node) {
        out.push(node);
    }
    for child in all_children(node) {
        children_where(child, wanted, out);
    }
}

/// The named children of `node` without its comments.
fn parts(node: Node) -> Vec<Node> {
    let mut parts = all_children(node);
    parts.retain(|n| n.is_named() && !n.kind().ends_with("_comment"));
    parts
}

fn nodes<'t>(root: Node<'t>, wanted: &dyn Fn(Node) -> bool) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    children_where(root, wanted, &mut out);
    out
}

/// Whether `text[at..]` starts with `part`, blanks aside; where it ends.
fn eat(text: &str, at: usize, part: &str) -> Option<usize> {
    let mut rest = text[at..].char_indices();
    let mut end = at;
    for wanted in part.chars().filter(|c| !c.is_whitespace()) {
        let (i, c) = rest.find(|(_, c)| !c.is_whitespace())?;
        if c != wanted {
            return None;
        }
        end = at + i + c.len_utf8();
    }
    Some(end)
}

/// The name a call goes to: the last part of its path or the method.
fn callee<'a>(call: Node, text: &'a str) -> Option<&'a str> {
    let mut function = call.child_by_field_name("function")?;
    if function.kind() == "generic_function" {
        function = function.child_by_field_name("function")?;
    }
    let name = match function.kind() {
        "field_expression" => function.child_by_field_name("field")?,
        "scoped_identifier" => function.child_by_field_name("name")?,
        _ => function,
    };
    Some(&text[name.byte_range()])
}

/// A site, what it covers in the old text and what stands there in the new one.
type Replaced = (usize, Range<usize>, Range<usize>);

/// One way the new text follows from the old one: what stands for each replaced site.
struct Matching<'a> {
    old: &'a str,
    new: &'a str,
    new_tree: &'a Tree,
    sites: &'a [Site],
    function: &'a RustInlined,
    /// Any text may replace a call; only a single way counts then.
    loose: bool,
    steps: usize,
    failed: HashSet<(usize, usize, usize)>,
    chosen: Vec<Replaced>,
    found: Vec<Vec<Replaced>>,
}

impl Matching<'_> {
    /// The rest of the old text from `old_at`, its sites from `site` on, against the new one from `new_at`.
    fn run(&mut self, mut site: usize, old_at: usize, new_at: usize) -> bool {
        while self.sites.get(site).is_some_and(|s| s.range.start < old_at) {
            site += 1;
        }
        let Some(next) = self.sites.get(site) else {
            let same = self.old[old_at..] == self.new[new_at..];
            if same {
                self.found.push(self.chosen.clone());
            }
            return same;
        };
        self.steps += 1;
        let same = &self.old[old_at..next.range.start];
        if self.steps > MAX_STEPS
            || !self.new[new_at..].starts_with(same)
            || self.failed.contains(&(site, old_at, new_at))
        {
            return false;
        }
        let at = new_at + same.len();
        let mut any = self.run(site + 1, next.range.start, at);
        let call = matches!(next.kind, Kind::Call { .. });
        for (old_end, end) in self.ends(next, at) {
            if any && !(self.loose && call && self.found.len() == 1) {
                return true;
            }
            self.chosen.push((site, next.range.start..old_end, at..end));
            any |= self.run(site + 1, old_end, end);
            self.chosen.pop();
        }
        if !any {
            self.failed.insert((site, old_at, new_at));
        }
        any
    }

    /// Where `site` and the text that replaced it may end, when that starts at `at`.
    fn ends(&self, site: &Site, at: usize) -> Vec<(usize, usize)> {
        let mut ends = Vec::new();
        match &site.kind {
            Kind::Declaration => {
                // It goes alone, with its line break or with all the space after it.
                let after = &self.old[site.range.end..];
                let space = after.len() - after.trim_start().len();
                let line = after[..space].find('\n').map_or(0, |i| i + 1);
                let mut gone = vec![0, line, space];
                gone.dedup();
                let mut gone: Vec<_> = gone.into_iter().map(|s| (site.range.end + s, at)).collect();
                // An import of other names stays without this one.
                let (old, rest) = (&self.old[site.range.clone()], &self.new[at..]);
                let import = &old[..old.find("use ").map_or(0, |i| i + 4)];
                if old.ends_with(';') && rest.starts_with(import) {
                    gone.extend(rest.find(';').map(|i| (site.range.end, at + i + 1)));
                }
                return gone;
            }
            Kind::Call { arguments, .. } => {
                ends.extend(self.body(arguments, at));
                let block = self.new_tree.root_node().descendant_for_byte_range(at, at + 1);
                let block = block.into_iter().flat_map(ancestors).take_while(|n| n.start_byte() == at);
                let wrapped = |n: &Node| {
                    matches!(
                        n.kind(),
                        "block" | "parenthesized_expression" | "unsafe_block" | "async_block" | "unit_expression"
                    )
                };
                ends.extend(block.filter(wrapped).last().map(|n| n.end_byte()));
                if self.loose {
                    let after = self.sites.iter().map(|s| s.range.start).find(|s| *s >= site.range.end);
                    let after = &self.old[site.range.end..after.unwrap_or(self.old.len())];
                    ends.extend(
                        self.new[at..]
                            .char_indices()
                            .map(|(i, _)| at + i)
                            .filter(|i| self.new[*i..].starts_with(after)),
                    );
                    ends.extend(after.is_empty().then_some(self.new.len()));
                }
                ends.sort_unstable();
                ends.dedup();
            }
        }
        ends.into_iter().map(|end| (site.range.end, end)).collect()
    }

    /// The end of the body at `at` with `arguments` for its parameters.
    fn body(&self, arguments: &[String], at: usize) -> Option<usize> {
        let mut end = at;
        for piece in self.function.body.as_ref()? {
            end = match piece {
                Piece::Text(text) => eat(self.new, end, text)?,
                Piece::Parameter(i) => {
                    let argument = arguments.get(*i)?;
                    eat(self.new, end, argument).or_else(|| eat(self.new, end, &format!("({argument})")))?
                }
            };
        }
        Some(end)
    }
}

impl Syntax {
    fn rust(&self, text: &str) -> Option<Tree> {
        self.analyze(&LanguageId::new("rust"), text, |_, tree, _| Some(tree.clone()))
    }

    /// The function whose name is on the line of `pos`, the nearest one when there are several.
    pub fn rust_inlined_function(&self, text: &str, pos: Pos) -> Option<RustInlined> {
        let tree = self.rust(text)?;
        let lines = LineIndex::new(text);
        let function = nodes(tree.root_node(), &|n| n.kind() == "function_item")
            .into_iter()
            .filter_map(|f| Some((f, lines.pos(f.child_by_field_name("name")?.start_byte()))))
            .filter(|(_, name)| name.line == pos.line)
            .min_by_key(|(_, name)| name.col.abs_diff(pos.col))?
            .0;
        let mut names = Vec::new();
        for parameter in parts(function.child_by_field_name("parameters")?) {
            names.push(match parameter.kind() {
                "self_parameter" => "self",
                "parameter" => parameter.child_by_field_name("pattern").map_or("", |p| &text[p.byte_range()]),
                _ => continue,
            });
        }
        let body = match parts(function.child_by_field_name("body")?).as_slice() {
            [only] if only.kind() == "expression_statement" => {
                (!text[only.byte_range()].ends_with(';')).then(|| parts(*only).into_iter().next()).flatten()
            }
            [only] if only.kind() != "let_declaration" && !only.kind().ends_with("_item") => Some(*only),
            _ => None,
        };
        let pieces = |body: Node| {
            let mut out = Vec::new();
            for leaf in nodes(body, &|n| n.child_count() == 0) {
                let token = &text[leaf.byte_range()];
                if ancestors(leaf).take_while(|n| *n != body).any(|n| n.kind().ends_with("_comment")) {
                    continue;
                }
                let parameter = matches!(leaf.kind(), "identifier" | "self");
                match names.iter().position(|n| parameter && *n == token) {
                    Some(i) => {
                        if leaf.parent().is_some_and(|p| p.kind() == "shorthand_field_initializer") {
                            out.push(Piece::Text(format!("{token}:")));
                        }
                        out.push(Piece::Parameter(i));
                    }
                    None => out.push(Piece::Text(token.to_owned())),
                }
            }
            out
        };
        Some(RustInlined {
            name: text[function.child_by_field_name("name")?.byte_range()].to_owned(),
            body: body.map(pieces),
        })
    }

    /// `text` with the macros whose arguments read as expressions written as calls, every byte at its place.
    fn macros_as_calls(&self, text: &str) -> Option<(String, Tree)> {
        let (mut text, mut tree) = (text.to_owned(), self.rust(text)?);
        let mut kept: HashSet<usize> = HashSet::new();
        for _ in 0..MACRO_DEPTH {
            let found: Vec<Range<usize>> = nodes(tree.root_node(), &|n| n.kind() == "macro_invocation")
                .into_iter()
                .filter(|n| !kept.contains(&n.start_byte()))
                .filter(|n| text[n.byte_range()].ends_with([')', ']']))
                .map(|n| n.byte_range())
                .collect();
            if found.is_empty() {
                break;
            }
            let rewrite = |skip: &HashSet<usize>| {
                let mut bytes = text.clone().into_bytes();
                for range in found.iter().filter(|r| !skip.contains(&r.start)) {
                    let bang = range.start + text[range.clone()].find('!').unwrap_or_default();
                    let open = bang + text[bang..range.end].find(['(', '[']).unwrap_or_default();
                    (bytes[bang], bytes[open], bytes[range.end - 1]) = (b' ', b'(', b')');
                }
                String::from_utf8(bytes).ok()
            };
            let tried = rewrite(&kept)?;
            let parsed = self.rust(&tried)?;
            for range in &found {
                let call = parsed.root_node().descendant_for_byte_range(range.start, range.end);
                if !call.is_some_and(|c| c.byte_range() == *range && c.kind() == "call_expression" && !c.has_error()) {
                    kept.insert(range.start);
                }
            }
            let next = rewrite(&kept)?;
            tree = self.rust(&next)?;
            text = next;
        }
        Some((text, tree))
    }

    /// The calls of `function` in `text`, outer ones first.
    fn rust_calls(&self, text: &str, function: &RustInlined) -> Option<Vec<Site>> {
        let (flat, tree) = self.macros_as_calls(text)?;
        let root = tree.root_node();
        let argument = |n: Node| text[n.byte_range()].to_owned();
        let mut sites = Vec::new();
        for call in nodes(root, &|n| n.kind() == "call_expression" && callee(n, &flat) == Some(&function.name)) {
            let target = call.child_by_field_name("function")?;
            let target = target.child_by_field_name("function").unwrap_or(target);
            let receiver = target.child_by_field_name("value").map(argument);
            let arguments = parts(call.child_by_field_name("arguments")?).into_iter().map(argument);
            sites.push(Site {
                range: call.byte_range(),
                kind: Kind::Call {
                    arguments: receiver.into_iter().chain(arguments).collect(),
                    place: Some(place(call, &flat)),
                },
            });
        }
        // In the arguments of other macros only the tokens are known.
        for name in nodes(root, &|n| n.kind() == "identifier" && n.parent().is_some_and(|p| p.kind() == "token_tree")) {
            let (before, after) = (name.prev_sibling(), name.next_sibling());
            if let Some(arguments) = after
                && text[name.byte_range()] == function.name
                && arguments.kind() == "token_tree"
                && text[arguments.byte_range()].starts_with('(')
                && !before.is_some_and(|b| matches!(&text[b.byte_range()], "." | "::" | "fn"))
            {
                let inside = text[arguments.start_byte() + 1..arguments.end_byte() - 1].split(',');
                sites.push(Site {
                    range: name.start_byte()..arguments.end_byte(),
                    kind: Kind::Call { arguments: inside.map(|a| a.trim().to_owned()).collect(), place: None },
                });
            }
        }
        sites.sort_by_key(|s| (s.range.start, std::cmp::Reverse(s.range.end)));
        Some(sites)
    }

    /// Whether `expression` needs brackets to stay one where the call was.
    fn rust_needs_brackets(&self, expression: &str, place: Option<Place>) -> bool {
        const HEAD: &str = "fn f() { let _ = ";
        let source = format!("{HEAD}{expression}\n; }}");
        let Some(tree) = self.rust(&source) else { return true };
        let span = HEAD.len()..HEAD.len() + expression.trim_end().len();
        let node = tree.root_node().descendant_for_byte_range(span.start, span.end);
        let node = node.filter(|n| n.byte_range() == span && !n.has_error());
        let Some(node) = node else { return place.is_none_or(|p| p.around != Around::Free) };
        let level = binds(node, &source);
        let Some(place) = place else { return level < PRIMARY || block_like(node) };
        if place.head && bare_struct(node) {
            return true;
        }
        if place.before_else && (level < PRIMARY || expression.ends_with('}')) {
            return true;
        }
        match place.around {
            Around::Free => false,
            Around::Postfix => level < PRIMARY || expression.ends_with('.'),
            Around::Callee => level < PRIMARY || node.kind() == "field_expression" || block_like(node),
            Around::Operand(needed) => {
                level < needed
                    || open_ended(node)
                    || expression.ends_with('.')
                    || (place.first && block_like(node))
                    || (place.touches && expression.starts_with(|c: char| "&|*-<=>.".contains(c)))
            }
        }
    }

    /// The edits of rust-analyzer's Inline for one file, `edits` of `text`, with the brackets the code around each
    /// inlined call of `function` needs; `all` for the edit that inlines every call. `None` when it cannot be told what
    /// replaced a call.
    pub fn rust_inlined(
        &self,
        text: &str,
        edits: &[TextEdit],
        function: &RustInlined,
        all: bool,
    ) -> Option<Vec<TextEdit>> {
        let mut spans: Vec<(Range<usize>, &str)> = Vec::new();
        for edit in edits {
            spans.push((byte_at(text, edit.range.start)?..byte_at(text, edit.range.end)?, &edit.new_text));
        }
        spans.sort_by_key(|(range, _)| (range.start, range.end));
        let mut new = String::with_capacity(text.len());
        let mut copied = 0;
        for (range, insert) in &spans {
            new.push_str(text.get(copied..range.start)?);
            new.push_str(insert);
            copied = range.end;
        }
        new.push_str(&text[copied..]);

        let mut sites = self.rust_calls(text, function)?;
        let lines = LineIndex::new(text);
        let edit =
            |range: &Range<usize>, new_text: String| TextEdit { range: lines.range(range.start, range.end), new_text };
        let bracketed = |site: &Site, by: &str| match &site.kind {
            Kind::Call { place, .. } if self.rust_needs_brackets(by, *place) => format!("({by})"),
            _ => by.to_owned(),
        };
        if !all {
            let (start, end) = (spans.first()?.0.start, spans.iter().map(|(r, _)| r.end).max()?);
            let site = sites.iter().rfind(|s| s.range.start <= start && end <= s.range.end)?;
            let by = new.get(site.range.start..new.len() - (text.len() - site.range.end))?;
            return Some(vec![edit(&site.range, bracketed(site, by))]);
        }

        let tree = self.rust(text)?;
        for node in nodes(tree.root_node(), &|n| matches!(n.kind(), "function_item" | "use_declaration")) {
            let source = &text[node.byte_range()];
            let mut start = node.start_byte();
            if node.kind() == "function_item" {
                if node.child_by_field_name("name").is_none_or(|n| text[n.byte_range()] != function.name) {
                    continue;
                }
                // Its attributes and documentation go with it.
                let mut before = node.prev_sibling();
                while let Some(b) = before.filter(|b| {
                    b.kind() == "attribute_item" || ["///", "/**"].iter().any(|d| text[b.byte_range()].starts_with(d))
                }) {
                    start = b.start_byte();
                    before = b.prev_sibling();
                }
            } else if !source.contains(&function.name) {
                continue;
            }
            sites.push(Site { range: start..node.end_byte(), kind: Kind::Declaration });
        }
        sites.sort_by_key(|s| (s.range.start, std::cmp::Reverse(s.range.end)));
        if sites.len() > MAX_CALLS {
            return None;
        }
        let new_tree = self.rust(&new)?;
        let chosen = [false, true].into_iter().find_map(|loose| {
            let mut matching = Matching {
                old: text,
                new: &new,
                new_tree: &new_tree,
                sites: &sites,
                function,
                loose,
                steps: 0,
                failed: HashSet::new(),
                chosen: Vec::new(),
                found: Vec::new(),
            };
            matching.run(0, 0, 0);
            matching.found.dedup();
            (matching.found.len() == 1 && matching.steps <= MAX_STEPS).then(|| matching.found.remove(0))
        })?;
        Some(chosen.into_iter().map(|(site, old, by)| edit(&old, bracketed(&sites[site], &new[by]))).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECLARATIONS: &str = "fn next(x: i32) -> i32 { x + 1 }\nfn sum(self, o: W) -> W { self + o }\n";

    /// `expression` with the call at its `‸` replaced by `value`, in a function body or as a whole item.
    fn one(expression: &str, value: &str) -> String {
        let source = format!("{DECLARATIONS}fn t() {{ {expression} }}\n");
        let at = source.find('‸').unwrap();
        let text = source.replace('‸', "");
        let end = at + text[at..].find(')').unwrap() + 1;
        let lines = LineIndex::new(&text);
        let edit = TextEdit { range: lines.range(at, end), new_text: value.into() };
        let name = text[at..end].split('(').next().unwrap().rsplit(['.', ':']).next().unwrap();
        let edits = Syntax::new().rust_inlined(&text, &[edit], &RustInlined::named(name), false).unwrap();
        let out = applied(&text, &edits);
        out[DECLARATIONS.len() + "fn t() { ".len()..out.len() - " }\n".len()].to_owned()
    }

    fn applied(text: &str, edits: &[TextEdit]) -> String {
        let mut out = text.to_owned();
        for e in edits.iter().rev() {
            let range = byte_at(text, e.range.start).unwrap()..byte_at(text, e.range.end).unwrap();
            out.replace_range(range, &e.new_text);
        }
        out
    }

    #[test]
    fn an_inlined_body_stays_one_expression() {
        for (expression, value, expected) in [
            ("‸next(y) * 3", "y + 1", "(y + 1) * 3"),
            ("3 - ‸next(y)", "y + 1", "3 - (y + 1)"),
            ("-‸next(y)", "y + 1", "-(y + 1)"),
            ("!‸next(y)", "y + 1", "!(y + 1)"),
            ("-‸W::get(w)", "w.v - 1", "-(w.v - 1)"),
            ("&‸next(y)", "y + 1", "&(y + 1)"),
            ("*‸next(y)", "y + 1", "*(y + 1)"),
            ("‸next(y).abs()", "y + 1", "(y + 1).abs()"),
            ("‸next(y).abs()", "-y", "(-y).abs()"),
            ("‸next(y).v", "y + 1", "(y + 1).v"),
            ("‸next(y)?", "y + 1", "(y + 1)?"),
            ("‸next(y).await", "y + 1", "(y + 1).await"),
            ("‸next(y)[0]", "y + 1", "(y + 1)[0]"),
            ("‸next(y)(0)", "y.f", "(y.f)(0)"),
            ("‸next(y)(0)", "|z| z", "(|z| z)(0)"),
            ("‸next(y) as i64", "y + 1", "(y + 1) as i64"),
            ("‸next(y) < 5", "y as i64", "(y as i64) < 5"),
            ("2 + ‸next(y) < 5", "y * y as i64", "2 + (y * y as i64) < 5"),
            ("‸next(y) == true", "y < 1", "(y < 1) == true"),
            ("‸next(y)..5", "0..y", "(0..y)..5"),
            ("‸next(y) && z", "y || z", "(y || z) && z"),
            ("z && ‸next(y)", "y && z", "z && (y && z)"),
            ("if let true = ‸next(y) {}", "y && z", "if let true = (y && z) {}"),
            ("if let 1 = z && ‸next(y) {}", "y || z", "if let 1 = z && (y || z) {}"),
            ("let _ = ‸next(y) * 2;", "if y > 0 { 1 } else { 2 }", "let _ = (if y > 0 { 1 } else { 2 }) * 2;"),
            ("a&‸next(y)", "&y", "a&(&y)"),
            ("a/‸next(y)", "*y", "a/(*y)"),
            // A struct literal before a block, and a closing brace before `else`.
            ("if ‸next(y).v > 1 {}", "W { v: y }", "if (W { v: y }).v > 1 {}"),
            ("match ‸next(y) { _ => 1 }", "W { v: y }", "match (W { v: y }) { _ => 1 }"),
            (
                "let W { v: 1 } = ‸next(y) else { return };",
                "W { v: y }",
                "let W { v: 1 } = (W { v: y }) else { return };",
            ),
            // In macros: read as arguments, or only as tokens.
            ("println!(\"{}\", ‸next(y) * 3)", "y + 1", "println!(\"{}\", (y + 1) * 3)"),
            ("assert!(vec![1, ‸next(y) * 3].len() > 0)", "y + 1", "assert!(vec![1, (y + 1) * 3].len() > 0)"),
            ("vec![-‸next(y); 3]", "y + 1", "vec![-(y + 1); 3]"),
        ] {
            assert_eq!(one(expression, value), expected, "{expression} with {value}");
        }
    }

    #[test]
    fn brackets_nobody_needs_are_left_out() {
        for (expression, value) in [
            ("‸next(y)", "y + 1"),
            ("‸next(y); 1", "y + 1"),
            ("f(‸next(y), 2)", "y + 1"),
            ("(‸next(y)) * 2", "y + 1"),
            ("[‸next(y), 2]", "y + 1"),
            ("z[‸next(y)]", "y + 1"),
            ("let k = ‸next(y);", "0..y"),
            ("k = ‸next(y);", "y + 1"),
            ("k += ‸next(y);", "y + 1"),
            ("return ‸next(y)", "y + 1"),
            ("|q| ‸next(q)", "q + 1"),
            ("match ‸next(y) { _ => 1 }", "y + 1"),
            ("match y { _ => ‸next(y), }", "y + 1"),
            ("if ‸next(y) {}", "y > 1"),
            ("if y > 0 { ‸next(y) } else { 2 }", "W { v: y }"),
            ("W { v: ‸next(y) }", "y + 1"),
            ("‸next(y) < 5", "y + 1"),
            ("‸next(y) + 5", "y * 2"),
            ("‸next(y) + 5", "y + 2"),
            ("0..‸next(y)", "y + 1"),
            ("‸next(y) * 2", "-y"),
            ("‸next(y) as i64", "-y"),
            ("‸next(y).abs()", "y.max(1)"),
            ("‸next(y) * 2", "({ let z = y; z + 1 })"),
            ("‸next(y).abs()", "{ let z = y; z + 1 }"),
            ("println!(\"{}\", ‸next(y))", "y + 1"),
        ] {
            let (before, call) = expression.split_once('‸').unwrap();
            let (_, after) = call.split_once(')').unwrap();
            assert_eq!(one(expression, value), format!("{before}{value}{after}"));
        }
    }

    /// `old` once rust-analyzer made `new` of it, in one edit: where the pieces of its diff lie does not matter.
    fn all(old: &str, new: &str, function: &RustInlined) -> Option<String> {
        let lines = LineIndex::new(old);
        let edit = TextEdit { range: lines.range(0, old.len()), new_text: new.into() };
        Some(applied(old, &Syntax::new().rust_inlined(old, &[edit], function, true)?))
    }

    #[test]
    fn every_caller_gets_its_brackets() {
        let syntax = Syntax::new();
        let old = "/// Doc\n#[inline]\npub fn next(x: i32) -> i32 {\n    x + 1 // why\n}\n\nfn t(y: i32, z: i32) -> i32 {\n    \
            let é = \"😀\"; next(y) * 3 + next(z) * next(7)\n}\nfn u(y: i32) -> i32 { -next(next(y) * 2) + next(y) }\n\
            fn v(y: i32) -> i32 { println!(\"{}\", next(y) * 2); f(next(y)) }\n";
        let function = syntax.rust_inlined_function(old, Pos::new(2, 7)).unwrap();
        let new = "\n\nfn t(y: i32, z: i32) -> i32 {\n    \
            let é = \"😀\"; y + 1 * 3 + z + 1 * 7 + 1\n}\nfn u(y: i32) -> i32 { -{\n    let x = next(y) * 2;\n    x + 1\n} + y + 1 }\n\
            fn v(y: i32) -> i32 { println!(\"{}\", next(y) * 2); f(y + 1) }\n";
        let expected = "\n\nfn t(y: i32, z: i32) -> i32 {\n    \
            let é = \"😀\"; (y + 1) * 3 + (z + 1) * (7 + 1)\n}\nfn u(y: i32) -> i32 { -{\n    let x = next(y) * 2;\n    x + 1\n} + (y + 1) }\n\
            fn v(y: i32) -> i32 { println!(\"{}\", next(y) * 2); f(y + 1) }\n";
        assert_eq!(all(old, new, &function).as_deref(), Some(expected));

        // Another file: its import goes, or stays for other names, and a name of its own is followed.
        let old = "use crate::next;\nfn o(y: i32) -> i32 { -next(y) }\nfn p(y: i32) -> i32 { next(y)\n    .abs() }\n";
        let new = "fn o(y: i32) -> i32 { -y + 1 }\nfn p(y: i32) -> i32 { y + 1\n    .abs() }\n";
        let expected = "fn o(y: i32) -> i32 { -(y + 1) }\nfn p(y: i32) -> i32 { (y + 1)\n    .abs() }\n";
        assert_eq!(all(old, new, &function).as_deref(), Some(expected));
        let old = "pub(crate) use crate::{next, W};\nfn o(y: i32) -> i32 { next(y) * 2 }\n";
        let new = "pub(crate) use crate::{W};\nfn o(y: i32) -> i32 { y + 1 * 2 }\n";
        let expected = "pub(crate) use crate::{W};\nfn o(y: i32) -> i32 { (y + 1) * 2 }\n";
        assert_eq!(all(old, new, &function).as_deref(), Some(expected));
    }

    #[test]
    fn a_method_and_what_only_shares_its_name() {
        let syntax = Syntax::new();
        let old = "impl W {\n    fn less(self) -> i32 { self.v - 1 }\n    fn other(self) -> i32 { self.less() * 2 }\n}\n\
            fn t(w: W, o: O) -> i32 { o.less(w.less()) - w.less() }\n";
        let function = syntax.rust_inlined_function(old, Pos::new(1, 7)).unwrap();
        let new = "impl W {\n    \n    fn other(self) -> i32 { self.v - 1 * 2 }\n}\n\
            fn t(w: W, o: O) -> i32 { o.less(w.v - 1) - w.v - 1 }\n";
        let expected = "impl W {\n    \n    fn other(self) -> i32 { (self.v - 1) * 2 }\n}\n\
            fn t(w: W, o: O) -> i32 { o.less(w.v - 1) - (w.v - 1) }\n";
        assert_eq!(all(old, new, &function).as_deref(), Some(expected));
    }

    #[test]
    fn a_body_the_server_changed_is_found_when_only_one_text_fits() {
        let syntax = Syntax::new();
        let old = "fn size<T>(x: T) -> usize { f::<T>(x) + 1 }\nfn t(y: u8) -> usize { size(y) * 2 }\n";
        let function = syntax.rust_inlined_function(old, Pos::new(0, 3)).unwrap();
        let new = "\nfn t(y: u8) -> usize { f::<u8>(y) + 1 * 2 }\n";
        let expected = "\nfn t(y: u8) -> usize { (f::<u8>(y) + 1) * 2 }\n";
        assert_eq!(all(old, new, &function).as_deref(), Some(expected));

        // `y + 1 + z + 1` splits more than one way when the body is not known.
        let old = "fn t(y: i32, z: i32) -> i32 { next(y) + next(z) }\n";
        let new = "fn t(y: i32, z: i32) -> i32 { y + 1 + z + 1 }\n";
        assert_eq!(all(old, new, &RustInlined::named("next")), None);
        assert_eq!(all(old, &new.replace("fn t", "fn other"), &RustInlined::named("next")), None);
    }
}
