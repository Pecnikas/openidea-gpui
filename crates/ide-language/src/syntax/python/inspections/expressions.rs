//! Comparisons and assignments that have a shorter form.

use super::{Found, Source, has_child, has_comment, is_number};
use crate::syntax::rewrites::{children, operands};
use regex::Regex;
use std::sync::LazyLock;
use tree_sitter::Node;

/// The operands of a comparison and the operators between them.
fn comparison<'t>(node: Node<'t>) -> (Vec<Node<'t>>, Vec<Node<'t>>) {
    let mut cursor = node.walk();
    let mut out = (Vec::new(), Vec::new());
    if !cursor.goto_first_child() {
        return out;
    }
    loop {
        let child = cursor.node();
        if cursor.field_name() == Some("operators") {
            out.1.push(child);
        } else if child.is_named() && !matches!(child.kind(), "comment" | "line_continuation") {
            out.0.push(child);
        }
        if !cursor.goto_next_sibling() {
            return out;
        }
    }
}

/// `==` and `!=` with `True`, `False`, `[]` (and 0) in the conditions of `if`, `elif` and `while`.
pub(super) fn boolean_checks(source: &Source, out: &mut Vec<Found>) {
    let ignore_zero = source.option("ignoreComparisonToZero");
    source.each(|node| {
        if matches!(node.kind(), "if_statement" | "elif_clause" | "while_statement")
            && let Some(condition) = node.child_by_field_name("condition").filter(|c| !c.has_error())
        {
            boolean_check(source, condition, ignore_zero, out);
        }
    });
}

fn boolean_check(source: &Source, node: Node, ignore_zero: bool, out: &mut Vec<Found>) {
    match node.kind() {
        "parenthesized_expression" | "not_operator" | "boolean_operator" => {
            operands(node).into_iter().for_each(|n| boolean_check(source, n, ignore_zero, out));
            return;
        }
        "comparison_operator" => {}
        _ => return,
    }
    let (sides, operators) = comparison(node);
    let ([left, right], [operator]) = (sides.as_slice(), operators.as_slice()) else { return };
    let operator = source.of(*operator);
    if !matches!(operator, "==" | "!=") || [left, right].iter().any(|n| n.kind() == "binary_operator") {
        return;
    }
    let truth = |n: &Node| match source.of(*n) {
        "True" => Some(true),
        "False" | "[]" => Some(false),
        "0" if !ignore_zero => Some(false),
        _ => None,
    };
    let (value, literal) = match (truth(left), truth(right)) {
        (Some(literal), None) => (right, literal),
        (None, Some(literal)) => (left, literal),
        _ => return,
    };
    let not = if (operator == "==") == literal { "" } else { "not " };
    let short = format!("{not}{}", source.of(*value));
    let title = format!("Replace boolean expression with '{short}'");
    out.push(
        Found::new(node.byte_range(), "Expression can be simplified").fix(title, vec![(node.byte_range(), short)]),
    );
}

/// Whether `==` may build an expression here instead of comparing: columns of SQLAlchemy and masks of pandas and NumPy
/// overload it, and `is` would change the result.
fn may_be_overloaded(source: &Source, comparison: Node, left: Node) -> bool {
    static COLUMN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^_?[A-Z]\w*[a-z]\w*\s*\.|\.\s*(?:c|columns)\s*[.\[]").expect("a valid pattern"));
    if matches!(left.kind(), "attribute" | "subscript") && COLUMN.is_match(source.of(left)) {
        return true;
    }
    let mut at = comparison;
    while let Some(parent) = at.parent() {
        let operator = parent.child_by_field_name("operator").map(|o| source.of(o));
        match parent.kind() {
            "parenthesized_expression" => {}
            "binary_operator" if matches!(operator, Some("&" | "|" | "^" | "<<" | ">>")) => return true,
            "unary_operator" if operator == Some("~") => return true,
            "attribute" | "subscript" => {
                return parent.named_child(0).is_some_and(|value| at.start_byte() > value.end_byte());
            }
            "argument_list" => return true,
            _ => {}
        }
        at = parent;
    }
    false
}

/// `x == None` and `x != None`.
pub(super) fn none_comparisons(source: &Source, out: &mut Vec<Found>) {
    source.each(|node| {
        if node.kind() != "comparison_operator" || node.has_error() || has_comment(node) {
            return;
        }
        let (sides, operators) = comparison(node);
        for (i, operator) in operators.iter().enumerate() {
            let (Some(left), Some(right)) = (sides.get(i), sides.get(i + 1)) else { return };
            let short = match source.of(*operator) {
                "==" => " is ",
                "!=" => " is not ",
                _ => continue,
            };
            let gap = left.end_byte()..right.start_byte();
            if right.kind() != "none"
                || source.text[gap.clone()].contains(['\n', '\\'])
                || may_be_overloaded(source, node, if i == 0 { *left } else { node })
            {
                continue;
            }
            let found = Found::new(
                node.start_byte()..right.end_byte(),
                "Comparison with None performed with equality operators",
            );
            out.push(found.fix("Replace equality", vec![(gap, short.into())]));
        }
    });
}

const AUGMENTED: &[&str] = &["+", "-", "*", "/", "//", "%", "**", "&", "|", "^", "<<", ">>"];

/// `x = x + 1` with a literal: anything else could be a list that `+=` changes in place.
pub(super) fn augmented_assignments(source: &Source, out: &mut Vec<Found>) {
    source.each(|node| {
        if node.kind() != "assignment"
            || node.has_error()
            || has_comment(node)
            || node.child_by_field_name("type").is_some()
        {
            return;
        }
        let (Some(target), Some(value)) = (node.child_by_field_name("left"), node.child_by_field_name("right")) else {
            return;
        };
        if node.parent().is_none_or(|p| p.kind() != "expression_statement")
            || target.kind() != "identifier"
            || value.kind() != "binary_operator"
            || source.of(node).contains(['\n', '\\']) && broken(source, node, value)
        {
            return;
        }
        let [left, operator, right] = children(value)[..] else { return };
        let (name, operator) = (source.of(target), source.of(operator));
        if !AUGMENTED.contains(&operator) {
            return;
        }
        let literal = |n: Node| {
            is_number(n)
                || matches!(n.kind(), "true" | "false" | "none")
                || n.kind() == "string" && !has_child(n, "interpolation")
        };
        let other = if left.kind() == "identifier" && source.of(left) == name {
            Some(right).filter(|r| literal(*r))
        } else {
            // `"a" + x` joins in this order only, so swapping needs a number.
            let swaps = matches!(operator, "+" | "*" | "|" | "&") && source.of(right) == name;
            Some(left).filter(|l| swaps && (is_number(*l) || matches!(l.kind(), "true" | "false")))
        };
        let Some(other) = other else { return };
        let short = format!("{name} {operator}= {}", source.of(other));
        out.push(
            Found::new(node.byte_range(), "Assignment can be replaced with an augmented assignment")
                .fix("Replace assignment with augmented assignment", vec![(node.byte_range(), short)]),
        );
    });
}

/// Whether a line ends between the parts of `target = left operator right`.
fn broken(source: &Source, assignment: Node, value: Node) -> bool {
    let parts: Vec<Node> = children(assignment)
        .into_iter()
        .flat_map(|n| if n.id() == value.id() { children(n) } else { vec![n] })
        .collect();
    parts.windows(2).any(|w| source.text[w[0].end_byte()..w[1].start_byte()].contains(['\n', '\\']))
}

/// A comparison as its operands and operators; `constant` operands are literals.
#[derive(Clone)]
struct Chain {
    operands: Vec<(String, bool)>,
    ops: Vec<String>,
}

const RELATIONS: &[&str] = &["<", ">", "<=", ">=", "==", "!="];

impl Chain {
    fn of(source: &Source, node: Node) -> Option<Self> {
        if node.kind() != "comparison_operator" {
            return None;
        }
        let (sides, operators) = comparison(node);
        let ops: Vec<&str> = operators.iter().map(|o| source.of(*o)).collect();
        // `a in b < c` compares what `in` says: its operands are one.
        let first = ops.iter().rposition(|o| !RELATIONS.contains(o)).map_or(0, |i| i + 1);
        if first >= ops.len() || sides.len() != ops.len() + 1 {
            return None;
        }
        let constant =
            |n: &Node| is_number(*n) || matches!(n.kind(), "string" | "true" | "false" | "none" | "ellipsis");
        let head = source.text[node.start_byte()..sides[first].end_byte()].to_owned();
        let mut operands = vec![(head, first == 0 && constant(&sides[0]))];
        operands.extend(sides[first + 1..].iter().map(|n| (source.of(*n).to_owned(), constant(n))));
        Some(Self { operands, ops: ops[first..].iter().map(|o| (*o).to_owned()).collect() })
    }

    /// The text of the first `ops` comparisons.
    fn prefix(&self, ops: usize) -> String {
        let mut text = self.operands[0].0.clone();
        for i in 0..ops {
            text += &format!(" {} {}", self.ops[i], self.operands[i + 1].0);
        }
        text
    }

    fn inverted(&self) -> Self {
        let ops = self.ops.iter().rev().map(|op| inverted(op).to_owned()).collect();
        Self { operands: self.operands.iter().rev().cloned().collect(), ops }
    }

    /// The operand that meets one on its left (`is_right`: on its right), with what is chained to it.
    fn left_expression(&self, is_right: bool, op: &str) -> String {
        let ops = (1..=self.ops.len()).rev().find(|end| opposite(&self.ops[end - 1], op) == is_right);
        self.prefix(ops.unwrap_or(0))
    }

    fn smallest_right(&self, is_right: bool, op: &str) -> String {
        if opposite(&self.ops[self.ops.len() - 1], op) == is_right {
            self.operands[self.operands.len() - 1].0.clone()
        } else {
            self.prefix(self.ops.len() - 1)
        }
    }
}

fn opposite(a: &str, b: &str) -> bool {
    let (greater, less) = (|op: &str| op.starts_with('>'), |op: &str| op.starts_with('<'));
    (greater(a) && less(b)) || (greater(b) && less(a))
}

fn inverted(op: &str) -> &str {
    match op {
        "<" => ">",
        ">" => "<",
        "<=" => ">=",
        ">=" => "<=",
        _ => op,
    }
}

/// `left` and `right` as one chain, `None` when they do not meet at the same operand.
fn combined(left: &Chain, right: &Chain, common_left: bool, common_right: bool) -> Option<Chain> {
    let mut out = if common_left { left.inverted() } else { left.clone() };
    let shared = if common_right { right.operands.first() } else { right.operands.last() }?;
    if out.operands.last()?.0 != shared.0 {
        return None;
    }
    let rest = if common_right { right.clone() } else { right.inverted() };
    out.operands.extend(rest.operands.into_iter().skip(1));
    out.ops.extend(rest.ops);
    Some(out)
}

fn matched(left: &Chain, right: &Chain) -> Option<Chain> {
    let op = left.ops.last()?;
    let last = &left.operands.last()?.0;
    if *last == right.left_expression(true, op) {
        if let Some(chain) = combined(left, right, false, true) {
            return Some(chain);
        }
    } else if *last == right.smallest_right(true, op)
        && let Some(chain) = combined(left, right, false, false)
    {
        return Some(chain);
    }
    (1..=left.ops.len()).find_map(|ops| {
        let op = &left.ops[ops - 1];
        let text = left.prefix(ops - 1);
        if text == right.left_expression(false, op) {
            combined(left, right, true, true)
        } else if text == right.smallest_right(false, op) {
            combined(left, right, true, false)
        } else {
            None
        }
    })
}

fn is_and(source: &Source, node: Node) -> bool {
    node.kind() == "boolean_operator" && node.child_by_field_name("operator").is_some_and(|o| source.of(o) == "and")
}

fn conjuncts<'t>(source: &Source, node: Node<'t>, out: &mut Vec<Node<'t>>) {
    if is_and(source, node) {
        operands(node).into_iter().for_each(|n| conjuncts(source, n, out));
    } else {
        out.push(node);
    }
}

/// `a < b and b < c`, which is `a < b < c`.
pub(super) fn chained_comparisons(source: &Source, out: &mut Vec<Found>) {
    let ignore_constant = source.option("ignoreConstantInTheMiddle");
    source.each(|node| {
        if !is_and(source, node) || node.has_error() || source.of(node).contains('\n') {
            return;
        }
        let mut parts = Vec::new();
        conjuncts(source, node, &mut parts);
        let [.., left, right] = parts[..] else { return };
        let (Some(left), Some(right)) = (Chain::of(source, left), Chain::of(source, right)) else { return };
        let Some(mut chain) = matched(&left, &right) else { return };
        let mut start = parts.len() - 2;
        while let Some(before) = start.checked_sub(1).and_then(|i| Chain::of(source, parts[i])) {
            let Some(longer) = matched(&before, &chain) else { break };
            chain = longer;
            start -= 1;
        }
        let middle = &chain.operands[1..chain.operands.len() - 1];
        if ignore_constant && middle.iter().any(|(_, constant)| *constant) {
            return;
        }
        let prefix = &source.text[node.start_byte()..parts[start].start_byte()];
        let short = format!("{prefix}{}", chain.prefix(chain.ops.len()));
        const TITLE: &str = "Simplify chained comparison";
        out.push(Found::new(node.byte_range(), TITLE).fix(TITLE, vec![(node.byte_range(), short)]));
    });
}
