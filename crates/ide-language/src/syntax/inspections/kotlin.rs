//! Exceptions thrown where Arrow's typed errors are at hand: in the block of `either`, `effect`, `ior` or `recover`, and
//! in a function with a `Raise` receiver or context parameter.

use super::{Finding, LanguageId, parse};
use crate::syntax::intentions::{Ask, Intention};
use crate::syntax::rewrites::{all_children, child_of_kind};
use std::sync::LazyLock;
use tree_sitter::Node;

const BUILDERS: [&str; 4] = ["either", "effect", "ior", "recover"];

/// `context(…)` and what may stand between it and `fun`.
static CONTEXT: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\bcontext\s*\(((?:[^()]|\([^()]*\))*)\)\s*(?:(?:@[\w.]+(?:\([^()]*\))?|[a-z]+)\s+)*$")
        .expect("a valid pattern")
});

/// Where the context parameters of a declaration are.
static CLAUSES: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"\b(context\s*\((?:[^()]|\([^()]*\))*\))\s*(?:(?:@[\w.]+(?:\([^()]*\))?|[a-z]+)\s+)*?(?:fun|val|var)\b",
    )
    .expect("a valid pattern")
});

/// `text` with blanks for its context parameters: the grammar does not know them and reads nothing of such a file.
pub(in crate::syntax) fn without_contexts(text: &str) -> Option<String> {
    let mut out: Option<String> = None;
    for clause in CLAUSES.captures_iter(text).filter_map(|c| c.get(1)) {
        let blank: String = clause.as_str().bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }).collect();
        out.get_or_insert_with(|| text.to_owned()).replace_range(clause.range(), &blank);
    }
    out
}

/// The imports of the file: the name it uses, and the full one; a star import has the package alone.
struct Imports<'t> {
    names: Vec<(&'t str, &'t str)>,
    stars: Vec<&'t str>,
}

fn in_arrow(name: &str) -> bool {
    name.strip_prefix("arrow.core").is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

impl<'t> Imports<'t> {
    fn of(root: Node, text: &'t str) -> Self {
        let mut imports = Imports { names: Vec::new(), stars: Vec::new() };
        for import in all_children(root).into_iter().filter(|n| n.kind() == "import") {
            let line = text[import.byte_range()].lines().next().unwrap_or_default();
            let line =
                line.split("//").next().unwrap_or_default().trim_start_matches("import").trim().trim_end_matches(';');
            if let Some(package) = line.strip_suffix(".*") {
                imports.stars.push(package);
            } else if let Some((full, alias)) = line.split_once(" as ") {
                imports.names.push((alias.trim(), full.trim()));
            } else {
                imports.names.push((line.rsplit('.').next().unwrap_or(line), line));
            }
        }
        imports
    }

    fn arrow(&self) -> bool {
        self.names.iter().map(|(_, full)| full).chain(&self.stars).any(|name| in_arrow(name))
    }

    /// What `name` means in Arrow (an alias has another name there); `None` when it is something else.
    fn in_arrow(&self, name: &'t str) -> Option<&'t str> {
        match self.names.iter().find(|(used, _)| *used == name) {
            Some((_, full)) => in_arrow(full).then(|| full.rsplit('.').next().unwrap_or(full)),
            None => self.stars.iter().any(|star| in_arrow(star)).then_some(name),
        }
    }
}

/// A place an error can be raised from.
#[derive(Clone, Copy)]
struct Scope {
    /// The type of its errors is written out as `String`.
    string: bool,
    /// `raise` is a member there: the scope is the receiver.
    receiver: bool,
}

fn first_argument(list: &str) -> &str {
    list.trim().trim_start_matches('<').split([',', '>']).next().unwrap_or_default().trim()
}

struct Checked<'t> {
    text: &'t str,
    imports: Imports<'t>,
}

impl<'t> Checked<'t> {
    /// The name a call without a receiver has.
    fn called(&self, call: Node) -> Option<&'t str> {
        let callee = call.child(0)?;
        match callee.kind() {
            "identifier" => Some(&self.text[callee.byte_range()]),
            // `recover({ … }) { … }`: the call with the block is the callee.
            "call_expression" => self.called(callee),
            _ => None,
        }
    }

    /// The scope a lambda opens as the block of one of the builders.
    fn block_scope(&self, lambda: Node) -> Option<Scope> {
        let holder = lambda.parent()?;
        let (call, trailing) = match holder.kind() {
            "annotated_lambda" => (holder.parent()?, true),
            "value_argument" => {
                let list = holder.parent().filter(|n| n.kind() == "value_arguments")?;
                let label = child_of_kind(holder, "identifier").map(|n| &self.text[n.byte_range()]);
                let first = list.named_child(0) == Some(holder);
                if !label.map_or(first, |label| label == "block") {
                    return None;
                }
                (list.parent()?, false)
            }
            _ => return None,
        };
        if call.kind() != "call_expression" {
            return None;
        }
        let name = self.imports.in_arrow(self.called(call)?).filter(|name| BUILDERS.contains(name))?;
        // The lambda behind `recover({ … })` handles its errors; `result.recover { … }` has a receiver.
        if trailing == (name == "recover") {
            return None;
        }
        let errors = child_of_kind(call, "type_arguments").map(|n| first_argument(&self.text[n.byte_range()]));
        Some(Scope { string: errors == Some("String"), receiver: true })
    }

    /// The scope a function has from its receiver or its context parameters.
    fn function_scope(&self, function: Node) -> Option<Scope> {
        let is_raise = |ty: &'t str| {
            let (name, errors) = ty.trim().split_once('<')?;
            let name = name.trim();
            let known = name == "arrow.core.raise.Raise" || self.imports.in_arrow(name) == Some("Raise");
            known.then(|| first_argument(errors) == "String")
        };
        let name = function.child_by_field_name("name")?;
        let children = all_children(function);
        let keyword = children.iter().find(|n| n.kind() == "fun")?;
        let head = self.text[keyword.end_byte()..name.start_byte()].trim();
        // The type parameters stand before the receiver.
        let head = match children.iter().find(|n| n.kind() == "type_parameters") {
            Some(n) if n.start_byte() < name.start_byte() => self.text[n.end_byte()..name.start_byte()].trim(),
            _ => head,
        };
        if let Some(string) = is_raise(head.trim_end_matches('.').trim_start_matches('(')) {
            return Some(Scope { string, receiver: true });
        }
        let before = &self.text[..keyword.start_byte()];
        let from = before.len().saturating_sub(1000);
        let from = (from..=before.len()).find(|i| before.is_char_boundary(*i))?;
        let context = CONTEXT.captures(&before[from..])?.get(1)?;
        let context = &self.text[from + context.start()..from + context.end()];
        let raise = split_top(context).find_map(|p| is_raise(p.split_once(':').map_or(p, |(_, ty)| ty)));
        raise.map(|string| Scope { string, receiver: false })
    }

    /// The scope whose errors `node` could raise instead of throwing.
    fn scope(&self, node: Node) -> Option<Scope> {
        let mut inner = node;
        while let Some(outer) = inner.parent() {
            match outer.kind() {
                "lambda_literal" => return self.block_scope(outer),
                "function_declaration" => {
                    // A default value of a parameter is not in the body.
                    return (inner.kind() == "function_body").then(|| self.function_scope(outer)).flatten();
                }
                // Thrown for the handler around it, or on its way out of one.
                "try_expression" if inner.kind() == "block" && child_of_kind(outer, "catch_block").is_some() => {
                    return None;
                }
                "catch_block" | "anonymous_function" | "class_body" | "enum_class_body" | "object_literal"
                | "getter" | "setter" | "ERROR" => return None,
                _ => {}
            }
            inner = outer;
        }
        None
    }

    /// The string literal an `error(…)` or the message of a `require(…) { … }` is.
    fn string<'n>(&self, node: Node<'n>) -> Option<Node<'n>> {
        let only = (node.named_child_count() == 1).then(|| node.named_child(0)).flatten()?;
        match only.kind() {
            "string_literal" => Some(only),
            "value_argument" => self.string(only),
            _ => None,
        }
    }

    /// `error("…")` and `require(…) { "…" }` where the errors are strings: the message becomes the error.
    fn fix(&self, call: Node, name: &str, scope: Scope) -> Option<Intention> {
        if !scope.string || !scope.receiver || child_of_kind(call, "ERROR").is_some() {
            return None;
        }
        let callee = call.child(0)?;
        let mut edits = Vec::new();
        let to = if name == "error" {
            self.string(child_of_kind(call, "value_arguments")?)?;
            "raise"
        } else {
            let inner = if callee.kind() == "call_expression" { callee } else { call };
            let condition = child_of_kind(inner, "value_arguments").filter(|n| n.named_child_count() == 1)?;
            child_of_kind(condition.named_child(0)?, "identifier").is_none().then_some(())?;
            self.string(child_of_kind(child_of_kind(call, "annotated_lambda")?, "lambda_literal")?)?;
            edits.extend(self.import("arrow.core.raise.ensure")?);
            "ensure"
        };
        let mut word = callee;
        while word.kind() == "call_expression" {
            word = word.child(0)?;
        }
        edits.push((word.byte_range(), to.to_owned()));
        let caret = word.start_byte() + edits.iter().rev().skip(1).map(|(_, new)| new.len()).sum::<usize>();
        Some(Intention {
            title: "Replace with '{name}'".into(),
            values: vec![("name", to.to_owned())],
            edits,
            select: caret..caret,
            also: None,
            copy: None,
        })
    }

    /// The edit that imports `full`, none when it is; `None` when its name means something else here.
    fn import(&self, full: &str) -> Option<Option<(std::ops::Range<usize>, String)>> {
        let name = full.rsplit('.').next()?;
        if let Some((_, known)) = self.imports.names.iter().find(|(used, _)| *used == name) {
            return (*known == full).then_some(None);
        }
        let package = full.strip_suffix(name)?.trim_end_matches('.');
        if self.imports.stars.contains(&package) {
            return Some(None);
        }
        // Before the first import that sorts behind it, else below the last one.
        let start = |full: &str| full.as_ptr() as usize - self.text.as_ptr() as usize;
        let mut lines: Vec<&str> =
            self.imports.names.iter().map(|(_, f)| *f).chain(self.imports.stars.iter().copied()).collect();
        lines.sort_by_key(|l| start(l));
        let line_of = |full: &str| self.text[..start(full)].rfind('\n').map_or(0, |i| i + 1);
        Some(Some(match lines.iter().find(|l| **l > full) {
            Some(next) => (line_of(next)..line_of(next), format!("import {full}\n")),
            None => {
                let last = start(lines.last()?);
                let end = self.text[last..].find('\n').map_or(self.text.len(), |i| last + i);
                (end..end, format!("\nimport {full}"))
            }
        }))
    }
}

/// `list` split at the commas outside `<…>` and `(…)`.
fn split_top(list: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0i32;
    list.split(move |c: char| {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            _ => {}
        }
        c == ',' && depth == 0
    })
}

pub(super) fn throw_in_raise(ask: &Ask, out: &mut Vec<Finding>) {
    if !ask.text.contains("arrow.core") {
        return;
    }
    let plain = without_contexts(ask.text).and_then(|text| {
        let grammar = ask.syntax.grammar(&LanguageId::new(ask.lang))?;
        parse(&grammar.language, &text, None)
    });
    let Some(root) = plain.as_ref().or(ask.tree).map(|t| t.root_node()) else { return };
    let checked = Checked { text: ask.text, imports: Imports::of(root, ask.text) };
    if !checked.imports.arrow() {
        return;
    }
    let (mut stack, mut thrown, mut declared) = (vec![root], Vec::new(), Vec::new());
    while let Some(node) = stack.pop() {
        match node.kind() {
            "throw_expression" => thrown.push((node, "throw")),
            "function_declaration" => {
                declared.extend(node.child_by_field_name("name").map(|n| &ask.text[n.byte_range()]));
            }
            "call_expression" => {
                let name = checked.called(node).filter(|n| matches!(*n, "require" | "check" | "error"));
                // Of `require(…) { … }` the whole.
                let inner = node.parent().is_some_and(|p| p.kind() == "call_expression" && p.child(0) == Some(node));
                thrown.extend(name.filter(|_| !inner).map(|name| (node, name)));
            }
            _ => {}
        }
        stack.extend(all_children(node));
    }
    for (node, name) in thrown {
        // A function of the same name that is no longer Kotlin's own.
        if declared.contains(&name) || checked.imports.names.iter().any(|(used, _)| *used == name) {
            continue;
        }
        if name == "throw" {
            let what = node.named_child(0).map_or("", |n| &ask.text[n.byte_range()]);
            // Cancelling a coroutine is no error of the program.
            if what.split('(').next().is_some_and(|class| class.trim_end().ends_with("CancellationException")) {
                continue;
            }
        }
        let Some(scope) = checked.scope(node) else { continue };
        let mut word = node;
        while let Some(first) = word.child(0) {
            word = first;
        }
        let instead = if matches!(name, "throw" | "error") { "raise" } else { "ensure" };
        out.push(Finding {
            producer: "kotlin-throw-in-raise",
            range: word.byte_range(),
            reach: node.byte_range(),
            message: "'{name}' throws past the typed errors of this Raise scope; use '{instead}'".into(),
            values: vec![("name", name.to_owned()), ("instead", instead.to_owned())],
            fixes: checked.fix(node, name, scope).into_iter().collect(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{check, fixes};

    const HEAD: &str = "package shop\n\nimport arrow.core.raise.Raise\nimport arrow.core.raise.effect\nimport arrow.core.raise.either\nimport arrow.core.raise.ior\nimport arrow.core.raise.recover\n\n";

    /// The words marked in `code` below the imports.
    fn marked(code: &str) -> Vec<String> {
        in_file(&format!("{HEAD}{code}"))
    }

    fn in_file(text: &str) -> Vec<String> {
        check("kotlin", "kotlin-throw-in-raise", text).into_iter().map(|(_, word, _)| word).collect()
    }

    #[test]
    fn exceptions_in_the_blocks_of_the_builders() {
        assert_eq!(
            marked(
                "fun f(a: Int) = either {\n    require(a > 0) { \"no\" }\n    check(a < 9)\n    if (a == 3) throw OrderError()\n    error(\"x\")\n}\n"
            ),
            ["require", "check", "throw", "error"]
        );
        assert_eq!(marked("val e = effect<Problem, Int> { throw OrderError() }\n"), ["throw"]);
        assert_eq!(marked("val i = ior(::merge) { error(\"x\") }\n"), ["error"]);
        assert_eq!(marked("val r = recover({ error(\"x\") }) { e: Problem -> 0 }\n"), ["error"]);
        assert_eq!(marked("val r = recover(block = { error(\"x\") }, recover = { 0 })\n"), ["error"]);
        let message = &check("kotlin", "kotlin-throw-in-raise", &format!("{HEAD}val e = either {{ check(a) }}\n"))[0].0;
        assert_eq!(message, "'check' throws past the typed errors of this Raise scope; use 'ensure'");
    }

    #[test]
    fn exceptions_in_functions_that_can_raise() {
        assert_eq!(
            marked(
                "fun Raise<Problem>.f() {\n    when (a) {\n        1 -> throw OrderError()\n        else -> Unit\n    }\n}\n"
            ),
            ["throw"]
        );
        assert_eq!(marked("suspend fun <T : Any> Raise<Problem>.f(): T = error(\"x\")\n"), ["error"]);
        assert_eq!(marked("context(raise: Raise<Problem>)\nfun f() {\n    throw OrderError()\n}\n"), ["throw"]);
        assert_eq!(
            marked(
                "context(_: Clock, _: Raise<Map<Int, Problem>>) private suspend fun f() {\n    throw OrderError()\n}\n"
            ),
            ["throw"]
        );
        let both = "context(raise: Raise<é>)\nfun f() {}\nfun g() = either { throw OrderError() }\n";
        assert_eq!(marked(both), ["throw"], "the rest of the file is read as well");
        assert_eq!(marked("class A {\n    context(Raise<Problem>)\n    fun f() = error(\"x\")\n}\n"), ["error"]);
    }

    #[test]
    fn code_outside_a_scope_may_throw() {
        for code in [
            "fun f() { throw OrderError() }\n",
            "fun f(raise: Raise<Problem>) { throw OrderError() }\n",
            "fun List<Raise<Problem>>.f() { throw OrderError() }\n",
            "context(clock: Clock)\nfun f() { throw OrderError() }\n",
            "context(raise: Raise<Problem>)\nfun f() { a.map { throw OrderError() } }\n",
            // The scope of the function above is not that of the next one.
            "context(raise: Raise<Problem>)\nfun f() {}\n\nfun g() { throw OrderError() }\n",
            "val e = either { a.map { throw OrderError() } }\n",
            "val e = either { fun local() { throw OrderError() } }\n",
            "val e = either { object : Shop { override fun f() { throw OrderError() } } }\n",
            "val e = either { fun(): Int { throw OrderError() } }\n",
            "val e = either { catch({ throw OrderError() }) { t -> throw t } }\n",
            "val e = either { try { throw OrderError() } catch (e: OrderError) { throw e } }\n",
            "val r = recover({ 1 }) { throw OrderError() }\n",
            "val r = runCatching { 1 }.recover { throw OrderError() }\n",
            "val e = shop.either { throw OrderError() }\n",
            "suspend fun f() = either { throw CancellationException(\"stop\") }\n",
            "val e = either { log.error(\"x\"); order.check(a) }\n",
            "fun Raise<Problem>.f(a: Int = error(\"x\")) {}\n",
        ] {
            assert_eq!(marked(code), [""; 0], "{code}");
        }
        assert_eq!(marked("val e = either { try { throw OrderError() } finally { close() } }\n"), ["throw"]);
    }

    #[test]
    fn only_names_of_arrow_count() {
        let body = "val e = either { throw OrderError() }\n";
        assert_eq!(in_file(body), [""; 0]);
        assert_eq!(in_file(&format!("import com.example.either\nimport arrow.core.Either\n\n{body}")), [""; 0]);
        assert_eq!(in_file(&format!("import arrow.coreless.either\n\n{body}")), [""; 0]);
        assert_eq!(in_file(&format!("import arrow.core.raise.*\n\n{body}")), ["throw"]);
        assert_eq!(in_file(&format!("import com.example.either\nimport arrow.core.raise.*\n\n{body}")), [""; 0]);
        assert_eq!(
            in_file("import arrow.core.raise.either as attempt\n\nval e = attempt { throw OrderError() }\n"),
            ["throw"]
        );
        assert_eq!(marked("fun check(a: Int) {}\nval e = either { check(1) }\n"), [""; 0], "the file's own");
        assert_eq!(in_file(&format!("import com.example.require\n{HEAD}val e = either {{ require(1) }}\n")), [""; 0]);
    }

    #[test]
    fn broken_code_is_no_reason_to_stop() {
        marked("val e = either { throw }\nval f = either {");
        marked("context(raise: Raise<\nfun f( = error(\"\nval é = either { check(");
    }

    #[test]
    fn a_message_becomes_the_error_where_errors_are_strings() {
        let fixed = |code: &str| {
            let head = "import arrow.core.raise.Raise\nimport arrow.core.raise.either\nimport kotlin.math.abs\n\n";
            fixes("kotlin", "kotlin-throw-in-raise", &format!("{head}{code}"))
        };
        let with_ensure = "import arrow.core.raise.Raise\nimport arrow.core.raise.either\nimport arrow.core.raise.ensure\nimport kotlin.math.abs\n\n";
        assert_eq!(
            fixed("fun Raise<String>.f() { require(a > 0) { \"no $a\" } }\n"),
            [format!("{with_ensure}fun Raise<String>.f() {{ ensure(a > 0) {{ \"no $a\" }} }}\n")]
        );
        assert!(
            fixed("val e = either<String, Int> { error(\"no\") }\n")[0]
                .ends_with("either<String, Int> { raise(\"no\") }\n")
        );
        for code in [
            "fun Raise<Problem>.f() { error(\"no\") }\n",
            "val e = either { error(\"no\") }\n",
            "fun Raise<String>.f() { throw OrderError(\"no\") }\n",
            "fun Raise<String>.f() { error(a) }\n",
            "fun Raise<String>.f() { require(a > 0) }\n",
            "fun Raise<String>.f() { require(a > 0) { log(); \"no\" } }\n",
            "context(raise: Raise<String>)\nfun f() { error(\"no\") }\n",
        ] {
            assert_eq!(fixed(code), [""; 0], "{code}");
        }
    }
}
