//! Makefiles: what stops `make` before it runs anything.

use crate::Problem;
use crate::value::Span;

const DIRECTIVES: [&str; 14] = [
    "include", "-include", "sinclude", "override", "export", "unexport", "private", "vpath", "undefine", "load",
    "-load", "define", "endef", "else",
];

/// `$(` and `${` without their end, in one logical line.
fn open_reference(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut stack: Vec<(usize, u8)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'$' if bytes.get(i + 1) == Some(&b'$') => i += 1,
            b'$' if matches!(bytes.get(i + 1), Some(b'(' | b'{')) => {
                stack.push((i, if bytes[i + 1] == b'(' { b')' } else { b'}' }));
                i += 1;
            }
            // Brackets of the same kind nest inside a reference.
            b'(' if stack.last().is_some_and(|(_, c)| *c == b')') => stack.push((stack[stack.len() - 1].0, b')')),
            b'{' if stack.last().is_some_and(|(_, c)| *c == b'}') => stack.push((stack[stack.len() - 1].0, b'}')),
            c if stack.last().is_some_and(|(_, close)| *close == c) => {
                stack.pop();
            }
            _ => {}
        }
        i += 1;
    }
    stack.first().map(|(at, _)| *at)
}

/// Whether the line, taken outside `$(…)`, has one of `marks`.
fn has_outside(line: &str, marks: &[char]) -> bool {
    let mut depth = 0usize;
    let mut before = ' ';
    for c in line.chars() {
        match c {
            '(' | '{' if before == '$' || depth > 0 => depth += 1,
            ')' | '}' if depth > 0 => depth -= 1,
            c if depth == 0 && marks.contains(&c) => return true,
            _ => {}
        }
        before = c;
    }
    false
}

pub fn check(text: &str) -> Vec<Problem> {
    let mut out = Vec::new();
    // Open `ifeq`…, with whether its `else` was seen; the open `define`.
    let mut conditions: Vec<(Span, bool)> = Vec::new();
    let mut define: Vec<Span> = Vec::new();
    let mut rule = false;
    let mut prefix = '\t';
    let mut at = 0;
    while at < text.len() {
        let start = at;
        let mut line = String::new();
        loop {
            let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
            let part = text[at..end].trim_end_matches('\r');
            at = (end + 1).min(text.len()).max(end);
            let slashes = part.len() - part.trim_end_matches('\\').len();
            line.push_str(part);
            if slashes % 2 == 1 && end < text.len() {
                // The break counts as two bytes less here than in the file: keep the places right.
                line.push_str(&text[start + line.len()..at]);
                continue;
            }
            at = end + 1;
            break;
        }
        let first = line.split('\n').next().unwrap_or_default();
        let span = start + first.len() - first.trim_start().len()..start + first.trim_end().len();
        let word = line.split_whitespace().next().unwrap_or_default();
        if let Some(open) = define.last().cloned() {
            match word {
                "endef" => {
                    define.pop();
                }
                "define" => define.push(open),
                _ => {}
            }
            continue;
        }
        if line.starts_with(prefix) && rule {
            if let Some(i) = open_reference(&line) {
                out.push(Problem::error(
                    start + i..start + i + 2,
                    "Unterminated variable reference or function call.",
                    "reference",
                ));
            }
            continue;
        }
        let code = match line.find('#').filter(|i| !line[..*i].ends_with('\\')) {
            Some(i) => &line[..i],
            None => &line,
        };
        if code.trim().is_empty() {
            continue;
        }
        match word {
            "ifeq" | "ifneq" | "ifdef" | "ifndef" => {
                let rest = code.trim_start()[word.len()..].trim();
                let quotes = |t: &str| t.starts_with(['"', '\'']) && t.matches(['"', '\'']).count() >= 4;
                let wrong = match word {
                    "ifdef" | "ifndef" => rest.is_empty() || rest.contains(char::is_whitespace) && !rest.contains('$'),
                    _ => !(rest.starts_with('(') && rest.ends_with(')') && rest.contains(',') || quotes(rest)),
                };
                if wrong {
                    let form = if word.ends_with("eq") { "(a,b)" } else { "name" };
                    out.push(Problem::error(
                        span.clone(),
                        format!("Invalid condition: expected `{word} {form}`."),
                        "condition",
                    ));
                }
                conditions.push((span, false));
                continue;
            }
            "else" => {
                match conditions.last_mut() {
                    None => out.push(Problem::error(span, "`else` without a condition before it.", "condition")),
                    Some((_, seen)) if *seen => {
                        out.push(Problem::error(span, "Only one `else` per condition.", "condition"))
                    }
                    Some((_, seen)) => *seen = code.trim() == "else",
                }
                continue;
            }
            "endif" => {
                if conditions.pop().is_none() {
                    out.push(Problem::error(span, "`endif` without a condition before it.", "condition"));
                }
                continue;
            }
            "endef" => {
                out.push(Problem::error(span, "`endef` without `define`.", "define"));
                continue;
            }
            "define" => {
                define.push(span);
                continue;
            }
            "override" | "export" if code.split_whitespace().nth(1) == Some("define") => {
                define.push(span);
                continue;
            }
            _ => {}
        }
        if let Some(i) = open_reference(code) {
            out.push(Problem::error(
                start + i..start + i + 2,
                "Unterminated variable reference or function call.",
                "reference",
            ));
            continue;
        }
        if line.starts_with('\t') && !rule && !has_outside(code, &['=']) {
            out.push(Problem::error(span, "This command belongs to no target.", "recipe"));
            continue;
        }
        let assignment = has_outside(code, &['=']);
        if assignment && code.trim_start().starts_with(".RECIPEPREFIX") {
            prefix = code.split('=').nth(1).and_then(|v| v.trim().chars().next()).unwrap_or('\t');
        }
        if has_outside(code, &[':']) {
            let target = !code.contains(":=") || code.find(':') < code.find(":=");
            rule = target || rule;
            if target && code.trim_start().starts_with(':') {
                out.push(Problem::error(span, "Missing target before `:`.", "target"));
            }
            continue;
        }
        if assignment
            || DIRECTIVES.contains(&word)
            || code.trim_start().starts_with("$(")
            || code.trim_start().starts_with("${")
        {
            if assignment && word.starts_with('=') {
                out.push(Problem::error(span, "Empty variable name.", "variable"));
            }
            continue;
        }
        let message = match line.starts_with(' ') && rule {
            true => "Missing separator: commands are indented with a tab, not spaces.",
            false => "Missing separator: expected `target:` or `name = value`.",
        };
        out.push(Problem::error(span, message, "separator"));
    }
    out.extend(conditions.into_iter().map(|(span, _)| Problem::error(span, "Condition without `endif`.", "condition")));
    out.extend(define.into_iter().map(|span| Problem::error(span, "`define` without `endef`.", "define")));
    out.sort_by_key(|p| p.span.start);
    out
}
