//! WebStorm's intentions that write the same code another way: nullish coalescing, declarations, quotes, braces of
//! control flow, property names and `else if`.

use super::{
    Caret, Change, Edit, Script, any, children, end, ends_statement, is_comment, is_looser, is_word, last_statement,
    left, loses_comment, range, right, without_parentheses,
};
use std::ops::Range;
use tree_sitter::Node;

type Found = (String, Option<Change>);

pub(super) fn find<'t>(s: &Script<'t>, caret: usize) -> Vec<Found> {
    if s.around(caret).into_iter().flatten().any(|n| is_comment(n) && n.start_byte() < caret) {
        return Vec::new();
    }
    let at = |title: &str, edits: Option<Vec<Edit>>| {
        (title.to_owned(), edits.map(|edits| Change { edits, caret: Caret::Stay }))
    };
    let mut out = vec![
        at("Expand shorthand property", s.expand_shorthand(caret)),
        at("Use nullish coalescing", s.use_nullish(caret)),
        at("Expand nullish coalescing", s.expand_nullish(caret)),
        ("Split into multiple declarations".into(), s.split_declaration(caret)),
        at("Join subsequent variable declarations", s.join_declarations(caret)),
        at("Replace single-quoted string with double-quoted string", s.requote(caret, '\'')),
        at("Replace double-quoted string with single-quoted string", s.requote(caret, '"')),
        at("Quote property names", s.property_names(caret, true)),
        at("Unquote property names", s.property_names(caret, false)),
        at("Merge 'else-if'", s.merge_else_if(caret)),
        at("Split 'else-if'", s.split_else_if(caret)),
    ];
    if let Some(branch) = s.branch_at(caret) {
        let name = branch.keyword.kind();
        out.push(at(&format!("Add braces to '{name}' statement"), s.add_braces(&branch)));
        out.push(at(&format!("Remove braces from '{name}' statement"), s.remove_braces(&branch)));
    }
    out
}

/// A body of an `if` or a loop, and the keyword it belongs to.
struct Branch<'t> {
    statement: Node<'t>,
    keyword: Node<'t>,
    /// Where the part in front of the body ends.
    header: usize,
    body: Node<'t>,
    /// The `else` or `while` behind the body.
    next: Option<Node<'t>>,
}

fn keyword<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}

/// The `else` of an `if` and what follows it.
fn otherwise(node: Node) -> Option<(Node, Node)> {
    let clause = node.child_by_field_name("alternative")?;
    let body = children(clause).into_iter().skip(1).find(|n| !is_comment(*n))?;
    Some((clause.child(0)?, body))
}

fn is_loop(node: Node) -> bool {
    matches!(node.kind(), "for_statement" | "for_in_statement" | "while_statement")
}

/// Whether an `else` behind `node` would belong to an `if` that ends it.
fn takes_else(node: Node) -> bool {
    if node.kind() == "if_statement" {
        return otherwise(node).is_none_or(|(_, body)| takes_else(body));
    }
    let nested = is_loop(node) || matches!(node.kind(), "labeled_statement" | "with_statement");
    nested && node.child_by_field_name("body").is_some_and(takes_else)
}

fn is_declaration(node: Node) -> bool {
    if node.kind() == "labeled_statement" {
        return node.child_by_field_name("body").is_some_and(is_declaration);
    }
    node.kind().ends_with("_declaration") || matches!(node.kind(), "ambient_declaration" | "internal_module")
}

/// Whether an expression with a `??` or `?:` at its top can stand in place of `node`.
fn is_loose_place(node: Node) -> bool {
    let Some(parent) = node.parent() else { return false };
    match parent.kind() {
        "assignment_expression" | "augmented_assignment_expression" => right(parent) == Some(node),
        "variable_declarator" | "assignment_pattern" => true,
        kind => matches!(
            kind,
            "parenthesized_expression"
                | "expression_statement"
                | "return_statement"
                | "arrow_function"
                | "arguments"
                | "array"
                | "pair"
                | "public_field_definition"
                | "field_definition"
                | "jsx_expression"
                | "template_substitution"
                | "sequence_expression"
        ),
    }
}

/// The value of the string literal `raw`; `None` when it has a line break or an octal escape in it.
fn decoded(raw: &str) -> Option<String> {
    let quote = raw.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let mut chars = raw.get(1..)?.strip_suffix(quote)?.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let code = |digits: &str| u32::from_str_radix(digits, 16).ok().and_then(char::from_u32);
        out.push(match chars.next()? {
            'x' => code(&chars.by_ref().take(2).collect::<String>())?,
            'u' if chars.as_str().starts_with('{') => {
                chars.next();
                code(&chars.by_ref().take_while(|c| *c != '}').collect::<String>())?
            }
            'u' => code(&chars.by_ref().take(4).collect::<String>())?,
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\u{b}',
            '0'..='9' | '\n' | '\r' | '\u{2028}' | '\u{2029}' => return None,
            other => other,
        });
    }
    Some(out)
}

impl<'t> Script<'t> {
    /// The nodes of `accept` around `pos`, on its right first and from the inside out.
    fn nodes_at(&self, pos: usize, accept: impl Fn(Node<'t>) -> bool) -> Vec<Node<'t>> {
        let mut out: Vec<Node> = Vec::new();
        for side in self.around(pos).into_iter().flatten() {
            for node in std::iter::successors(Some(side), Node::parent) {
                if accept(node) && range(node).start <= pos && pos <= end(node) && !out.contains(&node) {
                    out.push(node);
                }
            }
        }
        out
    }

    /// Moves the lines of `node` below its first one from the indentation `outer` to `inner`.
    fn moves(&self, node: Node, outer: &str, inner: &str) -> Vec<Edit> {
        if outer == inner {
            return Vec::new();
        }
        let starts = self.line_starts(node, node.start_byte(), end(node)).into_iter();
        let starts = starts.filter(|at| self.text[*at..end(node)].starts_with(outer));
        starts.map(|at| (at..at + outer.len(), inner.to_owned())).collect()
    }

    fn expand_shorthand(&self, pos: usize) -> Option<Vec<Edit>> {
        let shorthand =
            |n: Node| matches!(n.kind(), "shorthand_property_identifier" | "shorthand_property_identifier_pattern");
        let node = self.nodes_at(pos, shorthand).into_iter().next()?;
        let name = self.of(node);
        let object = node.kind() == "shorthand_property_identifier";
        if node.parent()?.has_error() || (object && name == "__proto__") {
            return None;
        }
        Some(vec![(end(node)..end(node), format!(": {name}"))])
    }

    /// What `node` compares with `null` or `undefined`, the operator, and whether that is `null`.
    fn nullish_check(&self, node: Node<'t>) -> Option<(Node<'t>, &'t str, bool)> {
        let operator = Some(self.operator(node)).filter(|o| matches!(*o, "==" | "!=" | "===" | "!=="))?;
        let (left, right) = (left(node)?, right(node)?);
        let nullish = |n: Node| matches!(self.of(n), "null" | "undefined");
        match (nullish(left), nullish(right)) {
            (false, true) => Some((left, operator, self.of(right) == "null")),
            (true, false) => Some((right, operator, self.of(left) == "null")),
            _ => None,
        }
    }

    /// `x != null ? x : y` is `x ?? y`.
    fn use_nullish(&self, pos: usize) -> Option<Vec<Edit>> {
        self.nodes_at(pos, |n| n.kind() == "ternary_expression").into_iter().find_map(|node| {
            let condition = node.child_by_field_name("condition")?;
            let test = without_parentheses(condition);
            let (yes, no) = (node.child_by_field_name("consequence")?, node.child_by_field_name("alternative")?);
            if node.has_error() || loses_comment(node, &[]) || self.misread(node) {
                return None;
            }
            let (value, set) = match (self.nullish_check(test), self.logical(test)) {
                (Some((value, operator @ ("==" | "!="), _)), _) => (value, operator == "!="),
                (None, Some(symbol)) => {
                    let side = |n: Option<Node<'t>>| self.nullish_check(without_parentheses(n?));
                    let ((a, first, null_a), (b, second, null_b)) = (side(left(test))?, side(right(test))?);
                    let expected = if symbol == "&&" { "!==" } else { "===" };
                    if [first, second] != [expected; 2] || null_a == null_b || self.of(a) != self.of(b) {
                        return None;
                    }
                    (a, symbol == "&&")
                }
                _ => return None,
            };
            let (same, fallback) = if set { (yes, no) } else { (no, yes) };
            if self.of(same) != self.of(value) || self.has_effects(value) {
                return None;
            }
            let looser = is_looser(fallback) || self.logical(fallback).is_some();
            let (open, close) = if looser { ("(", ")") } else { ("", "") };
            let insert = format!("{} ?? {open}{}{close}", self.of(value), self.of(fallback));
            // `a ?? (x != null ? x : y)` needs no parentheses any more.
            let around = node.parent().filter(|p| {
                p.kind() == "parenthesized_expression" && p.parent().is_some_and(|p| self.operator(p) == "??")
            });
            Some(match around {
                Some(around) => vec![(range(around), insert)],
                None if is_loose_place(node) => vec![(range(node), insert)],
                None => vec![(range(node), format!("({insert})"))],
            })
        })
    }

    /// `a ?? b` is `a != null ? a : b`.
    fn expand_nullish(&self, pos: usize) -> Option<Vec<Edit>> {
        let coalesces = |n: Node| n.kind() == "binary_expression" && self.operator(n) == "??";
        self.nodes_at(pos, coalesces).into_iter().find_map(|node| {
            let (value, fallback) = (left(node)?, right(node)?);
            if node.has_error() || loses_comment(node, &[]) || self.misread(node) || self.has_effects(value) {
                return None;
            }
            let binary = value.kind() == "binary_expression"
                && matches!(self.operator(value), "&&" | "||" | "??" | "&" | "^" | "|");
            let wrapped = binary || is_looser(value) || matches!(value.kind(), "function_expression" | "class");
            let value = if wrapped { format!("({})", self.of(value)) } else { self.of(value).to_owned() };
            let insert = format!("{value} != null ? {value} : {}", self.of(fallback));
            let branch = node
                .parent()
                .is_some_and(|p| p.kind() == "ternary_expression" && p.child_by_field_name("condition") != Some(node));
            let insert = if branch || is_loose_place(node) { insert } else { format!("({insert})") };
            Some(vec![(range(node), insert)])
        })
    }

    /// The `var`, `let` or `const` statement at `pos` in a list of statements.
    fn declaration_at(&self, pos: usize) -> Option<Node<'t>> {
        let declares = |n: Node| matches!(n.kind(), "variable_declaration" | "lexical_declaration");
        // One in a function that is a value of the declaration is found first.
        let node = self.nodes_at(pos, declares).into_iter().next()?;
        (self.in_list(node) && self.holds_statements(node)).then_some(node)
    }

    /// The keyword of a declaration, its variables with what is between them, and whether it ends with a `;`.
    fn declarators(&self, node: Node<'t>) -> Option<(&'t str, Vec<Node<'t>>, bool)> {
        let mut parts = children(node);
        let keyword = self.of(*parts.first()?);
        if node.has_error() || !matches!(keyword, "var" | "let" | "const") {
            return None;
        }
        parts.remove(0);
        let semicolon = parts.last().is_some_and(|n| n.kind() == ";" && !n.byte_range().is_empty());
        parts.retain(|n| n.kind() != ";");
        let names = parts.iter().filter(|n| n.kind() == "variable_declarator");
        let patterns = names.filter_map(|n| n.child_by_field_name("name")).any(|n| n.kind() != "identifier");
        // A comment behind a comma would be in front of the next keyword.
        let lost = parts.first().is_none_or(|n| is_comment(*n))
            || parts.last().is_none_or(|n| is_comment(*n))
            || parts.windows(2).any(|p| {
                (p[0].kind() == "," && is_comment(p[1])) || (p[1].kind() == "," && self.of(p[0]).starts_with("//"))
            });
        (!patterns && !lost).then_some((keyword, parts, semicolon))
    }

    fn split_declaration(&self, pos: usize) -> Option<Change> {
        let node = self.declaration_at(pos)?;
        let (keyword, parts, semicolon) = self.declarators(node)?;
        let last = parts.last()?;
        // Still being typed.
        let bare = last.child_by_field_name("value").is_none() && self.text[end(node)..].trim().is_empty();
        if bare && !semicolon {
            return None;
        }
        let indent = self.indent(node.start_byte());
        let semicolon = if semicolon { ";" } else { "" };
        let mut edits: Vec<Edit> = Vec::new();
        for at in parts.windows(3).filter(|p| p[1].kind() == ",") {
            edits.push((end(at[0])..at[2].start_byte(), format!("{semicolon}\n{indent}{keyword} ")));
        }
        let (gap, insert) = edits.first()?;
        let caret = gap.start + insert.len() - keyword.len() - 1;
        Some(Change { edits, caret: Caret::At(caret) })
    }

    fn join_declarations(&self, pos: usize) -> Option<Vec<Edit>> {
        let mut node = self.declaration_at(pos)?;
        let (keyword, mut parts, _) = self.declarators(node)?;
        let mut edits = Vec::new();
        while let Some(next) = node.next_sibling().filter(|n| n.kind() == node.kind()) {
            let Some((_, more, _)) = self.declarators(next).filter(|(k, ..)| *k == keyword) else { break };
            if !self.text[end(node)..next.start_byte()].trim().is_empty() {
                break;
            }
            edits.push((end(*parts.last()?)..more.first()?.start_byte(), ", ".to_owned()));
            (node, parts) = (next, more);
        }
        (!edits.is_empty()).then_some(edits)
    }

    /// The other quotes for the string at `pos` that is in `quote`s.
    fn requote(&self, pos: usize, quote: char) -> Option<Vec<Edit>> {
        // The quotes of JSX attributes know no escapes.
        let is_string = |n: Node| n.kind() == "string" && n.parent().is_none_or(|p| p.kind() != "jsx_attribute");
        let other = if quote == '"' { '\'' } else { '"' };
        self.nodes_at(pos, is_string).into_iter().find_map(|node| {
            let body = self.of(node).strip_prefix(quote)?.strip_suffix(quote)?;
            let start = node.start_byte() + 1;
            let mut edits = vec![(start - 1..start, other.to_string())];
            let mut chars = body.char_indices();
            while let Some((i, c)) = chars.next() {
                let at = start + i;
                if c == '\\' {
                    let (_, next) = chars.next()?;
                    if next == quote {
                        edits.push((at..at + 1, String::new()));
                    }
                } else if c == other {
                    edits.push((at..at, "\\".into()));
                }
            }
            edits.push((end(node) - 1..end(node), other.to_string()));
            Some(edits)
        })
    }

    /// Puts the property names of the object around `pos` in quotes, or takes them away where it can.
    fn property_names(&self, pos: usize, quote: bool) -> Option<Vec<Edit>> {
        let around = |n: Node| n.kind() == "object" && n.start_byte() < pos && pos < end(n);
        let object = self.nodes_at(pos, around).into_iter().next().filter(|o| !o.has_error())?;
        let mut edits = Vec::new();
        let mut objects = vec![object];
        while let Some(node) = objects.pop() {
            for part in children(node) {
                match part.kind() {
                    "object" | "array" if node.kind() == "array" => objects.push(part),
                    "pair" | "method_definition" => {
                        let key = part.child_by_field_name("key").or(part.child_by_field_name("name"))?;
                        edits.extend(self.property_name(key, quote));
                        let value = part.child_by_field_name("value");
                        objects.extend(value.filter(|v| matches!(v.kind(), "object" | "array")));
                    }
                    _ => {}
                }
            }
        }
        (!edits.is_empty()).then_some(edits)
    }

    fn property_name(&self, key: Node, quote: bool) -> Vec<Edit> {
        let Range { start, end } = range(key);
        if quote {
            return match key.kind() {
                "property_identifier" => vec![(start..start, "\"".into()), (end..end, "\"".into())],
                _ => Vec::new(),
            };
        }
        let name = if key.kind() == "string" { decoded(self.of(key)) } else { None };
        let valid = |n: &String| n.starts_with(|c: char| is_word(c) && !c.is_ascii_digit()) && n.chars().all(is_word);
        match name.filter(valid) {
            Some(name) if name == self.text[start + 1..end - 1] => {
                vec![(start..start + 1, String::new()), (end - 1..end, String::new())]
            }
            Some(name) => vec![(start..end, name)],
            None => Vec::new(),
        }
    }

    /// The body the caret is on: that of the innermost `if` or loop, or of its `else` from that keyword on.
    fn branch_at(&self, pos: usize) -> Option<Branch<'t>> {
        let control = |n: Node| is_loop(n) || matches!(n.kind(), "if_statement" | "do_statement");
        let nodes = self.nodes_at(pos, control);
        // Between two statements the caret belongs to the one that starts there.
        let node = nodes.into_iter().min_by_key(|n| (n.start_byte() != pos, range(*n).len()))?;
        if node.has_error() {
            return None;
        }
        let otherwise = otherwise(node).filter(|_| node.kind() == "if_statement");
        if let Some((word, body)) = otherwise.filter(|(word, _)| word.start_byte() <= pos) {
            return Some(Branch { statement: node, keyword: word, header: end(word), body, next: None });
        }
        let word = node.child(0)?;
        let field = if node.kind() == "if_statement" { "consequence" } else { "body" };
        let body = node.child_by_field_name(field)?;
        let before = children(node).into_iter().take_while(|n| *n != body).filter(|n| !is_comment(*n)).last()?;
        let next = otherwise.map(|(word, _)| word).or(keyword(node, "while").filter(|n| *n != word));
        Some(Branch { statement: node, keyword: word, header: end(before), body, next })
    }

    fn add_braces(&self, branch: &Branch<'t>) -> Option<Vec<Edit>> {
        let Branch { keyword, header, body, .. } = *branch;
        let chained = keyword.kind() == "else" && body.kind() == "if_statement";
        if chained || body.kind() == "statement_block" {
            return None;
        }
        let gap = &self.text[header..body.start_byte()];
        let comments = gap.trim();
        let comments = if comments.is_empty() { String::new() } else { format!(" {comments}") };
        if !gap.contains('\n') && !self.of(body).contains('\n') {
            return Some(vec![
                (header..body.start_byte(), format!(" {{{comments} ")),
                (end(body)..end(body), " }".into()),
            ]);
        }
        let outer = self.indent(keyword.start_byte());
        let old = self.indent(body.start_byte());
        let below = gap.contains('\n');
        let deeper = below && old.len() > outer.len() && old.starts_with(outer);
        let inner = if deeper { old.to_owned() } else { format!("{outer}{}", self.unit) };
        let mut edits = if below {
            // What is behind the header stays there, and so do the comments above the body.
            let line = gap.find('\n').unwrap_or(gap.len());
            let kept = gap[..line].trim();
            let space = if kept.is_empty() { "" } else { " " };
            let start = self.line_start(body.start_byte());
            vec![(header..header + line, format!(" {{{space}{kept}")), (start..body.start_byte(), inner.clone())]
        } else {
            vec![(header..body.start_byte(), format!(" {{{comments}\n{inner}"))]
        };
        edits.extend(self.moves(body, old, &inner));
        edits.push((end(body)..end(body), format!("\n{outer}}}")));
        Some(edits)
    }

    /// Whether an `else` behind the braces `block` would go to an `if` in `single` without them.
    fn rebinds_else(&self, block: Node<'t>, single: Node<'t>) -> bool {
        if !takes_else(single) {
            return false;
        }
        let mut child = block;
        while let Some(parent) = child.parent() {
            match parent.kind() {
                "if_statement" => {
                    if parent.child_by_field_name("consequence") == Some(child) && otherwise(parent).is_some() {
                        return true;
                    }
                }
                "else_clause" | "labeled_statement" | "with_statement" => {}
                _ if is_loop(parent) => {}
                _ => return false,
            }
            child = parent;
        }
        false
    }

    fn remove_braces(&self, branch: &Branch<'t>) -> Option<Vec<Edit>> {
        let Branch { statement, keyword, header, body, next } = *branch;
        if body.kind() != "statement_block" {
            return None;
        }
        let [single] = children(body).into_iter().filter(Node::is_named).collect::<Vec<_>>()[..] else { return None };
        let comment = !self.text[header..body.start_byte()].trim().is_empty();
        let chained = keyword.kind() == "else" && single.kind() == "if_statement";
        if comment || chained || is_comment(single) || is_declaration(single) || self.rebinds_else(body, single) {
            return None;
        }
        let close = end(body);
        let after = &self.text[close..];
        let semicolon = |after: &str| if self.lacks_semicolon(single) && !ends_statement(after) { ";" } else { "" };
        if !self.of(body).contains('\n') {
            let space = if header == body.start_byte() { " " } else { "" };
            return Some(vec![
                (body.start_byte()..single.start_byte(), space.into()),
                (end(single)..close, semicolon(after).into()),
            ]);
        }
        let outer = self.indent(keyword.start_byte());
        let old = self.indent(single.start_byte());
        let deeper = old.len() > outer.len() && old.starts_with(outer);
        let inner = if deeper { old.to_owned() } else { format!("{outer}{}", self.unit) };
        let mut edits = vec![(header..single.start_byte(), format!("\n{inner}"))];
        edits.extend(self.moves(single, old, &inner));
        // An `else` or `while` on the line of the brace gets a line of its own.
        let beside = next.filter(|n| {
            let gap = &self.text[close..n.start_byte()];
            gap.trim().is_empty() && !gap.contains('\n')
        });
        edits.push(match beside {
            Some(next) => {
                let semicolon = semicolon(&format!("\n{}", &self.text[next.start_byte()..]));
                (end(single)..next.start_byte(), format!("{semicolon}\n{outer}"))
            }
            None => (end(single)..close, semicolon(after).into()),
        });
        (end(statement) >= close).then_some(edits)
    }

    fn ifs_at(&self, pos: usize) -> Vec<Node<'t>> {
        let mut nodes = self.nodes_at(pos, |n| n.kind() == "if_statement");
        nodes.sort_by_key(|n| range(*n).len());
        nodes
    }

    /// `else { if (b) … }` is `else if (b) …`.
    fn merge_else_if(&self, pos: usize) -> Option<Vec<Edit>> {
        let (node, word, block) = self.ifs_at(pos).into_iter().find_map(|node| {
            let (word, block) = otherwise(node).filter(|(_, b)| b.kind() == "statement_block")?;
            (word.start_byte() <= pos && pos <= end(block)).then_some((node, word, block))
        })?;
        let inside: Vec<Node> = children(block).into_iter().filter(Node::is_named).collect();
        let inner = last_statement(&inside).filter(|n| inside.len() == 1 && n.kind() == "if_statement")?;
        let after = self.text[end(block)..].trim_start_matches([' ', '\t']);
        let comment = after.starts_with("//")
            || after.starts_with("/*")
            || any(node, |n| {
                is_comment(n)
                    && n.start_byte() >= end(word)
                    && (end(n) <= inner.start_byte() || n.start_byte() >= end(inner))
            });
        if node.has_error() || comment {
            return None;
        }
        let mut edits = vec![(end(word)..inner.start_byte(), " ".to_owned())];
        edits.extend(self.moves(inner, self.indent(inner.start_byte()), self.indent(word.start_byte())));
        edits.push((end(inner)..end(block), String::new()));
        Some(edits)
    }

    fn split_else_if(&self, pos: usize) -> Option<Vec<Edit>> {
        let (node, word, inner) = self.ifs_at(pos).into_iter().find_map(|node| {
            let (word, inner) = otherwise(node).filter(|(_, b)| b.kind() == "if_statement")?;
            let on = |n: Node| n.start_byte() <= pos && pos <= end(n);
            (on(word) || on(inner.child(0)?)).then_some((node, word, inner))
        })?;
        if node.has_error() || !self.text[end(word)..inner.start_byte()].trim().is_empty() {
            return None;
        }
        let outer = self.indent(word.start_byte());
        let deeper = format!("{outer}{}", self.unit);
        let mut edits = vec![(end(word)..inner.start_byte(), format!(" {{\n{deeper}"))];
        edits.extend(self.moves(inner, self.indent(inner.start_byte()), &deeper));
        edits.push((end(inner)..end(inner), format!("\n{outer}}}")));
        Some(edits)
    }
}

#[cfg(test)]
mod tests {
    use crate::{IntentionStyle, Syntax};
    use ide_core::LanguageId;

    /// The code after the action that starts with `title`, with the caret at `¦`.
    fn run(lang: &str, marked: &str, title: &str) -> Option<String> {
        let caret = marked.find('¦').expect("a caret");
        let mut text = marked.replacen('¦', "", 1);
        let style = IntentionStyle { unit: "  ".into(), ..Default::default() };
        let found = Syntax::new().intentions(&LanguageId::new(lang), &text, caret..caret, &style);
        let found = found.into_iter().find(|i| i.title.starts_with(title))?;
        found.edits.iter().rev().for_each(|(range, insert)| text.replace_range(range.clone(), insert));
        text.insert(found.select.start, '¦');
        Some(text)
    }

    fn text(lang: &str, marked: &str, title: &str) -> Option<String> {
        run(lang, marked, title).map(|t| t.replace('¦', ""))
    }

    fn changes(title: &str, cases: &[(&str, &str)]) {
        for (before, after) in cases {
            assert_eq!(run("typescriptreact", before, title).as_deref(), Some(*after), "{before}");
        }
    }

    fn keeps(title: &str, cases: &[&str]) {
        for case in cases {
            assert_eq!(text("typescriptreact", case, title), None, "{case}");
        }
    }

    #[test]
    fn a_shorthand_property_is_written_out() {
        let title = "Expand shorthand property";
        changes(
            title,
            &[("f({ a¦b, c });", "f({ a¦b: ab, c });"), ("const { a¦b = 1 } = c;", "const { a¦b: ab = 1 } = c;")],
        );
        keeps(title, &["f({ a¦: b });", "f({ ...a¦ });", "f({ __proto__¦ });", "f(a¦);"]);
    }

    #[test]
    fn nullish_checks_are_coalesced() {
        let title = "Use nullish coalescing";
        let to = |before: &str| text("typescriptreact", before, title);
        for (before, after) in [
            ("y = x !¦= null ? x : 1;", "y = x ?? 1;"),
            ("y = null == a.b ¦? c || d : a.b;", "y = a.b ?? (c || d);"),
            ("y = (x !== null && x !== undefined) ¦? x : z;", "y = x ?? z;"),
            ("y = x === undefined || x === null ¦? z : x;", "y = x ?? z;"),
            ("y = (x != null ¦? x : 1) + 2;", "y = (x ?? 1) + 2;"),
            ("y = a ?? (x != null ¦? x : 1);", "y = a ?? x ?? 1;"),
        ] {
            assert_eq!(to(before).as_deref(), Some(after), "{before}");
        }
        keeps(
            title,
            &[
                "y = x !== null ¦? x : 1;",
                "y = x != null ¦? z : 1;",
                "y = f() != null ¦? f() : 1;",
                "y = x != null /* c */ ¦? x : 1;",
                "y = x !== null && x !== null ¦? x : 1;",
                "y = null != undefined ¦? x : 1;",
            ],
        );
    }

    #[test]
    fn coalescing_is_written_out() {
        let title = "Expand nullish coalescing";
        let to = |before: &str| text("typescriptreact", before, title);
        for (before, after) in [
            ("y = a ¦?? b;", "y = a != null ? a : b;"),
            ("y = (a ¦?? b) + 1;", "y = (a != null ? a : b) + 1;"),
            ("y = a ¦?? b ?? c;", "y = (a != null ? a : b) ?? c;"),
            ("y = (a || b) ¦?? c;", "y = (a || b) != null ? (a || b) : c;"),
        ] {
            assert_eq!(to(before).as_deref(), Some(after), "{before}");
        }
        keeps(title, &["y = f() ¦?? b;", "y = a || ¦b;", "y = a ¦?? /* c */ b;"]);
    }

    #[test]
    fn declarations_split_and_join() {
        let split = "Split into multiple declarations";
        changes(
            split,
            &[
                ("  let a¦, b: number = 3;", "  let a;\n  ¦let b: number = 3;"),
                ("var a = f(1, 2),¦\n    b = 3\n", "var a = f(1, 2)\n¦var b = 3\n"),
            ],
        );
        keeps(
            split,
            &[
                "let a¦ = 1;",
                "let a¦, { b } = c;",
                "for (let a¦ = 1, b = 2;;) {}",
                "export let a¦, b;",
                "let a¦, /* c */ b;",
                "let a¦, b",
            ],
        );
        let join = "Join subsequent variable declarations";
        changes(
            join,
            &[
                ("let a¦ = 5;\nlet b;\nlet c = 7\nconst d = 1;", "let a¦ = 5, b, c = 7\nconst d = 1;"),
                ("var a¦\nvar b = 1;", "var a¦, b = 1;"),
            ],
        );
        keeps(
            join,
            &["let a¦ = 1;\nconst b = 2;", "let a¦ = 1;\n// c\nlet b = 2;", "let a¦ = 1;\nlet [b] = c;", "let a¦ = 1;"],
        );
    }

    #[test]
    fn strings_change_their_quotes() {
        let double = "Replace single-quoted string with double-quoted string";
        let single = "Replace double-quoted string with single-quoted string";
        changes(double, &[(r#"x = 'i¦t\'s "a" \n';"#, r#"x = "i¦t's \"a\" \n";"#)]);
        changes(single, &[(r#"x = "a¦";"#, "x = 'a¦';")]);
        keeps(double, &["x = \"a¦\";", "x = `a¦`;", "x = <a b='c¦' />;"]);
        keeps(single, &["x = 'a¦';", "x = <a b=\"c¦\" />;"]);
    }

    #[test]
    fn property_names_get_and_lose_quotes() {
        let quote = "Quote property names";
        changes(
            quote,
            &[(
                "x = { ¦a: 1, 'b': [{ c: 2 }], d, [e]: 3, 4: 5, get f() { return { g: 1 }; } };",
                "x = { ¦\"a\": 1, 'b': [{ \"c\": 2 }], d, [e]: 3, 4: 5, get \"f\"() { return { g: 1 }; } };",
            )],
        );
        keeps(quote, &["x = { 'a¦': 1 };", "x = { a¦ };", "x = ¦{ a: 1 };", "x = { a¦: };"]);
        let unquote = "Unquote property names";
        let to = |before: &str| text("typescript", before, unquote);
        assert_eq!(
            to("x = {¦ 'a': 1, \"b-c\": 2, \"\\u0064\": { 'if': 3 }, '1': 4 };").unwrap(),
            "x = { a: 1, \"b-c\": 2, d: { if: 3 }, '1': 4 };"
        );
        keeps(unquote, &["x = { a¦: 1 };", "x = { 'a b'¦: 1 };"]);
    }

    #[test]
    fn bodies_get_braces() {
        changes(
            "Add braces to 'if' statement",
            &[
                ("if (a) f¦();", "if (a) { f¦(); }"),
                ("if (a)¦ /* c */ f();", "if (a)¦ { /* c */ f(); }"),
                ("  if¦ (a) // why\n    f();\n  g();", "  if¦ (a) { // why\n    f();\n  }\n  g();"),
                ("if (a)\nf¦({\n  b,\n});", "if (a) {\n  f¦({\n    b,\n  });\n}"),
                ("i¦f (a) f({\n  b,\n});", "i¦f (a) {\n  f({\n    b,\n  });\n}"),
            ],
        );
        changes(
            "Add braces to 'else' statement",
            &[("if (a) {\n  f();\n} else¦\n  g();\n", "if (a) {\n  f();\n} else¦ {\n  g();\n}\n")],
        );
        changes("Add braces to 'for' statement", &[("for (a of b) f¦();", "for (a of b) { f¦(); }")]);
        changes("Add braces to 'while' statement", &[("while¦ (a) f();", "while¦ (a) { f(); }")]);
        changes("Add braces to 'do' statement", &[("do f¦(); while (a);", "do { f¦(); } while (a);")]);
        keeps("Add braces", &["if (a) { f¦(); }", "if (a) {} else¦ if (b) {}", "if (a) f¦(;", "f¦();"]);
    }

    #[test]
    fn bodies_lose_braces() {
        changes(
            "Remove braces from 'if' statement",
            &[
                ("if (a) { f¦(); }", "if (a) f¦();"),
                ("if (a){ f¦() } else g();", "if (a) f¦(); else g();"),
                ("if¦ (a) {\n  f();\n} else {\n  g();\n}", "if¦ (a)\n  f();\nelse {\n  g();\n}"),
                ("if¦ (a) {\n  f()\n}\n(b)", "if¦ (a)\n  f();\n(b)"),
            ],
        );
        changes(
            "Remove braces from 'else' statement",
            &[("if (a) f(); else¦ {\n  g({\n    b,\n  });\n}\n", "if (a) f(); else¦\n  g({\n    b,\n  });\n")],
        );
        changes("Remove braces from 'do' statement", &[("do¦ {\n  f();\n} while (a);", "do¦\n  f();\nwhile (a);")]);
        changes("Remove braces from 'while' statement", &[("while (a) {¦ f(); }", "while (a) ¦f();")]);
        keeps(
            "Remove braces",
            &[
                "if (a) { f¦(); g(); }",
                "if (a) { let b¦ = 1; }",
                "if (a) { f¦(); /* c */ }",
                "if (a) {¦ if (b) f(); } else g();",
                "if (a) f(); else {¦ if (b) g(); }",
                "for (;;) {¦ }",
            ],
        );
        // An `else` of the same `if` is no obstacle.
        changes(
            "Remove braces from 'if' statement",
            &[("if (a) {¦ if (b) f(); else g(); } else h();", "if (a) ¦if (b) f(); else g(); else h();")],
        );
    }

    #[test]
    fn an_if_in_an_else_merges_and_splits() {
        let (merge, split) = ("Merge 'else-if'", "Split 'else-if'");
        let (merged, nested) = (
            "if (a) {\n  f();\n} else if (b) {\n  g();\n} else {\n  h();\n}\n",
            "if (a) {\n  f();\n} else {\n  if (b) {\n    g();\n  } else {\n    h();\n  }\n}\n",
        );
        let marked = |text: &str| text.replacen("else", "el¦se", 1);
        changes(merge, &[(&marked(nested), &marked(merged))]);
        changes(split, &[(&marked(merged), &marked(nested))]);
        keeps(
            merge,
            &[
                "if (a) {} else {¦ f(); }",
                "if (a) {} else {¦ if (b) {} f(); }",
                "if (a) {} else {¦ /* c */ if (b) {} }",
                "if (a) {} else {¦ if (b) {} } // c",
            ],
        );
        keeps(split, &["if (a) {} else¦ {}", "if (a) {} else¦ /* c */ if (b) {}", "if (a) {} else if (b) { f¦(); }"]);
    }
}
